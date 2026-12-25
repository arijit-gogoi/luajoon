-- The scheduler for web apps in OpenResty. Each request has its own, and runs
-- its fibers on the request's Lua thread. When there is nothing to run, that
-- thread waits and nginx serves other requests.

local captureDefect = require("luajoon.base").captureDefect
local Cause = require("luajoon.cause")
local Fiber = require("luajoon.fiber")
local secret = require("luajoon.secret")
local TestScheduler = require("luajoon.scheduler.test")

---How long fibers can compute before nginx gets a turn, in milliseconds.
local MAX_BUSY = 10
---How long to wait at a time for something without a deadline, in milliseconds.
local MAX_WAIT = 60000

---@class OpenRestyScheduler: TestScheduler
---@field pending integer how many calls of `spawn` are still running, and of `hold`
---@field watching boolean whether nginx tells when the client leaves
---@field streaming boolean whether part of the response has been sent, but not all
local OpenRestyScheduler = setmetatable({}, { __index = TestScheduler })
OpenRestyScheduler.__index = OpenRestyScheduler

function OpenRestyScheduler.new(ngx)
  local self = setmetatable(TestScheduler.new(), OpenRestyScheduler)
  self.ngx = ngx
  self.wakeup = require("ngx.semaphore").new(0)
  self.waiting = false
  self.pending = 0
  self.watching = false
  self.streaming = false
  return self
end

function OpenRestyScheduler:now()
  self.ngx.update_time() -- nginx's clock stands still while Lua runs
  return self.ngx.now() * 1000
end

function OpenRestyScheduler:schedule(task)
  TestScheduler.schedule(self, task)
  if self.waiting then
    self.waiting = false
    self.wakeup:post(1)
  end
end

---Run plain Lua code on an nginx thread of its own, and then call
---`onDone(ok, result)`. Returns a function that stops it.
function OpenRestyScheduler:spawn(body, onDone)
  local running = true
  self.pending = self.pending + 1
  local function finish()
    running = false
    self.pending = self.pending - 1
  end
  local thread = self.ngx.thread.spawn(function()
    local ok, result = xpcall(body, captureDefect)
    finish()
    onDone(ok, result)
  end)
  return function()
    if not running then return end
    finish()
    self.ngx.thread.kill(thread)
  end
end

---Keep the request open while it waits for another one. Returns a function that ends
---this, to be called once.
function OpenRestyScheduler:hold()
  self.pending = self.pending + 1
  return function() self.pending = self.pending - 1 end
end

---Run until `done()` is true or nothing is left to wait for.
function OpenRestyScheduler:runUntil(done)
  local since = self:now()
  while not done() do
    -- Only what is queued now, so that a busy fiber can't hold up timers.
    for _ = self.head, self.tail do self:runTask() end
    while self.timers[1] and self:now() >= self.timers[1].due do table.remove(self.timers, 1).task() end
    local timer = self.timers[1]
    if self.head <= self.tail then
      if self:now() - since > MAX_BUSY then
        self.ngx.sleep(0)
        since = self:now()
      end
    elseif not done() then
      if not timer and self.pending == 0 then return end
      self.waiting = true
      local ms = timer and timer.due - self:now() or MAX_WAIT
      self.wakeup:wait(math.max(ms, 1) / 1000)
      self.waiting = false
      since = self:now()
    end
  end
end

---Run a program's `main` for one request. A failure is logged and answered with
---status 500. If nginx watches for clients that leave
---(`lua_check_client_abort on`), that interrupts `main`.
function OpenRestyScheduler:runMain(eff)
  local ngx = self.ngx
  local fiber = Fiber.fork(self, eff)
  local left = false
  ---Stop, because nobody is there to answer.
  function self.leave()
    if left then return end
    left = true
    fiber:interruptUnsafe()
  end
  self.watching = ngx.on_abort(self.leave) ~= nil
  local function done() return fiber.exit ~= nil end
  self:runUntil(done)
  local stuck = not fiber.exit
  if stuck then
    -- Let it clean up, also because another request may wait for it.
    fiber:interruptUnsafe()
    self:runUntil(done)
  end
  if fiber.exit and fiber.exit._op == "Success" then return end
  if left and fiber.exit and Cause.hasInterruptsOnly(fiber.exit.cause) then return ngx.exit(499) end
  local problem = "main is waiting for something that never happens"
  if fiber.exit and not (stuck and Cause.hasInterruptsOnly(fiber.exit.cause)) then problem = Cause.pretty(fiber.exit.cause) end
  ngx.log(ngx.ERR, "luajoon: ", secret.hide(problem))
  if not ngx.headers_sent then return ngx.exit(500) end
  -- Closes the connection, so that the client can tell that something is missing.
  if self.streaming then return ngx.exit(ngx.ERROR) end
end

return OpenRestyScheduler
