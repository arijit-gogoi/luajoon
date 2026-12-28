-- Pages that the server changes while they are open, with Datastar in the browser.
-- Declared in lib/datastar.d.joon. The format of the events is described at
-- https://data-star.dev/reference/sse_events

local Effect = require("luajoon.effect")
local browser = require("luajoon.browser")
local html = require("luajoon.html")
local json = require("luajoon.json")
local server = require("luajoon.server")

local datastar = {}

---How often to send something while nothing happens, in milliseconds. Otherwise
---servers between here and the browser close the connection, often after a minute.
local IDLE = 15000

---One event. Every line of a value gets its key again, so a value can't add
---anything of its own to the event.
---@param fields (string|nil|false)[][] pairs of a key and a value
local function event(name, fields)
  local out = { "event: " .. name }
  for _, field in ipairs(fields) do
    local key, value = field[1], field[2]
    if value then
      for line in (value:gsub("\r\n?", "\n") .. "\n"):gmatch("([^\n]*)\n") do
        out[#out + 1] = "data: " .. key .. " " .. line
      end
    end
  end
  return table.concat(out, "\n") .. "\n\n"
end

local function elements(mode, selector, content, options)
  options = options or {}
  return event("datastar-patch-elements", {
    { "selector", selector },
    { "mode", mode },
    { "useViewTransition", options.viewTransition and "true" },
    { "elements", content and html.render(content) },
  })
end

local WHOLE = { html = true, head = true, body = true }

---Datastar finds what to change by the ids of the outermost elements, and only
---writes to the browser's console if there are none.
local function checkId(content)
  local name, attributes = html.render(content):gsub("^<!DOCTYPE html>", ""):match("^%s*<([%w:-]+)([^>]*)>")
  if name and (WHOLE[name] or attributes:find('%sid="[^"]')) then return end
  error("`patch` finds what to change by its id, so the outermost element needs one; `place` takes a selector", 0)
end

local function page(send)
  return {
    patch = function(content, options)
      checkId(content)
      send(elements(nil, nil, content, options))
    end,
    place = function(mode, selector, content, options) send(elements(mode, selector, content, options)) end,
    remove = function(selector, options) send(elements("remove", selector, nil, options)) end,
    signals = function(values) send(event("datastar-patch-signals", { { "signals", json.encode(values) } })) end,
    defaults = function(values)
      send(event("datastar-patch-signals", { { "onlyIfMissing", "true" }, { "signals", json.encode(values) } }))
    end,
  }
end

function datastar.live(body)
  return server.stream(200, "text/event-stream", function(send)
    local quiet = true
    local function sendEvent(text)
      quiet = false
      send(text)
    end
    local alive = Effect.gen(function()
      while true do
        quiet = true
        Effect.run(Effect.sleep(IDLE))
        if quiet then send(":\n\n") end
      end
    end)
    Effect.run(Effect.raceFirst({ Effect.gen(function() body(page(sendEvent)) end), alive }))
  end)
end

function datastar.signals(request)
  local inAddress = request.method == "GET" or request.method == "DELETE" or request.method == "HEAD"
  local sent = request.body
  if inAddress then sent = request.query.datastar end
  if not sent or sent == "" then return "{}" end
  return sent
end

function datastar.isDatastar(request) return request.headers["datastar-request"] == "true" end

local whole, version

---The script, with the program's own LuaJoon for the browser after its first line.
function datastar.code()
  if version ~= browser.version() then
    local first, rest = require("luajoon.datastar_js").code:match("^([^\n]*\n)(.*)$")
    whole, version = first .. browser.code() .. rest, browser.version()
  end
  return whole
end

function datastar.script()
  local headers = {
    ["Content-Type"] = "text/javascript; charset=utf-8",
    ["Cache-Control"] = "public, max-age=31536000, immutable",
  }
  return { status = 200, headers = headers, body = datastar.code() }
end

function datastar.scriptTag(path)
  local address = html.text(path .. "?v=" .. require("luajoon.datastar_js").version .. browser.version())
  return html.make({ '<script type="module" src="', address, '"></script>' })
end

return datastar
