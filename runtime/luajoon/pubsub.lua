-- Messages for all who listen, for .joon programs. Declared in lib/pubsub.d.joon.
--
-- `luajoon serve` has the subscriptions in Rust, in server/src/topics.rs. nginx's workers can't wake
-- each other, so there the messages are in a shared dictionary for a moment, and who listens looks for
-- them. Anywhere else, such as in tests, there is only one Lua, which has them itself.
--
-- Each of the three has `publish(channel, text)` and `subscribe(channel)`. That gives a source:
-- `take()` gives the next text, or nil and whether some were lost; `wait` is an effect that ends
-- when there may be something to take; and `close()`.

local clock = require("luajoon.clock")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local log = require("luajoon.log")
require("luajoon.scope") -- adds acquireRelease

local gen, run = Effect.gen, Effect.run
local unpack = unpack or table.unpack

---The dictionary in nginx.
local NAME = "luajoon_pubsub"
---How many messages, and how many bytes, someone can be behind. The same as in topics.rs.
local MAX_MESSAGES, MAX_BYTES = 1000, 1024 * 1024
---In nginx: how often to look, in milliseconds, how long a message is there, in seconds, and
---how often to look for one that has a number but isn't there yet.
local PAUSE, KEEP, LOOKS = 100, 30, 10

local pubsub = {}

---What the name and the key are together, so that no other name and key give the same.
function pubsub.channel(name, key) return #name .. ":" .. name .. key end

-- In `luajoon serve` ------------------------------------------------------------------

---@param subscription userdata from topics.rs
function pubsub.source(subscription)
  return {
    take = function() return subscription:take() end,
    wait = Effect.withFiber(function(fiber)
      return Effect.async(function(resume)
        local id = subscription:wait()
        fiber.scheduler:expect(id, function() resume(Effect.void) end, true)
        return function() fiber.scheduler:forget(id) end
      end)
    end),
    close = function() subscription:close() end,
  }
end

local hosted = {}

function hosted.publish(channel, text) host.publish(channel, text) end
function hosted.subscribe(channel) return pubsub.source(host.subscribe(channel)) end

-- In nginx ----------------------------------------------------------------------------

local function nginx() return rawget(_G, "ngx") end

local shared = {}

local function dictionary()
  return nginx().shared[NAME] or error("nginx.conf needs `lua_shared_dict " .. NAME .. " 10m;` for `luajoon.pubsub`", 0)
end

---Each channel counts its messages, and the number is in the key of each.
local function numbered(channel, n) return ("%d"):format(n) .. "=" .. channel end

function shared.publish(channel, text)
  local dict = dictionary()
  local n, problem = dict:incr("#" .. channel, 1, 0)
  local ok
  if n then ok, problem = dict:set(numbered(channel, n), text, KEEP) end
  if not ok then error("can't publish: " .. tostring(problem), 0) end
end

function shared.subscribe(channel)
  local dict = dictionary()
  local function count() return dict:get("#" .. channel) or 0 end
  local at, missing, lost = count(), 0, false
  return {
    take = function()
      if lost then return nil, true end
      local last = count()
      if last == at then return nil, false end
      local text = last > at and last - at <= MAX_MESSAGES and dict:get(numbered(channel, at + 1))
      if text then
        at, missing = at + 1, 0
        return text
      end
      -- It gets its number just before it is there. The count itself is gone if memory was short.
      missing = missing + 1
      lost = last < at or last - at > MAX_MESSAGES or missing > LOOKS
      return nil, lost
    end,
    wait = Effect.sleep(PAUSE),
    close = function() lost = true end,
  }
end

-- In this Lua ---------------------------------------------------------------------------

local own = {}
---Who listens, by channel, in order.
local listeners = {}

local function leave(listener)
  local all = listeners[listener.channel] or {}
  for i, other in ipairs(all) do
    if other == listener then table.remove(all, i) end
  end
  if #all == 0 then listeners[listener.channel] = nil end
end

local function wake(listener)
  local waiting = listener.waiting
  listener.waiting = {}
  for resume in pairs(waiting) do resume(Effect.void) end
end

local function lose(listener)
  leave(listener)
  listener.lost, listener.texts, listener.first, listener.last, listener.bytes = true, {}, 1, 0, 0
  wake(listener)
end

function own.publish(channel, text)
  -- A copy, since `lose` takes some out.
  for _, listener in ipairs({ unpack(listeners[channel] or {}) }) do
    local count = listener.last - listener.first + 1
    if count >= MAX_MESSAGES or count > 0 and listener.bytes + #text > MAX_BYTES then
      lose(listener)
    else
      listener.last = listener.last + 1
      listener.texts[listener.last] = text
      listener.bytes = listener.bytes + #text
      wake(listener)
    end
  end
end

function own.subscribe(channel)
  local listener = { channel = channel, texts = {}, first = 1, last = 0, bytes = 0, waiting = {}, lost = false }
  listeners[channel] = listeners[channel] or {}
  table.insert(listeners[channel], listener)
  return {
    take = function()
      if listener.first > listener.last then return nil, listener.lost end
      local text = listener.texts[listener.first]
      listener.texts[listener.first] = nil
      listener.first, listener.bytes = listener.first + 1, listener.bytes - #text
      return text
    end,
    wait = Effect.async(function(resume)
      if listener.lost or listener.first <= listener.last then return resume(Effect.void) end
      listener.waiting[resume] = true
      return function() listener.waiting[resume] = nil end
    end),
    close = function() lose(listener) end,
  }
end

-- Topics --------------------------------------------------------------------------------

---What a subscription gives to the program: the next message each time, and nil at the end.
---@param name string the topic's
---@param read fun(text: string): any
function pubsub.messages(source, name, read)
  return function()
    while true do
      local text, lost = source.take()
      if text then
        return run(gen(function() return read(text) end):catchAll(function(err)
          return gen(function()
            -- Such as from another version of the program. It counts as lost.
            log.logError("a message can't be read", { topic = name, problem = err.message })
            source.close()
          end)
        end))
      end
      if lost then return nil end
      run(source.wait)
    end
  end
end

---Keep a source until the scope ends.
---@param subscribe fun(): table
function pubsub.keep(subscribe)
  return run(Effect.acquireRelease(gen(subscribe), function(source) return Effect.sync(source.close) end))
end

local function way() return host and hosted or nginx() and nginx().shared and shared or own end

---Under a test clock, messages come from this Lua. On their way through the server they could
---be late, because the clock can't see them there.
local function listen(channel) return (clock.running and own or way()).subscribe(channel) end

---@class luajoon.Topic
---@field name string
---@field write fun(message: any): string
---@field read fun(text: string): any
local Topic = {}
Topic.__index = Topic

function Topic:publish(key, message)
  local channel, text = pubsub.channel(self.name, key), self.write(message)
  way().publish(channel, text)
  if way() ~= own and listeners[channel] then own.publish(channel, text) end
end

function Topic:subscribe(key)
  local source = pubsub.keep(function() return listen(pubsub.channel(self.name, key)) end)
  return pubsub.messages(source, self.name, self.read)
end

---@param name string
---@param write fun(message: any): string
---@param read fun(text: string): any
function pubsub.newTopic(name, write, read) return setmetatable({ name = name, write = write, read = read }, Topic) end

return pubsub
