-- The scheduler for web apps in LuaJoon's own server. Each core has a Lua, which runs
-- the fibers of its requests, and the server waits for timers, sockets and threads. When something is
-- done, server/src/engine.rs calls `complete` with its number.
--
-- Each request has a scheduler, which knows what the request still waits for. They share
-- one queue, so that requests take turns.

local base = require("luajoon.base")
local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")
local Fiber = require("luajoon.fiber")
local ffi = require("ffi")
local host = require("luajoon.host")
local secret = require("luajoon.secret")

local unpack = unpack or table.unpack

---@class ServerScheduler
---@field id integer the request's number
---@field request table what `serve` gives to its handler
---@field open integer how many tasks, timers and calls of `spawn` there are
---@field answered boolean whether the response has begun
---@field streaming boolean whether part of the response has been sent, but not all
---@field gone boolean? whether the visitor has left
---@field stuck boolean? whether nothing could wake `main` anymore
---@field background boolean? whether this is no request, but the background work
---@field once boolean? whether this is no request, but a program that runs once
local ServerScheduler = {}
ServerScheduler.__index = ServerScheduler

-- Tasks of all requests; the queue holds tasks[head .. tail], and who they belong to.
local head, tail, tasks, owners = 1, 0, {}, {}
---What to call when something is done, by its number, and whose it is.
local waiting, waiters = {}, {}
---The requests that are not done, by number.
local requests, count = {}, 0
---The request whose `main` is about to start.
local starting
---The coroutines of `spawn`.
local threads = setmetatable({}, { __mode = "k" })

---What runs now: a number that goes up, and the request. The server looks at it to find
---requests that never end; see server/src/desks.rs.
local turn = ffi.cast("double *", host.turn)

---The longest wait before crashed background work starts again, in milliseconds.
local MAX_PAUSE = 60000
---How often it has crashed in a row, and whether the server is about to end.
local crashes, stopping = 0, false

local function report(problem, cause)
  host.log("luajoon: " .. secret.hide(problem))
  if host.sendLog then require("luajoon.log").stopped(problem, cause) end
end

function ServerScheduler:schedule(task)
  self.open = self.open + 1
  tail = tail + 1
  tasks[tail], owners[tail] = task, self
end

---Call `onDone` with the results of what the server has started.
---@param id integer
function ServerScheduler:expect(id, onDone)
  self.open = self.open + 1
  waiting[id], waiters[id] = onDone, self
end

---Stop waiting for it. Does nothing if it is done.
function ServerScheduler:forget(id)
  if not waiting[id] then return end
  waiting[id], waiters[id] = nil, nil
  self.open = self.open - 1
  host.cancel(id)
end

function ServerScheduler:after(ms, task)
  local id = host.timer(ms)
  self:expect(id, function() task() end)
  return function() self:forget(id) end
end

---Keep the request open while it waits for another one. Returns a function that ends
---this, to be called once.
function ServerScheduler:hold()
  self.open = self.open + 1
  return function() self.open = self.open - 1 end
end

function ServerScheduler:now() return host.clock() end
function ServerScheduler:precise() return host.clock() end

---Run plain Lua code that waits with `wait`, and then call `onDone(ok, result)`.
---Returns a function that stops it.
function ServerScheduler:spawn(body, onDone)
  local stopped, id = false, nil
  local co = coroutine.create(function() return xpcall(body, base.captureDefect) end)
  threads[co] = true
  local function go(...)
    id = nil
    local alive, a, b = coroutine.resume(co, ...)
    if coroutine.status(co) == "dead" then return onDone(alive and a, alive and b or not alive and { defect = a }) end
    id = a
    self:expect(id, go)
  end
  self:schedule(function()
    if not stopped then go() end
  end)
  return function()
    stopped = true
    if id then self:forget(id) end
  end
end

---Wait for what the server has started, and give its results. In a fiber, the others go
---on meanwhile, also without `spawn`.
---@param id integer
function ServerScheduler.wait(id)
  if threads[coroutine.running()] then return coroutine.yield(id) end
  local results = Effect.run(Effect.withFiber(function(fiber)
    local scheduler = fiber.scheduler
    return Effect.async(function(resume)
      scheduler:expect(id, function(...) resume(Effect.succeed({ n = select("#", ...), ... })) end)
      return function() scheduler:forget(id) end
    end)
  end))
  return unpack(results, 1, results.n)
end

---Stop, because nobody is there to answer.
function ServerScheduler:leave()
  if self.gone then return end
  self.gone = true
  if self.fiber then self.fiber:interruptUnsafe() end
end

---The same headers, all as texts.
local function texts(headers)
  local out = {}
  for name, value in pairs(headers) do out[tostring(name)] = tostring(value) end
  return out
end

---Send a response, and all of what its `stream` gives.
function ServerScheduler:respond(response, method)
  if self.answered then error("a request can only be answered once", 0) end
  local body = response.body
  if response.status == 204 or response.status == 304 then
    body = nil
  elseif response.stream then
    body = method ~= "HEAD" or nil
  end
  local sent, problem = host.answer(self.id, response.status, response.headers, body)
  if sent == false then sent, problem = host.answer(self.id, response.status, texts(response.headers), body) end
  if not sent then error(problem, 0) end
  self.answered = true
  if body ~= true then return end
  self.streaming = true
  response.stream(function(text)
    -- An empty part would look like the end to some browsers.
    if text ~= "" and not ServerScheduler.wait(host.write(self.id, text)) then self:leave() end
  end)
  self.streaming = false
end

---The request is over, with this exit or, without one, because nothing can wake it, not
---even to clean up.
function ServerScheduler:finish(exit)
  requests[self.id] = nil
  count = count - 1
  local problem
  if not exit or self.stuck and Cause.hasInterruptsOnly(exit.cause) then
    problem = (base.running or "main") .. " is waiting for something that never happens"
  elseif exit._op ~= "Success" then
    if not (self.gone and Cause.hasInterruptsOnly(exit.cause)) then problem = Cause.pretty(exit.cause) end
  elseif not self.answered then
    problem = "main ended without calling `serve`"
  end
  if self.once and problem then host.status(1) end
  if problem then report(self.background and "the background work stopped: " .. problem or problem, exit and exit.cause) end
  if self.background and problem and not stopping then self:again() end
  -- Without an answer, the server sends one with status 500.
  host.finish(self.id, not self.streaming)
end

---Start background work again that has crashed, at first soon and then less and less often.
function ServerScheduler:again()
  if host.clock() - self.since > MAX_PAUSE then crashes = 0 end
  local id = host.timer(math.min(1000 * 2 ^ crashes, MAX_PAUSE))
  crashes = crashes + 1
  waiting[id], waiters[id] = function() ServerScheduler.startBackground(self.program) end, self
end

---Look after a request when something of it has run.
local function settle(self)
  -- All background work has the same number, so what has crashed is not in `requests` as itself.
  if self.open > 0 or requests[self.id] ~= self or self.fiber.exit then return end
  if self.stuck then return self:finish() end
  -- Let it clean up, also because another request may wait for it.
  self.stuck = true
  self.fiber:interruptUnsafe()
  if self.open == 0 then self:finish() end
end

---Run a program's `main` for the request that just came.
function ServerScheduler.runMain(eff)
  local self = starting
  local log = self.once and require("luajoon.log")
  if log and log.tracing() then
    local main = eff
    eff = Effect.gen(function() log.within("main", function() Effect.run(main) end) end)
  end
  self.fiber = Fiber.fork(self, eff)
  self.fiber:addObserver(function(exit) self:finish(exit) end)
end

-- What the server calls ---------------------------------------------------------------

---Run the program's first file, which calls `runMain`.
local function begin(self, program)
  requests[self.id] = self
  count = count + 1
  starting = self
  local ok, problem = xpcall(program, base.captureDefect)
  starting = nil
  if ok and self.fiber then return end
  if self.fiber then return self.fiber:interruptUnsafe() end
  self:finish(ok and Exit.succeed() or Exit.die(problem.defect, problem.trace))
end

---A request has come. `program` is the first file, which runs anew each time.
function ServerScheduler.request(id, request, program)
  local self = { id = id, request = request, open = 0, answered = false, streaming = false }
  begin(setmetatable(self, ServerScheduler), program)
end

---Run `main` without a request, for the background work of `serveAndRun`. The Lua that
---does this gets no requests, so any number will do for it.
function ServerScheduler.startBackground(program)
  if stopping then return end
  local self = { id = 1, open = 0, answered = true, streaming = false, background = true }
  self.program, self.since = program, host.clock()
  begin(setmetatable(self, ServerScheduler), program)
end

---Run `main` without a request, and tell the server how it ended.
function ServerScheduler.startOnce(program)
  local self = { id = 1, open = 0, answered = true, streaming = false, once = true }
  begin(setmetatable(self, ServerScheduler), program)
end

---The visitor has left.
function ServerScheduler.left(id)
  if requests[id] then requests[id]:leave() end
end

function ServerScheduler.complete(id, ...)
  local onDone, self = waiting[id], waiters[id]
  if not onDone then return end
  waiting[id], waiters[id] = nil, nil
  self.open = self.open - 1
  onDone(...)
  settle(self)
end

---Run what is queued now, so that a busy fiber can't hold up what comes from outside.
---Returns whether there is more, and the number of open requests.
function ServerScheduler.tick()
  for at = head, tail do
    local task, self = tasks[at], owners[at]
    tasks[at], owners[at] = nil, nil
    head = at + 1
    self.open = self.open - 1
    turn[0], turn[1] = turn[0] + 1, self.id
    task()
    settle(self)
  end
  return head <= tail, count
end

---The server stops, so what is left has to clean up.
function ServerScheduler.stop()
  stopping = true
  for _, self in pairs(requests) do self:leave() end
end

return ServerScheduler
