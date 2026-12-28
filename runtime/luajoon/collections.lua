-- Data structures for .joon programs, declared in lib/luajoon.d.joon. Only `load` of a
-- cache waits, so other fibers never see one half changed.

local clock = require("luajoon.clock")
local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")
local host = require("luajoon.host")
local json = require("luajoon.json")

local collections = {}

---Something with methods, which shows as `Name(size)` when printed.
local function class(name)
  local methods = {}
  local meta = {
    __index = methods,
    __tostring = function(self) return ("%s(%d)"):format(name, self:size()) end,
  }
  return methods, meta
end

---Nil would look the same as nothing at all, and Lua has no such key.
local function present(value, what)
  if value == nil then error(what .. " can't hold nil", 3) end
  return value
end

local function key(value, what)
  if present(value, what) ~= value then error(what .. " can't find NaN again", 3) end
  return value
end

---A copy of an iterator's first values.
local function collect(iterator)
  local out = {}
  for value in iterator do out[#out + 1] = value end
  return out
end

-- Entries in order -------------------------------------------------------------------

-- Sets, ordered maps and caches are circles of nodes that start and end at `ends`, with
-- a table that finds the node of a key. So every change takes the same time, whatever
-- the size.

local function entries(meta)
  local ends = {}
  ends.next, ends.prev = ends, ends
  return setmetatable({ nodes = {}, ends = ends, count = 0 }, meta)
end

local function link(self, node)
  local ends = self.ends
  local last = ends.prev
  node.prev, node.next = last, ends
  last.next, ends.prev = node, node
end

local function unlink(node)
  node.prev.next, node.next.prev = node.next, node.prev
end

local function put(self, k, value)
  local node = { key = k, value = value }
  self.nodes[k] = node
  self.count = self.count + 1
  link(self, node)
  return node
end

local function drop(self, node)
  self.nodes[node.key] = nil
  self.count = self.count - 1
  unlink(node)
  -- A loop that has stopped at this node goes back from here to one that is left.
  node.removed = true
end

local function remove(self, k)
  local node = k ~= nil and self.nodes[k]
  if not node then return false end
  drop(self, node)
  return true
end

local function clear(self)
  local ends = self.ends
  local node = ends.next
  while node ~= ends do
    node.removed, node.prev = true, ends
    node = node.next
  end
  ends.next, ends.prev = ends, ends
  self.nodes, self.count = {}, 0
end

---The program may change `self` during the loop. It then skips what was removed and
---reaches what was added.
local function each(self)
  local ends = self.ends
  local node = ends
  return function()
    if not node then return nil end
    while node.removed do node = node.prev end
    node = node.next
    if node == ends then
      node = nil
      return nil
    end
    return node.key, node.value
  end
end

local function has(self, k) return k ~= nil and self.nodes[k] ~= nil end
local function size(self) return self.count end

-- Set --------------------------------------------------------------------------------

local Set, setMeta = class("Set")

---@param items any[]?
function collections.newSet(items)
  local self = entries(setMeta)
  for _, item in ipairs(items or {}) do self:add(item) end
  return self
end

Set.has, Set.remove, Set.clear, Set.size = has, remove, clear, size

function Set:add(item)
  if self.nodes[key(item, "a set")] then return false end
  put(self, item)
  return true
end

function Set:each()
  local step = each(self)
  return function() return (step()) end
end

function Set:toList() return collect(self:each()) end

function Set:union(other)
  local out = collections.newSet()
  for item in self:each() do out:add(item) end
  for item in other:each() do out:add(item) end
  return out
end

local function filter(self, other, wanted)
  local out = collections.newSet()
  for item in self:each() do
    if other:has(item) == wanted then out:add(item) end
  end
  return out
end

function Set:intersection(other) return filter(self, other, true) end
function Set:difference(other) return filter(self, other, false) end

function Set:isSubsetOf(other)
  if self.count > other.count then return false end
  for item in self:each() do
    if not other:has(item) then return false end
  end
  return true
end

-- Ordered map ------------------------------------------------------------------------

local OrderedMap, mapMeta = class("OrderedMap")

function collections.newOrderedMap() return entries(mapMeta) end

OrderedMap.has, OrderedMap.remove, OrderedMap.clear, OrderedMap.size = has, remove, clear, size
OrderedMap.each = each

function OrderedMap:get(k)
  local node = k ~= nil and self.nodes[k]
  if node then return node.value end
  return nil
end

function OrderedMap:set(k, value)
  local node = self.nodes[key(k, "an ordered map")]
  present(value, "an ordered map")
  if node then node.value = value else put(self, k, value) end
end

function OrderedMap:keys() return collect(each(self)) end

function OrderedMap:values()
  local out = {}
  for _, value in each(self) do out[#out + 1] = value end
  return out
end

-- Cache ------------------------------------------------------------------------------

-- The entry used longest ago comes first. `expires` of a node is when it gets too old, and nil
-- if it never does. It is dropped once something looks for it, so nothing runs meanwhile.

local Cache, cacheMeta = class("Cache")

local uv

---Seconds, by a clock that goes back only where nothing better is known.
local function instant()
  local test = clock.running
  if host then return (test and test:now() or host.clock()) / 1000 end
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.now then
    ngx.update_time()
    return ngx.now()
  end
  if uv == nil then
    local ok, found = pcall(require, "luv")
    uv = ok and found or false
  end
  if uv then return test and test:now() / 1000 or uv.hrtime() / 1e9 end
  return test and test:wall() / 1000 or os.time()
end

local function lifetime(seconds)
  if seconds ~= nil and not (seconds > 0) then error("a cache keeps entries for more than 0 seconds", 3) end
  return seconds
end

---The node of a key, unless it is too old.
local function fresh(self, k)
  local node = k ~= nil and self.nodes[k]
  if not node then return nil end
  if node.expires and node.expires <= instant() then
    drop(self, node)
    return nil
  end
  return node
end

local function used(self, node)
  unlink(node)
  link(self, node)
end

---@param limit number
---@param seconds number? how long `set` keeps an entry, unless it says otherwise
function collections.newCache(limit, seconds)
  if limit < 1 or limit % 1 ~= 0 then error("a cache needs a whole number of at least 1 as its limit", 2) end
  local self = entries(cacheMeta)
  self.limit, self.seconds = limit, lifetime(seconds)
  -- What `load` is loading, by key.
  self.loads = {}
  return self
end

-- A change of an entry also counts for one that is being loaded: what comes of that may
-- be from before the change, so it isn't kept.

function Cache:clear()
  self.loads = {}
  clear(self)
end

-- This doesn't count as use.
function Cache:has(k) return fresh(self, k) ~= nil end

function Cache:remove(k)
  if k ~= nil and self.loads[k] then self.loads[k] = nil end
  return fresh(self, k) ~= nil and remove(self, k)
end

function Cache:size()
  -- Without a time limit there is nothing to look for.
  if self.timed then
    local now, node = instant(), self.ends.next
    while node ~= self.ends do
      if node.expires and node.expires <= now then drop(self, node) end
      node = node.next
    end
  end
  return self.count
end

function Cache:get(k)
  local node = fresh(self, k)
  if not node then return nil end
  used(self, node)
  return node.value
end

function Cache:set(k, value, seconds)
  local node = self.nodes[key(k, "a cache")]
  present(value, "a cache")
  seconds = lifetime(seconds) or self.seconds
  self.loads[k] = nil
  if node then
    node.value = value
    used(self, node)
  else
    if self.count >= self.limit then drop(self, self.ends.next) end
    node = put(self, k, value)
  end
  node.expires = seconds and instant() + seconds
  if seconds then self.timed = true end
end

---Which load a fiber waits for.
local waitsFor = setmetatable({}, { __mode = "k" })

---An effect that gives the exit of a load that another fiber does, maybe one of another
---request.
local function outcome(load)
  return Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      if load.exit then return resume(Exit.succeed(load.exit)) end
      -- Otherwise the request would end, because nothing of its own can wake it. A program
      -- that waits for itself has to end like that.
      local scheduler, release = fiber.scheduler, nil
      if scheduler ~= load.fiber.scheduler and scheduler.hold then release = scheduler:hold() end
      waitsFor[fiber] = load
      local at = #load.waiting + 1
      local function stop()
        if not load.waiting[at] then return end
        load.waiting[at] = false
        waitsFor[fiber] = nil
        if release then release() end
      end
      load.waiting[at] = function()
        resume(Exit.succeed(load.exit))
        stop()
      end
      return stop
    end)
  end)
end

---An effect that loads an entry and tells those who wait for it.
local function start(self, k, body, seconds)
  -- Not yet in `loads`: the fiber could be interrupted before this begins.
  local load = { waiting = {} }
  return Effect.onExit(Effect.gen(function()
    -- Others may have run meanwhile.
    if self.loads[k] or fresh(self, k) then return Cache.load(self, k, body, seconds) end
    load.fiber = Effect.currentFiber()
    self.loads[k] = load
    local value = present(body(), "a cache")
    if self.loads[k] == load then self:set(k, value, seconds) end
    return value
  end), function(exit)
    load.exit = exit
    if self.loads[k] == load then self.loads[k] = nil end
    for _, wake in ipairs(load.waiting) do
      if wake then wake() end
    end
  end)
end

---The entry, or what `body` gives, which is kept. Those who ask meanwhile wait for it
---and get the same value or failure. If the fiber that loads is interrupted, because
---its visitor left, the next of them loads.
function Cache:load(k, body, seconds)
  key(k, "a cache")
  lifetime(seconds)
  while true do
    local node = fresh(self, k)
    if node then
      used(self, node)
      return node.value
    end
    local load = self.loads[k]
    if not load then return Effect.run(start(self, k, body, seconds)) end
    local own, other = Effect.currentFiber(), load
    while other do
      if other.fiber == own then error("loading an entry of a cache waits for itself", 2) end
      other = waitsFor[other.fiber]
    end
    local exit = Effect.run(outcome(load))
    if exit._op == "Success" or not Cause.hasInterrupts(exit.cause) then return Effect.run(exit) end
  end
end

-- Queue ------------------------------------------------------------------------------

local Queue, queueMeta = class("Queue")

---@param items any[]?
function collections.newQueue(items)
  -- `items[first]` to `items[last]`. Both only grow, so that a loop can go on after
  -- a change.
  local self = setmetatable({ items = {}, first = 1, last = 0 }, queueMeta)
  for _, item in ipairs(items or {}) do self:push(item) end
  return self
end

function Queue:push(item)
  self.last = self.last + 1
  self.items[self.last] = present(item, "a queue")
end

function Queue:pop()
  if self.first > self.last then return nil end
  local item = self.items[self.first]
  self.items[self.first] = nil
  self.first = self.first + 1
  return item
end

function Queue:peek() return self.items[self.first] end
function Queue:size() return self.last - self.first + 1 end

function Queue:clear() self.items, self.first = {}, self.last + 1 end

function Queue:each()
  local at = 0
  return function()
    at = math.max(at + 1, self.first)
    return self.items[at]
  end
end

function Queue:toList() return collect(self:each()) end

-- Priority queue ---------------------------------------------------------------------

-- A binary heap: no item comes before its parent, which is at half its place. Changes
-- only ever swap items, so a bug in `before` can't lose one.

local PriorityQueue, priorityMeta = class("PriorityQueue")

---@param before fun(a: any, b: any): boolean
---@param items any[]?
function collections.newPriorityQueue(before, items)
  local self = setmetatable({ heap = {}, count = 0, added = 0, before = before }, priorityMeta)
  for _, item in ipairs(items or {}) do self:push(item) end
  return self
end

---Of two equal items, the one added first is first.
local function sooner(self, a, b)
  if self.before(a.item, b.item) then return true end
  return a.number < b.number and not self.before(b.item, a.item)
end

function PriorityQueue:push(item)
  present(item, "a priority queue")
  local heap = self.heap
  self.added, self.count = self.added + 1, self.count + 1
  local at = self.count
  heap[at] = { item = item, number = self.added }
  while at > 1 do
    local parent = math.floor(at / 2)
    if not sooner(self, heap[at], heap[parent]) then break end
    heap[at], heap[parent] = heap[parent], heap[at]
    at = parent
  end
end

function PriorityQueue:pop()
  local heap, count = self.heap, self.count
  if count == 0 then return nil end
  local top = heap[1].item
  heap[1] = heap[count]
  heap[count] = nil -- on its own line, because with one item both are the same place
  count = count - 1
  self.count = count
  local at = 1
  while at * 2 <= count do
    local child = at * 2
    if child < count and sooner(self, heap[child + 1], heap[child]) then child = child + 1 end
    if not sooner(self, heap[child], heap[at]) then break end
    heap[at], heap[child] = heap[child], heap[at]
    at = child
  end
  return top
end

function PriorityQueue:peek()
  local top = self.heap[1]
  return top and top.item
end

function PriorityQueue:size() return self.count end
function PriorityQueue:clear() self.heap, self.count = {}, 0 end

function PriorityQueue:toList()
  local copy = setmetatable({ heap = {}, count = self.count, before = self.before }, priorityMeta)
  for i, node in ipairs(self.heap) do copy.heap[i] = node end
  local out = {}
  for i = 1, self.count do out[i] = copy:pop() end
  return out
end

-- JSON -------------------------------------------------------------------------------

json.lists[setMeta], json.lists[queueMeta], json.lists[priorityMeta] = Set.toList, Queue.toList, PriorityQueue.toList
json.objects[mapMeta] = each

return collections
