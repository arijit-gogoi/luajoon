-- Which fiber may use a connection to a database when, for sqlite.lua and postgres.lua.
--
-- A transaction belongs to the fiber that began it and those it started. Others wait until it ends.
-- A `level` is a transaction, or at the bottom the database itself; `inner` is the transaction
-- open in it. Its `line` is the connection, which is `running` while it does something. Levels
-- and lines both have a list of who is `waiting`.
--
-- SQLite has one line, which all levels share. Postgres has none at the bottom: whatever runs
-- there gets any connection, and each transaction has one for itself.

local Effect = require("luajoon.effect")
local FiberRef = require("luajoon.fiber_ref")

local gen, run = Effect.gen, Effect.run

local turns = {}

local current = FiberRef.make(false)

---The level that the running fiber is in.
function turns.level(db)
  local level = current:now()
  while level and (level.db ~= db or level.done) do level = level.parent end
  return level or db.bottom
end

function turns.taken(holder) return holder.inner or holder.running end
local taken = turns.taken

local function awaitFree(holder, wait)
  run(wait(Effect.async(function(resume)
    local function wake() resume(Effect.void) end
    if not taken(holder) then return wake() end
    local waiting = holder.waiting
    waiting[wake] = true
    return function() waiting[wake] = nil end
  end)))
end

function turns.wakeAll(holder)
  local waiting = holder.waiting
  holder.waiting = {}
  for wake in pairs(waiting) do wake() end
end

---Wait for the right to use the connection, and return the level to use it in:
---`level`, or else the running fiber's. `wait` may change the effects that wait.
function turns.turn(db, level, wait)
  while true do
    if db.closed then return run(db.fail("the database is closed")) end
    local at = level or turns.level(db)
    local line = at.line
    if not taken(at) and not (line and taken(line)) then return at end
    awaitFree(taken(at) and at or line, wait)
  end
end

local function enter(db, wait)
  local parent = turns.turn(db, nil, wait)
  local level = { db = db, parent = parent, waiting = {}, inside = parent.begun == true, line = parent.line }
  if level.line then
    parent.inner = level
  else
    level.line = { waiting = {} }
  end
  return level
end

local function leave(level)
  level.done = true
  if level.parent.inner == level then level.parent.inner = nil end
  turns.wakeAll(level.parent)
end

---@param act fun(level: table, what: string, wait: function) does "begin", "commit" or "rollback"
local function finish(level, exit, act)
  local function rollback()
    return Effect.exit(gen(function() act(level, "rollback", function(eff) return eff end) end))
  end
  return gen(function()
    -- A task from `start` can still be in a transaction inside this one.
    while level.inner do awaitFree(level, function(eff) return eff end) end
    local result = exit
    if level.begun and exit._op ~= "Success" then
      result = run(rollback())
    elseif level.begun then
      result = run(Effect.exit(gen(function() act(level, "commit", function(eff) return eff end) end)))
      if result._op ~= "Success" then run(rollback()) end
    end
    if level.db.left then level.db.left(level, result._op == "Success") end
    leave(level)
    if level.begun then run(result) end
  end)
end

---An effect that runs `body` in a level of its own.
---@param db table
---@param body function
---@param act fun(level: table, what: string, wait: function)
function turns.within(db, body, act)
  return Effect.uninterruptibleMask(function(restore)
    -- Only the waiting before it can be interrupted, so what begins also ends.
    return gen(function() return enter(db, restore) end):flatMap(function(level)
      return gen(function()
        act(level, "begin", restore)
        level.begun = true
      end)
        :flatMap(function() return restore(current:locally(gen(body), level)) end)
        :onExit(function(exit) return finish(level, exit, act) end)
    end)
  end)
end

return turns
