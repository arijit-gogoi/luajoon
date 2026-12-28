-- Shared pieces with no dependencies: the method table every effect inherits,
-- the run loop's sentinels, and a helper for defining instruction classes.

local Base = {}

local base = {
  ---Methods available on every effect (`eff:map(f)`); filled in by effect.lua.
  methods = Base,
  ---Returned by an instruction that suspended the fiber.
  YIELD = {},
  ---Returned by an instruction that finished the fiber.
  DONE = {},
  ---What the program runs, for messages, if that isn't `main`.
  running = nil,
}

---Define an instruction class. Instances inherit `evaluate`, optional frame
---handlers (`onSuccess`, `onFailure`, `onPop`) and the shared effect methods.
function base.class(op)
  local cls = setmetatable({ _op = op }, { __index = Base })
  cls.__index = cls
  return cls
end

---Error handler for xpcall that keeps non-string errors intact.
function base.captureDefect(e)
  return { defect = e, trace = debug.traceback("", 2) }
end

---The defect and the trace from an `xpcall` with `captureDefect` that failed. When memory runs
---out, Lua doesn't call the handler and gives only its message.
function base.defectOf(caught)
  if type(caught) == "table" then return caught.defect, caught.trace end
  return caught
end

return base
