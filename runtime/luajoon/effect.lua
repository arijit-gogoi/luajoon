-- Effect constructors and combinators. An effect is a table describing work;
-- nothing runs until a fiber runs it.

local base = require("luajoon.base")
local Cause = require("luajoon.cause")
local Exit = require("luajoon.exit")
local Fiber = require("luajoon.fiber")

local YIELD = base.YIELD
local captureDefect, defectOf = base.captureDefect, base.defectOf
local class = base.class
local methods = base.methods
local unpack = unpack or table.unpack

---@class Effect
local Effect = {}

local function identity(x) return x end

-- Frames that change interruptibility ---------------------------------------

local Restore = {}
Restore.__index = Restore

local function failWithInterrupt(_, _, fiber)
  return Exit.failCause(fiber.interruptCause)
end

function Restore:onPop(fiber)
  fiber.interruptible = self.value
  if self.value and fiber.interruptCause then return failWithInterrupt end
end

local function restoreFrame(value) return setmetatable({ value = value }, Restore) end

-- Used as `onPop` by frames whose handler must not be interrupted.
local function enterUninterruptible(_, fiber)
  if fiber.interruptible then
    fiber.interruptible = false
    fiber:push(restoreFrame(true))
  end
end

-- Constructors ----------------------------------------------------------------

Effect.succeed = Exit.succeed
Effect.fail = Exit.fail
Effect.failCause = Exit.failCause
Effect.void = Exit.succeed(nil)

function Effect.die(defect) return Exit.die(defect, debug.traceback("", 2)) end

local Sync = class("Sync")
function Sync:evaluate() return Exit.succeed(self.thunk()) end
---Run a Lua function. An error it raises becomes a defect.
function Effect.sync(thunk) return setmetatable({ thunk = thunk }, Sync) end

local Suspend = class("Suspend")
function Suspend:evaluate() return self.thunk() end
---Build the effect each time it runs.
function Effect.suspend(thunk) return setmetatable({ thunk = thunk }, Suspend) end

local WithFiber = class("WithFiber")
function WithFiber:evaluate(fiber) return self.f(fiber) end
---Build an effect from the fiber running it.
function Effect.withFiber(f) return setmetatable({ f = f }, WithFiber) end

---Fail as if this fiber had been interrupted.
Effect.interrupt = Effect.withFiber(function(fiber) return Exit.interrupt(fiber.id) end)

local Yield = class("Yield")
function Yield:evaluate(fiber)
  fiber.scheduler:schedule(function() fiber:evaluate(Effect.void) end)
  return YIELD
end
---Let other fibers run.
Effect.yieldNow = setmetatable({}, Yield)

-- Sequencing ------------------------------------------------------------------

local FlatMap = class("FlatMap")
function FlatMap:evaluate(fiber)
  fiber:push(self)
  return self.self
end
function FlatMap:onSuccess(value) return self.f(value) end

function Effect.flatMap(eff, f) return setmetatable({ self = eff, f = f }, FlatMap) end

function Effect.map(eff, f)
  return Effect.flatMap(eff, function(value) return Exit.succeed(f(value)) end)
end

---Replace the result with `value`.
function Effect.as(eff, value)
  return Effect.flatMap(eff, function() return Exit.succeed(value) end)
end

---Run `eff`, then `nextEff`, keeping the second result.
function Effect.andThen(eff, nextEff)
  return Effect.flatMap(eff, function() return nextEff end)
end

-- Recovery --------------------------------------------------------------------

local OnFailure = class("OnFailure")
function OnFailure:evaluate(fiber)
  fiber:push(self)
  return self.self
end
function OnFailure:onFailure(cause) return self.f(cause) end

function Effect.catchCause(eff, f) return setmetatable({ self = eff, f = f }, OnFailure) end

---Handle every expected failure. Defects and interrupts pass through.
function Effect.catchAll(eff, f)
  return Effect.catchCause(eff, function(cause)
    local reason = Cause.findFail(cause)
    if reason then return f(reason.error) end
    return Exit.failCause(cause)
  end)
end

---Handle failures whose `_tag` is a key of `handlers`. The key `_` handles any
---failure that has no handler of its own.
function Effect.catchTags(eff, handlers)
  return Effect.catchCause(eff, function(cause)
    local reason = Cause.findFail(cause)
    if reason then
      local err = reason.error
      local handler = type(err) == "table" and handlers[err._tag] or handlers._
      if handler then return handler(err) end
    end
    return Exit.failCause(cause)
  end)
end

function Effect.catchTag(eff, tag, f) return Effect.catchTags(eff, { [tag] = f }) end

---Turn the outcome into a value: always succeeds with an Exit.
function Effect.exit(eff)
  return Effect.catchCause(Effect.map(eff, Exit.succeed), function(cause)
    return Exit.succeed(Exit.failCause(cause))
  end)
end

-- Finalizers ------------------------------------------------------------------

local FinalizerResult = {}
FinalizerResult.__index = FinalizerResult
function FinalizerResult:onSuccess() return self.exit end
function FinalizerResult:onFailure(cause)
  if self.exit._op == "Failure" then
    return Exit.failCause(Cause.combine(self.exit.cause, cause))
  end
  return Exit.failCause(cause)
end

local function runFinalizer(f, exit, fiber)
  fiber:push(setmetatable({ exit = exit }, FinalizerResult))
  return f(exit) or Effect.void
end

local OnExit = class("OnExit")
function OnExit:evaluate(fiber)
  fiber:push(self)
  return self.self
end
OnExit.onPop = enterUninterruptible
function OnExit:onSuccess(value, fiber) return runFinalizer(self.f, Exit.succeed(value), fiber) end
function OnExit:onFailure(cause, fiber) return runFinalizer(self.f, Exit.failCause(cause), fiber) end

---Always run `f(exit)` afterwards, uninterruptibly. It returns an effect or nil.
function Effect.onExit(eff, f) return setmetatable({ self = eff, f = f }, OnExit) end

function Effect.ensuring(eff, finalizer)
  return Effect.onExit(eff, function() return finalizer end)
end

function Effect.onInterrupt(eff, f)
  return Effect.onExit(eff, function(exit)
    if exit._op == "Failure" and Cause.hasInterruptsOnly(exit.cause) then return f(exit.cause) end
  end)
end

-- Interruptibility --------------------------------------------------------------

function Effect.uninterruptible(eff)
  return Effect.withFiber(function(fiber)
    if not fiber.interruptible then return eff end
    fiber.interruptible = false
    fiber:push(restoreFrame(true))
    return eff
  end)
end

function Effect.interruptible(eff)
  return Effect.withFiber(function(fiber)
    if fiber.interruptible then return eff end
    fiber.interruptible = true
    fiber:push(restoreFrame(false))
    if fiber.interruptCause then return Exit.failCause(fiber.interruptCause) end
    return eff
  end)
end

---`body(restore)` runs uninterruptibly; `restore(eff)` returns to the state the
---mask was entered in.
function Effect.uninterruptibleMask(body)
  return Effect.withFiber(function(fiber)
    if not fiber.interruptible then return body(identity) end
    fiber.interruptible = false
    fiber:push(restoreFrame(true))
    return body(Effect.interruptible)
  end)
end

-- Async -------------------------------------------------------------------------

local AsyncCancel = {}
AsyncCancel.__index = AsyncCancel
AsyncCancel.onPop = enterUninterruptible
function AsyncCancel:onFailure(cause)
  local failure = Exit.failCause(cause)
  if not Cause.hasInterrupts(cause) then return failure end
  local cancel = self.cancel
  if type(cancel) == "function" then cancel = Effect.sync(cancel) end
  return Effect.flatMap(cancel, function() return failure end)
end

local Async = class("Async")
function Async:evaluate(fiber)
  local s = { resumed = false, registering = true, sync = nil }
  local function resume(eff)
    if s.resumed then return end
    s.resumed = true
    if s.registering then
      s.sync = eff
      return
    end
    fiber.scheduler:schedule(function() fiber:evaluate(eff) end)
  end
  local ok, cancel = xpcall(self.register, captureDefect, resume)
  s.registering = false
  if not ok then
    s.resumed = true
    return Exit.die(defectOf(cancel))
  end
  if s.sync then return s.sync end
  fiber.suspension = s
  if cancel then fiber:push(setmetatable({ cancel = cancel }, AsyncCancel)) end
  return YIELD
end

---Wait for a callback. `register(resume)` starts the work and returns a
---canceler: a function, an effect, or nil. Only the first `resume(eff)` counts.
function Effect.async(register) return setmetatable({ register = register }, Async) end

function Effect.sleep(ms)
  return Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      return fiber.scheduler:after(ms, function() resume(Effect.void) end)
    end)
  end)
end

-- Services ----------------------------------------------------------------------

---The service provided under `id`. A missing one is a defect: the compiler
---reports it before the program runs.
function Effect.service(id)
  return Effect.withFiber(function(fiber)
    local impl = fiber.context[id]
    if impl == nil then return Effect.die("service not provided: " .. tostring(id)) end
    return Exit.succeed(impl)
  end)
end

local RestoreContext = {}
RestoreContext.__index = RestoreContext
function RestoreContext:onPop(fiber) fiber.context = self.context end

---Run `eff` with `impl` available as service `id`. The previous services return
---afterwards, also on failure.
function Effect.provideService(eff, id, impl)
  return Effect.withFiber(function(fiber)
    fiber:push(setmetatable({ context = fiber.context }, RestoreContext))
    local context = {}
    for k, v in pairs(fiber.context) do context[k] = v end
    context[id] = impl
    fiber.context = context
    return eff
  end)
end

---Run `eff` with exactly the services in `context`.
function Effect.provideContext(eff, context)
  return Effect.withFiber(function(fiber)
    fiber:push(setmetatable({ context = fiber.context }, RestoreContext))
    fiber.context = context
    return eff
  end)
end

-- gen -----------------------------------------------------------------------------

local MARK = {}

---What `gen` runs on. nginx has replaced Lua's own coroutines with some that wait for
---the network, but those can't run inside `require`, as a module's own code does. It
---keeps Lua's under other names.
local coroutines = coroutine
local plainCoroutines = rawget(coroutine, "_create") and {
  create = coroutine._create, resume = coroutine._resume, yield = coroutine._yield, status = coroutine._status,
} or coroutine
---The fiber that runs each coroutine. The fiber leads back to the coroutine, so both
---must be weak.
local genCoroutines = setmetatable({}, { __mode = "kv" })

---The fiber that runs the calling code, or nil outside `Effect.gen`. Unlike
---`withFiber`, it works where nothing can yield, such as in a callback of `table.sort`.
---@return Fiber?
function Effect.currentFiber()
  local co = coroutine.running()
  return co and genCoroutines[co] or nil
end

---Run an effect inside `Effect.gen` and return its result. If the effect fails
---or the fiber is interrupted, this never returns.
function Effect.run(eff)
  local co = coroutine.running()
  if not (co and genCoroutines[co]) then
    error("run() called outside Effect.gen", 2)
  end
  return coroutines.yield(MARK, eff)
end

---Count a step that the running code of `fiber` takes without the run loop. Now and
---then it goes through the loop, which delivers interrupts and lets other fibers run.
---@param size integer? how many of the loop's steps it is worth
local function step(fiber, size)
  local count = fiber.opCount + (size or 1)
  if count >= fiber.maxOps or fiber.pendingInterrupt then
    Effect.run(Effect.void)
  else
    fiber.opCount = count
  end
end

Effect.step = step

---The same as `run(Effect.service(id))`, but mostly without leaving the coroutine.
function Effect.use(id)
  local co = coroutine.running()
  local fiber = co and genCoroutines[co]
  local impl
  if fiber then
    step(fiber)
    impl = fiber.context[id]
  end
  if impl == nil then return Effect.run(Effect.service(id)) end
  return impl
end

---The same as `run(gen(body):provideContext(context):onExit(onExit))`, in the running
---coroutine. The frames are for a failure or interrupt, after which `body` never
---returns. `onExit` can be left out, and gives no effect.
---@param context table<string, any>
---@param body fun(): any
---@param onExit fun(exit: table)?
function Effect.inside(context, body, onExit)
  local co = coroutine.running()
  local fiber = co and genCoroutines[co]
  if not fiber then error("run() called outside Effect.gen", 2) end
  step(fiber)
  local stack, before = fiber.stack, fiber.context
  local bottom = #stack
  if onExit then stack[bottom + 1] = setmetatable({ f = onExit }, OnExit) end
  stack[#stack + 1] = setmetatable({ context = before }, RestoreContext)
  fiber.context = context
  local ok, result = xpcall(body, captureDefect)
  -- The program's own `pcall` must not see it, as with an effect.
  if not ok then return Effect.run(Exit.die(defectOf(result))) end
  -- What `body` pushed is gone when it returns.
  stack[bottom + 2], stack[bottom + 1] = nil, nil
  fiber.context = before
  if onExit then onExit(Exit.succeed(result)) end
  return result
end

---The same as `inside`, with one more service.
function Effect.insideWith(id, impl, body, onExit)
  local fiber = Effect.currentFiber()
  if not fiber then error("run() called outside Effect.gen", 2) end
  local context = {}
  for k, v in pairs(fiber.context) do context[k] = v end
  context[id] = impl
  return Effect.inside(context, body, onExit)
end

local GenFrame = {}
GenFrame.__index = GenFrame

---Go on after the coroutine of `frame` stopped or yielded.
local function step(frame, fiber, ok, a, b)
  local co = frame.co
  if not ok then return Exit.die(a, debug.traceback(co, tostring(a))) end
  if coroutines.status(co) == "dead" then return Exit.succeed(a) end
  if a ~= MARK then
    return Exit.die("Effect.gen: the coroutine yielded without run(); "
      .. "don't call coroutine.yield directly inside gen", debug.traceback(co))
  end
  fiber:push(frame)
  return b
end

function GenFrame:onSuccess(value, fiber)
  return step(self, fiber, coroutines.resume(self.co, value))
end

local function start(body, fiber, ...)
  local co = coroutines.create(body)
  genCoroutines[co] = fiber
  return step(setmetatable({ co = co }, GenFrame), fiber, coroutines.resume(co, ...))
end

local Gen = class("Gen")
function Gen:evaluate(fiber) return start(self.body, fiber, Effect.run) end

---Write effects as straight-line code: `body(run)` calls `run(eff)`.
function Effect.gen(body) return setmetatable({ body = body }, Gen) end

local Attempt = class("Attempt")
function Attempt:evaluate(fiber)
  fiber:push(self)
  return start(self.body, fiber, unpack(self, 1, self.n))
end
function Attempt:onFailure(cause)
  local reason = Cause.findFail(cause)
  if not reason then return Exit.failCause(cause) end
  self.failed, self.error = true, reason.error
  return Exit.succeed(nil)
end

---Call `body` with the arguments, as straight-line code. If it fails, this succeeds, and
---notes that in its own fields `failed` and `error`. So each one is for running once.
function Effect.attempt(body, ...)
  return setmetatable({ body = body, n = select("#", ...), ... }, Attempt)
end

-- Fibers ---------------------------------------------------------------------------

local function fork(eff, opts)
  return Effect.withFiber(function(parent)
    local child = Fiber.fork(parent.scheduler, eff, { context = parent.context })
    if not opts.daemon then
      parent.children = parent.children or {}
      parent.children[child] = true
      child:addObserver(function() parent.children[child] = nil end)
    end
    return Exit.succeed(child)
  end)
end

---Run `eff` on a child fiber, which is interrupted when its parent finishes.
function Effect.fork(eff) return fork(eff, {}) end
---Run `eff` on a fiber that outlives its parent.
function Effect.forkDaemon(eff) return fork(eff, { daemon = true }) end

---Wait for the fiber and return its Exit.
function Fiber:await()
  return Effect.async(function(resume)
    if self.exit then
      resume(Exit.succeed(self.exit))
      return nil
    end
    local function observer(exit) resume(Exit.succeed(exit)) end
    self:addObserver(observer)
    return function() self:removeObserver(observer) end
  end)
end

---Wait for the fiber and take on its outcome.
function Fiber:join() return Effect.flatMap(self:await(), identity) end

function Fiber.interruptAll(fibers, byId)
  return Effect.suspend(function()
    for _, fiber in ipairs(fibers) do fiber:interruptUnsafe(byId) end
    local wait = Effect.void
    for i = #fibers, 1, -1 do wait = Effect.andThen(fibers[i]:await(), wait) end
    return Effect.as(wait, nil)
  end)
end

---Interrupt the fiber and wait until it has exited, including its finalizers.
function Fiber:interrupt()
  return Effect.withFiber(function(current) return Fiber.interruptAll({ self }, current.id) end)
end

---Interrupt the fiber without waiting.
function Fiber:interruptFork()
  return Effect.withFiber(function(current)
    self:interruptUnsafe(current.id)
    return Effect.void
  end)
end

-- Fork every effect, wait until `settle(resume, exit, index)` resumes, then
-- interrupt and await whatever is still running.
local function raceWith(effs, settle)
  return Effect.uninterruptibleMask(function(restore)
    return Effect.withFiber(function(parent)
      local fibers = {}
      local forkAll = Effect.void
      for _, eff in ipairs(effs) do
        forkAll = Effect.andThen(forkAll, Effect.map(Effect.fork(eff), function(fiber)
          fibers[#fibers + 1] = fiber
        end))
      end
      local wait = Effect.async(function(resume)
        for i, fiber in ipairs(fibers) do
          if fiber.exit then
            settle(resume, fiber.exit, i)
          else
            fiber:addObserver(function(exit) settle(resume, exit, i) end)
          end
        end
      end)
      return Effect.onExit(Effect.andThen(forkAll, restore(wait)), function()
        return Fiber.interruptAll(fibers, parent.id)
      end)
    end)
  end)
end

---The first success wins. Fails only if every effect fails, with all causes.
function Effect.raceAll(effs)
  return Effect.suspend(function()
    if #effs == 0 then return Effect.die("raceAll needs at least one effect") end
    local causes, failed = {}, 0
    return raceWith(effs, function(resume, exit, i)
      if exit._op == "Success" then return resume(exit) end
      causes[i] = exit.cause
      failed = failed + 1
      if failed == #effs then
        local all = Cause.empty
        for j = 1, #effs do all = Cause.combine(all, causes[j]) end
        resume(Exit.failCause(all))
      end
    end)
  end)
end

function Effect.race(a, b) return Effect.raceAll({ a, b }) end

---The first effect to finish wins, whether it succeeds or fails.
function Effect.raceFirst(effs)
  return raceWith(effs, function(resume, exit) resume(exit) end)
end

---Succeeds with `{ _tag = "Some", value = v }`, or `{ _tag = "None" }` if `eff`
---took longer than `ms`. A failure of `eff` is passed on at once.
function Effect.timeout(eff, ms)
  return Effect.suspend(function()
    local result = { _tag = "None" }
    return raceWith({
      Effect.map(eff, function(value)
        result = { _tag = "Some", value = value }
        return result
      end),
      Effect.sleep(ms),
    }, function(resume, exit, i)
      if i == 1 then return resume(exit) end
      -- `eff` can still end before the one who waits goes on. What it has taken from
      -- somewhere, such as a channel, would be lost then.
      resume(Effect.suspend(function() return Exit.succeed(result) end))
    end)
  end)
end

---Like `timeout`, but fails with `makeError()` at the deadline.
function Effect.timeoutFail(eff, ms, makeError)
  return Effect.flatMap(Effect.timeout(eff, ms), function(option)
    if option._tag == "Some" then return Exit.succeed(option.value) end
    return Exit.fail(makeError())
  end)
end

-- Collections ------------------------------------------------------------------------

local function forEachSequential(xs, f)
  local out, n = {}, #xs
  local function step(i)
    if i > n then return Exit.succeed(out) end
    return Effect.flatMap(f(xs[i], i), function(value)
      out[i] = value
      return step(i + 1)
    end)
  end
  return step(1)
end

-- Runs up to `limit` fibers at once. The first failure interrupts the rest, and
-- the result waits for them, adding any failures from their cleanup.
local function forEachConcurrent(xs, f, limit, parent)
  return Effect.async(function(resume)
    local out, n = {}, #xs
    local started, running = 0, {}
    local count = 0
    local failure, cancelled

    local function finish()
      if count == 0 then resume(failure and Exit.failCause(failure) or Exit.succeed(out)) end
    end

    local function pump()
      while not failure and not cancelled and started < n and count < limit do
        started = started + 1
        count = count + 1
        local i = started
        local eff = Effect.suspend(function() return f(xs[i], i) end)
        -- In an uninterruptible region, the work is uninterruptible too.
        local fiber = Fiber.fork(parent.scheduler, eff, {
          context = parent.context,
          interruptible = parent.interruptible,
        })
        running[fiber] = true
        fiber:addObserver(function(exit)
          running[fiber] = nil
          count = count - 1
          if exit._op == "Success" then
            out[i] = exit.value
          elseif failure then
            for _, reason in ipairs(exit.cause.reasons) do
              if reason._tag ~= "Interrupt" then failure = Cause.combine(failure, Cause.of(reason)) end
            end
          else
            failure = exit.cause
            for other in pairs(running) do other:interruptUnsafe(parent.id) end
          end
          pump()
          if started == n or failure then finish() end
        end)
      end
    end

    pump()
    return Effect.suspend(function()
      cancelled = true
      local fibers = {}
      for fiber in pairs(running) do fibers[#fibers + 1] = fiber end
      table.sort(fibers, function(a, b) return a.id < b.id end)
      return Fiber.interruptAll(fibers, parent.id)
    end)
  end)
end

---Run `f(x, i)` for every element and collect the results in order. One at a
---time by default; `opts.concurrency` is a number or "unbounded".
---@param opts { concurrency: number|"unbounded"|nil }?
function Effect.forEach(xs, f, opts)
  return Effect.withFiber(function(fiber)
    local limit = opts and opts.concurrency or 1
    if limit == "unbounded" then limit = math.huge end
    if #xs == 0 then return Exit.succeed({}) end
    if limit <= 1 then return forEachSequential(xs, f) end
    return forEachConcurrent(xs, f, limit, fiber)
  end)
end

---Run a list of effects and collect the results in order. Takes the same
---options as `forEach`.
function Effect.all(effs, opts) return Effect.forEach(effs, identity, opts) end

-- Running ---------------------------------------------------------------------------

---Start `eff` on a new root fiber.
function Effect.runFork(eff, scheduler) return Fiber.fork(scheduler, eff) end

---Run `eff` on the luv scheduler, or `opts.scheduler`, and call `opts.onExit`
---with its exit. Returns a function that interrupts it. The caller runs the
---loop, or already does, as in Neovim.
---@param opts { onExit: fun(exit: table)?, scheduler: table? }?
function Effect.runCallback(eff, opts)
  opts = opts or {}
  local scheduler = opts.scheduler or require("luajoon.scheduler.luv").default()
  local fiber = Fiber.fork(scheduler, eff)
  if opts.onExit then fiber:addObserver(opts.onExit) end
  return function() fiber:interruptUnsafe() end
end

---Run `eff` without waiting for time to pass, and return its Exit. It is a
---defect if the effect is still waiting at the end.
function Effect.runSyncExit(eff)
  local scheduler = require("luajoon.scheduler.test").new()
  scheduler.maxFlushTasks = math.huge
  local fiber = Fiber.fork(scheduler, eff)
  -- Nothing in it can wait, so no other fiber runs until it is done.
  local before = coroutines
  coroutines = plainCoroutines
  scheduler:flush()
  coroutines = before
  return fiber.exit or Exit.die("runSync: the effect is waiting for something asynchronous")
end

---Like `runSyncExit`, but returns the value and raises a Lua error on failure.
function Effect.runSync(eff)
  local exit = Effect.runSyncExit(eff)
  if exit._op == "Success" then return exit.value end
  error(Cause.pretty(exit.cause), 2)
end

for _, name in ipairs({
  "flatMap", "map", "as", "andThen", "catchCause", "catchAll", "catchTags", "catchTag", "exit",
  "onExit", "ensuring", "onInterrupt", "uninterruptible", "interruptible", "provideService", "provideContext",
  "fork", "forkDaemon", "race", "timeout", "timeoutFail",
}) do
  methods[name] = Effect[name]
end

return Effect
