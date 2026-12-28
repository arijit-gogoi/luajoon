-- What the network clients (http.lua, redis.lua, smtp.lua) share: the server's sockets, on a
-- thread of their own, with problems thrown to `socket.run`.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local server = require("luajoon.server")

local socket = {}

---Stop the current `socket.run` with a problem to report to the program.
---@param message string
function socket.stop(message) error({ problem = message }, 0) end

---Turn `nil, message` from a socket into a problem.
function socket.check(value, message)
  if not value then socket.stop(message or "unknown problem") end
  return value
end

---The sockets of `luajoon serve`, with the methods of nginx's.
local Tcp = {}
Tcp.__index = Tcp

---The sockets that each `socket.run` has opened, by its coroutine.
local opened = setmetatable({}, { __mode = "k" })

local function wait(id) return require("luajoon.scheduler.server").wait(id) end

function Tcp:connect(address, port, options)
  local id = self.socket:connect(address, port, options.pool)
  if not id then return true end -- an idle one
  return wait(id)
end
function Tcp:getreusedtimes() return self.socket:reused() and 1 or 0 end
function Tcp:sslhandshake(_, name) return wait(self.socket:secure(name)) end
function Tcp:send(text) return wait(self.socket:send(text)) end
function Tcp:receive(what) return wait(self.socket:receive(what)) end
function Tcp:setkeepalive() self.socket:keep() end
function Tcp:close() self.socket:close() end

local function newTcp()
  if not host then return ngx.socket.tcp() end
  local tcp = setmetatable({ socket = host.socket() }, Tcp)
  local all = opened[coroutine.running()]
  all[#all + 1] = tcp
  return tcp
end

---Encrypt a new connection, and check that the server is the one it should be.
---@param host string
---@param port number
function socket.secure(tcp, host, port)
  local ok, problem = tcp:sslhandshake(nil, host, true)
  if ok then return end
  problem = tostring(problem)
  if not require("luajoon.host") and problem:find("unable to get local issuer", 1, true) then
    problem = problem .. " (does nginx.conf set `lua_ssl_trusted_certificate`?)"
  end
  tcp:close()
  socket.stop("no secure connection to " .. host .. ":" .. port .. ": " .. problem)
end

---Connect, or take an idle connection from the server's pool. Returns the socket and
---whether it was used before.
---@param host string
---@param port number
---@param tls boolean?
---@param key string? tells apart connections that can't replace each other
function socket.connect(host, port, tls, key)
  local tcp = socket.check(newTcp())
  local pool = table.concat({ tls and "tls" or "tcp", host, port, key or "" }, "|")
  -- nginx asks a DNS server for names, and those don't know this one.
  local address = host:lower() == "localhost" and "127.0.0.1" or host
  local ok, problem = tcp:connect(address, port, { pool = pool })
  if not ok then socket.stop("can't connect to " .. host .. ":" .. port .. ": " .. tostring(problem)) end
  local reused = (tcp:getreusedtimes() or 0) > 0
  if tls and not reused then socket.secure(tcp, host, port) end
  return tcp, reused
end

---Refuse what a server has said before the encryption begins, which could be from anyone. The
---server of `luajoon serve` does so by itself, but nginx would take it for a later answer.
function socket.expectSilence(tcp)
  if host then return end
  tcp:settimeout(1)
  local early, problem = tcp:receive(1)
  if early or problem ~= "timeout" then
    tcp:close()
    socket.stop(early and "the server said something before the encryption" or problem)
  end
  tcp:settimeout(60000)
end

---Run `body` while other fibers go on, and give its result. A problem becomes
---the failure that `toError(message)` makes.
function socket.run(toError, body)
  if not (host or rawget(_G, "ngx") and ngx.socket) then
    error("network clients work only in `luajoon serve` and inside OpenResty", 0)
  end
  local result = server.blocking(function()
    local mine = {}
    if host then opened[coroutine.running()] = mine end
    local ok, value = pcall(body)
    -- One that is kept for later no longer belongs to this.
    for _, tcp in ipairs(mine) do tcp:close() end
    if ok then return { value = value } end
    if type(value) == "table" and value.problem then return value end
    error(value, 0)
  end)
  if result.problem then return Effect.run(Effect.fail(toError(result.problem))) end
  return result.value
end

return socket
