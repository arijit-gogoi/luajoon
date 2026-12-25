-- Schedules for .joon programs, declared in lib/schedule.d.joon.
--
-- A schedule is a function that says how long to wait before the next run, or nil when
-- there is none. It keeps nothing itself, so `luajoon.jobs` can go on with one after the
-- program was started again.

local Effect = require("luajoon.effect")
local time = require("luajoon.time")

local gen, run = Effect.gen, Effect.run
local floor = math.floor

local schedule = {}

---What a schedule may ask.
---@class luajoon.Moment
---@field n integer 1 before the first wait
---@field elapsed number milliseconds since the beginning
---@field now number milliseconds since 1970
---@field last number? the run before was due after this many milliseconds
---@field due number? and that was at this moment

---@class luajoon.Schedule
---@field wait fun(at: luajoon.Moment): number? how long to wait, in milliseconds
---@field text string says the same as another only if they are the same
---@field clock boolean? whether it goes by the clock on the wall
---@field pace number? for `every`
local Schedule = {}
Schedule.__index = Schedule

local function make(text, wait, more)
  local out = { text = text, wait = wait }
  for k, v in pairs(more or {}) do out[k] = v end
  return setmetatable(out, Schedule)
end

local function show(n) return ("%.14g"):format(n) end

---Stop the program for a number that makes no sense.
local function positive(n, what, zero)
  if not (n > 0 or zero and n == 0) or n == math.huge then
    error(what .. " must be " .. (zero and "at least 0" or "more than 0") .. ", but is " .. show(n), 3)
  end
end

local function change(self, text, wait)
  return make(self.text .. text, wait, { clock = self.clock, pace = self.pace })
end

function Schedule:times(n)
  positive(n, "the number of times", true)
  return change(self, " times " .. show(n), function(at) return at.n <= n and self.wait(at) or nil end)
end

function Schedule:within(ms)
  positive(ms, "the time", true)
  return change(self, " within " .. show(ms), function(at)
    local wait = self.wait(at)
    return wait and at.elapsed + wait <= ms and wait or nil
  end)
end

local function onlyWaits(self, name)
  if self.clock then error("`" .. name .. "` would move the times of day of `daily` and `cron`", 3) end
end

function Schedule:capped(ms)
  positive(ms, "the longest wait")
  onlyWaits(self, "capped")
  return change(self, " capped " .. show(ms), function(at)
    local wait = self.wait(at)
    return wait and math.min(wait, ms)
  end)
end

function Schedule:jittered()
  onlyWaits(self, "jittered")
  return change(self, " jittered", function(at)
    local wait = self.wait(at)
    return wait and wait * (0.8 + 0.4 * math.random())
  end)
end

---The first time after `now`, in milliseconds since 1970. `every` counts on from `anchor`.
function Schedule:after(now, anchor)
  local at = { n = 1, elapsed = 0, now = now }
  if anchor and self.pace then at.elapsed = math.max(now - anchor, 0) end
  local wait = self.wait(at)
  return wait and floor(now + wait + 0.5)
end

function Schedule:next(after)
  local ms = self:after(after.ms)
  return ms and time.fromSeconds(ms / 1000)
end

function schedule.pause(ms)
  positive(ms, "the pause", true)
  return make("pause " .. show(ms), function() return ms end)
end

function schedule.every(ms)
  positive(ms, "the time between two runs")
  return make("every " .. show(ms), function(at)
    -- A timer can be a little early, which must not make it run twice.
    local since = math.max(at.elapsed, at.last or 0)
    return (floor(since / ms) + 1) * ms - at.elapsed
  end, { pace = ms })
end

function schedule.growing(ms, factor)
  factor = factor or 2
  positive(ms, "the first wait")
  positive(factor, "the factor")
  -- A wait of a million years is as good as any longer one.
  return make("growing " .. show(ms) .. " by " .. show(factor), function(at)
    return math.min(ms * factor ^ (at.n - 1), 3e16)
  end)
end

-- Times of day -----------------------------------------------------------------------------

local MONTHS = { JAN = 1, FEB = 2, MAR = 3, APR = 4, MAY = 5, JUN = 6, JUL = 7, AUG = 8, SEP = 9, OCT = 10, NOV = 11, DEC = 12 }
local WEEKDAYS = { SUN = 0, MON = 1, TUE = 2, WED = 3, THU = 4, FRI = 5, SAT = 6 }
local FIELDS = {
  { name = "minute", from = 0, to = 59 },
  { name = "hour", from = 0, to = 23 },
  { name = "day of the month", from = 1, to = 31 },
  { name = "month", from = 1, to = 12, names = MONTHS },
  { name = "weekday", from = 0, to = 7, names = WEEKDAYS },
}

---The numbers that a field such as `1-5,10/2` allows, or nil and what is wrong.
local function readField(text, field)
  local function number(word)
    local n = field.names and field.names[word:upper()] or word:match("^%d+$") and tonumber(word)
    return n and n >= field.from and n <= field.to and n or nil
  end
  local out = {}
  for part in (text .. ","):gmatch("([^,]*),") do
    local range, step = part:match("^([^/]*)/?(.*)$")
    local from, to
    if range == "*" then
      from, to = field.from, field.to
    else
      local a, b = range:match("^(%w+)%-(%w+)$")
      from = number(a or range)
      -- `10/2` goes on from 10.
      to = b and number(b) or not b and (step ~= "" and field.to or from)
    end
    local by = step == "" and 1 or tonumber(step:match("^%d+$"))
    if not from or not to or from > to or not by or by == 0 or part:find("/$") then
      return nil, ("`%s` isn't a number for the %s, from %d to %d"):format(part, field.name, field.from, field.to)
    end
    for n = from, to, by do out[n] = true end
  end
  return out
end

---How long a schedule can go without a day: from one 29 February to the next.
local MAX_DAYS = 8 * 366 + 1

local function listOf(set, from, to)
  local out = {}
  for n = from, to do
    if set[n] then out[#out + 1] = n end
  end
  return out
end

---Give a function from a moment to the next one that fits, or nil if there is none.
local function finder(text, zone)
  local words = {}
  for word in text:gmatch("%S+") do words[#words + 1] = word end
  if #words ~= 5 then return nil, "it needs 5 parts: minute, hour, day of the month, month and weekday" end
  local sets = {}
  for i, field in ipairs(FIELDS) do
    local set, problem = readField(words[i], field)
    if not set then return nil, problem end
    sets[i] = set
  end
  local minutes, hours, days, months, weekdays = sets[1], sets[2], sets[3], sets[4], sets[5]
  -- Sunday can be 0 or 7, and `luajoon.time` has 7.
  weekdays[7] = weekdays[7] or weekdays[0]
  local anyDay, anyWeekday = words[3]:sub(1, 1) == "*", words[5]:sub(1, 1) == "*"
  local everyHour = words[2] == "*"
  local minuteList, hourList = listOf(minutes, 0, 59), listOf(hours, 0, 23)

  local function fits(date)
    if not months[date.month] then return false end
    local day, weekday = days[date.day], weekdays[date.weekday]
    -- As in Unix: if both are given, one of them is enough.
    if not anyDay and not anyWeekday then return day or weekday end
    return day and weekday
  end

  return function(after)
    local moment = time.fromSeconds(after / 1000)
    local date = moment:toDate(zone)
    for _ = 0, MAX_DAYS do
      if fits(date) then
        local best
        if everyHour then
          -- Through every minute that passes, so that an hour that comes twice counts twice.
          local start = math.max(date:at(zone).ms, (floor(after / 60000) + 1) * 60000)
          local finish = date:addDays(1):at(zone).ms
          for ms = start, finish - 1, 60000 do
            local clock = time.fromSeconds(ms / 1000):inZone(zone)
            if minutes[clock.minute] and clock.date == date then return ms end
          end
        else
          -- Where clocks change, a later time can come first.
          for _, hour in ipairs(hourList) do
            for _, minute in ipairs(minuteList) do
              local ms = date:at(zone, hour, minute).ms
              if ms > after and (not best or ms < best) then best = ms end
            end
          end
        end
        if best then return best end
      end
      date = date:addDays(1)
    end
  end
end

local function onClock(text, zone, level)
  local find, problem = finder(text, zone)
  if find and not find(time.now().ms) then problem = "no year has such a day" end
  if problem then error("`" .. text .. "` isn't a time for `cron`: " .. problem, level + 1) end
  return make("cron " .. text .. " " .. zone.name, function(at)
    -- The clock can be a little behind the timer, which must not make it run twice.
    local due = find(math.max(at.now, at.due or 0))
    return due and due - at.now
  end, { clock = true })
end

function schedule.cron(text, zone) return onClock(text, zone, 2) end

function schedule.daily(zone, hour, minute)
  minute = minute or 0
  local function whole(n, max) return n % 1 == 0 and n >= 0 and n <= max end
  if not (whole(hour, 23) and whole(minute, 59)) then
    error(("there is no time %s:%s"):format(show(hour), show(minute)), 2)
  end
  return onClock(("%d %d * * *"):format(minute, hour), zone, 2)
end

-- Running ----------------------------------------------------------------------------------

---The longest sleep before looking at the clock again, which can be set, or go on while the
---computer sleeps.
local LOOK = 60000

---Go through a schedule: each call waits for the next run, or gives false at the end.
local function waiter(plan)
  local scheduler = Effect.currentFiber().scheduler
  local began, n, last, due = scheduler:now(), 0, nil, nil
  return function()
    n = n + 1
    local elapsed, now = scheduler:now() - began, time.now().ms
    local wait = plan.wait({ n = n, elapsed = elapsed, now = now, last = last, due = due })
    if not wait then return false end
    last, due = elapsed + wait, now + wait
    if not plan.clock then
      run(Effect.sleep(wait))
      return true
    end
    while true do
      local left = due - time.now().ms
      if left <= 0 then return true end
      run(Effect.sleep(math.min(left, LOOK)))
    end
  end
end

function schedule.retryWith(plan, body, again)
  local wait = waiter(plan)
  while true do
    local failure
    local value = run(gen(body):catchAll(function(err)
      failure = { err }
      return Effect.void
    end))
    if not failure then return value end
    if again and not again(failure[1]) or not wait() then return run(Effect.fail(failure[1])) end
  end
end

function schedule.runOn(plan, body)
  local wait = waiter(plan)
  while wait() do body() end
end

return schedule
