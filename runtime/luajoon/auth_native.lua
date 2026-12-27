-- C libraries through LuaJIT's FFI, for auth.lua: libargon2 for passwords, and OpenSSL for
-- the rest. `luajoon serve` puts server/src/secrets.rs in place of this file, so this is for
-- OpenResty and LuaJIT by itself. It may run on an nginx worker thread, which has a Lua state
-- of its own, so it uses nothing else from the runtime.

-- What OWASP recommends first: 19 MB, twice. secrets.rs has the same numbers. A hash holds
-- those it was made with, so these can grow later.
local MEMORY, PASSES, LANES = 19 * 1024, 2, 1

local ffi, C, argon2

---Find the C library, or raise what went wrong.
local function load()
  if C then return end
  local found
  found, ffi = pcall(require, "ffi")
  if not found then error("passwords and tokens need LuaJIT", 0) end
  -- nginx can load this file twice in one process.
  pcall(ffi.cdef, [[
    int RAND_bytes(unsigned char *buf, int num);
    unsigned char *SHA256(const unsigned char *d, size_t n, unsigned char *md);
    int CRYPTO_memcmp(const void *a, const void *b, size_t len);
    int EVP_PBE_scrypt(const char *pass, size_t passlen, const unsigned char *salt, size_t saltlen,
      uint64_t N, uint64_t r, uint64_t p, uint64_t maxmem, unsigned char *key, size_t keylen);
  ]])
  -- nginx usually has the library already. Another version next to it could clash.
  if pcall(function() return ffi.C.EVP_PBE_scrypt end) then
    C = ffi.C
    return
  end
  for _, name in ipairs({
    "crypto", "libcrypto.so.3", "libcrypto.so.1.1", "libcrypto.3.dylib",
    "libcrypto-3-x64", "libcrypto-4-x64", "libcrypto-1_1-x64",
  }) do
    local ok, lib = pcall(ffi.load, name)
    if ok then
      C = lib
      return
    end
  end
  error("OpenSSL's crypto library isn't installed", 0)
end

---The same for libargon2, which only passwords need.
local function loadArgon2()
  if argon2 then return end
  load()
  pcall(ffi.cdef, [[
    int argon2id_hash_encoded(uint32_t t, uint32_t m, uint32_t p, const void *pass, size_t passlen,
      const void *salt, size_t saltlen, size_t hashlen, char *encoded, size_t encodedlen);
    int argon2id_verify(const char *encoded, const void *pass, size_t passlen);
    const char *argon2_error_message(int code);
  ]])
  for _, name in ipairs({ "argon2", "libargon2.so.1", "libargon2", "/opt/homebrew/lib/libargon2.dylib" }) do
    local ok, lib = pcall(ffi.load, name)
    if ok then
      argon2 = lib
      return
    end
  end
  error("passwords need the library libargon2 here (on Debian and Ubuntu, the package `libargon2-1`)", 0)
end

local function wrong(code)
  error("can't work out a password's hash: " .. ffi.string(argon2.argon2_error_message(code)), 0)
end

local native = {}

---The usual text for an Argon2id hash, such as `$argon2id$v=19$m=19456,t=2,p=1$...`, with a
---new salt.
---@param password string
function native.hash(password)
  loadArgon2()
  local salt, out = native.random(16), ffi.new("char[128]")
  local code = argon2.argon2id_hash_encoded(PASSES, MEMORY, LANES, password, #password, salt, #salt, 32, out, 128)
  if code ~= 0 then wrong(code) end
  return ffi.string(out)
end

---@param password string
---@param hash string
function native.verify(password, hash)
  loadArgon2()
  local code = argon2.argon2id_verify(hash, password, #password)
  if code ~= 0 and code ~= -35 then wrong(code) end -- ARGON2_VERIFY_MISMATCH
  return code == 0
end

---@param size number of bytes
function native.random(size)
  load()
  local out = ffi.new("unsigned char[?]", size)
  if C.RAND_bytes(out, size) ~= 1 then error("OpenSSL has no random numbers", 0) end
  return ffi.string(out, size)
end

---@param text string
function native.sha256(text)
  load()
  local out = ffi.new("unsigned char[32]")
  C.SHA256(text, #text, out)
  return ffi.string(out, 32)
end

---For hashes from before Argon2id.
---@param text string
---@param salt string
---@param n number a power of 2; memory and time grow with it
---@param r number
---@param p number
function native.scrypt(text, salt, n, r, p)
  load()
  local out = ffi.new("unsigned char[32]")
  local memory = 128 * r * (n + p) + 1048576
  if C.EVP_PBE_scrypt(text, #text, salt, #salt, n, r, p, memory, out, 32) ~= 1 then
    error("OpenSSL can't work out a password's hash", 0)
  end
  return ffi.string(out, 32)
end

---Compare without showing through the time it takes where the difference is.
function native.equal(a, b)
  load()
  return #a == #b and C.CRYPTO_memcmp(a, b, #a) == 0
end

return native
