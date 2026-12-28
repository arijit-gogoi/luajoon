-- Cookies, forms and other things that web pages need, declared in
-- lib/clients.d.joon.

local Effect = require("luajoon.effect")
local secret = require("luajoon.secret")

local web = {}

local function decode(text)
  return (text:gsub("+", " "):gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

function web.form(request)
  local kind = request.headers["content-type"]
  if kind and kind:lower():find("multipart/form-data", 1, true) == 1 then
    error("this form can have files, so `receive` of `luajoon.files` reads it, not `form` or a line of a `route`", 0)
  end
  local out = {}
  for name, value in request.body:gmatch("([^&=]+)=?([^&]*)") do
    name = decode(name)
    if out[name] == nil then out[name] = decode(value) end
  end
  return out
end

---The kinds that a field of a form can hold.
local KINDS = {
  string = true, number = true, integer = true, boolean = true, secret = true, choice = true, date = true, time = true, text = true,
}

---What a record that derives `Form` gets. This also runs in the compiler.
function web.Form(shape)
  for _, field in ipairs(shape.fields) do
    if not KINDS[field.kind.kind] then
      Effect.run(Effect.fail({
        _tag = "luajoon.derive/DeriveError",
        field = field.name,
        message = "a form sends text, a number, a boolean, a choice or a date, not a " .. field.kind.kind,
      }))
    end
  end

  local function read(field, text)
    local kind = field.kind.kind
    if kind == "secret" then return secret.make(text) end
    if kind == "string" or kind == "choice" then return field.fromText(text) end
    text = text:match("^%s*(.-)%s*$")
    -- What a browser sends for a checkbox without a value.
    if kind == "boolean" and text == "on" then return true end
    return field.fromText(text)
  end

  return {
    fromForm = function(sent)
      local values, problems = {}, {}
      for _, field in ipairs(shape.fields) do
        local text, value, wrong = sent[field.outside], nil, nil
        if text == nil and field.kind.kind == "boolean" and not field.optional then
          -- A browser leaves out a checkbox that isn't checked.
          value = false
        elseif text == nil or text == "" and (field.optional or field.kind.kind ~= "string") then
          -- A browser sends an empty text for a field that nobody filled in.
          if not field.optional then wrong = "is missing" end
        else
          value = read(field, text)
          if value == nil then wrong = "must be " .. field.wanted end
        end
        if value ~= nil then wrong = field.problem(value) end
        values[field.name] = value
        if wrong then problems[#problems + 1] = { path = field.outside, message = wrong } end
      end
      if not problems[1] then return values end
      local all = {}
      for i, problem in ipairs(problems) do all[i] = "`" .. problem.path .. "` " .. problem.message end
      return Effect.run(Effect.fail({
        _tag = "luajoon.web/FormError",
        message = table.concat(all, "; "),
        problems = problems,
      }))
    end,
  }
end

function web.cookie(request, name)
  local all = request.headers.cookie
  if not all then return nil end
  local at = all:find(name .. "=", 1, true)
  if not at then return nil end
  -- Mostly it is first, or follows another, and then there is no need to take all apart.
  if (at == 1 or all:sub(at - 2, at - 1) == "; ") and name ~= "" and not name:find("[=;%s]") then
    return all:match("^[^;]*", at + #name + 1)
  end
  for key, value in all:gmatch("([^=;%s]+)=([^;]*)") do
    if key == name then return value end
  end
  return nil
end

local function withHeader(response, name, value)
  local headers = {}
  for key, old in pairs(response.headers) do headers[key] = old end
  headers[name] = value
  return { status = response.status, headers = headers, body = response.body, stream = response.stream }
end

function web.setCookie(response, name, value, options)
  options = options or {}
  if not name:match("^[%w_.-]+$") then error("`" .. name .. "` can't be the name of a cookie", 0) end
  if value:find("[^%w!#$%%&'()*+./:<=>?@%[%]^_`{|}~-]") then
    error("a cookie can't hold spaces, quotes, commas or semicolons", 0)
  end
  local text = name .. "=" .. value .. "; Path=/; HttpOnly; SameSite=Lax"
  -- Only `typed` gives this. Without it, the cookie is for the one name that set it.
  if options.domain then text = text .. "; Domain=" .. options.domain end
  if options.seconds then text = text .. "; Max-Age=" .. ("%d"):format(options.seconds) end
  if options.secure then text = text .. "; Secure" end
  -- A response has one value for each header. server.lua takes this one apart.
  local before = response.headers["Set-Cookie"]
  return withHeader(response, "Set-Cookie", before and before .. "\n" .. text or text)
end

function web.clearCookie(response, name) return web.setCookie(response, name, "", { seconds = 0 }) end

---What `cookie theme: Theme = Dark with { days = 365 }` makes, `Cookie` in the declaration.
---@param name string
---@param kind any what it can hold; see derive.lua
---@param start (fun(): any)? gives the default, a new one each time
---@param seconds integer? how long the browser keeps it
---@param site table? the `Site` whose subdomains share it
function web.typed(name, kind, start, seconds, site)
  local derive = require("luajoon.derive")
  local options = { seconds = seconds, domain = site and site.domain }
  -- A browser forgets only the cookie of the same domain.
  local gone = { seconds = 0, domain = options.domain }
  local cookie = {}

  function cookie.get(_, request)
    local text = web.cookie(request, name)
    local value
    if text then
      text = text:gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end)
      value = derive.fromText(kind, text)
    end
    if value == nil and start then return start() end
    return value
  end

  function cookie.clear(_, response) return web.setCookie(response, name, "", gone) end

  function cookie.set(_, response, value)
    if value == nil then return cookie:clear(response) end
    -- What a cookie can't hold, and `%` itself, are written as in an address.
    local text = derive.toText(kind, value):gsub("[^%w!#$&'()*+./:<=>?@%[%]^_`{|}~-]", function(c)
      return ("%%%02X"):format(c:byte())
    end)
    return web.setCookie(response, name, text, options)
  end

  return cookie
end

---Why this can't be the address of a site with subdomains, or nil and its parts.
local function problemOf(address)
  local scheme, name, port = address:lower():match("^(https?)://([^/:?#]+)(:?%d*)/*$")
  if not scheme or port == ":" then return "write only where it is, as in `https://example.com`" end
  if name:find("[\128-\255]") then return "write the name as browsers send it, which starts with `xn--`" end
  if name == "localhost" or name:find("^[%d.]+$") then
    return "browsers don't let subdomains of `" .. name .. "` share a login; on your own computer, take a name before "
      .. "`.localhost`, as in `http://example.localhost" .. port .. "`, which needs no setup"
  end
  if not name:find("^[%w_-]+%.[%w_.-]*[%w_-]$") or name:find("..", 1, true) then
    return "`" .. name .. "` isn't a name such as `example.com`"
  end
  if scheme == "http" and not name:find("%.localhost$") then return "write `https://`; `http://` is only for names that end in `.localhost`" end
  if port == (scheme == "http" and ":80" or ":443") then port = "" end
  return nil, scheme, name, port
end

local strangers, left = {}, 5

---Tell the log that the site has another name than the program thinks, since then nothing fits.
local function strange(host, domain)
  if left == 0 or strangers[host] or host == "" then return end
  local fiber = require("luajoon.effect").currentFiber()
  if not (fiber and (rawget(_G, "ngx") or require("luajoon.host") and fiber.scheduler.id)) then return end
  strangers[host], left = true, left - 1
  require("luajoon.log").logWarning("a request came to `" .. host .. "`, but the site is at `" .. domain
    .. "`. If both are yours, `newSite` got the wrong address")
end

function web.newSite(address)
  local problem, scheme, domain, port = problemOf(address)
  if problem then error("`" .. address .. "` can't be the address of a site: " .. problem, 0) end
  local place, ending = domain .. port, "." .. domain
  local site = { domain = domain }

  function site.subdomain(_, request)
    local host = (request.headers.host or ""):lower():gsub(":%d*$", ""):gsub("%.$", "")
    if host == domain then return nil end
    local name = host:sub(-#ending) == ending and host:sub(1, -#ending - 1) or ""
    if name ~= "" then return name end
    strange(host, domain)
    return nil
  end

  function site.url(_, path, subdomain)
    if not path:find("^/") or path:find("[%z\1-\31]") then
      error("the path of an address begins with `/` and has no line breaks", 0)
    end
    if subdomain == nil then return scheme .. "://" .. place .. path end
    local name = subdomain:lower()
    -- Anything else could lead to another website.
    if #name > 63 or not name:find("^[%w_-]+$") then
      error("a subdomain has only letters from a to z, digits and `-`, and at most 63 of them", 0)
    end
    return scheme .. "://" .. name .. "." .. place .. path
  end

  function site.includes(_, url)
    -- Browsers read `\` as `/`, and leave out line breaks.
    if url:find("[%z\1-\32\\\127]") then return false end
    local from, name = url:match("^(%a+)://([^/?#]*)")
    if not from or from:lower() ~= scheme then return false end
    name = name:lower()
    if name == place then return true end
    return name:sub(-#place - 1) == "." .. place and name:sub(1, -#place - 2):find("^[%w_.-]+$") ~= nil
  end

  return site
end

function web.redirect(path)
  if path:find("[%z\1-\31]") then error("an address can't have a line break", 0) end
  return { status = 303, headers = { Location = path }, body = "" }
end

local SAFE = { GET = true, HEAD = true, OPTIONS = true, QUERY = true }

function web.sameSite(request)
  if SAFE[request.method] then return true end
  local site = request.headers["sec-fetch-site"]
  if site then return site == "same-origin" or site == "none" end
  local origin = request.headers.origin
  -- Only browsers send either, and only they can be tricked by another site.
  if not origin then return true end
  return origin:lower():match("^https?://(.+)$") == (request.headers.host or ""):lower()
end

---Whether a browser asks for a page that nobody has asked for yet. A page can also load its own
---files early, such as scripts, but those aren't a "document".
function web.isPrefetch(request)
  local purpose = request.headers["sec-purpose"]
  if not purpose or not purpose:lower():find("prefetch", 1, true) then return false end
  local kind = request.headers["sec-fetch-dest"]
  return kind == nil or kind == "document"
end

-- Browsers keep a page that they loaded early for five minutes. Taking the rules away makes them
-- forget it, so this does that every 30 seconds, and when the visitor comes back to the page, since
-- they may have logged out in another tab. Without a mouse, only touching a link loads it:
-- browsers would otherwise load what is merely in sight. WebKit loads a page only once a link is
-- pressed, but then keeps it even without the rules. So if that didn't lead there, `serve` has to tell it; see `FORGET`.
local PREFETCH = [[
(() => {
  if (!HTMLScriptElement.supports?.("speculationrules")) return;
  const nonce = document.currentScript.nonce, mouse = matchMedia("(hover: hover) and (pointer: fine)");
  const keeps = !navigator.userAgentData;
  let rules, timer, pressed = false;
  const add = () => {
    rules = document.createElement("script");
    rules.type = "speculationrules";
    rules.nonce = nonce;
    rules.textContent = JSON.stringify({ prefetch: [{ where: LINKS, eagerness: mouse.matches ? "moderate" : "conservative" }] });
    document.head.append(rules);
  };
  const renew = () => {
    rules.remove();
    clearTimeout(timer);
    timer = setTimeout(add, 100);
    if (!pressed) return;
    pressed = false;
    fetch(location.href, { headers: { "FORGET": "yes" }, keepalive: true }).catch(() => pressed = true);
  };
  if (keeps) addEventListener("pointerdown", (e) => pressed ||= !!e.target.closest?.("a[href]"), true);
  add();
  setInterval(() => document.hidden || renew(), 30000);
  addEventListener("focus", renew);
  addEventListener("pageshow", (e) => e.persisted && renew());
  document.addEventListener("visibilitychange", () => document.hidden || renew());
})();
]]

---The header with which that script asks `serve` to make the browser forget what it has loaded early.
web.FORGET = "luajoon-forget"

function web.prefetchLinks(nonce)
  local html, route = require("luajoon.html"), require("luajoon.route")
  if not route.prefetches() then return html.make("") end
  -- `<` could end the script.
  local links = require("luajoon.json").encode(route.links()):gsub("<", "\\u003c")
  local script = PREFETCH:gsub("FORGET", web.FORGET):gsub("LINKS", function() return links end)
  return html.make({ "<script", html.attribute("nonce", nonce), ">", script, "</script>" })
end

return web
