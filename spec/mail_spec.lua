local T = require("helper")
local L = T.L
local html = require("luajoon.html")
local mail = require("luajoon.mail")
local message = require("luajoon.mail_message")
local smtp = require("luajoon.smtp")

---The text of a mail, as servers get it.
local function source(one)
  return message.source(assert(message.make(one, { from = "a@b.c" })))
end

local function decode(text)
  return (text:gsub("=\r\n", ""):gsub("=(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

describe("mail", function()
  it("needs the address of the site for links to it", function()
    local inbox = mail.newInbox({ from = "a@b.c" })
    local exit = T.run(L.Effect.gen(function()
      inbox.mailer.send({ to = "a@b.c", subject = "", html = html.trusted("<a href='/x'>x</a>") })
    end))
    assert.truthy(L.Cause.pretty(exit.cause):find("so `mailer` needs `site`", 1, true))
    assert.equal(0, #inbox.sent)
  end)

  it("encodes in base64", function()
    for text, wanted in pairs({ [""] = "", a = "YQ==", ab = "YWI=", abc = "YWJj", ["\0\255\254\253"] = "AP/+/Q==" }) do
      assert.equal(wanted, message.base64(text))
    end
  end)

  it("keeps lines short, and gives back what went in", function()
    for shift = 0, 80 do
      local text = ("x"):rep(shift) .. ("é="):rep(60) .. " \n.\n  end\t\nतेज़ मेल  "
      local sent = source({ to = "a@b.c", subject = text, html = html.trusted("<p>x</p>"), text = text })
      for line in sent:gmatch("(.-)\r\n") do
        assert.truthy(#line <= 78, line)
        assert.falsy(line:find("[^\32-\126]"), line)
      end
      assert.falsy(sent:gsub("\r\n", ""):find("[\r\n]"))
      local part = sent:match("text/plain.-\r\n\r\n(.-)\r\n%-%-=_")
      assert.equal(text, (decode(part):gsub("\r\n", "\n")))
    end
  end)

  it("never cuts a letter of a subject", function()
    local subject = ("आप"):rep(40)
    local sent = source({ to = "a@b.c", subject = subject, html = html.trusted("") })
    local count = 0
    for word in sent:match("Subject:(.-)\r\nMessage"):gmatch("=%?UTF%-8%?B%?(.-)%?=") do
      count = count + 1
      -- Each letter has 3 bytes, which are 4 digits.
      assert.equal(0, #word % 4)
      assert.falsy(word:find("=", 1, true))
    end
    assert.truthy(count > 5)
  end)

  it("reads HTML of any kind as text", function()
    local text = message.toText
    assert.equal("a & b < c", text("<p>a &amp; b &lt; c</p>"))
    assert.equal("é€😀 x", text("&#233;&#x20AC;&#128512;&#0;x"))
    assert.equal("a\n\nb", text("<p>a</p>\n<p>\n  b</p>"))
    assert.equal("ab c", text("<b>a</b>b <!-- <p> --> <i> c</i>"))
    assert.equal("1 < 2", text("1 < 2"))
    assert.equal("- a\n  - b\n- c", text("<ul><li>a<ul><li>b</li></ul></li><li>c</li></ul>"))
    assert.equal("a\n\n---\n\nb", text("<p>a</p><hr><p>b</p>"))
    assert.equal("https://x.example", text('<a href="https://x.example"></a>'))
    -- What is broken still ends.
    assert.equal("a", text("a<p"))
    assert.equal("a", text('a<p title="'))
    assert.equal("a", text("a<style>b"))
    assert.equal("a", text("a<!-- b"))
  end)

  it("reads the addresses of servers", function()
    local function read(url)
      local s = smtp.parse(url)
      return s and table.concat({ s.host, s.port, s.tls, s.user or "-", s.password and "with" or "-" }, " ")
    end
    assert.equal("mail.x 587 after hello - -", read("smtp://mail.x"))
    assert.equal("mail.x 465 from the start a@b with", read("smtps://a@b:c%2F@mail.x"))
    assert.equal("mail.x 465 from the start a@b with", read("smtps://a%40b:c@mail.x/"))
    assert.equal("localhost 1025 never - -", read("smtp://localhost:1025"))
    assert.equal("localhost 1025 after hello - -", read("smtp://localhost:1025?tls=yes"))
    assert.equal("mailpit 1025 never - -", read("smtp://mailpit:1025/?tls=no"))
    assert.equal("[::1] 25 never - -", read("smtp://[::1]:25"))
    -- Isn't this computer, whatever its name.
    assert.equal("127.example 25 after hello - -", read("smtp://127.example:25"))
    for _, bad in ipairs({ "mail.x", "http://mail.x", "smtp://", "smtp://a@mail.x", "smtp://x:0", "smtp://x:99999",
      "smtp://x/y", "smtp://x?tls=maybe", "smtps://x?tls=no", "smtp://a:b\n@x" }) do
      assert.is_nil(read(bad), bad)
    end
  end)
end)
