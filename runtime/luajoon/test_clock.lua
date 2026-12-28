-- A clock for tests that jumps ahead instead of waiting, for .joon programs. Declared in
-- lib/test_clock.d.joon.
--
-- `withTestClock` puts a scheduler of its own between its fiber and the real one. Tasks still
-- run on the real one, and so does what comes from outside, such as files and databases. Only
-- the timers are kept here. When no task is left and nothing outside is under way, everything
-- waits for time to pass, so the clock jumps to the next timer.

local clock = require("luajoon.clock")
local Effect = require("luajoon.effect")
local time = require("luajoon.time")

---@class luajoon.TestClock
---@field real table the scheduler that runs the tasks
---@field queued integer how many tasks haven't run yet
---@field outside integer how much is under way outside, such as statements of a database
---@field ended boolean whether the body is over, so that time passes by itself again
local TestClock = {}
TestClock.__index = TestClock

---The latest time that any of these clocks has shown, by the real scheduler's. A new one goes on
---from there: what a cache or a limit has kept in one test must not seem to come from the future.
local latest = 0

---What a scheduler has for some modules only, which look for it.
local SHARED = { "uv", "id", "request", "background", "maxOpsBeforeYield" }

---@param real table
---@param start number the time it shows at first, in milliseconds since 1970
function TestClock.new(real, start)
  local began = math.max(real:now(), latest)
  local self = setmetatable({
    real = real,
    time = began,
    ahead = start - began, -- from the scheduler's time to that since 1970
    queued = 0,
    outside = 0,
    timers = {}, -- in the order they fire
    awaited = {}, -- what `expect` counted, by its number
    polling = false,
    ended = false,
  }, TestClock)
  for _, name in ipairs(SHARED) do self[name] = real[name] end
  -- The server's `spawn` only needs `schedule` and `expect`, so it can use those here.
  if real.expect then self.spawn = real.spawn end
  if not real.expect then self.expect, self.forget = false, false end
  if real.spawn and not real.expect then self.spawn = self.spawnThere end
  return self
end

---Run something that belongs to this clock.
function TestClock:enter(task, ...)
  local before = clock.running
  clock.running = self
  task(...)
  clock.running = before
end

function TestClock:schedule(task)
  self.queued = self.queued + 1
  self.real:schedule(function()
    self.queued = self.queued - 1
    self:enter(task)
    self:look()
  end)
end

function TestClock:now()
  if self.ended then return self.time + self.real:now() - self.endedAt end
  return self.time
end

function TestClock:precise() return self:now() end

---Milliseconds since 1970.
function TestClock:wall() return self:now() + self.ahead end

---@param last boolean? whether it comes after all others that are due at that time
function TestClock:after(ms, task, last)
  ms = math.max(ms, 0)
  local timer = { due = self:now() + ms, task = task, last = last or false }
  if self.ended then
    self:startReal(timer)
  else
    local timers = self.timers
    local i = #timers + 1
    while i > 1 do
      local other = timers[i - 1]
      if other.due < timer.due or other.due == timer.due and (last or not other.last) then break end
      i = i - 1
    end
    table.insert(timers, i, timer)
  end
  return function()
    if timer.stop then return timer.stop() end
    for i, other in ipairs(self.timers) do
      if other == timer then return table.remove(self.timers, i) end
    end
  end
end

---Let real time pass for a timer, once the test is over.
function TestClock:startReal(timer)
  timer.stop = self.real:after(timer.due - self:now(), function() self:enter(timer.task) end)
end

---Something outside has begun. Returns a function that ends this.
function TestClock:hold()
  local release = self.real.hold and self.real:hold()
  self.outside = self.outside + 1
  return function()
    self.outside = self.outside - 1
    if release then release() end
  end
end

---@param maybe boolean? whether it may never come, such as a message, so that time can pass meanwhile
function TestClock:expect(id, onDone, maybe)
  if not maybe then
    self.outside = self.outside + 1
    self.awaited[id] = true
  end
  self.real:expect(id, function(...)
    self:arrived(id)
    self:enter(onDone, ...)
    self:look()
  end, maybe)
end

function TestClock:arrived(id)
  if not self.awaited[id] then return end
  self.awaited[id] = nil
  self.outside = self.outside - 1
end

function TestClock:forget(id)
  self:arrived(id)
  self.real:forget(id)
end

---`spawn` for a scheduler that has threads of its own, as in nginx.
function TestClock:spawnThere(body, onDone)
  self.outside = self.outside + 1
  local running = true
  local function finish()
    if running then self.outside = self.outside - 1 end
    running = false
  end
  local stop = self.real:spawn(body, function(...)
    finish()
    self:enter(onDone, ...)
    self:look()
  end)
  return function()
    finish()
    stop()
  end
end

function TestClock:busy() return self.real.busy ~= nil and self.real:busy() end

---If everything waits for time to pass, jump to the next timer.
function TestClock:look()
  while self.queued == 0 and self.outside == 0 and not self.ended and self.timers[1] do
    if self:busy() then return self:lookSoon() end
    local timer = table.remove(self.timers, 1)
    self.time = timer.due
    self:enter(timer.task)
  end
end

---Look again shortly, since work of libuv can end without waking a fiber. It counts what it
---closes until the end of a turn, also this timer, so this lets one go by.
function TestClock:lookSoon()
  if self.polling then return end
  self.polling = true
  local real = self.real
  real:after(1, function()
    real:schedule(function()
      real:schedule(function()
        self.polling = false
        self:look()
      end)
    end)
  end)
end

---The body is over. What it has left running, in a scope around it, goes on in real time.
function TestClock:finish()
  if self.ended then return end
  latest = math.max(latest, self.time)
  self.ended, self.endedAt = true, self.real:now()
  local timers = self.timers
  self.timers = {}
  for _, timer in ipairs(timers) do self:startReal(timer) end
end

local test_clock = {}

---@param body fun(): any
---@param start luajoon.Time?
function test_clock.withTestClock(body, start)
  local real, test
  local begin = Effect.withFiber(function(fiber)
    real = fiber.scheduler
    test = TestClock.new(real, start and start.ms or time.now().ms)
    fiber.scheduler = test
    -- From here on, the fiber's own code runs as a task of the clock.
    return Effect.yieldNow
  end)
  return Effect.run(begin:flatMap(function() return Effect.gen(body) end):onExit(function()
    return Effect.withFiber(function(fiber)
      if not test then return Effect.void end
      test:finish()
      fiber.scheduler = real
      return Effect.yieldNow
    end)
  end))
end

---@param ms number
function test_clock.advance(ms)
  if not (ms >= 0 and ms < math.huge) then error("a clock advances by 0 milliseconds or more, not " .. tostring(ms), 2) end
  Effect.run(Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      return fiber.scheduler:after(ms, function() resume(Effect.void) end, true)
    end)
  end))
end

return test_clock
