-- What `with { min = 0, max = 150 }` asks of a field. The compiler has checked that
-- each rule fits the type; src/check/rules.rs lists them.

local json = require("luajoon.json")

local rules = {}

---Characters, not bytes: those that continue one don't count.
local function length(value)
  if type(value) == "string" then return select(2, value:gsub("[^\128-\191]", "")) end
  local n = 0
  for _ in pairs(value) do n = n + 1 end
  return n
end

local function count(n, value)
  local one, many = "item", "items"
  if type(value) == "string" then one, many = "character", "characters" end
  return ("%d %s"):format(n, n == 1 and one or many)
end

---JSON has no word for infinity.
local function show(n)
  if n ~= n or n == math.huge or n == -math.huge then return tostring(n) end
  return json.encode(n)
end

---The names between the dots of a host, such as `example` and `com`.
local function isHost(host)
  if #host == 0 or #host > 253 then return false end
  for label in (host .. "."):gmatch("([^.]*)%.") do
    if #label > 63 or not label:find("^[%w\128-\255_][%w\128-\255_-]*$") or label:find("%-$") then return false end
  end
  return true
end

local FORMATS = {
  email = {
    "an email address",
    function(text)
      local name, host = text:match("^([%w.!#$%%&'*+/=?^_`{|}~\128-\255-]+)@(.+)$")
      if not name or #name > 64 or name:find("^%.") or name:find("%.$") or name:find("..", 1, true) then return false end
      return host:find(".", 1, true) ~= nil and isHost(host)
    end,
  },
  url = {
    "a web address that starts with http:// or https://",
    function(text)
      local rest = text:match("^[hH][tT][tT][pP][sS]?://(.+)$")
      if not rest or rest:find('[%s%c<>"\\^`{|}]') then return false end
      local host = rest:match("^[^/?#]*"):gsub("^[^@]*@", "")
      local name, port = host:match("^(.-):(%d*)$")
      if port and #port > 0 and tonumber(port) > 65535 then return false end
      name = name or host
      return name:find("^%[[%x:.]+%]$") ~= nil or isHost((name:gsub("%.$", "")))
    end,
  },
  uuid = {
    "a UUID",
    function(text)
      return #text == 36 and text:find("^%x+%-%x%x%x%x%-%x%x%x%x%-%x%x%x%x%-%x+$") == 1 and text:sub(9, 9) == "-"
    end,
  },
}

---A pattern has to match all of the text, with or without `^` and `$`.
local whole = setmetatable({}, {
  __index = function(all, pattern)
    local inner = pattern:gsub("^%^", "")
    local escapes = inner:match("(%%*)%$$")
    if escapes and #escapes % 2 == 0 then inner = inner:sub(1, -2) end
    all[pattern] = "^" .. inner .. "$"
    return all[pattern]
  end,
})

---What a value of the right type breaks, or nil.
---@param all table
---@return string?
function rules.broken(all, value)
  local isNumber = type(value) == "number"
  local size = value
  if (all.min or all.max) and not isNumber then size = length(value) end
  -- Written this way around, so that NaN fits neither.
  if all.min and not (size >= all.min) then
    if isNumber then return "must be at least " .. show(all.min) .. ", but is " .. show(value) end
    return "must have at least " .. count(all.min, value) .. ", but has " .. (size == 0 and "none" or size)
  end
  if all.max and not (size <= all.max) then
    if isNumber then return "must be at most " .. show(all.max) .. ", but is " .. show(value) end
    return "must have at most " .. count(all.max, value) .. ", but has " .. size
  end
  if all.whole and (value % 1 ~= 0 or value == math.huge or value == -math.huge) then
    return "must be a whole number, but is " .. show(value)
  end
  -- The text itself isn't shown here, because it may be a password.
  if all.pattern and not value:find(whole[all.pattern]) then
    return "must match the pattern " .. json.encode(all.pattern)
  end
  local format = FORMATS[all.format]
  if format and not format[2](value) then return "must be " .. format[1] end
end

return rules
