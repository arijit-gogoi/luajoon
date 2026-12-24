local T = require("helper")
local E, L = T.L.Effect, T.L

local function join(f) return f:join() end

describe("fork and await", function()
  it("joins values and failures", function()
    assert.equal(5, T.value(E.fork(E.succeed(5)):flatMap(join)))
    assert.equal("Fail", T.reasons(T.run(E.fork(E.fail({ _tag = "A" })):flatMap(join))))
  end)

  it("awaits an exit without failing", function()
    local exit = T.value(E.fork(E.fail({ _tag = "A" })):flatMap(function(f) return f:await() end))
    assert.equal("Failure", exit._op)
  end)

  it("interleaves fibers under the op budget", function()
    local trace = {}
    local function worker(name)
      return E.gen(function(run)
        for _ = 1, 50 do run(E.sync(function() trace[#trace + 1] = name end)) end
      end)
    end
    local s = L.TestScheduler.new()
    s.maxOpsBeforeYield = 10
    E.runFork(worker("a"), s)
    E.runFork(worker("b"), s)
    s:runAll()
    assert.equal(100, #trace)
    local switches = 0
    for i = 2, #trace do
      if trace[i] ~= trace[i - 1] then switches = switches + 1 end
    end
    assert.is_true(switches > 10)
  end)
end)

describe("structured concurrency", function()
  it("interrupts children before the parent exits", function()
    local log = {}
    local child = E.sleep(1000):ensuring(E.sleep(10):andThen(E.sync(function() log[#log + 1] = "child" end)))
    local parent, s = T.start(E.fork(child):andThen(E.sleep(5)))
    parent:addObserver(function() log[#log + 1] = "parent" end)
    s:runAll()
    assert.same({ "child", "parent" }, log)
    assert.equal(15, s:now())
  end)

  it("lets daemons outlive the parent", function()
    local done = false
    local fiber, s = T.start(E.forkDaemon(E.sleep(100):andThen(E.sync(function() done = true end))))
    s:flush()
    assert.is_truthy(fiber.exit)
    s:runAll()
    assert.is_true(done)
  end)

  it("interrupts grandchildren", function()
    local log = {}
    local grandchild = E.sleep(1000):onInterrupt(function() return E.sync(function() log[1] = "gone" end) end)
    local fiber, s = T.start(E.fork(E.fork(grandchild):andThen(E.sleep(1000))):andThen(E.sleep(1000)))
    s:advance(1)
    fiber:interruptUnsafe(0)
    s:flush()
    assert.is_truthy(fiber.exit)
    assert.same({ "gone" }, log)
    assert.equal(0, #s.timers)
  end)
end)

describe("race and timeout", function()
  it("returns the winner after the loser's cleanup", function()
    local cleaned = false
    local slow = E.sleep(100):ensuring(E.sync(function() cleaned = true end))
    local exit, s = T.run(E.race(slow, E.sleep(5):as("fast")):map(function(v) return { v, cleaned } end))
    assert.same({ "fast", true }, exit.value)
    assert.equal(5, s:now())
  end)

  it("fails with every cause when all fail", function()
    assert.equal("Fail,Fail", T.reasons(T.run(E.race(E.fail({ _tag = "A" }), E.fail({ _tag = "B" })))))
  end)

  it("ignores a failure while another effect can still win", function()
    assert.equal("ok", T.value(E.race(E.fail({ _tag = "A" }), E.sleep(5):as("ok"))))
  end)

  it("times out slow work after its cleanup", function()
    local cleaned = false
    local exit, s = T.run(E.sleep(100):ensuring(E.sync(function() cleaned = true end)):timeout(20))
    assert.equal("None", exit.value._tag)
    assert.is_true(cleaned)
    assert.equal(20, s:now())
  end)

  it("cancels the timer when work is fast", function()
    local exit, s = T.run(E.succeed(1):timeout(20))
    assert.same({ _tag = "Some", value = 1 }, exit.value)
    assert.equal(0, s:now())
  end)

  it("passes a failure on without waiting for the deadline", function()
    local exit, s = T.run(E.fail({ _tag = "A" }):timeout(20))
    assert.equal("Fail", T.reasons(exit))
    assert.equal(0, s:now())
  end)

  it("can be interrupted while racing", function()
    local fiber, s = T.start(E.race(E.sleep(100), E.sleep(200)))
    s:advance(1)
    fiber:interruptUnsafe(0)
    s:flush()
    assert.is_truthy(fiber.exit)
    assert.equal(0, #s.timers)
  end)
end)
