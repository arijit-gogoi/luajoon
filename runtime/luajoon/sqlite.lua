-- SQLite for .joon programs, declared in lib/clients.d.joon. This part decides
-- which fiber may use a connection when; sqlite_native.lua does the work. In a server,
-- that runs on a pool of threads, so other requests go on meanwhile.

local Effect = require("luajoon.effect")
local FiberRef = require("luajoon.fiber_ref")
local host = require("luajoon.host")
local log = require("luajoon.log")
local native = require("luajoon.sqlite_native")
local NULL = require("luajoon.json").NULL
local worker = require("luajoon.worker")
require("luajoon.scope") -- adds acquireRelease

local gen, run = Effect.gen, Effect.run
local unpack = unpack or table.unpack

---How long to wait for another connection's transaction, in milliseconds.
local PATIENCE = 5000
---How many unused connections to a file an nginx worker keeps.
local MAX_IDLE = 8

local sqlite = {}

local function identity(x) return x end

local function fail(message)
  return Effect.fail({ _tag = "luajoon.sqlite/SqliteError", message = message })
end

-- Taking turns ------------------------------------------------------------------------
-- A transaction belongs to the fiber that began it and those it started. Other
-- fibers with the same connection wait until it ends. A `level` is a transaction,
-- or at the bottom the connection itself; `inner` is the transaction open in it.
-- A connection is `running` while a thread uses it. Levels and connections both
-- have a list of who is `waiting`.

local current = FiberRef.make(false)

local function currentLevel(db)
  local level = current:now()
  while level and (level.db ~= db or level.done) do level = level.parent end
  return level or db.bottom
end

local function taken(holder) return holder.inner or holder.running end

local function awaitFree(holder, wait)
  run(wait(Effect.async(function(resume)
    local function wake() resume(Effect.void) end
    if not taken(holder) then return wake() end
    local waiting = holder.waiting
    waiting[wake] = true
    return function() waiting[wake] = nil end
  end)))
end

local function wakeAll(holder)
  local waiting = holder.waiting
  holder.waiting = {}
  for wake in pairs(waiting) do wake() end
end

---Wait for the right to use the connection, and return the level to use it in:
---`level`, or else the running fiber's.
local function turn(db, level, wait)
  while true do
    if db.closed then return run(fail("the database is closed")) end
    local at = level or currentLevel(db)
    if not taken(at) and not taken(db) then return at end
    awaitFree(taken(at) and at or db, wait)
  end
end

-- Doing the work ----------------------------------------------------------------------

local AGAIN = {}

---Call a function of sqlite_native.lua on a thread. Gives AGAIN if another fiber
---was faster. An interrupt stops the statement, and waits until it has stopped.
local function onThread(db, level, name, args)
  return Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      if taken(level) or taken(db) then return resume(Effect.succeed(AGAIN)) end
      db.running = true
      fiber.scheduler:spawn(function()
        local ok, result = worker.run("luajoon.sqlite_native", name, unpack(args, 1, 3))
        return ok and result or { problem = tostring(result), busy = true }
      end, function(ok, result)
        db.running = false
        wakeAll(db)
        resume(ok and Effect.succeed(result) or Effect.die(result.defect))
      end)
      return gen(function()
        while db.running do
          -- More than once, since the statement may not have started yet.
          if db.address then native.interrupt(db.address) end
          run(Effect.sleep(2))
        end
      end)
    end)
  end)
end

---Call a function of sqlite_native.lua until no other connection stands in the
---way. SQLite could wait by itself, but then every fiber would. `wait` may change
---the effects that wait.
local function request(db, level, wait, name, ...)
  local args = { ... }
  local waited, pause = 0, 1
  while true do
    local at = turn(db, level, wait)
    local result
    if db.threaded then
      -- A thread needn't prepare what this Lua keeps.
      local statement = name == "execute" and host and native.statement(args[1], args[2])
      if statement then
        result = run(onThread(db, at, "run", { args[1], statement, args[3] }))
      else
        result = run(onThread(db, at, name, args))
      end
    else
      result = native[name](unpack(args, 1, 3))
    end
    if result ~= AGAIN then
      if not result.problem then return result end
      if not result.busy or waited >= PATIENCE then return run(fail(result.problem)) end
      run(wait(Effect.sleep(pause)))
      waited, pause = waited + pause, math.min(pause * 2, 50)
    end
  end
end

---Copy the values for a statement, which must be able to go to another Lua state.
local function plain(values)
  local out = {}
  for at, value in pairs(values or {}) do
    local kind = type(value)
    if value ~= NULL then
      local meta = kind == "table" and getmetatable(value)
      if meta and meta.__text then value, kind = meta.__text(value), "string" end
      if kind ~= "string" and kind ~= "number" and kind ~= "boolean" then error("SQLite can't hold a " .. kind, 0) end
      out[at] = value
    end
  end
  return out
end

---How many steps of the run loop a statement in this Lua counts for. After about 30 of them,
---a request lets others go on.
local STEPS = 64

local function execute(db, sql, values)
  values = plain(values)
  if db.threaded and host then
    Effect.step(Effect.currentFiber(), STEPS)
    -- Going to a thread and back takes longer than most reads.
    turn(db, nil, identity)
    local result = native.short(db.address, sql, values, host)
    if result then return result end
  end
  return request(db, nil, identity, "execute", db.address, sql, values)
end

---The same as a step in the trace, which has the statement but never the values.
local function traced(db, sql, values)
  return log.step(function() return (sql:gsub("%s+", " "):gsub("^ ", ""):gsub(" $", "")) end, function()
    local result = execute(db, sql, values)
    log.annotate({ rows = #result.rows > 0 and #result.rows or nil, changed = result.changed > 0 and result.changed or nil })
    return result
  end)
end

-- Transactions --------------------------------------------------------------------------

local function enter(db, wait)
  local parent = turn(db, nil, wait)
  parent.inner = { db = db, parent = parent, waiting = {}, inside = parent ~= db.bottom }
  return parent.inner
end

local function leave(level)
  level.done = true
  level.parent.inner = nil
  wakeAll(level.parent)
end

local function begin(level, wait)
  -- Taking the lock for writing at once avoids a failure halfway.
  local sql = level.inside and "SAVEPOINT joon" or "BEGIN IMMEDIATE"
  request(level.db, level, wait, "execute", level.db.address, sql, {})
  level.begun = true
end

local function finish(level, exit)
  local db = level.db
  local function rollback()
    return Effect.exit(gen(function() request(db, level, identity, "rollback", db.address, level.inside) end))
  end
  return gen(function()
    -- A task from `start` can still be in a transaction inside this one.
    while level.inner do awaitFree(level, identity) end
    local result = exit
    if level.begun and exit._op ~= "Success" then
      result = run(rollback())
    elseif level.begun then
      result = run(Effect.exit(gen(function()
        request(db, level, identity, "execute", db.address, level.inside and "RELEASE joon" or "COMMIT", {})
      end)))
      if result._op ~= "Success" then run(rollback()) end
    end
    leave(level)
    if level.begun then run(result) end
  end)
end

local function transaction(db, body)
  return Effect.uninterruptibleMask(function(restore)
    -- Only the waiting before it can be interrupted, so what begins also ends.
    return gen(function() return enter(db, restore) end):flatMap(function(level)
      return gen(function() begin(level, restore) end)
        :flatMap(function() return restore(current:locally(gen(body), level)) end)
        :onExit(function(exit) return finish(level, exit) end)
    end)
  end)
end

-- Connections -----------------------------------------------------------------------------

---Unused connections by path. Without nginx there is nothing to keep them for.
local idle = {}

---Whether nginx has the threads. Found out once for each worker.
local threads

local function hasThreads()
  if not (worker.possible() and native.threadsafe()) then return false end
  if host then return true end
  if threads == nil then
    local ngx = rawget(_G, "ngx")
    local ok, problem = worker.run("luajoon.sqlite_native", "threadsafe")
    threads = ok
    if not ok then
      ngx.log(ngx.WARN, "luajoon: SQLite holds up this worker, without `thread_pool ", worker.POOL, " threads=8;`: ", problem)
    end
  end
  return threads
end

local function acquire(path)
  local problem = native.load()
  if problem then return run(fail(problem)) end
  local kept = idle[path] and table.remove(idle[path])
  local db = { path = path, bottom = { waiting = {} }, waiting = {}, threaded = hasThreads() }
  if kept then
    db.address, db.guard = kept.address, kept.guard
    return db
  end
  local opened = Effect.catchAll(gen(function() return request(db, db.bottom, identity, "open", path) end), function(err)
    return fail("can't open " .. path .. ": " .. err.message)
  end)
  db.address = run(opened).address
  db.guard = native.guard(db.address)
  -- nginx's threads can't share them.
  if host or not db.threaded then native.keepStatements(db.address) end
  -- With this log, readers and the writer don't stand in each other's way.
  execute(db, "PRAGMA journal_mode = WAL")
  execute(db, "PRAGMA foreign_keys = ON")
  return db
end

local function release(db)
  local path = db.path
  local private = path == "" or path == ":memory:" or path:find("mode=memory", 1, true)
  local kept = idle[path] or {}
  if (host or rawget(_G, "ngx")) and not private and #kept < MAX_IDLE and not native.inTransaction(db.address) then
    idle[path] = kept
    kept[#kept + 1] = { address = db.address, guard = db.guard }
  else
    native.release(db.guard)
    native.dropStatements(db.address)
    request(db, { waiting = {} }, identity, "close", db.address)
  end
  db.closed = true
end

---@param path string
function sqlite.open(path)
  local db = run(Effect.acquireRelease(gen(function() return acquire(path) end), function(db)
    return gen(function() release(db) end)
  end))
  return {
    query = function(sql, values) return traced(db, sql, values).rows end,
    execute = function(sql, values) return traced(db, sql, values).changed end,
    -- Like `query`, for what the runtime looks at all the time, which isn't worth a step.
    quiet = function(sql, values) return execute(db, sql, values).rows end,
    script = function(sql)
      while sql:find("%S") do sql = request(db, nil, identity, "first", db.address, sql).rest end
    end,
    transaction = function(body)
      return log.step("transaction", function() return run(transaction(db, body)) end)
    end,
  }
end

return sqlite
