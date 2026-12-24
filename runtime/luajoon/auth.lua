-- Passwords and tokens for .joon programs, declared in lib/clients.d.joon.

local Effect = require("luajoon.effect")
local native = require("luajoon.auth_native")

---nginx's threads, the ones that SQLite uses too.
local POOL = "luajoon"

-- What OWASP recommends for scrypt with 32 MB. A hash holds the numbers it was made
-- with, so these can grow later.
local N, R, P = 32768, 8, 3

local auth = {}

local function hex(bytes)
  return (bytes:gsub(".", function(c) return ("%02x"):format(c:byte()) end))
end

local function unhex(text)
  return (text:gsub("%x%x", function(pair) return string.char(tonumber(pair, 16)) end))
end

---On a thread if nginx has some, because this takes about a tenth of a second.
local function scrypt(...)
  local args = { ... }
  return Effect.run(Effect.withFiber(function(fiber)
    local ngx = rawget(_G, "ngx")
    if not (ngx and ngx.run_worker_thread and fiber.scheduler.spawn) then
      return Effect.sync(function() return native.scrypt(unpack(args, 1, 5)) end)
    end
    return Effect.async(function(resume)
      return fiber.scheduler:spawn(function()
        local ok, result = ngx.run_worker_thread(POOL, "luajoon.auth_native", "scrypt", unpack(args, 1, 5))
        -- Without `thread_pool` in nginx.conf.
        return ok and result or native.scrypt(unpack(args, 1, 5))
      end, function(ok, result)
        resume(ok and Effect.succeed(result) or Effect.die(result.defect))
      end)
    end)
  end))
end

---@param password string
function auth.hashPassword(password)
  local salt = native.random(16)
  return ("scrypt$%d$%d$%d$%s$%s"):format(N, R, P, hex(salt), hex(scrypt(password, salt, N, R, P)))
end

---Takes as long without a hash, so that nobody can find out who has an account.
---@param password string
---@param hash string?
function auth.checkPassword(password, hash)
  if not hash then
    scrypt(password, "no such account", N, R, P)
    return false
  end
  local n, r, p, salt, key = hash:match("^scrypt%$(%d+)%$(%d+)%$(%d+)%$(%x+)%$(%x+)$")
  if not n then error("this isn't a hash from `hashPassword`", 0) end
  return native.equal(scrypt(password, unhex(salt), tonumber(n), tonumber(r), tonumber(p)), unhex(key))
end

function auth.randomToken() return hex(native.random(32)) end

---@param text string
function auth.digest(text) return hex(native.sha256(text)) end

return auth
