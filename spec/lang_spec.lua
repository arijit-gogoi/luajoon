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
