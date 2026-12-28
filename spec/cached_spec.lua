local cached = require("luajoon.cached")
local html = require("luajoon.html")
local time = require("luajoon.time")

describe("cached", function()
  -- How often the function ran for these calls, each a list of arguments.
  local function runs(...)
    local count = 0
    local f = cached(function()
      count = count + 1
      return count
    end, 100, false, false)
    for _, arguments in ipairs({ ... }) do f((table.unpack or unpack)(arguments, 1, arguments.n or #arguments)) end
    return count
  end

  it("tells all arguments apart", function()
    assert.equal(1, runs({ "a" }, { "a" }, { "a", nil, n = 2 }))
    assert.equal(3, runs({ "a", "b" }, { "ab" }, { "ab", "" }))
    assert.equal(2, runs({ "1:a1:b" }, { "a", "b" }))
    assert.equal(4, runs({ 1 }, { "1" }, { true }, { "true" }))
    assert.equal(3, runs({ nil, 1, n = 2 }, { 1 }, { 1, nil, 1, n = 3 }))
    assert.equal(2, runs({ false }, { nil, n = 1 }))
    -- 1 / 0 and 1 / -0 aren't the same.
    assert.equal(2, runs({ 0 }, { -1 / math.huge }))
    assert.equal(2, runs({ 0.1 + 0.2 }, { 0.3 }))
    assert.equal(2, runs({ 2 ^ 53 }, { 2 ^ 53 - 1 }))
  end)

  it("looks at all of a table", function()
    assert.equal(1, runs({ { a = 1, b = { 2, 3 } } }, { { b = { 2, 3 }, a = 1 } }))
    assert.equal(4, runs({ { 1, 2 } }, { { 2, 1 } }, { { { 1 }, 2 } }, { { { 1, 2 } } }))
    assert.equal(3, runs({ { a = 1 } }, { { b = 1 } }, { { a = "1" } }))
    assert.equal(3, runs({ { [1] = "x" } }, { { ["1"] = "x" } }, { { [2] = "x" } }))
    assert.equal(1, runs({ {} }, { {} }))
    assert.equal(2, runs({ html.make({ "a" }) }, { html.make({ "a" }) }, { html.make({ "b" }) }))
  end)

  it("compares dates, times and zones", function()
    local parse = time.parseTime
    assert.equal(1, runs({ time.date(2026, 12, 28) }, { time.date(2026, 12, 28) }))
    assert.equal(2, runs({ parse("2026-12-28T10:00:00.001Z") }, { parse("2026-12-28T10:00:00.002Z") }))
    assert.equal(2, runs({ time.zone("+05:30") }, { time.zone("UTC") }, { time.zone("+05:30") }))
  end)

  it("calls the function for what has no name", function()
    local loop = {}
    loop.self = loop
    assert.equal(4, runs({ loop }, { loop }, { print }, { print }))
  end)

  it("keeps every result, also nil", function()
    local count = 0
    local f = cached(function()
      count = count + 1
      return nil, count, nil
    end, 10, true, false)
    for _ = 1, 2 do
      assert.equal(3, select("#", f()))
      assert.equal(1, (select(2, f())))
    end
  end)

  it("copies tables, also those that contain themselves", function()
    local f = cached(function(list)
      local parent = { list = list, same = list }
      parent.child = { parent = parent }
      return parent
    end, 10, false, false)
    local list = { 1 }
    local one = f(list)
    list[1], one.list[2], one.more = 2, 3, true
    local two = f({ 1 })
    assert.same({ 1 }, two.list)
    assert.is_nil(two.more)
    assert.equal(two.list, two.same)
    assert.equal(two, two.child.parent)
  end)
end)
