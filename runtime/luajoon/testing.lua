-- Tests with names, and what a program prints.

local base = require("luajoon.base")
local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local secret = require("luajoon.secret")

local gen, run = Effect.gen, Effect.run

local testing = {}

-- What is printed -------------------------------------------------------------------

---The service that keeps what a fiber prints, and the fibers that it starts.
local PRINTED = "luajoon.testing/Printed"

local realPrint = print

---Every module calls the global one, so `printed` can keep apart what each fiber prints.
function print(...)
  local fiber = Effect.currentFiber()
  local kept = fiber and fiber.context[PRINTED]
  if not kept then return realPrint(...) end
  local parts = {}
  for i = 1, select("#", ...) do parts[i] = tostring((select(i, ...))) end
  kept[#kept + 1] = table.concat(parts, "\t") .. "\n"
end

---What `body` prints, each time with a line break at the end.
function testing.printed(body)
  local kept = {}
  return run(gen(body):provideService(PRINTED, kept):map(function() return table.concat(kept) end))
end

-- Tests -----------------------------------------------------------------------------

local tests = {}

---Where a test hangs, only what has been written by then can be seen.
local function say(line)
  realPrint(line)
  io.stdout:flush()
end

function testing.add(name, body) tests[#tests + 1] = { name = name, body = body } end

---Why a test failed: the message, and which lines of the program led there. The runtime's own
---lines help nobody here.
local function explain(cause)
  local lines, seen = {}, {}
  local text = secret.hide(Cause.pretty(cause))
  local trace = false
  for line in (text .. "\n"):gmatch("(.-)\n") do
    if line:find("^%s*stack traceback:") then
      trace = true
    elseif not trace then
      lines[#lines + 1] = line
      local place = line:match("^(.-%.joon:%d+):")
      if place then seen[place] = true end
    elseif not line:find("^%s") then
      -- The next reason.
      trace = false
      lines[#lines + 1] = line
    else
      local place = line:match("^%s+(.-%.joon:%d+):")
      if place and not seen[place] then
        seen[place] = true
        lines[#lines + 1] = "called at " .. place
      end
    end
  end
  return lines
end

---Run all tests, one after the other, and say how each went. `main` runs a program.
function testing.run(main)
  main(function()
    local failed = 0
    for _, test in ipairs(tests) do
      base.running = ("the test %q"):format(test.name)
      local exit = run(Effect.exit(gen(test.body)))
      if exit._op == "Success" then
        say("ok      " .. test.name)
      else
        -- Somebody stops the whole program.
        if Cause.hasInterruptsOnly(exit.cause) then run(Effect.failCause(exit.cause)) end
        failed = failed + 1
        say("FAILED  " .. test.name)
        for _, line in ipairs(explain(exit.cause)) do say("  " .. line) end
      end
    end
    base.running = nil
    say(("%d passed, %d failed"):format(#tests - failed, failed))
    if failed == 0 then return end
    if host then host.status(1) else os.exit(1) end
  end)
end

return testing
