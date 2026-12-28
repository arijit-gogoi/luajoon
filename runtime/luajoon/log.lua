-- Logs and traces for .joon programs, declared in lib/observe.d.joon.
--
-- A span is a step with a name. The running fiber's context holds the innermost one,
-- so fibers that it starts belong to it too. While someone wants the trace, each span
-- also keeps what happened inside it: `entries` has spans and log messages in order.
-- When the outermost span ends, the whole tree is written at once.

local clock = require("luajoon.clock")
local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local json = require("luajoon.json")
local secret = require("luajoon.secret")

local gen, run = Effect.gen, Effect.run

local log = {}

---The key of the innermost span in a fiber's context.
local SPAN = {}
log.SPAN = SPAN

local LEVELS = { debug = 1, info = 2, warning = 3, error = 4, none = 5 }

---Entries in one trace. A page that stays open for a day must not fill the memory.
local MAX_ENTRIES = 1000
---Letters of one value.
local MAX_VALUE = 500
---nginx cuts longer messages off.
local MAX_NGINX = 1800

---@class luajoon.Span
---@field name string
---@field fields table<string, string|number|boolean>
---@field parent luajoon.Span?
---@field root luajoon.Span
---@field keep boolean? on the root: whether to keep entries
---@field captured boolean? on the root: whether this is for `capture`
---@field entries table[]
---@field start number by the scheduler's clock, in milliseconds
---@field duration number? once it has ended
---@field outcome { word: string, text: string? }? if it didn't succeed

-- Writing ---------------------------------------------------------------------------

local nginxWarned = false

local function writeToNginx(ngx, level, text)
  local severity = level == "error" and ngx.ERR or level == "warning" and ngx.WARN or ngx.NOTICE
  local ok, errlog = pcall(require, "ngx.errlog")
  if ok and not nginxWarned and errlog.get_sys_filter_level() < severity then
    nginxWarned = true
    ngx.log(ngx.ERR, "luajoon: nginx leaves out what the program logs; write `error_log stderr notice;` in nginx.conf")
  end
  local function write(part)
    if ok then errlog.raw_log(severity, part) else ngx.log(severity, part) end
  end
  -- Whole lines, as many as fit.
  local part = ""
  for line in text:gmatch("[^\n]+") do
    if part ~= "" and #part + #line >= MAX_NGINX then
      write(part)
      part = ""
    end
    part = part == "" and line or part .. "\n" .. line
  end
  write(part)
end

local function write(level, text)
  text = secret.hide(text)
  if host then return host.log(text) end
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.log then return writeToNginx(ngx, level, text) end
  -- Code that runs in the compiler has nowhere to write to.
  pcall(function() io.stderr:write(text, "\n") end)
end

---Milliseconds since 1970.
local function wall()
  if clock.running then return clock.running:wall() end
  if host then return host.now() end
  local ngx = rawget(_G, "ngx")
  if ngx and ngx.now then
    ngx.update_time()
    return ngx.now() * 1000
  end
  local ok, uv = pcall(require, "luv")
  if ok and uv.gettimeofday then
    local seconds, micros = uv.gettimeofday()
    return seconds * 1000 + micros / 1000
  end
  return os.time() * 1000
end

-- Settings ----------------------------------------------------------------------------

local settings

local function variable(name)
  local ok, value = pcall(function() return os.getenv(name) end)
  return ok and value ~= "" and value or nil
end

---Read the environment, once.
local function configured()
  if settings then return settings end
  local level, trace = variable("LUAJOON_LOG"), variable("LUAJOON_TRACE")
  settings = { level = LEVELS[level or "info"] or LEVELS.info, tree = trace == "tree" }
  if level and not LEVELS[level] then
    write("warning", "luajoon: LUAJOON_LOG can be debug, info, warning, error or none, not `" .. level .. "`")
  end
  if trace and trace:find("%.jsonl$") then
    settings.file = trace
    settings.service = variable("OTEL_SERVICE_NAME") or "luajoon"
  elseif trace and trace ~= "tree" then
    write("warning", "luajoon: LUAJOON_TRACE can be `tree` or a file that ends in .jsonl, not `" .. trace .. "`")
  end
  settings.trace = settings.tree or settings.file ~= nil
  return settings
end

-- Text --------------------------------------------------------------------------------

---A field as a number, a boolean or text, now, because a table may change later.
local function plain(value)
  local kind = type(value)
  if kind == "boolean" then return value end
  if kind == "number" then
    if value ~= value or value == math.huge or value == -math.huge then return tostring(value) end
    return value
  end
  local text
  local meta = kind == "table" and getmetatable(value)
  if meta and meta.__text then
    text = meta.__text(value)
  elseif kind == "table" and not secret.is(value) then
    local ok, encoded = pcall(json.encode, value)
    text = ok and encoded or tostring(value)
  else
    text = tostring(value)
  end
  -- Before cutting, which could leave half a secret.
  text = secret.hide(text)
  if #text > MAX_VALUE then
    text = text:sub(1, MAX_VALUE):gsub("[\192-\255]?[\128-\191]*$", "") .. "... (" .. #text .. " bytes)"
  end
  return text
end

local function plainFields(fields, out)
  out = out or {}
  for name, value in pairs(fields or {}) do out[tostring(name)] = plain(value) end
  return out
end

---Text on one line, so that nobody can fake another line.
local function oneLine(text)
  return (json.encode(text):sub(2, -2):gsub('\\(["\\])', "%1"))
end

---As in ` code=abc title="two words"`, sorted by name.
local function fieldsText(fields)
  local names = {}
  for name in pairs(fields) do names[#names + 1] = name end
  table.sort(names)
  local out = {}
  for i, name in ipairs(names) do
    local value = fields[name]
    if type(value) ~= "string" or not value:find("^[%w%-_./:@%%<>*?&+,]+$") then value = json.encode(value) end
    out[i] = oneLine(name) .. "=" .. value
  end
  return table.concat(out, " ")
end

---The names of a span and those around it.
local function path(span)
  local out = {}
  while span do
    if span.name then table.insert(out, 1, oneLine(span.name)) end
    span = span.parent
  end
  return table.concat(out, " > ")
end

local function describe(cause)
  local reason = Cause.squash(cause)
  if reason._tag == "Interrupt" then return { word = "interrupted" } end
  if reason._tag == "Die" then
    return { word = "CRASHED", text = oneLine(tostring(plain(reason.defect))) }
  end
  local err = reason.error
  if type(err) ~= "table" then return { word = "FAILED", text = oneLine(tostring(plain(err))) } end
  local fields = plainFields(err)
  fields._tag = nil
  local text = fieldsText(fields)
  return { word = "FAILED", text = tostring(err._tag):match("[^/]*$") .. (text == "" and "" or " " .. text) }
end

local function milliseconds(ms) return ("%.1f ms"):format(ms) end

---Add the lines of a span, or of a log message.
local function render(entry, indent, times, lines)
  local parts = {}
  if entry.level then
    parts[1] = entry.level .. ": " .. oneLine(entry.message)
  else
    parts[1] = oneLine(entry.name)
    if times then
      local at = entry.parent and " (at " .. milliseconds(entry.start - entry.root.start) .. ")" or ""
      parts[2] = entry.duration and milliseconds(entry.duration) .. at or "still running"
    end
  end
  if next(entry.fields) ~= nil then parts[#parts + 1] = fieldsText(entry.fields) end
  if entry.outcome then
    parts[#parts + 1] = entry.outcome.word .. (entry.outcome.text and " " .. entry.outcome.text or "")
  end
  lines[#lines + 1] = indent .. table.concat(parts, "  ")
  for _, inner in ipairs(entry.entries or {}) do render(inner, indent .. "  ", times, lines) end
end

local function dropped(root, lines)
  if root.count > MAX_ENTRIES then
    lines[#lines + 1] = "  and " .. (root.count - MAX_ENTRIES) .. " more, which weren't kept"
  end
end

-- OpenTelemetry -----------------------------------------------------------------------
-- One line of JSON for each trace, in the format that its collector and other tools read.

---Random numbers of its own, so that the program's `math.random` stays the same.
local streams

local function random(digits)
  if not streams then
    streams = {}
    local file = io.open("/dev/urandom", "rb")
    local bytes = file and file:read(16)
    if file then file:close() end
    for i, factor in ipairs({ 16807, 48271, 69621, 39373 }) do
      local seed = 0
      local text = bytes and bytes:sub(i * 4 - 3, i * 4) or tostring({}) .. os.time() .. os.clock() .. wall() .. i
      for j = 1, #text do seed = (seed * 257 + text:byte(j)) % 2147483647 end
      streams[i] = { factor = factor, last = math.max(seed, 1) }
    end
  end
  local out = {}
  for i = 1, digits / 4 do
    local stream = streams[(i - 1) % 4 + 1]
    stream.last = stream.last * stream.factor % 2147483647
    out[i] = ("%04x"):format(math.floor(stream.last / 128) % 65536)
  end
  return table.concat(out)
end

local function idOf(span)
  span.id = span.id or random(16)
  return span.id
end

local function traceOf(span)
  span.root.trace = span.root.trace or random(32)
  return span.root.trace
end

local function attributes(fields)
  local out = {}
  for name, value in pairs(fields) do
    local kind = type(value)
    local typed
    if kind == "boolean" then
      typed = { boolValue = value }
    elseif kind == "string" then
      typed = { stringValue = secret.hide(value) }
    elseif value % 1 == 0 and math.abs(value) < 2 ^ 53 then
      typed = { intValue = ("%.0f"):format(value) }
    else
      typed = { doubleValue = value }
    end
    out[#out + 1] = { key = secret.hide(name), value = typed }
  end
  table.sort(out, function(a, b) return a.key < b.key end)
  return out
end

local KINDS = { server = 2, client = 3 }

local function export(root)
  ---Nanoseconds since 1970 have more digits than a Lua number.
  local function nanos(at)
    local ms = root.wall + at - root.start
    local whole = math.floor(ms)
    return ("%.0f%06.0f"):format(whole, math.floor((ms - whole) * 1000) * 1000)
  end
  local spans = {}
  local function add(span)
    local events = {}
    for _, entry in ipairs(span.entries) do
      if entry.level then
        local fields = attributes(entry.fields)
        fields[#fields + 1] = { key = "level", value = { stringValue = entry.level } }
        events[#events + 1] = { name = secret.hide(entry.message), timeUnixNano = nanos(entry.start), attributes = fields }
      end
    end
    local status = {}
    if span.outcome then
      local text = span.outcome.word .. (span.outcome.text and " " .. span.outcome.text or "")
      status = { code = 2, message = secret.hide(text) }
    else
      status.code = 0
    end
    spans[#spans + 1] = {
      traceId = traceOf(span), spanId = idOf(span),
      parentSpanId = span.parent and idOf(span.parent) or root.remote,
      name = secret.hide(span.name), kind = KINDS[span.kind] or 1,
      startTimeUnixNano = nanos(span.start),
      endTimeUnixNano = nanos(span.start + (span.duration or root.start + root.duration - span.start)),
      attributes = attributes(span.fields), events = events, status = status,
    }
    for _, entry in ipairs(span.entries) do
      if not entry.level then add(entry) end
    end
  end
  add(root)
  local service = { key = "service.name", value = { stringValue = settings.service } }
  local line = json.encode({ resourceSpans = { {
    resource = { attributes = { service } },
    scopeSpans = { { scope = { name = "luajoon" }, spans = spans } },
  } } })
  local file, problem = io.open(settings.file, "a")
  if file then
    file:write(line .. "\n")
    file:close()
  elseif not settings.failed then
    settings.failed = true
    write("warning", "luajoon: traces can't be written: " .. tostring(problem))
  end
end

---The header that tells another server which trace a request belongs to, or nil.
function log.traceparent()
  local fiber = Effect.currentFiber()
  local span = fiber and fiber.context[SPAN]
  if not (span and span.root.keep and configured().file) then return nil end
  return "00-" .. traceOf(span) .. "-" .. idOf(span) .. "-01"
end

-- Spans ---------------------------------------------------------------------------------

---The innermost span of the running code, or nil.
local function current()
  local fiber = Effect.currentFiber()
  return fiber and fiber.context[SPAN] or nil, fiber
end

local function add(span, entry)
  local root = span.root
  root.count = root.count + 1
  if root.count <= MAX_ENTRIES then span.entries[#span.entries + 1] = entry end
end

local function open(fiber, name, fields, kind)
  local parent = fiber.context[SPAN]
  local span = { name = name, kind = kind, parent = parent }
  span.root = parent and parent.root or span
  if not parent then span.keep, span.count = configured().trace, 0 end
  -- Otherwise only its name is ever looked at.
  if span.root.keep then
    span.fields, span.entries, span.start = plainFields(fields), {}, fiber.scheduler:precise()
    if parent then add(parent, span) else span.wall = wall() end
  end
  return span
end

local function close(span, exit, scheduler)
  local keep = span.root.keep
  if keep then span.duration = scheduler:precise() - span.start end
  if exit._op == "Failure" then
    if keep then span.outcome = describe(exit.cause) end
    for _, reason in ipairs(exit.cause.reasons) do
      -- The innermost span ends first.
      if reason._tag ~= "Interrupt" and not reason.inside then reason.inside = path(span) end
    end
  end
  if span.root ~= span or not keep then return end
  if settings.file then return export(span) end
  local lines = {}
  render(span, "", true, lines)
  dropped(span, lines)
  lines[1] = "trace: " .. lines[1]
  write("info", table.concat(lines, "\n"))
end

---Run `body` as a step called `name`, and return its result.
---@param kind "server"|"client"|nil
---@param remote string? a header like the one that `traceparent` gives
function log.within(name, body, fields, kind, remote)
  local fiber = Effect.currentFiber()
  if not fiber then error("run() called outside Effect.gen", 2) end
  local span = open(fiber, name, fields, kind)
  if remote and span.root == span then
    local trace, parent = remote:match("^%x%x%-(%x+)%-(%x+)%-%x%x")
    if trace and #trace == 32 and #parent == 16 then span.trace, span.remote = trace:lower(), parent:lower() end
  end
  return Effect.insideWith(SPAN, span, body, function(exit) close(span, exit, fiber.scheduler) end)
end

---The same for steps of the runtime itself, which cost nothing unless someone wants
---the trace.
function log.step(name, body, kind)
  local span = current()
  if span and not span.root.keep or not span and not configured().trace then return body() end
  return log.within(type(name) == "function" and name() or name, body, nil, kind)
end

function log.span(name, body, fields) return log.within(name, body, fields) end

function log.annotate(fields)
  local span = current()
  if span and span.root.keep then plainFields(fields, span.fields) end
end

---Call the request that is being answered by its route.
function log.nameRequest(name)
  local span = current()
  if span and span.root.kind == "server" then span.root.name = name end
end

---How something failed, in one line such as `FAILED NotFound id=2`.
function log.describe(cause)
  local outcome = describe(cause)
  return secret.hide(outcome.text and outcome.word .. " " .. outcome.text or outcome.word)
end

---Whether the environment asks for traces.
function log.tracing() return configured().trace end

---What `body` logs and which spans it runs, as text without times.
function log.capture(body)
  return run(Effect.withFiber(function(fiber)
    local root = { fields = {}, entries = {}, keep = true, captured = true, count = 0, start = fiber.scheduler:precise() }
    root.root = root
    return gen(body):provideService(SPAN, root):map(function()
      local lines = {}
      for _, entry in ipairs(root.entries) do render(entry, "", false, lines) end
      dropped(root, lines)
      return secret.hide(table.concat(lines, "\n"))
    end)
  end))
end

-- Messages --------------------------------------------------------------------------------

---When, as in `2026-12-24T20:48:14.123Z`.
local function timestamp()
  local ms = math.floor(wall())
  return os.date("!%Y-%m-%dT%H:%M:%S", math.floor(ms / 1000)) .. (".%03dZ"):format(ms % 1000)
end

local function message(level, text, fields)
  local span, fiber = current()
  local wanted = LEVELS[level] >= configured().level and not (span and span.root.captured)
  local keep = span and span.root.keep
  if not wanted and not keep then return end
  local entry = { level = level, message = text, fields = plainFields(fields) }
  if keep then
    entry.start = fiber.scheduler:precise()
    add(span, entry)
  end
  if not wanted then return end
  pcall(function()
    local parts = {}
    -- nginx writes the time itself.
    if not rawget(_G, "ngx") then parts[1] = timestamp() end
    parts[#parts + 1] = level:upper()
    parts[#parts + 1] = oneLine(text)
    if next(entry.fields) ~= nil then parts[#parts + 1] = fieldsText(entry.fields) end
    if span then parts[#parts + 1] = "[" .. path(span) .. "]" end
    write(level, table.concat(parts, "  "))
  end)
end

function log.logDebug(text, fields) message("debug", text, fields) end
function log.logInfo(text, fields) message("info", text, fields) end
function log.logWarning(text, fields) message("warning", text, fields) end
function log.logError(text, fields) message("error", text, fields) end

return log
