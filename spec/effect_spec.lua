local T = require("helper")
local E, Cause = T.L.Effect, T.L.Cause

describe("effects as data", function()
  it("does nothing until run", function()
    local ran = false
    local eff = E.sync(function() ran = true end)
    assert.is_false(ran)
    E.runSync(eff)
    assert.is_true(ran)
  end)

  it("maps and sequences", function()
    local eff = E.succeed(1):map(function(x) return x + 1 end):flatMap(function(x) return E.succeed(x * 10) end)
    assert.equal(20, E.runSync(eff))
    assert.equal(20, E.runSync(eff)) -- can run twice
  end)

  it("short-circuits on fail", function()
    local ran = false
    local exit = T.run(E.fail({ _tag = "A" }):map(function() ran = true end))
    assert.equal("Fail", T.reasons(exit))
    assert.is_false(ran)
  end)

  it("turns a Lua error into a defect with a traceback", function()
    local exit = T.run(E.sync(function() error("boom") end):catchAll(function() return E.succeed("caught") end))
    assert.equal("Die", T.reasons(exit))
    assert.matches("boom", exit.cause.reasons[1].defect)
    assert.matches("effect_spec", exit.cause.reasons[1].trace)
  end)

  it("keeps defects that aren't strings", function()
    local defect = {}
    local exit = T.run(E.sync(function() error(defect) end))
    assert.equal(defect, exit.cause.reasons[1].defect)
  end)

  it("catches by tag", function()
    local function handler(e) return E.succeed(e._tag) end
    assert.equal("A", T.value(E.fail({ _tag = "A" }):catchTag("A", handler)))
    assert.equal("Fail", T.reasons(T.run(E.fail({ _tag = "B" }):catchTag("A", handler))))
    assert.equal("B", T.value(E.fail({ _tag = "B" }):catchTags({ _ = handler })))
  end)

  it("doesn't overflow on a million flatMaps", function()
    local eff = E.succeed(0)
    for _ = 1, 1e6 do eff = eff:map(function(x) return x + 1 end) end
    assert.equal(1e6, E.runSync(eff))
    local function loop(n) return n == 0 and E.succeed("done") or E.succeed(n - 1):flatMap(loop) end
    assert.equal("done", E.runSync(loop(1e6)))
  end)

  it("reports an effect that can't finish synchronously", function()
    assert.has_error(function() E.runSync(E.sleep(1)) end)
  end)

  it("describes causes", function()
    assert.equal("failed with A { id = 1 }", Cause.pretty(Cause.fail({ _tag = "A", id = 1 })))
  end)
end)

describe("services", function()
  it("restores the outer service afterwards, also on failure", function()
    local inner = E.service("S"):flatMap(function(s) return E.fail({ _tag = "A", s = s }) end)
    local eff = inner:provideService("S", "inner"):catchTag("A", function(e)
      return E.service("S"):map(function(s) return e.s .. "," .. s end)
    end):provideService("S", "outer")
    assert.equal("inner,outer", T.value(eff))
  end)

  it("reaches forked fibers", function()
    local eff = E.fork(E.service("S")):flatMap(function(f) return f:join() end):provideService("S", 7)
    assert.equal(7, T.value(eff))
  end)

  it("is a defect when missing", function()
    assert.equal("Die", T.reasons(T.run(E.service("S"))))
  end)
end)
