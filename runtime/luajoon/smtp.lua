-- Gives mails to a mail server (RFC 5321), for mail.lua.

local Effect = require("luajoon.effect")
local message = require("luajoon.mail_message")
local secret = require("luajoon.secret")
local socket = require("luajoon.socket")

local check, stop = socket.check, socket.stop

local smtp = {}

local function decode(text)
  return (text:gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

---@class luajoon.MailServer
---@field host string
---@field port number
---@field tls "from the start"|"after hello"|"never"
---@field user string?
---@field password luajoon.Secret?
---@field key string tells apart connections that can't replace each other

---Read `smtp://user:password@host:587` or `smtps://...`.
---@param url string
---@return luajoon.MailServer?
function smtp.parse(url)
  local scheme, authority, rest = url:match("^(%a+)://([^/?#]+)/?(.*)$")
  scheme = scheme and scheme:lower()
  if scheme ~= "smtp" and scheme ~= "smtps" or url:find("[%s%c]") then return nil end
  local tls = rest:match("^%?tls=(%a+)$")
  if rest ~= "" and tls ~= "no" and tls ~= "yes" then return nil end
  -- A name can have an `@` too, since it is often an address.
  local login, place = authority:match("^(.*)@([^@]*)$")
  place = place or authority
  local host, port = place:match("^(%[[%x:.]+%]):?(%d*)$")
  if not host then host, port = place:match("^([^:%[%]]+):?(%d*)$") end
  if not host then return nil end
  port = port == "" and (scheme == "smtps" and 465 or 587) or tonumber(port)
  if port < 1 or port > 65535 then return nil end
  local user, password
  if login then
    user, password = login:match("^([^:]*):(.*)$")
    if not user then return nil end
    user, password = decode(user), decode(password)
  end
  -- nginx can write the names of its pools to its log.
  local ngx, who = rawget(_G, "ngx"), login or ""
  if ngx and ngx.md5 then who = ngx.md5(who) end
  local here = host:lower() == "localhost" or host:find("^127%.%d+%.%d+%.%d+$") or host == "[::1]"
  local how = "after hello"
  if scheme == "smtps" then
    if tls == "no" then return nil end
    how = "from the start"
  elseif tls == "no" or here and tls ~= "yes" then
    how = "never"
  end
  return {
    host = host, port = port, tls = how, user = user,
    -- As a secret, it stays out of logs, also without the rest of the address.
    password = password and secret.make(password),
    key = "smtp|" .. how .. "|" .. who,
  }
end

---Read an answer. Returns its number and all of its text.
local function answer(tcp)
  local lines = {}
  while true do
    local code, more, text = check(tcp:receive("*l")):match("^(%d%d%d)([ -]?)(.*)$")
    if not code then stop("the answer isn't from a mail server") end
    lines[#lines + 1] = text
    if #lines > 200 then stop("the mail server's answer never ends") end
    if more ~= "-" then return tonumber(code), lines end
  end
end

local function ask(tcp, line)
  check(tcp:send(line .. "\r\n"))
  return answer(tcp)
end

local function describe(code, lines) return code .. " " .. table.concat(lines, " "):sub(1, 500) end

---Ask, and stop unless the answer begins with this digit.
local function expect(tcp, line, digit, what)
  local code, lines = ask(tcp, line)
  if math.floor(code / 100) ~= digit then stop(what .. ": " .. describe(code, lines)) end
  return code, lines
end

---Say hello, and give what the server can do, by name.
local function hello(tcp, name)
  local code, lines = ask(tcp, "EHLO " .. name)
  if code ~= 250 then
    expect(tcp, "HELO " .. name, 2, "the mail server refused the greeting")
    return {}
  end
  local can = {}
  for i = 2, #lines do
    local word, rest = lines[i]:match("^(%S+)%s*(.*)$")
    if word then can[word:upper()] = rest:upper() end
  end
  return can
end

local function logIn(tcp, server, can)
  local refused = "the mail server refused the name or password"
  local ways, password = " " .. (can.AUTH or "") .. " ", secret.reveal(server.password)
  if ways:find(" PLAIN ", 1, true) then
    expect(tcp, "AUTH PLAIN " .. message.base64("\0" .. server.user .. "\0" .. password), 2, refused)
  elseif ways:find(" LOGIN ", 1, true) then
    expect(tcp, "AUTH LOGIN", 3, refused)
    expect(tcp, message.base64(server.user), 3, refused)
    expect(tcp, message.base64(password), 2, refused)
  else
    stop("the mail server takes no name and password, or in no way that LuaJoon knows")
  end
end

---A connection that is ready for a mail.
local function connect(server, name)
  while true do
    local tcp, reused = socket.connect(server.host, server.port, server.tls == "from the start", server.key)
    if not reused then
      local code, lines = answer(tcp)
      if code ~= 220 then stop("the mail server isn't ready: " .. describe(code, lines)) end
      local can = hello(tcp, name)
      if server.tls == "after hello" then
        if not can.STARTTLS then
          stop("the mail server offers no encryption; if that is right, put `?tls=no` at the end of its address")
        end
        expect(tcp, "STARTTLS", 2, "the mail server can't start encryption")
        socket.expectSilence(tcp)
        socket.secure(tcp, server.host, server.port)
        can = hello(tcp, name)
      end
      if server.user then logIn(tcp, server, can) end
      return tcp
    end
    -- The server may have ended it by now. Each round uses one up, so this ends with a new one.
    local line = tcp:send("RSET\r\n") and tcp:receive("*l")
    if line and line:find("^250 ") then return tcp end
    tcp:close()
  end
end

---Send a mail. Gives nothing if that worked, or else what is wrong and whether that is final.
---@param server luajoon.MailServer
---@param made luajoon.Made
---@return string?, boolean?
function smtp.send(server, made)
  -- A line with only a dot would end the mail.
  local text = message.source(made):gsub("\r\n%.", "\r\n..")
  local final = false
  local problem = Effect.run(Effect.gen(function()
    return socket.run(function(problem) return problem end, function()
      local tcp = connect(server, made.from.email:match("@(.*)$"))
      ---End this mail, but not the connection.
      local function refuse(what, code, lines)
        if code == 421 or not tcp:send("RSET\r\n") or answer(tcp) ~= 250 then tcp:close() else tcp:setkeepalive() end
        final = code >= 500
        return what .. ": " .. describe(code, lines)
      end
      local code, lines = ask(tcp, "MAIL FROM:<" .. made.from.email .. ">")
      if code >= 300 then
        local why = refuse("the mail server refused the sender", code, lines)
        -- That is a matter of its settings, and not of this mail.
        final = false
        return why
      end
      local seen = {}
      for _, list in ipairs({ { made.to }, made.cc, made.bcc }) do
        for _, one in ipairs(list) do
          if not seen[one.email] then
            seen[one.email] = true
            code, lines = ask(tcp, "RCPT TO:<" .. one.email .. ">")
            if code >= 300 then return refuse("the mail server refused someone it is for", code, lines) end
          end
        end
      end
      code, lines = ask(tcp, "DATA")
      if code ~= 354 then return refuse("the mail server refused the mail", code, lines) end
      check(tcp:send(text .. ".\r\n"))
      code, lines = answer(tcp)
      if code >= 300 then return refuse("the mail server refused the mail", code, lines) end
      tcp:setkeepalive()
      return nil
    end)
  end):catchAll(function(problem) return Effect.succeed(problem) end))
  return problem, final
end

return smtp
