local T = require("helper")
local L = T.L
local E = L.Effect

describe("gen", function()
  it("passes values through run()", function()
    assert.equal(3, T.value(E.gen(function(run) return run(E.succeed(1)) + L.run(E.succeed(2)) end)))
  end)

  it("never returns from a failing run(), even inside pcall", function()
    local after = false
    local exit = T.run(E.gen(function(run)
      pcall(function() run(E.fail({ _tag = "A" })) end)
      after = true
    end))
    assert.equal("Fail", T.reasons(exit))
    assert.is_false(after)
  end)

  it("reports a Lua error with the body's line", function()
    local exit = T.run(E.gen(function() error("boom") end))
    assert.equal("Die", T.reasons(exit))
    assert.matches("gen_spec.lua:%d+: boom", exit.cause.reasons[1].trace)
  end)

  it("rejects a raw coroutine.yield", function()
    assert.equal("Die", T.reasons(T.run(E.gen(function() coroutine.yield(1) end))))
  end)

  it("rejects run() outside gen", function()
    assert.has_error(function() L.run(E.void) end, "run() called outside Effect.gen")
  end)

  it("abandons the coroutine on interrupt and runs outer finalizers", function()
    local log = {}
    local fiber, s = T.start(E.gen(function(run)
      run(E.sleep(100))
      log[#log + 1] = "resumed"
    end):ensuring(E.sync(function() log[#log + 1] = "fin" end)))
    s:advance(1)
    fiber:interruptUnsafe(0)
    s:runAll()
    assert.same({ "fin" }, log)
  end)

  it("handles 1e5 run() calls", function()
    assert.equal(1e5, T.value(E.gen(function(run)
      local n = 0
      for _ = 1, 1e5 do n = n + run(E.succeed(1)) end
      return n
    end)))
  end)
end)
