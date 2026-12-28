-- Mail for .joon programs, declared in lib/mail.d.joon. mail_message.lua makes the text that
-- is sent, and smtp.lua talks to mail servers.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local html = require("luajoon.html")
local json = require("luajoon.json")
local log = require("luajoon.log")
local message = require("luajoon.mail_message")
local secret = require("luajoon.secret")
local smtp = require("luajoon.smtp")

local mail = {}

local function fail(text, final)
  return Effect.run(Effect.fail({ _tag = "luajoon.mail/MailError", message = text, final = final or false }))
end

---@param options { from: string, site: string? }
local function checked(options)
  local site = options.site
  if site then
    site = site:gsub("/+$", "")
    if not site:find("^https?://[%w%.%-:%[%]]+[%w%-%._~/]*$") then
      error("`site` must be an address such as \"https://notes.example\"", 0)
    end
  end
  return { from = options.from, site = site }
end

---A mailer that gives what it has made to `deliver(made)`.
local function through(options, deliver)
  options = checked(options)
  return {
    send = function(one)
      -- The addresses in it are private, so the trace doesn't have them.
      return log.step("mail", function()
        local made, problem = message.make(one, options)
        if not made then fail(problem, true) end
        deliver(made)
      end, "client")
    end,
  }
end

local function toFile(path)
  return function(made)
    local ok = Effect.run(Effect.gen(function()
      require("luajoon.fs").appendFile(path, message.mbox(made))
      return true
    end):catchAll(function(err) return Effect.succeed(err) end))
    if ok ~= true then fail("can't write to `" .. path .. "`: " .. tostring(ok.message)) end
  end
end

local function shown(made)
  return {
    from = made.from.text, to = made.to.text, replyTo = made.replyTo and made.replyTo.text,
    cc = message.texts(made.cc), bcc = message.texts(made.bcc),
    subject = made.subject, text = made.text, html = made.html, headers = made.headers,
  }
end

---In `luajoon dev`, the browser shows it. See server/src/mails.rs.
local function toBrowser(made)
  local mail = shown(made)
  mail.time = os.date("%H:%M:%S", math.floor(made.date / 1000))
  log.logInfo("sent a mail, which is at /_luajoon/mail/" .. ("%d"):format(host.mail(mail)))
end

---What `mailer` has read, since a web app calls it for every request.
local targets = {}

local function targetOf(url)
  local path = url:match("^file:(.+)$")
  if path then return toFile(path) end
  local server = smtp.parse(url)
  if not server then
    -- It can hold a password, so this doesn't show it.
    error("the address for mail must be such as \"smtp://user:password@mail.example.com:587\" or \"file:mails.mbox\"", 0)
  end
  return function(made)
    local problem, final = smtp.send(server, made)
    if problem then fail(problem, final) end
  end
end

function mail.mailer(url, options)
  if not url then
    if host and host.dev then return through(options, toBrowser) end
    error("there is no address for mail; set one, such as \"smtp://user:password@mail.example.com:587\", "
      .. "or \"file:mails.mbox\" to try the program, or use `luajoon dev`", 0)
  end
  url = secret.reveal(url)
  targets[url] = targets[url] or targetOf(url)
  return through(options, targets[url])
end

function mail.newInbox(options)
  local sent = {}
  return { sent = sent, mailer = through(options, function(made) sent[#sent + 1] = shown(made) end) }
end

-- As jobs ---------------------------------------------------------------------------------

---What a mail holds, and whether it has to be there.
local FIELDS = {
  to = "string", subject = "string", html = "string",
  text = "string?", from = "string?", replyTo = "string?", unsubscribe = "string?",
  cc = "list?", bcc = "list?", headers = "map?",
}

function mail.writeMail(one)
  local out = {}
  for name in pairs(FIELDS) do out[name] = one[name] end
  out.html = html.render(one.html)
  -- An empty one would become a list.
  if out.headers and next(out.headers) == nil then out.headers = nil end
  return json.encode(out)
end

local function fits(value, kind)
  if kind == "string" then return type(value) == "string" end
  local all = kind == "list" and json.asList(value) or kind == "map" and json.asMap(value)
  if not all then return false end
  for _, item in pairs(all) do
    if type(item) ~= "string" then return false end
  end
  return true
end

function mail.readMail(text)
  local value, problems = json.decode(text), {}
  local all = json.asMap(value) or {}
  local out = {}
  for name, kind in pairs(FIELDS) do
    local found, optional = all[name], kind:sub(-1) == "?"
    if found ~= nil and fits(found, optional and kind:sub(1, -2) or kind) then
      out[name] = found
    elseif found ~= nil or not optional then
      problems[#problems + 1] = { path = name, message = found == nil and "is missing" or "isn't what a mail has there" }
    end
  end
  if problems[1] then
    table.sort(problems, function(a, b) return a.path < b.path end)
    local lines = {}
    for i, p in ipairs(problems) do lines[i] = "`" .. p.path .. "` " .. p.message end
    Effect.run(Effect.fail({ _tag = "luajoon.json/JsonError", message = table.concat(lines, "; "), problems = problems }))
  end
  out.html = html.trusted(out.html)
  return out
end

return mail
