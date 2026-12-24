local T = require("helper")
local L = T.L
local E, Layer = L.Effect, L.Layer

local log
local function note(x) return E.sync(function() log[#log + 1] = x end) end
local function built(id, impl)
  return Layer.effect(id, E.acquireRelease(note("+" .. id):as(impl or id), function() return note("-" .. id) end))
end

describe("layers", function()
  before_each(function() log = {} end)

  it("provides services and releases them in reverse", function()
    local eff = E.service("A"):flatMap(function(a) return E.service("B"):map(function(b) return a .. b end) end)
    assert.equal("AB", T.value(eff:provide(Layer.mergeAll({ built("A"), built("B") }))))
    assert.same({ "+A", "+B", "-B", "-A" }, log)
  end)

  it("builds a layer from another, which stays hidden", function()
    local b = Layer.effect("B", E.service("A"):map(function(a) return a .. "!" end))
    assert.equal("A!", T.value(E.service("B"):provide(b:provide(built("A")))))
    assert.equal("Die", T.reasons(T.run(E.service("A"):provide(b:provide(built("A"))))))
    assert.equal("A", T.value(E.service("A"):provide(b:provideMerge(built("A")))))
  end)

  it("builds a shared dependency once", function()
    local db = built("Db")
    local function user(id) return Layer.effect(id, E.service("Db")):provide(db) end
    T.value(E.service("X"):provide(Layer.mergeAll({ user("X"), user("Y") })))
    assert.same({ "+Db", "-Db" }, log)
  end)

  it("releases what was built when a later layer fails", function()
    local bad = Layer.effect("B", E.fail({ _tag = "Bad" }))
    assert.equal("Fail", T.reasons(T.run(note("body"):provide(Layer.mergeAll({ built("A"), bad })))))
    assert.same({ "+A", "-A" }, log)
  end)

  it("keeps the services from outside", function()
    assert.equal("outer", T.value(E.service("O"):provide(Layer.succeed("A", 1)):provideService("O", "outer")))
  end)

  it("is built again for each run", function()
    local eff = E.service("A"):provide(built("A"))
    T.value(eff:andThen(eff))
    assert.same({ "+A", "-A", "+A", "-A" }, log)
  end)
end)

describe("fiber refs", function()
  it("has a default, and changes only within locally", function()
    local ref = L.FiberRef.make(false)
    local eff = ref:locally(ref:get(), 1):flatMap(function(inner)
      return ref:get():map(function(outer) return { inner, outer } end)
    end)
    assert.same({ 1, false }, T.value(eff))
  end)

  it("is inherited by forked fibers", function()
    local ref = L.FiberRef.make("default")
    local child = E.fork(ref:get()):flatMap(function(f) return f:join() end)
    assert.equal("parent", T.value(ref:locally(child, "parent")))
  end)

  it("wires entries in order and gives only the listed services", function()
    local b = Layer.effect("B", E.service("A"):map(function(a) return a .. "!" end))
    local both = Layer.wire({ { "A", value = "a" }, { "B", layer = b } })
    assert.equal("a!", T.value(E.service("B"):provide(both)))
    local onlyB = Layer.wire({ { "B", layer = both } })
    assert.equal("outer", T.value(E.service("A"):provide(onlyB):provideService("A", "outer")))
  end)
end)
