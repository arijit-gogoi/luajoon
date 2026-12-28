# LuaJoon: fiber and interruption design

Status: implemented in `runtime/luajoon/`. This is Ari's original fiber design,
renamed from Leffect and renumbered to the milestones that the runtime was built in:
M0 effects as data and the run loop, M1 `gen`, `catchTag` and services, M2 fibers,
M3 scopes, `all` and `forEach`, M4 luv, layers and fiber references. Changes made while
building it are marked “Changed”.

This was the proposal for Milestone M2. It is based on Effect v4's runtime
(`effect-smol`, `packages/effect/src/internal/effect.ts`: `FiberImpl`,
`exitFailCause`, `callbackOptions`, `setInterruptible`, `onExitPrimitive`,
`forkUnsafe`) and adapted to Lua.

---

## 0. Summary

- **Effects are data, and exits are effects.** `Success` and `Failure` are both
  the result of a computation and instructions the run loop can evaluate.
- **One stack of frames per fiber.** Every combinator that waits for a result
  (`flatMap`, `catchCause`, `onExit`, a generator, an async canceler, an
  interruptibility restore) pushes itself as a frame. A frame can handle success,
  failure, or both, and can react to being popped (`onPop`).
- **Interruption is a failure with a special rule.** An interrupt is delivered
  by failing the fiber with an `Interrupt` cause. While the fiber is
  interruptible and has been interrupted, recovery handlers are skipped during
  unwinding. Finalizer frames switch the fiber to uninterruptible when popped,
  so they always run.
- **Interruptibility is a flag plus restore frames.** `uninterruptible(e)` sets
  the flag and pushes a frame that restores it. Restoring to interruptible while
  an interrupt is pending delivers it right there.
- **Async is a one-shot suspension with an optional canceler.** The canceler is
  pushed as a frame, so interruption cancels the operation by ordinary
  unwinding.
- **No nested run loops.** Every wakeup (async resume, interrupt of a suspended
  fiber, fork start, yield) goes through `scheduler:schedule`. Only one run
  loop is ever on the Lua stack. This is the main deviation from v4, which
  resumes synchronously for speed. See §14.
- **Structured concurrency.** A fiber publishes its exit only after
  interrupting and awaiting all its children.
- **`gen` on stackful coroutines.** `run(eff)` yields a marked effect to the
  run loop. On failure or interrupt the coroutine is abandoned, never thrown
  into.

---

## 1. Goals and non-goals

**Goals for M2:** fibers, a test scheduler with a virtual clock, `async` with
cancelers, `sleep`, `fork`/`forkDaemon`/`join`/`await`, `interrupt`/
`interruptFork`, `uninterruptible`/`interruptible`/`uninterruptibleMask`,
`onExit`/`ensuring`/`onInterrupt`, `race`/`timeout`, fair yielding, and `gen`.

**Non-goals for M2:** Scope (M3), Layer/FiberRef (M4), tracing and
stack annotations, scheduler priorities, real-host adapters other than test
(luv comes in M4).

---

## 2. Data model

### 2.1 Cause

This follows v4, which replaced Effect 2/3's Sequential/Parallel tree with a
flat list.

```lua
---@alias Reason
---| { _tag: "Fail", error: any }
---| { _tag: "Die", defect: any, trace: string? }
---| { _tag: "Interrupt", fiberId: integer? }

---@class Cause
---@field reasons Reason[]
```

- `Cause.combine(a, b)` concatenates the reason lists. An empty cause is the
  identity.
- Helpers: `hasFails`, `hasInterrupts`, `hasInterruptsOnly`, `findFail`,
  `squash` (pick the most important reason to report).

### 2.2 Exit, also an effect

```lua
{ _op = "Success", value = v }
{ _op = "Failure", cause = c }
```

`Exit.succeed`, `Exit.failCause`, `Exit.fail(e)`, `Exit.die(d, trace)`,
`Exit.interrupt(id)`. Because exits are effects, a frame handler can return an
exit directly, and a finished fiber's exit can be yielded back into another
loop.

### 2.3 Primitive ops for M2

Everything else derives from these.

| `_op`        | Fields            | Evaluate                                      |
|--------------|-------------------|-----------------------------------------------|
| `Success`    | `value`           | pop next `onSuccess` frame                    |
| `Failure`    | `cause`           | pop next `onFailure` frame (with skip rule)   |
| `Sync`       | `thunk`           | `Success(thunk())`                            |
| `Suspend`    | `thunk`           | `thunk()` (lazy effect)                       |
| `FlatMap`    | `self`, `f`       | push self as frame, continue with `self.self` |
| `OnFailure`  | `self`, `f`       | push self as frame (this is `catchCause`)     |
| `OnExit`     | `self`, `f`       | push self as frame (finalizer)                |
| `WithFiber`  | `f`               | `f(fiber)`                                    |
| `Async`      | `register`        | see §6                                        |
| `Yield`      | —                 | reschedule, return `YIELD`                    |
| `Gen`        | `body`            | create coroutine and frame, see §9            |

Each op type is a metatable "class" with `evaluate`, and optionally
`onSuccess`, `onFailure` and `onPop`. Ops that push themselves as frames carry
their own handlers, which avoids allocating a separate frame (v4 does the
same). The exception is ops with per-run state (`Gen`, `Async`), which push a
fresh frame table on each evaluation, because an effect value can run many
times, concurrently.

> If M0 already has a loop with a continuation stack of plain functions,
> moving to this frame protocol is the first M2 task. Do it before writing any
> fiber code.

---

## 3. The frame protocol

```lua
---@class Frame
---@field onSuccess? fun(self: Frame, value: any, fiber: Fiber): Effect
---@field onFailure? fun(self: Frame, cause: Cause, fiber: Fiber): Effect
---@field onPop?     fun(self: Frame, fiber: Fiber): (fun(...): Effect)?
```

- `onPop` runs for every popped frame, on both the success and failure paths,
  before its handler is considered. It can return an override continuation,
  which is used instead of the frame's own handler. This corresponds to v4's
  `contAll`.

### 3.1 Popping a continuation

```lua
-- kind = "onSuccess" | "onFailure"
function Fiber:nextHandler(kind)
  local stack = self.stack
  while true do
    local n = #stack
    if n == 0 then return nil end
    local frame = stack[n]
    stack[n] = nil
    if frame.onPop then
      local override = frame:onPop(self)
      if override then return override end
    end
    local h = frame[kind]
    if h then return h, frame end
  end
end
```

### 3.2 Frame kinds for M2

| Frame                    | onSuccess        | onFailure                     | onPop                                      |
|--------------------------|------------------|-------------------------------|--------------------------------------------|
| `FlatMap`                | `f(value)`       | —                             | —                                          |
| `OnFailure` (catchCause) | —                | `f(cause)`                    | —                                          |
| `OnExit` (finalizer)     | run `f(exit)`, then exit | run `f(exit)`, then combined exit | make uninterruptible, push `Restore(true)` |
| `Restore(b)`             | —                | —                             | set `interruptible = b`; if `b` and interrupted, override to fail with the interrupt |
| `AsyncCancel`            | —                | if interrupted, run cancel, then re-fail | make uninterruptible, push `Restore(true)` |
| `FinalizerResult`        | return original exit | fail with `combine(original, c2)` (or `c2` if original succeeded) | — |
| `Gen`                    | resume coroutine | —                             | —                                          |

`OnExit` and `AsyncCancel` only switch to uninterruptible (and push a restore)
if the fiber is currently interruptible. Otherwise they leave the state alone.

---

## 4. The fiber

```lua
---@class Fiber
---@field id integer
---@field status "pending"|"running"|"suspended"|"done"
---@field stack Frame[]
---@field interruptible boolean
---@field interruptCause Cause?      -- set once interrupted, accumulates interruptors
---@field pendingInterrupt boolean   -- deliver at the next loop step
---@field suspension Suspension?     -- the live async/yield wait, if any
---@field exit Exit?
---@field observers fun(exit: Exit)[]
---@field children table<Fiber, true>?
---@field scheduler Scheduler
---@field opCount integer
```

Fiber IDs are monotonically increasing integers.

---

## 5. The run loop

### 5.1 Entry point

```lua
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
    self.interruptible = false -- shutting down children can't itself be interrupted
    -- exits are effects, so returning `exit` makes it the final instruction
    return self:evaluate(Fiber.interruptAll(self.children, self.id)
      :flatMap(function() return exit end))
  end
  self:complete(exit)
end

function Fiber:complete(exit)
  self.exit = exit
  self.status = "done"
  local obs = self.observers
  self.observers = {}
  for i = 1, #obs do obs[i](exit) end
end
```

`interruptAll(...)` awaits all children, so it suspends. When it
resumes, `evaluate` runs again with `exit` as the final effect. By then the
children are gone, because each child's observer removes it from the set, and
the parent completes.

### 5.2 The loop

```lua
function Fiber:runLoop(cur)
  local ok, res = xpcall(self.loopBody, captureDefect, self, cur)
  if ok then return res end
  -- A Lua error escaped user code (a map function, a sync thunk, register…).
  -- Restart the loop with a defect. The frame being processed was already
  -- popped, so unwinding continues correctly. This is a proper tail call.
  return self:runLoop(Exit.die(res.defect, res.trace))
end

function Fiber.loopBody(self, cur)
  local maxOps = self.scheduler.maxOpsBeforeYield or 2048 -- v4's default
  self.opCount = 0
  while true do
    -- (a) deliver an interrupt requested while we were running or queued
    if self.pendingInterrupt then
      self.pendingInterrupt = false
      if self.interruptible then cur = Exit.failCause(self.interruptCause) end
    end
    -- (b) fairness: give other fibers a turn
    self.opCount = self.opCount + 1
    if self.opCount >= maxOps then
      return self:yieldWith(cur) -- schedules evaluate(cur), returns YIELD
    end
    -- (c) step
    cur = cur:evaluate(self) -- each op class implements evaluate
    if cur == YIELD then return YIELD end
    if cur == DONE then return self.finalExit end
  end
end
```

`Success.evaluate` and `Failure.evaluate` call `nextHandler`. When the stack is
empty, they store the exit in `fiber.finalExit` and return `DONE`.

`captureDefect` must handle non-string errors. Lua errors can be any value, and
`debug.traceback(x)` returns non-strings unchanged:

```lua
local function captureDefect(e)
  return { defect = e, trace = debug.traceback("", 2) }
end
```

### 5.3 Failure evaluation and the skip rule

This is the core of interruption semantics:

```lua
function FailureOp.evaluate(op, fiber)
  local h, frame = fiber:nextHandler("onFailure")
  -- While interruptible and interrupted, recovery handlers don't run.
  -- Finalizer frames escape this because their onPop already made the fiber
  -- uninterruptible by the time we get here.
  while h and fiber.interruptible and fiber.interruptCause do
    h, frame = fiber:nextHandler("onFailure")
  end
  if not h then
    fiber.finalExit = op
    return DONE
  end
  return h(frame, op.cause, fiber)
end
```

This also correctly skips an override from `Restore(true)`. The override fails
with the interrupt cause, which only re-enters this same path.

---

## 6. Async

### 6.1 API

```lua
Effect.async(function(resume)
  local handle = startSomething(function(err, value)
    if err then resume(Effect.fail(err)) else resume(Effect.succeed(value)) end
  end)
  return function() handle:cancel() end -- canceler: a function, an Effect, or nil
end)
```

- `resume` takes an effect, so it can succeed, fail or die.
- The canceler is optional. A function is wrapped as `Effect.sync(fn)`.

### 6.2 Evaluate

```lua
function AsyncOp.evaluate(op, fiber)
  local s = { resumed = false, registering = true, sync = nil }
  local function resume(eff)
    if s.resumed then return end -- one-shot: late or duplicate calls are ignored
    s.resumed = true
    if s.registering then s.sync = eff; return end -- resumed synchronously
    fiber.scheduler:schedule(function() fiber:evaluate(eff) end)
  end
  local ok, cancel = xpcall(op.register, captureDefect, resume)
  s.registering = false
  if not ok then
    s.resumed = true
    return Exit.die(cancel.defect, cancel.trace)
  end
  if s.sync then return s.sync end -- no suspension, no cancel frame
  fiber.suspension = s
  if cancel then fiber.stack[#fiber.stack + 1] = AsyncCancelFrame(cancel) end
  return YIELD
end
```

### 6.3 Cancel frame

```lua
AsyncCancel.onPop = makeUninterruptibleIfInterruptible -- pushes Restore(true)
function AsyncCancel.onFailure(frame, cause, fiber)
  if Cause.hasInterrupts(cause) then
    return toEffect(frame.cancel):flatMap(function() return Exit.failCause(cause) end)
  end
  return Exit.failCause(cause)
end
-- No onSuccess: on success the frame is popped and dropped, so a completed
-- operation is never cancelled.
```

### 6.4 `sleep` with the scheduler

```lua
function Effect.sleep(ms)
  return Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      return fiber.scheduler:after(ms, function() resume(Effect.void) end)
    end)
  end)
end
```

`scheduler:after` already returns a cancel function, which becomes the
canceler. In M4 this moves behind a `Clock` service.

---

## 7. Interruption

### 7.1 Requesting

```lua
function Fiber:interruptUnsafe(byId)
  if self.exit then return end
  self.interruptCause = Cause.combine(self.interruptCause or Cause.empty,
                                      Cause.interrupt(byId))
  if not self.interruptible then return end -- delivered later by Restore(true)
  local s = self.suspension
  if self.status == "suspended" and s and not s.resumed then
    s.resumed = true -- win the race against the operation's own resume
    self.scheduler:schedule(function()
      self:evaluate(Exit.failCause(self.interruptCause))
    end)
  else
    -- running (self-interrupt), pending (not started yet), or a wakeup is
    -- already queued: the loop delivers it at its next step
    self.pendingInterrupt = true
  end
end
```

### 7.2 Where an interrupt gets delivered

Delivery only ever happens while the fiber is interruptible:

1. **Suspended:** woken with `Failure(interruptCause)`. The `AsyncCancel`
   frame on top of the stack runs the canceler.
2. **Running, pending, or already woken:** at the next loop step, through
   `pendingInterrupt`.
3. **When an uninterruptible region ends:** `Restore(true).onPop` sees
   `interruptCause` and overrides the continuation with a failure.
4. **On entering `interruptible(e)`:** if already interrupted, fail
   immediately instead of running `e`.

A fiber that is interrupted before it starts runs no user code: its first loop
step delivers the interrupt.

### 7.3 Public operations

| Operation                 | Semantics |
|---------------------------|-----------|
| `fiber:interrupt()`       | `interruptUnsafe(currentFiber.id)`, then await the target's exit, including its finalizers. Returns void. |
| `fiber:interruptFork()`   | Same request, without waiting. |
| `Effect.interrupt`        | Self-interrupt: `failCause(Interrupt(self.id))`. This matches v4: it doesn't set `interruptCause`, so it unwinds like a failure, but `catch` (Fail-only) still won't match it, since there's no Fail reason. |
| `Fiber.interruptAll(fs, id)` | Request all, then await all. |

### 7.4 Interruptibility regions

```lua
function Effect.uninterruptible(eff)
  return Effect.withFiber(function(f)
    if not f.interruptible then return eff end
    f.interruptible = false
    f:push(Restore(true))
    return eff
  end)
end

function Effect.interruptible(eff)
  return Effect.withFiber(function(f)
    if f.interruptible then return eff end
    f.interruptible = true
    f:push(Restore(false))
    if f.interruptCause then return Exit.failCause(f.interruptCause) end
    return eff
  end)
end

function Effect.uninterruptibleMask(body)
  return Effect.withFiber(function(f)
    if not f.interruptible then return body(identity) end -- nested: restore is a no-op
    f.interruptible = false
    f:push(Restore(true))
    return body(Effect.interruptible)
  end)
end
```

`restore` inside a nested mask is the identity function. This is what makes
`uninterruptibleMask` compose: `restore` returns to the state the mask was
entered in, never further.

### 7.5 Finalizers

```lua
-- eff:onExit(f), where f(exit) returns an Effect or nil
OnExit.onPop = makeUninterruptibleIfInterruptible
function OnExit.onSuccess(frame, value, fiber)
  return runFinalizer(frame.f, Exit.succeed(value), fiber)
end
function OnExit.onFailure(frame, cause, fiber)
  return runFinalizer(frame.f, Exit.failCause(cause), fiber)
end

function runFinalizer(f, exit, fiber)
  local fin = f(exit)
  if not fin then return exit end
  -- FinalizerResult: on success, return `exit`. On failure c2, fail with
  -- combine(exit.cause, c2) if `exit` failed, else with c2.
  fiber:push(FinalizerResult(exit))
  return fin
end
```

- `ensuring(fin)` is `onExit(function() return fin end)`.
- `onInterrupt(f)` is `onExit` that runs `f` only when
  `Cause.hasInterruptsOnly(exit.cause)`.
- A failing finalizer adds its cause and never replaces the original. If the
  body succeeded and the finalizer failed, the result is a failure with the
  finalizer's cause.

### 7.6 Worked trace: timeout interrupts a sleeping fiber with cleanup

```
child stack: [OnExit(log "closed"), AsyncCancel(cancelTimer)]   status: suspended
parent: child:interrupt()
  → child.interruptCause = [Interrupt(parent)]
  → suspension live → s.resumed = true, schedule(evaluate(Failure(...)))
  → parent awaits child (suspends)
tick: child:evaluate(Failure)
  pop AsyncCancel: onPop → uninterruptible, push Restore(true)
    onFailure: hasInterrupts → cancelTimer(), then Failure again
  pop Restore(true): interruptible = true, override → Failure(interruptCause)
  pop OnExit: onPop → uninterruptible, push Restore(true); onFailure → log "closed"
  FinalizerResult → Failure(original)
  pop Restore(true) → Failure(interruptCause)
  stack empty → DONE → children? none → complete(exit) → observers
tick: parent resumes from await → interrupt() returns
Meanwhile: the timer callback can never fire (cancelled). If it had already
been queued, its resume would be ignored because s.resumed is true.
```

---

## 8. Children and structured concurrency

```lua
function forkUnsafe(parent, eff, opts)
  local child = Fiber.new(parent.scheduler, {
    interruptible = not (opts and opts.uninterruptible),
  })
  child.status = "pending"
  parent.scheduler:schedule(function() child:evaluate(eff) end)
  if not (opts and opts.daemon) then
    parent.children = parent.children or {}
    parent.children[child] = true
    child:addObserver(function() parent.children[child] = nil end)
  end
  return child
end
```

- `Effect.fork(eff)` attaches the child to the current fiber and starts it on
  the next tick.
- `forkDaemon` doesn't attach it.
- `forkScoped` attaches it to a Scope (M3).
- `fiber:await()` is `async(function(resume) ... end)`: if the fiber is
  already done, resume immediately. Otherwise `addObserver(resume ∘ succeed)`
  and return the observer-removal function as the canceler, so interrupting an
  awaiter unregisters it.
- `fiber:join()` is `await` followed by flattening the exit into this fiber,
  so a child's failure fails the joiner, and a child's interrupt cause too.
  This is catchable by the joiner, because the joiner itself wasn't
  interrupted.
- **Parent exit means children are interrupted first** (§5.1). Shutdown runs
  uninterruptibly, so an interrupt arriving mid-shutdown can't strand
  children that are still cleaning up.

### 8.1 race and timeout

`raceAll(effs)`, where the first success wins and failure happens only if all
fail. It is built from primitives:

```
uninterruptibleMask(restore →
  fork each restore(eff) as a child
  restore(async): observe every child
    first Success → resume(succeed(value))
    a Failure → record its cause; if every child failed → resume(failCause(combined))
  :onExit(→ interruptAll(the other children))  -- the losers are awaited
)
```

- **Changed:** the wait itself runs inside `restore`. Otherwise a fiber couldn't
  be interrupted while it's racing.
- `race(a, b)` is `raceAll({a, b})`.
- `timeout(eff, ms)` is `raceFirst({ eff:map(Some), sleep(ms):as(None) })`, where
  `raceFirst` settles on the first exit of any kind. **Changed** from `raceAll`:
  with it, work that failed at once would wait out the deadline and then report
  `None`, losing the error.
  **Changed:** if `eff` ends after the sleep but before the fiber that waits has run, the
  result is `Some` with its value. What it took from a channel would be lost otherwise.
- `timeoutFail` maps `None` to a `TimeoutError`.

Because the losers are awaited, a timeout returns only after the timed-out
work has finished its cleanup. This matches Effect.

---

## 9. `gen` on coroutines

### 9.1 API

```lua
local program = Effect.gen(function(run)
  local user = run(getUser(id))
  local posts = run(getPosts(user)) -- helpers may call L.run(eff) too
  return #posts
end)
```

### 9.2 Mechanics

```lua
local MARK = {} -- unique sentinel
local genCoroutines = setmetatable({}, { __mode = "k" })

function L.run(eff)
  if not genCoroutines[coroutine.running()] then
    error("L.run() called outside Effect.gen", 2)
  end
  return coroutine.yield(MARK, eff)
end

function GenOp.evaluate(op, fiber)
  local co = coroutine.create(op.body)
  genCoroutines[co] = true
  local frame = setmetatable({ co = co }, GenFrame)
  return frame:onSuccess(L.run, fiber) -- first resume passes `run`
end

function GenFrame.onSuccess(frame, value, fiber)
  local co = frame.co
  local ok, a, b = coroutine.resume(co, value)
  if not ok then return Exit.die(a, debug.traceback(co, tostring(a))) end
  if coroutine.status(co) == "dead" then return Exit.succeed(a) end -- returned
  if a ~= MARK then
    return Exit.die("Effect.gen: coroutine yielded without run(); "
      .. "don't call coroutine.yield directly inside gen")
  end
  fiber:push(frame)
  return b -- the effect to run; its result comes back through onSuccess
end
-- No onFailure: a failed or interrupted run() never returns. The frame is
-- skipped and the coroutine abandoned, then garbage collected.
```

### 9.3 Rules

- **`run()` never throws.** If the effect fails or the fiber is interrupted,
  `run()` simply never returns. A user's `pcall` around `run()` only catches
  Lua errors from their own code, never effect failures or interrupts. This is
  the "runtime never throws into user code" rule, and it matches v4, which
  never calls `.return()` on the generator.
- **Cleanup inside gen uses effects** (`ensuring`, `acquireRelease`), never
  `pcall` "finally" patterns, because an abandoned coroutine runs nothing
  further.
- **The loop runs outside gen coroutines.** The coroutine only yields effects
  out. Runtime work therefore never nests inside a resume, which keeps clear
  of Lua's C-stack limit on nested `coroutine.resume` (about 200 levels).
- **`run()` can't cross C boundaries.** Calling `run()` from inside a callback
  invoked by a C function (`table.sort` comparator, `string.gsub` replacer)
  raises "attempt to yield across a C-call boundary", which becomes a defect.
  Document it.
- **`run()` doesn't work inside the user's own coroutines.** The
  `genCoroutines` registry check catches this with a clear error.
- **Some steps don't leave the coroutine**, because each `run()` costs a yield and a resume:
  `Effect.use(id)` reads a service, and `Effect.inside(context, body, onExit)` runs `body`
  with other services. `inside` still pushes the frames of `provideContext` and `onExit`. A
  failure or interrupt pops them as always, and `inside` itself takes them off when `body`
  returns. An error in `body` becomes a `Die` right there, before the user's `pcall` could
  see it. Each such step counts towards `maxOpsBeforeYield`, and when that is reached, or an
  interrupt is pending, it goes through the run loop. `Effect.attempt(f, ...)`, which handles
  the errors of a call, needs a coroutine of its own, since a failure abandons the one that it happens in.
- **Errors in the gen body** become `Die`, with a traceback taken from the
  dead coroutine (`debug.traceback(co, msg)` works after an error on 5.4 and
  LuaJIT).

---

## 10. Scheduler

### 10.1 Interface

```lua
---@class Scheduler
---@field schedule fun(self, task: fun())                 -- next tick, FIFO
---@field after fun(self, ms: number, task: fun()): fun() -- returns cancel
---@field now fun(self): number                           -- milliseconds
---@field maxOpsBeforeYield integer?                      -- default 2048
```

Leave priorities out for now (v4 has them). Add them if fairness problems show
up.

### 10.2 Test scheduler

Build this first.

- A FIFO task queue, and a timer list ordered by `(dueTime, insertionSeq)`.
- `flush()` runs queued tasks until the queue is empty, including tasks
  queued while flushing. It never advances time. It errors after N
  iterations, to catch livelock in tests.
- `advance(ms)` steps through due timers in order: set `now` to each timer's
  due time, fire it, flush, then repeat. It ends with `now = start + ms`.
- `runAll()` alternates flushing and jumping to the next timer until there
  are no tasks and no timers.
- Test helper:

  ```lua
  local exit = T.run(eff) -- fork on a test scheduler, runAll, return the exit
  ```

  Plus `T.fork(eff)` for tests that interleave `advance` calls and
  assertions.

### 10.3 luv adapter

**Changed:** each turn of the loop runs only the tasks that were queued when it
began. Draining tasks added meanwhile, as sketched below, would let a busy fiber
keep every timer from firing, so a `timeout` around it would never end it.

- `schedule`: push onto a queue. If no drain is pending, start a
  `uv.new_idle()` (or a 0 ms timer) that drains the whole queue, including
  tasks added during the drain, then stops itself.
- `after`: `uv.new_timer():start(ms, 0, cb)`. Cancel is `stop()` and
  `close()`, made idempotent.
- `now`: `uv.now()`, which is cached loop time. Call `uv.update_time()` if
  precision matters.
- Neovim: same adapter through `vim.uv`. Effects that call the Neovim API
  must wrap the call in `vim.schedule`, so that belongs in Neovim-specific
  helpers, not the core.

---

## 11. Invariants

Each of these becomes at least one spec.

1. **One loop at a time.** The runtime never starts a run loop while another
   is on the Lua stack. All wakeups go through `scheduler:schedule`.
2. **Resume is one-shot** per suspension. Interrupt and resume race through
   the same `s.resumed` flag.
3. **Delivery only while interruptible**, at exactly the four points in §7.2.
4. **The skip rule:** while interruptible and interrupted, recovery handlers
   never run. Finalizers and cancelers always run, and always uninterruptibly.
5. **Finalizer failures add to the cause** and never replace it.
6. **Children first:** a fiber's exit is published only after all its
   non-daemon children have exited.
7. **No throwing into user code.** Lua errors from user code become `Die`
   with a traceback. Effect failures and interrupts never surface as Lua
   errors in user code.
8. **Gen coroutines are never resumed after failure or interrupt.**
9. **`interrupt()` waits:** it returns only after the target has exited,
   including its finalizers.
10. **Observers run exactly once**, with the final exit.
11. **Fairness:** no fiber runs more than `maxOpsBeforeYield` steps without
    yielding.

---

## 12. Specs for M2

Write these before the code. Group them in `spec/fiber_spec.lua`,
`spec/interrupt_spec.lua`, `spec/async_spec.lua` and `spec/gen_spec.lua`.

**Basics**
- `fork` + `join` returns the child's value; a failing child fails the
  joiner.
- `await` returns the exit without failing.
- Two forked fibers interleave under the op budget (each records a trace;
  assert they alternate).

**Async**
- Synchronous resume during register doesn't suspend.
- A duplicate `resume` is ignored.
- `register` throwing becomes a defect, and a later `resume` is ignored.
- `sleep(100)` completes at virtual time 100, not before.

**Interruption**
- Interrupting a sleeping fiber cancels its timer: the timer list is empty
  afterwards.
- A late resume after the interrupt is ignored.
- Interrupting before start: the body never runs.
- Self-interrupt (`Effect.interrupt`) runs finalizers and the exit has an
  Interrupt reason.
- `catchAll` / `catchCause` don't run on an external interrupt while
  interruptible.
- `uninterruptible`: an interrupt during the region is deferred, and
  delivered when the region ends.
- An effect inside an uninterruptible region still completes, then the fiber
  is interrupted.
- `uninterruptibleMask`: `restore(e)` is interruptible; the code around it
  isn't.
- Nested masks: the inner `restore` doesn't make the outer region
  interruptible.
- `interruptible(e)` entered when already interrupted fails immediately.
- Finalizers run in reverse order on interrupt.
- A finalizer that fails during an interrupt gives an exit with both
  Interrupt and the finalizer's reason.
- A finalizer that sleeps isn't cut short by a second interrupt.
- `interrupt()` returns only after the target's finalizers finish (check
  ordering with a log).
- Interrupting an already-done fiber is a no-op and returns at once.
- Two interruptors: the cause contains both fiber IDs.
- Interrupting a fiber that's awaiting another fiber removes its observer:
  the other fiber's observer list shrinks.

**Structured concurrency**
- A parent finishing interrupts its running children, and its exit arrives
  after theirs.
- Daemon children survive the parent.
- Interrupting a parent interrupts its grandchildren.

**race and timeout**
- The winner's value is returned and the loser's finalizer has run by the
  time `race` returns.
- Both fail: the cause contains both.
- `timeout` on a slow effect returns `None` at the deadline, with the slow
  effect's cleanup done.
- `timeout` on a fast effect returns `Some` and cancels the timer.

**gen**
- Values flow through `run()`; the return value is the result.
- A failing `run()` never returns: code after it doesn't execute, and a
  `pcall` around it doesn't catch it.
- A Lua error in the body becomes `Die` with a traceback containing the body's
  line number.
- A raw `coroutine.yield` inside gen becomes a defect.
- `L.run` called outside gen raises a clear error.
- An interrupt during `run(sleep(...))` abandons the coroutine and runs the
  `ensuring` added outside.

**Stack safety**
- 1e6 nested `flatMap`s, and a gen body that calls `run()` 1e5 times in a
  loop, don't overflow.

---

## 13. Implementation order within M2

1. Cause as a flat list of reasons, plus Exit as effects. Update M0's specs.
2. The frame protocol: move M0's loop onto op classes and frames (§2.3, §3,
   §5.2).
3. Test scheduler (§10.2), with its own unit specs.
4. Fiber object: `evaluate`, `complete`, observers, `runFork` on the test
   scheduler, `await`.
5. `Async` with suspension and the one-shot resume; `sleep`.
6. `interruptUnsafe`, `pendingInterrupt`, the skip rule, `AsyncCancel`.
7. `Restore`, `uninterruptible`, `interruptible`, `uninterruptibleMask`.
8. `OnExit`, `FinalizerResult`, `ensuring`, `onInterrupt`.
9. `fork`/`forkDaemon`, children shutdown, `join`, `interrupt`,
   `interruptFork`, `interruptAll`.
10. `raceAll`, `race`, `timeout`.
11. Op-budget yielding and the fairness spec.
12. `gen` (it can come earlier; it only needs steps 2–5).

---

## 14. Deviations from Effect v4, and why

| Topic | v4 | LuaJoon | Reason |
|-------|----|---------|--------|
| Wakeups | `resume` and interrupt call `fiber.evaluate` synchronously; a loop counter detects takeover by a re-entrant loop | Always `scheduler:schedule` | Simpler re-entrancy, deterministic tests, no C-stack growth through nested coroutine resumes. Costs about one tick of latency per async resume. Revisit with a benchmark; a safe optimization is to evaluate immediately when no loop is on the stack. |
| Running-fiber interrupt | Restarts the loop through `evaluate` | `pendingInterrupt`, checked at each loop step | Follows from the row above. One boolean check per step. |
| Canceler type | `Effect` (or an `AbortSignal`) | Function, Effect, or nil | Lua has no AbortSignal; plain functions are the common case. |
| Children shutdown | An `interruptChildren` middleware wraps the exit | Same idea, run explicitly uninterruptibly | Spelled out so an interrupt during shutdown can't strand children. |

Everything else (frames, `onPop`/`contAll`, the skip rule, restore frames,
async cancel frames, abandoning generators, the flat Cause, the 2048-op
budget) follows v4.

---

## 15. Open questions

- **Unhandled failures in daemon fibers:** log them, or stay silent? Logging
  waits for the M4 logger; until then, store them on the fiber.
- **Ending on an interrupt cause:** should `runFork`'s top-level observer
  report a process exit whose cause is interrupts-only differently from other
  failures? Effect treats it as non-error in some runners.
- **Fork start timing:** a `startImmediately` option, like v4's. It is useful
  for performance and safe under invariant 1 only if the immediate start
  happens when no loop is running. Skip it for M2.
- **Fiber-aware tracebacks:** M2 gives Lua tracebacks for defects only.
  Annotating causes with the fork site or span is M4 work.
- **Coroutine cleanup:** whether to `coroutine.close` abandoned gen coroutines
  on 5.4. It isn't needed for correctness (no `<close>` variables in the
  common subset). Leave it out unless memory profiling says otherwise.
