-- JSON for .joon programs, declared in lib/luajoon.d.joon. Written in Lua, so
-- that it gives the same results wherever a program runs.

local Effect = require("luajoon.effect")
local integer = require("luajoon.integer")
local secret = require("luajoon.secret")

local MAX_DEPTH = 200

local json = {}

-- Stands for `null` in a list, where nil would end the list.
local NULL = setmetatable({}, { __tostring = function() return "null" end })
json.NULL = NULL -- for redis.lua, whose lists have the same gap

-- How to write tables with these metatables: as the list that a function gives, or as an
-- object with the names and values of an iterator. collections.lua adds its own.
json.lists, json.objects = {}, {}

-- Encoding --------------------------------------------------------------------------

local ESCAPES = { ['"'] = '\\"', ["\\"] = "\\\\", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t" }

local function quote(s)
  return '"' .. s:gsub('[%c"\\]', function(c) return ESCAPES[c] or ("\\u%04x"):format(c:byte()) end) .. '"'
end

local function number(n)
  if n ~= n or n == math.huge or n == -math.huge then error("JSON has no number like " .. tostring(n), 0) end
  if n % 1 == 0 and math.abs(n) < 1e15 then return ("%d"):format(n) end
  local short = ("%.14g"):format(n)
  return tonumber(short) == n and short or ("%.17g"):format(n)
end

local encode

local function encodeTable(t, depth)
  if t == NULL then return "null" end
  if secret.is(t) then return quote(secret.SHOWN) end
  if depth > MAX_DEPTH then error("this is nested too deeply for JSON, or contains itself", 0) end
  local out = {}
  local meta = getmetatable(t)
  if meta and meta.__text then return quote(meta.__text(t)) end
  if meta and json.lists[meta] then
    t = json.lists[meta](t)
  elseif meta and json.objects[meta] then
    for k, v in json.objects[meta](t) do out[#out + 1] = quote(tostring(k)) .. ":" .. encode(v, depth) end
    return "{" .. table.concat(out, ",") .. "}"
  end
  if #t > 0 or next(t) == nil then
    for i, v in ipairs(t) do out[i] = encode(v, depth) end
    return "[" .. table.concat(out, ",") .. "]"
  end
  local keys = {}
  for k in pairs(t) do keys[#keys + 1] = k end
  table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
  for i, k in ipairs(keys) do out[i] = quote(tostring(k)) .. ":" .. encode(t[k], depth) end
  return "{" .. table.concat(out, ",") .. "}"
end

function encode(value, depth)
  local kind = type(value)
  if kind == "string" then return quote(value) end
  if kind == "number" then return number(value) end
  if kind == "table" then return encodeTable(value, depth + 1) end
  if kind == "boolean" then return tostring(value) end
  if kind == "nil" then return "null" end
  error("JSON can't hold a " .. kind, 0)
end

function json.encode(value) return encode(value, 0) end

-- Decoding --------------------------------------------------------------------------

local UNESCAPES = {
  ['"'] = '"', ["\\"] = "\\", ["/"] = "/", b = "\b", f = "\f", n = "\n", r = "\r", t = "\t",
}

local function bad(message, at) error({ message = message .. " at character " .. at }, 0) end

local function utf8(code)
  if code < 0x80 then return string.char(code) end
  local tail = {}
  local first = 0x40 -- what still fits in the first byte
  while code >= first do
    table.insert(tail, 1, string.char(0x80 + code % 0x40))
    code = math.floor(code / 0x40)
    first = first / 2
  end
  return string.char(0x100 - first * 2 + code) .. table.concat(tail)
end

local function hex(s, at)
  local digits = s:match("^%x%x%x%x", at)
  if not digits then bad("expected four hex digits", at) end
  return tonumber(digits, 16)
end

-- `at` is just after the opening quote. Every reader returns the value and the
-- position after it.
local function readString(s, at)
  local out = {}
  while true do
    local stop = s:find('[%c"\\]', at)
    if not stop then bad("this text never ends", at) end
    out[#out + 1] = s:sub(at, stop - 1)
    local c = s:sub(stop, stop)
    if c == '"' then return table.concat(out), stop + 1 end
    if c ~= "\\" then bad("a control character must be escaped", stop) end
    local e = s:sub(stop + 1, stop + 1)
    at = stop + 2
    if e == "u" then
      local code = hex(s, at)
      at = at + 4
      -- Characters above 0xFFFF are written as two halves.
      if code >= 0xD800 and code < 0xDC00 and s:sub(at, at + 1) == "\\u" then
        local low = hex(s, at + 2)
        if low >= 0xDC00 and low < 0xE000 then
          code = 0x10000 + (code - 0xD800) * 0x400 + low - 0xDC00
          at = at + 6
        end
      end
      if code >= 0xD800 and code < 0xE000 then code = 0xFFFD end
      out[#out + 1] = utf8(code)
    elseif UNESCAPES[e] then
      out[#out + 1] = UNESCAPES[e]
    else
      bad("there is no escape like this", stop)
    end
  end
end

local function readNumber(s, at)
  local text = s:match("^-?%d+%.?%d*[eE]?[+-]?%d*", at)
  local whole = text and text:match("^-?(%d+)")
  local valid = text and tonumber(text) and not whole:match("^0%d") and not text:match("%.$") and not text:match("%.[eE]")
  if not valid then bad("expected a value", at) end
  return tonumber(text), at + #text
end

local readValue

local function skip(s, at) return s:find("[^ \t\r\n]", at) or #s + 1 end

-- Read entries up to `close`, separated by commas.
local function entries(s, at, close, read)
  at = skip(s, at)
  if s:sub(at, at) == close then return at + 1 end
  while true do
    at = skip(s, read(at))
    local c = s:sub(at, at)
    if c == close then return at + 1 end
    if c ~= "," then bad("expected `,` or `" .. close .. "`", at) end
    at = skip(s, at + 1)
  end
end

local LITERALS = { t = { "true", true }, f = { "false", false }, n = { "null", NULL } }

function readValue(s, at, depth)
  at = skip(s, at)
  if depth > MAX_DEPTH then bad("this is nested too deeply", at) end
  local c = s:sub(at, at)
  if c == '"' then return readString(s, at + 1) end
  if c == "[" then
    local out = {}
    return out, entries(s, at + 1, "]", function(i)
      out[#out + 1], i = readValue(s, i, depth + 1)
      return i
    end)
  end
  if c == "{" then
    local out = {}
    return out, entries(s, at + 1, "}", function(i)
      if s:sub(i, i) ~= '"' then bad("expected a name in quotes", i) end
      local key, value
      key, i = readString(s, i + 1)
      i = skip(s, i)
      if s:sub(i, i) ~= ":" then bad("expected `:`", i) end
      value, i = readValue(s, i + 1, depth + 1)
      if value == NULL then value = nil end
      out[key] = value
      return i
    end)
  end
  local literal = LITERALS[c]
  if literal and s:sub(at, at + #literal[1] - 1) == literal[1] then return literal[2], at + #literal[1] end
  return readNumber(s, at)
end

function json.decode(text)
  local ok, value, at = pcall(readValue, text, 1, 0)
  if ok and skip(text, at) <= #text then
    ok, value = false, { message = "expected nothing more at character " .. skip(text, at) }
  end
  if ok then
    if value == NULL then return nil end
    return value
  end
  if type(value) ~= "table" then error(value, 0) end
  return Effect.run(Effect.fail({ _tag = "luajoon.json/JsonError", message = value.message, problems = { { path = "", message = value.message } } }))
end

-- Checking what was decoded ------------------------------------------------------------

local function only(kind)
  return function(value)
    if type(value) == kind then return value end
    return nil
  end
end

---@return integer?
function json.asInteger(value)
  if type(value) ~= "number" or integer.problem(value) then return nil end
  return integer.exact(value)
end

json.asString, json.asNumber, json.asBoolean = only("string"), only("number"), only("boolean")

-- An empty table may be either.
function json.asList(value)
  if type(value) ~= "table" or value == NULL or (#value == 0 and next(value) ~= nil) then return nil end
  return value
end

function json.asMap(value)
  if type(value) ~= "table" or value == NULL or #value > 0 then return nil end
  return value
end

return json
