local iterator = require("luajoon.iterator")
local list = require("luajoon.list")

local function even(n) return n % 2 == 0 end

---Counts up from 1 for ever, and notes how often it was asked.
local function numbers()
  local asked = { count = 0 }
  return function()
    asked.count = asked.count + 1
    return asked.count
  end, asked
end

describe("lists", function()
  it("leave the old list alone", function()
    local xs = { 3, 1, 2 }
    assert.same({ 1, 2, 3 }, list.sortBy(xs, function(x) return x end))
    assert.same({ 3, 1 }, list.take(xs, 2))
    assert.same({ 2 }, list.drop(xs, 2))
    assert.same({ 3, 1, 2 }, xs)
    assert.are_not.equal(xs, list.take(xs, 5))
    assert.are_not.equal(xs, list.sortBy(xs, function(x) return x end))
  end)

  it("take and drop odd numbers of items", function()
    local xs = { 1, 2, 3 }
    assert.same({}, list.take(xs, -1))
    assert.same({}, list.take(xs, 0))
    assert.same({ 1 }, list.take(xs, 1.5))
    assert.same({ 1, 2, 3 }, list.take(xs, math.huge))
    assert.same({ 1, 2, 3 }, list.drop(xs, -1))
    assert.same({ 2, 3 }, list.drop(xs, 1.5))
    assert.same({}, list.drop(xs, 9))
  end)

  it("keep the order of items with the same key", function()
    for count = 0, 40 do
      local xs, expected = {}, {}
      for i = 1, count do xs[i] = { key = (i * 7) % 5, i = i } end
      for i = 1, count do expected[i] = xs[i] end
      table.sort(expected, function(a, b) return a.key < b.key or a.key == b.key and a.i < b.i end)
      assert.same(expected, list.sortBy(xs, function(x) return x.key end))
    end
  end)

  it("let a callback of `sortBy` wait", function()
    local co = coroutine.wrap(function()
      return list.sortBy({ 2, 1 }, function(x)
        coroutine.yield("waits")
        return x
      end)
    end)
    assert.equal("waits", co())
    assert.equal("waits", co())
    assert.same({ 1, 2 }, co())
  end)
end)

describe("iterators", function()
  it("never ask for more than they need", function()
    local step, asked = numbers()
    assert.same({ 2, 4 }, iterator.toList(iterator.take(iterator.filter(step, even), 2)))
    assert.equal(4, asked.count)
    assert.equal(6, iterator.find(step, even))
    assert.equal(6, asked.count)
    assert.is_true(iterator.any(step, even))
    assert.is_false(iterator.all(step, even))
    assert.equal(9, asked.count)
    assert.same({}, iterator.toList(iterator.take(step, 0)))
    assert.equal(9, asked.count)
  end)

  it("take and drop odd numbers of values", function()
    local function upTo(n) return iterator.take(numbers(), n) end
    assert.same({}, iterator.toList(upTo(-1)))
    assert.same({ 1 }, iterator.toList(upTo(1.5)))
    assert.same({ 1, 2 }, iterator.toList(iterator.drop(upTo(2), -1)))
    assert.same({ 3 }, iterator.toList(iterator.drop(upTo(3), 2)))
    assert.same({}, iterator.toList(iterator.drop(upTo(3), 9)))
  end)

  it("join lists, of which some are empty", function()
    local step = list.iter({ {}, { 1, 2 }, {}, { 3 }, {} })
    local flat = iterator.flatMap(step, function(xs) return xs end)
    assert.same({ 1, 2, 3 }, iterator.toList(flat))
    assert.is_nil(flat())
  end)

  it("only look at the first of several values", function()
    local words = iterator.map(("a=1 b=2"):gmatch("(%a)=(%d)"), function(...) return select("#", ...) end)
    assert.same({ 1, 1 }, iterator.toList(words))
  end)
end)
