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
    int sqlite3_stmt_readonly(sqlite3_stmt *s);
    void sqlite3_progress_handler(sqlite3 *db, int steps, int (*stop)(void *), void *data);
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

---Prepared statements by connection and SQL. The Lua that opened a connection keeps them.
local caches = {}

---A statement that took too long goes to a thread the next time, and twice as many times
---after each further try that took too long, up to this.
local SLOW = 128
---After how many of its steps SQLite asks whether a statement takes too long.
local STEPS = 50

local function problem(db, code)
  return nil, ffi.string(C.sqlite3_errmsg(db)), code % 256 == BUSY or code % 256 == LOCKED
end

local function forget(cache)
  for _, statement in pairs(cache.statements) do C.sqlite3_finalize(statement) end
  cache.statements, cache.count, cache.short, cache.slow = {}, 0, {}, {}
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
  local names, rows = nil, {}
  local before = C.sqlite3_total_changes(db)
  while true do
    local code = C.sqlite3_step(statement)
    if code == DONE then break end
    if code ~= ROW then return problem(db, code) end
    if not names then
      -- Only now, since the first step prepares it again if the tables have changed.
      names = {}
      for at = 0, C.sqlite3_column_count(statement) - 1 do names[at] = ffi.string(C.sqlite3_column_name(statement, at)) end
    end
    local row = {}
    for at = 0, #names do
      if names[at] then row[names[at]] = column(statement, at) end
    end
    rows[#rows + 1] = row
  end
  return rows, C.sqlite3_total_changes(db) ~= before and C.sqlite3_changes(db) or 0
end

---Returns the only statement in `sql`, which is kept if the connection has a cache.
local function find(db, address, sql)
  local cache = caches[address]
  local statement = cache and cache.statements[sql]
  if statement then return statement end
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
  return statement
end

local function clear(statement)
  C.sqlite3_reset(statement)
  C.sqlite3_clear_bindings(statement)
end

local function execute(db, address, sql, values)
  local statement, message, again = find(db, address, sql)
  if not statement then return nil, message, again end
  local rows, extra, busy = step(db, statement, values)
  if caches[address] then clear(statement) else C.sqlite3_finalize(statement) end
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

---Finalize what `keepStatements` keeps. The connection can't close before that.
function native.dropStatements(address)
  if caches[address] then forget(caches[address]) end
  caches[address] = nil
end

---Close the connection if the returned value is collected.
function native.guard(address)
  return ffi.gc(pointer(address), function(db)
    native.dropStatements(address)
    C.sqlite3_close_v2(db)
  end)
end

function native.release(guard) ffi.gc(guard, nil) end

---Keep prepared statements in this Lua. Only one thread at a time can use a connection.
function native.keepStatements(address) caches[address] = { statements = {}, count = 0, short = {}, slow = {} } end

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
  native.dropStatements(address)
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

---The kept statement for `sql`, as the number of its address, for `run`. Gives nil if there is
---something wrong with it, which `execute` then finds too.
function native.statement(address, sql)
  local statement = find(pointer(address), address, sql)
  return statement and tonumber(ffi.cast("intptr_t", statement)) or nil
end

---Run a statement that another Lua keeps, which doesn't touch it meanwhile.
function native.run(address, statement, values)
  load()
  local db = pointer(address)
  statement = ffi.cast("sqlite3_stmt *", statement)
  local rows, changed, busy = step(db, statement, values)
  clear(statement)
  if not rows then return failure(changed, busy) end
  return { rows = rows, changed = changed }
end

---Run a statement here if it only reads and is done soon. Otherwise, or if something is
---wrong, this gives nil and has done nothing.
---@param host table luajoon.host, which knows when it takes too long
function native.short(address, sql, values, host)
  local cache = caches[address]
  local wait = cache.short[sql]
  -- Others, such as COMMIT, can write without saying so.
  if wait == nil then wait = sql:find("^%s*[Ss][Ee][Ll][Ee][Cc][Tt]%s") and 0 or math.huge end
  if wait > 0 then
    cache.short[sql] = wait - 1
    return nil
  end
  local db = pointer(address)
  local statement = find(db, address, sql)
  if not statement then return nil end
  if C.sqlite3_stmt_readonly(statement) == 0 then
    cache.short[sql] = math.huge
    return nil
  end
  host.short()
  C.sqlite3_progress_handler(db, STEPS, host.tooLong, host.statement)
  local rows = step(db, statement, values)
  C.sqlite3_progress_handler(db, 0, nil, nil)
  clear(statement)
  -- What stands in its way now, such as a lock, may be gone when a thread tries.
  if not rows then
    local slow = math.min((cache.slow[sql] or 0.5) * 2, SLOW)
    -- This time counts too.
    cache.slow[sql], cache.short[sql] = slow, slow - 1
    return nil
  end
  cache.slow[sql], cache.short[sql] = nil, 0
  return { rows = rows, changed = 0 }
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
