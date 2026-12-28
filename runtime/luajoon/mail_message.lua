-- What a mail looks like on its way: its addresses, its HTML and the same as text, and the
-- format that mail servers take (RFC 5322 and MIME).

local html = require("luajoon.html")
local time = require("luajoon.time")

local message = {}

---Letters in a line of a header or of text. Longer ones may be cut on the way.
local WIDTH = 76

-- Encodings -------------------------------------------------------------------------------

local DIGITS = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

---@param text string
---@return string
function message.base64(text)
  return (text:gsub("..?.?", function(part)
    local a, b, c = part:byte(1, 3)
    local n = a * 65536 + (b or 0) * 256 + (c or 0)
    local out = ""
    for i = 3, 0, -1 do
      local digit = math.floor(n / 64 ^ i) % 64
      out = out .. DIGITS:sub(digit + 1, digit + 1)
    end
    return out:sub(1, #part + 1) .. ("="):rep(3 - #part)
  end))
end

---Text of any kind as short lines of ASCII. `text` has line breaks as `\n`.
local function quotedPrintable(text)
  local out = {}
  for line in (text .. "\n"):gmatch("(.-)\n") do
    line = line:gsub("[^\32-\60\62-\126\t]", function(c) return ("=%02X"):format(c:byte()) end)
    -- Spaces at the end get lost on the way.
    line = line:gsub("[ \t]$", function(c) return ("=%02X"):format(c:byte()) end)
    while #line > WIDTH do
      local cut = WIDTH - 1
      -- Not inside of `=C3`.
      if line:sub(cut, cut) == "=" then cut = cut - 1 elseif line:sub(cut - 1, cut - 1) == "=" then cut = cut - 2 end
      out[#out + 1] = line:sub(1, cut) .. "="
      line = line:sub(cut + 1)
    end
    out[#out + 1] = line
  end
  return table.concat(out, "\r\n")
end

---Text in a header, in parts if it isn't plain ASCII. No part ends inside of a letter.
local function encoded(text)
  if not text:find("[^\32-\126]") and not text:find("=?", 1, true) and not text:find(("%S"):rep(WIDTH)) then return text end
  local words, word = {}, ""
  for letter in text:gmatch("[%z\1-\127\192-\255][\128-\191]*") do
    if #word + #letter > 42 then
      words[#words + 1] = word
      word = ""
    end
    word = word .. letter
  end
  words[#words + 1] = word
  for i, part in ipairs(words) do words[i] = "=?UTF-8?B?" .. message.base64(part) .. "?=" end
  return table.concat(words, " ")
end

---A header on as many lines as it needs.
local function header(name, value)
  local lines, line = {}, name .. ":"
  for word in value:gmatch("%S+") do
    if #line + 1 + #word > WIDTH and line:find("%S") and line ~= name .. ":" then
      lines[#lines + 1] = line
      line = ""
    end
    line = line .. " " .. word
  end
  lines[#lines + 1] = line
  return table.concat(lines, "\r\n") .. "\r\n"
end

---Text without line breaks, with which it could add headers of its own.
local function oneLine(text) return (text:gsub("[%c%s]+", " "):match("^ ?(.-) ?$")) end

-- Addresses -------------------------------------------------------------------------------

---@class luajoon.Address
---@field email string
---@field name string? for people
---@field text string as people read it
---@field written string for a header

---Read `ann@example.com` or `Ann Lee <ann@example.com>`. The name can be anything that a
---person has typed, since only what is in the last `<...>` counts.
---@param text string
---@return luajoon.Address?
function message.address(text)
  if text:find("%c") then return nil end
  local name, email = text:match("^(.*)<([^<>]*)>%s*$")
  email = (email or text):match("^%s*(.-)%s*$")
  local user, domain = email:match("^([%w!#$%%&'*+/=?^_`{|}~.-]+)@([%w.-]+)$")
  if not user or #user > 64 or #email > 254 then return nil end
  for _, part in ipairs({ user, domain }) do
    if part:find("^%.") or part:find("%.$") or part:find("..", 1, true) then return nil end
  end
  if domain:find("^%-") then return nil end
  name = name and oneLine(name):gsub('^"(.*)"$', "%1")
  if not name or name == "" then return { email = email, text = email, written = email } end
  local written = encoded(name)
  if written == name and name:find("[^%w !#$%%&'*+/=?^_`{|}~-]") then
    written = '"' .. name:gsub('[\\"]', "\\%0") .. '"'
  end
  return { email = email, name = name, text = name .. " <" .. email .. ">", written = written .. " <" .. email .. ">" }
end

---@param all luajoon.Address[]
function message.texts(all)
  local out = {}
  for i, one in ipairs(all) do out[i] = one.text end
  return out
end

-- HTML ------------------------------------------------------------------------------------

---Elements whose content isn't text to read, nor has it tags inside.
local SILENT = { style = true, script = true, title = true }

---Go through HTML: `onTag(tag, name, closes)` gets each tag as it stands, and `onText(text)` what is
---between them. What they give replaces it.
local function walk(source, onTag, onText)
  local out, at = {}, 1
  local function add(text) if text then out[#out + 1] = text end end
  while at <= #source do
    local open = source:find("<[%a/!]", at)
    if (open or #source + 1) > at then add(onText(source:sub(at, (open or 0) - 1))) end
    if not open then break end
    if source:sub(open, open + 3) == "<!--" then
      local _, stop = source:find("-->", open + 4, true)
      at = (stop or #source) + 1
      add(source:sub(open, at - 1))
    else
      -- A `>` in quotes doesn't end the tag.
      local stop = open + 1
      while true do
        stop = source:find("[>\"']", stop)
        local c = stop and source:sub(stop, stop)
        if not stop or c == ">" then break end
        stop = source:find(c, stop + 1, true)
        if not stop then break end
        stop = stop + 1
      end
      stop = stop or #source
      local tag = source:sub(open, stop)
      local slash, name = tag:match("^<(/?)([%w-]*)")
      name = name:lower()
      add(onTag(tag, name, slash == "/"))
      at = stop + 1
      if SILENT[name] and slash == "" then
        -- What is inside goes along with the closing tag.
        local close = source:lower():find("</" .. name, at, true) or #source + 1
        add(source:sub(at, close - 1))
        at = close
      end
    end
  end
  return table.concat(out)
end

---Put the address of the site in front of links that begin with `/`, since a mail has none.
local function absolute(source, site)
  return walk(source, function(tag)
    return (tag:gsub("(%s)(%a+)=(['\"])/([^'\"]?)", function(space, name, quote, next)
      name = name:lower()
      if name ~= "href" and name ~= "src" and name ~= "action" or next == "/" then return nil end
      if not site then
        error("a mail has a link that begins with `/`, so `mailer` needs `site`, such as \"https://notes.example\"", 0)
      end
      return space .. name .. "=" .. quote .. html.text(site) .. "/" .. next
    end))
  end, function(text) return text end)
end

local NAMED = { amp = "&", lt = "<", gt = ">", quot = '"', apos = "'", nbsp = " ", ndash = "–", mdash = "—",
  hellip = "…", copy = "©", middot = "·", bull = "•", laquo = "«", raquo = "»", rarr = "→", larr = "←",
  lsquo = "‘", rsquo = "’", ldquo = "“", rdquo = "”", times = "×", shy = "", zwnj = "" }

local function character(code)
  if not code or code < 32 or code > 0x10FFFF or code >= 0xD800 and code < 0xE000 then return " " end
  if code < 0x80 then return string.char(code) end
  if code < 0x800 then return string.char(0xC0 + math.floor(code / 64), 0x80 + code % 64) end
  if code < 0x10000 then
    return string.char(0xE0 + math.floor(code / 4096), 0x80 + math.floor(code / 64) % 64, 0x80 + code % 64)
  end
  return string.char(0xF0 + math.floor(code / 262144), 0x80 + math.floor(code / 4096) % 64,
    0x80 + math.floor(code / 64) % 64, 0x80 + code % 64)
end

local function unescape(text)
  return (text:gsub("&(#?)(%w+);", function(number, name)
    if number == "" then return NAMED[name] end
    local hex = name:match("^[xX](%x+)$")
    if hex then return character(tonumber(hex, 16)) end
    return name:find("^%d+$") and character(tonumber(name)) or nil
  end))
end

local function attribute(tag, name)
  local value = tag:match("%s" .. name .. '="([^"]*)"') or tag:match("%s" .. name .. "='([^']*)'")
  return value and unescape(value)
end

---How many line breaks go around an element. Others don't start a new line.
local BREAKS = {}
for name in ("p h1 h2 h3 h4 h5 h6 ul ol table blockquote pre hr dl figure"):gmatch("%S+") do BREAKS[name] = 2 end
for name in ("div li tr section article header footer main nav aside address dt dd figcaption body form"):gmatch("%S+") do
  BREAKS[name] = 1
end

---HTML as text, for mail programs that show no HTML.
---@param source string
---@return string
function message.toText(source)
  local out, breaks, space, verbatim, link = {}, 0, false, 0, nil
  local lists = {}
  local fresh = false -- right after the `-` of a list's item, whose text goes on that line
  local function put(text)
    if out[1] and breaks > 0 then out[#out + 1] = ("\n"):rep(breaks) elseif out[1] and space then out[#out + 1] = " " end
    breaks, space, fresh = 0, false, false
    out[#out + 1] = text
    if link then link.shown = link.shown .. text end
  end
  local body = source:match("<body.*") or source
  walk(body, function(tag, name, closes)
    if name == "br" then
      breaks = breaks + 1
      space = false
    elseif name == "a" and not closes then
      link = { address = attribute(tag, "href"), shown = "" }
    elseif name == "a" and link then
      local address, shownAs = link.address, link.shown
      link = nil
      address = address and address:gsub("^mailto:", "")
      if address and address ~= shownAs and not address:find("^#") then
        space = shownAs ~= ""
        put(shownAs == "" and address or "(" .. address .. ")")
      end
    elseif name == "img" then
      local alt = attribute(tag, "alt")
      if alt and alt:find("%S") then put(alt) end
    elseif name == "td" or name == "th" then
      space = true
    elseif BREAKS[name] and not (fresh and not closes and name ~= "ul" and name ~= "ol") then
      breaks = math.max(breaks, #lists > 0 and 1 or BREAKS[name])
      space = false
      if name == "pre" then verbatim = math.max(verbatim + (closes and -1 or 1), 0) end
      if name == "hr" then
        put("---")
        breaks = 2
      elseif name == "ul" or name == "ol" then
        if closes then table.remove(lists) else lists[#lists + 1] = { numbers = name == "ol", n = 0 } end
        if #lists == 0 then breaks = 2 end
      elseif name == "li" and not closes and lists[1] then
        local list = lists[#lists]
        list.n = list.n + 1
        put(("  "):rep(#lists - 1) .. (list.numbers and list.n .. "." or "-"))
        space, fresh = true, true
      end
    end
  end, function(text)
    text = unescape(text)
    if verbatim > 0 then return put(text) end
    text = text:gsub("[ \t\r\n]+", " ")
    if text:sub(1, 1) == " " then space = true end
    local inner = text:match("^ ?(.-) ?$")
    if inner == "" then return end
    put(inner)
    space = text:sub(-1) == " "
  end)
  return (table.concat(out):gsub("[ \t]+\n", "\n"):gsub("%s+$", ""))
end

-- The whole mail --------------------------------------------------------------------------

---@class luajoon.Made
---@field from luajoon.Address
---@field to luajoon.Address
---@field cc luajoon.Address[]
---@field bcc luajoon.Address[]
---@field replyTo luajoon.Address?
---@field subject string
---@field html string
---@field text string
---@field headers table<string, string>
---@field id string
---@field date number milliseconds since 1970

local count = 0

---Something that no other mail has. Nobody has to be unable to guess it.
local function unique()
  count = count + 1
  local parts = { time.now().ms, count, math.random(0, 2 ^ 30), math.random(0, 2 ^ 30) }
  for i, n in ipairs(parts) do parts[i] = ("%x"):format(n) end
  return table.concat(parts, ".")
end

---Those that this writes itself.
local OWN = { from = true, to = true, cc = true, bcc = true, subject = true, date = true, ["reply-to"] = true,
  ["message-id"] = true, ["mime-version"] = true, ["content-type"] = true, ["content-transfer-encoding"] = true }

---Make a mail ready, or give nil and what is wrong with it.
---@param options { from: string, site: string? }
---@return luajoon.Made?, string?
function message.make(one, options)
  local problem
  local function read(text, name)
    local address = message.address(text)
    -- Without the address, since the message can end up in a log.
    if not address then problem = problem or "`" .. name .. "` has something that isn't an address for mail" end
    return address
  end
  local function readAll(list, name)
    local out = {}
    for i, text in ipairs(list or {}) do out[i] = read(text, name) or nil end
    return out
  end
  local out = {
    from = read(one.from or options.from, "from"),
    to = read(one.to, "to"),
    cc = readAll(one.cc, "cc"),
    bcc = readAll(one.bcc, "bcc"),
    replyTo = one.replyTo and read(one.replyTo, "replyTo") or nil,
    subject = oneLine(one.subject),
    headers = {},
    date = time.now().ms,
  }
  if problem then return nil, problem end
  for name, value in pairs(one.headers or {}) do
    if not name:find("^[%w-]+$") then return nil, "`" .. name .. "` can't be the name of a header" end
    if OWN[name:lower()] then return nil, "the header `" .. name .. "` comes from the mail's own fields" end
    out.headers[name] = oneLine(value)
  end
  if one.unsubscribe then
    local address = one.unsubscribe
    if address:find("^/[^/]") and options.site then address = options.site .. address end
    if not address:find("^https?://[^%s%c<>]+$") then
      return nil, "`unsubscribe` must be an address such as \"https://notes.example/stop\", or begin with `/` if there is a `site`"
    end
    out.headers["List-Unsubscribe"] = "<" .. address .. ">"
    -- RFC 8058, which wants an encrypted connection.
    if address:find("^https:") then out.headers["List-Unsubscribe-Post"] = "List-Unsubscribe=One-Click" end
  end
  local source = html.render(one.html)
  if not source:lower():find("^%s*<!doctype") and not source:lower():find("^%s*<html") then
    source = '<!doctype html><html><head><meta charset="utf-8"></head><body>' .. source .. "</body></html>"
  end
  out.html = absolute(source, options.site)
  out.text = one.text or message.toText(out.html)
  out.id = "<" .. unique() .. "@" .. out.from.email:match("@(.*)$") .. ">"
  return out
end

local function joined(all)
  local out = {}
  for i, one in ipairs(all) do out[i] = one.written end
  return table.concat(out, ", ")
end

---The mail as servers take it, with `\r\n`. `encode(text)` gives a part's text, and `how` is what
---that is called.
local function write(made, how, encode, bcc)
  local out = {
    header("Date", os.date("!%a, %d %b %Y %H:%M:%S +0000", math.floor(made.date / 1000))),
    header("From", made.from.written),
    header("To", made.to.written),
  }
  if made.cc[1] then out[#out + 1] = header("Cc", joined(made.cc)) end
  if bcc and made.bcc[1] then out[#out + 1] = header("Bcc", joined(made.bcc)) end
  if made.replyTo then out[#out + 1] = header("Reply-To", made.replyTo.written) end
  out[#out + 1] = header("Subject", encoded(made.subject))
  out[#out + 1] = header("Message-ID", made.id)
  local names = {}
  for name in pairs(made.headers) do names[#names + 1] = name end
  table.sort(names)
  for _, name in ipairs(names) do
    -- An address can't be encoded or cut.
    local value = made.headers[name]
    out[#out + 1] = header(name, name:find("^List%-") and value or encoded(value))
  end
  -- Encoded text never has `=_`.
  local boundary = "=_" .. unique()
  out[#out + 1] = "MIME-Version: 1.0\r\nContent-Type: multipart/alternative;\r\n boundary=\"" .. boundary .. "\"\r\n\r\n"
  for _, part in ipairs({ { "plain", made.text }, { "html", made.html } }) do
    out[#out + 1] = "--" .. boundary .. "\r\nContent-Type: text/" .. part[1] .. "; charset=utf-8\r\n"
      .. "Content-Transfer-Encoding: " .. how .. "\r\n\r\n"
      .. encode((part[2]:gsub("\r\n?", "\n"))) .. "\r\n"
  end
  out[#out + 1] = "--" .. boundary .. "--\r\n"
  return table.concat(out)
end

---@param made luajoon.Made
function message.source(made) return write(made, "quoted-printable", quotedPrintable) end

---The mail as a part of a file with many, which mail programs can open. Its text stays readable.
---@param made luajoon.Made
function message.mbox(made)
  local text = write(made, "8bit", function(text) return text end, true)
  text = ("\n" .. text:gsub("\r\n", "\n")):gsub("(\n>*From )", function(from) return "\n>" .. from:sub(2) end)
  return "From luajoon " .. os.date("!%a %b %d %H:%M:%S %Y", math.floor(made.date / 1000)) .. text .. "\n"
end

return message
