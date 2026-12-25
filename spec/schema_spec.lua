local derive = require("luajoon.derive")
local rules = require("luajoon.rules")
local schema = require("luajoon.schema")

describe("schema", function()
  -- All were compared with JavaScript, on thousands of texts.
  it("turns patterns into regular expressions", function()
    for pattern, regex in pairs({
      ["%u%d+"] = "^[A-Z][0-9]+$",
      ["^[%w_-]+$"] = "^[\\-0-9A-Z_a-z]+$",
      ["[]]"] = "^[\\]]$",
      ["(%a)%1"] = "^([A-Za-z])(?:\\1)$",
      ["a%$"] = "^a\\$$",
      ["a-b"] = "^a*?b$",
      ["(ab)*"] = "^(ab)\\*$",
      ["a^b$c"] = "^a\\^b\\$c$",
      [".*"] = "^[\\s\\S]*$",
      ["[^,]+,"] = "^[^,]+,$",
      ["é"] = "^é$",
    }) do
      assert.equal(regex, schema.regex(pattern))
    end
  end)

  it("knows which patterns have none", function()
    for _, pattern in ipairs({ "%b()", "%f[%w]a", "[é]", "é+", "a.b" }) do assert.is_nil(schema.regex(pattern)) end
    assert.is_nil(rules.broken({ pattern = "a.b" }, "a-b"))
  end)

  it("tells records of the same name apart", function()
    local a, b, c = {}, {}, {}
    derive.define(a, { { "x", "number" } }, "a/Item")
    derive.define(b, { { "y", "string" } }, "shop/b/Item")
    derive.define(c, { { "a", { record = a } }, { "b", { list = { record = b } } } }, "c/Cart")
    local text = c.jsonSchema()
    assert.truthy(text:find('"a":{"$ref":"#/$defs/Item"}', 1, true))
    assert.truthy(text:find('"items":{"$ref":"#/$defs/shop.b.Item"}', 1, true))
    assert.truthy(text:find('"shop.b.Item":{"type":"object","properties":{"y":{"type":"string"}}', 1, true))
  end)
end)
