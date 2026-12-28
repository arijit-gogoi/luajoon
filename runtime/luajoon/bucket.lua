-- Storage online that speaks S3, for files.lua. Each request is signed with the secret, as AWS
-- describes under "Signature Version 4".

local Effect = require("luajoon.effect")

local bucket = {}

---How often to ask again when the storage is busy, how long to wait before each, and how long one
---request can take, in milliseconds.
local PAUSES, PATIENCE = { 200, 1000 }, 60000

local function hex(bytes) return ("%02x"):rep(#bytes):format(bytes:byte(1, -1)) end

local function sha256(text) return require("luajoon.auth_native").sha256(text) end

---`xor` of each byte with a number, as a table for `gsub`. Lua 5.1 has no operator for it.
local function mask(with)
  local out = {}
  for byte = 0, 255 do
    local result, a, b, bit = 0, byte, with, 1
    while bit < 256 do
      if a % 2 ~= b % 2 then result = result + bit end
      a, b, bit = math.floor(a / 2), math.floor(b / 2), bit * 2
    end
    out[string.char(byte)] = string.char(result)
  end
  return out
end

local INNER, OUTER = mask(0x36), mask(0x5c)

---@param key string
---@param text string
---@return string bytes
function bucket.hmac(key, text)
  if #key > 64 then key = sha256(key) end
  key = key .. ("\0"):rep(64 - #key)
  return sha256(key:gsub(".", OUTER) .. sha256(key:gsub(".", INNER) .. text))
end

local function unescape(text)
  return (text:gsub("%%(%x%x)", function(code) return string.char(tonumber(code, 16)) end))
end

---@param url string such as `https://key:secret@account.r2.cloudflarestorage.com/bucket?region=auto`
function bucket.parse(url)
  local scheme, key, password, host, path, query = url:match("^(https?)://([^:@/?#]+):([^:@/?#]+)@([%w%.%-:]+)([^?#]*)%??([^#]*)$")
  if not scheme then return nil end
  path = path:gsub("/+$", "")
  if path:find("[^%w%-_%./]") then return nil end
  local region
  for name, value in query:gmatch("([^&=]+)=([^&]*)") do
    if name ~= "region" or not value:find("^[%w%-]+$") then return nil end
    region = value
  end
  if query ~= "" and not region then return nil end
  -- Most have it in their name, as in `bucket.s3.eu-west-1.amazonaws.com`. Others take the oldest one,
  -- as R2 and MinIO do.
  region = region or ("." .. host):match("%.s3%.([%w%-]+)%.[%w%-]+%.%w+$") or "us-east-1"
  return { scheme = scheme, host = host, path = path, key = unescape(key), secret = unescape(password), region = region }
end

---The headers for a request, with its signature.
---@param storage table
---@param method string
---@param path string without characters that would have to be escaped
---@param body string
---@param time string such as "20261228T060000Z"
---@param extra { [string]: string }? more headers, with names in lower case
function bucket.sign(storage, method, path, body, time, extra)
  local day, content = time:sub(1, 8), hex(sha256(body))
  local headers = { ["host"] = storage.host, ["x-amz-content-sha256"] = content, ["x-amz-date"] = time }
  for name, value in pairs(extra or {}) do headers[name] = value end
  local names, lines = {}, {}
  for name in pairs(headers) do names[#names + 1] = name end
  table.sort(names)
  for i, name in ipairs(names) do lines[i] = name .. ":" .. headers[name] .. "\n" end
  local signed = table.concat(names, ";")
  local request = table.concat({ method, path, "", table.concat(lines), signed, content }, "\n")
  local scope = day .. "/" .. storage.region .. "/s3/aws4_request"
  local text = table.concat({ "AWS4-HMAC-SHA256", time, scope, hex(sha256(request)) }, "\n")
  local key = "AWS4" .. storage.secret
  for _, part in ipairs({ day, storage.region, "s3", "aws4_request", text }) do key = bucket.hmac(key, part) end
  headers.authorization = "AWS4-HMAC-SHA256 Credential=" .. storage.key .. "/" .. scope .. ", SignedHeaders=" .. signed
    .. ", Signature=" .. hex(key)
  headers.host = nil
  return headers
end

---Ask once. Gives the answer, or nil and what is wrong.
local function ask(storage, method, name, body, extra)
  local path = storage.path .. "/" .. name
  local headers = bucket.sign(storage, method, path, body or "", os.date("!%Y%m%dT%H%M%SZ"), extra)
  local url = storage.scheme .. "://" .. storage.host .. path
  local answer, problem
  Effect.run(Effect.gen(function()
    answer = require("luajoon.std").timeout(PATIENCE, function()
      return require("luajoon.http").fetch(url, { method = method, headers = headers, body = body })
    end)
  end):catchAll(function(err)
    problem = err.message or "it took too long"
    return Effect.void
  end))
  return answer, problem
end

---What the storage says is wrong, such as "SignatureDoesNotMatch".
local function codeOf(answer) return answer.body:match("<Code>([%w%.]+)</Code>") end

---@param storage table from `parse`
---@param fail fun(message: string)
function bucket.open(storage, fail)
  ---All of these can be sent twice.
  local function send(method, name, body, extra)
    local answer, problem
    for try = 1, #PAUSES + 1 do
      answer, problem = ask(storage, method, name, body, extra)
      if answer and answer.status < 500 and answer.status ~= 429 then return answer end
      if PAUSES[try] then require("luajoon.std").sleep(PAUSES[try]) end
    end
    if not answer then return fail("the storage can't be reached: " .. problem) end
    return answer
  end

  local function refused(answer, what, name)
    local code = codeOf(answer)
    fail("the storage doesn't " .. what .. " `" .. name .. "`: " .. (code and code .. ", " or "") .. "status " .. answer.status)
  end

  return {
    save = function(name, content)
      local kind = require("luajoon.files").kindOf(name) or "application/octet-stream"
      local answer = send("PUT", name, content, { ["content-type"] = kind })
      if answer.status ~= 200 then refused(answer, "save", name) end
    end,
    load = function(name)
      local answer = send("GET", name)
      if answer.status == 200 then return answer.body end
      -- A bucket that isn't there is a mistake in the settings.
      if answer.status ~= 404 or codeOf(answer) == "NoSuchBucket" then refused(answer, "load", name) end
      return nil
    end,
    remove = function(name)
      local answer = send("DELETE", name)
      local gone = answer.status == 404 and codeOf(answer) ~= "NoSuchBucket"
      if not (gone or answer.status == 200 or answer.status == 204) then refused(answer, "delete", name) end
    end,
  }
end

return bucket
