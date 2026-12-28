-- Limits that all visitors share, for .joon programs. Declared in lib/clients.d.joon.
--
-- `luajoon serve` counts in Rust, and nginx in a shared dictionary. Anywhere else, such
-- as in tests, there is only one Lua, so that counts.

local clock = require("luajoon.clock")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")

---The dictionary in nginx, and the one in `luajoon serve` for `newLimit`.
local NAME = "luajoon_limits"
---Longer keys count by how they begin. nginx can't hold keys of any length.
local MAX_KEY = 1000

-- In nginx, a worker that crashes can't give back its places in a semaphore. So a place lasts
-- only for a time, and the worker makes it last longer as long as it needs it. In seconds.
local LEASE, RENEW = 20, 5
---The longest pause between two looks for a place in nginx, in milliseconds.
local MAX_PAUSE = 50

local limits = {}

local function now()
  return Effect.run(Effect.withFiber(function(fiber) return Effect.succeed(fiber.scheduler:now()) end)) / 1000
end

---Counts in this Lua, with the methods of nginx's dictionaries that `newLimit` needs.
local own = { counts = {}, size = 0, sweep = 1000 }

function own:find(key)
  local entry = self.counts[key]
  if entry and entry.ends > now() then return entry end
end

function own:incr(key, by, _, seconds)
  local entry = self:find(key)
  if not entry then
    if not self.counts[key] then self.size = self.size + 1 end
    entry = { n = 0, ends = now() + seconds }
    self.counts[key] = entry
    if self.size > self.sweep then self:tidy() end
  end
  entry.n = entry.n + by
  return entry.n
end

---Forget what is over, now and then.
function own:tidy()
  local time, size = now(), 0
  for key, entry in pairs(self.counts) do
    if entry.ends <= time then self.counts[key] = nil else size = size + 1 end
  end
  self.size, self.sweep = size, math.max(1000, size * 2)
end

function own:get(key)
  local entry = self:find(key)
  return entry and entry.n
end

function own:ttl(key)
  local entry = self:find(key)
  return entry and entry.ends - now()
end

function own:delete(key)
  if self.counts[key] then self.size = self.size - 1 end
  self.counts[key] = nil
end

local function nginx() return rawget(_G, "ngx") end

local store
local function find()
  -- The others go by real time.
  if clock.running then return own end
  if store then return store end
  if host then
    store = host.dictionary(NAME)
  elseif nginx() and nginx().shared then
    store = nginx().shared[NAME] or error("nginx.conf needs `lua_shared_dict " .. NAME .. " 10m;` for `luajoon.limits`", 0)
  else
    store = own
  end
  return store
end

local function whole(n, what)
  if not (n >= 1 and n < math.huge and n % 1 == 0) then error(what .. " must be a whole number from 1, not " .. tostring(n), 0) end
end

---@param name string
---@param count integer
---@param seconds number
function limits.newLimit(name, count, seconds)
  whole(count, "the count of the limit `" .. name .. "`")
  if not (seconds > 0 and seconds < math.huge) then
    error("the seconds of the limit `" .. name .. "` must be more than 0, not " .. tostring(seconds), 0)
  end
  local function named(key) return (name .. ":" .. key):sub(1, MAX_KEY) end
  return {
    take = function(key)
      key = named(key)
      local taken, problem = find():incr(key, 1, 0, seconds)
      if not taken then error("the limit `" .. name .. "`: " .. tostring(problem), 0) end
      if taken <= count then return count - taken end
      -- A tiny bit less, so that rounding doesn't make 61 seconds of 60.
      local wait = math.max(1, math.ceil((find():ttl(key) or 0) - 0.001))
      return Effect.run(Effect.fail({ _tag = "luajoon.limits/TooMany", limit = name, seconds = wait }))
    end,
    left = function(key) return math.max(0, count - (find():get(named(key)) or 0)) end,
    reset = function(key) find():delete(named(key)) end,
  }
end

-- Semaphores ------------------------------------------------------------------------
--
-- There are three kinds, each with `try()`, which gives a place or nil, `wait`, an effect
-- that waits for one, and `release(place)`.

local function hostSemaphore(name, count)
  local semaphore = {}
  function semaphore.try() return (host.permit(name, count, false)) end
  semaphore.wait = Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      local id, granted = host.permit(name, count, true)
      if granted then return resume(Effect.succeed(id)) end
      fiber.scheduler:expect(id, function() resume(Effect.succeed(id)) end)
      return function()
        fiber.scheduler:forget(id)
        host.release(id)
      end
    end)
  end)
  function semaphore.release(id) host.release(id) end
  return semaphore
end

---The places that this worker of nginx has, by key, each with a text that no other has.
local held = {}
local renewing, takes = false, 0

local function renew(premature)
  if premature then return end
  for key, mine in pairs(held) do
    if find():get(key) == mine then find():set(key, mine, LEASE) end
  end
end

local function nginxSemaphore(name, count)
  local semaphore = {}
  function semaphore.try()
    if not renewing then
      renewing = assert(nginx().timer.every(RENEW, renew))
    end
    takes = takes + 1
    local mine = nginx().worker.pid() .. ":" .. takes
    for i = 1, count do
      local key = "semaphore:" .. i .. ":" .. name
      local ok, problem = find():add(key, mine, LEASE)
      if ok then
        held[key] = mine
        return { key = key, mine = mine }
      end
      if problem ~= "exists" then error("the semaphore `" .. name .. "`: " .. tostring(problem), 0) end
    end
  end
  local function look(pause)
    return Effect.suspend(function()
      local place = semaphore.try()
      if place then return Effect.succeed(place) end
      return Effect.sleep(pause):flatMap(function() return look(math.min(pause * 2, MAX_PAUSE)) end)
    end)
  end
  semaphore.wait = look(1)
  function semaphore.release(place)
    if held[place.key] == place.mine then held[place.key] = nil end
    -- Another may have it, if this worker was stuck for longer than it lasts.
    if find():get(place.key) == place.mine then find():delete(place.key) end
  end
  return semaphore
end

---In this Lua, by name: the size, how many places are free, and who waits, in order.
local semaphores = {}

local function ownSemaphore(name, count)
  local all = semaphores[name]
  if not all then
    all = { size = count, free = count, waiting = {} }
    semaphores[name] = all
  end
  if all.size ~= count then
    error("the semaphore `" .. name .. "` is " .. all.size .. " elsewhere in the program, not " .. count, 0)
  end
  local semaphore = {}
  function semaphore.try()
    if all.free == 0 then return nil end
    all.free = all.free - 1
    return { all = all }
  end
  function semaphore.release(place)
    if not place.all then return end
    place.all = nil
    local nextOne = table.remove(all.waiting, 1)
    if nextOne then nextOne() else all.free = all.free + 1 end
  end
  semaphore.wait = Effect.async(function(resume)
    local place = semaphore.try()
    if place then return resume(Effect.succeed(place)) end
    local function go()
      place = { all = all }
      resume(Effect.succeed(place))
    end
    all.waiting[#all.waiting + 1] = go
    return function()
      -- It may have just got its place.
      if place then return semaphore.release(place) end
      for i, other in ipairs(all.waiting) do
        if other == go then return table.remove(all.waiting, i) end
      end
    end
  end)
  return semaphore
end

---Run `body` with a place from the effect `take`, and give that back whatever happens.
local function with(semaphore, take, body)
  return Effect.run(Effect.uninterruptibleMask(function(restore)
    return restore(take):flatMap(function(place)
      return restore(Effect.gen(body)):ensuring(Effect.sync(function() semaphore.release(place) end))
    end)
  end))
end

---@param name string
---@param count integer
function limits.newSemaphore(name, count)
  whole(count, "the size of the semaphore `" .. name .. "`")
  local semaphore, tested
  local function get()
    if clock.running then
      -- Waiting for a place outside would look as if there was something to wait for.
      tested = tested or ownSemaphore(name, count)
      return tested
    end
    if not semaphore then
      local new = host and hostSemaphore or nginx() and nginx().shared and nginxSemaphore or ownSemaphore
      semaphore = new(name, count)
    end
    return semaphore
  end
  local try = Effect.suspend(function()
    local place = get().try()
    if place then return Effect.succeed(place) end
    return Effect.fail({ _tag = "luajoon.limits/Busy", semaphore = name })
  end)
  return {
    run = function(body) return with(get(), get().wait, body) end,
    tryRun = function(body) return with(get(), try, body) end,
  }
end

-- Visitors --------------------------------------------------------------------------

---The first 64 bits of an IPv6 address, or nil if it isn't one.
local function network(address)
  local front, back = address:match("^([%x:]-)::([%x:.]*)$")
  local groups = {}
  for group in (front or address):gmatch("%x+") do groups[#groups + 1] = group:lower() end
  if front then
    -- `::` stands for as many zeros as are missing. An IPv4 address at the end is two groups.
    local after = {}
    for group in back:gmatch("[%x.]+") do
      after[#after + 1] = group:lower()
      if group:find(".", 1, true) then after[#after + 1] = "0" end
    end
    for _ = 1, 8 - #groups - #after do groups[#groups + 1] = "0" end
    for _, group in ipairs(after) do groups[#groups + 1] = group end
  end
  for i = 1, 4 do groups[i] = (groups[i] or "0"):gsub("^0+(%x)", "%1") end
  return table.concat(groups, ":", 1, 4) .. "::/64"
end

function limits.visitor(request)
  local address = request.address or "unknown"
  local mapped = address:lower():match("^::ffff:(%d+%.%d+%.%d+%.%d+)$")
  if mapped then return mapped end
  if not address:find(":", 1, true) then return address end
  return network(address)
end

return limits
