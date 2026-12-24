-- What compiled .joon files call. See "What the runtime must provide" in
-- docs/SPEC.md.

local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local BlockingScheduler = require("luajoon.scheduler.blocking")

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

---Run `body` with `impl` available as service `id`.
function rt.provide(id, impl, body)
  return run(gen(body):provideService(id, impl))
end

---Run a program's `main` and exit with status 1 if it fails.
function rt.main(main)
  local scheduler = BlockingScheduler.new()
  local fiber = Effect.runFork(gen(main), scheduler)
  scheduler:runUntil(function() return fiber.exit ~= nil end)
  local problem
  if not fiber.exit then
    problem = "main is waiting for something that never happens"
  elseif fiber.exit._op == "Failure" then
    problem = Cause.pretty(fiber.exit.cause)
  end
  if problem then
    io.stderr:write("luajoon: ", problem, "\n")
    os.exit(1)
  end
end

return rt
