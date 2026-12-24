-- Helpers for running effects on the virtual clock.
local L = require("luajoon")

local T = { L = L }

function T.start(eff)
  local s = L.TestScheduler.new()
  return L.Effect.runFork(eff, s), s
end

---Run to completion and return the exit and the scheduler.
function T.run(eff)
  local fiber, s = T.start(eff)
  s:runAll()
  assert(fiber.exit, "the fiber never finished")
  return fiber.exit, s
end

function T.value(eff)
  local exit = T.run(eff)
  if exit._op ~= "Success" then error(L.Cause.pretty(exit.cause), 2) end
  return exit.value
end

---The tags of an exit's reasons, such as "Fail,Interrupt".
function T.reasons(exit)
  assert(exit._op == "Failure", "expected a failure")
  local tags = {}
  for _, r in ipairs(exit.cause.reasons) do tags[#tags + 1] = r._tag end
  return table.concat(tags, ",")
end

return T
