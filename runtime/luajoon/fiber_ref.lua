-- A value that belongs to the running fiber. Forked fibers start with their
-- parent's. As in Effect v4, it is a service with a default, and it changes only
-- for the length of an effect.

local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")

---@class FiberRef
local FiberRef = {}
FiberRef.__index = FiberRef

---`default` can't be nil.
function FiberRef.make(default) return setmetatable({ default = default }, FiberRef) end

---The value in the running fiber.
function FiberRef:get()
  return Effect.withFiber(function(fiber)
    local value = fiber.context[self]
    if value == nil then value = self.default end
    return Exit.succeed(value)
  end)
end

---The value in the fiber that runs the calling code, without an effect.
function FiberRef:now()
  local fiber = Effect.currentFiber()
  local value = fiber and fiber.context[self]
  if value == nil then value = self.default end
  return value
end

---Run `eff` with another value.
function FiberRef:locally(eff, value) return eff:provideService(self, value) end

return FiberRef
