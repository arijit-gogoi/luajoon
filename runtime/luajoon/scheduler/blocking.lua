-- The scheduler behind `rt.main` until the luv adapter exists (milestone M4).
-- Plain Lua can't sleep, so waiting for a timer keeps the CPU busy.

local TestScheduler = require("luajoon.scheduler.test")

local BlockingScheduler = setmetatable({}, { __index = TestScheduler })
BlockingScheduler.__index = BlockingScheduler

function BlockingScheduler.new()
  local self = TestScheduler.new()
  self.maxFlushTasks = math.huge
  return setmetatable(self, BlockingScheduler)
end

function BlockingScheduler:now() return os.clock() * 1000 end

---Run until `done()` is true or nothing is left to run.
function BlockingScheduler:runUntil(done)
  self:flush()
  while not done() and self.timers[1] do
    local timer = self.timers[1]
    while self:now() < timer.due do end
    table.remove(self.timers, 1)
    timer.task()
    self:flush()
  end
end

return BlockingScheduler
