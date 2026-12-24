local T = require("helper")
local E, Cause = T.L.Effect, T.L.Cause

local log
local function note(x) return E.sync(function() log[#log + 1] = x end) end

-- Start `eff`, let `ms` pass, interrupt it from outside, and run to the end.
local function interruptAfter(ms, eff)
  local fiber, s = T.start(eff)
  s:advance(ms)
  fiber:interruptUnsafe(99)
  s:runAll()
  return fiber.exit, s
end

describe("interruption", function()
  before_each(function() log = {} end)

  it("cancels a sleeping fiber's timer", function()
    local fiber, s = T.start(E.sleep(100))
    s:advance(1)
    fiber:interruptUnsafe(99)
    s:flush()
    assert.equal(0, #s.timers)
    assert.equal("Interrupt", T.reasons(fiber.exit))
  end)

  it("ignores a resume that comes too late", function()
    local late
    local fiber, s = T.start(E.async(function(resume) late = resume end):andThen(note("ran")))
    s:flush()
    fiber:interruptUnsafe(99)
    late(E.void)
    s:runAll()
    assert.equal("Interrupt", T.reasons(fiber.exit))
    assert.same({}, log)
  end)

  it("never runs the body when interrupted before start", function()
    local fiber, s = T.start(note("ran"))
    fiber:interruptUnsafe(99)
    s:runAll()
    assert.equal("Interrupt", T.reasons(fiber.exit))
    assert.same({}, log)
  end)

  it("runs finalizers on self-interrupt", function()
    local exit = T.run(E.interrupt:ensuring(note("fin")))
    assert.equal("Interrupt", T.reasons(exit))
    assert.same({ "fin" }, log)
  end)

  it("isn't recoverable while interruptible", function()
    local function recover() return note("recovered") end
    interruptAfter(1, E.sleep(100):catchAll(recover))
    interruptAfter(1, E.sleep(100):catchCause(recover))
    assert.same({}, log)
  end)

  it("waits for an uninterruptible region to finish", function()
    local exit, s = interruptAfter(1, E.uninterruptible(E.sleep(50):andThen(note("in"))):andThen(note("after")))
    assert.equal("Interrupt", T.reasons(exit))
    assert.same({ "in" }, log)
    assert.equal(50, s:now())
  end)

  it("lets a mask restore interruptibility", function()
    local exit, s = interruptAfter(1, E.uninterruptibleMask(function(restore)
      return restore(E.sleep(100)):onExit(function() return note("released") end)
    end))
    assert.equal("Interrupt", T.reasons(exit))
    assert.same({ "released" }, log)
    assert.equal(1, s:now())
  end)

  it("keeps the outer region uninterruptible in nested masks", function()
    local _, s = interruptAfter(1, E.uninterruptible(E.uninterruptibleMask(function(restore)
      return restore(E.sleep(100)):andThen(note("done"))
    end)))
    assert.same({ "done" }, log)
    assert.equal(100, s:now())
  end)

  it("fails at once on entering interruptible when already interrupted", function()
    interruptAfter(1, E.uninterruptible(E.sleep(50):andThen(E.interruptible(note("inner")))))
    assert.same({}, log)
  end)

  it("runs finalizers in reverse order", function()
    interruptAfter(1, E.sleep(100):ensuring(note("1")):ensuring(note("2")))
    assert.same({ "1", "2" }, log)
  end)

  it("adds a finalizer's failure to the cause", function()
    local exit = interruptAfter(1, E.sleep(100):ensuring(E.fail({ _tag = "A" })))
    assert.is_true(Cause.hasInterrupts(exit.cause))
    assert.is_true(Cause.hasFails(exit.cause))
  end)

  it("doesn't cut a finalizer short on a second interrupt", function()
    local fiber, s = T.start(E.sleep(100):ensuring(E.sleep(10):andThen(note("fin"))))
    s:advance(1)
    fiber:interruptUnsafe(1)
    s:advance(1)
    fiber:interruptUnsafe(2)
    s:runAll()
    assert.same({ "fin" }, log)
    assert.equal("Interrupt,Interrupt", T.reasons({ _op = "Failure", cause = fiber.interruptCause }))
  end)

  it("waits for the target's finalizers in interrupt()", function()
    T.value(E.gen(function(run)
      local f = run(E.fork(E.sleep(100):ensuring(E.sleep(10):andThen(note("fin")))))
      run(E.sleep(1))
      run(f:interrupt())
      run(note("returned"))
      run(f:interrupt()) -- already done: a no-op
    end))
    assert.same({ "fin", "returned" }, log)
  end)

  it("removes the observer of an interrupted awaiter", function()
    local target, s = T.start(E.sleep(100))
    local waiter = E.runFork(target:await(), s)
    s:flush()
    assert.equal(1, #target.observers)
    waiter:interruptUnsafe(99)
    s:flush()
    assert.equal(0, #target.observers)
  end)
end)
