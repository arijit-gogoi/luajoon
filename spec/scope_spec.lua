local T = require("helper")
local L = T.L
local E, Cause = L.Effect, L.Cause

local log
local function note(x) return E.sync(function() log[#log + 1] = x end) end
local function resource(name)
  return E.acquireRelease(note("+" .. name):as(name), function() return note("-" .. name) end)
end

describe("scope", function()
  before_each(function() log = {} end)

  it("releases in reverse order after the body", function()
    local eff = resource("a"):andThen(resource("b")):flatMap(function(b) return note("use " .. b):as(1) end)
    assert.equal(1, T.value(eff:scoped()))
    assert.same({ "+a", "+b", "use b", "-b", "-a" }, log)
  end)

  it("releases on failure and on interrupt", function()
    assert.equal("Fail", T.reasons(T.run(resource("a"):andThen(E.fail({ _tag = "A" })):scoped())))
    local fiber, s = T.start(resource("b"):andThen(E.sleep(100)):scoped())
    s:advance(1)
    fiber:interruptUnsafe(0)
    s:runAll()
    assert.equal("Interrupt", T.reasons(fiber.exit))
    assert.same({ "+a", "-a", "+b", "-b" }, log)
  end)

  it("isn't interrupted while acquiring", function()
    local acquire = E.sleep(10):andThen(note("+a"))
    local fiber, s = T.start(E.acquireRelease(acquire, function() return note("-a") end):andThen(note("use")):scoped())
    s:advance(1)
    fiber:interruptUnsafe(0)
    s:runAll()
    assert.equal(10, s:now())
    assert.same({ "+a", "-a" }, log)
  end)

  it("doesn't release what failed to acquire", function()
    T.run(E.acquireRelease(E.fail({ _tag = "A" }), function() return note("-a") end):scoped())
    assert.same({}, log)
  end)

  it("runs every finalizer and combines their failures with the original", function()
    local eff = E.addFinalizer(function() return note("1") end)
      :andThen(E.addFinalizer(function() return E.fail({ _tag = "B" }) end))
      :andThen(E.addFinalizer(function() error("defect") end))
      :andThen(E.fail({ _tag = "A" }))
      :scoped()
    assert.equal("Fail,Die,Fail", T.reasons(T.run(eff)))
    assert.same({ "1" }, log)
  end)

  it("passes the exit to finalizers", function()
    local seen
    T.run(E.addFinalizer(function(exit) seen = exit return E.void end):andThen(E.succeed(5)):scoped())
    assert.equal(5, seen.value)
  end)

  it("releases with the services that were there when acquiring", function()
    local acquire = E.acquireRelease(E.void, function() return E.service("S"):flatMap(note) end)
    T.value(acquire:provideService("S", "inner"):scoped():provideService("S", "outer"))
    assert.same({ "inner" }, log)
  end)

  it("keeps nested scopes apart", function()
    T.value(resource("a"):andThen(resource("b"):scoped()):andThen(note("use")):scoped())
    assert.same({ "+a", "+b", "-b", "use", "-a" }, log)
  end)

  it("runs a finalizer at once when the scope is closed, and closes only once", function()
    local scope = L.Scope.new()
    T.value(scope:addFinalizer(function() return note("1") end))
    T.value(scope:close(L.Exit.succeed(nil)))
    T.value(scope:close(L.Exit.succeed(nil)))
    T.value(scope:addFinalizer(function() return note("2") end))
    assert.same({ "1", "2" }, log)
  end)

  it("handles many finalizers", function()
    local n = 0
    local add = E.addFinalizer(function() return E.sync(function() n = n + 1 end) end)
    T.value(E.gen(function(run) for _ = 1, 20000 do run(add) end end):scoped())
    assert.equal(20000, n)
  end)

  it("lets only the use phase of acquireUseRelease be interrupted", function()
    local eff = E.acquireUseRelease(E.sleep(10):as("r"), function() return E.sleep(100) end,
      function(r) return E.sleep(10):andThen(note("-" .. r)) end)
    local fiber, s = T.start(eff)
    s:advance(5)
    fiber:interruptUnsafe(0)
    s:runAll()
    assert.equal(20, s:now())
    assert.same({ "-r" }, log)
  end)

  it("interrupts scoped fibers when the scope closes", function()
    local work = E.sleep(100):onInterrupt(function() return note("stopped") end)
    T.value(work:forkScoped():andThen(E.sleep(5)):andThen(note("end")):scoped())
    assert.same({ "end", "stopped" }, log)
    local scope = L.Scope.new()
    T.value(E.succeed(1):forkIn(scope):flatMap(function(f) return f:join() end))
    assert.equal(0, #scope.finalizers) -- finished fibers don't pile up
  end)
end)

describe("forEach and all", function()
  before_each(function() log = {} end)

  local function track(peak)
    local active = 0
    return function(x)
      return E.sync(function()
        active = active + 1
        peak.n = math.max(peak.n or 0, active)
      end):andThen(E.sleep(10)):andThen(E.sync(function() active = active - 1 return x * 2 end))
    end
  end

  it("runs one at a time by default", function()
    local peak = {}
    local exit, s = T.run(E.forEach({ 1, 2, 3 }, track(peak)))
    assert.same({ 2, 4, 6 }, exit.value)
    assert.equal(1, peak.n)
    assert.equal(30, s:now())
  end)

  it("respects the limit", function()
    local peak = {}
    local exit, s = T.run(E.forEach({ 1, 2, 3, 4, 5 }, track(peak), { concurrency = 2 }))
    assert.same({ 2, 4, 6, 8, 10 }, exit.value)
    assert.equal(2, peak.n)
    assert.equal(30, s:now())
  end)

  it("starts the next as soon as one finishes, and keeps the order", function()
    local exit, s = T.run(E.forEach({ 30, 10, 10, 10 }, function(ms)
      return E.sleep(ms):as(ms)
    end, { concurrency = 2 }))
    assert.same({ 30, 10, 10, 10 }, exit.value)
    assert.equal(30, s:now())
  end)

  it("runs everything at once when unbounded", function()
    local _, s = T.run(E.all({ E.sleep(10), E.sleep(20) }, { concurrency = "unbounded" }))
    assert.equal(20, s:now())
  end)

  it("handles an empty list and synchronous work", function()
    assert.same({}, T.value(E.all({}, { concurrency = 2 })))
    assert.same({ 1, 2 }, T.value(E.all({ E.succeed(1), E.succeed(2) }, { concurrency = 2 })))
  end)

  it("stops at the first failure when sequential", function()
    local exit = T.run(E.all({ note("1"), E.fail({ _tag = "A" }), note("3") }))
    assert.equal("Fail", T.reasons(exit))
    assert.same({ "1" }, log)
  end)

  it("interrupts and waits for the rest on failure, and starts no more", function()
    local exit, s = T.run(E.all({
      E.sleep(100):ensuring(E.sleep(5):andThen(note("cleaned"))),
      E.sleep(10):andThen(E.fail({ _tag = "A" })),
      note("never"),
    }, { concurrency = 2 }))
    assert.equal("Fail", T.reasons(exit))
    assert.same({ "cleaned" }, log)
    assert.equal(15, s:now())
  end)

  it("adds failures from the others' cleanup", function()
    local exit = T.run(E.all({
      E.sleep(100):ensuring(E.fail({ _tag = "B" })),
      E.fail({ _tag = "A" }),
    }, { concurrency = 2 }))
    assert.equal("Fail,Fail", T.reasons(exit))
    assert.equal("A", Cause.findFail(exit.cause).error._tag)
  end)

  it("turns an error in the function into a defect", function()
    for _, n in ipairs({ 1, 2 }) do
      assert.equal("Die", T.reasons(T.run(E.forEach({ 1 }, function() error("x") end, { concurrency = n }))))
    end
  end)

  it("interrupts all of the work when interrupted", function()
    local work = E.sleep(100):onInterrupt(function() return note("stopped") end)
    local fiber, s = T.start(E.all({ work, work, note("never") }, { concurrency = 2 }))
    s:advance(1)
    fiber:interruptUnsafe(0)
    s:runAll()
    assert.equal("Interrupt", T.reasons(fiber.exit))
    assert.same({ "stopped", "stopped" }, log)
    assert.equal(1, s:now())
  end)

  it("handles 1e5 elements", function()
    local xs = {}
    for i = 1, 1e5 do xs[i] = i end
    assert.equal(1e5, #T.value(E.forEach(xs, E.succeed)))
    assert.equal(1e5, #T.value(E.forEach(xs, E.succeed, { concurrency = 10 })))
  end)
end)
