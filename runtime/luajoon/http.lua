-- An HTTP/1.1 client for .joon programs, declared in lib/luajoon.d.joon.

local log = require("luajoon.log")
local socket = require("luajoon.socket")

local check, stop = socket.check, socket.stop

local http = {}

---Methods that are safe to send again when an idle connection turns out closed.
local REPEATABLE = { GET = true, HEAD = true, PUT = true, DELETE = true, OPTIONS = true, QUERY = true }
---These describe the connection, not the message, so programs neither set nor see them.
local OWN_HEADERS = { ["connection"] = true, ["keep-alive"] = true, ["transfer-encoding"] = true }

local function parseUrl(url)
  local scheme, authority, target = url:match("^(%a+)://([^/?#]+)([^#]*)")
  scheme = scheme and scheme:lower()
  if scheme ~= "http" and scheme ~= "https" then stop("this isn't an http or https address") end
  if url:find("[%s%c]") then stop("an address can't have spaces; see `escape`") end
  if authority:find("@", 1, true) then stop("an address can't have a user name; send a header instead") end
  local host, port = authority:match("^(%[[%x:.]+%]):?(%d*)$")
  if not host then host, port = authority:match("^([^:%[%]]+):?(%d*)$") end
  local usual = scheme == "https" and 443 or 80
  port = port == "" and usual or tonumber(port)
  if not host or not port or port < 1 or port > 65535 then stop("`" .. authority .. "` isn't a host") end
  if target:sub(1, 1) ~= "/" then target = "/" .. target end
  return {
    tls = scheme == "https",
    host = host,
    port = port,
    authority = port == usual and host or host .. ":" .. port,
    target = target,
  }
end

local function writeRequest(at, method, options, trace, state)
  local body = options.body
  local headers = { ["host"] = at.authority, ["user-agent"] = "luajoon", ["accept"] = "*/*" }
  headers.traceparent, headers.tracestate = trace, state
  for name, value in pairs(options.headers or {}) do
    if not name:match("^[%w!#$%%&'*+.^_`|~-]+$") then stop("`" .. name .. "` can't be the name of a header") end
    -- A line break would let the value add headers of its own.
    if value:find("[%z\r\n]") then stop("the header `" .. name .. "` has a line break") end
    headers[name:lower()] = value
  end
  for name in pairs(OWN_HEADERS) do headers[name] = nil end
  headers["content-length"] = nil
  if body or method == "POST" or method == "PUT" or method == "PATCH" or method == "QUERY" then
    headers["content-length"] = tostring(#(body or ""))
  end
  local lines = { method .. " " .. at.target .. " HTTP/1.1" }
  for name, value in pairs(headers) do lines[#lines + 1] = name .. ": " .. value end
  return table.concat(lines, "\r\n") .. "\r\n\r\n" .. (body or "")
end

local function readHeaders(tcp)
  local headers = {}
  while true do
    local line = check(tcp:receive("*l"))
    if line == "" then return headers end
    local name, value = line:match("^([^:%s]+):%s*(.-)%s*$")
    if not name then stop("the answer has a broken header") end
    name = name:lower()
    headers[name] = headers[name] and headers[name] .. ", " .. value or value
  end
end

---Returns the body, and whether that is all of it.
local function readChunks(tcp, limit)
  local out, room = {}, limit
  while true do
    local size = tonumber(check(tcp:receive("*l")):match("^%x+") or "", 16)
    if not size then stop("the answer has a broken chunk") end
    if size == 0 then break end
    if size > room then
      if room > 0 then out[#out + 1] = check(tcp:receive(room)) end
      return table.concat(out), false
    end
    room = room - size
    out[#out + 1] = check(tcp:receive(size))
    if check(tcp:receive(2)) ~= "\r\n" then stop("the answer has a broken chunk") end
  end
  readHeaders(tcp) -- trailers
  return table.concat(out), true
end

---Returns the body, and whether its end shows where the next answer starts.
local function readBody(tcp, method, status, headers, limit)
  if method == "HEAD" or status == 204 or status == 304 then return "", true end
  local encoding = headers["transfer-encoding"]
  if encoding then
    if encoding:lower() ~= "chunked" then stop("the answer is encoded as `" .. encoding .. "`") end
    local body, whole = readChunks(tcp, limit)
    return body, whole and not headers["content-length"]
  end
  local length = headers["content-length"]
  if not length then
    if limit == math.huge then return check(tcp:receive("*a")), false end
    -- Fewer bytes than asked for come with the problem "closed".
    local body, problem, part = tcp:receive(limit)
    if not body and problem ~= "closed" then stop(problem) end
    return body or part, false
  end
  if not length:match("^%d+$") then stop("the answer has a broken length") end
  length = tonumber(length)
  if length > limit then return limit == 0 and "" or check(tcp:receive(limit)), false end
  return length == 0 and "" or check(tcp:receive(length)), true
end

local function readResponse(tcp, method, line, limit)
  local version, status, headers
  repeat -- answers from 100 to 199 only announce the real one
    version, status = line:match("^HTTP/1%.(%d) (%d%d%d)")
    if not version then stop("the answer isn't HTTP") end
    status = tonumber(status)
    headers = readHeaders(tcp)
    if status == 101 then stop("the server switched to another protocol") end
    if status < 200 then line = check(tcp:receive("*l")) end
  until status >= 200
  local body, clean = readBody(tcp, method, status, headers, limit)
  local connection = (headers["connection"] or ""):lower()
  if clean and version == "1" and not connection:find("close", 1, true) then
    tcp:setkeepalive()
  else
    tcp:close()
  end
  for name in pairs(OWN_HEADERS) do headers[name] = nil end
  -- The length of what a HEAD request asked about stays; otherwise `body` tells.
  if method ~= "HEAD" then headers["content-length"] = nil end
  return { status = status, headers = headers, body = body }
end

local function send(url, method, options)
  local trace, state = log.traceparent()
  return socket.run(function(message)
    return { _tag = "luajoon.http/HttpError", url = url, message = message }
  end, function()
    if not method:match("^[%u%d_-]+$") then stop("`" .. method .. "` isn't a method") end
    local at = parseUrl(url)
    local request = writeRequest(at, method, options, trace, state)
    while true do
      local tcp, reused = socket.connect(at.host, at.port, at.tls)
      local sent, problem = tcp:send(request)
      local line
      if sent then line, problem = tcp:receive("*l") end
      if line then return readResponse(tcp, method, line, options.limit or math.huge) end
      tcp:close()
      -- The server may have closed an idle connection just now. Each round uses
      -- one up, so this ends with a new one at the latest.
      if not (reused and problem ~= "timeout" and REPEATABLE[method]) then stop(problem) end
    end
  end)
end

function http.fetch(url, options)
  options = options or {}
  local method = options.method or "GET"
  -- What follows the `?` often holds a key.
  return log.step(method .. " " .. url:match("^[^?#]*"), function()
    local answer = send(url, method, options)
    log.annotate({ status = answer.status }, { ["http.response.status_code"] = answer.status })
    return answer
  end, "client", function()
    local about = log.aboutUrl(url)
    about["http.request.method"] = method
    return method, about
  end)
end

function http.escape(text)
  return (text:gsub("[^%w._~-]", function(c) return ("%%%02X"):format(c:byte()) end))
end

return http
