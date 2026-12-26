local T = require("helper")
local E = T.L.Effect
local rt = require("luajoon.lang")

local function value(body) return T.value(E.gen(body)) end
local function fail(tag) return rt.fail({ _tag = tag }) end

describe("luajoon.lang", function()
  it("gives what a call returned, or its error", function()
    local function pair(a, b) return a, b end
    assert.equal("true 1 2 | true 1 nil | A | A | false", value(function()
      local out = {}
      local function add(...) out[#out + 1] = table.concat({ ... }, " ") end
      local ok, a, b = rt.tryMany(pair, 1, 2)
      add(tostring(ok), a, b)
      local one, first, second = rt.try(pair, 1, 2)
      add(tostring(one), first, tostring(second))
      local tag, err = rt.try(fail, "A")
      add(tag == err._tag and tag or "?")
      add((rt.tryMany(fail, "A")))
      -- What Lua code fails with may have no `_tag`.
      local none, text = rt.try(rt.fail, "text")
      add(text == "text" and tostring(none) or "?")
      return table.concat(out, " | ")
    end))
  end)

  it("sees the outer service after an inner provide failed", function()
    assert.equal("outer", value(function()
      return rt.provide("S", "outer", function()
        local tag = rt.try(rt.provide, "S", "inner", function() return fail("A") end)
        return tag == "A" and rt.use("S")
      end)
    end))
  end)

  it("doesn't take a defect for an error", function()
    local function crash() return rt.expect("why", fail, "A") end
    assert.equal("Die", T.reasons(T.run(E.gen(function() return (rt.try(crash)) end))))
  end)

  it("stops with the text of an `expect` and the error's own", function()
    local function defect(err)
      local text
      value(function()
        local _, e = pcall(rt.expect, "the user", rt.fail, err)
        text = tostring(e)
      end)
      return text
    end
    assert.equal("the user: late", defect({ _tag = "A", message = "late" }))
    assert.equal(2, value(function() return select("#", rt.expectMany("x", function() return nil, nil end)) end))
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
    assert.equal("A", value(function()
      return (rt.try(function()
        pcall(fail, "A")
        return "swallowed"
      end))
    end))
  end)

  it("survives 10,000 nested tries", function()
    local function nest(n)
      if n == 0 then return fail("A") end
      local tag, err = rt.try(nest, n - 1)
      return tag == true and err or rt.fail(err)
    end
    assert.equal("A", value(function() return (rt.try(nest, 10000)) end))
  end)

  it("times out", function()
    local std = require("luajoon.std")
    assert.equal("luajoon.std/Timeout", value(function()
      return (rt.try(std.timeout, 10, function() std.sleep(50) return "done" end))
    end))
  end)
end)
