local T = require("spec.helper")
local schedule = require("luajoon.schedule")
local time = require("luajoon.time")

local Effect = T.L.Effect

describe("schedules", function()
  local realNow = time.now
  -- 2026-12-24T00:00:00Z
  local START = time.date(2026, 12, 24):at(time.utc).ms
  local scheduler
  before_each(function()
    scheduler = T.L.TestScheduler.new()
    time.now = function() return time.fromSeconds((START + scheduler:now()) / 1000) end
  end)
  after_each(function() time.now = realNow end)

  local function runFor(ms, body)
    local fiber = Effect.runFork(Effect.gen(body), scheduler)
    scheduler:advance(ms)
    return fiber.exit
  end

  ---When `runOn` runs something that takes `duration`, in milliseconds since the start.
  local function runs(plan, ms, duration)
    local out = {}
    local exit = runFor(ms, function()
      schedule.runOn(plan, function()
        out[#out + 1] = math.floor(scheduler:now() + 0.5)
        if duration then Effect.run(Effect.sleep(duration)) end
      end)
    end)
    return out, exit
  end

  it("waits after each run, or keeps a pace", function()
    assert.same({ 100, 230, 360 }, (runs(schedule.pause(100), 400, 30)))
    scheduler = T.L.TestScheduler.new()
    assert.same({ 100, 200, 300, 400 }, (runs(schedule.every(100), 400, 30)))
    scheduler = T.L.TestScheduler.new()
    -- Those that a slow run misses are left out.
    assert.same({ 100, 400, 700 }, (runs(schedule.every(100), 700, 250)))
  end)

  it("grows, up to a limit", function()
    assert.same({ 100, 300, 700, 1500 }, (runs(schedule.growing(100), 2000)))
    scheduler = T.L.TestScheduler.new()
    assert.same({ 100, 400, 900, 1400 }, (runs(schedule.growing(100, 3):capped(500), 1500)))
    scheduler = T.L.TestScheduler.new()
    local out, exit = runs(schedule.growing(100):within(700), 5000)
    assert.same({ 100, 300, 700 }, out)
    assert.equal("Success", exit._op)
    scheduler = T.L.TestScheduler.new()
    assert.same({ 100, 300 }, (runs(schedule.growing(100):times(2), 5000)))
  end)

  it("makes waits a little longer or shorter", function()
    for _ = 1, 50 do
      local wait = schedule.pause(100):jittered().wait({ n = 1, elapsed = 0, now = 0 })
      assert.is_true(wait >= 80 and wait <= 120)
    end
  end)

  it("runs at times of day, also when the timer is early", function()
    local HOUR = 3600000
    assert.same({ 2 * HOUR, 26 * HOUR }, (runs(schedule.daily(time.utc, 2), 30 * HOUR)))
    -- A timer that wakes too early, or a clock that is behind.
    scheduler = T.L.TestScheduler.new()
    local after = scheduler.after
    function scheduler:after(ms, task) return after(self, ms > 10 and ms - 1 or ms, task) end
    assert.same({ 2 * HOUR, 26 * HOUR }, (runs(schedule.daily(time.utc, 2), 30 * HOUR)))
  end)

  it("counts retries, and stops at the first other error", function()
    local tries = 0
    local exit = runFor(1000, function()
      schedule.retryWith(schedule.pause(10):times(3), function()
        tries = tries + 1
        Effect.run(Effect.fail({ _tag = "Busy" }))
      end)
    end)
    assert.equal(4, tries)
    assert.equal("Fail", T.reasons(exit))
    tries = 0
    scheduler = T.L.TestScheduler.new()
    runFor(1000, function()
      schedule.retryWith(schedule.pause(10), function()
        tries = tries + 1
        Effect.run(Effect.fail({ _tag = tries < 3 and "Busy" or "Gone" }))
      end, function(err) return err._tag == "Busy" end)
    end)
    assert.equal(3, tries)
  end)

  it("counts on from a time that was kept", function()
    assert.equal(1500, schedule.every(100):after(1420, 1000))
    assert.equal(1600, schedule.every(100):after(1500, 1000))
    assert.equal(1520, schedule.every(100):after(1420))
  end)

  it("explains mistakes", function()
    local function problem(f, ...)
      local ok, text = pcall(f, ...)
      assert.is_false(ok)
      return (text:gsub("^[^:]+:%d+: ", ""))
    end
    local utc = time.utc
    assert.equal("`0 25 * * *` isn't a time for `cron`: `25` isn't a number for the hour, from 0 to 23", problem(schedule.cron, "0 25 * * *", utc))
    assert.equal("`0 2 * *` isn't a time for `cron`: it needs 5 parts: minute, hour, day of the month, month and weekday",
      problem(schedule.cron, "0 2 * *", utc))
    assert.equal("`0 0 30 2 *` isn't a time for `cron`: no year has such a day", problem(schedule.cron, "0 0 30 2 *", utc))
    for _, bad in ipairs({ "5-1", "1/0", "1/", "", ",", "x", "1-", "-1", "60", "1.5" }) do
      problem(schedule.cron, (bad == "" and "" or bad) .. " * * * *", utc)
    end
    assert.equal("there is no time 24:0", problem(schedule.daily, utc, 24))
    assert.equal("the time between two runs must be more than 0, but is 0", problem(schedule.every, 0))
    assert.equal("`capped` would move the times of day of `daily` and `cron`",
      problem(function() return schedule.daily(utc, 2):capped(5) end))
  end)
end)
