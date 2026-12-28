-- The scheduler for real programs, on libuv through the `luv` module. Neovim
-- has the same module as `vim.uv`; pass that to `new`.

---@class LuvScheduler
---@field uv table the luv module, for effects that do I/O
local LuvScheduler = {}
LuvScheduler.__index = LuvScheduler

function LuvScheduler.new(uv)
  uv = uv or require("luv")
  local self = setmetatable({ uv = uv, tasks = {}, count = 0, idle = uv.new_idle(), draining = false, timers = {} }, LuvScheduler)
  self.drain = function() self:runBatch() end
  return self
end

local default

---The scheduler shared by everything that doesn't bring its own.
function LuvScheduler.default()
  default = default or LuvScheduler.new()
  return default
end

---Run `task` on the loop's next turn, first in first out.
function LuvScheduler:schedule(task)
  self.count = self.count + 1
  self.tasks[self.count] = task
  -- An active idle handle also keeps the loop from waiting for I/O.
  if self.count == 1 and not self.draining then self.idle:start(self.drain) end
end

-- Tasks added meanwhile wait for the next turn. Otherwise a busy fiber would
-- keep timers and I/O from ever being noticed.
function LuvScheduler:runBatch()
  local tasks, count = self.tasks, self.count
  self.tasks, self.count = {}, 0
  self.draining = true
  for i = 1, count do tasks[i]() end
  self.draining = false
  if self.count == 0 then self.idle:stop() end
end

---Run `task` after `ms` milliseconds. Returns an idempotent cancel function.
function LuvScheduler:after(ms, task)
  local timer = self.uv.new_timer()
  self.timers[timer] = true
  local function close()
    self.timers[timer] = nil
    if not timer:is_closing() then
      timer:stop()
      timer:close()
    end
  end
  self.uv.update_time() -- the loop's clock is stale after long computations
  timer:start(math.ceil(math.max(ms, 0)), 0, function()
    close()
    task()
  end)
  return close
end

function LuvScheduler:now()
  self.uv.update_time()
  return self.uv.now()
end

---The most exact clock there is, in milliseconds, to measure how long something takes.
function LuvScheduler:precise() return self.uv.hrtime() / 1e6 end

---Whether the loop waits for anything but tasks and timers of this scheduler, such as a file.
---Also true until the end of the loop's turn when it has closed something.
function LuvScheduler:busy()
  self.idle:unref()
  for timer in pairs(self.timers) do timer:unref() end
  local busy = self.uv.loop_alive()
  self.idle:ref()
  for timer in pairs(self.timers) do timer:ref() end
  return busy
end

---Run the loop until `done()` is true or nothing is left to wait for.
function LuvScheduler:runUntil(done)
  while not done() and self.uv.loop_alive() do self.uv.run("once") end
end

---Call `handler(name)` on Ctrl+C and on a request to terminate. Returns a
---function that stops listening.
function LuvScheduler:onSignal(handler)
  local signals = {}
  for _, name in ipairs({ "sigint", "sigterm" }) do
    local signal = self.uv.new_signal()
    signal:start(name, function() handler(name) end)
    signal:unref() -- waiting for a signal isn't a reason to keep running
    signals[#signals + 1] = signal
  end
  return function()
    for _, signal in ipairs(signals) do
      signal:stop()
      signal:close()
    end
  end
end

return LuvScheduler
