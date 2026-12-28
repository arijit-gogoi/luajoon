-- The clock for tests between a fiber and the real scheduler; see also tests/run/test_clock.joon.
local T = require("spec.helper")
local uv = require("luv")
local clock = require("luajoon.clock")
local pubsub = require("luajoon.pubsub")
local std = require("luajoon.std")
local test_clock = require("luajoon.test_clock")
local time = require("luajoon.time")

local E = T.L.Effect
local HOUR = 3600000

local function run(body)
  local exit
  E.runCallback(E.gen(body), { onExit = function(e) exit = e end })
  return function() uv.run() return exit end
end

---Like the server's scheduler, with something to `expect`.
local function hosted()
  local s = T.L.TestScheduler.new()
  s.waiting = {}
  function s:expect(id, onDone) self.waiting[id] = onDone end
  function s:forget(id) self.waiting[id] = nil end
  function s:complete(id, ...)
    local onDone = self.waiting[id]
    self.waiting[id] = nil
    onDone(...)
    self:flush()
  end
  return s
end

local function expecting(id, maybe)
  return E.withFiber(function(fiber)
    return E.async(function(resume)
      fiber.scheduler:expect(id, function(value) resume(E.succeed(value)) end, maybe)
      return function() fiber.scheduler:forget(id) end
    end)
  end)
end

describe("test clock", function()
  after_each(function() assert.is_nil(clock.running) end)

  it("waits for libuv, but not for timers around it", function()
    local seen = {}
    local exit = run(function()
      std.scoped(function()
        std.start(function() std.sleep(5000) end)
        local before = uv.hrtime()
        test_clock.withTestClock(function()
          std.scoped(function()
            std.start(function()
              std.sleep(HOUR)
              seen[#seen + 1] = "an hour"
            end)
            std.async(function(resume) uv.new_timer():start(20, 0, function() resume() end) end)
            seen[#seen + 1] = "real"
            test_clock.advance(HOUR)
          end)
        end)
        assert.is_true(uv.hrtime() - before < 2500e6)
      end)
    end)()
    assert.equal("Success", exit._op)
    assert.same({ "real", "an hour" }, seen)
  end)

  it("goes on after work of libuv that wakes nobody", function()
    local exit = run(function()
      return test_clock.withTestClock(function()
        uv.new_timer():start(10, 0, function() end)
        std.sleep(HOUR)
        return "done"
      end)
    end)()
    assert.equal("done", exit.value)
  end)

  it("stands still while the server is busy, but not while a message may come", function()
    local s, seen = hosted(), {}
    local fiber = E.runFork(E.gen(function()
      test_clock.withTestClock(function()
        std.scoped(function()
          std.start(function() seen[#seen + 1] = E.run(expecting(1, true)) end)
          std.start(function()
            std.sleep(HOUR)
            seen[#seen + 1] = "an hour"
          end)
          seen[#seen + 1] = E.run(expecting(2))
          std.sleep(2 * HOUR)
        end)
      end)
    end), s)
    s:flush()
    assert.same({}, seen)
    s:complete(2, "a statement")
    assert.same({ "a statement", "an hour" }, seen)
    assert.equal("Success", fiber.exit._op)
    assert.is_nil(s.waiting[1])
  end)

  it("no longer waits for what is interrupted", function()
    local s = hosted()
    local fiber = E.runFork(E.gen(function()
      return test_clock.withTestClock(function()
        std.scoped(function()
          std.start(function() E.run(expecting(1)) end)
          E.run(E.yieldNow)
          E.run(E.yieldNow)
        end)
        std.sleep(HOUR)
        return "done"
      end)
    end), s)
    s:flush()
    assert.equal("done", fiber.exit.value)
  end)

  it("cleans up in its own time when it is interrupted", function()
    local s = T.L.TestScheduler.new()
    local slept
    local fiber = E.runFork(E.gen(function()
      test_clock.withTestClock(function()
        local began = time.now().ms
        E.run(E.async(function() end):onExit(function()
          return E.gen(function()
            std.sleep(HOUR)
            slept = time.now().ms - began
          end)
        end))
      end)
    end), s)
    s:flush()
    fiber:interruptUnsafe()
    s:flush()
    assert.equal(HOUR, slept)
    assert.equal("Interrupt", T.reasons(fiber.exit))
  end)

  it("works inside another", function()
    local s = T.L.TestScheduler.new()
    local passed = {}
    local fiber = E.runFork(E.gen(function()
      test_clock.withTestClock(function()
        local began = time.now().ms
        test_clock.withTestClock(function()
          std.sleep(HOUR)
          passed[1] = time.now().ms - began
        end)
        passed[2] = time.now().ms - began
        std.sleep(5)
        passed[3] = time.now().ms - began
      end)
    end), s)
    s:flush()
    assert.equal("Success", fiber.exit._op)
    assert.same({ HOUR, 0, 5 }, passed)
  end)

  it("stops when nothing can happen anymore", function()
    local s = T.L.TestScheduler.new()
    local fiber = E.runFork(E.gen(function()
      test_clock.withTestClock(function() E.run(E.async(function() end)) end)
    end), s)
    s:runAll()
    assert.is_nil(fiber.exit)
  end)

  it("refuses to go back", function()
    local s = T.L.TestScheduler.new()
    local fiber = E.runFork(E.gen(function()
      test_clock.withTestClock(function() test_clock.advance(-1) end)
    end), s)
    s:flush()
    assert.matches("0 milliseconds or more, not %-1", T.L.Cause.pretty(fiber.exit.cause))
  end)

  it("brings messages to who listens inside", function()
    local s, got = T.L.TestScheduler.new(), nil
    local topic = pubsub.newTopic("t", tostring, tostring)
    E.runFork(E.gen(function()
      test_clock.withTestClock(function()
        std.scoped(function()
          local next = topic:subscribe("k")
          std.start(function()
            std.sleep(HOUR)
            topic:publish("k", "hi")
          end)
          got = next()
        end)
      end)
    end), s)
    s:flush()
    assert.equal("hi", got)
  end)
end)
