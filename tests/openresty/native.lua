local host = require("luajoon.host")

if host then
  -- Different in each Lua.
  local me = math.random(1e9)
  return {
    nginxSleep = function(seconds, value)
      require("luajoon.scheduler.server").wait(host.timer(seconds * 1000))
      return value
    end,
    worker = function() return me end,
  }
end

return {
  nginxSleep = function(seconds, value)
    ngx.sleep(seconds)
    return value
  end,
  worker = function() return ngx.worker.pid() end,
}
