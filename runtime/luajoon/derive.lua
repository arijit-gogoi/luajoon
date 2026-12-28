-- What records get from `derives`. The compiler describes each field as
-- `{ name, type, nameOutside, rules = { ... } }`, with the last two only if there are
-- any. rules.lua explains the rules. A type is "string",
-- "number", "integer", "boolean", "unknown", "secret", or a table with `optional`, `list`, `map` or
-- `record`. `{ choice = { "a", "b" } }` allows some texts, `{ map = type, keys =
-- { "a", "b" } }` some names, and `{ union = { { "page", Page } }, tag = "kind" }`
-- the cases of an enum, which have such a text in that field. The description of each case
-- starts with that field: `{ "kind", { choice = { "page" } }, tag = true }`.
--
-- "date" and "time" are what time.lua makes, from text. "seconds" and "milliseconds" are
-- times that are numbers outside. `{ text = Money, name = "Money" }` is a record that has
-- its own `fromText` and `toText`.
--
-- Only `as` has these: `{ fields = { ... } }` is a record that derives nothing, `names`
-- says what the names of a map are if not strings, and a number stands for the type in
-- that place of the module's list, so that records can contain each other. `json(200, value)`
-- has them too, and in a function with type parameters `{ shape = 1 }`, the first type that
-- its caller tells it. `{ within = type, shapes = ... }` says what these are.

local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local integer = require("luajoon.integer")
local json = require("luajoon.json")
local rules = require("luajoon.rules")
local secret = require("luajoon.secret")
local time = require("luajoon.time")

local derive = {}

---Fields by record. Records can contain each other.
local described = setmetatable({}, { __mode = "k" })
---What records and unions are called, such as `users/Signup`. For a union, by its type.
local tags = setmetatable({}, { __mode = "k" })

---What times are called in a `Field`, whatever they are outside.
local UNITS = { seconds = "time", milliseconds = "time" }

local WANTED_TEXT = {
  number = "a number",
  integer = "a whole number",
  boolean = "true or false",
  date = 'a date such as "2026-12-24"',
  time = 'a time with its zone, such as "2026-12-24T21:31:52Z"',
  seconds = "a time in seconds since 1970",
  milliseconds = "a time in milliseconds since 1970",
}

local WANTED = { list = "a list", map = "an object", record = "an object", union = "an object", fields = "an object" }

---What a type that isn't optional is called in a `Field`.
local function nameOf(kind)
  if type(kind) == "string" then return UNITS[kind] or kind end
  -- `keys` and `tag` only add to one of these.
  for _, name in ipairs({ "text", "list", "map", "record", "choice", "union", "fields" }) do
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

-- Finding problems ---------------------------------------------------------------

-- Reading goes on after a mistake, so that whoever sent the data sees all of them.
-- Every function here takes `found`, a list of `{ path, message }`, and adds to it.

---Data can be made of nothing but mistakes, so stop looking at some point.
local MAX_PROBLEMS = 100
---How many of them a message has. The rest are in `problems`.
local MAX_SHOWN = 10

local function add(found, path, message)
  if #found < MAX_PROBLEMS then found[#found + 1] = { path = path, message = message } end
end

local function isFull(found) return #found >= MAX_PROBLEMS end

---All problems in a sentence.
local function sentence(found)
  local out = {}
  for i = 1, math.min(#found, MAX_SHOWN) do
    local problem = found[i]
    out[i] = (problem.path == "" and "this" or "`" .. problem.path .. "`") .. " " .. problem.message
  end
  return table.concat(out, "; ") .. (#found > MAX_SHOWN and "; and more" or "")
end

---`texts` is set instead of `wanted` where only these are allowed.
local function mismatch(found, value, path, wanted, texts)
  add(found, path, "must be " .. (wanted or oneOf(texts)) .. ", but is " .. describe(value, texts))
end

---Say what is wrong with a value that should be an `integer`, and whether something is.
local function notInteger(found, value, path)
  if type(value) ~= "number" then
    mismatch(found, value, path, WANTED_TEXT.integer)
    return true
  end
  local problem = integer.problem(value)
  if problem then add(found, path, problem .. ", but is " .. rules.show(value)) end
  return problem ~= nil
end

local function checkName(found, kind, name, path)
  if not kind.keys or contains(kind.keys, name) then return end
  add(found, path, "can't have the name " .. json.encode(name) .. ", only " .. oneOf(kind.keys))
end

local function join(path, name) return path == "" and name or path .. "." .. name end

---Lua gives the entries of a map in any order, but a message shouldn't change.
local function sortFrom(found, first)
  if #found <= first then return end
  local new = {}
  for i = first, #found do new[#new + 1] = found[i] end
  table.sort(new, function(a, b)
    if a.path ~= b.path then return a.path < b.path end
    return a.message < b.message
  end)
  for i, problem in ipairs(new) do found[first + i - 1] = problem end
end

---Compare a value of the right type with the rules of its field.
local function obey(found, field, value, path)
  if value == nil then return end
  local broken = field.rules and rules.broken(field.rules, value)
  if not broken and field.check then
    local answer = field.check(value)
    if answer == false then
      broken = "doesn't pass `" .. field.checkName .. "`"
    elseif type(answer) == "string" then
      broken = answer
    end
  end
  if broken then add(found, path, broken) end
end

---Which case of a union this is.
local function pick(found, kind, value, path)
  local texts, text = {}, value[kind.tag]
  for i, case in ipairs(kind.union) do
    if text == case[1] then return case[2] end
    texts[i] = case[1]
  end
  if text == nil or text == json.NULL then return add(found, join(path, kind.tag), "is missing") end
  mismatch(found, text, join(path, kind.tag), nil, texts)
end

---A date or time from its form outside, or from one that has been read already.
local function readTime(kind, value, loose)
  if time.kind(value) == nameOf(kind) then return value end
  if UNITS[kind] then return type(value) == "number" and time.fromNumber(value, kind) or nil end
  if type(value) ~= "string" then return nil end
  if kind == "date" then return time.parseDate(value) end
  return time.parseTime(value, loose)
end

local check

---Check a decoded value, and copy the parts that the type has.
local function read(found, kind, value, path)
  if kind == "unknown" then return value end
  if kind == "date" or kind == "time" or UNITS[kind] then
    local out = readTime(kind, value)
    if not out then mismatch(found, value, path, WANTED_TEXT[kind], {}) end
    return out
  end
  if kind == "integer" then
    if notInteger(found, value, path) then return nil end
    return integer.exact(value)
  end
  if type(kind) == "string" then
    if type(value) ~= kind then return mismatch(found, value, path, "a " .. kind) end
    return value
  end
  if kind.optional then
    if value == nil or value == json.NULL then return nil end
    return read(found, kind.optional, value, path)
  end
  if kind.text then
    if type(value) ~= "string" then return mismatch(found, value, path, "text") end
    local out = kind.text.fromText(value)
    -- The text itself isn't shown, because it may be a password.
    if out == nil then return add(found, path, "must be a valid " .. kind.name) end
    check(found, kind, out, path)
    return out
  end
  if kind.choice then
    if not contains(kind.choice, value) then return mismatch(found, value, path, nil, kind.choice) end
    return value
  end
  local out = {}
  if kind.list then
    local list = json.asList(value)
    if not list then return mismatch(found, value, path, WANTED.list) end
    for i, item in ipairs(list) do
      if isFull(found) then break end
      out[i] = read(found, kind.list, item, path .. "[" .. i .. "]")
    end
    return out
  end
  local map = json.asMap(value)
  if not map then return mismatch(found, value, path, WANTED.map) end
  if kind.map then
    local first = #found + 1
    for name, item in pairs(map) do
      if isFull(found) then break end
      checkName(found, kind, name, path)
      out[name] = read(found, kind.map, item, join(path, name))
    end
    sortFrom(found, first)
    return out
  end
  local record = kind.record or pick(found, kind, map, path)
  if not record then return nil end
  for _, field in ipairs(described[record]) do
    local name = field[3] or field[1]
    local item, at, before = map[name], join(path, name), #found
    if item == nil and field[2] ~= "unknown" and not (type(field[2]) == "table" and field[2].optional) then
      add(found, at, "is missing")
    else
      item = read(found, field[2], item, at)
      out[field[1]] = item
      if #found == before then obey(found, field, item, at) end
    end
  end
  return out
end

---Unlike `json.encode`, this knows an empty map from an empty list. `shapes` has the types
---that stand behind `{ shape = 1 }`.
local function write(kind, value, shapes)
  if type(kind) == "table" and kind.shape then
    kind, shapes = shapes and shapes[kind.shape] or "unknown", nil
  end
  if type(kind) == "table" and kind.within then kind, shapes = kind.within, kind.shapes end
  if type(kind) == "table" and kind.shape then return write(kind, value, shapes) end
  if value == nil or value == json.NULL then return "null" end
  if UNITS[kind] then return json.encode(time.toNumber(value, kind)) end
  if type(kind) == "string" then return json.encode(value) end
  if kind.optional then return write(kind.optional, value, shapes) end
  if kind.text then return json.encode(kind.text.toText(value)) end
  if kind.choice then return json.encode(value) end
  local out, meta = {}, getmetatable(value)
  if kind.list then
    local items = meta and json.lists[meta]
    for i, item in ipairs(items and items(value) or value) do out[i] = write(kind.list, item, shapes) end
    return "[" .. table.concat(out, ",") .. "]"
  end
  if kind.map then
    if meta and json.objects[meta] then
      for name, item in json.objects[meta](value) do
        out[#out + 1] = json.encode(tostring(name)) .. ":" .. write(kind.map, item, shapes)
      end
      return "{" .. table.concat(out, ",") .. "}"
    end
    local names = {}
    for name in pairs(value) do names[#names + 1] = name end
    table.sort(names, function(a, b) return tostring(a) < tostring(b) end)
    for i, name in ipairs(names) do
      out[i] = json.encode(tostring(name)) .. ":" .. write(kind.map, value[name], shapes)
    end
    return "{" .. table.concat(out, ",") .. "}"
  end
  local record = kind
  if kind.union then record = pick({}, kind, value, "") end
  local fields = described[record] or described[record.record] or record.fields
  if not fields then return write(record, value, shapes) end
  for _, field in ipairs(fields) do
    local item = value[field[1]]
    if item ~= nil then
      out[#out + 1] = json.encode(field[3] or field[1]) .. ":" .. write(field[2], item, shapes)
    end
  end
  return "{" .. table.concat(out, ",") .. "}"
end

---What the next function is told. It takes that as soon as it runs, so nothing comes between.
local told

---A function that needs to know the types behind its parameters, with those of one use.
---@param f function
---@param shapes table[] what the compiler describes
function derive.shaped(f, shapes)
  return function(...)
    told = shapes
    return f(...)
  end
end

---What this call was told, or nil.
---@return table[]?
function derive.shapes()
  local shapes = told
  told = nil
  return shapes
end

---@param value any
---@param shapes table[]? what `json` was told: only the type of the value
---@return string
function derive.toJson(value, shapes)
  if not shapes then return json.encode(value) end
  return write(shapes[1], value)
end

---Fail if there are problems.
local function finish(found, tag, value)
  if #found == 0 then return value end
  return Effect.run(Effect.fail({ _tag = tag, message = sentence(found), problems = found }))
end

local function readRow(record, row)
  local out, found = {}, {}
  for _, field in ipairs(described[record]) do
    local name, kind, before = field[3] or field[1], field[2], #found
    local value = row[name]
    local optional = type(kind) == "table" and kind.optional
    if optional then kind = optional end
    if kind == "boolean" and type(value) == "number" then value = value ~= 0 end
    if kind == "time" then value = readTime(kind, value, true) or value end
    -- A query for one case may leave out what it is.
    if value == nil and field.tag then value = kind.choice[1] end
    if value == nil and not optional and kind ~= "unknown" then
      add(found, name, "is null, or not in the row")
    end
    if value ~= nil then
      value = read(found, kind, value, name)
      out[field[1]] = value
      if #found == before then obey(found, field, value, name) end
    end
  end
  return finish(found, "luajoon.sqlite/SqliteError", out)
end

---Check a value that a program made, without copying it.
function check(found, kind, value, path)
  if kind == "unknown" then return end
  if kind == "secret" then
    -- Say nothing about what it is, in case it is the text of one.
    if not secret.is(value) then add(found, path, "must be a secret") end
    return
  end
  if kind == "date" or kind == "time" or UNITS[kind] then
    if time.kind(value) ~= nameOf(kind) then mismatch(found, value, path, "a " .. nameOf(kind)) end
    return
  end
  if kind == "integer" then
    notInteger(found, value, path)
    return
  end
  if type(kind) == "string" then
    if type(value) ~= kind then mismatch(found, value, path, "a " .. kind) end
    return
  end
  if kind.text then kind = { record = kind.text } end
  if kind.optional then
    if value ~= nil then check(found, kind.optional, value, path) end
    return
  end
  if kind.choice then
    if not contains(kind.choice, value) then mismatch(found, value, path, nil, kind.choice) end
    return
  end
  if type(value) ~= "table" then return mismatch(found, value, path, WANTED[nameOf(kind)]) end
  if kind.list then
    for i, item in ipairs(value) do
      if isFull(found) then break end
      check(found, kind.list, item, path .. "[" .. i .. "]")
    end
  elseif kind.map then
    local first = #found + 1
    for name, item in pairs(value) do
      if isFull(found) then break end
      checkName(found, kind, name, path)
      check(found, kind.map, item, join(path, name))
    end
    sortFrom(found, first)
  else
    for _, field in ipairs(described[kind.record or pick(found, kind, value, path)] or {}) do
      local at, before = join(path, field[1]), #found
      check(found, field[2], value[field[1]], at)
      if #found == before then obey(found, field, value[field[1]], at) end
    end
  end
end

local function addJson(target, one)
  local many = { list = one }
  function target.fromJson(text)
    local found = {}
    return finish(found, "luajoon.json/JsonError", read(found, one, json.decode(text), ""))
  end
  function target.listFromJson(text)
    local found = {}
    return finish(found, "luajoon.json/JsonError", read(found, many, json.decode(text), ""))
  end
  function target.jsonSchema() return require("luajoon.schema").text(one, described, tags) end
  function target.toJson(value) return write(one, value) end
  function target.problems(value)
    local found = {}
    check(found, one, value, "")
    return found
  end
end

---@param record table where to put the members
---@param fields table[]
---@param tag string such as `users/Signup`
function derive.define(record, fields, tag)
  described[record], tags[record] = fields, tag
  local kind = { record = record }
  tags[kind] = tag
  addJson(record, kind)
  function record.fromRow(row) return readRow(record, row) end
end

---Let a function of the program check a field after its rules.
---@param record table
---@param name string the field
---@param checkName string what the function is called
---@param body fun(value: any): boolean|string|nil
function derive.check(record, name, checkName, body)
  for _, field in ipairs(described[record]) do
    if field[1] == name then field.check, field.checkName = body, checkName end
  end
end

---The description of a field, for samples.lua.
---@param record table
---@param name string
---@return table?
function derive.field(record, name)
  for _, field in ipairs(described[record] or {}) do
    if field[1] == name then return field end
  end
end

---What a value of the right type breaks of a field's rules, or nil.
---@param field table
---@return string?
function derive.broken(field, value)
  local found = {}
  obey(found, field, value, "")
  return found[1] and found[1].message
end

---Turn columns of rows into what the program has for them. `columns` has the names of the
---booleans, which SQLite keeps as 1 and 0, and the types of others by their names.
---@param rows table[]
---@param columns table
---@param problem string? the error for a value that doesn't fit, unless it is SQLite's
function derive.columns(rows, columns, problem)
  local found = {}
  for name, kind in pairs(columns) do
    if type(name) == "number" then name, kind = kind, "boolean" end
    for _, row in ipairs(rows) do
      local value = row[name]
      if value ~= nil then
        if kind == "boolean" then
          row[name] = value ~= 0
        else
          if kind == "time" then value = readTime(kind, value, true) or value end
          row[name] = read(found, kind, value, name)
        end
      end
    end
  end
  return finish(found, problem or "luajoon.sqlite/SqliteError", rows)
end

---@param union table where to put the members
---@param kind table with `union` and `tag`
---@param tag string such as `links/Link`
function derive.union(union, kind, tag)
  tags[kind] = tag
  addJson(union, kind)
  function union.fromRow(row)
    local found = {}
    local record = kind.record or pick(found, kind, row, "")
    if not record then return finish(found, "luajoon.sqlite/SqliteError") end
    return readRow(record, row)
  end
end

-- Functions of the program that records derive ----------------------------------

---A value from what a person or the environment gives, or nil if it doesn't fit.
local function fromText(kind, text)
  if kind == "string" then return text end
  if kind == "integer" then return integer.read(text) end
  if kind == "number" or UNITS[kind] then
    local n = (text:find("^%-?%d+$") or text:find("^%-?%d+%.%d+$")) and tonumber(text) or nil
    return n and UNITS[kind] and time.fromNumber(n, kind) or not UNITS[kind] and n or nil
  end
  if kind == "boolean" then
    if text == "true" or text == "1" then return true end
    if text == "false" or text == "0" then return false end
    return nil
  end
  if kind == "date" or kind == "time" then return readTime(kind, text) end
  if type(kind) ~= "table" then return nil end
  if kind.choice then return contains(kind.choice, text) and text or nil end
  if kind.text then return kind.text.fromText(text) end
  if kind.cases then return contains(kind.cases, text) and { [kind.tag] = text } or nil end
end

---Only a cookie has `{ cases = { "dark", "light" }, tag = "kind" }`: an enum whose cases have no
---fields, as the text of the case.
derive.fromText = fromText

---The text from which `fromText` makes the same value.
---@return string
function derive.toText(kind, value)
  if kind == "integer" then return ("%.0f"):format(value) end
  if kind == "number" then
    -- Only `fromText` reads this back, and it takes no exponent.
    if value % 1 == 0 then return ("%.0f"):format(value) end
    local short = ("%.14g"):format(value)
    if tonumber(short) ~= value then short = ("%.17g"):format(value) end
    return short:find("e", 1, true) and ("%.40f"):format(value) or short
  end
  if type(kind) == "table" and kind.text then return kind.text.toText(value) end
  if type(kind) == "table" and kind.cases then return value[kind.tag] end
  return tostring(value)
end

local function wantedOf(kind)
  if type(kind) == "string" then return WANTED_TEXT[kind] or "a " .. kind end
  if kind.choice then return oneOf(kind.choice) end
  if kind.text then return "a valid " .. kind.name end
  return WANTED[nameOf(kind)]
end

-- `value as T` ---------------------------------------------------------------------

---Put the types in place of the numbers that stand for them.
---@param all table[] what the compiler describes
function derive.kinds(all)
  local function link(kind)
    if type(kind) == "number" then return all[kind] end
    if type(kind) ~= "table" then return kind end
    for _, name in ipairs({ "optional", "list", "map", "key", "named" }) do kind[name] = link(kind[name]) end
    for _, part in ipairs(kind.fields or kind.union or kind.params or {}) do part[2] = link(part[2]) end
    return kind
  end
  for _, kind in ipairs(all) do link(kind) end
  return all
end

local take

---The highest place in a list, and whether all before it are taken. Nil if it isn't one.
local function places(value)
  local last, count = 0, 0
  for i in pairs(value) do
    if type(i) ~= "number" or i < 1 or i % 1 ~= 0 or i == math.huge then return nil end
    last, count = math.max(last, i), count + 1
  end
  return last, last == count
end

local function takeList(found, kind, value, path, seen)
  local last, isWhole = places(value)
  if not last then return mismatch(found, value, path, WANTED.list) end
  local out, first = {}, #found + 1
  if isWhole then
    for i = 1, last do
      if isFull(found) then break end
      out[i] = take(found, kind.list, value[i], path .. "[" .. i .. "]", seen)
    end
    return out
  end
  -- The last place may be far away, so don't count up to it.
  local hole = 1
  while value[hole] ~= nil do hole = hole + 1 end
  if type(kind.list) ~= "table" or not kind.list.optional then
    return add(found, path .. "[" .. hole .. "]", "is missing")
  end
  for i, item in pairs(value) do
    if isFull(found) then break end
    out[i] = take(found, kind.list, item, path .. "[" .. i .. "]", seen)
  end
  sortFrom(found, first)
  return out
end

local function takeMap(found, kind, value, path, seen)
  local out, first, names, wrong = {}, #found + 1, kind.names or "string", nil
  for name, item in pairs(value) do
    if isFull(found) then break end
    if type(name) ~= (names == "integer" and "number" or names) then
      -- A list where a map belongs would have many of these.
      if not wrong then add(found, path, "can't have a " .. type(name) .. " as a name, only " .. (WANTED_TEXT[names] or "a " .. names)) end
      wrong = true
    else
      checkName(found, kind, name, path)
      local at = names == "string" and join(path, name) or path .. "[" .. tostring(name) .. "]"
      if names == "integer" then notInteger(found, name, at) end
      out[name] = take(found, kind.map, item, at, seen)
    end
  end
  sortFrom(found, first)
  return out
end

---Check a value that is in Lua already, and copy the parts that the type has. Whoever
---has the original can then change it without making the type wrong. `seen` has the
---copies by record and original, since a table can contain itself.
function take(found, kind, value, path, seen)
  if kind == "unknown" then return value end
  -- What `null` in a JSON list is.
  if value == json.NULL then value = nil end
  if type(kind) == "table" and kind.optional then
    if value == nil then return nil end
    return take(found, kind.optional, value, path, seen)
  end
  if value == nil then
    if path ~= "" then return add(found, path, "is missing") end
    return add(found, path, "must be " .. (UNITS[kind] and "a " .. nameOf(kind) or wantedOf(kind)) .. ", but is nil")
  end
  if type(kind) == "string" or kind.choice then
    check(found, kind, value, path)
    if kind == "integer" and #found == 0 then return integer.exact(value) end
    return value
  end
  -- These are tables only on the inside.
  if type(value) ~= "table" or secret.is(value) or time.kind(value) then
    return mismatch(found, value, path, wantedOf(kind))
  end
  if kind.list then return takeList(found, kind, value, path, seen) end
  if kind.map then return takeMap(found, kind, value, path, seen) end
  local record = kind.record or kind.text or kind
  if kind.union then
    record = pick(found, kind, value, path)
    if not record then return nil end
    record = record.record or record.text or record
  end
  local copies = seen[record] or {}
  seen[record] = copies
  if copies[value] then return copies[value] end
  local out = {}
  copies[value] = out
  for _, field in ipairs(described[record] or record.fields) do
    if isFull(found) then break end
    local name, before = field[1], #found
    local item = take(found, field[2], value[name], join(path, name), seen)
    out[name] = item
    if #found == before then obey(found, field, item, join(path, name)) end
  end
  return out
end

---Give the value as this type, or fail with a `CastError`.
function derive.cast(kind, value)
  -- Most are one of these, and need no more than this.
  if type(value) == kind then return value end
  local found = {}
  return finish(found, "luajoon.std/CastError", take(found, kind, value, "", {}))
end

local fieldsOf

---What a field holds, as one of the cases of `FieldKind`.
local function fieldKind(kind, describeKind, noteOption)
  if type(kind) == "string" then return { kind = nameOf(kind) } end
  if kind.text then return { kind = "text" } end
  if kind.choice then return { kind = "choice", texts = kind.choice } end
  if kind.list then return { kind = "list", item = describeKind(kind.list) } end
  if kind.map then return { kind = "map", item = describeKind(kind.map) } end
  if kind.record then
    return { kind = "record", fields = function() return fieldsOf(kind.record, {}, noteOption) end }
  end
  return {
    kind = "enum",
    tag = kind.tag,
    cases = function()
      local cases = {}
      for _, case in ipairs(kind.union) do cases[case[1]] = fieldsOf(case[2], {}, noteOption) end
      return cases
    end,
  }
end

function fieldsOf(record, options, noteOption)
  local out = {}
  for _, f in ipairs(described[record]) do
    local own = options[f[1]] or {}
    local function describeKind(kind)
      local optional = type(kind) == "table" and kind.optional
      kind = optional or kind
      return {
        name = f[1],
        outside = f[3] or f[1],
        optional = optional and true or false,
        kind = fieldKind(kind, describeKind, noteOption),
        wanted = wantedOf(kind),
        fromText = function(text) return fromText(kind, text) end,
        option = function(name)
          noteOption(f[1], name)
          if own[name] == nil and f.rules then return f.rules[name] end
          return own[name]
        end,
        -- Only the field itself has rules, not what a list or map holds.
        problem = function(value)
          local found = {}
          check(found, optional and { optional = kind } or kind, value, "")
          if #found == 0 and kind == (optional or f[2]) then obey(found, f, value, "") end
          local first = found[1]
          if not first then return nil end
          return (first.path == "" and "" or "`" .. first.path .. "` ") .. first.message
        end,
      }
    end
    -- Which case this is isn't for others to fill in.
    if not f.tag then out[#out + 1] = describeKind(f[2]) end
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
      local found = {}
      for _, field in ipairs(described[record]) do
        local name, before = field[1], #found
        local value = values[name]
        if field.tag then value = field[2].choice[1] end
        check(found, field[2], value, name)
        if #found == before then obey(found, field, value, name) end
        out[name] = value
      end
      local first = found[1]
      if first then
        Effect.run(Effect.fail({
          _tag = "luajoon.derive/ShapeError",
          field = first.path:match("^[^.%[]*"),
          message = "`" .. first.path .. "` " .. first.message,
          problems = found,
        }))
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
