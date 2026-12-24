-- Cookies, forms and other things that web pages need, declared in
-- lib/clients.d.joon.

local web = {}

local function decode(text)
  return (text:gsub("+", " "):gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

function web.form(request)
  local out = {}
  for name, value in request.body:gmatch("([^&=]+)=?([^&]*)") do
    name = decode(name)
    if out[name] == nil then out[name] = decode(value) end
  end
  return out
end

function web.cookie(request, name)
  for key, value in (request.headers.cookie or ""):gmatch("([^=;%s]+)=([^;]*)") do
    if key == name then return value end
  end
  return nil
end

local function withHeader(response, name, value)
  local headers = {}
  for key, old in pairs(response.headers) do headers[key] = old end
  headers[name] = value
  return { status = response.status, headers = headers, body = response.body, stream = response.stream }
end

function web.setCookie(response, name, value, options)
  options = options or {}
  if not name:match("^[%w_.-]+$") then error("`" .. name .. "` can't be the name of a cookie", 0) end
  if value:find("[^%w!#$%%&'()*+./:<=>?@%[%]^_`{|}~-]") then
    error("a cookie can't hold spaces, quotes, commas or semicolons", 0)
  end
  local text = name .. "=" .. value .. "; Path=/; HttpOnly; SameSite=Lax"
  if options.seconds then text = text .. "; Max-Age=" .. ("%d"):format(options.seconds) end
  if options.secure then text = text .. "; Secure" end
  -- A response has one value for each header. openresty.lua takes this one apart.
  local before = response.headers["Set-Cookie"]
  return withHeader(response, "Set-Cookie", before and before .. "\n" .. text or text)
end

function web.clearCookie(response, name) return web.setCookie(response, name, "", { seconds = 0 }) end

function web.redirect(path)
  if path:find("[%z\1-\31]") then error("an address can't have a line break", 0) end
  return { status = 303, headers = { Location = path }, body = "" }
end

local SAFE = { GET = true, HEAD = true, OPTIONS = true }

function web.sameSite(request)
  if SAFE[request.method] then return true end
  local site = request.headers["sec-fetch-site"]
  if site then return site == "same-origin" or site == "none" end
  local origin = request.headers.origin
  -- Only browsers send either, and only they can be tricked by another site.
  if not origin then return true end
  return origin:lower():match("^https?://(.+)$") == (request.headers.host or ""):lower()
end

return web
