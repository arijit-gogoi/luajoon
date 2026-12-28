-- Finds the function for a request. The compiler lists the routes as lines such
-- as `2 GET /notes/:id(integer)`, the most specific first, with the position of each
-- one's function.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local integer = require("luajoon.integer")
local log = require("luajoon.log")

local route = {}

---What each list means, since most programs have only one.
local parsed = {}

local function split(path)
  local out = {}
  for part in path:gmatch("/([^/]*)") do out[#out + 1] = part end
  return out
end

local function parse(routes)
  local out = {}
  for at, method, path in routes:gmatch("(%d+) (%S+) ([^\n]+)") do
    if method == "_" then
      out.rest = tonumber(at)
    else
      local one = { at = tonumber(at), method = method, path = path }
      -- For the counts of requests.
      if host then one.number = host.routeNumber(path) end
      for i, part in ipairs(split(path)) do
        local kind = part:sub(1, 1)
        if kind == "*" then
          one.rest = i
        elseif kind ~= ":" then
          one[i] = part
        else
          one[i] = part:match("%(%a+%)$") or true
        end
      end
      out[#out + 1] = one
    end
  end
  parsed[routes] = out
  return out
end

local function decode(text)
  return (text:gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end))
end

---The values in a path, or nil if it doesn't match.
local function match(one, parts, plain)
  if one.rest and #parts < one.rest or not one.rest and #parts ~= #one then return nil end
  local values = {}
  for i, wanted in ipairs(one) do
    local part = parts[i]
    if wanted == true then
      if part == "" then return nil end
      values[#values + 1] = plain and part or decode(part)
    elseif wanted == "(integer)" then
      local n = integer.read(part)
      if not n then return nil end
      values[#values + 1] = n
    elseif wanted == "(number)" then
      if #part > 16 or not (part:match("^%-?%d+$") or part:match("^%-?%d+%.%d+$")) then return nil end
      values[#values + 1] = tonumber(part)
    elseif part ~= wanted and (plain or decode(part) ~= wanted) then
      return nil
    end
  end
  if one.rest then
    local rest = table.concat(parts, "/", one.rest)
    values[#values + 1] = plain and rest or decode(rest)
  end
  return values
end

local unpack = unpack or table.unpack

---What a line reads its form from.
local function sent(request, method)
  -- A form that asks with GET puts its fields into the address.
  if method == "GET" then return request.query end
  local kind = method == "QUERY" and request.headers["content-type"]
  -- HTTP asks to refuse this. Otherwise JSON would count as a form without any fields, and find everything.
  if kind and not kind:lower():match("^%s*application/x%-www%-form%-urlencoded%s*%f[;%z]") then
    local message = "the form must be sent as application/x-www-form-urlencoded, not as " .. kind
    return Effect.run(Effect.fail({ _tag = "luajoon.web/FormError", message = message, problems = {} }))
  end
  return require("luajoon.web").form(request)
end

---@param request table
---@param routes string
---@param bodies function[] what each line does with the values in its path
---@param forms table<integer, function>? what reads the form that a line takes, as `fromForm` does
function route.run(request, routes, bodies, forms)
  local all = parsed[routes] or parse(routes)
  local plain = not request.rawPath
  local parts = split(request.rawPath or request.path)
  -- nginx leaves out the body of an answer to HEAD.
  local method = request.method == "HEAD" and "GET" or request.method
  local others = {}
  for _, one in ipairs(all) do
    if one.method == method then
      local values = match(one, parts, plain)
      if values then
        log.nameRequest(request.method .. " " .. one.path)
        if host then
          local fiber = Effect.currentFiber()
          local id = fiber and fiber.scheduler.id
          if id then host.route(id, one.number) end
        end
        local read = forms and forms[one.at]
        if read then
          values[#values + 1] = read(sent(request, method))
        end
        return (bodies[one.at](unpack(values)))
      end
    elseif not all.rest and not others[one.method] and match(one, parts, plain) then
      others[one.method] = true
      others[#others + 1] = one.method
    end
  end
  if all.rest then return (bodies[all.rest]()) end
  local headers = { ["Content-Type"] = "text/plain; charset=utf-8" }
  if #others == 0 then return { status = 404, headers = headers, body = "not found\n" } end
  table.sort(others)
  headers.Allow = table.concat(others, ", ")
  return { status = 405, headers = headers, body = "this address doesn't take " .. request.method .. "\n" }
end

return route
