-- The fiber: an explicit stack of frames and the loop that runs it.
-- See docs/DESIGN-fibers.md sections 3 to 5 and 7.

local base = require("luajoon.base")
local Cause = require("luajoon.cause")
local Exit = require("luajoon.exit")

local YIELD, DONE = base.YIELD, base.DONE
local captureDefect = base.captureDefect

local DEFAULT_MAX_OPS = 2048

---@class Fiber
---@field id integer
---@field status "pending"|"running"|"suspended"|"done"
---@field interruptible boolean
---@field interruptCause Cause?
---@field exit table?
---@field children table<Fiber, true>?
---@field context table<string, any>
local Fiber = {}
Fiber.__index = Fiber

local nextId = 0

function Fiber.new(scheduler, opts)
  opts = opts or {}
  nextId = nextId + 1
  return setmetatable({
    id = nextId,
    status = "pending",
    stack = {},
    interruptible = opts.interruptible ~= false,
    interruptCause = nil,
    pendingInterrupt = false,
    suspension = nil,
    exit = nil,
    observers = {},
    children = nil,
    scheduler = scheduler,
    context = opts.context or {},
    opCount = 0,
    maxOps = DEFAULT_MAX_OPS,
  }, Fiber)
end

function Fiber:push(frame)
  self.stack[#self.stack + 1] = frame
end

---Pop frames until one handles `kind` ("onSuccess" or "onFailure").
function Fiber:nextHandler(kind)
  local stack = self.stack
  while true do
    local n = #stack
    if n == 0 then return nil end
    local frame = stack[n]
    stack[n] = nil
    if frame.onPop then
      local override = frame:onPop(self)
      if override then return override, frame end
    end
    local handler = frame[kind]
    if handler then return handler, frame end
  end
end

function Fiber:addObserver(observer)
  self.observers[#self.observers + 1] = observer
end

function Fiber:removeObserver(observer)
  for i, o in ipairs(self.observers) do
    if o == observer then
      table.remove(self.observers, i)
      return
    end
  end
end

---Run `eff` on this fiber until it suspends or finishes.
function Fiber:evaluate(eff)
  if self.exit then return end
  self.suspension = nil
  self.status = "running"
  local exit = self:runLoop(eff)
  if exit == YIELD then
    self.status = "suspended"
    return
  end
  -- Structured concurrency: children exit before the parent publishes its exit.
  if self.children and next(self.children) then
    self.interruptible = false -- shutting down children can't be interrupted
    local children = {}
    for child in pairs(self.children) do children[#children + 1] = child end
    table.sort(children, function(a, b) return a.id < b.id end)
    return self:evaluate(Fiber.interruptAll(children, self.id):flatMap(function() return exit end))
  end
  self:complete(exit)
end

function Fiber:complete(exit)
  self.exit = exit
  self.status = "done"
  local observers = self.observers
  self.observers = {}
  for i = 1, #observers do observers[i](exit) end
end

function Fiber:runLoop(cur)
  local ok, res = xpcall(Fiber.loopBody, captureDefect, self, cur)
  if ok then return res end
  -- A Lua error escaped user code. The frame being processed was already
  -- popped, so restarting with a defect unwinds correctly.
  return self:runLoop(Exit.die(base.defectOf(res)))
end

function Fiber:loopBody(cur)
  local maxOps = self.scheduler.maxOpsBeforeYield or DEFAULT_MAX_OPS
  self.opCount, self.maxOps = 0, maxOps
  while true do
    if self.pendingInterrupt then
      self.pendingInterrupt = false
      if self.interruptible then cur = Exit.failCause(self.interruptCause) end
    end
    self.opCount = self.opCount + 1
    if self.opCount > maxOps then
      -- Fairness: let other fibers run, then continue from here.
      self.scheduler:schedule(function() self:evaluate(cur) end)
      return YIELD
    end
    cur = cur:evaluate(self)
    if cur == YIELD then return YIELD end
    if cur == DONE then return self.finalExit end
  end
end

---Ask the fiber to stop. Doesn't wait; delivery only happens while the fiber is
---interruptible.
function Fiber:interruptUnsafe(byId)
  if self.exit then return end
  self.interruptCause = Cause.combine(self.interruptCause or Cause.empty, Cause.interrupt(byId))
  if not self.interruptible then return end -- delivered when the region ends
  local s = self.suspension
  if self.status == "suspended" and s and not s.resumed then
    s.resumed = true -- win the race against the operation's own resume
    self.scheduler:schedule(function()
      self:evaluate(Exit.failCause(self.interruptCause))
    end)
  else
    self.pendingInterrupt = true
  end
end

---Start `eff` on a new fiber at the scheduler's next tick.
function Fiber.fork(scheduler, eff, opts)
  local fiber = Fiber.new(scheduler, opts)
  scheduler:schedule(function() fiber:evaluate(eff) end)
  return fiber
end

-- Fiber.interruptAll and the effectful methods (join, await, interrupt) are
-- added by effect.lua, because they return effects.

return Fiber
