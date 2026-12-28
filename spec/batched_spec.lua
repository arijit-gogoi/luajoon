local T = require("spec.helper")
local L = T.L
local Effect = L.Effect
local gen, run = Effect.gen, Effect.run
local batched = require("luajoon.batched")

---`ask` that takes 10 ms, doubles its keys, and notes them.
local function doubling(asked)
  return function(keys)
    asked[#asked + 1] = table.concat(keys, " ")
    run(Effect.sleep(10))
    local out = {}
    for _, key in ipairs(keys) do out[key] = key * 2 end
    return out
  end
end

local function each(xs, f, limit)
  return Effect.forEach(xs, function(x) return gen(function() return f(x) end) end, { concurrency = limit or "unbounded" })
end

describe("batched", function()
  it("asks once for all who ask together", function()
    local asked = {}
    local double = batched(doubling(asked))
    assert.same({ 6, 2, 6, 4 }, T.value(each({ 3, 1, 3, 2 }, double)))
    assert.same({ "3 1 2" }, asked)
  end)

  it("works alone, and asks again later", function()
    local asked = {}
    local double = batched(doubling(asked))
    assert.equal(8, T.value(gen(function() return double(1) + double(3) end)))
    assert.equal(2, T.value(gen(function() return double(1) end)))
    assert.same({ "1", "3", "1" }, asked)
  end)

  it("groups each of several questions in a row", function()
    local first, second = {}, {}
    local a, b = batched(doubling(first)), batched(doubling(second))
    assert.same({ 4, 8 }, T.value(each({ 1, 2 }, function(x) return b(a(x)) end)))
    assert.same({ "1 2" }, first)
    assert.same({ "2 4" }, second)
  end)

  it("waits for those who need a few turns more", function()
    local asked = {}
    local double = batched(doubling(asked))
    T.value(each({ 1, 2, 3 }, function(x)
      if x == 3 then run(Effect.yieldNow) end
      return double(x)
    end))
    assert.same({ "1 2 3" }, asked)
  end)

  it("gives nil for what has no answer", function()
    local none = batched(function() return {} end)
    assert.same({}, T.value(each({ 1, 2 }, none)))
  end)

  it("has at most `limit` keys in a group, and runs the groups together", function()
    local asked = {}
    local double = batched(doubling(asked), 2)
    local eff = each({ 1, 1, 2, 3, 4, 5 }, double)
    local exit, scheduler = T.run(eff)
    assert.same({ 2, 2, 4, 6, 8, 10 }, exit.value)
    assert.same({ "1 2", "3 4", "5" }, asked)
    assert.equal(10, scheduler:now())
    assert.has_error(function() batched(doubling(asked), 0) end)
  end)

  it("fails for everyone", function()
    local broken = batched(function() run(Effect.fail({ _tag = "Broken" })) end)
    local function safe(x)
      return run(gen(function() return broken(x) end):catchTag("Broken", function() return Effect.succeed("broken") end))
    end
    assert.same({ "broken", "broken" }, T.value(each({ 1, 2 }, safe)))
    local wrong = batched(function() error("oops") end)
    assert.equal("Die", T.reasons(T.run(gen(function() return wrong(1) end))))
  end)

  it("goes on when one of them stops waiting", function()
    local asked = {}
    local double = batched(doubling(asked))
    local value = T.value(gen(function()
      local one = run(gen(function() return double(1) end):fork())
      local two = run(gen(function() return double(2) end):fork())
      run(Effect.sleep(5))
      run(one:interrupt())
      return run(two:join())
    end))
    assert.equal(4, value)
  end)

  it("stops `ask` when nobody waits anymore, and waits for its cleanup", function()
    local events = {}
    local slow = batched(function()
      run(Effect.sleep(100):ensuring(Effect.sleep(3):flatMap(function()
        events[#events + 1] = "cleaned"
        return Effect.void
      end)))
      events[#events + 1] = "never"
    end)
    local exit, scheduler = T.run(gen(function()
      local all = run(each({ 1, 2 }, slow):fork())
      run(Effect.sleep(5))
      run(all:interrupt())
      events[#events + 1] = "after"
    end))
    assert.equal("Success", exit._op)
    assert.same({ "cleaned", "after" }, events)
    assert.equal(8, scheduler:now())
  end)

  it("never asks if all are gone before", function()
    local asked = {}
    local double = batched(doubling(asked))
    T.value(gen(function()
      local fiber = run(gen(function() return double(1) end):fork())
      run(Effect.yieldNow)
      run(fiber:interrupt())
      assert.equal(4, double(2))
    end))
    assert.same({ "2" }, asked)
  end)

  it("keeps those with other services apart", function()
    local seen = {}
    local ask = batched(function(keys)
      seen[#seen + 1] = Effect.use("db") .. ": " .. table.concat(keys, " ")
      return {}
    end)
    local function with(db, x) return gen(function() return ask(x) end):provideService("db", db) end
    T.value(Effect.all({ with("a", 1), with("b", 2), with("a", 3) }, { concurrency = "unbounded" }))
    assert.same({ "a: 1 3", "b: 2" }, seen)
  end)

  it("groups steps of a trace", function()
    local log = require("luajoon.log")
    local asked = {}
    local double = batched(doubling(asked))
    T.value(gen(function()
      return log.capture(function()
        run(each({ 1, 2 }, function(x) return log.span("step", function() return double(x) end) end))
      end)
    end))
    assert.same({ "1 2" }, asked)
  end)

  it("keeps requests apart", function()
    local asked = {}
    local double = batched(doubling(asked))
    local one, s = T.start(gen(function() return double(1) end))
    local two, t = T.start(gen(function() return double(2) end))
    for _ = 1, 3 do s:runTask() t:runTask() end
    s:runAll()
    t:runAll()
    assert.same({ 2, 4 }, { one.exit.value, two.exit.value })
    assert.same({ "1", "2" }, asked)
  end)

  it("refuses keys that are never found again", function()
    local double = batched(doubling({}))
    assert.equal("Die", T.reasons(T.run(gen(function() return double({}) end))))
    assert.equal("Die", T.reasons(T.run(gen(function() return double(0 / 0) end))))
  end)
end)
