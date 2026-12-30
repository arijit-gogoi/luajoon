local T = require("helper")
local L = T.L
local Effect = L.Effect
local config = require("luajoon.config")
local log = require("luajoon.log")
local secret = require("luajoon.secret")

local function captured(body)
  return T.value(Effect.gen(function() return log.capture(body) end))
end

describe("log", function()
  it("keeps text on one line", function()
    assert.equal([[info: a\nerror: b\u001b[1m  x="1\n2"]],
      captured(function() log.logInfo("a\nerror: b\27[1m", { x = "1\n2" }) end))
  end)

  it("takes any value as a field", function()
    local loop = {}
    loop.self = loop
    local text = captured(function()
      log.logInfo("odd", { a = 0 / 0, b = math.huge, c = print, d = ("é"):rep(400) })
      log.logInfo("loop", { loop = loop })
    end)
    assert.truthy(text:find('b=inf c="builtin', 1, true) or text:find('b=inf c="function', 1, true), text)
    assert.truthy(text:find("é... (800 bytes)", 1, true), text)
    assert.truthy(text:find('loop="table: ', 1, true), text)
  end)

  it("keeps a limited number of entries", function()
    local text = captured(function()
      for i = 1, 1200 do log.logInfo("n" .. i) end
    end)
    assert.truthy(text:find("info: n1000\n  and 200 more, which weren't kept", 1, true))
    assert.falsy(text:find("n1001", 1, true))
  end)

  it("says inside which step something failed", function()
    local exit = T.run(Effect.gen(function()
      log.span("outer", function() log.span("inner", function() Effect.run(Effect.fail({ _tag = "E" })) end) end)
    end))
    assert.equal("failed with E {  }\n  inside: outer > inner", L.Cause.pretty(exit.cause))
  end)

  it("knows the fiber after a wait, and after another fiber ran", function()
    local seen = {}
    T.value(Effect.gen(function()
      local function body(name)
        return Effect.gen(function()
          local before = Effect.currentFiber()
          Effect.run(Effect.sleep(5))
          seen[name] = before == Effect.currentFiber() and before
        end)
      end
      Effect.run(Effect.all({ body("a"), body("b") }, { concurrency = 2 }))
    end))
    assert.truthy(seen.a and seen.b and seen.a ~= seen.b)
    assert.is_nil(Effect.currentFiber())
  end)

  it("doesn't keep fibers in memory", function()
    local weak = setmetatable({}, { __mode = "k" })
    for _ = 1, 50 do
      -- Never resumed, like a request that nginx has stopped.
      local fiber = T.start(Effect.gen(function() Effect.run(Effect.async(function() end)) end))
      weak[fiber] = true
      fiber.scheduler:flush()
    end
    collectgarbage()
    collectgarbage()
    local left = 0
    for _ in pairs(weak) do left = left + 1 end
    assert.truthy(left <= 1, left .. " fibers are left")
  end)
end)

describe("the names of OpenTelemetry", function()
  it("sums up a statement", function()
    for sql, name in pairs({
      ["SELECT id\n  FROM notes WHERE a = ?"] = "SELECT notes",
      ['insert into "notes" (a) values (?)'] = "INSERT notes",
      ["UPDATE blog.posts SET a = 1"] = "UPDATE blog.posts",
      ["DELETE FROM notes"] = "DELETE notes",
      ["SELECT * FROM (SELECT 1) t"] = "SELECT",
      ["WITH a AS (SELECT 1) SELECT * FROM a"] = "WITH",
      ["PRAGMA journal_mode"] = "PRAGMA",
      [""] = "sqlite",
    }) do assert.equal(name, (log.aboutSql("sqlite", sql))) end
    local _, about = log.aboutSql("postgresql", " SELECT id\n FROM notes ")
    assert.same({ ["db.system.name"] = "postgresql", ["db.query.text"] = "SELECT id FROM notes",
      ["db.operation.name"] = "SELECT", ["db.collection.name"] = "notes" }, about)
  end)

  it("leaves keys out of an address", function()
    assert.same({ ["url.full"] = "https://REDACTED:REDACTED@a.example/b", ["server.address"] = "a.example", ["server.port"] = 443 },
      log.aboutUrl("https://me:hunter2@a.example/b?key=1#c"))
    assert.same({ ["url.full"] = "http://[::1]:80/", ["server.address"] = "[::1]", ["server.port"] = 80 },
      log.aboutUrl("http://[::1]:80/"))
  end)
end)

describe("secrets", function()
  it("hides every form, and the longest first", function()
    local a, b = secret.make("pass/word"), secret.make('pass/word"+more')
    assert.equal("1 <secret> 2 <secret> 3 <secret> 4 <secret>",
      secret.hide('1 pass/word 2 pass%2Fword 3 pass/word"+more 4 pass/word\\"+more'))
    assert.equal("<secret>", tostring(a) == tostring(b) and tostring(b))
    assert.is_nil(next(a))
  end)

  it("leaves short ones, which are in ordinary words", function()
    local short = secret.make("a")
    assert.equal("a cat", secret.hide("a cat"))
    assert.equal("a", secret.reveal(short))
  end)

  it("treats every letter as itself", function()
    local s = secret.make("%d+.*[x]")
    assert.equal("12 <secret>", secret.hide("12 %d+.*[x]"))
    assert.truthy(s)
  end)

  it("still hides one from the environment when nothing holds it", function()
    secret.keep("from-the-environment")
    collectgarbage()
    assert.equal("<secret>!", secret.hide("from-the-environment!"))
  end)

  it("cuts long values only after hiding", function()
    local s = config.secret(("s"):rep(20))
    local text = captured(function() log.logInfo("x", { v = ("-"):rep(490) .. config.reveal(s) }) end)
    assert.falsy(text:find("ss", 1, true), text)
  end)
end)
