-- The scheduler on a real event loop.
local T = require("helper")
local uv = require("luv")
local L = T.L
local E = L.Effect

local function run(eff)
  local exit
  local cancel = E.runCallback(eff, { onExit = function(e) exit = e end })
  return function() uv.run() return exit end, cancel
end

describe("luv scheduler", function()
  it("sleeps in real time and leaves nothing behind", function()
    local before = uv.hrtime()
    local exit = run(E.sleep(20):as("done"))()
    assert.equal("done", exit.value)
    assert.is_true(uv.hrtime() - before >= 15e6)
    assert.is_false(uv.loop_alive())
  end)

  it("closes the timer on interrupt", function()
    local finish, cancel = run(E.sleep(60000))
    uv.new_timer():start(5, 0, cancel)
    assert.equal("Interrupt", T.reasons(finish()))
  end)

  it("lets timers fire while a fiber is busy", function()
    local function forever() return E.yieldNow:flatMap(forever) end
    assert.equal("None", run(forever():timeout(5))().value._tag)
  end)

  it("resumes from I/O callbacks", function()
    local eff = E.async(function(resume)
      uv.fs_stat("/", function(err, stat) resume(err and E.fail(err) or E.succeed(stat.type)) end)
    end)
    assert.equal("directory", run(eff)().value)
  end)

  it("runs several fibers at once", function()
    local before = uv.hrtime()
    run(E.all({ E.sleep(30), E.sleep(30), E.sleep(30) }, { concurrency = "unbounded" }))()
    assert.is_true(uv.hrtime() - before < 80e6)
  end)
end)
