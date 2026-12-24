-- SQLite's C library through LuaJIT's FFI, for sqlite.lua. It runs one statement
-- at a time and never waits for a lock. It may run on an nginx worker thread,
-- which has a Lua state of its own, so it uses nothing else from the runtime.

---How many prepared statements a connection keeps.
local MAX_STATEMENTS = 100

local BUSY, LOCKED, ROW, DONE = 5, 6, 100, 101
local INTEGER, FLOAT, TEXT, BLOB = 1, 2, 3, 4

local ffi, C, TRANSIENT, dbPointer, statementPointer, textPointer

---Find the C library. Returns what went wrong, if anything.
local function load()
  if C then return end
  local found
  found, ffi = pcall(require, "ffi")
  if not found then return "SQLite needs LuaJIT" end
  -- nginx can load this file twice in one process.
  pcall(ffi.cdef, [[
    typedef struct sqlite3 sqlite3;
    typedef struct sqlite3_stmt sqlite3_stmt;
    int sqlite3_open_v2(const char *path, sqlite3 **db, int flags, const char *vfs);
    int sqlite3_close_v2(sqlite3 *db);
    int sqlite3_threadsafe(void);
    void sqlite3_interrupt(sqlite3 *db);
    const char *sqlite3_errmsg(sqlite3 *db);
    int sqlite3_changes(sqlite3 *db);
    int sqlite3_total_changes(sqlite3 *db);
    int sqlite3_get_autocommit(sqlite3 *db);
    int sqlite3_prepare_v2(sqlite3 *db, const char *sql, int size, sqlite3_stmt **out, const char **tail);
    int sqlite3_step(sqlite3_stmt *s);
    int sqlite3_reset(sqlite3_stmt *s);
    int sqlite3_finalize(sqlite3_stmt *s);
    int sqlite3_clear_bindings(sqlite3_stmt *s);
    int sqlite3_bind_parameter_count(sqlite3_stmt *s);
    int sqlite3_bind_text(sqlite3_stmt *s, int at, const char *text, int size, void (*free)(void *));
    int sqlite3_bind_double(sqlite3_stmt *s, int at, double value);
    int sqlite3_bind_int64(sqlite3_stmt *s, int at, int64_t value);
    int sqlite3_column_count(sqlite3_stmt *s);
    const char *sqlite3_column_name(sqlite3_stmt *s, int at);
    int sqlite3_column_type(sqlite3_stmt *s, int at);
    int64_t sqlite3_column_int64(sqlite3_stmt *s, int at);
    double sqlite3_column_double(sqlite3_stmt *s, int at);
    const char *sqlite3_column_blob(sqlite3_stmt *s, int at);
    int sqlite3_column_bytes(sqlite3_stmt *s, int at);
  ]])
  -- MinGW's name comes first, since a `sqlite3.dll` may belong to another program.
  -- On Linux, `sqlite3` exists only where the development files are installed.
  for _, name in ipairs({ "libsqlite3-0", "sqlite3", "libsqlite3.so.0", "libsqlite3.0.dylib" }) do
    local ok, lib = pcall(ffi.load, name)
    if ok then
      TRANSIENT = ffi.cast("void (*)(void *)", -1) -- SQLite makes its own copy
      dbPointer = ffi.typeof("sqlite3 *[1]")
      statementPointer = ffi.typeof("sqlite3_stmt *[1]")
      textPointer = ffi.typeof("const char *[1]")
      C = lib
      return
    end
  end
  return "the SQLite library isn't installed"
end

-- One connection's work --------------------------------------------------------------
-- Inside, functions return their result, or nil, a message, and whether trying
-- again later could help.

---Prepared statements by connection and SQL, where they are kept at all.
local caches = {}

local function problem(db, code)
  return nil, ffi.string(C.sqlite3_errmsg(db)), code % 256 == BUSY or code % 256 == LOCKED
end

local function forget(cache)
  for _, statement in pairs(cache.statements) do C.sqlite3_finalize(statement) end
  cache.statements, cache.count = {}, 0
end

---Returns the statement, or false if there is only a comment, and the rest.
local function prepare(db, sql)
  local out, tail = statementPointer(), textPointer()
  local start = ffi.cast("const char *", sql)
  local code = C.sqlite3_prepare_v2(db, start, #sql, out, tail)
  if code ~= 0 then return problem(db, code) end
  return out[0] ~= nil and out[0], sql:sub(tonumber(tail[0] - start) + 1)
end

local function bind(statement, at, value)
  local kind = type(value)
  if kind == "string" then return C.sqlite3_bind_text(statement, at, value, #value, TRANSIENT) end
  if kind == "boolean" then return C.sqlite3_bind_int64(statement, at, value and 1 or 0) end
  if kind == "number" then
    if value % 1 == 0 and math.abs(value) <= 2 ^ 53 then return C.sqlite3_bind_int64(statement, at, value) end
    return C.sqlite3_bind_double(statement, at, value)
  end
  if value ~= nil then error("SQLite can't hold a " .. kind, 0) end
  return 0 -- what isn't bound is null
end

local function column(statement, at)
  local kind = C.sqlite3_column_type(statement, at)
  if kind == INTEGER then return tonumber(C.sqlite3_column_int64(statement, at)) end
  if kind == FLOAT then return C.sqlite3_column_double(statement, at) end
  if kind == TEXT or kind == BLOB then
    local bytes = C.sqlite3_column_blob(statement, at)
    return bytes == nil and "" or ffi.string(bytes, C.sqlite3_column_bytes(statement, at))
  end
  return nil
end

---Run a prepared statement to its end. Returns the rows and how many changed.
local function step(db, statement, values)
  local count = C.sqlite3_bind_parameter_count(statement)
  for at in pairs(values) do
    if at > count then return nil, "there are more values than places for them in the statement" end
  end
  for at = 1, count do
    local code = bind(statement, at, values[at])
    if code ~= 0 then return problem(db, code) end
  end
  local names, rows = {}, {}
  local before = C.sqlite3_total_changes(db)
  for at = 0, C.sqlite3_column_count(statement) - 1 do names[at] = ffi.string(C.sqlite3_column_name(statement, at)) end
  while true do
    local code = C.sqlite3_step(statement)
    if code == DONE then break end
    if code ~= ROW then return problem(db, code) end
    local row = {}
    for at = 0, #names do
      if names[at] then row[names[at]] = column(statement, at) end
    end
    rows[#rows + 1] = row
  end
  return rows, C.sqlite3_total_changes(db) ~= before and C.sqlite3_changes(db) or 0
end

local function execute(db, address, sql, values)
  local cache = caches[address]
  local statement = cache and cache.statements[sql]
  if not statement then
    local rest, busy
    statement, rest, busy = prepare(db, sql)
    if statement == nil then return nil, rest, busy end
    if not statement then return nil, "there is no statement" end
    if rest:find("[^%s;]") then
      local more = prepare(db, rest)
      if more ~= false then
        if more then C.sqlite3_finalize(more) end
        C.sqlite3_finalize(statement)
        return nil, "only `script` can run more than one statement"
      end
    end
    if cache then
      if cache.count >= MAX_STATEMENTS then forget(cache) end
      cache.statements[sql], cache.count = statement, cache.count + 1
    end
  end
  local rows, extra, busy = step(db, statement, values)
  if cache then
    C.sqlite3_reset(statement)
    C.sqlite3_clear_bindings(statement)
  else
    C.sqlite3_finalize(statement)
  end
  return rows, extra, busy
end

-- What sqlite.lua calls ----------------------------------------------------------------
-- A connection is given as the number of its address. Those that take time return
-- one table, with `problem` and `busy` if they failed.

local native = { load = load }

local function pointer(address) return ffi.cast("sqlite3 *", address) end

local function failure(message, busy) return { problem = message, busy = busy } end

---Say whether threads can take turns with a connection.
function native.threadsafe() return not load() and C.sqlite3_threadsafe() ~= 0 end

---Close the connection if the returned value is collected.
function native.guard(address) return ffi.gc(pointer(address), C.sqlite3_close_v2) end

function native.release(guard) ffi.gc(guard, nil) end

---Keep prepared statements, which works only without threads.
function native.keepStatements(address) caches[address] = { statements = {}, count = 0 } end

---Make the statement that is running now fail. Any thread can call it.
function native.interrupt(address) C.sqlite3_interrupt(pointer(address)) end

function native.inTransaction(address) return C.sqlite3_get_autocommit(pointer(address)) == 0 end

function native.open(path)
  local missing = load()
  if missing then return failure(missing) end
  local out = dbPointer()
  -- Read and write, create, take `file:` addresses, and allow any thread.
  local code = C.sqlite3_open_v2(path, out, 0x2 + 0x4 + 0x40 + 0x10000, nil)
  if code ~= 0 then
    local _, message = problem(out[0], code)
    C.sqlite3_close_v2(out[0])
    return failure(message)
  end
  return { address = tonumber(ffi.cast("intptr_t", out[0])) }
end

function native.close(address)
  if caches[address] then forget(caches[address]) end
  caches[address] = nil
  C.sqlite3_close_v2(pointer(address))
  return {}
end

---Run the only statement in `sql`.
function native.execute(address, sql, values)
  load()
  local rows, changed, busy = execute(pointer(address), address, sql, values)
  if not rows then return failure(changed, busy) end
  return { rows = rows, changed = changed }
end

---Run the first statement in `sql`, and return the rest of it.
function native.first(address, sql)
  load()
  local db = pointer(address)
  local statement, rest, busy = prepare(db, sql)
  if statement == nil then return failure(rest, busy) end
  if statement then
    local rows, message
    rows, message, busy = step(db, statement, {})
    C.sqlite3_finalize(statement)
    if not rows then return failure(message, busy) end
  elseif #rest == #sql then
    return failure("there is something in the script that isn't SQL")
  end
  return { rest = rest }
end

---Go back to before a transaction, or before the one inside it.
function native.rollback(address, inside)
  load()
  -- SQLite has already gone back by itself after some errors.
  if not native.inTransaction(address) then return {} end
  if not inside then return native.execute(address, "ROLLBACK", {}) end
  local result = native.execute(address, "ROLLBACK TO joon", {})
  if result.problem then return result end
  return native.execute(address, "RELEASE joon", {})
end

return native
