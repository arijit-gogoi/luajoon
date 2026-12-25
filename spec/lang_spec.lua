local T = require("helper")
local E = T.L.Effect
local rt = require("luajoon.lang")

local function value(body) return T.value(E.gen(body)) end
local function fail(tag) return rt.fail({ _tag = tag }) end

describe("luajoon.lang", function()
  it("runs a handler outside its own catch", function()
    local exit = T.run(E.gen(function()
      return rt.catch(function() return fail("A") end, { A = function() return fail("A") end })
    end))
    assert.equal("Fail", T.reasons(exit))
    assert.equal("outer", value(function()
      return rt.catch(function()
        return rt.catch(function() return fail("A") end, { A = function() return fail("B") end })
      end, { B = function() return "outer" end })
    end))
  end)

  it("sees the outer service in a handler outside an inner provide", function()
    assert.equal("outer", value(function()
      return rt.provide("S", "outer", function()
        return rt.catch(function()
          return rt.provide("S", "inner", function() return fail("A") end)
        end, { A = function() return rt.use("S") end })
      end)
    end))
  end)

  it("has the outer service again after each way to leave a provide", function()
    assert.equal("inner outer", value(function()
      return rt.provide("S", "outer", function()
        local inner = rt.provide("S", "inner", function()
          E.run(E.sleep(5))
          return rt.use("S")
        end)
        return inner .. " " .. rt.use("S")
      end)
    end))
    local exit = T.run(E.gen(function()
      return rt.provide("S", "outer", function()
        return E.run(E.gen(function()
          return rt.provide("S", "inner", function() error("oops", 0) end)
        end):catchCause(function(cause)
          return E.gen(function() return rt.use("S") .. " " .. T.L.Cause.squash(cause).defect end)
        end))
      end)
    end))
    assert.equal("Success", exit._op)
    assert.equal("outer oops", exit.value)
  end)

  it("doesn't let the user's pcall catch a defect inside a provide", function()
    local exit = T.run(E.gen(function()
      pcall(function() rt.provide("S", 1, function() error("oops", 0) end) end)
      return "swallowed"
    end))
    assert.equal("Die", T.reasons(exit))
    assert.equal("oops", exit.cause.reasons[1].defect)
  end)

  it("lets others run while a fiber only uses services", function()
    local seen
    value(function()
      return rt.provide("S", 0, function()
        E.run(E.fork(E.sync(function() seen = true end)))
        for _ = 1, 5000 do
          if seen then return end
          rt.use("S")
        end
      end)
    end)
    assert.is_true(seen)
  end)

  it("stops at a service when the fiber interrupts itself", function()
    local after = false
    local exit = T.run(E.gen(function()
      return rt.provide("S", 0, function()
        E.currentFiber():interruptUnsafe()
        rt.use("S")
        after = true
      end)
    end))
    assert.equal("Interrupt", T.reasons(exit))
    assert.is_false(after)
  end)

  it("passes a failure through the user's pcall", function()
    assert.equal("caught", value(function()
      return rt.catch(function()
        pcall(fail, "A")
        return "swallowed"
      end, { A = function() return "caught" end })
    end))
  end)

  it("survives 10,000 nested catches", function()
    local function nest(n)
      if n == 0 then return fail("A") end
      return rt.catch(function() return nest(n - 1) end, { B = function() return "no" end })
    end
    assert.equal("ok", value(function()
      return rt.catch(function() return nest(10000) end, { A = function() return "ok" end })
    end))
  end)

  it("times out", function()
    local std = require("luajoon.std")
    assert.equal("late", value(function()
      return rt.catch(function()
        return std.timeout(10, function() std.sleep(50) return "done" end)
      end, { ["luajoon.std/Timeout"] = function() return "late" end })
    end))
  end)
end)
