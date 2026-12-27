-- Passwords and tokens for .joon programs, declared in lib/clients.d.joon.

local Effect = require("luajoon.effect")
local native = require("luajoon.auth_native")
local worker = require("luajoon.worker")

local auth = {}

local function hex(bytes) return ("%02x"):rep(#bytes):format(bytes:byte(1, -1)) end

local function unhex(text)
  return (text:gsub("%x%x", function(pair) return string.char(tonumber(pair, 16)) end))
end

---Call a function of `native` on a thread if there are some, because these are slow on purpose.
local function slowly(name, ...)
  local args = { ... }
  return Effect.run(Effect.withFiber(function(fiber)
    if not (worker.possible() and fiber.scheduler.spawn) then
      return Effect.sync(function() return native[name](unpack(args, 1, 5)) end)
    end
    return Effect.async(function(resume)
      return fiber.scheduler:spawn(function()
        local ok, result = worker.run("luajoon.auth_native", name, unpack(args, 1, 5))
        if ok then return result end
        -- Without `thread_pool` in nginx.conf.
        return native[name](unpack(args, 1, 5))
      end, function(ok, result)
        resume(ok and Effect.succeed(result) or Effect.die(result.defect))
      end)
    end)
  end))
end

---@param password string
function auth.hashPassword(password) return slowly("hash", password) end

---Takes as long without a hash, so that nobody can find out who has an account.
---@param password string
---@param hash string?
function auth.checkPassword(password, hash)
  if not hash then
    slowly("hash", password)
    return false
  end
  if hash:find("$argon2id$", 1, true) == 1 then return slowly("verify", password, hash) end
  -- LuaJoon made these before it had Argon2id.
  local n, r, p, salt, key = hash:match("^scrypt%$(%d+)%$(%d+)%$(%d+)%$(%x+)%$(%x+)$")
  if not n then error("this isn't a hash from `hashPassword`", 0) end
  return native.equal(slowly("scrypt", password, unhex(salt), tonumber(n), tonumber(r), tonumber(p)), unhex(key))
end

function auth.randomToken() return hex(native.random(32)) end

---@param text string
function auth.digest(text) return hex(native.sha256(text)) end

return auth
