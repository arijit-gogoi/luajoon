-- The tables behind the admin pages of a database: what each column allows, and the SQL to read
-- and change rows. The names in that SQL come from the compiler, and every value is a `?`.
--
-- Values are texts here, as the database writes them, so that none loses digits on the way.

local auth = require("luajoon.auth")
local Effect = require("luajoon.effect")
local time = require("luajoon.time")

local rows = {}

---Rows on one page of a list.
rows.PAGE = 50
---How far to count, since counting all rows of a large table takes long.
rows.MOST = 1000
---How many rows a list to choose from can have.
rows.CHOICES = 200
---Letters of a value in a list.
local SHORT = 100

---Run `f`. Gives its value, or nil and what it failed with.
function rows.try(f, ...)
  local attempt = Effect.attempt(f, ...)
  local value = Effect.run(attempt)
  if attempt.failed then return nil, attempt.error end
  return value
end
local try = rows.try

local function fail(err) return Effect.run(Effect.fail(err)) end

-- Tables ------------------------------------------------------------------------------

---Columns that say best which row it is.
local NAMES = { "title", "name", "username", "handle", "display_name", "full_name", "email", "slug", "label", "subject" }

local function labelOf(t)
  for _, name in ipairs(NAMES) do
    local c = t.byName[name]
    if c and not c.secret and c.kind == "text" then return c end
  end
  for _, c in ipairs(t.columns) do
    if c.kind == "text" and not c.secret and not c.key and not c.link and not c.texts then return c end
  end
end

---What the compiler wrote about the tables, together with the program's options.
---@param tables table[] see src/check/admin.rs
---@param options { hide: string[]?, show: string[]? } each such as "users.pin"
function rows.tables(tables, options)
  local hide, show = {}, {}
  for _, name in ipairs(options.hide or {}) do hide[name] = true end
  for _, name in ipairs(options.show or {}) do show[name] = true end
  local all = { byName = {} }
  for i, t in ipairs(tables) do
    all[i], all.byName[t.name] = t, t
    t.byName, t.keys, t.back = {}, {}, {}
    for at, c in ipairs(t.columns) do
      c.at, t.byName[c.name] = at, c
      local name = t.name .. "." .. c.name
      c.secret = hide[name] or c.hidden and not show[name] or false
      if c.key then t.keys[#t.keys + 1] = c end
    end
  end
  -- What refers to a secret holds the same secret.
  local again = true
  while again do
    again = false
    for _, t in ipairs(tables) do
      for _, link in ipairs(t.links) do
        local c, target = t.byName[link.from], all.byName[link.table].byName[link.to]
        if target.secret and not c.secret then c.secret, again = true, true end
      end
    end
  end
  for _, t in ipairs(tables) do
    for _, link in ipairs(t.links) do
      local c, target = t.byName[link.from], all.byName[link.table]
      if not c.secret then
        c.link = c.link or { table = target, to = target.byName[link.to] }
        target.back[#target.back + 1] = { table = t, column = c, to = target.byName[link.to], delete = link.delete }
      end
    end
    -- Without all of its key, nothing says which row is meant.
    t.found = #t.keys > 0
    for _, c in ipairs(t.keys) do
      if c.secret or c.kind == "other" or c.kind == "bytes" then t.found = false end
    end
    for _, c in ipairs(t.columns) do
      c.fixed = c.made or c.secret or c.kind == "other" or c.kind == "bytes"
      if c.fixed and not c.made and not c.null and not c.default then t.needs = t.needs or c.name end
    end
  end
  for _, t in ipairs(tables) do t.label = labelOf(t) end
  return all
end

-- Values --------------------------------------------------------------------------------

---Hashes of passwords, wherever they are. Columns are hidden by their names, and this is for the
---ones whose names don't tell.
local function isHash(text)
  if not text:find("[$:{]") then return false end
  return text:find("%$argon2%w*%$[vm]=%d") ~= nil
    or text:find("%$2%l?%$%d%d%$" .. ("[%w./]"):rep(20)) ~= nil
    or text:find("^%$%w+%$%S+$") ~= nil
    or text:find("^scrypt[$:]%S+$") ~= nil
    or text:find("^pbkdf2%S*[$:]%S+$") ~= nil
    or text:find("^{%u+%d*}%S+$") ~= nil
end

---What a page can show of a value: its `text`, or that it is a `secret`, `bytes` or nothing.
local function cell(c, value)
  if value == nil then return { none = true } end
  if c.secret then return { secret = true } end
  if c.kind == "bytes" then return { bytes = value } end
  local size = value:match("^\1(%d+)$")
  if size then return { bytes = size } end
  if isHash(value) then return { secret = true } end
  if c.kind == "boolean" then value = value == "1" and "true" or value == "0" and "false" or value end
  return { text = value }
end

---The text that a browser would send back for a value.
local function shown(cell) return ((cell.text or ""):gsub("\r\n?", "\n")) end
rows.shown = shown

---Tells whether a value has changed since a page was made, without sending it twice.
function rows.mark(text) return auth.digest(text) end

local function isNumber(text)
  return text:find("^[-+]?%d*%.?%d*[eE]?[-+]?%d*$") ~= nil and tonumber(text) ~= nil
end

---Kinds that a condition can compare.
local function comparable(c) return not c.secret and c.kind ~= "other" and c.kind ~= "bytes" and c.kind ~= "json" end
rows.comparable = comparable

-- SQL -------------------------------------------------------------------------------------

---@class luajoon.AdminRows
local Rows = {}
Rows.__index = Rows

---@param db table a database, as `open` gives it
---@param postgres boolean?
function rows.new(db, postgres) return setmetatable({ db = db, postgres = postgres }, Rows) end

local function quoted(name) return '"' .. name:gsub('"', '""') .. '"' end

---SQL for the text of a column. What it must not show never leaves the database.
function Rows:text(c, from, short)
  local name = from .. "." .. quoted(c.name)
  if c.secret then return "CASE WHEN " .. name .. " IS NULL THEN NULL ELSE '' END" end
  local text
  if self.postgres then
    if c.kind == "bytes" then return "octet_length(" .. name .. ")::text" end
    text = name .. "::text"
  elseif c.kind ~= "text" then
    text = "CAST(" .. name .. " AS TEXT)"
  else
    text = "CASE WHEN typeof(" .. name .. ") = 'blob' THEN char(1) || length(" .. name .. ") ELSE CAST(" .. name .. " AS TEXT) END"
  end
  return short and "substr(" .. text .. ", 1, " .. SHORT + 1 .. ")" or text
end

---Run something with values from an address, which may not fit: `none` is for those.
function Rows:lenient(none, f)
  local result, err = try(f)
  if not err then return result end
  -- Postgres's codes for a value that isn't one of the column's type.
  if type(err.code) == "string" and err.code:sub(1, 2) == "22" then return none end
  return fail(err)
end

---A value to compare a column with. SQLite has 1 and 0 for booleans.
function Rows:value(one)
  if one.column.kind ~= "boolean" or self.postgres then return one.value end
  return one.value == "true" and 1 or 0
end

---Conditions as SQL.
local function where(conditions) return #conditions > 0 and " WHERE " .. table.concat(conditions, " AND ") or "" end

function Rows:conditions(t, filters, words, values)
  local all = {}
  for _, f in ipairs(filters) do
    all[#all + 1] = "t." .. quoted(f.column.name) .. " = ?"
    values[#values + 1] = self:value(f)
  end
  if words ~= "" then
    local any = {}
    local pattern = "%" .. words:gsub("[\\%%_]", "\\%0") .. "%"
    for _, c in ipairs(t.columns) do
      if not c.secret and c.kind == "text" then
        any[#any + 1] = self:text(c, "t") .. (self.postgres and " ILIKE" or " LIKE") .. " ? ESCAPE '\\'"
        values[#values + 1] = pattern
      elseif comparable(c) and (c.key or c.kind == "uuid" or c.link) then
        any[#any + 1] = self:text(c, "t") .. " = ?"
        values[#values + 1] = words
      end
    end
    all[#all + 1] = #any > 0 and "(" .. table.concat(any, " OR ") .. ")" or "1 = 0"
  end
  return where(all)
end

---How many rows there are, up to one more than MOST.
function Rows:count(t, filters)
  return self:lenient(0, function()
    local values = {}
    local inside = "SELECT 1 FROM " .. quoted(t.name) .. " t" .. self:conditions(t, filters or {}, "", values)
    return self.db.query("SELECT count(*) AS n FROM (" .. inside .. " LIMIT " .. rows.MOST + 1 .. ") s", values)[1].n
  end)
end

---One page of a table, and whether there are more rows after it.
---@param view table `filters`, `words`, `sort` (a column), `down`, `page`
function Rows:list(t, view)
  local columns, order, values = {}, {}, {}
  for _, c in ipairs(t.columns) do
    columns[#columns + 1] = self:text(c, "t", true) .. " AS c" .. c.at
    if c.link and c.link.table.label then
      local label = self:text(c.link.table.label, "r", true)
      columns[#columns + 1] = "(SELECT " .. label .. " FROM " .. quoted(c.link.table.name) .. " r WHERE r."
        .. quoted(c.link.to.name) .. " = t." .. quoted(c.name) .. " LIMIT 1) AS l" .. c.at
    end
  end
  if view.sort then order[1] = "t." .. quoted(view.sort.name) .. (view.down and " DESC" or "") end
  -- The newest first, which mostly have the highest keys.
  for _, c in ipairs(t.keys) do
    if comparable(c) and c ~= view.sort then order[#order + 1] = "t." .. quoted(c.name) .. " DESC" end
  end
  return self:lenient({ more = false }, function()
    local sql = "SELECT " .. table.concat(columns, ", ") .. " FROM " .. quoted(t.name) .. " t"
      .. self:conditions(t, view.filters, view.words, values)
      .. (#order > 0 and " ORDER BY " .. table.concat(order, ", ") or "")
      .. " LIMIT " .. rows.PAGE + 1 .. " OFFSET " .. ("%d"):format((view.page - 1) * rows.PAGE)
    local out = { more = false }
    for i, row in ipairs(self.db.query(sql, values)) do
      if i > rows.PAGE then
        out.more = true
      else
        out[i] = { cells = {}, labels = {} }
        for _, c in ipairs(t.columns) do
          out[i].cells[c.name] = cell(c, row["c" .. c.at])
          if c.link and c.link.table.label then out[i].labels[c.name] = cell(c.link.table.label, row["l" .. c.at]) end
        end
      end
    end
    return out
  end)
end

---@param from string "t." or nothing
function Rows:keyed(key, values, from)
  local all = {}
  for i, one in ipairs(key) do
    all[i] = from .. quoted(one.column.name) .. " = ?"
    values[#values + 1] = self:value(one)
  end
  return where(all)
end

---The cells of one row by the names of the columns, or nil.
---@param key { column: table, value: string }[]
function Rows:find(t, key, lock)
  local columns, values = {}, {}
  for i, c in ipairs(t.columns) do columns[i] = self:text(c, "t") .. " AS c" .. i end
  return self:lenient(nil, function()
    local row = self.db.query("SELECT " .. table.concat(columns, ", ") .. " FROM " .. quoted(t.name) .. " t"
      .. self:keyed(key, values, "t.") .. (lock and self.postgres and " FOR UPDATE" or ""), values)[1]
    if not row then return nil end
    local out = {}
    for _, c in ipairs(t.columns) do out[c.name] = cell(c, row["c" .. c.at]) end
    return out
  end)
end

---The rows that a column can refer to, each with `value` and `label`, or nil if there are too many.
function Rows:choices(c)
  local target, to = c.link.table, c.link.to
  if to.secret then return nil end
  local label = target.label and self:text(target.label, "t", true) or "NULL"
  local found = self.db.query("SELECT " .. self:text(to, "t") .. " AS value, " .. label .. " AS label FROM " .. quoted(target.name)
    .. " t WHERE t." .. quoted(to.name) .. " IS NOT NULL ORDER BY 2, 1 LIMIT " .. rows.CHOICES + 1, {})
  if #found > rows.CHOICES then return nil end
  local out = {}
  for i, row in ipairs(found) do
    out[i] = { value = row.value, label = target.label and cell(target.label, row.label) or { none = true } }
  end
  return out
end

---What the row is called that a value of `c` refers to.
function Rows:labelFor(c, value)
  local target = c.link.table
  if not target.label then return nil end
  return self:lenient(nil, function()
    local row = self.db.query("SELECT " .. self:text(target.label, "t", true) .. " AS label FROM " .. quoted(target.name)
      .. " t WHERE t." .. quoted(c.link.to.name) .. " = ?", { value })[1]
    return row and cell(target.label, row.label)
  end)
end

---The tables whose rows refer to this one, with how many do.
function Rows:related(t, row)
  local out = {}
  for _, back in ipairs(t.back) do
    local value = row[back.to.name].text
    local filter = { column = back.column, value = value }
    local count = value and self:count(back.table, { filter }) or 0
    out[#out + 1] = { table = back.table, column = back.column, delete = back.delete, count = count, filter = filter }
  end
  return out
end

-- Changes -----------------------------------------------------------------------------------

---Stands for null in a statement.
local NULL = {}
---The database fills in what a new row leaves out.
local LEAVE = {}

---What to write for a text from a form, or nil and what is wrong with it.
---@param old table? the cell that it replaces; none for a new row
function Rows:read(c, text, old)
  if text == "" then
    if not old and c.default then return LEAVE end
    if c.null then return NULL end
    if c.kind == "text" and not c.texts and (c.default or old and old.text == "") then return "" end
    return nil, "can't be empty"
  end
  if c.texts then
    for _, one in ipairs(c.texts) do
      if one == text then return text end
    end
    return nil, "must be one of these"
  end
  local kind = c.kind
  if kind == "boolean" then
    if text ~= "true" and text ~= "false" then return nil, "must be yes or no" end
    if self.postgres then return text end
    return text == "true" and 1 or 0
  end
  if kind == "text" or kind == "json" then return text end
  text = text:match("^%s*(.-)%s*$")
  if kind == "number" and not isNumber(text) then return nil, "must be a number" end
  if kind == "integer" and not text:find("^[-+]?%d+$") then return nil, "must be a whole number" end
  -- SQLite would take any text.
  if kind == "date" and not (time.parseDate(text) or self.postgres) then
    return nil, "must be a date such as 2026-12-24"
  end
  if kind == "time" and not self.postgres then
    local moment = time.parseTime(text)
    if not moment then return nil, "must be a time such as 2026-12-24T21:31:52Z" end
    return moment:text()
  end
  return text
end

---Why the database refused a change, for people, or nil if something else went wrong.
local function refused(err)
  local message = tostring(err.message)
  local code = type(err.code) == "string" and err.code or ""
  if code == "23505" or message:find("UNIQUE constraint failed", 1, true) then
    return "Another row has this already. " .. message
  end
  if code == "23503" or message:find("FOREIGN KEY constraint failed", 1, true) then
    return "Rows of other tables have to fit too. " .. message
  end
  local group = code:sub(1, 2)
  if group == "22" or group == "23" or group == "44" or code == "P0001" or message:find("constraint failed", 1, true)
    or message:find("datatype mismatch", 1, true) then
    return "The database refused this. " .. message
  end
end

---Make a change as a whole. Gives what `body` does, or `{ problem }` if the database refuses.
function Rows:change(body)
  local result, err = try(self.db.transaction, body)
  if not err then return result end
  local problem = refused(err)
  if problem then return { problem = problem } end
  return fail(err)
end

---Write what someone has changed in a row, and nothing else, so that two people can work on the
---same one. Gives `gone`, `problem`, `problems` by column, or the `changed` columns.
---@param sent table<string, string> by column, what the form sent
---@param marks table<string, string> by column, `mark` of what the form showed
function Rows:update(t, key, sent, marks)
  return self:change(function()
    local row = self:find(t, key, true)
    if not row then return { gone = true } end
    local sets, values, changed, problems = {}, {}, {}, {}
    for _, c in ipairs(t.columns) do
      local text, old = sent[c.name], row[c.name]
      if text and not c.fixed and not c.key and not old.secret and not old.bytes then
        text = text:gsub("\r\n?", "\n")
        local now = shown(old)
        if rows.mark(text) ~= marks[c.name] and text ~= now then
          local value, problem = self:read(c, text, old)
          if rows.mark(now) ~= marks[c.name] then
            problem = "has changed in the meantime" .. (now == "" and ", to nothing" or #now <= 100 and ", to: " .. now or "")
              .. ". Save again to replace that"
          end
          if problem then
            problems[c.name], problems.any = problem, true
          else
            sets[#sets + 1] = quoted(c.name) .. " = " .. (value == NULL and "NULL" or "?")
            if value ~= NULL then values[#values + 1] = value end
            changed[#changed + 1] = c.name
          end
        end
      end
    end
    if problems.any then return { problems = problems, row = row } end
    if #sets > 0 then
      local condition = self:keyed(key, values, "")
      self.db.execute("UPDATE " .. quoted(t.name) .. " SET " .. table.concat(sets, ", ") .. condition, values)
    end
    return { changed = changed }
  end)
end

---Add a row. Gives `problem`, `problems` by column, or the `key` of the new row if it has one.
function Rows:insert(t, sent)
  return self:change(function()
    local names, marks, values, problems = {}, {}, {}, {}
    for _, c in ipairs(t.columns) do
      if not c.fixed then
        local text = (sent[c.name] or ""):gsub("\r\n?", "\n")
        local value, problem = self:read(c, text)
        if problem then
          problems[c.name], problems.any = problem, true
        elseif value ~= LEAVE then
          names[#names + 1] = quoted(c.name)
          marks[#marks + 1] = value == NULL and "NULL" or "?"
          if value ~= NULL then values[#values + 1] = value end
        end
      end
    end
    if problems.any then return { problems = problems } end
    local returning = {}
    for i, c in ipairs(t.found and t.keys or {}) do
      returning[i] = self:text(c, quoted(t.name)) .. " AS k" .. i
    end
    local sql = "INSERT INTO " .. quoted(t.name)
      .. (#names > 0 and " (" .. table.concat(names, ", ") .. ") VALUES (" .. table.concat(marks, ", ") .. ")" or " DEFAULT VALUES")
      .. " RETURNING " .. (#returning > 0 and table.concat(returning, ", ") or "1 AS k1")
    local new = self.db.query(sql, values)[1]
    if not (new and t.found) then return {} end
    local key = {}
    for i, c in ipairs(t.keys) do key[i] = { column = c, value = new["k" .. i] } end
    return { key = key }
  end)
end

---Gives `gone`, `problem` or nothing.
function Rows:delete(t, key)
  return self:change(function()
    local values = {}
    local condition = self:keyed(key, values, "")
    return { gone = self.db.execute("DELETE FROM " .. quoted(t.name) .. condition, values) == 0 }
  end)
end

return rows
