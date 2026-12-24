-- What records get from `derives`. The compiler describes each field as
-- `{ name, type, nameOutside }`, the last only if it differs. A type is "string",
-- "number", "boolean", "unknown", "secret", or a table with `optional`, `list`, `map` or
-- `record`. `{ choice = { "a", "b" } }` allows some texts, `{ map = type, keys =
-- { "a", "b" } }` some names, and `{ union = { { "page", Page } }, tag = "kind" }`
-- the records that have such a text in that field.

local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local json = require("luajoon.json")
local secret = require("luajoon.secret")

local derive = {}

---Fields by record. Records can contain each other.
local described = setmetatable({}, { __mode = "k" })

local WANTED = { list = "a list", map = "an object", record = "an object", union = "an object" }

---What a type that isn't optional is called in a `Field`.
local function nameOf(kind)
  if type(kind) == "string" then return kind end
  -- `keys` and `tag` only add to one of these.
  for _, name in ipairs({ "list", "map", "record", "choice", "union" }) do
    if kind[name] then return name end
  end
end

local function oneOf(texts)
  local out = {}
  for i, text in ipairs(texts) do out[i] = json.encode(text) end
  return #out == 1 and out[1] or "one of " .. table.concat(out, ", ")
end

local function contains(texts, text)
  for _, other in ipairs(texts) do
    if text == other then return true end
  end
  return false
end

local function describe(value, wanted)
  if value == nil or value == json.NULL then return "null" end
  if wanted and type(value) == "string" then return #value <= 40 and json.encode(value) or "another text" end
  if type(value) ~= "table" then return "a " .. type(value) end
  if next(value) == nil then return "an empty object or list" end
  return json.asList(value) and "a list" or "an object"
end

---`texts` is set instead of `wanted` where only these are allowed.
local function mismatch(value, path, wanted, texts)
  local where = path == "" and "this" or "`" .. path .. "`"
  wanted = wanted or oneOf(texts)
  error({ problem = where .. " must be " .. wanted .. ", but is " .. describe(value, texts) }, 0)
end

local function checkName(kind, name, path)
  if kind.keys and not contains(kind.keys, name) then
    local where = path == "" and "this" or "`" .. path .. "`"
    error({ problem = where .. " can't have the name " .. json.encode(name) .. ", only " .. oneOf(kind.keys) }, 0)
  end
end

local function missing(path) error({ problem = "`" .. path .. "` is missing" }, 0) end

local function join(path, name) return path == "" and name or path .. "." .. name end

---What a field is called outside the program.
local function outside(record, name)
  for _, field in ipairs(described[record]) do
    if field[1] == name then return field[3] or name end
  end
end

---Which record of a union this is. In JSON, each may call the field differently.
local function pick(kind, value, path, inJson)
  local texts, found, where = {}, nil, nil
  for i, case in ipairs(kind.union) do
    local name = inJson and outside(case[2], kind.tag) or kind.tag
    if value[name] == case[1] then return case[2] end
    texts[i] = case[1]
    if found == nil and value[name] ~= nil then found, where = value[name], name end
    where = where or name
  end
  if found == nil then missing(join(path, where)) end
  mismatch(found, join(path, where), nil, texts)
end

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
  if kind.choice then
    if not contains(kind.choice, value) then mismatch(value, path, nil, kind.choice) end
    return value
  end
  local out = {}
  if kind.list then
    local list = json.asList(value) or mismatch(value, path, WANTED.list)
    for i, item in ipairs(list) do out[i] = read(kind.list, item, path .. "[" .. i .. "]") end
    return out
  end
  local map = json.asMap(value) or mismatch(value, path, WANTED.map)
  if kind.map then
    for name, item in pairs(map) do
      checkName(kind, name, path)
      out[name] = read(kind.map, item, join(path, name))
    end
    return out
  end
  local record = kind.record or pick(kind, map, path, true)
  for _, field in ipairs(described[record]) do
    local name = field[3] or field[1]
    local item = map[name]
    if item == nil and field[2] ~= "unknown" and not (type(field[2]) == "table" and field[2].optional) then
      missing(join(path, name))
    end
    out[field[1]] = read(field[2], item, join(path, name))
  end
  return out
end

---Unlike `json.encode`, this knows an empty map from an empty list.
local function write(kind, value)
  if type(kind) == "string" then return json.encode(value) end
  if kind.optional then return value == nil and "null" or write(kind.optional, value) end
  if kind.choice then return json.encode(value) end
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
    for _, field in ipairs(described[kind.record or pick(kind, value, "")]) do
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

local function addJson(target, one)
  local many = { list = one }
  function target.fromJson(text)
    return checked("luajoon.json/JsonError", read, one, json.decode(text), "")
  end
  function target.listFromJson(text)
    return checked("luajoon.json/JsonError", read, many, json.decode(text), "")
  end
  function target.toJson(value) return write(one, value) end
end

---@param record table where to put the members
---@param fields table[]
function derive.define(record, fields)
  described[record] = fields
  addJson(record, { record = record })
  function record.fromRow(row) return checked("luajoon.sqlite/SqliteError", readRow, record, row) end
end

---@param union table where to put the members
---@param kind table with `union` and `tag`
function derive.union(union, kind) addJson(union, kind) end

-- Functions of the program that records derive ----------------------------------

---Check a value that a program made, without copying it.
local function check(kind, value, path)
  if kind == "unknown" then return end
  if kind == "secret" then
    if not secret.is(value) then mismatch(value, path, "a secret") end
    return
  end
  if type(kind) == "string" then
    if type(value) ~= kind then mismatch(value, path, "a " .. kind) end
    return
  end
  if kind.optional then
    if value ~= nil then check(kind.optional, value, path) end
    return
  end
  if kind.choice then
    if not contains(kind.choice, value) then mismatch(value, path, nil, kind.choice) end
    return
  end
  if type(value) ~= "table" then mismatch(value, path, WANTED[nameOf(kind)]) end
  if kind.list then
    for i, item in ipairs(value) do check(kind.list, item, path .. "[" .. i .. "]") end
  elseif kind.map then
    for name, item in pairs(value) do
      checkName(kind, name, path)
      check(kind.map, item, join(path, name))
    end
  else
    for _, field in ipairs(described[kind.record or pick(kind, value, path)]) do check(field[2], value[field[1]], join(path, field[1])) end
  end
end

local function fieldsOf(record, options, noteOption)
  local out = {}
  for i, f in ipairs(described[record]) do
    local own = options[f[1]] or {}
    local function describeKind(kind)
      local optional = type(kind) == "table" and kind.optional
      kind = optional or kind
      return {
        name = f[1],
        outside = f[3] or f[1],
        optional = optional and true or false,
        kind = nameOf(kind),
        item = type(kind) == "table" and (kind.list or kind.map) and describeKind(kind.list or kind.map) or nil,
        choices = type(kind) == "table" and kind.choice or {},
        tag = type(kind) == "table" and kind.tag or nil,
        cases = function()
          local cases = {}
          for _, case in ipairs(type(kind) == "table" and kind.union or {}) do
            cases[case[1]] = fieldsOf(case[2], {}, noteOption)
          end
          return cases
        end,
        fields = function() return type(kind) == "table" and kind.record and fieldsOf(kind.record, {}, noteOption) or {} end,
        option = function(name)
          noteOption(f[1], name)
          return own[name]
        end,
      }
    end
    out[i] = describeKind(f[2])
  end
  return out
end

local function shapeOf(record, tag, options)
  local kinds = {}
  for _, field in ipairs(described[record]) do kinds[field[1]] = field[2] end
  return {
    name = tag:match("[^/]*$"),
    fields = fieldsOf(record, options, function(field, name)
      if derive.onOption then derive.onOption(tag, field, name) end
    end),
    get = function(value, name) return value[name] end,
    make = function(values)
      local out = {}
      for _, field in ipairs(described[record]) do
        local name = field[1]
        local ok, problem = pcall(check, field[2], values[name], name)
        if not ok then
          if type(problem) ~= "table" or not problem.problem then error(problem, 0) end
          Effect.run(Effect.fail({ _tag = "luajoon.derive/ShapeError", field = name, message = problem.problem }))
        end
        out[name] = values[name]
      end
      return out
    end,
  }
end

---Add what one of the program's functions gives. The compiler sets `onOption`
---and `onFailure` when it does this to check a program.
---@param record table where to put the members
---@param tag string the record's name, such as `users/Signup`
---@param name string what the function is called
---@param options table<string, table>
---@param give fun(shape: table): table
function derive.with(record, tag, name, options, give)
  local exit = Effect.runSyncExit(Effect.gen(function() return give(shapeOf(record, tag, options)) end))
  if exit._op == "Success" then
    for key, member in pairs(exit.value) do record[key] = member end
  elseif derive.onFailure then
    derive.onFailure(tag, name, exit.cause)
  else
    error(Cause.pretty(exit.cause), 0)
  end
end

return derive
