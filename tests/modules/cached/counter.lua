local Effect = require("luajoon.effect")

local counter = { runs = {} }
function counter.ran(name) counter.runs[#counter.runs + 1] = name end
function counter.pause() Effect.run(Effect.sleep(2)) end
function counter.report()
  local out = #counter.runs == 0 and "none" or table.concat(counter.runs, " ")
  counter.runs = {}
  return out
end
return counter
