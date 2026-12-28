-- What a `cached fn` becomes: it keeps its answers, and gives the same one for the same
-- arguments. The compiler has checked that nothing else decides them.

local newCache = require("luajoon.collections").newCache

local pack = table.pack or function(...) return { n = select("#", ...), ... } end
local unpack = table.unpack or unpack
local integer = math.type or function() return nil end

---A copy of plain tables, all the way in. What has a metatable, such as `Html` or a date,
---never changes.
local function copy(value, seen)
  if type(value) ~= "table" or getmetatable(value) then return value end
  if seen[value] then return seen[value] end
  local out = {}
  seen[value] = out
  for k, v in next, value do out[k] = copy(v, seen) end
  return out
end

local function copyAll(values)
  local out, seen = { n = values.n }, {}
  for i = 1, values.n do out[i] = copy(values[i], seen) end
  return out
end

---Add a text for `value` to `out` that no other value has: each part says where it ends.
---Returns false for a value that has none.
local function write(out, value, inside)
  local kind = type(value)
  if kind == "string" then
    out[#out + 1] = #value .. ":"
    out[#out + 1] = value
  elseif kind == "number" then
    -- Lua 5.4 shows 1 and 1.0 differently, and -0 isn't 0 in a division.
    out[#out + 1] = integer(value) == "integer" and ("i%d;"):format(value) or ("%.17g;"):format(value)
  elseif kind == "boolean" then
    out[#out + 1] = value and "t" or "f"
  elseif kind == "nil" then
    out[#out + 1] = "n"
  elseif kind == "table" then
    local meta = getmetatable(value)
    if meta and meta.__text then
      -- A date, a time or a zone. The type of the argument says which.
      local text = value.ms and ("%.17g"):format(value.ms) or meta.__text(value)
      return write(out, text, inside)
    end
    -- It contains itself.
    if inside[value] then return false end
    inside[value] = true
    local count, size = 0, #value
    for _ in next, value do count = count + 1 end
    local list = true
    for i = 1, size do list = list and value[i] ~= nil end
    if list and count == size then
      out[#out + 1] = "[" .. size .. ":"
      for i = 1, size do
        if not write(out, value[i], inside) then return false end
      end
    else
      local keys, values = {}, {}
      for k, v in next, value do
        local part = {}
        if not write(part, k, inside) then return false end
        local key = table.concat(part)
        keys[#keys + 1], values[key] = key, v
      end
      table.sort(keys)
      out[#out + 1] = "{" .. count .. ":"
      for _, key in ipairs(keys) do
        out[#out + 1] = key
        if not write(out, values[key], inside) then return false end
      end
    end
    inside[value] = nil
  else
    return false
  end
  return true
end

---The name of an answer, or nil if something in the arguments has none. Lua code may
---pass what the types don't allow.
local function name(...)
  local count = select("#", ...)
  -- `f(a)` and `f(a, nil)` are the same call.
  while count > 0 and (select(count, ...)) == nil do count = count - 1 end
  local out = {}
  for i = 1, count do
    if not write(out, (select(i, ...)), {}) then return nil end
  end
  return table.concat(out)
end

---@param f function
---@param max integer how many answers to keep; the ones used longest ago go first
---@param shared boolean nobody can change an answer, so all may get the same table
---@param waits boolean `f` may wait, so those who ask for the same answer meanwhile wait for it too
return function(f, max, shared, waits)
  local cache = newCache(max)

  -- Whoever calls may change its tables later, or the ones it gets, and neither may
  -- reach what is kept. So both are copied.
  local function make(arguments)
    local answer = pack(f(unpack(copyAll(arguments), 1, arguments.n)))
    return shared and answer or copyAll(answer)
  end

  return function(...)
    local key = name(...)
    if not key then return f(...) end
    local answer = cache:get(key)
    if not answer then
      local arguments = pack(...)
      if waits then
        answer = cache:load(key, function() return make(arguments) end)
      else
        answer = make(arguments)
        cache:set(key, answer)
      end
    end
    if not shared then answer = copyAll(answer) end
    return unpack(answer, 1, answer.n)
  end
end
