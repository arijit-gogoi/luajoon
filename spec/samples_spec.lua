local samples = require("luajoon.samples")
local rules = require("luajoon.rules")
local derive = require("luajoon.derive")

local function make(kind, seed, show)
  samples.measure(kind)
  local draws = samples.newDraws(samples.newRandom(seed, 2))
  draws.show = show
  local values, texts = samples.makeAll(draws, { kind })
  if not values then return nil, texts end
  return values[1], texts and texts[1]
end

local function record(rule, type)
  local fields = {}
  derive.define(fields, { { "x", type or "string", rules = rule } }, "spec/X")
  return { fields = { { "x", type or "string" } }, name = "X", rules = fields }
end

describe("samples", function()
  it("gives the same for a seed on every Lua", function()
    local random = samples.newRandom(1234, 1)
    local out = {}
    for i, n in ipairs({ 1, 9, 999, 999999, 2147483648, 9007199254740991 }) do out[i] = random(n) end
    assert.same({ 0, 3, 335, 892417, 43671334, 960484530677264 }, out)
  end)

  it("makes texts that fit a pattern", function()
    for _, pattern in ipairs({
      "%u%d+", "[%w_-]+", "[]a]", "[^]%]]x", "(%a)%1", "%b()", "a?b*c-", "^%d%d$", "%$", "é+", ".%.", "%f[%w]%w+",
    }) do
      for seed = 1, 50 do
        local value = make(record({ pattern = pattern }), seed)
        assert.is_nil(rules.broken({ pattern = pattern }, value.x))
      end
    end
  end)

  it("keeps to the limits of numbers, and reaches them", function()
    for _, all in ipairs({
      { min = 0, max = 3 }, { min = -5, max = -2 }, { min = 0.25, max = 0.5 }, { min = 7 }, { max = -7 },
      { min = 1.5, max = 9.5, whole = true }, { min = 5000000000, max = 5000000001 },
    }) do
      local least, most = math.huge, -math.huge
      for seed = 1, 300 do
        local x = make(record(all, all.whole and "integer" or "number"), seed).x
        assert.is_nil(rules.broken(all, x))
        least, most = math.min(least, x), math.max(most, x)
      end
      if not all.whole then
        assert.equal(all.min or least, least)
        assert.equal(all.max or most, most)
      end
    end
  end)

  it("says so if nothing fits", function()
    local value, why = make(record({ min = 0.2, max = 0.7 }, "integer"), 1)
    assert.is_nil(value)
    assert.equal("the field `x` of `X`", why)
  end)

  it("ends for types that contain themselves", function()
    local node = { fields = {}, tag = "kind", text = "node", name = "Node" }
    local leaf = { fields = {}, tag = "kind", text = "leaf", name = "Leaf" }
    local tree = { union = { { "node", node }, { "leaf", leaf } } }
    node.fields = { { "left", tree }, { "right", tree }, { "more", { list = tree } } }
    for seed = 1, 200 do assert.is_not_nil(make(tree, seed)) end
    local simplest = samples.makeAll(samples.newDraws(nil, {}), { tree })
    assert.same({ { kind = "leaf" } }, simplest)
  end)

  it("writes values as LuaJoon does", function()
    local kind = { map = { named = "number", name = "Cents" }, key = { choice = { 'a"b' } } }
    local shown
    for seed = 1, 100 do
      local value, text = make(kind, seed, true)
      if value['a"b'] == 0 then shown = text end
    end
    assert.equal('{ ["a\\"b"] = Cents(0) }', shown)
  end)
end)
