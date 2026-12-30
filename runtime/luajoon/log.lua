-- Logs and traces for .joon programs, declared in lib/observe.d.joon.
--
-- A span is a step with a name. The running fiber's context holds the innermost one,
-- so fibers that it starts belong to it too. While someone wants the trace, each span
-- also keeps what happened inside it: `entries` has spans and log messages in order.
-- When the outermost span ends, the whole tree is written at once.
--
-- For OpenTelemetry, a span has `attributes` beside its `fields`: the same from the program, but
-- OpenTelemetry's own names for what the runtime says about it. `luajoon serve` and the like can
-- also send spans and log messages, each as it ends; see server/src/telemetry.rs.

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

---OpenTelemetry's numbers and names of the levels.
local SEVERITIES = { debug = { 5, "DEBUG" }, info = { 9, "INFO" }, warning = { 13, "WARN" }, error = { 17, "ERROR" } }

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
---@field attributes table<string, string|number|boolean> what OpenTelemetry gets in place of `fields`
---@field as string? what OpenTelemetry gets in place of `name`
---@field keep boolean? on the root: whether to look at what happens inside
---@field tree boolean? on the root: whether to keep it as `entries`
---@field sampled boolean? on the root: whether OpenTelemetry gets this trace
---@field state string? on the root: what other tools have added to the trace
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

local function warn(text)
  text = "luajoon: " .. text
  if host and host.warnOnce then return host.warnOnce(text) end
  write("warning", text)
end

---Which traces to keep, as OpenTelemetry's variables say: the share of them, and whether a request that
---comes from another server does what that one has decided.
local function sampler()
  local name, share = (variable("OTEL_TRACES_SAMPLER") or "parentbased_always_on"):lower(), 1
  local follow, way = name:match("^(parentbased_)(.+)$")
  way = way or name
  if way == "always_off" then
    share = 0
  elseif way == "traceidratio" then
    local text = variable("OTEL_TRACES_SAMPLER_ARG")
    local wanted = tonumber(text or 1)
    if wanted and wanted >= 0 and wanted <= 1 then
      share = wanted
    else
      warn("OTEL_TRACES_SAMPLER_ARG takes a share from 0 to 1, not `" .. text .. "`, so all traces are kept")
    end
  elseif way ~= "always_on" then
    warn("OTEL_TRACES_SAMPLER can be always_on, always_off, traceidratio, or one of them after `parentbased_`, not `"
      .. name .. "`")
    follow = "parentbased_"
  end
  return share, follow ~= nil
end

---Read the environment, once.
local function configured()
  if settings then return settings end
  local level, trace = variable("LUAJOON_LOG"), variable("LUAJOON_TRACE")
  settings = { level = LEVELS[level or "info"] or LEVELS.info, tree = trace == "tree" }
  if level and not LEVELS[level] then
    warn("LUAJOON_LOG can be debug, info, warning, error or none, not `" .. level .. "`")
  end
  if trace and trace:find("%.jsonl$") then
    settings.file = trace
  elseif trace and trace ~= "tree" then
    warn("LUAJOON_TRACE can be `tree` or a file that ends in .jsonl, not `" .. trace .. "`")
  end
  if host then settings.sendSpan, settings.sendLog = host.sendSpan, host.sendLog end
  if not host and variable("OTEL_EXPORTER_OTLP_ENDPOINT") then
    warn("only `luajoon serve`, `run` and programs of `luajoon build --program` send to OpenTelemetry. "
      .. "Here, LUAJOON_TRACE=traces.jsonl writes a file that its collector can read")
  end
  settings.standard = settings.file ~= nil or settings.sendSpan ~= nil
  if settings.standard then settings.share, settings.follow = sampler() end
  settings.trace = settings.tree or settings.standard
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
    return { word = "CRASHED", text = oneLine(tostring(plain(reason.defect))), type = "crash" }
  end
  local err = reason.error
  if type(err) ~= "table" then return { word = "FAILED", text = oneLine(tostring(plain(err))), type = "_OTHER" } end
  local fields = plainFields(err)
  fields._tag = nil
  local text, name = fieldsText(fields), tostring(err._tag):match("[^/]*$")
  return { word = "FAILED", text = name .. (text == "" and "" or " " .. text), type = name, code = fields.code }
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
-- In a file, one line of JSON for each trace, in the format that its collector and other tools read.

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

---Names and values without secrets.
local function hidden(fields)
  local out = {}
  for name, value in pairs(fields) do
    out[secret.hide(name)] = type(value) == "string" and secret.hide(value) or value
  end
  return out
end

---The same as OpenTelemetry's JSON has them.
local function attributes(fields)
  local out = {}
  for name, value in pairs(hidden(fields)) do
    local kind = type(value)
    local typed
    if kind == "boolean" then
      typed = { boolValue = value }
    elseif kind == "string" then
      typed = { stringValue = value }
    elseif value % 1 == 0 and math.abs(value) < 2 ^ 53 then
      typed = { intValue = ("%.0f"):format(value) }
    else
      typed = { doubleValue = value }
    end
    out[#out + 1] = { key = name, value = typed }
  end
  table.sort(out, function(a, b) return a.key < b.key end)
  return out
end

---What program this is, for a file. The server has the same for what it sends.
local function resource()
  local function unescaped(text)
    return (text:match("^%s*(.-)%s*$"):gsub("%%(%x%x)", function(hex) return string.char(tonumber(hex, 16)) end))
  end
  local fields = {}
  for name, value in (variable("OTEL_RESOURCE_ATTRIBUTES") or ""):gmatch("([^,=]+)=([^,]*)") do
    fields[unescaped(name)] = unescaped(value)
  end
  fields["service.name"] = variable("OTEL_SERVICE_NAME") or fields["service.name"] or "unknown_service:luajoon"
  fields["telemetry.sdk.name"], fields["telemetry.sdk.language"] = "luajoon", "lua"
  return { attributes = attributes(fields) }
end

local KINDS = { server = 2, client = 3 }

---When something was, in milliseconds since 1970.
local function wallOf(root, at) return root.wall + at - root.start end

---What OpenTelemetry says about how a span ended: whether it failed, why, and its attributes.
local function verdict(span)
  local fields, outcome = span.attributes, span.outcome
  local status = fields["http.response.status_code"]
  if outcome and outcome.word ~= "interrupted" then
    fields["error.type"] = outcome.type
    -- What the server answers when the program doesn't.
    if span.kind == "server" then fields["http.response.status_code"] = status or 500 end
    if outcome.code and fields["db.system.name"] then fields["db.response.status_code"] = tostring(outcome.code) end
    return true, secret.hide(outcome.word .. (outcome.text and " " .. outcome.text or "")), fields
  end
  -- A server isn't at fault for what a visitor does wrong, but who asks it is.
  if status and status >= (span.kind == "server" and 500 or 400) then
    fields["error.type"] = ("%d"):format(status)
    return true, "", fields
  end
  return false, nil, fields
end

---Give a span that has ended to the server, which sends it.
local function send(span)
  local root = span.root
  local failed, why, fields = verdict(span)
  settings.sendSpan({
    trace = traceOf(span), id = idOf(span),
    parent = span.parent and idOf(span.parent) or span.remote, remote = span.remote ~= nil, state = root.state,
    name = secret.hide(span.as or span.name), kind = KINDS[span.kind] or 1,
    start = wallOf(root, span.start), stop = wallOf(root, span.start + span.duration),
    attributes = hidden(fields), failed = failed and why or nil,
  })
end

local function export(root)
  ---Nanoseconds since 1970 have more digits than a Lua number.
  local function nanos(at)
    local ms = wallOf(root, at)
    local whole = math.floor(ms)
    return ("%.0f%06.0f"):format(whole, math.floor((ms - whole) * 1000) * 1000)
  end
  local spans = {}
  local function add(span)
    -- A file holds only one kind of data, so what was logged goes with the span here.
    local events = {}
    for _, entry in ipairs(span.entries) do
      if entry.level then
        local fields = attributes(entry.fields)
        fields[#fields + 1] = { key = "level", value = { stringValue = entry.level } }
        events[#events + 1] = { name = secret.hide(entry.message), timeUnixNano = nanos(entry.start), attributes = fields }
      end
    end
    local failed, why, fields = verdict(span)
    spans[#spans + 1] = {
      traceId = traceOf(span), spanId = idOf(span), flags = 1,
      parentSpanId = span.parent and idOf(span.parent) or root.remote, traceState = root.state,
      name = secret.hide(span.as or span.name), kind = KINDS[span.kind] or 1,
      startTimeUnixNano = nanos(span.start),
      endTimeUnixNano = nanos(span.start + (span.duration or root.start + root.duration - span.start)),
      attributes = attributes(fields), events = events,
      status = failed and { code = 2, message = why } or { code = 0 },
    }
    for _, entry in ipairs(span.entries) do
      if not entry.level then add(entry) end
    end
  end
  add(root)
  settings.resource = settings.resource or resource()
  local line = json.encode({ resourceSpans = { {
    resource = settings.resource,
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

---The headers that tell another server which trace a request belongs to, or nil.
---@return string? traceparent
---@return string? tracestate
function log.traceparent()
  local fiber = Effect.currentFiber()
  local span = fiber and fiber.context[SPAN]
  if not span or span.root.sampled == nil then return nil end
  return "00-" .. traceOf(span) .. "-" .. idOf(span) .. (span.root.sampled and "-01" or "-00"), span.root.state
end

---Whether to keep a trace of which the root is this. The same trace gives the same everywhere.
local function sample(root, followed)
  if followed ~= nil and settings.follow then return followed end
  if settings.share >= 1 then return true end
  -- 52 bits, which a number can hold.
  return settings.share > 0 and tonumber(traceOf(root):sub(-13), 16) / 2 ^ 52 >= 1 - settings.share
end

---Take over the trace of a request, if its headers have one. Says whether that is kept elsewhere.
local function continue(root, remote, state)
  local version, trace, parent, flags, rest = remote:lower():match("^(%x%x)%-(%x+)%-(%x+)%-(%x%x)(.*)$")
  if not version or #trace ~= 32 or #parent ~= 16 or version == "ff" or version == "00" and rest ~= "" then return nil end
  if not trace:find("[^0]") or not parent:find("[^0]") then return nil end
  root.trace, root.remote = trace, parent
  if state and #state <= 512 and not state:find("[^\32-\126]") then root.state = state end
  return tonumber(flags, 16) % 2 == 1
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

---Fields for people, and for OpenTelemetry the same ones or, from the runtime, `standard` ones.
local function describeWith(span, fields, standard)
  plainFields(fields, span.fields)
  plainFields(standard or fields, span.attributes)
end

local function open(fiber, name, fields, kind, standard, remote, state)
  local parent = fiber.context[SPAN]
  local span = { name = name, kind = kind, parent = parent }
  span.root = parent and parent.root or span
  if not parent then
    local wanted = configured()
    span.count, span.keep, span.tree = 0, wanted.tree, wanted.tree
    if wanted.standard then
      span.sampled = sample(span, remote and continue(span, remote, state))
      span.keep = span.keep or span.sampled
      span.tree = span.tree or span.sampled and wanted.file ~= nil
    end
  end
  -- Otherwise only its name is ever looked at.
  if span.root.keep then
    span.fields, span.attributes, span.entries, span.start = {}, {}, {}, fiber.scheduler:precise()
    describeWith(span, fields, standard)
    -- Until its route is known. The path would make a name of its own for each page.
    if kind == "server" and standard then
      local method = standard["http.request.method"]
      span.as = method == "_OTHER" and "HTTP" or method
    end
    if not parent then span.wall = wall() elseif span.root.tree then add(parent, span) end
  end
  return span
end

---The span that each reason of a failure comes from.
local stoppedIn = setmetatable({}, { __mode = "k" })

local function close(span, exit, scheduler)
  local root = span.root
  if root.keep then span.duration = scheduler:precise() - span.start end
  if exit._op == "Failure" then
    if root.keep then span.outcome = describe(exit.cause) end
    for _, reason in ipairs(exit.cause.reasons) do
      -- The innermost span ends first.
      if reason._tag ~= "Interrupt" and not reason.inside then 
        reason.inside = path(span)
        if root.sampled ~= nil then stoppedIn[reason] = span end
      end
    end
  end
  if root.sampled and settings.sendSpan then send(span) end
  if root ~= span or not root.tree then return end
  if settings.file and root.sampled then export(span) end
  if not settings.tree then return end
  local lines = {}
  render(span, "", true, lines)
  dropped(span, lines)
  lines[1] = "trace: " .. lines[1]
  write("info", table.concat(lines, "\n"))
end

---Run `body` as a step called `name`, and return its result.
---@param kind "server"|"client"|nil
---@param standard table? attributes with OpenTelemetry's names, in place of `fields`
---@param remote string? a header like the one that `traceparent` gives
---@param state string? the header `tracestate`
function log.within(name, body, fields, kind, standard, remote, state)
  local fiber = Effect.currentFiber()
  if not fiber then error("run() called outside Effect.gen", 2) end
  local span = open(fiber, name, fields, kind, standard, remote, state)
  return Effect.insideWith(SPAN, span, body, function(exit) close(span, exit, fiber.scheduler) end)
end

---The same for steps of the runtime itself, which cost nothing unless someone wants
---the trace. `about` gives what OpenTelemetry calls the step, and its attributes.
---@param about (fun(): string, table)?
function log.step(name, body, kind, about)
  local span = current()
  if span and not span.root.keep or not span and not configured().trace then return body() end
  name = type(name) == "function" and name() or name
  if not (about and settings.standard) then return log.within(name, body, nil, kind) end
  local as, standard = about()
  return log.within(name, function()
    current().as = as
    return body()
  end, nil, kind, standard)
end

function log.span(name, body, fields) return log.within(name, body, fields) end

---`standard` is for the runtime: what OpenTelemetry gets in place of `fields`.
function log.annotate(fields, standard)
  local span = current()
  if span and span.root.keep then describeWith(span, fields, standard) end
end

---Call the request that is being answered by its route.
function log.nameRequest(method, route)
  local span = current()
  local root = span and span.root
  if not root or root.kind ~= "server" then return end
  root.name = method .. " " .. route
  root.as = root.name
  if root.keep then root.attributes["http.route"] = route end
end

---What a URL and a server are to OpenTelemetry. What follows a `?` often holds a key.
---@param url string
function log.aboutUrl(url)
  local clean = url:match("^[^?#]*"):gsub("//[^/]*@", "//REDACTED:REDACTED@")
  local scheme, authority = clean:match("^(%a+)://([^/]+)")
  local name, port = (authority or ""):gsub("^.*@", ""):match("^(.-):?(%d*)$")
  return {
    ["url.full"] = clean, ["server.address"] = name ~= "" and name or nil,
    ["server.port"] = tonumber(port) or (scheme or ""):lower() == "https" and 443 or 80,
  }
end

---What OpenTelemetry calls a statement in SQL, such as `SELECT notes`, and its attributes. Values are never
---in it, only their places.
---@param system "postgresql"|"sqlite"
function log.aboutSql(system, sql)
  local plain = " " .. sql:gsub("%s+", " "):match("^ ?(.-) ?$") .. " "
  local what = (plain:match("^ (%a+)") or ""):upper()
  -- `WITH` can begin any of them, so it stays as it is.
  local before = ({ SELECT = " [Ff][Rr][Oo][Mm] ", DELETE = " [Ff][Rr][Oo][Mm] ", INSERT = " [Ii][Nn][Tt][Oo] ",
    REPLACE = " [Ii][Nn][Tt][Oo] ", UPDATE = "^ %a+ " })[what]
  local from = before and select(2, plain:find(before))
  local name = from and plain:match('^"?([%w_.]+)"?', from + 1)
  local as = what == "" and system or name and what .. " " .. name or what
  return as, {
    ["db.system.name"] = system, ["db.query.text"] = plain:sub(2, -2),
    ["db.operation.name"] = what ~= "" and what or nil, ["db.collection.name"] = name,
  }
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
    local root = { fields = {}, attributes = {}, entries = {}, keep = true, tree = true, captured = true, count = 0, start = fiber.scheduler:precise() }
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

---Give a message to the server, which sends it.
---@param span luajoon.Span?
local function sendLog(level, text, fields, span)
  local record = {
    at = wall(), severity = SEVERITIES[level][1], level = SEVERITIES[level][2],
    text = secret.hide(text), attributes = hidden(fields),
  }
  if span and span.root.sampled ~= nil then
    record.trace, record.span, record.sampled = traceOf(span), idOf(span), span.root.sampled
  end
  settings.sendLog(record)
end

local function message(level, text, fields)
  local span, fiber = current()
  local wanted = LEVELS[level] >= configured().level and not (span and span.root.captured)
  local keep = span and span.root.keep and span.root.tree
  if not wanted and not keep then return end
  local entry = { level = level, message = text, fields = plainFields(fields) }
  if keep then
    entry.start = fiber.scheduler:precise()
    add(span, entry)
  end
  if not wanted then return end
  if settings.sendLog then sendLog(level, text, entry.fields, span) end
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

---Send why a request or the program stopped, which the server has written by itself.
---@param text string
---@param cause table?
function log.stopped(text, cause)
  if not configured().sendLog then return end
  local reason = cause and Cause.squash(cause) or {}
  local fields, span = {}, nil
  if cause then
    local outcome = describe(cause)
    fields["exception.type"], fields["exception.message"] = outcome.type, outcome.text
    fields["exception.stacktrace"] = reason.trace and reason.trace:gsub("^\n", "")
    for _, one in ipairs(cause.reasons) do span = span or stoppedIn[one] end
  end
  sendLog("error", text:match("^[^\n]*"), fields, span)
end

function log.logDebug(text, fields) message("debug", text, fields) end
function log.logInfo(text, fields) message("info", text, fields) end
function log.logWarning(text, fields) message("warning", text, fields) end
function log.logError(text, fields) message("error", text, fields) end

return log
