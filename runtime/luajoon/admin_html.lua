-- What the admin pages of a database look like. admin.lua says which one to show.

local html = require("luajoon.html")
local rows = require("luajoon.admin_rows")

local pages = {}

---HTML with a value for each `%s`. Texts are escaped, HTML stays, and a list is one after the other.
local function h(template, ...)
  local values, at = { ... }, 0
  return html.make((template:gsub("%%s", function()
    at = at + 1
    return html.text(values[at])
  end)))
end

local function each(list, body)
  local out = {}
  for i, item in ipairs(list) do out[i] = body(item, i) end
  return out
end

pages.css = [[
:root {
  color-scheme: light dark;
  --paper: #f7f7f5; --card: #fff; --ink: #20211f; --soft: #62645d; --line: #dcdcd5;
  --accent: #1f5fbf; --on-accent: #fff; --bad: #a3271f; --good: #1c6b3c;
}
@media (prefers-color-scheme: dark) {
  :root {
    --paper: #161716; --card: #1f201f; --ink: #e9e9e4; --soft: #a2a49b; --line: #363833;
    --accent: #8ab4f8; --on-accent: #10192a; --bad: #f29b92; --good: #83cf9f;
  }
}
* { box-sizing: border-box; }
body { margin: 0; background: var(--paper); color: var(--ink); font: 1rem/1.5 system-ui, sans-serif; }
a { color: var(--accent); }
h1, h2, p, ul { margin: 0; }
h1 { font-size: 1.4rem; line-height: 1.3; overflow-wrap: anywhere; }
h2 { font-size: 1.05rem; margin: 2rem 0 .6rem; }
header, main { max-width: 72rem; margin: 0 auto; padding: .9rem 1rem; }
main { padding-bottom: 4rem; }
header { display: flex; align-items: center; gap: 1rem; }
header a { color: var(--soft); text-decoration: none; }
header form { margin-left: auto; }
.bar { display: flex; flex-wrap: wrap; align-items: center; gap: .75rem; margin-bottom: 1rem; }
.bar h1 { margin-right: auto; }
.soft { color: var(--soft); }
input, select, textarea, button, .button {
  font: inherit; color: inherit; background: var(--card);
  border: 1px solid var(--line); border-radius: 8px; padding: .5rem .7rem;
}
button, .button { display: inline-block; cursor: pointer; text-decoration: none; }
.main { background: var(--accent); border-color: var(--accent); color: var(--on-accent); font-weight: 600; }
.bad { border-color: var(--bad); color: var(--bad); }
:focus-visible { outline: 2px solid var(--accent); outline-offset: 2px; }
.list { list-style: none; padding: 0; border: 1px solid var(--line); border-radius: 12px; background: var(--card); }
.list li + li { border-top: 1px solid var(--line); }
.list a { display: flex; justify-content: space-between; gap: 1rem; padding: .7rem 1rem; color: inherit; text-decoration: none; }
.list a:hover { color: var(--accent); }
.scroll { overflow-x: auto; border: 1px solid var(--line); border-radius: 12px; background: var(--card); }
table { border-collapse: collapse; width: 100%; font-size: .925rem; }
th, td { padding: .5rem .8rem; text-align: left; vertical-align: top; white-space: nowrap; }
td { max-width: 22rem; overflow: hidden; text-overflow: ellipsis; border-top: 1px solid var(--line); }
th a { color: inherit; text-decoration: none; }
th a:hover { text-decoration: underline; }
.number { text-align: right; font-variant-numeric: tabular-nums; }
.form { display: grid; gap: 1.1rem; padding: 1.25rem; border: 1px solid var(--line); border-radius: 12px; background: var(--card); }
.field { display: grid; gap: .3rem; }
.field label, .field .name { font-weight: 600; }
.field input, .field select, .field textarea { width: 100%; background: var(--paper); }
.field select { max-width: 24rem; }
textarea { resize: vertical; field-sizing: content; max-height: 30rem; }
.effects { margin: .75rem 0 1.25rem; padding-left: 1.2rem; }
.hint { color: var(--soft); font-size: .875rem; overflow-wrap: anywhere; }
.wrong, .alert { color: var(--bad); overflow-wrap: anywhere; }
.alert, .notice { padding: .6rem .9rem; margin-bottom: 1rem; border: 1px solid; border-radius: 8px; }
.notice { color: var(--good); }
.value { overflow-wrap: anywhere; white-space: pre-wrap; }
.narrow { max-width: 24rem; margin: 10vh auto 0; }
.pages { display: flex; justify-content: space-between; margin-top: 1rem; }
]]

-- Addresses ----------------------------------------------------------------------------

---An address below the admin page. `query` is a list of names and values.
local function link(ctx, path, query)
  local out = {}
  for i, one in ipairs(query or {}) do out[i] = html.addressPart(one[1]) .. "=" .. html.addressPart(tostring(one[2])) end
  return ctx.base .. path .. (#out > 0 and "?" .. table.concat(out, "&") or "")
end
pages.link = link

local function tablePath(t, rest) return "/table/" .. html.addressPart(t.name) .. (rest or "") end
pages.tablePath = tablePath

---`{ column, value }` as `is.<column>=<value>`, for a row and for a filter.
local function asked(key)
  return each(key, function(one) return { "is." .. one.column.name, one.value } end)
end
pages.asked = asked

---Where a row is, or nil if nothing says which one it is.
local function rowLink(ctx, t, cells)
  if not t.found then return nil end
  local key = {}
  for i, c in ipairs(t.keys) do
    local text = cells[c.name].text
    if not text then return nil end
    key[i] = { column = c, value = text }
  end
  return link(ctx, tablePath(t, "/row"), asked(key))
end

-- Parts --------------------------------------------------------------------------------------

---@param ctx { base: string, version: string, inside: boolean }
function pages.page(ctx, title, body)
  local out = h([[<!DOCTYPE html><html lang="en"><head><meta charset="utf-8"><title>%s</title>]]
    .. [[<meta name="viewport" content="width=device-width, initial-scale=1"><meta name="robots" content="noindex">]]
    .. [[<link rel="stylesheet" href="%s"></head><body>%s<main>%s</main></body></html>]],
    title, link(ctx, "/style.css", { { "v", ctx.version } }),
    ctx.inside and h([[<header><a href="%s">Admin</a><form method="post" action="%s"><button>Log out</button></form></header>]],
      link(ctx, "/"), link(ctx, "/logout")) or "", body)
  return out
end

function pages.login(ctx, after, problem)
  return h([[<form class="form narrow" method="post" action="%s"><h1>Admin</h1>%s<input type="hidden" name="next" value="%s">]]
    .. [[<div class="field"><label for="password">Password</label>]]
    .. [[<input id="password" name="password" type="password" autocomplete="current-password" required autofocus></div>]]
    .. [[<button class="main">Log in</button></form>]],
    link(ctx, "/login"), problem and h([[<p class="wrong" role="alert">%s</p>]], problem) or "", after)
end

function pages.message(ctx, title, text)
  return h([[<h1>%s</h1><p class="soft">%s</p><p><a href="%s">All tables</a></p>]], title, text, link(ctx, "/"))
end

local function many(count) return count > rows.MOST and "more than " .. rows.MOST or tostring(count) end

---@param all { table: table, count: integer }[]
function pages.home(ctx, all)
  return h([[<div class="bar"><h1>Tables</h1></div><ul class="list">%s</ul>]], each(all, function(one)
    return h([[<li><a href="%s"><span>%s</span><span class="soft">%s</span></a></li>]],
      link(ctx, tablePath(one.table)), one.table.name, (one.table.view and "view, " or "") .. many(one.count))
  end))
end

---The first letters of a value, in one line.
local function brief(cell)
  if cell.none then return h([[<span class="soft">–</span>]]) end
  if cell.secret then return h([[<span class="soft">hidden</span>]]) end
  if cell.bytes then return h([[<span class="soft">%s bytes</span>]], cell.bytes) end
  local text, letters = cell.text, 0
  for at = 1, #text do
    local byte = text:byte(at)
    if byte < 128 or byte >= 192 then letters = letters + 1 end
    if letters > 100 then
      text = text:sub(1, at - 1) .. "…"
      break
    end
  end
  return text
end

-- Lists ---------------------------------------------------------------------------------------

---@param view table see `Rows:list`
function pages.list(ctx, t, view, found, notice)
  local function here(changes)
    local query = asked(view.filters)
    if view.words ~= "" then query[#query + 1] = { "q", view.words } end
    local sort, down, page = view.sort, view.down, changes.page or 1
    if changes.sort then sort, down = changes.sort, changes.down end
    if sort then query[#query + 1] = { "sort", sort.name } end
    if sort and down then query[#query + 1] = { "down", "1" } end
    if page > 1 then query[#query + 1] = { "page", ("%d"):format(page) } end
    return link(ctx, tablePath(t), query)
  end

  local head = each(t.columns, function(c)
    if not rows.comparable(c) then return h("<th>%s</th>", c.name) end
    local now = view.sort == c
    local mark = now and (view.down and " ↓" or " ↑") or ""
    return h([[<th%s><a href="%s">%s</a></th>]], h(now and (view.down and [[ aria-sort="descending"]] or [[ aria-sort="ascending"]]) or ""),
      here({ sort = c, down = now and not view.down }), c.name .. mark)
  end)
  local body = each(found, function(row)
    local to = rowLink(ctx, t, row.cells)
    return h("<tr>%s</tr>", each(t.columns, function(c, i)
      local cell, label = row.cells[c.name], row.labels[c.name]
      local value = brief(cell)
      if label and label.text then value = brief(label) end
      if i == 1 and to then
        value = h([[<a href="%s">%s</a>]], to, value)
      elseif c.link and cell.text and c.link.table.found and #c.link.table.keys == 1 and c.link.to.key then
        value = h([[<a href="%s">%s</a>]],
          link(ctx, tablePath(c.link.table, "/row"), asked({ { column = c.link.to, value = cell.text } })), value)
      end
      return h((c.kind == "number" or c.kind == "integer") and not label and [[<td class="number">%s</td>]] or "<td>%s</td>", value)
    end))
  end)

  local hidden = each(view.filters, function(f)
    return h([[<input type="hidden" name="%s" value="%s">]], "is." .. f.column.name, f.value)
  end)
  local filters = each(view.filters, function(f) return h([[<span class="soft">%s</span>]], f.column.name .. ": " .. f.value) end)
  local new = not t.view and not t.needs and h([[<a class="button main" href="%s">New row</a>]],
    link(ctx, tablePath(t, "/new"), asked(view.filters))) or ""
  local none = #found == 0 and h([[<p class="soft">Nothing here.</p>]])
  return h([[%s<div class="bar"><h1>%s</h1>%s<form role="search">%s<input type="search" name="q" value="%s" aria-label="Search %s" placeholder="Search">]]
    .. [[ <button>Search</button></form>%s</div>%s]]
    .. [[<nav class="pages"><span>%s</span><span>%s</span></nav>]],
    notice and h([[<p class="notice" role="status">%s</p>]], notice) or "", t.name,
    #view.filters > 0 and h([[%s <a href="%s">Show all</a>]], filters, link(ctx, tablePath(t))) or "",
    hidden, view.words, t.name, new,
    none or h([[<div class="scroll"><table><thead><tr>%s</tr></thead><tbody>%s</tbody></table></div>]], head, body),
    view.page > 1 and h([[<a href="%s">Back</a>]], here({ page = view.page - 1 })) or "",
    found.more and h([[<a href="%s">More</a>]], here({ page = view.page + 1 })) or "")
end

-- Forms ------------------------------------------------------------------------------------------

---A list to choose from. A value that isn't in it stays possible, or saving would lose it.
local function select(id, c, text, options, blank)
  local there = false
  for _, one in ipairs(options) do there = there or one[1] == text end
  if text ~= "" and not there then table.insert(options, 1, { text, text }) end
  if blank or text == "" then table.insert(options, 1, { "", blank or "" }) end
  return h([[<select id="%s" name="f.%s"%s>%s</select>]], id, c.name, h(blank and "" or " required"), each(options, function(one)
    return h([[<option value="%s"%s>%s</option>]], one[1], h(one[1] == text and " selected" or ""), one[2])
  end))
end

---@param field { text: string, choices: table?, label: table?, blank: string?, required: boolean }
local function input(ctx, id, c, field)
  local text, required = field.text, h(field.required and " required" or "")
  if c.texts then
    return select(id, c, text, each(c.texts, function(one) return { one, one } end), field.blank)
  elseif c.kind == "boolean" then
    return select(id, c, text, { { "true", "yes" }, { "false", "no" } }, field.blank)
  elseif field.choices then
    return select(id, c, text, each(field.choices, function(one)
      return { one.value, one.label.text and brief(one.label) .. " (" .. one.value .. ")" or one.value }
    end), field.blank)
  end
  local plain = [[<input id="%s" name="f.%s" value="%s" placeholder="%s"%s%s>]]
  if c.link then
    return h(plain .. [[<span class="hint">%s<a href="%s">Look it up in %s</a></span>]], id, c.name, text, field.blank or "", required, "",
      field.label and field.label.text and h("%s. ", brief(field.label)) or "", link(ctx, tablePath(c.link.table)), c.link.table.name)
  elseif c.kind == "number" then
    return h(plain, id, c.name, text, field.blank or "", required, h([[ inputmode="decimal"]]))
  elseif c.kind == "integer" then
    return h(plain, id, c.name, text, field.blank or "", required, h([[ inputmode="numeric"]]))
  elseif c.kind == "date" and (text == "" or text:find("^%d%d%d%d%-%d%d%-%d%d$")) then
    -- A browser would show nothing for any other text, and send that.
    return h(plain, id, c.name, text, field.blank or "", required, h([[ type="date"]]))
  elseif c.kind == "time" then
    return h(plain, id, c.name, text, field.blank or "2026-12-24T21:31:52Z", required, "")
  elseif c.kind == "text" and (c.key or c.link) or c.kind == "uuid" or c.kind == "date" then
    return h(plain, id, c.name, text, field.blank or "", required, "")
  end
  -- Browsers drop the first line break.
  return h([[<textarea id="%s" name="f.%s" rows="%s" placeholder="%s"%s>]] .. "\n" .. [[%s</textarea>]], id, c.name,
    c.kind == "json" and 4 or (#text > 80 or text:find("\n", 1, true)) and 6 or 1, field.blank or "", required, text)
end

---@param form table `row` with the cells, nil for a new one; `fields`, `problems` and `marks` by column
function pages.form(ctx, t, form)
  local row = form.row
  local fields = each(t.columns, function(c, i)
    local field, id, problem = form.fields[c.name], "c" .. i, form.problems[c.name]
    if not field then
      -- A new row gets these from the database.
      if not row then return "" end
      local cell = row[c.name]
      local value = cell.text and h("%s", cell.text) or brief(cell)
      return h([[<div class="field"><span class="name">%s</span><span class="value">%s</span></div>]], c.name, value)
    end
    return h([[<div class="field"><label for="%s">%s</label>%s%s%s</div>]], id, c.name, input(ctx, id, c, field),
      form.marks and h([[<input type="hidden" name="was.%s" value="%s">]], c.name, form.marks[c.name]) or "",
      problem and h([[<span class="wrong" role="alert">%s</span>]], c.name .. " " .. problem) or "")
  end)
  local related = form.related and #form.related > 0 and h([[<h2>Rows that refer to this one</h2><ul class="list">%s</ul>]],
    each(form.related, function(one)
      return h([[<li><a href="%s"><span>%s</span><span class="soft">%s</span></a></li>]],
        link(ctx, tablePath(one.table), one.filter.value and asked({ one.filter }) or {}),
        one.table.name .. ", by " .. one.column.name, many(one.count))
    end)) or ""
  return h([[%s%s<div class="bar"><h1>%s</h1><a href="%s">%s</a></div>]]
    .. [[<form class="form" method="post" action="%s">%s<div>%s</div></form>%s%s]],
    form.notice and h([[<p class="notice" role="status">%s</p>]], form.notice) or "",
    form.problem and h([[<p class="alert" role="alert">%s</p>]], form.problem) or "",
    form.title, link(ctx, tablePath(t)), "All of " .. t.name, form.action, fields,
    next(form.fields) and h([[<button class="main">%s</button>]], row and "Save" or "Add") or "", related,
    row and h([[<h2>Delete</h2><p><a class="button bad" href="%s">Delete this row</a></p>]], form.delete) or "")
end

---Asks before a row is deleted, and says what else that changes.
function pages.delete(ctx, t, title, action, back, related, problem)
  local effects = {}
  for _, one in ipairs(related) do
    if one.count > 0 then
      local what = one.table.name .. ": " .. many(one.count) .. (one.count == 1 and " row " or " rows ")
      if one.delete == "CASCADE" then
        what = what .. "will be deleted too, with everything that is deleted with them"
      elseif one.delete == "SET NULL" or one.delete == "SET DEFAULT" then
        what = what .. "will lose this " .. one.column.name
      else
        what = what .. "by " .. one.column.name .. ", so the database will refuse until they are gone or changed"
      end
      effects[#effects + 1] = h("<li>%s</li>", what)
    end
  end
  return h([[%s<h1>Delete %s?</h1><p class="soft">This is from %s, and it can't be undone.</p><ul class="effects">%s</ul>]]
    .. [[<form method="post" action="%s"><p><button class="bad">Delete</button> <a class="button" href="%s">Keep it</a></p></form>]],
    problem and h([[<p class="alert" role="alert">%s</p>]], problem) or "", title, t.name, effects, action, back)
end

return pages
