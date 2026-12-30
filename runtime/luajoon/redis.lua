-- A Redis client for .joon programs, declared in lib/luajoon.d.joon. Every call
-- takes a connection from the server's pool and puts it back afterwards.

local NULL = require("luajoon.json").NULL
local host = require("luajoon.host")
local log = require("luajoon.log")
local socket = require("luajoon.socket")

local check = socket.check

local redis = {}

---After these, a connection no longer behaves like a new one.
local CHANGES = {}
for name in ("AUTH HELLO SELECT CLIENT READONLY READWRITE ASKING QUIT RESET MONITOR SUBSCRIBE PSUBSCRIBE SSUBSCRIBE"):gmatch("%a+") do
  CHANGES[name] = true
end
---The same, until the transaction ends.
local OPENS = { MULTI = true, WATCH = true }
local ENDS = { EXEC = true, DISCARD = true }

local function reusable(commands)
  local open = false
  for _, command in ipairs(commands) do
    local name = command[1]:upper()
    if CHANGES[name] then return false end
    open = OPENS[name] or open and not ENDS[name]
  end
  return not open
end

local function write(commands)
  local out = {}
  for _, command in ipairs(commands) do
    out[#out + 1] = "*" .. #command .. "\r\n"
    for _, word in ipairs(command) do out[#out + 1] = "$" .. #word .. "\r\n" .. word .. "\r\n" end
  end
  return table.concat(out)
end

---Read one reply. Errors are collected, because what follows them must be read
---before the connection can be used again.
local function read(tcp, errors)
  local line = check(tcp:receive("*l"))
  local kind, rest = line:sub(1, 1), line:sub(2)
  if kind == "+" then return rest end
  if kind == ":" then return tonumber(rest) end
  if kind == "-" then
    errors[#errors + 1] = rest
    return NULL
  end
  local size = tonumber(rest)
  if not size or (kind ~= "$" and kind ~= "*") then socket.stop("the answer isn't from Redis") end
  if size < 0 then return NULL end
  if kind == "$" then return check(tcp:receive(size + 2)):sub(1, size) end
  local list = {}
  for i = 1, size do list[i] = read(tcp, errors) end
  return list
end

---Send commands in one go and return their replies.
local function exchange(tcp, commands)
  local errors, replies = {}, {}
  check(tcp:send(write(commands)))
  for i = 1, #commands do replies[i] = read(tcp, errors) end
  return replies, errors[1]
end

local function connect(options)
  local user, password, database = options.username, options.password, options.database or 0
  local key = table.concat({ database, user or "", password and (host and password or ngx.md5(password)) or "" }, "|")
  local tcp, reused = socket.connect(options.host or "127.0.0.1", options.port or 6379, options.tls, key)
  if reused then return tcp end
  local hello = {}
  if password then hello[1] = user and { "AUTH", user, password } or { "AUTH", password } end
  if database ~= 0 then hello[#hello + 1] = { "SELECT", tostring(database) } end
  if hello[1] then
    local _, problem = exchange(tcp, hello)
    if problem then
      tcp:close()
      socket.stop(problem)
    end
  end
  return tcp
end

local function toError(message) return { _tag = "luajoon.redis/RedisError", message = message } end

local function validate(commands)
  for _, command in ipairs(commands) do
    if #command == 0 then error("a Redis command needs a name", 0) end
    for _, word in ipairs(command) do
      if type(word) ~= "string" then error("a Redis command holds only strings, not a " .. type(word), 0) end
    end
  end
end

---What a trace calls these: only the names, since keys and values can be private.
local function title(commands)
  local names = {}
  for i = 1, math.min(#commands, 5) do names[i] = commands[i][1]:upper() end
  return "Redis " .. table.concat(names, ", ") .. (#commands > 5 and " and " .. #commands - 5 .. " more" or "")
end

---What OpenTelemetry calls them, and their attributes.
local function about(commands, options)
  local name, same = commands[1][1]:upper(), true
  for _, command in ipairs(commands) do same = same and command[1]:upper() == name end
  if #commands > 1 then name = same and "PIPELINE " .. name or "PIPELINE" end
  return name, {
    ["db.system.name"] = "redis", ["db.operation.name"] = name,
    ["db.operation.batch.size"] = #commands > 1 and #commands or nil,
    ["server.address"] = options.host or "127.0.0.1", ["server.port"] = options.port or 6379,
  }
end

function redis.connect(options)
  options = options or {}

  local function pipeline(commands)
    validate(commands)
    if #commands == 0 then return {} end
    return log.step(function() return title(commands) end, function()
      return socket.run(toError, function()
        local tcp = connect(options)
        local replies, problem = exchange(tcp, commands)
        if reusable(commands) then tcp:setkeepalive() else tcp:close() end
        if problem then socket.stop(problem) end
        return replies
      end)
    end, "client", function() return about(commands, options) end)
  end

  local function call(command)
    local reply = pipeline({ command })[1]
    if reply == NULL then return nil end
    return reply
  end

  return {
    call = call,
    pipeline = pipeline,
    get = function(key) return call({ "GET", key }) end,
    set = function(key, value, seconds)
      local command = { "SET", key, value }
      if seconds then
        command[4], command[5] = "PX", ("%.0f"):format(seconds * 1000)
      end
      call(command)
    end,
    delete = function(key) return call({ "DEL", key }) == 1 end,
    increment = function(key, by) return call({ "INCRBY", key, ("%.17g"):format(by or 1) }) end,
  }
end

return redis
