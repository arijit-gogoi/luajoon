-- `Blog.admin(req, { password = ... })`: pages to look at and change the rows of a database.
-- This decides who may see them and answers requests; admin_rows.lua has the SQL, and
-- admin_html.lua the pages.
--
-- Without a login, nothing here says anything about the tables, not even whether one exists.

local auth = require("luajoon.auth")
local host = require("luajoon.host")
local limits = require("luajoon.limits")
local log = require("luajoon.log")
local pages = require("luajoon.admin_html")
local rows = require("luajoon.admin_rows")
local secret = require("luajoon.secret")
local web = require("luajoon.web")

local admin = {}

---The fewest letters of a password, since nothing else keeps people out.
local SHORTEST = 12
---Someone who does nothing for this long has to log in again, and everyone after a day's work.
local IDLE, LONGEST = 60 * 60, 12 * 60 * 60
local COOKIE = "luajoon_admin"

---Wrong passwords from one address.
local guesses = limits.newLimit("luajoon-admin", 5, 15 * 60)

local version
local function styleVersion()
  version = version or auth.digest(pages.css):sub(1, 12)
  return version
end

-- Sessions --------------------------------------------------------------------------------

---In this Lua, for tests and programs without a server.
local own = {}
local memory = {
  get = function(key)
    local one = own[key]
    if one and one.ends > os.time() then return one.value end
    own[key] = nil
    return nil
  end,
  set = function(key, value, seconds) own[key] = { value = value, ends = os.time() + seconds } end,
  delete = function(key) own[key] = nil end,
}

---Where sessions are: in the server's memory, so that a restart ends them all.
local function sessions()
  if host then return require("luajoon.shared").dictionary("luajoon_admin") end
  -- The limits need this one already.
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.shared then return require("luajoon.shared").dictionary("luajoon_limits") end
  return memory
end

---The key of a session. A new password ends the old ones.
local function sessionKey(ctx, token) return "admin:" .. auth.digest(ctx.tag .. "\n" .. ctx.password .. "\n" .. token) end

local function loggedIn(ctx)
  local token = web.cookie(ctx.req, COOKIE)
  if not (token and token:find("^%x+$") and #token == 64) then return false end
  local key = sessionKey(ctx, token)
  local began = tonumber(sessions().get(key) or "")
  if not began or os.time() - began > LONGEST then return false end
  sessions().set(key, tostring(began), IDLE)
  return true
end

-- Answers ----------------------------------------------------------------------------------

local function answer(status, body, kind)
  return {
    status = status,
    headers = {
      ["Content-Type"] = kind or "text/html; charset=utf-8",
      -- No scripts at all, and no other site can show it in a frame.
      ["Content-Security-Policy"] = "default-src 'none'; style-src 'self'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'",
      ["Cache-Control"] = "no-store",
      ["Referrer-Policy"] = "same-origin",
      ["X-Content-Type-Options"] = "nosniff",
      ["X-Robots-Tag"] = "noindex",
    },
    body = body,
  }
end

local function page(ctx, status, title, body) return answer(status, pages.page(ctx, title, body)[1]) end

local function go(ctx, path, query)
  local out = answer(303, "")
  out.headers.Location = pages.link(ctx, path, query)
  return out
end

local function withCookie(ctx, response, value, seconds)
  response.headers["Set-Cookie"] = COOKIE .. "=" .. value .. "; Path=" .. (ctx.base == "" and "/" or ctx.base)
    .. "; HttpOnly; SameSite=Strict; Max-Age=" .. seconds .. (ctx.https and "; Secure" or "")
  return response
end

local function missing(ctx) return page(ctx, 404, "Not found", pages.message(ctx, "Not found", "There is no such page or row.")) end

-- Logging in --------------------------------------------------------------------------------------

---Where someone wanted to go, without what comes before `/admin`.
local function wanted(ctx)
  if ctx.req.method == "POST" then return "/" end
  local query = {}
  for name, value in pairs(ctx.req.query) do query[#query + 1] = { name, value } end
  table.sort(query, function(a, b) return a[1] < b[1] end)
  return pages.link({ base = "" }, ctx.path, query)
end

local function logIn(ctx)
  local sent = web.form(ctx.req)
  local after = sent.next or "/"
  -- Only to a page of these, never to another site.
  if not after:find("^/[%w%-._~%%/?=&]*$") or after:find("//", 1, true) or after:find("%.%.") then after = "/" end
  local _, tooMany = rows.try(guesses.take, limits.visitor(ctx.req))
  if tooMany then
    local out = page(ctx, 429, "Admin", pages.login(ctx, after, "Too many tries. Wait " .. tooMany.seconds .. " seconds."))
    out.headers["Retry-After"] = tostring(tooMany.seconds)
    return out
  end
  -- Comparing digests takes as long wherever the first difference is.
  if auth.digest(sent.password or "") ~= auth.digest(ctx.password) then
    log.logWarning("admin: wrong password", { address = ctx.req.address })
    return page(ctx, 401, "Admin", pages.login(ctx, after, "The password is wrong."))
  end
  guesses.reset(limits.visitor(ctx.req))
  local token = auth.randomToken()
  sessions().set(sessionKey(ctx, token), tostring(os.time()), IDLE)
  log.logInfo("admin: logged in", { address = ctx.req.address })
  return withCookie(ctx, go(ctx, after), token, LONGEST)
end

local function logOut(ctx)
  local token = web.cookie(ctx.req, COOKIE)
  if token then sessions().delete(sessionKey(ctx, token)) end
  return withCookie(ctx, go(ctx, "/"), "", 0)
end

-- Rows ------------------------------------------------------------------------------------------------

---The value for a column in an address, such as `is.writer=7`.
local function asked(ctx, c)
  local value = ctx.req.query["is." .. c.name]
  return rows.comparable(c) and value or nil
end

local function list(ctx, t)
  local query = ctx.req.query
  local page_ = tonumber((query.page or ""):match("^%d+$") or "") or 1
  local view = {
    filters = {},
    words = (query.q or ""):match("^%s*(.-)%s*$"),
    sort = t.byName[query.sort or ""],
    down = query.down == "1",
    page = math.max(1, math.min(page_, 100000)),
  }
  if view.sort and not rows.comparable(view.sort) then view.sort = nil end
  for _, c in ipairs(t.columns) do
    local value = asked(ctx, c)
    if value then view.filters[#view.filters + 1] = { column = c, value = value } end
  end
  local notice = query.done == "deleted" and "Deleted." or query.done == "added" and "Added." or nil
  return page(ctx, 200, t.name, pages.list(ctx, t, view, ctx.rows:list(t, view), notice))
end

---The columns that a form has, with what is in them.
---@param row table? the cells, or nil for a new row
---@param sent table<string, string>? what was typed, to show it again
local function fields(ctx, t, row, sent)
  local out = {}
  for _, c in ipairs(t.columns) do
    local cell = row and row[c.name]
    local open = not c.fixed and not (row and (c.key or cell.secret or cell.bytes)) and not (not row and c.key and c.default)
    if open and not (t.view or row and not t.found) then
      local blank = c.null and "none" or not row and c.default and "as the database has it" or nil
      local canBeEmpty = blank or c.kind == "text" and not c.texts and (c.default or cell and cell.text == "")
      local field = { text = sent and sent[c.name] or cell and rows.shown(cell) or "", blank = blank, required = not canBeEmpty }
      if c.link then
        field.choices = ctx.rows:choices(c)
        if not field.choices and field.text ~= "" then field.label = ctx.rows:labelFor(c, field.text) end
      end
      out[c.name] = field
    end
  end
  return out
end

local function marks(t, row)
  local out = {}
  for _, c in ipairs(t.columns) do out[c.name] = rows.mark(rows.shown(row[c.name])) end
  return out
end

---What a form sent: the texts, and the marks of what it showed before.
local function sentFields(ctx)
  local sent, was = {}, {}
  for name, value in pairs(web.form(ctx.req)) do
    local column = name:match("^f%.(.*)$")
    if column then sent[column] = value:gsub("\r\n?", "\n") end
    column = name:match("^was%.(.*)$")
    if column then was[column] = value end
  end
  return sent, was
end

local function add(ctx, t)
  if t.view then return missing(ctx) end
  if t.needs then
    return page(ctx, 200, "New", pages.message(ctx, "A new row can't be added here",
      "`" .. t.name .. "` needs `" .. t.needs .. "`, which this page doesn't show or set."))
  end
  local sent, result
  if ctx.req.method == "POST" then
    sent = sentFields(ctx)
    result = ctx.rows:insert(t, sent)
    if not (result.problem or result.problems) then
      log.logInfo("admin: added a row", { table = t.name })
      if not result.key then return go(ctx, pages.tablePath(t), { { "done", "added" } }) end
      local query = pages.asked(result.key)
      query[#query + 1] = { "done", "added" }
      return go(ctx, pages.tablePath(t, "/row"), query)
    end
  else
    sent = {}
    for _, c in ipairs(t.columns) do sent[c.name] = asked(ctx, c) and ctx.req.query["is." .. c.name] end
  end
  return page(ctx, result and 422 or 200, "New", pages.form(ctx, t, {
    title = "New row in " .. t.name,
    action = pages.link(ctx, pages.tablePath(t, "/new")),
    fields = fields(ctx, t, nil, sent),
    problems = result and result.problems or {},
    problem = result and result.problem,
  }))
end

---The key that an address names, or nil.
local function keyOf(ctx, t)
  if not t.found then return nil end
  local key = {}
  for i, c in ipairs(t.keys) do
    local value = ctx.req.query["is." .. c.name]
    if not value then return nil end
    key[i] = { column = c, value = value }
  end
  return key
end

---What a row is called, for a title.
local function titleOf(t, row, key)
  local label = t.label and row[t.label.name].text
  if label and label:find("%S") then return #label > 80 and label:sub(1, 80):gsub("[\128-\255]*$", "") .. "…" or label end
  local values = {}
  for i, one in ipairs(key) do values[i] = one.value end
  return t.name .. " " .. table.concat(values, ", ")
end

---The key in one text, for the log.
local function keyText(key)
  local out = {}
  for i, one in ipairs(key) do out[i] = one.column.name .. "=" .. one.value end
  return table.concat(out, " ")
end

local function edit(ctx, t)
  local key = keyOf(ctx, t)
  local sent, was, result
  if key and ctx.req.method == "POST" then
    sent, was = sentFields(ctx)
    result = ctx.rows:update(t, key, sent, was)
    if result.changed then
      if #result.changed > 0 then
        log.logInfo("admin: changed a row", { table = t.name, row = keyText(key), columns = table.concat(result.changed, " ") })
      end
      local query = pages.asked(key)
      query[#query + 1] = { "done", "saved" }
      return go(ctx, pages.tablePath(t, "/row"), query)
    end
  end
  local row = key and ctx.rows:find(t, key)
  if not row then return missing(ctx) end
  local title = titleOf(t, row, key)
  local newMarks = marks(t, row)
  -- What was typed goes with what was there when typing began, except where the page now shows
  -- that this has changed.
  if was then
    for _, c in ipairs(t.columns) do
      if was[c.name] and not (result.problems and result.problems[c.name]) then newMarks[c.name] = was[c.name] end
    end
  end
  local done = ctx.req.query.done
  return page(ctx, result and 422 or 200, title, pages.form(ctx, t, {
    title = title,
    action = pages.link(ctx, pages.tablePath(t, "/row"), pages.asked(key)),
    delete = pages.link(ctx, pages.tablePath(t, "/delete"), pages.asked(key)),
    row = row,
    fields = fields(ctx, t, row, sent),
    marks = newMarks,
    problems = result and result.problems or {},
    problem = result and result.problem,
    notice = not result and (done == "saved" and "Saved." or done == "added" and "Added.") or nil,
    related = ctx.rows:related(t, row),
  }))
end

local function delete(ctx, t)
  local key = keyOf(ctx, t)
  local row = key and ctx.rows:find(t, key)
  if not row then return missing(ctx) end
  local result
  if ctx.req.method == "POST" then
    result = ctx.rows:delete(t, key)
    if not result.problem then
      if not result.gone then log.logInfo("admin: deleted a row", { table = t.name, row = keyText(key) }) end
      return go(ctx, pages.tablePath(t), { { "done", "deleted" } })
    end
  end
  local query = pages.asked(key)
  return page(ctx, result and 422 or 200, "Delete", pages.delete(ctx, t, titleOf(t, row, key),
    pages.link(ctx, pages.tablePath(t, "/delete"), query), pages.link(ctx, pages.tablePath(t, "/row"), query),
    ctx.rows:related(t, row), result and result.problem))
end

-- Requests ----------------------------------------------------------------------------------------

local function decode(text)
  return (text:gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

local function home(ctx)
  local all = {}
  for i, t in ipairs(ctx.tables) do all[i] = { table = t, count = ctx.rows:count(t) } end
  return page(ctx, 200, "Admin", pages.home(ctx, all))
end

local ACTIONS = { [""] = list, new = add, row = edit, delete = delete }

local function inside(ctx)
  if ctx.path == "/" then return home(ctx) end
  local name, what = ctx.path:match("^/table/([^/]+)/?([^/]*)$")
  local t = name and ctx.tables.byName[decode(name)]
  local action = ACTIONS[what or ""]
  if not (t and action) then return missing(ctx) end
  if ctx.req.method == "POST" and what == "" then return missing(ctx) end
  return action(ctx, t)
end

---Whether the visitor is on this computer, where nobody can listen.
local function isLocal(req)
  local name = (req.headers.host or ""):lower()
  return name:find("^localhost:?%d*$") ~= nil or name:find("^127%.%d+%.%d+%.%d+:?%d*$") ~= nil or name:find("^%[::1%]:?%d*$") ~= nil
end

local warned = {}

---@param tag string the database, such as "store/Blog"
---@param db table as `open` gives it
---@param spec { postgres: boolean?, tables: fun(): table[] }
---@param req table
---@param options { password: luajoon.Secret?, path: string?, hide: string[]?, show: string[]? }
function admin.answer(tag, db, spec, req, options)
  local base = (options.path or "/admin"):gsub("/+$", "")
  local path = req.rawPath or req.path
  if path:sub(1, #base) ~= base or not path:find("^/", #base + 1) and #path > #base then
    error("the admin page is at `" .. base .. "`, but was asked for `" .. req.path .. "`; name its place with `path`", 0)
  end
  local name = tag:match("[^/]*$")
  local ctx = { req = req, tag = tag, base = base, path = path:sub(#base + 1), version = styleVersion() }
  if ctx.path == "" then ctx.path = "/" end
  if not options.password then
    if not warned[tag] then
      warned[tag] = true
      log.logWarning("`" .. name .. ".admin` has no password, so nobody can use it")
    end
    return answer(404, "not found\n", "text/plain; charset=utf-8")
  end
  ctx.password = secret.reveal(options.password)
  if #ctx.password < SHORTEST then
    error("the password for `" .. name .. ".admin` needs at least " .. SHORTEST .. " characters", 0)
  end
  if req.method ~= "GET" and req.method ~= "HEAD" and req.method ~= "POST" then
    local out = answer(405, "this address doesn't take " .. req.method .. "\n", "text/plain; charset=utf-8")
    out.headers.Allow = "GET, POST"
    return out
  end
  if ctx.path == "/style.css" then
    local out = answer(200, pages.css, "text/css; charset=utf-8")
    out.headers["Cache-Control"] = "public, max-age=31536000, immutable"
    return out
  end
  if not web.sameSite(req) then return answer(403, "this came from another site\n", "text/plain; charset=utf-8") end
  -- What a server in front says; see `examples/bookmarks`.
  ctx.https = req.headers["x-forwarded-proto"] == "https"
  if not (ctx.https or isLocal(req)) then
    return page(ctx, 403, "Admin", pages.message(ctx, "This page needs https",
      "Otherwise others could read the password on its way. If the site has https, the server in front has to send `X-Forwarded-Proto: https`."))
  end
  if req.method == "POST" and ctx.path == "/login" then return logIn(ctx) end
  if not loggedIn(ctx) then
    if ctx.path == "/login" or ctx.path == "/logout" then ctx.path = "/" end
    local why = req.method == "POST"
      and "You are logged out, so nothing was saved. Log in in another tab, go back here and send it again." or nil
    return page(ctx, 401, "Admin", pages.login(ctx, wanted(ctx), why))
  end
  ctx.inside = true
  if ctx.path == "/login" then return go(ctx, "/") end
  if ctx.path == "/logout" then return req.method == "POST" and logOut(ctx) or go(ctx, "/") end
  ctx.rows = rows.new(db, spec.postgres)
  ctx.tables = rows.tables(spec.tables(), options)
  return inside(ctx)
end

return admin
