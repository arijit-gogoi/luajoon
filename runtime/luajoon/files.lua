-- Files from visitors and where to keep them, declared in lib/files.d.joon. The server receives
-- them (server/src/uploads.rs), works on pictures and has the disk; bucket.lua is for storage online.

local bucket = require("luajoon.bucket")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local log = require("luajoon.log")
local secret = require("luajoon.secret")

local files = {}

---The most bytes of a form, and files in it, unless the program says otherwise.
local SIZE, COUNT = 20 * 1024 * 1024, 10
local LONGEST = 1600
---Where `luajoon dev` keeps files without a setting.
local DIRECTORY = "file:uploads"

local function fail(tag, message, status)
  return Effect.run(Effect.fail({ _tag = "luajoon.files/" .. tag, message = message, status = status }))
end

local function needServer(what)
  if not (host and host.receive) then
    error("`" .. what .. "` works in `luajoon serve`, `run` and `test`, but not here", 0)
  end
end

---Wait for what the server has started.
local function wait(id) return require("luajoon.scheduler.server").wait(id) end

-- Receiving -------------------------------------------------------------------------------

---@param found table what the server gives for a file
local function asUpload(found)
  local content = found.content
  return {
    field = found.field, name = found.name, kind = found.kind, size = found.size,
    text = function() return content:text() end,
    -- For `shrink`, so that the content doesn't go through Lua.
    _content = content,
  }
end

function files.receive(request, options)
  needServer("receive")
  options = options or {}
  local size, count = options.size or SIZE, options.files or COUNT
  local kind = request.headers["content-type"] or ""
  local scheduler = Effect.currentFiber().scheduler
  return log.step("receive", function()
    local id
    if request.body == "" and scheduler.request then
      id = host.receive(scheduler.id, size, count)
      if not id and kind:lower():find("^multipart/form%-data") then
        error("this form has been received already; keep what `receive` gave", 0)
      end
    end
    local form, problem, status = wait(id or host.parseForm(request.body, kind, size, count))
    if not form then fail("UploadError", problem, status) end
    for i, found in ipairs(form.files) do form.files[i] = asUpload(found) end
    log.annotate({ files = #form.files }, { ["luajoon.files.count"] = #form.files })
    function form:file(field)
      for _, one in ipairs(self.files) do
        if one.field == field then return one end
      end
      return nil
    end
    return form
  end)
end

function files.newUpload(field, name, content)
  needServer("newUpload")
  return asUpload({ field = field, name = name, kind = "", size = #content, content = host.upload(content) })
end

function files.newFormRequest(path, fields, uploads)
  local boundary = "luajoon-" .. require("luajoon.auth").randomToken()
  local parts, names = {}, {}
  local function add(head, content)
    parts[#parts + 1] = "--" .. boundary .. "\r\nContent-Disposition: form-data; " .. head .. "\r\n\r\n" .. content .. "\r\n"
  end
  -- What browsers write for these in a name.
  local function quoted(text)
    return '"' .. text:gsub('["\r\n]', function(c) return ("%%%02X"):format(c:byte()) end) .. '"'
  end
  for name in pairs(fields) do names[#names + 1] = name end
  table.sort(names)
  for _, name in ipairs(names) do add("name=" .. quoted(name), fields[name]) end
  for _, one in ipairs(uploads) do
    local kind = one.kind ~= "" and one.kind or "application/octet-stream"
    add("name=" .. quoted(one.field) .. "; filename=" .. quoted(one.name) .. "\r\nContent-Type: " .. kind, one:text())
  end
  return {
    method = "POST", path = path, query = {},
    headers = { ["content-type"] = "multipart/form-data; boundary=" .. boundary },
    body = table.concat(parts) .. "--" .. boundary .. "--\r\n",
  }
end

function files.shrink(upload, longest)
  needServer("shrink")
  longest = longest or LONGEST
  if not (longest >= 1 and longest <= 65535) then error("a picture's side can have 1 to 65535 pixels", 0) end
  return log.step("shrink", function()
    local picture, problem = wait(host.shrink(upload._content, math.floor(longest)))
    if not picture then fail("PictureError", problem) end
    log.annotate({ from = upload.size, to = #picture.content },
      { ["luajoon.picture.size_before"] = upload.size, ["luajoon.picture.size_after"] = #picture.content })
    return picture
  end)
end

-- Keeping ---------------------------------------------------------------------------------

---Whether a name is fine everywhere: as a path, in an address, and in any storage.
local function isName(name)
  if #name > 900 or not name:find("^[%w%-_%./]+$") then return false end
  for part in (name .. "/"):gmatch("([^/]*)/") do
    if part == "" or #part > 200 or part:sub(1, 1) == "." then return false end
  end
  return true
end

---A `Files` that only gives good names to `place`, whose functions fail with a text.
local function named(place)
  return {
    save = function(name, content)
      if not isName(name) then
        error("`" .. name .. "` can't be the name of a file; use letters, digits, `-`, `_`, `.` and `/`", 0)
      end
      place.save(name, content)
    end,
    -- These names often come from an address, where anything can be.
    load = function(name)
      if not isName(name) then return nil end
      return place.load(name)
    end,
    delete = function(name)
      if isName(name) then place.remove(name) end
    end,
  }
end

local function onDisk(directory)
  local function call(what, name, ...)
    local extra = { ... }
    return log.step("files " .. what, function()
      local result, problem = wait(host[what](directory .. "/" .. name, extra[1]))
      if problem then fail("FilesError", "can't " .. what .. " `" .. name .. "`: " .. problem) end
      return result
    end)
  end
  return {
    save = function(name, content) call("save", name, content) end,
    load = function(name)
      local content = call("load", name)
      if content == true then return nil end
      return content
    end,
    remove = function(name) call("remove", name) end,
  }
end

---What `openFiles` has read, since a web app calls it for every request.
local places = {}

local function placeOf(url)
  local directory = url:match("^file:(.+)$")
  if directory then return named(onDisk((directory:gsub("(.)/+$", "%1")))) end
  local storage = bucket.parse(url)
  if not storage then
    -- It can hold a password, so this doesn't show it.
    error("the address for files must be such as \"file:uploads\" or "
      .. "\"https://key:secret@account.r2.cloudflarestorage.com/bucket\"", 0)
  end
  return named(bucket.open(storage, function(message) fail("FilesError", message) end))
end

function files.openFiles(url)
  needServer("openFiles")
  if not url and not host.dev then
    error("there is no address for files; set one, such as \"file:uploads\", or use `luajoon dev`", 0)
  end
  url = url and secret.reveal(url) or DIRECTORY
  places[url] = places[url] or placeOf(url)
  return places[url]
end

function files.newMemoryFiles()
  local all = {}
  return named({
    save = function(name, content) all[name] = content end,
    load = function(name) return all[name] end,
    remove = function(name) all[name] = nil end,
  })
end

-- Sending ---------------------------------------------------------------------------------

---What a browser can show without running anything in it. SVG and HTML aren't among them.
local KINDS = {
  jpg = "image/jpeg", jpeg = "image/jpeg", png = "image/png", gif = "image/gif", webp = "image/webp",
  avif = "image/avif", pdf = "application/pdf", txt = "text/plain; charset=utf-8",
}

---@param name string
function files.kindOf(name) return KINDS[(name:match("%.(%w+)$") or ""):lower()] end

function files.sendFile(request, name, options)
  local Files = Effect.use("luajoon.files/Files")
  local content = Files.load(name)
  if not content then
    return { status = 404, headers = { ["Content-Type"] = "text/plain; charset=utf-8" }, body = "not found\n" }
  end
  local kind = files.kindOf(name)
  local tag = '"' .. require("luajoon.auth").digest(content):sub(1, 32) .. '"'
  local headers = {
    ["Content-Type"] = kind or "application/octet-stream",
    -- Otherwise a browser could take a text for a page.
    ["X-Content-Type-Options"] = "nosniff",
    ["Cache-Control"] = options and options.forever and "public, max-age=31536000, immutable" or "private, no-cache",
    ["ETag"] = tag,
  }
  if not kind then headers["Content-Disposition"] = "attachment" end
  local known = request.headers["if-none-match"]
  if known and known:find(tag, 1, true) then return { status = 304, headers = headers, body = "" } end
  return { status = 200, headers = headers, body = content }
end

return files
