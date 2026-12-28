local route = require("luajoon.route")

describe("route.open", function()
  local function open(sites) return pcall(route.open, "spec#0", "POST", "/paid", sites) end

  it("takes websites as browsers write them", function()
    for _, site in ipairs({
      "https://pay.example.com", "https://xn--p1b.example", "https://a-b.example:8443", "http://localhost:8080", "https://localhost",
      "http://127.0.0.1:3000",
    }) do
      assert.is_true(open(site), site)
    end
    assert.is_true(open({ "https://a.example", "https://b.example" }))
  end)

  it("stops at anything else", function()
    for _, site in ipairs({
      "", "*", "null", "https://*", "https://*.example.com", "pay.example.com", "http://pay.example.com", "https://Pay.example.com",
      "https://pay.example.com/", "https://pay.example.com:443", "https://pay.example.com:", "https://pay", "https://a..example",
      "https://a.example.", "http://localhost:80", "https://a@b.example",
    }) do
      local ok, problem = open({ "https://a.example", site })
      assert.is_false(ok, site)
      assert.is_truthy(problem:find("can't follow `from` at `POST /paid`", 1, true))
    end
  end)
end)
