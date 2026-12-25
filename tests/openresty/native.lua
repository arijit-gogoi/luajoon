local host = require("luajoon.host")

if host then
  return {
    nginxSleep = function(seconds, value)
      require("luajoon.scheduler.server").wait(host.timer(seconds * 1000))
      return value
    end,
    worker = function() return 1 end,
  }
end

return {
  nginxSleep = function(seconds, value)
    ngx.sleep(seconds)
    return value
  end,
  worker = function() return ngx.worker.pid() end,
}
