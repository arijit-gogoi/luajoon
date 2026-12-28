-- Channels where fibers are stopped at bad moments. tests/run/channels.joon has the rest.
local T = require("spec.helper")
local E = T.L.Effect
local gen, run = E.gen, E.run
local channels = require("luajoon.channels")

---Run `body(fork)`, where `fork` starts a function on a fiber.
local function within(body)
  return T.value(gen(function()
    return body(function(f) return run(E.fork(gen(f))) end)
  end))
end

local function pause(ms) run(E.sleep(ms or 1)) end

describe("channels", function()
  it("give each value once, in order", function()
    within(function(fork)
      local c, got = channels.newChannel(2), {}
      local reader = fork(function()
        for value in c:each() do got[#got + 1] = value end
      end)
      for i = 1, 7 do c:send(i) end
      c:close()
      run(reader:join())
      assert.same({ 1, 2, 3, 4, 5, 6, 7 }, got)
    end)
  end)

  it("hold no more than `max`, and let senders in by turns", function()
    within(function(fork)
      local c, sent = channels.newChannel(1), {}
      for i = 1, 3 do
        fork(function()
          c:send(i)
          sent[#sent + 1] = i
        end)
      end
      pause()
      assert.same({ 1 }, sent)
      assert.equal(1, c:size())
      assert.equal(1, c:receive())
      pause()
      assert.same({ 1, 2 }, sent)
      assert.equal(2, c:receive())
      assert.equal(3, c:receive())
      assert.equal(0, c:size())
    end)
  end)

  it("lose nothing when a receiver is interrupted just after it was woken", function()
    within(function(fork)
      local c, got = channels.newChannel(1), {}
      local first = fork(function() got.first = c:receive() end)
      fork(function() got.second = c:receive() end)
      pause()
      c:send("a")
      first:interruptUnsafe()
      pause()
      assert.same({ second = "a" }, got)
    end)
  end)

  it("lose nothing when that happens and the channel is closed", function()
    within(function(fork)
      local c, got = channels.newChannel(1), {}
      local first = fork(function() c:receive() end)
      fork(function() got.value, got.ended = c:receive(), c:receive() == nil end)
      pause()
      c:send("a")
      first:interruptUnsafe()
      c:close()
      pause()
      assert.same({ value = "a", ended = true }, got)
    end)
  end)

  it("wake another receiver when a sender that waited gets in", function()
    within(function(fork)
      local c, got = channels.newChannel(1), {}
      for _ = 1, 2 do
        fork(function()
          local value = c:receive()
          got[#got + 1] = value
        end)
      end
      pause()
      -- Both in the same moment, so the second has to wait until the first is taken.
      c:send("a")
      c:send("b")
      pause()
      assert.same({ "a", "b" }, got)
    end)
  end)

  it("forget a sender that is interrupted", function()
    within(function(fork)
      local c = channels.newChannel(1)
      c:send("a")
      local late = fork(function() c:send("b") end)
      fork(function() c:send("c") end)
      pause()
      run(late:interrupt())
      assert.equal("a", c:receive())
      assert.equal("c", c:receive())
      assert.equal(0, c:size())
    end)
  end)

  it("fail those who wait to send when it is closed, and keep what is in it", function()
    within(function(fork)
      local c = channels.newChannel(1)
      c:send("a")
      local late = fork(function() c:send("b") end)
      pause()
      c:close()
      c:close()
      local exit = run(late:await())
      assert.equal("luajoon.channels/Closed", exit.cause.reasons[1].error._tag)
      assert.equal("a", c:receive())
      assert.is_nil(c:receive())
      assert.is_nil(c:receive())
    end)
  end)

  it("lose nothing to a timeout that ends at the same moment", function()
    within(function(fork)
      local c, ring = channels.newChannel(1), nil
      local scheduler = run(E.withFiber(function(fiber) return E.succeed(fiber.scheduler) end))
      scheduler.after = function(_, _, task)
        ring = task
        return function() end
      end
      local wait = fork(function() return run(gen(function() return c:receive() end):timeout(10)) end)
      for _ = 1, 5 do run(E.yieldNow) end
      scheduler.after = nil
      if not ring then error("no timer") end
      ring()
      c:send("a")
      assert.same({ _tag = "Some", value = "a" }, run(wait:join()))
    end)
  end)

  it("refuse a second program or request", function()
    local c = channels.newChannel(2)
    T.value(gen(function() c:send(1) end))
    local exit = T.run(gen(function() c:receive() end))
    assert.equal("Die", T.reasons(exit))
    assert.matches("can't be shared between requests", tostring(exit.cause.reasons[1].defect))
  end)

  it("need a size", function()
    for _, max in ipairs({ 0, -1, 1.5, math.huge, 0 / 0 }) do
      assert.has_error(function() channels.newChannel(max) end)
    end
  end)
end)
