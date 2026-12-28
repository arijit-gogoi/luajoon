local T = require("helper")
local E = T.L.Effect
local limits = require("luajoon.limits")

local function gen(f) return E.gen(f) end

describe("newLimit", function()
  it("counts each key, and starts again after its time", function()
    local limit, out = limits.newLimit("a", 2, 60), {}
    local function try(key)
      out[#out + 1] = E.run(gen(function() return limit.take(key) end):catchTag("luajoon.limits/TooMany", function(e)
        return E.succeed(e.limit .. " " .. e.seconds)
      end))
    end
    T.value(gen(function()
      try("x") try("x") try("x") try("y")
      E.run(E.sleep(50500))
      try("x")
      assert.equal(0, limit.left("x"))
      assert.equal(1, limit.left("y"))
      E.run(E.sleep(9500))
      assert.equal(2, limit.left("x"))
      try("x")
      limit.reset("x")
      try("x")
    end))
    assert.same({ 1, 0, "a 60", 1, "a 10", 1, 1 }, out)
  end)

  it("keeps the counts that still matter among very many", function()
    local limit, long = limits.newLimit("many", 1, 1), limits.newLimit("long", 2, 100)
    T.value(gen(function()
      long.take("x")
      for round = 1, 5 do
        for i = 1, 900 do limit.take(round .. "-" .. i) end
        E.run(E.sleep(1000))
      end
      assert.equal(1, long.left("x"))
    end))
  end)

  it("refuses what makes no sense", function()
    assert.has_error(function() limits.newLimit("a", 0, 1) end)
    assert.has_error(function() limits.newLimit("a", 1.5, 1) end)
    assert.has_error(function() limits.newLimit("a", 1, 0) end)
    assert.has_error(function() limits.newSemaphore("a", 0) end)
  end)
end)

describe("newSemaphore", function()
  local name = 0
  local function fresh(count)
    name = name + 1
    return limits.newSemaphore("semaphore" .. name, count)
  end
  local function sleeper(ms) return function() E.run(E.sleep(ms)) end end

  it("runs only so many at once, in order", function()
    local semaphore, most, now, order = fresh(2), 0, 0, {}
    local tasks = {}
    for i = 1, 6 do
      tasks[i] = gen(function()
        semaphore.run(function()
          now = now + 1
          most = math.max(most, now)
          order[#order + 1] = i
          E.run(E.sleep(10))
          now = now - 1
        end)
      end)
    end
    local _, s = T.run(E.all(tasks, { concurrency = "unbounded" }))
    assert.equal(2, most)
    assert.same({ 1, 2, 3, 4, 5, 6 }, order)
    assert.equal(30, s:now())
  end)

  it("gives a place back after an error, a bug and an interrupt", function()
    local semaphore = fresh(1)
    T.run(gen(function() semaphore.run(function() E.run(E.fail("no")) end) end))
    T.run(gen(function() semaphore.run(function() error("bug") end) end))
    T.run(gen(function() semaphore.run(sleeper(100)) end):timeout(10))
    assert.equal("ok", T.value(gen(function() return semaphore.tryRun(function() return "ok" end) end)))
  end)

  it("says when there is no place", function()
    local semaphore = fresh(1)
    local exit = T.run(gen(function()
      E.run(E.fork(gen(function() semaphore.run(sleeper(100)) end)))
      E.run(E.sleep(1))
      semaphore.tryRun(function() error("it ran") end)
    end))
    assert.equal("luajoon.limits/Busy", exit.cause.reasons[1].error._tag)
  end)

  it("loses no place when who waits is interrupted at any moment", function()
    for stop = 0, 12 do
      local semaphore = fresh(1)
      local fiber, s = T.start(gen(function() semaphore.run(sleeper(5)) end))
      local waiting = T.L.Effect.runFork(gen(function() semaphore.run(sleeper(5)) end), s)
      -- Interrupt it after so many tasks, wherever that is.
      for _ = 1, stop do
        if s.head > s.tail then
          if not s.timers[1] then break end
          local timer = table.remove(s.timers, 1)
          s.time = timer.due
          timer.task()
        else
          s:runTask()
        end
      end
      waiting:interruptUnsafe()
      s:runAll()
      assert.is_truthy(fiber.exit)
      assert.is_truthy(waiting.exit)
      local ok = T.value(gen(function() return semaphore.tryRun(function() return "free" end) end))
      assert.equal("free", ok, "after " .. stop)
    end
  end)

  it("refuses two sizes for one name", function()
    T.value(gen(function() limits.newSemaphore("same", 1).run(function() end) end))
    local exit = T.run(gen(function() limits.newSemaphore("same", 2).run(function() end) end))
    assert.equal("Die", T.reasons(exit))
  end)
end)

describe("visitor", function()
  it("takes what the addresses of one IPv6 network have in common", function()
    for address, wanted in pairs({
      ["1.2.3.4"] = "1.2.3.4",
      ["::ffff:1.2.3.4"] = "1.2.3.4",
      ["2001:db8:1:2:3:4:5:6"] = "2001:db8:1:2::/64",
      ["2001:DB8:01::9"] = "2001:db8:1:0::/64",
      ["2001:db8::1:2:3:4:5"] = "2001:db8:0:1::/64",
      ["2001:db8::"] = "2001:db8:0:0::/64",
      ["::1"] = "0:0:0:0::/64",
    }) do
      assert.equal(wanted, limits.visitor({ address = address }))
    end
    assert.equal("unknown", limits.visitor({}))
  end)
end)
