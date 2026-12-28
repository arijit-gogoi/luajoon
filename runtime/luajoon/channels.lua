-- Channels between the fibers of a program, for .joon programs. Declared in lib/channels.d.joon.
--
-- A value that `send` has put in stays in `values` until a fiber takes it. Whoever waits to
-- receive is only woken and then looks again, so a fiber that is interrupted just after it was woken
-- can't take a value with it. Whoever waits to send leaves the value here, and
-- `receive` puts it in as soon as there is room, so the values of one sender stay in order.

local collections = require("luajoon.collections")
local Effect = require("luajoon.effect")

local run = Effect.run

local channels = {}

---@class luajoon.Channel
---@field max integer how many values it holds
---@field values table a queue
---@field receivers table a set of functions that wake those who wait for a value, in order
---@field senders table a set of `{ value, resume }` of those who wait for room, in order
---@field closed boolean
---@field owner table? the scheduler that all its fibers belong to
local Channel = {}
Channel.__index = Channel

local function first(set) return set:each()() end

---Two requests of a server are only sometimes in the same Lua, so a channel between them would work
---in a test and then lose values.
local function enter(self)
  local fiber = Effect.currentFiber()
  Effect.step(fiber)
  local owner = fiber.scheduler
  -- A test clock is in front of the real one.
  while owner.real do owner = owner.real end
  self.owner = self.owner or owner
  if self.owner ~= owner then
    error("a channel can't be shared between requests, which may be in different Luas; "
      .. "use `luajoon.jobs`, `luajoon.pubsub` or `luajoon.shared`", 0)
  end
end

local function wakeReceiver(self)
  local wake = self.values:size() > 0 and first(self.receivers)
  if not wake then return end
  self.receivers:remove(wake)
  wake()
end

local function put(self, value)
  self.values:push(value)
  wakeReceiver(self)
end

local function closed() return Effect.fail({ _tag = "luajoon.channels/Closed" }) end

---@param value any
function Channel:send(value)
  if value == nil then error("a channel can't hold nil", 0) end
  enter(self)
  if self.closed then return run(closed()) end
  -- If others wait to send, it is full.
  if self.values:size() < self.max then return put(self, value) end
  run(Effect.async(function(resume)
    local sender = { value = value, resume = resume }
    self.senders:add(sender)
    return function() self.senders:remove(sender) end
  end))
end

---The next value, or nil if it is closed and empty.
function Channel:receive()
  enter(self)
  while true do
    local value = self.values:pop()
    if value ~= nil then
      local sender = first(self.senders)
      if sender then
        self.senders:remove(sender)
        put(self, sender.value)
        sender.resume(Effect.void)
      end
      return value
    end
    if self.closed then return nil end
    run(Effect.async(function(resume)
      local function wake() resume(Effect.void) end
      self.receivers:add(wake)
      return function()
        -- If it was woken, the value is for the next one.
        if not self.receivers:remove(wake) then wakeReceiver(self) end
      end
    end))
  end
end

function Channel:each()
  return function() return self:receive() end
end

function Channel:close()
  if self.closed then return end
  self.closed = true
  local receivers, senders = self.receivers:toList(), self.senders:toList()
  self.receivers:clear()
  self.senders:clear()
  for _, wake in ipairs(receivers) do wake() end
  for _, sender in ipairs(senders) do sender.resume(closed()) end
end

function Channel:size() return self.values:size() end

---@param max integer
function channels.newChannel(max)
  if not (max >= 1 and max < math.huge and max % 1 == 0) then
    error("the size of a channel must be a whole number from 1, not " .. tostring(max), 0)
  end
  return setmetatable({
    max = max,
    values = collections.newQueue(),
    receivers = collections.newSet(),
    senders = collections.newSet(),
    closed = false,
  }, Channel)
end

return channels
