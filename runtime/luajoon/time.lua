-- Days, moments and time zones for .joon programs, declared in lib/time.d.joon.
--
-- Two dates of the same day are the same table, and so are two equal times. So `==`
-- and the keys of a map work, and a program can't change one, because its fields are
-- `read`.

local clock = require("luajoon.clock")
local host = require("luajoon.host")

local time = {}

local floor = math.floor
local DAY = 86400000

-- Days --------------------------------------------------------------------------------

---Days since 1970-01-01. This counts from March, so that a leap day ends its year.
local function daysOf(year, month, day)
  if month <= 2 then year = year - 1 end
  local era = floor(year / 400)
  local inEra = year - era * 400
  local inYear = floor((153 * ((month + 9) % 12) + 2) / 5) + day - 1
  return era * 146097 + inEra * 365 + floor(inEra / 4) - floor(inEra / 100) + inYear - 719468
end

local function dayOf(days)
  local z = days + 719468
  local era = floor(z / 146097)
  local n = z - era * 146097
  local inEra = floor((n - floor(n / 1460) + floor(n / 36524) - floor(n / 146096)) / 365)
  local inYear = n - (365 * inEra + floor(inEra / 4) - floor(inEra / 100))
  local m = floor((5 * inYear + 2) / 153)
  local month = (m + 2) % 12 + 1
  return inEra + era * 400 + (month <= 2 and 1 or 0), month, inYear - floor((153 * m + 2) / 5) + 1
end

local function lengthOf(year, month)
  if month == 2 then return (year % 4 == 0 and (year % 100 ~= 0 or year % 400 == 0)) and 29 or 28 end
  return (month == 4 or month == 6 or month == 9 or month == 11) and 30 or 31
end

local FIRST, LAST = daysOf(1, 1, 1), daysOf(9999, 12, 31)

---@class luajoon.Date
---@field year number
---@field month number
---@field day number
---@field weekday number 1 is Monday
---@field days number since 1970-01-01, for this file
local Date = {}
Date.__index = Date

local dates = setmetatable({}, { __mode = "v" })

---@return luajoon.Date
local function fromDays(days)
  if not (days >= FIRST and days <= LAST) then error("dates go from the year 1 to 9999", 3) end
  local out = dates[days]
  if not out then
    local year, month, day = dayOf(days)
    out = setmetatable({ year = year, month = month, day = day, weekday = (days + 3) % 7 + 1, days = days }, Date)
    dates[days] = out
  end
  return out
end

local function isDay(year, month, day)
  return year >= 1 and year <= 9999 and month >= 1 and month <= 12 and day >= 1 and day <= lengthOf(year, month)
    and year % 1 == 0 and month % 1 == 0 and day % 1 == 0
end

function time.date(year, month, day)
  if not isDay(year, month, day) then error(("there is no day %s-%s-%s"):format(year, month, day), 2) end
  return fromDays(daysOf(year, month, day))
end

---@return luajoon.Date?
function time.parseDate(text)
  local y, m, d = text:match("^(%d%d%d%d)%-(%d%d)%-(%d%d)$")
  y, m, d = tonumber(y), tonumber(m), tonumber(d)
  if not y or not isDay(y, m, d) then return nil end
  return fromDays(daysOf(y, m, d))
end

local function whole(n, what)
  if n % 1 ~= 0 then error(what .. " must be a whole number, but is " .. tostring(n), 3) end
  return floor(n)
end

function Date:addDays(n) return fromDays(self.days + whole(n, "days")) end

---A day that the month doesn't have becomes its last one.
function Date:addMonths(n)
  local months = self.year * 12 + self.month - 1 + whole(n, "months")
  local year, month = floor(months / 12), months % 12 + 1
  return fromDays(daysOf(year, month, math.min(self.day, lengthOf(year, month))))
end

function Date:startOfMonth() return fromDays(self.days - self.day + 1) end
function Date:endOfMonth() return fromDays(self.days - self.day + lengthOf(self.year, self.month)) end
function Date:daysUntil(other) return other.days - self.days end
function Date:text() return ("%04d-%02d-%02d"):format(self.year, self.month, self.day) end
Date.__tostring = Date.text
-- What HTML, JSON, SQLite and logs take instead of the table.
Date.__text = Date.text
-- The compiler can keep one in a `const`; see `moment`.
Date.__moment = true
function Date.__lt(a, b) return a.days < b.days end
function Date.__le(a, b) return a.days <= b.days end

-- Text with patterns --------------------------------------------------------------------

local MONTHS = {
  "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November",
  "December",
}
local WEEKDAYS = { "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday" }

local function two(n) return ("%02d"):format(n) end

local OF_DAY = {
  Y = function(t) return ("%04d"):format(t.date.year) end,
  y = function(t) return two(t.date.year % 100) end,
  m = function(t) return two(t.date.month) end,
  B = function(t) return MONTHS[t.date.month] end,
  b = function(t) return MONTHS[t.date.month]:sub(1, 3) end,
  d = function(t) return two(t.date.day) end,
  e = function(t) return ("%d"):format(t.date.day) end,
  A = function(t) return WEEKDAYS[t.date.weekday] end,
  a = function(t) return WEEKDAYS[t.date.weekday]:sub(1, 3) end,
  F = function(t) return t.date:text() end,
}

---`+05:30`
local function showOffset(seconds)
  local minutes = floor(math.abs(seconds) / 60)
  return (seconds < 0 and "-" or "+") .. two(floor(minutes / 60)) .. ":" .. two(minutes % 60)
end

local OF_CLOCK = {
  H = function(t) return two(t.hour) end,
  I = function(t) return two((t.hour + 11) % 12 + 1) end,
  l = function(t) return ("%d"):format((t.hour + 11) % 12 + 1) end,
  M = function(t) return two(t.minute) end,
  S = function(t) return two(t.second) end,
  p = function(t) return t.hour < 12 and "AM" or "PM" end,
  T = function(t) return two(t.hour) .. ":" .. two(t.minute) .. ":" .. two(t.second) end,
  z = function(t) return showOffset(t.offset) end,
}

local function format(pattern, clock)
  return (pattern:gsub("%%(.?)", function(c)
    if c == "%" then return "%" end
    local show = OF_DAY[c] or clock.hour and OF_CLOCK[c]
    if show then return show(clock) end
    if OF_CLOCK[c] then error("a date has no time of day, so `%" .. c .. "` can't be in its format", 4) end
    error("there is no `%" .. c .. "`; `luajoon doc luajoon.time` lists what a format can have", 4)
  end))
end

function Date:format(pattern) return format(pattern, { date = self }) end

-- Time zones ----------------------------------------------------------------------------

---@class luajoon.Zone
---@field name string
---@field at number[]? when each offset starts, in seconds since 1970
---@field offsets number[]? one more than `at`: the first counts before all of them
---@field rule table? what comes after the last
---@field fixed number? the only offset, in seconds
local Zone = {}
Zone.__index = Zone
Zone.__tostring = function(self) return self.name end
Zone.__text = Zone.__tostring

local function sign(text) return text:sub(1, 1) == "-" and -1 or 1 end

---`5:30` or `-3` in seconds.
local function clockSeconds(text)
  local h, m, s = text:match("^[+-]?(%d+):?(%d*):?(%d*)$")
  return sign(text) * (tonumber(h) * 3600 + (tonumber(m) or 0) * 60 + (tonumber(s) or 0))
end

---When a rule such as `M3.2.0/2` (the second Sunday in March) holds, as days and seconds.
local function readRule(text)
  local day, at = text:match("^([^/]+)/?(.*)$")
  local seconds = at == "" and 7200 or clockSeconds(at)
  local month, week, weekday = day:match("^M(%d+)%.(%d)%.(%d)$")
  if month then
    month, week, weekday = tonumber(month), tonumber(week), tonumber(weekday)
    return function(year)
      local first = daysOf(year, month, 1)
      -- 1970-01-01 was a Thursday, and 0 is Sunday here.
      local d = first + (weekday - (first + 4) % 7) % 7 + (week - 1) * 7
      while d >= first + lengthOf(year, month) do d = d - 7 end
      return d * 86400 + seconds
    end
  end
  local julian, n = day:match("^(J?)(%d+)$")
  n = tonumber(n)
  return function(year)
    local skipped = julian == "J" and n >= 60 and lengthOf(year, 2) == 29 and 1 or 0
    return (daysOf(year, 1, 1) + n + skipped - (julian == "J" and 1 or 0)) * 86400 + seconds
  end
end

---The end of a zone file, such as `EST5EDT,M3.2.0,M11.1.0`, says how it goes on.
local function readFooter(text)
  local function name(at)
    return text:match("^<[^>]+>()", at) or text:match("^%a+()", at)
  end
  local at = name(1)
  if not at then return nil end
  local offset, after = text:match("^([+-]?[%d:]+)()", at)
  if not offset then return nil end
  local out = { standard = -clockSeconds(offset) }
  local summer = name(after)
  if not summer then return out end
  local own, rest = text:match("^([+-]?[%d:]*)()", summer)
  out.summer = own ~= "" and -clockSeconds(own) or out.standard + 3600
  local from, to = text:match("^,([^,]+),([^,]+)$", rest)
  if not from then return nil end
  out.from, out.to = readRule(from), readRule(to)
  return out
end

---The number in `size` bytes, which can be negative.
local function number(data, at, size)
  local n = data:byte(at)
  if n >= 128 then n = n - 256 end
  for i = 1, size - 1 do n = n * 256 + data:byte(at + i) end
  return n
end

---A file of the time zone database (RFC 8536).
local function readZone(name, data)
  if data:sub(1, 4) ~= "TZif" then return nil end
  local function header(at)
    local n = {}
    for i = 0, 5 do n[i + 1] = number(data, at + 20 + i * 4, 4) end
    return n[1], n[2], n[3], n[4], n[5], n[6]
  end
  local start, size = 1, 4
  local isUt, isStd, leaps, times, types, chars = header(start)
  if data:byte(5) >= 50 then
    -- The first part has only 32 bits for a time. The same follows with 64.
    start = start + 44 + times * 5 + types * 6 + chars + leaps * 8 + isStd + isUt
    size = 8
    isUt, isStd, leaps, times, types, chars = header(start)
  end
  local at = start + 44
  local kinds = at + times * size
  local infos = kinds + times
  local function offsetOf(kind) return number(data, infos + kind * 6, 4) end
  local out = { name = name, at = {}, offsets = { offsetOf(0) } }
  for i = 1, times do
    out.at[i] = number(data, at + (i - 1) * size, size)
    out.offsets[i + 1] = offsetOf(data:byte(kinds + i - 1))
  end
  if size == 8 then
    local footer = infos + types * 6 + chars + leaps * 12 + isStd + isUt
    out.rule = readFooter(data:match("^\n([^\n]*)\n", footer) or "")
  end
  return setmetatable(out, Zone)
end

local PLACES = { "/usr/share/zoneinfo/", "/usr/lib/zoneinfo/", "/usr/share/lib/zoneinfo/", "/etc/zoneinfo/" }
local zones = {}

local function readFile(name)
  for _, place in ipairs(PLACES) do
    local file = io.open(place .. name, "rb")
    -- Reading a directory gives nil.
    local data = file and file:read("*a")
    if file then file:close() end
    if data then return data end
  end
end

---@return luajoon.Zone?
function time.findZone(name)
  if zones[name] then return zones[name] end
  local h, m = name:match("^[+-](%d%d):(%d%d)$")
  local out
  if name == "UTC" then
    out = setmetatable({ name = name, fixed = 0 }, Zone)
  elseif h then
    h, m = tonumber(h), tonumber(m)
    if h > 14 or m > 59 then return nil end
    out = setmetatable({ name = name, fixed = sign(name) * (h * 3600 + m * 60) }, Zone)
  elseif name:find("^%a[%w_+/-]*$") then
    local data = readFile(name)
    out = data and readZone(name, data)
  end
  zones[name] = out
  return out
end

function time.zone(name)
  local out = time.findZone(name)
  if out then return out end
  local hint = "a name looks like Asia/Kolkata, and an offset like +05:30"
  if name:find("/", 1, true) and not readFile("Europe/London") then
    hint = "this computer has no list of time zones; on Linux, the package `tzdata` has it"
  end
  error("there is no time zone `" .. name .. "` (" .. hint .. ")", 2)
end

time.utc = time.findZone("UTC")

---The offset from UTC at a moment, all in seconds.
local function offsetAt(zone, seconds)
  if zone.fixed then return zone.fixed end
  local at = zone.at
  local rule = zone.rule
  if rule and (#at == 0 or seconds >= at[#at]) then
    if not rule.summer then return rule.standard end
    local year = dayOf(floor((seconds + rule.standard) / 86400))
    local from, to = rule.from(year) - rule.standard, rule.to(year) - rule.summer
    local summer
    if from < to then summer = seconds >= from and seconds < to else summer = seconds >= from or seconds < to end
    return summer and rule.summer or rule.standard
  end
  -- The number of changes up to now.
  local low, high = 0, #at
  while low < high do
    local middle = floor((low + high + 1) / 2)
    if at[middle] <= seconds then low = middle else high = middle - 1 end
  end
  return zone.offsets[low + 1]
end

---What to add to the time in UTC, in seconds.
function Zone:offset(moment) return offsetAt(self, floor(moment.ms / 1000)) end

-- Moments -------------------------------------------------------------------------------

---@class luajoon.Time
---@field ms number since 1970 in UTC, for this file
local Time = {}
Time.__index = Time

local times = setmetatable({}, { __mode = "v" })

local function inRange(ms) return ms >= FIRST * DAY and ms < (LAST + 1) * DAY end

---@return luajoon.Time
local function fromMs(ms)
  ms = floor(ms)
  if not inRange(ms) then error("times go from the year 1 to 9999", 3) end
  local out = times[ms]
  if not out then
    out = setmetatable({ ms = ms }, Time)
    times[ms] = out
  end
  return out
end

function time.now()
  if clock.running then return fromMs(clock.running:wall() + 0.5) end
  if host then return fromMs(host.now() + 0.5) end
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.now then
    ngx.update_time()
    return fromMs(ngx.now() * 1000 + 0.5)
  end
  local ok, uv = pcall(require, "luv")
  if ok and uv.gettimeofday then
    local seconds, micros = uv.gettimeofday()
    return fromMs(seconds * 1000 + micros / 1000)
  end
  return fromMs(os.time() * 1000)
end

function time.fromSeconds(seconds) return fromMs(seconds * 1000 + 0.5) end

---@param text string
---@param loose boolean? also what SQLite's `CURRENT_TIMESTAMP` gives, which is in UTC
---@return luajoon.Time?
function time.parseTime(text, loose)
  local day, h, m, s, rest = text:match("^(%d%d%d%d%-%d%d%-%d%d)[Tt](%d%d):(%d%d):(%d%d)(.*)$")
  if not day and loose == true then
    day, h, m, s, rest = text:match("^(%d%d%d%d%-%d%d%-%d%d) (%d%d):(%d%d):(%d%d)(.*)$")
    if day and not rest:find("[Zz+-]") then rest = rest .. "Z" end
  end
  local date = day and time.parseDate(day)
  if not date then return nil end
  h, m, s = tonumber(h), tonumber(m), tonumber(s)
  -- A leap second counts as the one before it.
  if h > 23 or m > 59 or s > 60 then return nil end
  s = math.min(s, 59)
  local digits, zone = rest:match("^%.(%d+)(.*)$")
  zone = zone or rest
  local offset = 0
  if zone ~= "Z" and zone ~= "z" then
    local zh, zm = zone:match("^[+-](%d%d):(%d%d)$")
    zh, zm = tonumber(zh), tonumber(zm)
    if not zh or zh > 23 or zm > 59 then return nil end
    offset = sign(zone) * (zh * 3600 + zm * 60)
  end
  local fraction = digits and tonumber((digits .. "00"):sub(1, 3)) or 0
  local ms = date.days * DAY + (h * 3600 + m * 60 + s - offset) * 1000 + fraction
  return inRange(ms) and fromMs(ms) or nil
end

---Seconds or milliseconds since 1970, as other services send them.
---@return luajoon.Time?
function time.fromNumber(n, unit)
  local ms = unit == "seconds" and n * 1000 + 0.5 or n
  if n ~= n or not inRange(ms) then return nil end
  return fromMs(ms)
end

function time.toNumber(value, unit)
  if unit == "milliseconds" then return value.ms end
  return floor(value.ms / 1000)
end

function Time:seconds() return self.ms % 1000 == 0 and floor(self.ms / 1000) or self.ms / 1000 end
function Time:addSeconds(n) return fromMs(self.ms + n * 1000 + 0.5) end
function Time:secondsUntil(other)
  local ms = other.ms - self.ms
  return ms % 1000 == 0 and floor(ms / 1000) or ms / 1000
end

---What a calendar and a clock on the wall show there.
function Time:inZone(zone)
  local seconds = floor(self.ms / 1000)
  local offset = offsetAt(zone, seconds)
  local there = seconds + offset
  local days = floor(there / 86400)
  local rest = there - days * 86400
  return {
    date = fromDays(days),
    hour = floor(rest / 3600),
    minute = floor(rest / 60) % 60,
    second = rest % 60,
    offset = offset,
  }
end

function Time:toDate(zone) return self:inZone(zone).date end
function Time:format(pattern, zone) return format(pattern, self:inZone(zone)) end

---Always as long, so that sorting the texts sorts the times.
function Time:text()
  local days = floor(self.ms / DAY)
  local rest = self.ms - days * DAY
  return ("%sT%02d:%02d:%02d.%03dZ"):format(fromDays(days):text(), floor(rest / 3600000), floor(rest / 60000) % 60,
    floor(rest / 1000) % 60, rest % 1000)
end

Time.__tostring, Time.__text, Time.__moment = Time.text, Time.text, true
function Time.__lt(a, b) return a.ms < b.ms end
function Time.__le(a, b) return a.ms <= b.ms end

function time.today(zone) return time.now():toDate(zone) end

---Clocks that go forward skip some times, which then count on from before the change.
---Of a time that comes twice, this is the first.
function Date:at(zone, hour, minute, second)
  hour, minute, second = hour or 0, minute or 0, second or 0
  if not (hour >= 0 and hour <= 23 and minute >= 0 and minute <= 59 and second >= 0 and second < 60) then
    error(("there is no time %s:%s:%s"):format(hour, minute, second), 2)
  end
  local there = self.days * 86400 + hour * 3600 + minute * 60 + second
  -- No offset changes twice within two days.
  local before, after = offsetAt(zone, there - 86400), offsetAt(zone, there + 86400)
  local seconds = there - before
  if before ~= after and offsetAt(zone, floor(seconds)) ~= before then
    local other = there - after
    if offsetAt(zone, floor(other)) == after then seconds = other end
  end
  return fromMs(seconds * 1000 + 0.5)
end

---What `<input type="datetime-local">` sends, which has no zone.
---@return luajoon.Time?
function time.parseLocal(text, zone)
  local day, h, m, s = text:match("^(%d%d%d%d%-%d%d%-%d%d)[T ](%d%d):(%d%d):?(%d*)$")
  local date = day and time.parseDate(day)
  h, m, s = tonumber(h), tonumber(m), tonumber(s ~= "" and s or 0)
  if not date or h > 23 or m > 59 or s > 59 then return nil end
  return date:at(zone, h, m, s)
end

-- For the rest of the runtime --------------------------------------------------------------

time.Date, time.Time = Date, Time

---@return "date"|"time"|nil
function time.kind(value)
  if type(value) ~= "table" then return nil end
  local meta = getmetatable(value)
  return meta == Date and "date" or meta == Time and "time" or nil
end

---A date or time from its own text.
function time.moment(text) return time.parseDate(text) or time.parseTime(text) end

return time
