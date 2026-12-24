-- What the network clients (http.lua, redis.lua) share: nginx's sockets, on a
-- thread of their own, with problems thrown to `socket.run`.

local Effect = require("luajoon.effect")
local openresty = require("luajoon.openresty")

local socket = {}

---Stop the current `socket.run` with a problem to report to the program.
---@param message string
function socket.stop(message) error({ problem = message }, 0) end

---Turn `nil, message` from a socket into a problem.
function socket.check(value, message)
  if not value then socket.stop(message or "unknown problem") end
  return value
end

---Connect, or take an idle connection from nginx's pool. Returns the socket and
---whether it was used before.
---@param host string
---@param port number
---@param tls boolean?
---@param key string? tells apart connections that can't replace each other
function socket.connect(host, port, tls, key)
  local tcp = socket.check(ngx.socket.tcp())
  local pool = table.concat({ tls and "tls" or "tcp", host, port, key or "" }, "|")
  -- nginx asks a DNS server for names, and those don't know this one.
  local address = host:lower() == "localhost" and "127.0.0.1" or host
  local ok, problem = tcp:connect(address, port, { pool = pool })
  if not ok then socket.stop("can't connect to " .. host .. ":" .. port .. ": " .. tostring(problem)) end
  local reused = (tcp:getreusedtimes() or 0) > 0
  if tls and not reused then
    ok, problem = tcp:sslhandshake(nil, host, true)
    if not ok then
      problem = tostring(problem)
      if problem:find("unable to get local issuer", 1, true) then
        problem = problem .. " (does nginx.conf set `lua_ssl_trusted_certificate`?)"
      end
      tcp:close()
      socket.stop("no secure connection to " .. host .. ":" .. port .. ": " .. problem)
    end
  end
  return tcp, reused
end

---Run `body` while other fibers go on, and give its result. A problem becomes
---the failure that `toError(message)` makes.
function socket.run(toError, body)
  if not (rawget(_G, "ngx") and ngx.socket) then error("network clients work only inside OpenResty", 0) end
  local result = openresty.blocking(function()
    local ok, value = pcall(body)
    if ok then return { value = value } end
    if type(value) == "table" and value.problem then return value end
    error(value, 0)
  end)
  if result.problem then return Effect.run(Effect.fail(toError(result.problem))) end
  return result.value
end

return socket
