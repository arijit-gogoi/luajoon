-- Counters and timings for .joon programs, declared in lib/observe.d.joon.
--
-- `luajoon serve` has them in Rust, in server/src/metrics.rs, so that they add up over all Luas.
-- Anywhere else, such as in tests on plain Lua, there is only one Lua, which has them itself. In
-- nginx each worker counts for itself, and nothing shows it.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local secret = require("luajoon.secret")

local metrics = {}

---Bytes of one label's value.
local MAX_VALUE = 200

local ESCAPES = { ["\\"] = "\\\\", ['"'] = '\\"', ["\n"] = "\\n" }

---Labels as Prometheus writes them, sorted by name, so that the same labels are the same text.
---@param labels table<string, string>?
---@return string
local function write(labels)
  if not labels then return "" end
  local names = {}
  for name in pairs(labels) do
    if not name:find("^[%a_][%w_]*$") or name:find("^__") or name == "le" then
      error("`" .. name .. "` can't be the name of a label, which has letters, digits and `_`", 0)
    end
    names[#names + 1] = name
  end
  table.sort(names)
  for i, name in ipairs(names) do
    -- Before cutting, which could leave half a secret.
    local value = secret.hide(labels[name])
    if #value > MAX_VALUE then value = value:sub(1, MAX_VALUE):gsub("[\192-\255]?[\128-\191]*$", "") end
    names[i] = name .. '="' .. value:gsub('[\\"\n]', ESCAPES) .. '"'
  end
  return table.concat(names, ",")
end

local function number(value)
  if value ~= value then error("a metric can't take a value that isn't a number (NaN)", 0) end
  return value
end

-- In this Lua ---------------------------------------------------------------------------

---Each has its kind, and its values by their labels.
local own, numbers = {}, {}

local function add(metric, labels, by)
  local values = own[metric].values
  values[labels] = (values[labels] or 0) + by
end

local here = {
  metric = function(name, _, kind)
    local at = numbers[name]
    if not at then
      at = #own + 1
      own[at], numbers[name] = { kind = kind, values = {} }, at
    end
    if own[at].kind ~= kind then return nil, "another kind of metric has this name already" end
    return at
  end,
  addMetric = add,
  setMetric = function(metric, labels, value) own[metric].values[labels] = value end,
  timeMetric = function(metric, labels) add(metric, labels, 1) end,
  readMetric = function(metric, labels) return own[metric].values[labels] or 0 end,
}

local way = host or here

-- Metrics -------------------------------------------------------------------------------

local function declare(name, about, kind, ending)
  if not name:find("^[%a_][%w_]*$") then
    error("`" .. name .. "` can't be the name of a metric, which has letters, digits and `_`", 0)
  end
  if name:find("^luajoon_") then error("names of metrics that begin with `luajoon_` are for the server's own", 0) end
  if name:sub(-#ending) ~= ending then name = name .. ending end
  local metric, problem = way.metric(name, about, kind)
  if not metric then error("the metric `" .. name .. "`: " .. problem, 0) end
  return metric
end

---@class luajoon.Counter
---@field metric integer
local Counter = {}
Counter.__index = Counter

function Counter:add(by, labels)
  by = number(by or 1)
  if by < 0 then error("a counter only goes up; use `newGauge` for what also goes down", 0) end
  way.addMetric(self.metric, write(labels), by)
end

function Counter:value(labels) return way.readMetric(self.metric, write(labels)) end

---@class luajoon.Gauge
---@field metric integer
local Gauge = {}
Gauge.__index = Gauge

function Gauge:set(value, labels) way.setMetric(self.metric, write(labels), number(value)) end
function Gauge:add(by, labels) way.addMetric(self.metric, write(labels), number(by)) end
Gauge.value = Counter.value

---@class luajoon.Timing
---@field metric integer
local Timing = {}
Timing.__index = Timing

function Timing:record(ms, labels) way.timeMetric(self.metric, write(labels), math.max(number(ms), 0)) end

function Timing:measure(body, labels)
  local fiber = Effect.currentFiber()
  if not fiber then error("`measure` needs a fiber", 2) end
  -- Now, because the table may change until then.
  local text, start = write(labels), fiber.scheduler:precise()
  return Effect.inside(fiber.context, body, function()
    way.timeMetric(self.metric, text, math.max(fiber.scheduler:precise() - start, 0))
  end)
end

Timing.count = Counter.value

---@param name string
---@param about string
function metrics.newCounter(name, about)
  return setmetatable({ metric = declare(name, about, "counter", "_total") }, Counter)
end

---@param name string
---@param about string
function metrics.newGauge(name, about) return setmetatable({ metric = declare(name, about, "gauge", "") }, Gauge) end

---@param name string
---@param about string
function metrics.newTiming(name, about)
  return setmetatable({ metric = declare(name, about, "timing", "_seconds") }, Timing)
end

function metrics.report()
  if not host then error("`report` works only in `luajoon serve`, `run` and `test`", 0) end
  return host.metrics()
end

return metrics
