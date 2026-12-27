-- OpenSSL's C library through LuaJIT's FFI, for auth.lua. It may run on an nginx
-- worker thread, which has a Lua state of its own, so it uses nothing else from
-- the runtime.

local ffi, C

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
    int OPENSSL_init_crypto(uint64_t opts, const void *settings);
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
      -- OPENSSL_INIT_NO_ATEXIT, which only counts before anything else. Otherwise OpenSSL
      -- frees what it holds while the program exits, and a thread that ends just then crashes.
      lib.OPENSSL_init_crypto(0x80000, nil)
      C = lib
      return
    end
  end
  error("OpenSSL's crypto library isn't installed", 0)
end

local native = {}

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
