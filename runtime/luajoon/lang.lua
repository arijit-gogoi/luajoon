-- What compiled .joon files call. See "What the runtime must provide" in
-- docs/SPEC.md.

local base = require("luajoon.base")
local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local html = require("luajoon.html")
local Layer = require("luajoon.layer")
local secret = require("luajoon.secret")

local gen, run = Effect.gen, Effect.run

local rt = {}

---The methods of lists and iterators.
rt.list, rt.iterator = require("luajoon.list"), require("luajoon.iterator")

---For a loop over a list where the program has an `ipairs` of its own.
rt.ipairs = ipairs

---Fail the current fiber. Never returns.
function rt.fail(err) return run(Effect.fail(err)) end

---The provided service.
rt.use = Effect.use

local pack = table.pack or function(...) return { n = select("#", ...), ... } end
rt.unpack = table.unpack or unpack

---Call `f`. Gives `true` and its first value, or the `_tag` of what it failed with and
---that error. An error without a `_tag`, from Lua code, gives `false`.
function rt.try(f, ...)
  local attempt = Effect.attempt(f, ...)
  local value = run(attempt)
  if not attempt.failed then return true, value end
  local err = attempt.error
  return type(err) == "table" and err._tag or false, err
end

---The same with every value that `f` gives. An effect only has one.
function rt.tryMany(f, ...)
  local kept
  local tag, err = rt.try(function(...) kept = pack(f(...)) end, ...)
  if tag ~= true then return tag, err end
  return true, rt.unpack(kept, 1, kept.n)
end

---Stop, since a call failed that the program expects to work.
local function crash(message, err)
  local why = type(err) == "table" and type(err.message) == "string" and err.message or Cause.show(err)
  error(message .. ": " .. why, 3)
end

---What `f` gives. If it fails, that is a defect, which starts with `message`.
function rt.expect(message, f, ...)
  local tag, value = rt.try(f, ...)
  if tag ~= true then crash(message, value) end
  return value
end

---The same with every value that `f` gives.
function rt.expectMany(message, f, ...)
  local all = pack(rt.tryMany(f, ...))
  if all[1] ~= true then crash(message, all[2]) end
  return rt.unpack(all, 2, all.n)
end

---`object:name(...)` as a function, for `try` and `expect`.
function rt.send(name, object, ...) return object[name](object, ...) end

---A value that no case of a `match` takes. The types rule this out, unless a
---declaration is wrong.
function rt.unmatched(tag)
  error("no case of this `match` takes " .. (type(tag) == "string" and string.format("%q", tag) or tostring(tag)), 2)
end

---Run `body` with `impl` available as service `id`.
function rt.provide(id, impl, body) return Effect.insideWith(id, impl, body) end

---A layer that builds service `id` with `body`.
function rt.layer(id, body) return Layer.effect(id, gen(body)) end

---One layer from several. `order` lists the entries in the order to build them;
---see `Layer.wire`.
function rt.layers(order, entries)
  local sorted = {}
  for i, at in ipairs(order) do sorted[i] = entries[at] end
  return Layer.wire(sorted)
end

---Run `body` with everything `entries` provide, and release it afterwards.
function rt.provideAll(order, entries, body)
  return run(gen(body):provide(rt.layers(order, entries)))
end

local compare = {
  ["=="] = function(a, b) return a == b end,
  ["~="] = function(a, b) return a ~= b end,
  ["<"] = function(a, b) return a < b end,
  ["<="] = function(a, b) return a <= b end,
  [">"] = function(a, b) return a > b end,
  [">="] = function(a, b) return a >= b end,
}
---The same where a record defines the operator.
local compareWith = {
  ["=="] = function(f, a, b) return rt.equals(f, a, b) end,
  ["~="] = function(f, a, b) return not rt.equals(f, a, b) end,
  ["<"] = function(f, a, b) return f(a, b) end,
  ["<="] = function(f, a, b) return f(a, b) end,
  [">"] = function(f, a, b) return f(b, a) end,
  [">="] = function(f, a, b) return f(b, a) end,
}

---`assert(a == b)`, and other comparisons. `code` is how the program writes it, and `f` the
---function of a record that compares them, if there is one.
function rt.compared(op, code, f, a, b, message)
  local yes
  if f then yes = compareWith[op](f, a, b) else yes = compare[op](a, b) end
  if yes then return yes end
  error(require("luajoon.assert").compared(op, code, a, b, message), 2)
end

---Whether two values are the same case without fields, for `compared`.
function rt.sameCase(tag)
  return function(a, b) return type(a) == "table" and type(b) == "table" and a[tag] == b[tag] end
end

---`assert(not value)`
function rt.refuted(code, value, message)
  if not value then return true end
  local assert = require("luajoon.assert")
  if value == true then error(assert.failed(code, message), 2) end
  error(assert.failed(code, message, "it is " .. assert.show(value)), 2)
end

---`assert(value)`, for anything else.
function rt.holds(code, value, message)
  if value then return value end
  local assert = require("luajoon.assert")
  if value == nil then error(assert.failed(code, message, "it is nil"), 2) end
  error(assert.failed(code, message), 2)
end

---What `assert(a and b)` gives, once both hold.
function rt.last(...) return (select(select("#", ...), ...)) end

---Add a test, and run them all; see testing.lua.
function rt.test(name, body) require("luajoon.testing").add(name, body) end
function rt.runTests() require("luajoon.testing").run(rt.main) end

---HTML in code; see html.lua.
rt.html, rt.text, rt.attribute = html.make, html.text, html.attribute
rt.address, rt.addressPart = html.address, html.addressPart
rt.scriptText, rt.jsonAttribute = html.scriptText, html.jsonAttribute

---Answer a request with one of several functions; see route.lua.
function rt.route(...) return require("luajoon.route").run(...) end

---Say which other websites may send to a route.
function rt.from(...) require("luajoon.route").open(...) end

---Say that browsers may load a route before someone clicks on a link to it.
function rt.prefetch(...) require("luajoon.route").prefetch(...) end

---Add what a record derives; see derive.lua.
function rt.derive(...) require("luajoon.derive").define(...) end

---The same for a union of records.
function rt.deriveUnion(...) require("luajoon.derive").union(...) end

---Describe the types that `as` checks; see derive.lua.
function rt.kinds(all) return require("luajoon.derive").kinds(all) end

---Tell a function what its type parameters are; see derive.lua.
function rt.shaped(f, shapes) return require("luajoon.derive").shaped(f, shapes) end

---What the function that has just been called was told.
function rt.shapes() return require("luajoon.derive").shapes() end

---`value as T`: gives a `T`, or fails with a `CastError`.
function rt.cast(kind, value) return require("luajoon.derive").cast(kind, value) end

---Let a function of the program check a field; see derive.lua.
function rt.check(...) require("luajoon.derive").check(...) end

---Add what one of the program's functions gives a record; see derive.lua.
function rt.deriveWith(...) require("luajoon.derive").with(...) end

---Run `use` with functions of which one runs, and give all the values that one
---returns. An effect only has one value.
local function many(use)
  local kept
  use(function(body)
    return function(...) kept = pack(body(...)) end
  end)
  if kept then return rt.unpack(kept, 1, kept.n) end
end

---The same as `provide` and `provideAll`, for functions that return several values.
function rt.provideMany(id, impl, body)
  return many(function(keep) rt.provide(id, impl, keep(body)) end)
end
function rt.provideAllMany(order, entries, body)
  return many(function(keep) rt.provideAll(order, entries, keep(body)) end)
end

---The metatable of values whose type is an interface, by the record's table.
local views = setmetatable({}, { __mode = "k" })

---A record that finds its methods by itself. The program knows that `value` is of the
---record that `record` has the functions of, until it calls it by an interface.
function rt.view(value, record)
  if not value then return value end
  local meta = views[record]
  if not meta then
    meta = { __index = record }
    views[record] = meta
  end
  return setmetatable(value, meta)
end

---The same for one of several records, which the field `tag` tells apart.
function rt.viewUnion(value, tag, records)
  if not value then return value end
  return rt.view(value, records[value[tag]] or rt.unmatched(value[tag]))
end

---The methods of an enum are methods of each case, too.
function rt.cases(enum, cases)
  for _, case in ipairs(cases) do setmetatable(case, { __index = enum }) end
end

---Whether a value is the case that has `text` in the field `tag`.
function rt.is(value, tag, text) return type(value) == "table" and value[tag] == text end

---`a == b` where a record defines it. Nil is only equal to nil.
function rt.equals(equal, a, b)
  if rawequal(a, b) then return true end
  if a == nil or b == nil then return false end
  return equal(a, b)
end

---`a ~= b`, in the same way.
function rt.differs(equal, a, b) return not rt.equals(equal, a, b) end

---`a > b` as `b < a`, still with `a` first.
function rt.flipped(less, a, b) return less(b, a) end

---Add a CSS file to the program's; see styles.lua.
function rt.styles(_, ...) require("luajoon.styles").add(...) end

---Add what runs in the browser, and write an attribute that names some of it; see browser.lua.
function rt.browser(...) require("luajoon.browser").add(...) end
function rt.browserAttribute(...) return require("luajoon.browser").attribute(...) end

---Add `open` to a database; see database.lua.
function rt.database(name, tag, statements) require("luajoon.database").define(name, tag, statements) end

---What `cookie theme: Theme = Dark` becomes; see web.lua.
function rt.cookie(...) return require("luajoon.web").typed(...) end

---What a `cached fn` becomes; see cached.lua.
function rt.cached(f, max, shared, waits) return require("luajoon.cached")(f, max, shared, waits) end

---A date or time that was worked out while compiling.
function rt.moment(text) return require("luajoon.time").moment(text) end

local function newScheduler()
  if pcall(require, "luv") then return require("luajoon.scheduler.luv").default() end
  return require("luajoon.scheduler.blocking").new()
end

---Run a program's `main` and exit with status 1 if it fails. With luv, Ctrl+C
---interrupts `main` and waits for its cleanup; a second one stops at once. In
---OpenResty and `luajoon serve`, `main` runs once for each request.
function rt.main(main)
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.thread then return require("luajoon.scheduler.openresty").new(ngx):runMain(gen(main)) end
  if require("luajoon.host") then return require("luajoon.scheduler.server").runMain(gen(main)) end
  local log = require("luajoon.log")
  if log.tracing() then
    local body = main
    main = function() log.within("main", body) end
  end
  local scheduler = newScheduler()
  local fiber = Effect.runFork(gen(main), scheduler)
  local status
  local stopListening = scheduler.onSignal and scheduler:onSignal(function(name)
    if status then os.exit(status) end
    status = name == "sigint" and 130 or 143
    fiber:interruptUnsafe()
  end)
  scheduler:runUntil(function() return fiber.exit ~= nil end)
  if stopListening then stopListening() end
  if status and fiber.exit and fiber.exit._op == "Failure" and Cause.hasInterruptsOnly(fiber.exit.cause) then
    os.exit(status)
  end
  local problem
  if not fiber.exit then
    problem = (base.running or "main") .. " is waiting for something that never happens"
  elseif fiber.exit._op == "Failure" then
    problem = Cause.pretty(fiber.exit.cause)
  end
  if problem then
    io.stderr:write("luajoon: ", secret.hide(problem), "\n")
    os.exit(1)
  end
end

return rt
