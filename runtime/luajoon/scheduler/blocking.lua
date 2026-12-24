-- The scheduler for programs run without luv. Plain Lua can't sleep, so waiting
-- for a timer keeps the CPU busy.

local TestScheduler = require("luajoon.scheduler.test")

local BlockingScheduler = setmetatable({}, { __index = TestScheduler })
BlockingScheduler.__index = BlockingScheduler

function BlockingScheduler.new() return setmetatable(TestScheduler.new(), BlockingScheduler) end

function BlockingScheduler:now() return os.clock() * 1000 end

---Run until `done()` is true or nothing is left to run.
function BlockingScheduler:runUntil(done)
  while not done() and (self.head <= self.tail or self.timers[1]) do
    -- Only what is queued now, so that a busy fiber can't hold up timers.
    for _ = self.head, self.tail do self:runTask() end
    while self.timers[1] and self:now() >= self.timers[1].due do table.remove(self.timers, 1).task() end
  end
end

return BlockingScheduler
