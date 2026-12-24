-- Functions for .joon programs, declared in lib/luajoon.d.joon.

local Effect = require("luajoon.effect")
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

function std.sleep(ms) run(Effect.sleep(ms)) end

function std.async(start)
  return run(Effect.async(function(resume)
    return start(function(value) resume(Effect.succeed(value)) end)
  end))
end

function std.timeout(ms, body)
  return run(gen(body):timeoutFail(ms, function() return { _tag = "luajoon.std/Timeout" } end))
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

return std
