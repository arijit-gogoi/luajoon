-- Functions for .joon programs, declared in lib/luajoon.d.joon.

local Effect = require("luajoon.effect")
local integer = require("luajoon.integer")
require("luajoon.scope") -- adds scoped and acquireRelease

local gen, run = Effect.gen, Effect.run

local std = {}

-- The arguments after the script's name. `arg` also has the interpreter and the
-- script, at 0 and below.
function std.args()
  local out = {}
  for i, a in ipairs(rawget(_G, "arg") or {}) do out[i] = a end
  return out
end

function std.parseInteger(text) return integer.read(text) end

function std.sleep(ms) run(Effect.sleep(ms)) end

function std.async(start)
  return run(Effect.async(function(resume)
    return start(function(value) resume(Effect.succeed(value)) end)
  end))
end

function std.timeout(ms, body)
  return run(gen(body):timeoutFail(ms, function() return { _tag = "luajoon.std/Timeout" } end))
end

function std.retry(times, body, delay)
  local function try(attempt)
    return gen(body):catchAll(function(err)
      if attempt > times then return Effect.fail(err) end
      if not delay then return try(attempt + 1) end
      return Effect.sleep(delay(attempt)):flatMap(function() return try(attempt + 1) end)
    end)
  end
  return run(try(1))
end

function std.start(body)
  local fiber = run(gen(body):forkScoped())
  return function() return run(fiber:join()) end
end

function std.scoped(body) return run(gen(body):scoped()) end

function std.acquireRelease(acquire, release)
  return run(Effect.acquireRelease(gen(acquire), function(value)
    return gen(function() release(value) end)
  end))
end

local function options(limit) return { concurrency = limit or "unbounded" } end

function std.forEach(xs, f, limit)
  return run(Effect.forEach(xs, function(x)
    return gen(function() return f(x) end)
  end, options(limit)))
end

function std.all(tasks, limit)
  return run(Effect.forEach(tasks, gen, options(limit)))
end

-- Loaded only for programs that use it, since it brings the log.
function std.batched(ask, limit) return require("luajoon.batched")(ask, limit) end

-- Only the compiler looks at it; see src/loops.rs.
function std.oneByOne(over) return over end

return std
