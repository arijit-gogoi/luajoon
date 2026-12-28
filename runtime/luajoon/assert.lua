-- What a failed `assert` says: the code that isn't true, and what its values were.

local secret = require("luajoon.secret")

local assert = {}

---Longer values are cut.
local MAX_LENGTH, MAX_DEPTH, MAX_ITEMS = 2000, 6, 100

local ESCAPES = { ['"'] = '\\"', ["\\"] = "\\\\", ["\n"] = "\\n", ["\r"] = "\\r", ["\t"] = "\\t" }

local function quote(text)
  text = text:gsub('[%c"\\]', function(c) return ESCAPES[c] or ("\\%03d"):format(c:byte()) end)
  return '"' .. text .. '"'
end

local function isName(key) return type(key) == "string" and key:find("^[%a_][%w_]*$") ~= nil end

local show

local function showTable(value, depth, around)
  if around[value] then return "{ itself }" end
  if depth >= MAX_DEPTH then return "{ ... }" end
  around[value] = true
  -- A case of an enum, or an error, whose name follows its module.
  local tag = value._tag
  tag = type(tag) == "string" and tag:match("[%w_]+$") or nil
  local parts, count = {}, #value
  for i = 1, math.min(count, MAX_ITEMS) do parts[i] = show(value[i], depth + 1, around) end
  local keys = {}
  for key in pairs(value) do
    local inList = type(key) == "number" and key >= 1 and key <= count and key % 1 == 0
    if not inList and not (tag and key == "_tag") then keys[#keys + 1] = key end
  end
  table.sort(keys, function(a, b)
    if type(a) == type(b) and (type(a) == "number" or type(a) == "string") then return a < b end
    return type(a) < type(b)
  end)
  for _, key in ipairs(keys) do
    if #parts > MAX_ITEMS then break end
    local name = isName(key) and key or "[" .. show(key, depth + 1, around) .. "]"
    parts[#parts + 1] = name .. " = " .. show(value[key], depth + 1, around)
  end
  if #parts > MAX_ITEMS or count > MAX_ITEMS then parts[#parts + 1] = "..." end
  around[value] = nil
  local inside = #parts == 0 and (tag and "" or "{}") or "{ " .. table.concat(parts, ", ") .. " }"
  return tag and (inside == "" and tag or tag .. " " .. inside) or inside
end

function show(value, depth, around)
  if type(value) == "string" then return quote(value) end
  if type(value) ~= "table" then return tostring(value) end
  local meta = getmetatable(value)
  -- Such as dates, and secrets, which don't show what they hold.
  if type(meta) == "table" and meta.__tostring then return tostring(value) end
  return showTable(value, depth, around)
end

---Any value on one line, much as the program would write it.
---@return string
function assert.show(value)
  -- What has to stay hidden must be found before quotes and cuts change it.
  if type(value) == "string" then value = secret.hide(value) end
  local text = show(value, 0, {})
  if #text <= MAX_LENGTH then return text end
  -- Not in the middle of a character.
  local cut = MAX_LENGTH
  while cut > 0 and (text:byte(cut + 1) or 0) >= 128 and text:byte(cut + 1) < 192 do cut = cut - 1 end
  return text:sub(1, cut) .. ("... (%d characters)"):format(#text)
end

local function linesOf(text)
  local out = {}
  for line in (text .. "\n"):gmatch("(.-)\n") do out[#out + 1] = line end
  return out
end

---For two texts with several lines: the first that differs.
local function firstDifference(a, b)
  local left, right = linesOf(secret.hide(a)), linesOf(secret.hide(b))
  local at = 1
  while left[at] == right[at] and left[at] do at = at + 1 end
  local function line(all) return all[at] and quote(all[at]) or "nothing more" end
  return ("line %d is the first that differs:"):format(at), "  left: " .. line(left), "  right: " .. line(right)
end

---The code, or what the program says about it.
local function opening(code, message)
  if type(message) == "string" then return ("%s: this isn't true: %s"):format(message, code) end
  return "this isn't true: " .. code
end

---@param code string
---@param message string?
---@return string
function assert.failed(code, message, ...)
  local lines = { opening(code, message) }
  for i = 1, select("#", ...) do lines[#lines + 1] = "  " .. (select(i, ...)) end
  return table.concat(lines, "\n")
end

---What to say when `a op b` isn't true.
function assert.compared(op, code, a, b, message)
  if op == "~=" then return assert.failed(code, message, "both: " .. assert.show(a)) end
  if op == "==" and type(a) == "string" and type(b) == "string" and (a:find("\n") or b:find("\n")) then
    return assert.failed(code, message, firstDifference(a, b))
  end
  local left, right = assert.show(a), assert.show(b)
  local note
  if op == "==" and left == right then
    note = type(a) == "table" and "they hold the same, but are two tables, and `==` asks whether it is one"
      or type(a) == "number" and ("they differ by %g"):format(a - b)
      or nil
  end
  if note then return assert.failed(code, message, "left: " .. left, "right: " .. right, note) end
  return assert.failed(code, message, "left: " .. left, "right: " .. right)
end

return assert
