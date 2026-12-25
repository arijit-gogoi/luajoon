local C = require("luajoon.collections")
local json = require("luajoon.json")

local function list(iterator)
  local out = {}
  for value in iterator do out[#out + 1] = value end
  return out
end

describe("collections", function()
  it("can change during a loop", function()
    local set = C.newSet({ 1, 2, 3, 4 })
    local seen = {}
    for n in set:each() do
      seen[#seen + 1] = n
      if n == 2 then
        -- The loop is at 2, and goes on from 1, which is what is left before it.
        set:remove(2)
        set:remove(3)
        set:add(5)
      end
    end
    assert.same({ 1, 2, 4, 5 }, seen)

    set = C.newSet({ 1, 2, 3 })
    seen = {}
    for n in set:each() do
      seen[#seen + 1] = n
      if n == 2 then
        set:remove(1)
        set:remove(2)
        set:clear()
        set:add(7)
      end
    end
    assert.same({ 1, 2, 7 }, seen)

    local queue = C.newQueue({ 1, 2, 3, 4 })
    seen = {}
    for n in queue:each() do
      seen[#seen + 1] = n
      if n == 1 then
        queue:pop()
        queue:pop()
      elseif n == 4 then
        queue:clear()
        queue:push(8)
      end
    end
    assert.same({ 1, 3, 4, 8 }, seen)
  end)

  it("ends a loop for good", function()
    local set = C.newSet({ 1 })
    local step = set:each()
    assert.equal(1, step())
    assert.is_nil(step())
    set:add(2)
    assert.is_nil(step())
  end)

  it("holds false", function()
    local set = C.newSet({ false, true })
    assert.same({ false, true }, set:toList())
    assert.is_true(set:has(false))
    local map = C.newOrderedMap()
    map:set("a", false)
    assert.is_true(map:has("a"))
    assert.is_false(map:get("a"))
    local cache = C.newCache(1)
    cache:set("a", false)
    assert.is_false(cache:get("a"))
    assert.is_false(C.newQueue({ false }):pop())
    assert.is_false(C.newPriorityQueue(function() return false end, { false }):peek())
  end)

  it("refuses what it couldn't give back", function()
    local nan = 0 / 0
    local set, map, cache = C.newSet(), C.newOrderedMap(), C.newCache(1)
    assert.has_error(function() set:add(nil) end, "a set can't hold nil")
    assert.has_error(function() set:add(nan) end, "a set can't find NaN again")
    assert.has_error(function() map:set("a", nil) end, "an ordered map can't hold nil")
    assert.has_error(function() cache:set("a", nil) end, "a cache can't hold nil")
    assert.has_error(function() C.newQueue():push(nil) end, "a queue can't hold nil")
    assert.has_error(function() C.newPriorityQueue(rawequal):push(nil) end, "a priority queue can't hold nil")
    for _, limit in ipairs({ 0, 1.5, -1, nan }) do
      assert.has_error(function() C.newCache(limit) end)
    end
    assert.equal(0, set:size() + map:size() + cache:size())
    -- Asking is fine.
    assert.is_false(set:has(nil))
    assert.is_nil(map:get(nil))
    assert.is_false(cache:remove(nan))
  end)

  it("drops from a cache what was used longest ago", function()
    local cache = C.newCache(3)
    for _, k in ipairs({ "a", "b", "c" }) do cache:set(k, k) end
    cache:get("a")
    cache:set("b", "B")
    cache:has("c")
    cache:set("d", "d")
    assert.is_false(cache:has("c"))
    cache:set("e", "e")
    assert.is_false(cache:has("a"))
    assert.equal("B", cache:get("b"))
    assert.equal(3, cache:size())
  end)

  describe("a cache with a time limit", function()
    local now, ngx
    before_each(function()
      now, ngx = 1000, rawget(_G, "ngx")
      rawset(_G, "ngx", { now = function() return now end, update_time = function() end })
    end)
    after_each(function() rawset(_G, "ngx", ngx) end)

    it("forgets entries after it", function()
      local cache = C.newCache(3, 10)
      cache:set("a", 1)
      now = now + 9.9
      assert.equal(1, cache:get("a"))
      assert.is_true(cache:has("a"))
      -- Neither made it last longer.
      now = now + 0.1
      assert.is_false(cache:has("a"))
      assert.is_nil(cache:get("a"))
      assert.is_false(cache:remove("a"))
      assert.equal(0, cache:size())
    end)

    it("counts it from the last `set`", function()
      local cache = C.newCache(3, 10)
      cache:set("a", 1)
      now = now + 6
      cache:set("a", 2)
      now = now + 6
      assert.equal(2, cache:get("a"))
      now = now + 4
      assert.is_nil(cache:get("a"))
    end)

    it("lets one entry have its own", function()
      local cache = C.newCache(5, 10)
      cache:set("short", 1, 2)
      cache:set("usual", 1)
      cache:set("long", 1, 20)
      cache:set("forever", 1, math.huge)
      now = now + 2
      assert.equal(3, cache:size())
      now = now + 8
      assert.is_false(cache:has("usual"))
      -- Without a time of its own, it gets the usual one again.
      cache:set("long", 2)
      now = now + 10
      assert.equal(1, cache:size())
      assert.is_true(cache:has("forever"))

      local plain = C.newCache(5)
      plain:set("a", 1, 5)
      plain:set("b", 1, 5)
      plain:set("a", 1)
      now = now + 1e9
      assert.equal(1, plain:size())
      assert.is_true(plain:has("a"))
    end)

    it("still drops what was used longest ago", function()
      local cache = C.newCache(2, 10)
      cache:set("a", 1)
      cache:set("b", 1)
      cache:get("a")
      cache:set("c", 1)
      assert.is_false(cache:has("b"))
      now = now + 10
      cache:set("d", 1)
      assert.equal(1, cache:size())
      cache:clear()
      assert.equal(0, cache:size())
    end)

    it("refuses one that isn't above 0", function()
      local cache = C.newCache(1)
      for _, seconds in ipairs({ 0, -1, 0 / 0 }) do
        assert.has_error(function() C.newCache(1, seconds) end, "a cache keeps entries for more than 0 seconds")
        assert.has_error(function() cache:set("a", 1, seconds) end, "a cache keeps entries for more than 0 seconds")
      end
      assert.equal(0, cache:size())
    end)
  end)

  describe("loading into a cache", function()
    local T = require("spec.helper")
    local Effect, Exit = T.L.Effect, T.L.Exit
    local cache, calls

    before_each(function() cache, calls = C.newCache(5), 0 end)

    ---Loads "a" in 10 ms, as "a1", "a2" and so on.
    local function slow()
      calls = calls + 1
      local call = calls
      Effect.run(Effect.sleep(10))
      return "a" .. call
    end

    local function load(body)
      return Effect.gen(function() return cache:load("a", body or slow) end)
    end

    it("does it once for all who ask meanwhile", function()
      local all = {}
      for i = 1, 5 do all[i] = Effect.sleep(i):andThen(load()) end
      assert.same({ "a1", "a1", "a1", "a1", "a1" }, T.value(Effect.all(all, { concurrency = "unbounded" })))
      assert.equal("a1", T.value(load()))
      assert.equal(1, calls)
      assert.is_nil(next(cache.loads))
    end)

    it("doesn't hold up other keys", function()
      local other = Effect.gen(function() return cache:load("b", function() return "b" end) end)
      local _, s = T.run(Effect.all({ load(), other }, { concurrency = 2 }))
      assert.equal(10, s:now())
      assert.equal("b", cache:get("b"))
    end)

    it("gives all of them its failure, and keeps none", function()
      local function fails()
        slow()
        Effect.run(Effect.fail("no " .. calls))
      end
      local both = Effect.all({ load(fails):exit(), load(fails):exit() }, { concurrency = 2 })
      for _, exit in ipairs(T.value(both)) do assert.equal("no 1", exit.cause.reasons[1].error) end
      assert.is_false(cache:has("a"))
      assert.equal("a2", T.value(load()))

      cache:clear()
      local bug = load(function() error("a bug", 0) end)
      assert.equal("Die", T.reasons(T.run(bug)))
      assert.equal("Die", T.reasons(T.run(load(function() return nil end))))
      assert.is_nil(next(cache.loads))
    end)

    it("lets the next one load if the first is interrupted", function()
      local first, s = T.start(load())
      s:advance(5)
      local second = Effect.runFork(load(), s)
      local third = Effect.runFork(load(), s)
      s:advance(1)
      first:interruptUnsafe()
      s:runAll()
      assert.equal("Interrupt", T.reasons(first.exit))
      assert.equal("a2", second.exit.value)
      assert.equal("a2", third.exit.value)
      assert.equal(2, calls)
      assert.equal(16, s:now())
    end)

    it("goes on if one who waits is interrupted", function()
      local first, s = T.start(load())
      s:advance(5)
      local second = Effect.runFork(load(), s)
      s:advance(1)
      second:interruptUnsafe()
      s:runAll()
      assert.equal("Interrupt", T.reasons(second.exit))
      assert.equal("a1", first.exit.value)
    end)

    it("doesn't keep what was changed meanwhile", function()
      for _, change in ipairs({
        function() cache:remove("a") end,
        function() cache:clear() end,
        function() cache:set("a", "new") end,
      }) do
        cache:clear()
        calls = 0
        local first, s = T.start(load())
        s:advance(5)
        change()
        local kept = cache:get("a")
        local second = Effect.runFork(load(), s)
        s:runAll()
        assert.equal("a1", first.exit.value)
        assert.equal(kept or "a2", second.exit.value)
        assert.equal(kept or "a2", cache:get("a"))
      end
    end)

    it("notices when it waits for itself", function()
      local itself = load(function() return cache:load("a", slow) end)
      assert.matches("waits for itself", tostring(T.run(itself).cause.reasons[1].defect))
      -- One loads x and then y, the other y and then x.
      local function pair(x, y)
        return Effect.gen(function()
          return cache:load(x, function()
            Effect.run(Effect.sleep(1))
            return cache:load(y, slow)
          end)
        end):exit()
      end
      local exits = T.value(Effect.all({ pair("x", "y"), pair("y", "x") }, { concurrency = 2 }))
      assert.matches("waits for itself", tostring(exits[1].cause.reasons[1].defect))
      assert.matches("waits for itself", tostring(exits[2].cause.reasons[1].defect))
    end)
  end)

  it("takes what comes first, and equals in the order they were added", function()
    math.randomseed(1)
    for _ = 1, 50 do
      local queue = C.newPriorityQueue(function(a, b) return a.due < b.due end)
      local model, number = {}, 0
      for _ = 1, 200 do
        if math.random(3) > 1 then
          number = number + 1
          local item = { due = math.random(10), number = number }
          queue:push(item)
          model[#model + 1] = item
          table.sort(model, function(a, b) return a.due < b.due or a.due == b.due and a.number < b.number end)
        else
          assert.equal(model[1], queue:peek())
          assert.equal(table.remove(model, 1), queue:pop())
        end
        assert.equal(#model, queue:size())
      end
      local all = queue:toList()
      assert.equal(#model, #all)
      for i, item in ipairs(model) do assert.equal(item, all[i]) end
      assert.equal(#model, queue:size())
    end
  end)

  it("keeps the order of an ordered map", function()
    math.randomseed(2)
    local map, order, values = C.newOrderedMap(), {}, {}
    for i = 1, 3000 do
      local k = math.random(40)
      if math.random(2) == 1 then
        map:set(k, i)
        if not values[k] then order[#order + 1] = k end
        values[k] = i
      else
        assert.equal(values[k] ~= nil, map:remove(k))
        values[k] = nil
        for at, other in ipairs(order) do
          if other == k then
            table.remove(order, at)
            break
          end
        end
      end
      assert.equal(#order, map:size())
      assert.equal(values[k], map:get(k))
    end
    assert.is_true(#order > 0)
    assert.same(order, map:keys())
    assert.same(order, list(map:each()))
  end)

  it("lets go of what a queue gave", function()
    local queue = C.newQueue()
    local item = setmetatable({ {} }, { __mode = "v" })
    queue:push(item[1])
    queue:pop()
    collectgarbage()
    collectgarbage()
    assert.is_nil(item[1])
  end)

  it("becomes JSON", function()
    local map = C.newOrderedMap()
    map:set("z", C.newSet({ 1 }))
    map:set("a", C.newQueue())
    map:set("p", C.newPriorityQueue(function(a, b) return a < b end, { 2, 1 }))
    assert.equal('{"z":[1],"a":[],"p":[1,2]}', json.encode(map))
    assert.equal("{}", json.encode(C.newOrderedMap()))
    assert.equal("OrderedMap(3)", tostring(map))
  end)
end)
