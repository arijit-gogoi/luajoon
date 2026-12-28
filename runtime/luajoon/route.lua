-- Finds the function for a request. The compiler lists the routes as lines such
-- as `2 GET /notes/:id(integer)`, the most specific first, with the position of each
-- one's function.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local integer = require("luajoon.integer")
local log = require("luajoon.log")
local web = require("luajoon.web")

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
  return web.form(request)
end

---Whether this is a website as browsers write it in `Origin`; see `site_problem` in route.rs. Nothing
---else could ever match, so this only finds mistakes.
local function isSite(site)
  local scheme, name, port = site:match("^(https?)://([%l%d._-]+)(:?%d*)$")
  if not scheme or port == ":" or port == (scheme == "http" and ":80" or ":443") then return false end
  if name == "localhost" or name == "127.0.0.1" then return true end
  return scheme == "https" and name:find("^[^.]+%.[^.]") ~= nil and not name:find("..", 1, true) and not name:find("%.$")
end

---The routes of the whole program that other websites may send to, and which ones.
local open = {}

---@param key string which `from` this is, since nginx runs the first file for each request
---@param method string
---@param path string
---@param sites string|table what follows `from`: a website, a `Site` of `luajoon.web`, or a list of both
function route.open(key, method, path, sites)
  for _, site in ipairs(type(sites) == "string" and { sites } or sites) do
    if type(site) == "string" and not isSite(site) then
      error("`" .. site .. "` can't follow `from` at `" .. method .. " " .. path
        .. "`; write only the website's address, such as `https://pay.example.com`", 0)
    end
  end
  local line = "1 " .. method .. " " .. path
  open[key] = { line = (parsed[line] or parse(line))[1], sites = sites }
end

---Whether one of these websites sent a request.
local function isFrom(request, sites)
  local origin = request.headers.origin
  if not origin or not sites then return false end
  if type(sites) == "string" then return origin == sites end
  if sites.includes then return sites:includes(origin) end
  for _, site in ipairs(sites) do
    if origin == site or type(site) == "table" and site:includes(origin) then return true end
  end
  return false
end

---Whether a route lets the website that sent this do so.
function route.isOpen(request)
  if next(open) == nil then return false end
  local plain = not request.rawPath
  local parts = split(request.rawPath or request.path)
  for _, one in pairs(open) do
    if one.line.method == request.method and isFrom(request, one.sites) and match(one.line, parts, plain) then return true end
  end
  return false
end

---The websites that the log has named, and how many more it can.
local logged, left = {}, 20

---The answer to a request that another website sent, and that no route allows it.
function route.refuse(request)
  local fiber = Effect.currentFiber()
  -- Not in a test, which asks for this.
  local serving = rawget(_G, "ngx") or host and fiber and fiber.scheduler.id
  local origin = request.headers.origin or "null"
  local near = request.headers["sec-fetch-site"] == "same-site"
  if serving and left > 0 and not logged[origin] then
    logged[origin], left = true, left - 1
    local what = "refused `" .. request.method .. " " .. request.path .. "`, which "
    local why
    if origin == "null" then
      why = near and "a subdomain sent without its name. If it is yours, its page needs the header "
        .. "`Referrer-Policy: strict-origin-when-cross-origin`, since others hide the name"
    elseif near then
      why = origin .. " sent. If it is a subdomain of yours, write `from site` before the `=>` of its route, with `newSite` of `luajoon.web`"
    elseif isSite(origin) then
      why = origin .. " sent. If that is right, write `from \"" .. origin .. "\"` before the `=>` of its route"
    end
    log.logWarning(what .. (why or "another website sent without a name that a route could allow"))
  end
  return { status = 403, headers = { ["Content-Type"] = "text/plain; charset=utf-8" }, body = "This came from another website.\n" }
end

---The routes of the whole program that browsers may load before someone clicks.
local early = {}

---@param key string which `prefetch` this is
---@param path string
---@param besides string[] paths of other lines that take some of what fits this one
function route.prefetch(key, path, besides) early[key] = { line = (parsed["1 GET " .. path] or parse("1 GET " .. path))[1], besides = besides } end

---Whether browsers may load anything early.
function route.prefetches() return next(early) ~= nil end

---Whether a page may be loaded before someone wants to see it.
function route.mayPrefetch(request)
  local parts = split(request.rawPath or request.path)
  for _, one in pairs(early) do
    if match(one.line, parts, not request.rawPath) then return true end
  end
  return false
end

---The answer to a browser that asks for a page early which it may not. It then asks again when
---someone really clicks.
function route.notYet()
  local headers = { ["Content-Type"] = "text/plain; charset=utf-8", ["Cache-Control"] = "no-store" }
  return { status = 403, headers = headers, body = "This page can't be loaded early.\n" }
end

---A path as a pattern for a URLPattern of the browser.
local function pattern(path)
  local out = {}
  for i, part in ipairs(split(path)) do
    local kind = part:sub(1, 1)
    if kind == "*" then
      out[i] = "*"
    elseif kind ~= ":" then
      out[i] = part:gsub("[{}()*+?:\\]", "\\%0")
    elseif part:find("%(integer%)$") then
      out[i] = "(-?\\d+)"
    elseif part:find("%(number%)$") then
      out[i] = "(-?\\d+(?:\\.\\d+)?)"
    else
      out[i] = ":p" .. i
    end
  end
  return "/" .. table.concat(out, "/")
end

---Which links a browser may follow early, as a condition of Speculation Rules.
function route.links()
  local all, keys = {}, {}
  for key in pairs(early) do keys[#keys + 1] = key end
  table.sort(keys)
  for i, key in ipairs(keys) do
    local one = early[key]
    local fits = { href_matches = pattern(one.line.path) }
    if one.besides[1] then
      local besides = {}
      for j, path in ipairs(one.besides) do besides[j] = pattern(path) end
      fits = { ["and"] = { fits, { ["not"] = { href_matches = besides } } } }
    end
    all[i] = fits
  end
  return { ["or"] = all }
end

---@param request table
---@param routes string
---@param bodies function[] what each line does with the values in its path
---@param forms table<integer, function>? what reads the form that a line takes, as `fromForm` does
---@param sites table<integer, string|table>? the other websites that may send to a line
---@param prefetch table<integer, boolean>? the lines that browsers may load early
function route.run(request, routes, bodies, forms, sites, prefetch)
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
        if not (web.sameSite(request) or isFrom(request, sites and sites[one.at])) then return route.refuse(request) end
        if web.isPrefetch(request) and not (prefetch and prefetch[one.at]) then return route.notYet() end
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
