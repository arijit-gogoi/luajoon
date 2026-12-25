-- Threads for functions that hold up whoever calls them, such as SQLite's: those of
-- `luajoon serve`, or nginx's.

local host = require("luajoon.host")

local worker = {}

---nginx's threads, as in `thread_pool luajoon threads=8;` in nginx.conf.
worker.POOL = "luajoon"

---Whether there could be threads. nginx only tells when one is used.
function worker.possible()
  local ngx = rawget(_G, "ngx")
  return host and true or (ngx and ngx.run_worker_thread) ~= nil
end

---Call a function of a module on a thread, with values that can go to another Lua. Only
---inside a scheduler's `spawn`. Returns whether it worked, and the result or the problem.
---@param module string
---@param name string
function worker.run(module, name, ...)
  if not host then return rawget(_G, "ngx").run_worker_thread(worker.POOL, module, name, ...) end
  local result, problem = require("luajoon.scheduler.server").wait(host.thread(module, name, ...))
  if problem then return false, problem end
  return true, result
end

return worker
