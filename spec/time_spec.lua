local time = require("luajoon.time")

local function at(text) return assert(time.parseTime(text)) end

describe("time", function()
  it("knows every day from the year 1 to 9999", function()
    local day, n = time.date(1, 1, 1), 0
    while day.year < 9999 do
      assert.equal(day, time.date(day.year, day.month, day.day))
      assert.equal(day, time.parseDate(day:text()))
      day, n = day:addDays(97), n + 1
    end
    assert.equal(37647, n)
    assert.has_error(function() return time.date(9999, 12, 31):addDays(1) end)
    assert.has_error(function() return time.date(1, 1, 1):addDays(-1) end)
    assert.has_error(function() return time.date(2026, 1, 1):addDays(0.5) end)
  end)

  -- Compared with Python's zoneinfo.
  it("follows the changes of a zone", function()
    for _, case in ipairs({
      { "Europe/Berlin", "2026-03-29T00:59:59Z", 3600 },
      { "Europe/Berlin", "2026-03-29T01:00:00Z", 7200 },
      { "Europe/Berlin", "2026-10-25T01:00:00Z", 3600 },
      { "Australia/Sydney", "2060-01-01T00:00:00Z", 39600 },
      { "Australia/Sydney", "2060-07-01T00:00:00Z", 36000 },
      { "Asia/Kolkata", "2100-01-01T00:00:00Z", 19800 },
      { "America/New_York", "2070-03-09T06:59:59Z", -18000 },
      { "America/New_York", "2070-03-09T07:00:00Z", -14400 },
      { "-03:30", "2026-01-01T00:00:00Z", -12600 },
      { "UTC", "2026-01-01T00:00:00Z", 0 },
    }) do
      assert.equal(case[3], time.zone(case[1]):offset(at(case[2])), case[1] .. " " .. case[2])
    end
  end)

  it("keeps one table for each value", function()
    assert.is_true(rawequal(at("2026-12-24T21:31:52Z"), at("2026-12-25T03:01:52.000+05:30")))
    assert.is_true(rawequal(time.date(2026, 12, 24), time.date(2026, 12, 23):addDays(1)))
  end)

  it("reads times before 1970", function()
    assert.equal("1969-12-31T23:59:59.500Z", at("1969-12-31T23:59:59.5Z"):text())
    assert.equal(-0.5, at("1969-12-31T23:59:59.5Z"):seconds())
  end)

  it("takes the form that SQLite writes only where asked", function()
    assert.is_nil(time.parseTime("2026-12-24 21:31:52"))
    assert.equal(at("2026-12-24T21:31:52Z"), time.parseTime("2026-12-24 21:31:52", true))
  end)
end)
