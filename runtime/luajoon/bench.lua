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

-- Work that never changes, measured in turns with the body. A computer's speed goes up
-- and down by a third from one second to the next when other programs or virtual machines
-- share it, and that slows both alike, so how they compare says more than any time does.
-- Saved results count in it: when changing it, rename `relative` in src/bench.rs, so that
-- old ones aren't used. It makes no garbage, which would cost more next to a large heap.
local texts, order = {}, {}
for i = 1, 300 do texts[i], order[i] = string.rep("x", i % 50), i end
local function reference()
  local sum = 0
  for _ = 1, 20 do
    for i = 1, 300 do
      sum = sum + #texts[order[i]]
      order[i] = order[(i * 7) % 300 + 1]
    end
    for i = 1, 300 do order[i] = (order[i] + i) % 300 + 1 end
  end
  return sum
end

-- A function that gives the seconds that `n` calls of `body` take.
local function timer(body)
  local loop, sink = (loadstring or load)(LOOP, "=bench"), {}
  return function(n)
    local from = clock()
    loop(body, n, sink)
    return clock() - from
  end
end

-- How many calls take `goal` seconds, after `least` seconds to warm up.
local function calibrate(time, goal, least)
  local n, warm, started = 1, 0, os.time()
  while true do
    local t = time(n)
    warm = warm + t
    local passed = os.time() - started
    if passed >= 3 and warm < passed / 5 then
      return nil, "it mostly waits, and `bench` only counts the time that the processor works; "
        .. "`provide` something that answers at once"
    end
    if t >= goal and warm >= least then return n end
    -- A short time says little, so go up in steps.
    if t < goal then n = math.ceil(n * math.min(4, t > 0 and 1.2 * goal / t or 4)) end
  end
end

---How long one call of `body` takes, as a multiple of the reference, and how many
---seconds the reference took at its fastest.
---@param body fun(): any
---@return number, number
local function measure(body)
  tick = tick or measureTick()
  local goal = math.max(SAMPLE, 20 * tick)
  local time, timeReference = timer(body), timer(reference)
  -- Garbage from before is not this body's.
  collectgarbage()
  collectgarbage()
  local many = calibrate(timeReference, goal / 2, WARMUP / 4)
  local n, problem = calibrate(time, goal, WARMUP)
  if not n then return nil, problem end

  local ratios, total = {}, 0
  local before = timeReference(many) / many
  local fastest = before
  while total < TOTAL or #ratios < 3 and total < LONGEST do
    local t = time(n)
    local after = timeReference(many) / many
    ratios[#ratios + 1] = t / n / ((before + after) / 2)
    before, fastest, total = after, math.min(fastest, after), total + t
  end
  table.sort(ratios)
  local half = math.floor(#ratios / 2)
  if #ratios % 2 == 1 then return ratios[half + 1], fastest end
  return (ratios[half] + ratios[half + 1]) / 2, fastest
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
  local relative, unit = measure(body)
  if not relative then error("can't measure `" .. name .. "`: " .. unit, 2) end
  local path = os.getenv("LUAJOON_BENCH")
  if not path then
    print(name .. ": " .. show(relative * unit))
    return
  end
  local file = assert(io.open(path, "a"))
  file:write(string.format("%.17g\t%.17g", relative, unit), "\t", name, "\n")
  file:close()
end

return bench
