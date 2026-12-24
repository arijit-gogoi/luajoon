-- Layers: recipes for building services, with what they depend on. A layer used
-- in several places is built once, and everything is released together.

local Effect = require("luajoon.effect")
local Scope = require("luajoon.scope")

---@class Layer
---@field build fun(memo: table, scope: Scope): Effect gives a table of services by id
local Layer = {}
Layer.__index = Layer

local function merge(a, b)
  local out = {}
  for k, v in pairs(a) do out[k] = v end
  for k, v in pairs(b) do out[k] = v end
  return out
end

local function make(build) return setmetatable({ build = build }, Layer) end

-- Build a layer, or reuse what this run has already built from it.
local function buildOnce(layer, memo, scope)
  return Effect.suspend(function()
    if memo[layer] then return Effect.succeed(memo[layer]) end
    return layer.build(memo, scope):map(function(services)
      memo[layer] = services
      return services
    end)
  end)
end

---A service that needs no work to build.
function Layer.succeed(id, impl)
  return make(function() return Effect.succeed({ [id] = impl }) end)
end

---A service built by an effect. What it acquires is released with the layer.
function Layer.effect(id, eff)
  return make(function(_, scope)
    return eff:provideService(Scope.id, scope):map(function(impl) return { [id] = impl } end)
  end)
end

---The services of every layer. They are built in order, so the result doesn't
---depend on timing; Effect builds them at the same time.
function Layer.mergeAll(layers)
  return make(function(memo, scope)
    return Effect.forEach(layers, function(layer) return buildOnce(layer, memo, scope) end):map(function(all)
      local out = {}
      for _, services in ipairs(all) do out = merge(out, services) end
      return out
    end)
  end)
end

---Services from several places, in the order to build them. An entry has a
---`layer` or a `value`, and lists the ids of the services to take from it; what
---else its layer builds stays hidden. Each layer gets the services of the
---entries before it.
function Layer.wire(entries)
  return make(function(memo, scope)
    return Effect.withFiber(function(fiber)
      local context, out = fiber.context, {}
      return Effect.forEach(entries, function(entry)
        if not entry.layer then
          out[entry[1]] = entry.value
          return Effect.void
        end
        return buildOnce(entry.layer, memo, scope):provideContext(merge(context, out)):map(function(services)
          for _, id in ipairs(entry) do out[id] = services[id] end
        end)
      end):map(function() return out end)
    end)
  end)
end

local function provideWith(self, deps, combine)
  return make(function(memo, scope)
    return buildOnce(deps, memo, scope):flatMap(function(given)
      return Effect.withFiber(function(fiber)
        return buildOnce(self, memo, scope)
          :provideContext(merge(fiber.context, given))
          :map(function(services) return combine(given, services) end)
      end)
    end)
  end)
end

---Build this layer with the services of `deps`, which stay hidden.
function Layer:provide(deps)
  return provideWith(self, deps, function(_, services) return services end)
end

---Like `provide`, but the result offers the services of both.
function Layer:provideMerge(deps) return provideWith(self, deps, merge) end

---Run `eff` with a layer's services, and release them afterwards.
function Effect.provide(eff, layer)
  return Effect.suspend(function()
    local scope = Scope.new()
    return buildOnce(layer, {}, scope):flatMap(function(services)
      return Effect.withFiber(function(fiber) return eff:provideContext(merge(fiber.context, services)) end)
    end):onExit(function(exit) return scope:close(exit) end)
  end)
end

require("luajoon.base").methods.provide = Effect.provide

return Layer
