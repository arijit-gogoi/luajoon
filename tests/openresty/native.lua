return {
  nginxSleep = function(seconds, value)
    ngx.sleep(seconds)
    return value
  end,
}
