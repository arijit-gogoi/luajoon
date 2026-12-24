-- A scope collects finalizers and runs them when it closes, last first.

local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")

---@class Scope
---@field exit table? the exit it closed with
---@field finalizers table[] in the order they were added
local Scope = {}
Scope.__index = Scope

---The service id under which the current scope is provided.
Scope.id = "luajoon.std/Scope"

function Scope.new()
  return setmetatable({ exit = nil, finalizers = {} }, Scope)
end

---@return table key for `removeUnsafe`
function Scope:addUnsafe(finalizer)
  local entry = { run = finalizer }
  self.finalizers[#self.finalizers + 1] = entry
  return entry
end

function Scope:removeUnsafe(entry)
  for i = #self.finalizers, 1, -1 do
    if self.finalizers[i] == entry then
      table.remove(self.finalizers, i)
      return
    end
  end
end

---Run `finalizer(exit)` when the scope closes, or now if it already has.
function Scope:addFinalizer(finalizer)
  return Effect.suspend(function()
    if self.exit then return finalizer(self.exit) end
    self:addUnsafe(finalizer)
    return Effect.void
  end)
end

---Run every finalizer, even if some fail; their causes are combined.
function Scope:close(exit)
  return Effect.suspend(function()
    if self.exit then return Effect.void end
    self.exit = exit
    local finalizers = self.finalizers
    self.finalizers = {}
    local failures = Cause.empty
    local function step(i)
      if i == 0 then
        if #failures.reasons > 0 then return Exit.failCause(failures) end
        return Effect.void
      end
      local run = Effect.suspend(function() return finalizers[i].run(exit) end)
      return run:exit():flatMap(function(result)
        if result._op == "Failure" then failures = Cause.combine(failures, result.cause) end
        return step(i - 1)
      end)
    end
    return step(#finalizers)
  end)
end

---Run `eff` with a new scope, which closes when `eff` ends in any way.
function Effect.scoped(eff)
  return Effect.suspend(function()
    local scope = Scope.new()
    return eff:provideService(Scope.id, scope):onExit(function(exit) return scope:close(exit) end)
  end)
end

---Run `finalizer(exit)` when the current scope closes, with the services that
---are available now.
function Effect.addFinalizer(finalizer)
  return Effect.service(Scope.id):flatMap(function(scope)
    return Effect.withFiber(function(fiber)
      local context = fiber.context
      return scope:addFinalizer(function(exit) return finalizer(exit):provideContext(context) end)
    end)
  end)
end

---Run `acquire` uninterruptibly, and `release(value, exit)` when the current
---scope closes.
function Effect.acquireRelease(acquire, release)
  return Effect.uninterruptible(acquire:flatMap(function(value)
    return Effect.addFinalizer(function(exit) return release(value, exit) end):as(value)
  end))
end

---Run `acquire`, then `use(value)`, then always `release(value, exit)`. Only
---`use` can be interrupted.
function Effect.acquireUseRelease(acquire, use, release)
  return Effect.uninterruptibleMask(function(restore)
    return acquire:flatMap(function(value)
      return restore(Effect.suspend(function() return use(value) end))
        :onExit(function(exit) return release(value, exit) end)
    end)
  end)
end

---Run `eff` on a fiber that is interrupted when `scope` closes.
function Effect.forkIn(eff, scope)
  return Effect.forkDaemon(eff):flatMap(function(fiber)
    return Effect.withFiber(function(current)
      if fiber.exit then return Exit.succeed(fiber) end
      if scope.exit then
        fiber:interruptUnsafe(current.id)
        return Exit.succeed(fiber)
      end
      local entry = scope:addUnsafe(function()
        return Effect.withFiber(function(closer)
          -- A fiber that closes its own scope can't wait for itself.
          if closer == fiber then return Effect.void end
          return fiber:interrupt()
        end)
      end)
      fiber:addObserver(function() scope:removeUnsafe(entry) end)
      return Exit.succeed(fiber)
    end)
  end)
end

---Run `eff` on a fiber that is interrupted when the current scope closes.
function Effect.forkScoped(eff)
  return Effect.service(Scope.id):flatMap(function(scope) return Effect.forkIn(eff, scope) end)
end

for _, name in ipairs({ "scoped", "forkIn", "forkScoped" }) do
  require("luajoon.base").methods[name] = Effect[name]
end

return Scope
