-- Postgres for .joon programs, declared in lib/clients.d.joon. The server has the
-- connections, in server/src/postgres/, and all Luas share them. This part says which of them a
-- statement uses: any, or in a transaction the one that belongs to it. See turns.lua.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local log = require("luajoon.log")
local NULL = require("luajoon.json").NULL
local turns = require("luajoon.turns")
require("luajoon.scope") -- adds acquireRelease

local gen, run = Effect.gen, Effect.run

---The most connections to one database, and how many seconds to wait for one.
local CONNECTIONS, PATIENCE = 10, 30

local postgres = {}

local function identity(x) return x end

local function fail(message, code, constraint)
  return Effect.fail({
    _tag = "luajoon.postgres/PostgresError",
    message = message,
    code = code,
    constraint = constraint,
  })
end

-- Doing the work ----------------------------------------------------------------------

---Wait for what `start` has begun, and give its results in a table. An interrupt stops it,
---and waits until it has stopped. `done` gets the results at once, even then.
---@param start fun(): integer
---@param done fun(...)?
local function finished(db, start, done)
  return Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      local ended, wake = false, nil
      local id = start()
      fiber.scheduler:expect(id, function(...)
        ended = true
        if done then done(...) end
        if wake then return wake(Effect.void) end
        resume(Effect.succeed({ ... }))
      end)
      return Effect.async(function(stopped)
        if ended then return stopped(Effect.void) end
        wake = stopped
        db.address:stop(id)
      end)
    end)
  end)
end

local LOST = "a statement was interrupted"

---Do something with the connection of the running fiber's transaction, or else with any.
---@param what string "run" or "script"
local function request(db, level, what, sql, values)
  local at = turns.turn(db, level, identity)
  local line = at.line
  if line then line.running = true end
  local result = run(finished(db, function() return db.address[what](db.address, at.lease, sql, values) end, function(...)
    if line then
      line.running = false
      -- After a problem, Postgres does nothing more until the transaction is undone.
      local rows, problem, code = ...
      if not rows and (code or not problem) then at.failed = at.failed or problem or LOST end
      turns.wakeAll(line)
    end
  end))
  if not result[1] then return run(fail(result[2], result[3], result[4])) end
  return result
end

---Copy a value for a statement.
local function plain(value)
  local kind = type(value)
  if value == nil or value == NULL then return nil end
  if kind == "table" then
    local meta = getmetatable(value)
    if meta and meta.__text then return meta.__text(value) end
    if meta then error("Postgres can't hold this table", 0) end
    local out = {}
    for at, item in pairs(value) do out[at] = plain(item) end
    return out
  end
  if kind ~= "string" and kind ~= "number" and kind ~= "boolean" then error("Postgres can't hold a " .. kind, 0) end
  return value
end

local function execute(db, sql, values) return request(db, nil, "run", sql, plain(values or {})) end

---The same as a step in the trace, which has the statement but never the values.
local function traced(db, sql, values)
  return log.step(function() return (sql:gsub("%s+", " "):gsub("^ ", ""):gsub(" $", "")) end, function()
    local result = execute(db, sql, values)
    local rows, changed = #result[1], result[2]
    rows, changed = rows > 0 and rows or nil, changed > 0 and changed or nil
    log.annotate({ rows = rows, changed = changed }, { ["db.response.returned_rows"] = rows, ["luajoon.db.changed_rows"] = changed })
    return result
  end, "client", function() return log.aboutSql("postgresql", sql) end)
end

-- Transactions --------------------------------------------------------------------------

---Get a connection for this level. It is given back in `left`, whatever happens until then.
local function take(db, level, wait, begin)
  local result = run(wait(finished(db, function() return db.address:take(begin) end, function(lease)
    level.lease = lease
  end)))
  if not result[1] then run(fail(result[2], result[3], result[4])) end
end

---What `turns.within` does at the start and the end of a transaction.
local function act(level, what, wait)
  local db, parent = level.db, level.parent
  if what == "begin" and not parent.lease then return take(db, level, wait, true) end
  level.lease = parent.lease or level.lease
  local inner = parent.lease and not parent.session
  if what == "begin" then
    request(db, level, "run", inner and "SAVEPOINT joon" or "BEGIN")
  elseif what == "rollback" then
    local undo = gen(function()
      request(db, level, "script", inner and "ROLLBACK TO joon; RELEASE joon" or "ROLLBACK")
    end)
    run(undo:catchAll(function(err)
      -- Without its connection, the transaction is undone too, and everything around it.
      level.broken, parent.failed = true, err.message
      return Effect.void
    end))
  elseif level.failed then
    -- Postgres would undo it without a word.
    run(fail("the transaction can't be kept, because something in it failed: " .. level.failed
      .. ". What may fail needs a `transaction` of its own inside of it"))
  else
    request(db, level, "run", inner and "RELEASE joon" or "COMMIT")
  end
end

---A connection for `body` alone, without a transaction. It is closed afterwards.
local function hold(level, what, wait)
  if what ~= "begin" then return end
  level.session = true
  take(level.db, level, wait, false)
end

---Give the connection back when a level has ended.
local function left(level, clean)
  if level.lease and not level.parent.lease then level.db.address:give(level.lease, clean and not (level.session or level.broken)) end
end

-- Databases -----------------------------------------------------------------------------

---Addresses that have answered before. A server opens them for every request.
local reached = {}

---@param url string
---@param options table?
function postgres.open(url, options)
  if not (host and host.postgres) then
    return run(fail("Postgres works in `luajoon serve`, `run` and `test`, but not here"))
  end
  options = options or {}
  local size, patience = options.connections or CONNECTIONS, options.patience or PATIENCE
  local db = run(Effect.acquireRelease(gen(function()
    local address, problem = host.postgres(url, size, patience)
    if not address then return run(fail(problem)) end
    return { address = address, bottom = { waiting = {} }, fail = fail, left = left }
  end), function(db)
    return gen(function() db.closed = true end)
  end))
  if not reached[url] then
    execute(db, "SELECT 1")
    reached[url] = true
  end
  return {
    query = function(sql, values) return traced(db, sql, values)[1] end,
    execute = function(sql, values) return traced(db, sql, values)[2] end,
    -- Like `query`, for what the runtime looks at all the time, which isn't worth a step.
    quiet = function(sql, values) return execute(db, sql, values)[1] end,
    script = function(sql) request(db, nil, "script", sql) end,
    -- Like `script`, but never a part of the transaction around it.
    apart = function(sql) request(db, db.bottom, "script", sql) end,
    -- For what the runtime remembers about a database.
    url = url,
    transaction = function(body)
      return log.step("transaction", function() return run(turns.within(db, body, act)) end)
    end,
    -- For postgres_pubsub.lua: what comes on this channel from now on, for pubsub.lua's `source`.
    listen = function(channel)
      local result = run(Effect.withFiber(function(fiber)
        return Effect.async(function(resume)
          local id = db.address:listen(channel)
          fiber.scheduler:expect(id, function(...) resume(Effect.succeed({ ... })) end)
          return function() fiber.scheduler:forget(id) end
        end)
      end))
      if not result[1] then return run(fail(result[2], result[3], result[4])) end
      return result[1]
    end,
    -- Everything in `body` uses the same connection, such as for a lock that belongs to it.
    session = function(body) return run(turns.within(db, body, hold)) end,
  }
end

return postgres
