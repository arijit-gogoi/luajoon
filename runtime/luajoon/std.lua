-- Functions for .joon programs, declared in lib/luajoon.std.d.joon.

local Effect = require("luajoon.effect")

local gen, run = Effect.gen, Effect.run

local std = {}

function std.sleep(ms) run(Effect.sleep(ms)) end

function std.timeout(ms, body)
  return run(gen(body):timeoutFail(ms, function() return { _tag = "luajoon.std/Timeout" } end))
end

return std
