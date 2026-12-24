return {
  nginxSleep = function(seconds, value)
    ngx.sleep(seconds)
    return value
  end,
  worker = function() return ngx.worker.pid() end,
}
