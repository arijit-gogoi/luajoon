-- Cookies, forms and other things that web pages need, declared in
-- lib/clients.d.joon.

local Effect = require("luajoon.effect")
local secret = require("luajoon.secret")

local web = {}

local function decode(text)
  return (text:gsub("+", " "):gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

function web.form(request)
  local kind = request.headers["content-type"]
  if kind and kind:lower():find("multipart/form-data", 1, true) == 1 then
    error("this form can have files, so `receive` of `luajoon.files` reads it, not `form` or a line of a `route`", 0)
  end
  local out = {}
  for name, value in request.body:gmatch("([^&=]+)=?([^&]*)") do
    name = decode(name)
    if out[name] == nil then out[name] = decode(value) end
  end
  return out
end

---The kinds that a field of a form can hold.
local KINDS = {
  string = true, number = true, integer = true, boolean = true, secret = true, choice = true, date = true, time = true, text = true,
}

---What a record that derives `Form` gets. This also runs in the compiler.
function web.Form(shape)
  for _, field in ipairs(shape.fields) do
    if not KINDS[field.kind.kind] then
      Effect.run(Effect.fail({
        _tag = "luajoon.derive/DeriveError",
        field = field.name,
        message = "a form sends text, a number, a boolean, a choice or a date, not a " .. field.kind.kind,
      }))
    end
  end

  local function read(field, text)
    local kind = field.kind.kind
    if kind == "secret" then return secret.make(text) end
    if kind == "string" or kind == "choice" then return field.fromText(text) end
    text = text:match("^%s*(.-)%s*$")
    -- What a browser sends for a checkbox without a value.
    if kind == "boolean" and text == "on" then return true end
    return field.fromText(text)
  end

  return {
    fromForm = function(sent)
      local values, problems = {}, {}
      for _, field in ipairs(shape.fields) do
        local text, value, wrong = sent[field.outside], nil, nil
        if text == nil and field.kind.kind == "boolean" and not field.optional then
          -- A browser leaves out a checkbox that isn't checked.
          value = false
        elseif text == nil or text == "" and (field.optional or field.kind.kind ~= "string") then
          -- A browser sends an empty text for a field that nobody filled in.
          if not field.optional then wrong = "is missing" end
        else
          value = read(field, text)
          if value == nil then wrong = "must be " .. field.wanted end
        end
        if value ~= nil then wrong = field.problem(value) end
        values[field.name] = value
        if wrong then problems[#problems + 1] = { path = field.outside, message = wrong } end
      end
      if not problems[1] then return values end
      local all = {}
      for i, problem in ipairs(problems) do all[i] = "`" .. problem.path .. "` " .. problem.message end
      return Effect.run(Effect.fail({
        _tag = "luajoon.web/FormError",
        message = table.concat(all, "; "),
        problems = problems,
      }))
    end,
  }
end

function web.cookie(request, name)
  local all = request.headers.cookie
  if not all then return nil end
  local at = all:find(name .. "=", 1, true)
  if not at then return nil end
  -- Mostly it is first, or follows another, and then there is no need to take all apart.
  if (at == 1 or all:sub(at - 2, at - 1) == "; ") and name ~= "" and not name:find("[=;%s]") then
    return all:match("^[^;]*", at + #name + 1)
  end
  for key, value in all:gmatch("([^=;%s]+)=([^;]*)") do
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
  -- A response has one value for each header. server.lua takes this one apart.
  local before = response.headers["Set-Cookie"]
  return withHeader(response, "Set-Cookie", before and before .. "\n" .. text or text)
end

function web.clearCookie(response, name) return web.setCookie(response, name, "", { seconds = 0 }) end

---What `cookie theme: Theme = Dark with { days = 365 }` makes, `Cookie` in the declaration.
---@param name string
---@param kind any what it can hold; see derive.lua
---@param start (fun(): any)? gives the default, a new one each time
---@param seconds integer? how long the browser keeps it
function web.typed(name, kind, start, seconds)
  local derive = require("luajoon.derive")
  local options = { seconds = seconds }
  local cookie = {}

  function cookie.get(_, request)
    local text = web.cookie(request, name)
    local value
    if text then
      text = text:gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end)
      value = derive.fromText(kind, text)
    end
    if value == nil and start then return start() end
    return value
  end

  function cookie.clear(_, response) return web.clearCookie(response, name) end

  function cookie.set(_, response, value)
    if value == nil then return web.clearCookie(response, name) end
    -- What a cookie can't hold, and `%` itself, are written as in an address.
    local text = derive.toText(kind, value):gsub("[^%w!#$&'()*+./:<=>?@%[%]^_`{|}~-]", function(c)
      return ("%%%02X"):format(c:byte())
    end)
    return web.setCookie(response, name, text, options)
  end

  return cookie
end

function web.redirect(path)
  if path:find("[%z\1-\31]") then error("an address can't have a line break", 0) end
  return { status = 303, headers = { Location = path }, body = "" }
end

local SAFE = { GET = true, HEAD = true, OPTIONS = true, QUERY = true }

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
