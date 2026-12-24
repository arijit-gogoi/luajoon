-- Web apps for .joon programs, declared in lib/luajoon.d.joon.

local Effect = require("luajoon.effect")
local Exit = require("luajoon.exit")
local html = require("luajoon.html")
local json = require("luajoon.json")
local styles = require("luajoon.styles")

local openresty = {}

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

local function readRequest(ngx)
  return {
    method = ngx.req.get_method(),
    path = ngx.var.uri,
    rawPath = ngx.var.request_uri:gsub("^%a[%w+.-]*://[^/?]*", ""):match("^[^?]*"),
    query = plain(ngx.req.get_uri_args(), function(all) return all[1] end),
    headers = plain(ngx.req.get_headers(), function(all) return table.concat(all, ", ") end),
    body = readBody(ngx),
  }
end

local function writeResponse(ngx, response)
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
  ngx.header["Content-Length"] = #response.body
  ngx.print(response.body)
end

function openresty.serve(handler)
  local ngx = rawget(_G, "ngx")
  if not ngx then error("`serve` works only inside OpenResty", 2) end
  writeResponse(ngx, handler(readRequest(ngx)))
end

function openresty.blocking(body)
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

function openresty.text(status, body)
  return { status = status, headers = { ["Content-Type"] = "text/plain; charset=utf-8" }, body = body }
end

function openresty.html(status, page)
  return { status = status, headers = { ["Content-Type"] = "text/html; charset=utf-8" }, body = html.render(page) }
end

function openresty.stylesheet()
  local headers = { ["Content-Type"] = "text/css; charset=utf-8", ["Cache-Control"] = "public, max-age=31536000, immutable" }
  return { status = 200, headers = headers, body = styles.css() }
end

function openresty.stylesheetUrl(path) return path .. "?v=" .. styles.version() end

function openresty.json(status, value)
  return { status = status, headers = { ["Content-Type"] = "application/json" }, body = json.encode(value) }
end

return openresty
