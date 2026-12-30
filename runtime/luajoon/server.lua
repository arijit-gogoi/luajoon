-- Web apps for .joon programs, declared in lib/luajoon.d.joon.

local derive = require("luajoon.derive")
local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")
local host = require("luajoon.host")
local html = require("luajoon.html")
local json = require("luajoon.json")
local log = require("luajoon.log")
local route = require("luajoon.route")
local styles = require("luajoon.styles")
local web = require("luajoon.web")

local server = {}

local function readBody(ngx)
  ngx.req.read_body()
  local body = ngx.req.get_body_data()
  if body then return body end
  -- nginx keeps large bodies in a file.
  local path = ngx.req.get_body_file()
  local file = path and io.open(path, "rb")
  if not file then return "" end
  body = file:read("*a")
  file:close()
  return body
end

-- nginx gives a table for what is sent more than once, and `true` for a query
-- parameter without a value.
local function plain(values, pick)
  local out = {}
  for name, value in pairs(values) do
    if type(value) == "table" then value = pick(value) end
    out[name] = value == true and "" or value
  end
  return out
end

---Whether the visitor came over https, to nginx or to a server in front of it. nginx trusts the ones
---that `set_real_ip_from` names, and then has another address for the visitor than for who asks.
local function isHttps(ngx)
  if ngx.var.scheme == "https" then return true end
  local said = ngx.var.http_x_forwarded_proto
  if not said or said:match("^%s*(%a*)"):lower() ~= "https" then return false end
  local peer = ngx.var.realip_remote_addr or ngx.var.remote_addr
  return peer ~= ngx.var.remote_addr or peer == "::1" or peer == "unix:" or peer:find("^127%.") ~= nil
end

local function readRequest(ngx)
  return {
    method = ngx.req.get_method(),
    path = ngx.var.uri,
    rawPath = ngx.var.request_uri:gsub("^%a[%w+.-]*://[^/?]*", ""):match("^[^?]*"),
    address = ngx.var.remote_addr,
    https = isHttps(ngx),
    query = plain(ngx.req.get_uri_args(), function(all) return all[1] end),
    headers = plain(ngx.req.get_headers(), function(all) return table.concat(all, ", ") end),
    body = readBody(ngx),
  }
end

local warned = false

---Send what a response's `stream` gives, as it comes.
local function writeStream(ngx, response, scheduler)
  if not scheduler.watching and not warned then
    warned = true
    ngx.log(ngx.WARN, "luajoon: without `lua_check_client_abort on` in nginx.conf, a stream notices only ",
      "when it sends something that its client has left")
  end
  -- On a thread of its own, so that a slow client holds up only the fiber that sends.
  local function flushed(text)
    server.blocking(function()
      local ok = ngx.print(text) and ngx.flush(true)
      if not ok then scheduler:leave() end
    end)
  end
  scheduler.streaming = true
  ngx.send_headers()
  flushed("")
  response.stream(flushed)
  scheduler.streaming = false
end

local function writeResponse(ngx, response, method, scheduler)
  ngx.status = response.status
  for name, value in pairs(response.headers) do
    if name == "Set-Cookie" then
      -- Several cookies are several headers.
      local all = {}
      for line in value:gmatch("[^\n]+") do all[#all + 1] = line end
      value = all
    end
    ngx.header[name] = value
  end
  if response.status == 204 or response.status == 304 then return end
  if response.stream then
    if method ~= "HEAD" then writeStream(ngx, response, scheduler) end
    return
  end
  ngx.header["Content-Length"] = #response.body
  ngx.print(response.body)
end

---HTTP asks to refuse a QUERY that doesn't say what its body is (RFC 10008, section 2).
local function unclear(request)
  if request.method ~= "QUERY" or (request.headers["content-type"] or "") ~= "" then return nil end
  return server.text(400, "A QUERY request needs a Content-Type.\n")
end

---The same response, whose cookies the browser sends only over https.
local function secured(response)
  local headers = {}
  for name, value in pairs(response.headers) do
    if type(name) == "string" and type(value) == "string" and name:lower() == "set-cookie" then
      value = value:gsub("[^\n]+", function(line)
        return (line:lower() .. ";"):find(";%s*secure%s*;") and line or line .. "; Secure"
      end)
    end
    headers[name] = value
  end
  local out = {}
  for name, value in pairs(response) do out[name] = value end
  out.headers = headers
  return out
end

---What a browser gets that loads a page before anyone wants to see it. Merely resting on a link
---mustn't set a cookie, and a stream wouldn't end.
local function ahead(response)
  if response.stream then return route.notYet() end
  for name in pairs(response.headers) do
    if type(name) == "string" and name:lower() == "set-cookie" then return route.notYet() end
  end
  return response
end

local CHANGES = { POST = true, PUT = true, PATCH = true, DELETE = true }

---The same response, which makes the browser forget the pages that it loaded early, in all tabs, if
---they may be out of date now: after a change, or when a cookie says who the visitor is.
local function refreshed(response, method)
  local headers, changed, old = {}, CHANGES[method], nil
  for name, value in pairs(response.headers) do
    local lower = type(name) == "string" and name:lower()
    changed = changed or lower == "set-cookie"
    if lower == "clear-site-data" then old = value else headers[name] = value end
  end
  if not changed then return response end
  headers["Clear-Site-Data"] = (old and old .. ", " or "") .. '"prefetchCache"'
  local out = {}
  for name, value in pairs(response) do out[name] = value end
  out.headers = headers
  return out
end

---The answer to the script of `prefetchLinks`, which only needs a header. The program doesn't see it.
local function forget(request)
  if not (route.prefetches() and request.headers[web.FORGET] and web.sameSite(request)) then return nil end
  return { status = 204, headers = { ["Cache-Control"] = "no-store", ["Clear-Site-Data"] = '"prefetchCache"' }, body = "" }
end

---The methods that OpenTelemetry knows. Visitors can make up others.
local METHODS = {
  GET = true, HEAD = true, POST = true, PUT = true, PATCH = true, DELETE = true, OPTIONS = true, QUERY = true,
}

---What OpenTelemetry calls the parts of a request. Without the visitor's address and browser, which are
---private, and without the query, which often holds a key.
local function about(request)
  local name, port = (request.headers.host or ""):match("^(.-):?(%d*)$")
  return {
    ["http.request.method"] = METHODS[request.method] and request.method or "_OTHER", ["url.path"] = request.path,
    ["url.scheme"] = request.https and "https" or "http",
    ["server.address"] = name ~= "" and name or nil, ["server.port"] = tonumber(port),
  }
end

function server.serve(handler)
  local ngx = rawget(_G, "ngx")
  if not (ngx or host) then error("`serve` works only in `luajoon serve` and inside OpenResty", 2) end
  local scheduler = Effect.currentFiber().scheduler
  -- This `main` runs for the sake of the background work, and has no request.
  if scheduler.background then return end
  local request = host and scheduler.request or readRequest(ngx)
  local method = request.method
  -- `route` puts the route in place of the path.
  log.within(method .. " " .. request.path, function()
    -- `route` looks too, since a test calls the handler without `serve`, and since one path can fit
    -- several lines. Here it holds for programs without a `route`.
    local refused = not web.sameSite(request) and not route.isOpen(request)
    local early = web.isPrefetch(request)
    local response = refused and route.refuse(request) or unclear(request) or forget(request)
      or early and not route.mayPrefetch(request) and route.notYet() or handler(request)
    if early then
      response = ahead(response)
    elseif route.prefetches() then
      response = refreshed(response, method)
    end
    if request.https then response = secured(response) end
    log.annotate({ status = response.status }, { ["http.response.status_code"] = response.status })
    if host then return scheduler:respond(response, method) end
    writeResponse(ngx, response, method, scheduler)
  end, { path = request.path }, "server", about(request), request.headers.traceparent, request.headers.tracestate)
end

local backgroundWarned = false

function server.serveAndRun(handler, background)
  if host and Effect.currentFiber().scheduler.background then return background() end
  local ngx = rawget(_G, "ngx")
  if ngx and not backgroundWarned then
    backgroundWarned = true
    ngx.log(ngx.WARN, "luajoon: nginx doesn't run the background work of `serveAndRun`; ",
      "run it in a program of its own, or use `luajoon serve`")
  end
  return server.serve(handler)
end

function server.blocking(body)
  return Effect.run(Effect.withFiber(function(fiber)
    local scheduler = fiber.scheduler
    if not scheduler.spawn then return Effect.sync(body) end
    return Effect.async(function(resume)
      return scheduler:spawn(body, function(ok, result)
        resume(ok and Effect.succeed(result) or Exit.die(result.defect, result.trace))
      end)
    end)
  end))
end

---The body runs later, when `serve` has the response, but with the services that
---were there when `stream` was called.
function server.stream(status, contentType, body)
  return Effect.run(Effect.withFiber(function(fiber)
    local context = fiber.context
    return Effect.succeed({
      status = status,
      -- The last one asks an nginx in front of this one not to hold anything back.
      headers = { ["Content-Type"] = contentType, ["Cache-Control"] = "no-cache", ["X-Accel-Buffering"] = "no" },
      body = "",
      stream = function(send)
        Effect.run(Effect.gen(function() body(send) end):provideContext(context))
      end,
    })
  end))
end

function server.text(status, body)
  return { status = status, headers = { ["Content-Type"] = "text/plain; charset=utf-8" }, body = body }
end

function server.html(status, page)
  return { status = status, headers = { ["Content-Type"] = "text/html; charset=utf-8" }, body = html.render(page) }
end

function server.stylesheet()
  local headers = { ["Content-Type"] = "text/css; charset=utf-8", ["Cache-Control"] = "public, max-age=31536000, immutable" }
  return { status = 200, headers = headers, body = styles.css() }
end

function server.stylesheetUrl(path) return path .. "?v=" .. styles.version() end

function server.json(status, value)
  local body = derive.toJson(value, derive.shapes())
  return { status = status, headers = { ["Content-Type"] = "application/json" }, body = body }
end

function server.openapi(about)
  about = about or {}
  -- The compiler writes this module for a program that imports `openapi`.
  local own = require("luajoon.description")
  local out = {
    '{"openapi":' .. json.encode(own.openapi),
    '"info":' .. json.encode({
      title = about.title or own.title,
      version = about.version or own.version,
      description = about.description,
    }),
  }
  if about.url then out[#out + 1] = '"servers":' .. json.encode({ { url = about.url } }) end
  out[#out + 1] = own.rest .. "}"
  return { status = 200, headers = { ["Content-Type"] = "application/json" }, body = table.concat(out, ",") }
end

return server
