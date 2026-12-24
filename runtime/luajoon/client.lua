-- What clients made from OpenAPI descriptions use to build requests.

local http = require("luajoon.http")

local client = {}

local function plain(value)
  local kind = type(value)
  if kind == "string" then return value end
  if kind == "boolean" then return tostring(value) end
  if kind ~= "number" then error("an address can't hold a " .. kind, 0) end
  if value % 1 == 0 and math.abs(value) < 2 ^ 53 then return ("%.0f"):format(value) end
  return ("%.14g"):format(value)
end

---The text of a value, with commas between the items of a list.
local function joined(value, change)
  if type(value) ~= "table" then return change(plain(value)) end
  local out = {}
  for i, item in ipairs(value) do out[i] = change(plain(item)) end
  return table.concat(out, ",")
end

---@param template string with `{}` for each of `values`
---@param query table[] each `{ name, value, joined }`; without a value it is left out
function client.address(template, values, query)
  local n = 0
  local path = template:gsub("{}", function()
    n = n + 1
    local text = joined(values[n], http.escape)
    -- These would lead to another address, such as the list instead of one entry.
    if text == "" or text == "." or text == ".." then error("`" .. text .. "` can't be part of an address", 0) end
    return text
  end)
  local out = {}
  for _, one in ipairs(query) do
    local name, value = http.escape(one[1]), one[2]
    if type(value) == "table" and not one[3] then
      for _, item in ipairs(value) do out[#out + 1] = name .. "=" .. http.escape(plain(item)) end
    elseif value ~= nil then
      out[#out + 1] = name .. "=" .. joined(value, http.escape)
    end
  end
  if #out == 0 then return path end
  return path .. (path:find("?", 1, true) and "&" or "?") .. table.concat(out, "&")
end

local function same(text) return text end

function client.headerList(list)
  local out = {}
  for _, one in ipairs(list) do
    if one[2] ~= nil then out[one[1]] = joined(one[2], same) end
  end
  return out
end

return client
