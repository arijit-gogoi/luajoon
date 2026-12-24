-- SQLite for .joon programs, declared in lib/luajoon.d.joon. It calls the C
-- library through LuaJIT's FFI, so plain Lua can't use it.

local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")
local FiberRef = require("luajoon.fiber_ref")
local NULL = require("luajoon.json").NULL
require("luajoon.scope") -- adds acquireRelease

local gen, run = Effect.gen, Effect.run

---How long to wait for another connection's transaction, in milliseconds.
local PATIENCE = 5000
---How many prepared statements a connection keeps.
local MAX_STATEMENTS = 100
---How many unused connections to a file an nginx worker keeps.
local MAX_IDLE = 8

local BUSY, LOCKED, ROW, DONE = 5, 6, 100, 101
local INTEGER, FLOAT, TEXT, BLOB = 1, 2, 3, 4

local sqlite = {}

-- The C library ---------------------------------------------------------------------

local ffi, C, TRANSIENT, dbPointer, statementPointer, textPointer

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
  -- The first name exists only where the development files are installed.
  for _, name in ipairs({ "sqlite3", "libsqlite3.so.0", "libsqlite3.0.dylib" }) do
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

-- Connections -----------------------------------------------------------------------
-- Nothing here waits. Functions return their result, or nil, a message, and
-- whether trying again later could help.

local Connection = {}
Connection.__index = Connection

function Connection:problem(code)
  return nil, ffi.string(C.sqlite3_errmsg(self.db)), code % 256 == BUSY or code % 256 == LOCKED
end

local function openConnection(path)
  local out = dbPointer()
  local flags = 0x2 + 0x4 + 0x40 -- read and write, create, and take `file:` addresses
  local code = C.sqlite3_open_v2(path, out, flags, nil)
  local self = setmetatable({ path = path, db = ffi.gc(out[0], C.sqlite3_close_v2) }, Connection)
  self.statements, self.count = {}, 0
  if code ~= 0 then
    local _, message = self:problem(code)
    self:close()
    return nil, message
  end
  return self
end

function Connection:close()
  for _, statement in pairs(self.statements) do C.sqlite3_finalize(statement) end
  self.statements = {}
  C.sqlite3_close_v2(ffi.gc(self.db, nil))
  self.db = nil
end

---Returns the statement, or false if there is only a comment, and the rest.
function Connection:prepare(sql)
  local out, tail = statementPointer(), textPointer()
  local start = ffi.cast("const char *", sql)
  local code = C.sqlite3_prepare_v2(self.db, start, #sql, out, tail)
  if code ~= 0 then return self:problem(code) end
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
  if value ~= nil and value ~= NULL then error("SQLite can't hold a " .. kind, 0) end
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
function Connection:step(statement, values)
  local count = C.sqlite3_bind_parameter_count(statement)
  for at in pairs(values) do
    if at > count then return nil, "there are more values than places for them in the statement" end
  end
  for at = 1, count do
    local code = bind(statement, at, values[at])
    if code ~= 0 then return self:problem(code) end
  end
  local names, rows = {}, {}
  local before = C.sqlite3_total_changes(self.db)
  for at = 0, C.sqlite3_column_count(statement) - 1 do names[at] = ffi.string(C.sqlite3_column_name(statement, at)) end
  while true do
    local code = C.sqlite3_step(statement)
    if code == DONE then break end
    if code ~= ROW then return self:problem(code) end
    local row = {}
    for at = 0, #names do
      if names[at] then row[names[at]] = column(statement, at) end
    end
    rows[#rows + 1] = row
  end
  return rows, C.sqlite3_total_changes(self.db) ~= before and C.sqlite3_changes(self.db) or 0
end

---Run one statement, which is kept for the next time.
function Connection:execute(sql, values)
  local statement = self.statements[sql]
  if not statement then
    local rest, busy
    statement, rest, busy = self:prepare(sql)
    if statement == nil then return nil, rest, busy end
    if not statement then return nil, "there is no statement" end
    if rest:find("[^%s;]") then
      local more = self:prepare(rest)
      if more ~= false then
        if more then C.sqlite3_finalize(more) end
        C.sqlite3_finalize(statement)
        return nil, "only `script` can run more than one statement"
      end
    end
    if self.count >= MAX_STATEMENTS then
      for _, old in pairs(self.statements) do C.sqlite3_finalize(old) end
      self.statements, self.count = {}, 0
    end
    self.statements[sql], self.count = statement, self.count + 1
  end
  local ok, rows, extra, busy = pcall(self.step, self, statement, values)
  C.sqlite3_reset(statement)
  C.sqlite3_clear_bindings(statement)
  if not ok then error(rows, 0) end
  return rows, extra, busy
end

-- Waiting ---------------------------------------------------------------------------

local function identity(x) return x end

local function fail(message)
  return Effect.fail({ _tag = "luajoon.sqlite/SqliteError", message = message })
end

---Call `attempt` until another connection no longer stands in the way. SQLite
---could wait by itself, but then every fiber would. `wait` may change the
---effects that wait, here and in `turn`.
local function patiently(attempt, wait)
  local waited, pause = 0, 1
  while true do
    local result, extra, busy = attempt()
    if result ~= nil then return result, extra end
    if not busy or waited >= PATIENCE then return run(fail(extra)) end
    run((wait or identity)(Effect.sleep(pause)))
    waited, pause = waited + pause, math.min(pause * 2, 50)
  end
end

-- A transaction belongs to the fiber that began it and those it started. Other
-- fibers with the same connection wait until it ends. `level` is a transaction,
-- or at the bottom the connection itself; `inner` is the transaction open in it.
local current = FiberRef.make(false)

local function currentLevel(db)
  local level = run(current:get())
  while level and (level.db ~= db or level.done) do level = level.parent end
  return level or db.bottom
end

---Wait until the transaction in `level` ends.
local function awaitInner(level, wait)
  local waiting = level.waiting
  run((wait or identity)(Effect.async(function(resume)
    local function wake() resume(Effect.void) end
    waiting[wake] = true
    return function() waiting[wake] = nil end
  end)))
end

---Wait for the right to use the connection, and return the level to use it in.
local function turn(db, wait)
  while true do
    if db.closed then return run(fail("the database is closed")) end
    local level = currentLevel(db)
    if not level.inner then return level end
    awaitInner(level, wait)
  end
end

local function execute(db, sql, values)
  return patiently(function()
    turn(db)
    return db.connection:execute(sql, values)
  end)
end

---Only the waiting in here can be interrupted, so a transaction that has begun is
---always ended.
local function begin(db, wait)
  local level
  -- Taking the lock for writing at once avoids a failure halfway.
  patiently(function()
    level = turn(db, wait)
    return db.connection:execute(level == db.bottom and "BEGIN IMMEDIATE" or "SAVEPOINT joon", {})
  end, wait)
  level.inner = { db = db, parent = level, waiting = {} }
  return level.inner
end

local function close(level)
  local parent, waiting = level.parent, level.parent.waiting
  level.done = true
  parent.inner, parent.waiting = nil, {}
  for wake in pairs(waiting) do wake() end
end

local function rollback(level)
  local connection = level.db.connection
  -- SQLite has already gone back by itself after some errors.
  if C.sqlite3_get_autocommit(connection.db) == 0 then
    if level.parent ~= level.db.bottom then
      connection:execute("ROLLBACK TO joon", {})
      connection:execute("RELEASE joon", {})
    else
      connection:execute("ROLLBACK", {})
    end
  end
end

local function finish(level, exit)
  return gen(function()
    -- A task from `start` can still be in a transaction inside this one.
    while level.inner do awaitInner(level) end
    if exit._op ~= "Success" then
      rollback(level)
      return close(level)
    end
    local sql = level.parent == level.db.bottom and "COMMIT" or "RELEASE joon"
    local result = run(Effect.exit(gen(function()
      patiently(function() return level.db.connection:execute(sql, {}) end)
    end)))
    if result._op ~= "Success" then rollback(level) end
    close(level)
    return run(result)
  end)
end

-- What programs see -----------------------------------------------------------------

---Unused connections by path. Without nginx there is nothing to keep them for.
local idle = {}

local function acquire(path)
  local problem = load()
  if problem then return run(fail(problem)) end
  local kept = idle[path] and table.remove(idle[path])
  if kept then return kept end
  local connection, message = openConnection(path)
  if not connection then return run(fail("can't open " .. path .. ": " .. message)) end
  -- With this log, readers and the writer don't stand in each other's way.
  patiently(function() return connection:execute("PRAGMA journal_mode = WAL", {}) end)
  patiently(function() return connection:execute("PRAGMA foreign_keys = ON", {}) end)
  return connection
end

local function release(db)
  db.closed = true
  local connection = db.connection
  local clean = C.sqlite3_get_autocommit(connection.db) ~= 0
  local path = connection.path
  local private = path == "" or path == ":memory:" or path:find("mode=memory", 1, true)
  local shared = rawget(_G, "ngx") and not private
  local kept = idle[path] or {}
  if clean and shared and #kept < MAX_IDLE then
    idle[path] = kept
    kept[#kept + 1] = connection
  else
    connection:close()
  end
end

local function service(db)
  return {
    query = function(sql, values) return (execute(db, sql, values or {})) end,
    execute = function(sql, values)
      local _, changed = execute(db, sql, values or {})
      return changed
    end,
    script = function(sql)
      while sql:find("%S") do
        local rest
        patiently(function()
          turn(db)
          local connection = db.connection
          local statement, after, busy = connection:prepare(sql)
          if statement == nil then return nil, after, busy end
          if statement then
            local rows, message
            rows, message, busy = connection:step(statement, {})
            C.sqlite3_finalize(statement)
            if not rows then return nil, message, busy end
          elseif #after == #sql then
            return nil, "there is something in the script that isn't SQL"
          end
          rest = after
          return true
        end)
        sql = rest
      end
    end,
    transaction = function(body)
      return run(Effect.uninterruptibleMask(function(restore)
        return gen(function() return begin(db, restore) end):flatMap(function(level)
          return restore(current:locally(gen(body), level)):onExit(function(exit) return finish(level, exit) end)
        end)
      end))
    end,
  }
end

function sqlite.open(path)
  local db = run(Effect.acquireRelease(
    gen(function()
      return { connection = acquire(path), bottom = { waiting = {} } }
    end),
    function(db)
      return Effect.sync(function() release(db) end)
    end
  ))
  return service(db)
end

return sqlite
