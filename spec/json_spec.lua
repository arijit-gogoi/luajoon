local T = require("helper")
local json = require("luajoon.json")

local function decode(text) return T.value(T.L.Effect.gen(function() return json.decode(text) end)) end
local function problem(text)
  local exit = T.run(T.L.Effect.gen(function() return json.decode(text) end))
  return exit._op == "Failure" and exit.cause.reasons[1].error.message
end

describe("json", function()
  it("writes values", function()
    assert.equal('{"a":[1,2.5,-3],"b":{"c":true},"d":[]}', json.encode({ a = { 1, 2.5, -3 }, b = { c = true }, d = {} }))
    assert.equal([["\"\\\n\u0001é"]], json.encode('"\\\n\1é'))
    assert.equal("null", json.encode(nil))
    assert.equal("0.1", json.encode(0.1))
    assert.equal("100000", json.encode(1e5))
    assert.equal(0.1 + 0.2, tonumber(json.encode(0.1 + 0.2)))
  end)

  it("rejects what JSON can't hold", function()
    local loop = {}
    loop.x = loop
    for _, v in ipairs({ print, 0 / 0, math.huge, loop }) do assert.is_false((pcall(json.encode, v))) end
  end)

  it("reads values", function()
    assert.same({ a = { 1, -2.5, 1000 }, b = { c = false } }, decode(' {"a" : [1, -2.5,1e3], "b":{"c":false}, "n":null} '))
    assert.equal('é😀€"/\n', decode([["\u00e9\ud83d\ude00\u20ac\"\/\n"]]))
    assert.equal("\239\191\189", decode([["\ud83d"]]))
    assert.is_nil(decode("null"))
  end)

  it("keeps the places in a list with null", function()
    local list = decode("[1,null,3]")
    assert.equal(3, #list)
    assert.is_nil(json.asString(list[2]))
    assert.is_nil(json.asMap(list[2]))
    assert.equal("[1,null,3]", json.encode(list))
  end)

  it("explains what is wrong", function()
    assert.equal("expected `,` or `}` at character 8", problem('{"a":1 "b"}'))
    for _, text in ipairs({
      "", "{", "[1,]", "[1 2]", "{a:1}", '"abc', "nul", "1 2", "01", "1.", "1.e2", "1e", "-", "+1", '"\\x"', '"\\u12"',
      '"\n"', ("["):rep(100000),
    }) do
      assert.is_string(problem(text), text:sub(1, 20))
    end
  end)

  it("checks what a value is", function()
    assert.equal("x", json.asString("x"))
    assert.is_nil(json.asString(1))
    assert.is_false(json.asBoolean(false))
    assert.same({ 1 }, json.asList({ 1 }))
    assert.is_nil(json.asList({ a = 1 }))
    assert.is_nil(json.asMap({ 1 }))
    assert.same({}, json.asList(decode("{}")))
  end)
end)
