-- Many small questions as one, for `batched` in lib/luajoon.d.joon.
--
-- Fibers that ask at about the same moment join a group, and `ask` runs once for all of its keys. That is
-- as the requests and resolvers of Effect do it, without their cache. A group belongs to one scheduler, which
-- in a server is one request, and to fibers with the same services: another transaction or another
-- database would give other answers.

local Effect = require("luajoon.effect")
local Fiber = require("luajoon.fiber")
local log = require("luajoon.log")

local gen, run = Effect.gen, Effect.run

---The most keys of one group.
local LIMIT = 1000

---Whether two fibers have the same services. The step of the trace that they are in doesn't matter.
local function same(a, b)
  if a == b then return true end
  for id, impl in pairs(a) do
    if id ~= log.SPAN and b[id] ~= impl then return false end
  end
  for id in pairs(b) do
    if id ~= log.SPAN and a[id] == nil then return false end
  end
  return true
end

---@class luajoon.Group
---@field scheduler table
---@field context table<any, any> the services of who asked first
---@field keys any[]
---@field has table<any, true> the same keys
---@field waiting table<integer, fun(eff: table)> who waits, by the order they came in
---@field joined integer how many have come
---@field left integer how many of them have gone
---@field seen integer how many had come at the last look
---@field closed boolean whether nobody can join anymore
---@field fiber Fiber? what runs `ask`

---@param ask fun(keys: any[]): table<any, any>
---@param limit integer?
---@return fun(key: any): any
return function(ask, limit)
  limit = limit or LIMIT
  if not (limit >= 1) then error("the limit of `batched` must be at least 1, but is " .. tostring(limit), 2) end
  ---The groups that can still be joined.
  ---@type luajoon.Group[]
  local open = {}

  ---@param group luajoon.Group
  local function close(group)
    group.closed = true
    for i, other in ipairs(open) do
      if other == group then return table.remove(open, i) end
    end
  end

  local function start(group)
    close(group)
    local fiber = Fiber.fork(group.scheduler, gen(function() return ask(group.keys) end), { context = group.context })
    group.fiber = fiber
    fiber:addObserver(function(exit)
      for i = 1, group.joined do
        local resume = group.waiting[i]
        if resume then resume(exit) end
      end
    end)
  end

  ---Start once everyone had a turn and nobody new has come.
  local function look(group)
    if group.closed then return end
    if group.seen == group.joined then return start(group) end
    group.seen = group.joined
    group.scheduler:schedule(function() look(group) end)
  end

  local function find(fiber)
    for _, group in ipairs(open) do
      if group.scheduler == fiber.scheduler and same(group.context, fiber.context) then return group end
    end
    local group = {
      scheduler = fiber.scheduler, context = fiber.context,
      keys = {}, has = {}, waiting = {}, joined = 0, left = 0, seen = 0, closed = false,
    }
    open[#open + 1] = group
    group.scheduler:schedule(function() look(group) end)
    return group
  end

  ---Wait for the answers of a group. If all who wait are interrupted, so is `ask`.
  local function join(fiber, key)
    return Effect.async(function(resume)
      local group = find(fiber)
      group.joined = group.joined + 1
      local place = group.joined
      group.waiting[place] = resume
      if not group.has[key] then
        group.has[key] = true
        group.keys[#group.keys + 1] = key
        if #group.keys >= limit then start(group) end
      end
      return Effect.suspend(function()
        group.waiting[place] = nil
        group.left = group.left + 1
        if group.left < group.joined then return Effect.void end
        if group.fiber then return group.fiber:interrupt() end
        close(group)
        return Effect.void
      end)
    end)
  end

  return function(key)
    local kind = type(key)
    if kind ~= "string" and kind ~= "number" and kind ~= "boolean" or key ~= key then
      -- Two tables with the same date in them are two keys, so its answer would never be found.
      local what = key ~= key and "not a number" or kind == "table" and "a table" or kind == "nil" and "nil" or "a " .. kind
      error("`batched` needs keys that are texts, numbers or booleans, and this is " .. what, 2)
    end
    return run(Effect.withFiber(function(fiber) return join(fiber, key) end))[key]
  end
end
