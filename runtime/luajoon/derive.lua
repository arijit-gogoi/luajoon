-- What records get from `derives Json` and `derives Row`. The compiler describes
-- each field as `{ name, type, nameOutside }`, the last only if it differs. A type is "string", "number", "boolean",
-- "unknown", or a table with `optional`, `list`, `map` or `record`.

local Effect = require("luajoon.effect")
local json = require("luajoon.json")

local derive = {}

---Fields by record. Records can contain each other.
local described = setmetatable({}, { __mode = "k" })

local WANTED = { list = "a list", map = "an object", record = "an object" }

local function describe(value)
  if value == nil or value == json.NULL then return "null" end
  if type(value) ~= "table" then return "a " .. type(value) end
  if next(value) == nil then return "an empty object or list" end
  return json.asList(value) and "a list" or "an object"
end

local function mismatch(value, path, wanted)
  local where = path == "" and "this" or "`" .. path .. "`"
  error({ problem = where .. " must be " .. wanted .. ", but is " .. describe(value) }, 0)
end

local function join(path, name) return path == "" and name or path .. "." .. name end

---Check a decoded value, and copy the parts that the type has.
local function read(kind, value, path)
  if kind == "unknown" then return value end
  if type(kind) == "string" then
    if type(value) ~= kind then mismatch(value, path, "a " .. kind) end
    return value
  end
  if kind.optional then
    if value == nil or value == json.NULL then return nil end
    return read(kind.optional, value, path)
  end
  local out = {}
  if kind.list then
    local list = json.asList(value) or mismatch(value, path, WANTED.list)
    for i, item in ipairs(list) do out[i] = read(kind.list, item, path .. "[" .. i .. "]") end
    return out
  end
  local map = json.asMap(value) or mismatch(value, path, WANTED.map)
  if kind.map then
    for name, item in pairs(map) do out[name] = read(kind.map, item, join(path, name)) end
    return out
  end
  for _, field in ipairs(described[kind.record]) do
    local name = field[3] or field[1]
    local item = map[name]
    if item == nil and field[2] ~= "unknown" and not (type(field[2]) == "table" and field[2].optional) then
      error({ problem = "`" .. join(path, name) .. "` is missing" }, 0)
    end
    out[field[1]] = read(field[2], item, join(path, name))
  end
  return out
end

---Unlike `json.encode`, this knows an empty map from an empty list.
local function write(kind, value)
  if type(kind) == "string" then return json.encode(value) end
  if kind.optional then return value == nil and "null" or write(kind.optional, value) end
  local out = {}
  if kind.list then
    for i, item in ipairs(value) do out[i] = write(kind.list, item) end
    return "[" .. table.concat(out, ",") .. "]"
  end
  if kind.map then
    local names = {}
    for name in pairs(value) do names[#names + 1] = name end
    table.sort(names)
    for i, name in ipairs(names) do out[i] = json.encode(name) .. ":" .. write(kind.map, value[name]) end
  else
    for _, field in ipairs(described[kind.record]) do
      local item = value[field[1]]
      if item ~= nil then out[#out + 1] = json.encode(field[3] or field[1]) .. ":" .. write(field[2], item) end
    end
  end
  return "{" .. table.concat(out, ",") .. "}"
end

---Run `body`, and turn the problem it finds into a failure.
local function checked(tag, body, ...)
  local ok, value = pcall(body, ...)
  if ok then return value end
  if type(value) ~= "table" or not value.problem then error(value, 0) end
  return Effect.run(Effect.fail({ _tag = tag, message = value.problem }))
end

local function readRow(record, row)
  local out = {}
  for _, field in ipairs(described[record]) do
    local name, kind = field[3] or field[1], field[2]
    local value = row[name]
    local optional = type(kind) == "table" and kind.optional
    if optional then kind = optional end
    if kind == "boolean" and type(value) == "number" then value = value ~= 0 end
    if value == nil and not optional and kind ~= "unknown" then
      error({ problem = "the row has no `" .. name .. "`, or it is null" }, 0)
    end
    if value ~= nil then out[field[1]] = read(kind, value, name) end
  end
  return out
end

---@param record table where to put the members
---@param fields table[]
function derive.define(record, fields)
  described[record] = fields
  local one = { record = record }
  local many = { list = one }
  function record.fromJson(text)
    return checked("luajoon.json/JsonError", read, one, json.decode(text), "")
  end
  function record.listFromJson(text)
    return checked("luajoon.json/JsonError", read, many, json.decode(text), "")
  end
  function record.toJson(value) return write(one, value) end
  function record.fromRow(row) return checked("luajoon.sqlite/SqliteError", readRow, record, row) end
end

return derive
