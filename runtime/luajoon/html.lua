-- HTML in code. The compiler calls `make` with a list of strings: HTML that it has
-- checked, and what the functions below make of the values between.

local host = require("luajoon.host")

local html = {}

---@class luajoon.Html
---@field [1] string
local Html = {}
Html.__index = Html

local SPECIAL = { ["&"] = "&amp;", ["<"] = "&lt;", [">"] = "&gt;", ['"'] = "&quot;", ["'"] = "&#39;" }

local function escape(text)
  -- Most texts have nothing to replace, and looking is much faster.
  if not text:find("[&<>\"']") then return text end
  return (text:gsub("[&<>\"']", SPECIAL))
end
if host then escape = host.escape end

local function number(n)
  if n % 1 == 0 and math.abs(n) < 2 ^ 53 then return ("%.0f"):format(n) end
  return ("%.14g"):format(n)
end

---@param parts string|string[]
---@return luajoon.Html
function html.make(parts)
  if type(parts) == "table" then parts = table.concat(parts) end
  return setmetatable({ parts }, Html)
end

---What a value looks like between tags, or inside a quoted attribute.
function html.text(value)
  local kind = type(value)
  if kind == "string" then return escape(value) end
  if kind == "number" then return number(value) end
  if not value then return "" end
  local meta = getmetatable(value)
  if meta == Html then return value[1] end
  if meta and meta.__text then return escape(meta.__text(value)) end
  if kind ~= "table" then error("HTML can't hold a " .. kind, 0) end
  local out = {}
  for i, item in ipairs(value) do out[i] = html.text(item) end
  return table.concat(out)
end

---An attribute, or nothing without a value.
function html.attribute(name, value)
  if not value then return "" end
  if value == true then return " " .. name end
  return " " .. name .. '="' .. html.text(value) .. '"'
end

local SAFE = { http = true, https = true, mailto = true, tel = true, sms = true }

---An address that can't run a script, unlike `javascript:...`.
function html.address(value)
  if type(value) ~= "string" then return value end
  -- Browsers ignore these characters before they look for the scheme.
  local scheme = value:gsub("[%z\1-\32\127]", ""):match("^([^/?#:]*):")
  if scheme and not SAFE[scheme:lower()] then return "#blocked" end
  return value
end

---A part of an address after its start, such as an id. It can't add a `/` or `?`.
function html.addressPart(value)
  if type(value) == "number" then return number(value) end
  if type(value) == "table" then value = value:text() end
  return (value:gsub("[^%w._~-]", function(c) return ("%%%02X"):format(c:byte()) end))
end

---A part of a text in JavaScript, inside an attribute. Nothing in it can end the text
---or become code.
function html.scriptText(value)
  if type(value) == "number" then return number(value) end
  if type(value) == "table" then value = value:text() end
  return (value:gsub("[%c\\'\"`$&<>{}]", function(c) return ("\\x%02x"):format(c:byte()) end))
end

---An attribute whose value is JavaScript, or nothing without a value.
function html.jsonAttribute(name, value)
  if value == nil then return "" end
  return " " .. name .. '="' .. escape(require("luajoon.json").encode(value)) .. '"'
end

function html.each(list, body)
  local out = {}
  for i, item in ipairs(list) do out[i] = body(item)[1] end
  return html.make(out)
end

function html.classes(...)
  local out = {}
  for i = 1, select("#", ...) do out[#out + 1] = (select(i, ...)) end
  return table.concat(out, " ")
end

function html.render(value) return value[1] end

function html.trusted(text) return html.make({ text }) end

return html
