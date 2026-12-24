-- The result of a finished effect. Exits are effects too, so a handler can
-- return one directly and a finished fiber's exit can be run by another fiber.

local base = require("luajoon.base")
local Cause = require("luajoon.cause")

local DONE = base.DONE

local Success = base.class("Success")
local Failure = base.class("Failure")

function Success:evaluate(fiber)
  local handler, frame = fiber:nextHandler("onSuccess")
  if not handler then
    fiber.finalExit = self
    return DONE
  end
  return handler(frame, self.value, fiber)
end

function Failure:evaluate(fiber)
  local handler, frame = fiber:nextHandler("onFailure")
  -- While the fiber is interruptible and interrupted, recovery handlers don't
  -- run. Finalizers do: popping them made the fiber uninterruptible.
  while handler and fiber.interruptible and fiber.interruptCause do
    handler, frame = fiber:nextHandler("onFailure")
  end
  if not handler then
    fiber.finalExit = self
    return DONE
  end
  return handler(frame, self.cause, fiber)
end

local Exit = {}

function Exit.succeed(value) return setmetatable({ value = value }, Success) end
function Exit.failCause(cause) return setmetatable({ cause = cause }, Failure) end
function Exit.fail(err) return Exit.failCause(Cause.fail(err)) end
function Exit.die(defect, trace) return Exit.failCause(Cause.die(defect, trace)) end
function Exit.interrupt(fiberId) return Exit.failCause(Cause.interrupt(fiberId)) end

function Exit.isSuccess(exit) return exit._op == "Success" end
function Exit.isFailure(exit) return exit._op == "Failure" end

return Exit
