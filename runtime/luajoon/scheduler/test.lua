-- A scheduler with a virtual clock, for tests and `runSync`.

---@class TestScheduler
local TestScheduler = {}
TestScheduler.__index = TestScheduler

function TestScheduler.new()
  return setmetatable({
    time = 0,
    head = 1, -- the queue holds tasks[head .. tail]
    tail = 0,
    tasks = {},
    timers = {}, -- ordered by due time, then by insertion
    maxFlushTasks = 1e7,
  }, TestScheduler)
end

---Run `task` on the next tick, first in first out.
function TestScheduler:schedule(task)
  self.tail = self.tail + 1
  self.tasks[self.tail] = task
end

---Run `task` after `ms` milliseconds. Returns an idempotent cancel function.
function TestScheduler:after(ms, task)
  local timer = { due = self:now() + math.max(ms, 0), task = task }
  local i = #self.timers + 1
  while i > 1 and self.timers[i - 1].due > timer.due do i = i - 1 end
  table.insert(self.timers, i, timer)
  return function()
    for j, t in ipairs(self.timers) do
      if t == timer then
        table.remove(self.timers, j)
        return
      end
    end
  end
end

function TestScheduler:now() return self.time end

---The most exact clock there is, in milliseconds, to measure how long something takes.
function TestScheduler:precise() return self:now() end

---Run the oldest task.
function TestScheduler:runTask()
  local task = self.tasks[self.head]
  self.tasks[self.head] = nil
  self.head = self.head + 1
  task()
end

---Run queued tasks until none are left. Never moves the clock.
function TestScheduler:flush()
  local count = 0
  while self.head <= self.tail do
    count = count + 1
    if count > self.maxFlushTasks then error("flush: tasks keep scheduling more tasks") end
    self:runTask()
  end
end

---Move the clock forward, firing timers in order.
function TestScheduler:advance(ms)
  local target = self.time + ms
  self:flush()
  while self.timers[1] and self.timers[1].due <= target do
    local timer = table.remove(self.timers, 1)
    self.time = timer.due
    timer.task()
    self:flush()
  end
  self.time = target
end

---Run until there are no tasks and no timers.
function TestScheduler:runAll()
  self:flush()
  while self.timers[1] do self:advance(self.timers[1].due - self.time) end
end

return TestScheduler
