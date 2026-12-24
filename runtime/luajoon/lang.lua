-- What compiled .joon files call. See "What the runtime must provide" in
-- docs/SPEC.md.

local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local html = require("luajoon.html")
local Layer = require("luajoon.layer")
local secret = require("luajoon.secret")

local gen, run = Effect.gen, Effect.run

local rt = {}

---Fail the current fiber. Never returns.
function rt.fail(err) return run(Effect.fail(err)) end

---The provided service.
function rt.use(id) return run(Effect.service(id)) end

---Run `body`. A failure whose `_tag` is in `handlers` runs that handler, outside
---this catch. The handler `_` takes any other failure.
function rt.catch(body, handlers)
  local wrapped = {}
  for tag, handler in pairs(handlers) do
    wrapped[tag] = function(err)
      return gen(function() return handler(err) end)
    end
  end
  return run(gen(body):catchTags(wrapped))
end

---A value that no case of a `match` takes. The types rule this out, unless a
---declaration or a cast is wrong.
function rt.unmatched(tag)
  error("no case of this `match` takes " .. (type(tag) == "string" and string.format("%q", tag) or tostring(tag)), 2)
end

---Run `body` with `impl` available as service `id`.
function rt.provide(id, impl, body)
  return run(gen(body):provideService(id, impl))
end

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

---HTML in code; see html.lua.
rt.html, rt.text, rt.attribute = html.make, html.text, html.attribute
rt.address, rt.addressPart = html.address, html.addressPart
rt.scriptText, rt.jsonAttribute = html.scriptText, html.jsonAttribute

---Answer a request with one of several functions; see route.lua.
function rt.route(request, routes, bodies) return require("luajoon.route").run(request, routes, bodies) end

---Add what a record derives; see derive.lua.
function rt.derive(record, fields) require("luajoon.derive").define(record, fields) end

---The same for a union of records.
function rt.deriveUnion(union, kind) require("luajoon.derive").union(union, kind) end

---Add what one of the program's functions gives a record; see derive.lua.
function rt.deriveWith(...) require("luajoon.derive").with(...) end

---Add a CSS file to the program's; see styles.lua.
function rt.styles(_, ...) require("luajoon.styles").add(...) end

---Add `open` to a database; see database.lua.
function rt.database(name, tag, statements) require("luajoon.database").define(name, tag, statements) end

local function newScheduler()
  if pcall(require, "luv") then return require("luajoon.scheduler.luv").default() end
  return require("luajoon.scheduler.blocking").new()
end

---Run a program's `main` and exit with status 1 if it fails. With luv, Ctrl+C
---interrupts `main` and waits for its cleanup; a second one stops at once. In
---OpenResty, `main` runs once for each request.
function rt.main(main)
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.thread then return require("luajoon.scheduler.openresty").new(ngx):runMain(gen(main)) end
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
    problem = "main is waiting for something that never happens"
  elseif fiber.exit._op == "Failure" then
    problem = Cause.pretty(fiber.exit.cause)
  end
  if problem then
    io.stderr:write("luajoon: ", secret.hide(problem), "\n")
    os.exit(1)
  end
end

return rt
