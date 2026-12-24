local T = require("helper")
local E = T.L.Effect

describe("async", function()
  it("doesn't suspend when resumed during register", function()
    local fiber, s = T.start(E.async(function(resume) resume(E.succeed(1)) end))
    s.tasks[s.head]() -- a single tick
    assert.equal(1, fiber.exit.value)
  end)

  it("ignores a second resume", function()
    local count = 0
    local eff = E.async(function(resume)
      resume(E.succeed(1))
      resume(E.succeed(2))
    end):map(function(v) count = count + 1 return v end)
    assert.equal(1, T.value(eff))
    assert.equal(1, count)
  end)

  it("turns a throwing register into a defect and ignores later resumes", function()
    local late
    local fiber, s = T.start(E.async(function(resume)
      late = resume
      error("bad register")
    end))
    s:runAll()
    late(E.succeed(1))
    s:runAll()
    assert.equal("Die", T.reasons(fiber.exit))
  end)

  it("sleeps on the virtual clock", function()
    local fiber, s = T.start(E.sleep(100))
    s:advance(99)
    assert.is_nil(fiber.exit)
    s:advance(1)
    assert.is_truthy(fiber.exit)
  end)
end)

describe("test scheduler", function()
  it("fires timers by due time, then insertion, and can cancel", function()
    local s, log = T.L.TestScheduler.new(), {}
    local function note(x) return function() log[#log + 1] = x end end
    s:after(20, note("c"))
    s:after(10, note("a"))
    s:after(10, note("b"))
    local cancel = s:after(15, note("never"))
    cancel()
    cancel()
    s:advance(20)
    assert.same({ "a", "b", "c" }, log)
    assert.equal(20, s:now())
  end)

  it("detects tasks that never settle", function()
    local s = T.L.TestScheduler.new()
    s.maxFlushTasks = 100
    local function again() s:schedule(again) end
    again()
    assert.has_error(function() s:flush() end)
  end)
end)
