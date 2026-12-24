-- Benchmarks for .joon programs, declared in lib/bench.d.joon. One process measures
-- each once; `luajoon bench` starts several, and compares what they found.

local bench = {}

-- All times are seconds that the processor worked, because other programs disturb
-- those least, and plain Lua has no other clock that is fine enough.
local clock = os.clock

local SAMPLE = 0.005 -- One sample repeats the body for at least this long.
local WARMUP = 0.05 -- LuaJIT needs some time to compile what runs often.
local TOTAL = 0.1 -- All samples together take about this long.
local LONGEST = 0.5 -- A slow body needs fewer samples, not more time.

-- Each benchmark gets a loop of its own. LuaJIT would otherwise fit the loop to the
-- first body, and slow down all others. Keeping the result in a table stops it from
-- leaving out work whose result nothing uses.
local LOOP = "local body, n, sink = ... for _ = 1, n do sink[1] = body() end"

-- The smallest step of the clock, which is a millisecond on Windows.
local tick
local function measureTick()
  local from = clock()
  local to = clock()
  while to == from do to = clock() end
  return to - from
end

---How many seconds one call of `body` takes.
---@param body fun(): any
---@return number
local function measure(body)
  local loop = (loadstring or load)(LOOP, "=bench")
  local sink = {}
  local function time(n)
    local from = clock()
    loop(body, n, sink)
    return clock() - from
  end
  tick = tick or measureTick()
  local goal = math.max(SAMPLE, 20 * tick)
  -- Garbage from before is not this body's.
  collectgarbage()
  collectgarbage()

  local n, warm, started = 1, 0, os.time()
  while true do
    local t = time(n)
    warm = warm + t
    local passed = os.time() - started
    if passed >= 3 and warm < passed / 5 then
      return nil, "it mostly waits, and `bench` only counts the time that the processor works; "
        .. "`provide` something that answers at once"
    end
    if t >= goal and warm >= WARMUP then break end
    if t < goal then
      -- A short time says little, so go up in steps.
      n = math.ceil(n * math.min(4, t > 0 and 1.2 * goal / t or 4))
    end
  end

  -- What disturbs a sample only ever makes it slower, so the fastest says the most.
  local fastest, count, total = math.huge, 0, 0
  while total < TOTAL or count < 3 and total < LONGEST do
    local t = time(n)
    total = total + t
    fastest, count = math.min(fastest, t / n), count + 1
  end
  return fastest
end

local function show(seconds)
  for _, unit in ipairs({ { 1, "s" }, { 1e-3, "ms" }, { 1e-6, "us" } }) do
    if seconds >= unit[1] then return string.format("%.3g %s", seconds / unit[1], unit[2]) end
  end
  return string.format("%.3g ns", seconds / 1e-9)
end

local seen = {}

---Measure `body`, and tell `luajoon bench`, or else print it.
---@param name string
---@param body fun(): any
function bench.bench(name, body)
  name = name:gsub("%s+", " ")
  if seen[name] then error("two benchmarks are called `" .. name .. "`", 2) end
  seen[name] = true
  local seconds, problem = measure(body)
  if not seconds then error("can't measure `" .. name .. "`: " .. problem, 2) end
  local path = os.getenv("LUAJOON_BENCH")
  if not path then
    print(name .. ": " .. show(seconds))
    return
  end
  local file = assert(io.open(path, "a"))
  file:write(string.format("%.17g", seconds), "\t", name, "\n")
  file:close()
end

return bench
