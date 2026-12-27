-- What `Note.jsonSchema()` gives: a JSON Schema (draft 2020-12) of the data that
-- `Note.fromJson` takes. derive.lua explains the descriptions of types that this reads.

local json = require("luajoon.json")

local schema = {}

local DIALECT = "https://json-schema.org/draft/2020-12/schema"

-- Patterns ----------------------------------------------------------------------------

---A character as a regular expression has it outside of `[...]`, or inside.
local function escaped(byte, special)
  local c = string.char(byte)
  if byte < 32 or byte == 127 then return ("\\u%04x"):format(byte) end
  return c:find(special) and "\\" .. c or c
end

local OUTSIDE, INSIDE = "[%^%$%.%*%+%?%(%)%[%]{}|\\]", "[%^%-%[%]\\]"

---The characters of ASCII that are in `has`, or those that aren't, for inside `[...]`.
local function ranges(has, wanted)
  local out, byte = {}, 0
  while byte < 128 do
    local last = byte
    if has[byte] == wanted then
      while last < 127 and has[last + 1] == wanted do last = last + 1 end
      out[#out + 1] = escaped(byte, INSIDE)
      if last > byte + 1 then out[#out + 1] = "-" end
      if last > byte then out[#out + 1] = escaped(last, INSIDE) end
    end
    byte = last + 1
  end
  return table.concat(out)
end

---What a set of Lua such as `%a` or `[%w_]` matches, or nil if that depends on the bytes
---of a character outside ASCII. Also whether it matches those characters.
local function setOf(item)
  local has = {}
  for byte = 0, 255 do has[byte] = string.char(byte):find("^" .. item .. "$") ~= nil end
  for byte = 129, 255 do
    if has[byte] ~= has[128] then return nil end
  end
  if not has[128] then return "[" .. ranges(has, true) .. "]", false end
  local without = ranges(has, false)
  return without == "" and "[\\s\\S]" or "[^" .. without .. "]", true
end

local QUANTIFIERS = { ["*"] = "*", ["+"] = "+", ["-"] = "*?", ["?"] = "?" }

---A regular expression that matches the same whole texts as a pattern of Lua, or nil if
---there is none.
---@param pattern string
---@return string?
function schema.regex(pattern)
  local out, at = {}, 1
  if pattern:sub(1, 1) == "^" then at = 2 end
  local stop = #pattern
  local escapes = pattern:sub(at):match("(%%*)%$$")
  if escapes and #escapes % 2 == 0 then stop = stop - 1 end
  local function put(text) out[#out + 1] = text end
  while at <= stop do
    local c = pattern:sub(at, at)
    local after = pattern:sub(at + 1, at + 1)
    if c == "(" or c == ")" then
      put(c)
      at = at + 1
    elseif c == "%" and after:find("%d") then
      put("(?:\\" .. after .. ")")
      at = at + 2
    elseif c == "%" and (after == "b" or after == "f") then
      return nil
    else
      local item = c
      if c == "%" then
        item = c .. after
      elseif c == "[" then
        -- A `]` that comes first belongs to the set.
        local from = after == "^" and at + 2 or at + 1
        local first = from
        while from == first or pattern:sub(from, from) ~= "]" do
          if from > stop then return nil end
          from = from + (pattern:sub(from, from) == "%" and 2 or 1)
        end
        item = pattern:sub(at, from)
      end
      at = at + #item
      local quantifier = at <= stop and QUANTIFIERS[pattern:sub(at, at)]
      if quantifier then at = at + 1 end
      if c == "[" or c == "." or c == "%" and after:find("%a") then
        local set, others = setOf(item)
        -- Lua counts bytes, so one step may be a part of a character.
        if not set or others and (not quantifier or quantifier == "?") then return nil end
        put(set)
      else
        local byte = (c == "%" and after or c):byte()
        if byte > 127 and quantifier then return nil end
        put(escaped(byte, OUTSIDE))
      end
      if quantifier then put(quantifier) end
    end
  end
  return "^" .. table.concat(out) .. "$"
end

-- Types ---------------------------------------------------------------------------------

---An object of JSON with its names in the order they were added.
local function object()
  local names, values = {}, {}
  return {
    add = function(name, text)
      if values[name] == nil then names[#names + 1] = name end
      values[name] = text
    end,
    get = function(name) return values[name] end,
    text = function()
      local out = {}
      for i, name in ipairs(names) do out[i] = json.encode(name) .. ":" .. values[name] end
      return "{" .. table.concat(out, ",") .. "}"
    end,
  }
end

local function listOf(texts) return "[" .. table.concat(texts, ",") .. "]" end

local function quoted(texts)
  local out = {}
  for i, text in ipairs(texts) do out[i] = json.encode(text) end
  return out
end

local SIMPLE = {
  string = { type = "string" },
  number = { type = "number" },
  boolean = { type = "boolean" },
  null = { type = "null" },
  date = { type = "string", format = "date" },
  time = { type = "string", format = "date-time" },
  seconds = { type = "number", description = "Seconds since 1970-01-01T00:00:00Z" },
  milliseconds = { type = "number", description = "Milliseconds since 1970-01-01T00:00:00Z" },
}

local FORMATS = { email = "email", url = "uri", uuid = "uuid" }

---What `min` and `max` are called, by the type.
local LIMITS = {
  number = { "minimum", "maximum" },
  string = { "minLength", "maxLength" },
  array = { "minItems", "maxItems" },
  object = { "minProperties", "maxProperties" },
}

---Add the rules of a field.
local function addRules(out, field)
  local rules = field.rules or {}
  local kind = (out.get("type") or ""):match('"(%a+)"')
  local limits = LIMITS[kind]
  if limits and rules.min then out.add(limits[1], json.encode(rules.min)) end
  if limits and rules.max then out.add(limits[2], json.encode(rules.max)) end
  if rules.whole then out.add("type", (out.get("type"):gsub("number", "integer"))) end
  if FORMATS[rules.format] then out.add("format", json.encode(FORMATS[rules.format])) end
  local notes = {}
  if rules.pattern then
    local regex = schema.regex(rules.pattern)
    if regex then
      out.add("pattern", json.encode(regex))
    else
      notes[1] = "It must also match the pattern " .. rules.pattern .. " of Lua."
    end
  end
  if field.check then notes[#notes + 1] = "The program also checks this with " .. field.checkName .. "." end
  if notes[1] then out.add("$comment", json.encode(table.concat(notes, " "))) end
  if rules.description then
    -- For a time that is a number, there is one with its unit.
    local unit = out.get("description")
    local text = json.encode(rules.description)
    out.add("description", unit and text:sub(1, -2) .. ". " .. unit:sub(2) or text)
  end
end

---What describes types, given the fields of each record. `reference` gives the address of a
---record's schema.
---@param described table<table, table> the fields by record, or for an enum its cases
---@param reference fun(record: table): string
local function describer(described, reference)
  local describe

  local function addFields(out, fields)
    local properties, required = object(), {}
    for _, field in ipairs(fields) do
      local name, kind = field[3] or field[1], field[2]
      local one = describe(kind)
      addRules(one, field)
      properties.add(name, one.text())
      -- fromJson takes null, too, where a field is optional.
      if kind ~= "unknown" and not kind.optional then required[#required + 1] = name end
    end
    out.add("type", '"object"')
    out.add("properties", properties.text())
    if required[1] then out.add("required", listOf(quoted(required))) end
  end

  function describe(kind, optional)
    local out = object()
    if kind == "unknown" then return out end
    local simple = SIMPLE[kind]
    if not simple and kind.optional then return describe(kind.optional, true) end
    local function typed(name) out.add("type", optional and '["' .. name .. '","null"]' or '"' .. name .. '"') end
    if simple then
      typed(simple.type)
      if simple.format then out.add("format", json.encode(simple.format)) end
      if simple.description then out.add("description", json.encode(simple.description)) end
    elseif kind.text then
      typed("string")
      out.add("title", json.encode(kind.name))
    elseif kind.choice then
      typed("string")
      local texts = quoted(kind.choice)
      if optional then texts[#texts + 1] = "null" end
      out.add("enum", listOf(texts))
    elseif kind.list then
      typed("array")
      out.add("items", describe(kind.list).text())
    elseif kind.map then
      typed("object")
      out.add("additionalProperties", describe(kind.map).text())
      if kind.keys then out.add("propertyNames", '{"enum":' .. listOf(quoted(kind.keys)) .. "}") end
    elseif kind.fields then
      addFields(out, kind.fields)
      if optional then out.add("type", '["object","null"]') end
    else
      local cases = kind.record and { { nil, kind.record } } or kind.union
      local all = {}
      for i, case in ipairs(cases) do all[i] = '{"$ref":' .. json.encode(reference(case[2])) .. "}" end
      if optional then all[#all + 1] = '{"type":"null"}' end
      if all[2] then
        out.add("anyOf", listOf(all))
      else
        out.add("$ref", json.encode(reference(cases[1][2])))
      end
    end
    return out
  end

  return describe, function(out, record) addFields(out, described[record]) end
end

---The schema of a type as JSON.
---@param kind string|table
---@param described table<table, table> the fields by record
---@param tags table<table, string> the names of records, such as `users/Signup`
---@return string
function schema.text(kind, described, tags)
  local root = kind.record
  local definitions, taken, waiting = {}, {}, {}

  local describe, addRecord = describer(described, function(record)
    if record == root then return "#" end
    if not definitions[record] then
      local name = tags[record]:match("[^/]*$")
      if taken[name] then name = tags[record]:gsub("[^%w_]", ".") end
      taken[name] = true
      definitions[record] = name
      waiting[#waiting + 1] = record
    end
    return "#/$defs/" .. definitions[record]
  end)

  local out = object()
  out.add("$schema", json.encode(DIALECT))
  out.add("title", json.encode((tags[kind]:match("[^/]*$"))))
  if root then
    addRecord(out, root)
  else
    out.add("anyOf", describe(kind).get("anyOf"))
  end
  local defs, at = object(), 1
  while waiting[at] do
    local one = object()
    addRecord(one, waiting[at])
    defs.add(definitions[waiting[at]], one.text())
    at = at + 1
  end
  if at > 1 then out.add("$defs", defs.text()) end
  return out.text()
end

---What src/describe puts into an OpenAPI description, as JSON: `types` has the schemas of
---`kinds`, and `schemas` those of the records, by name.
---@param kinds table[]
---@param records table[] in the order to write them
---@param described table<table, table> the fields by record. For an enum, `union` has its cases
---@param names table<table, string>
---@return string
function schema.components(kinds, records, described, names)
  local function reference(record) return "#/components/schemas/" .. names[record] end
  local describe, addRecord = describer(described, reference)
  local types, schemas = {}, object()
  for i, kind in ipairs(kinds) do types[i] = describe(kind).text() end
  for _, record in ipairs(records) do
    local out, enum = object(), described[record]
    if enum.union then
      out = describe(enum)
      local mapping = object()
      for _, case in ipairs(enum.union) do mapping.add(case[1], json.encode(reference(case[2]))) end
      local tag = json.encode(enum.tag)
      out.add("discriminator", '{"propertyName":' .. tag .. ',"mapping":' .. mapping.text() .. "}")
    else
      addRecord(out, record)
    end
    schemas.add(names[record], out.text())
  end
  return '{"types":' .. listOf(types) .. ',"schemas":' .. schemas.text() .. "}"
end

return schema
