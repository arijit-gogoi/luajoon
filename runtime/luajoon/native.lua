-- Calls Rust functions. The compiler makes a module from each Rust file, which describes
-- its functions with what is here. src/native/ in the compiler explains it.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local worker = require("luajoon.worker")

local hasFfi, ffi = pcall(require, "ffi")

local native = {}

---How deep tables can be, so that one which contains itself is an error.
local MAX_DEPTH = 100
---How long a function can hold up everything else before the log says so, in milliseconds.
local MAX_TIME = 20
---The most words that are kept for the next call.
local KEPT = 131072

-- What is written now: words of 8 bytes, of which `n` are used.
local capacity, words, bytes, n = 0, nil, nil, 0

local function grow(more)
  local size = math.max(capacity * 2, n + more, 256)
  local new = ffi.new("double[?]", size)
  if n > 0 then ffi.copy(new, words, n * 8) end
  capacity, words, bytes = size, new, ffi.cast("uint8_t*", new)
end

local function put(number)
  if n >= capacity then grow(1) end
  words[n] = number
  n = n + 1
end

local function wrong(value, wanted)
  error("it takes " .. wanted .. " there, not " .. (value == nil and "nil" or "a " .. type(value)), 0)
end

-- What is read now. It has to stay in memory until it is read.
local from, chars, at

local function take()
  at = at + 1
  return from[at - 1]
end

-- Each kind of value has a function to write one and a function to read one.

native.number = {
  write = function(v, _)
    if type(v) ~= "number" then wrong(v, "a number") end
    put(v)
  end,
  read = function() return tonumber(take()) end,
}

native.boolean = {
  write = function(v, _)
    if type(v) ~= "boolean" then wrong(v, "a boolean") end
    put(v and 1 or 0)
  end,
  read = function() return take() ~= 0 end,
}

native.text = {
  write = function(v, _)
    if type(v) ~= "string" then wrong(v, "a string") end
    local size = #v
    local count = math.ceil(size / 8)
    if n + count + 1 > capacity then grow(count + 1) end
    words[n] = size
    ffi.copy(bytes + (n + 1) * 8, v, size)
    n = n + 1 + count
  end,
  read = function()
    local size = take()
    local text = ffi.string(chars + at * 8, size)
    at = at + math.ceil(size / 8)
    return text
  end,
}

local function table_(v, depth)
  if type(v) ~= "table" then wrong(v, "a table") end
  if depth > MAX_DEPTH then error("a table is too deep for Rust, or contains itself", 0) end
end

function native.list(of)
  local write, read = of.write, of.read
  return {
    write = function(v, depth)
      table_(v, depth)
      local count = #v
      put(count)
      for i = 1, count do write(v[i], depth + 1) end
    end,
    read = function()
      local out = {}
      for i = 1, take() do out[i] = read() end
      return out
    end,
  }
end

function native.map(of)
  local write, read = of.write, of.read
  local key = native.text
  return {
    write = function(v, depth)
      table_(v, depth)
      local start, count = n, 0
      put(0)
      for k, one in pairs(v) do
        key.write(k)
        write(one, depth + 1)
        count = count + 1
      end
      words[start] = count
    end,
    read = function()
      local out = {}
      for _ = 1, take() do
        local k = key.read()
        out[k] = read()
      end
      return out
    end,
  }
end

function native.optional(of)
  local write, read = of.write, of.read
  return {
    write = function(v, depth)
      put(v == nil and 0 or 1)
      if v ~= nil then write(v, depth) end
    end,
    read = function()
      if take() ~= 0 then return read() end
    end,
  }
end

local function writeFields(fields, v, depth)
  for i = 1, #fields do fields[i][2].write(v[fields[i][1]], depth) end
end

local function readFields(fields, into)
  for i = 1, #fields do into[fields[i][1]] = fields[i][2].read() end
  return into
end

---Looked up by name when it is used, since a record can contain itself.
function native.record(records, name)
  return {
    write = function(v, depth)
      table_(v, depth)
      writeFields(records[name], v, depth + 1)
    end,
    read = function() return readFields(records[name], {}) end,
  }
end

-- The call ----------------------------------------------------------------------------

local call

local function connect()
  if not (hasFfi and rawget(_G, "jit")) then error("Rust functions need LuaJIT; Lua 5.4 can't call them", 0) end
  -- The file of the library, or in a program that contains the functions, their address.
  local place = require("luajoon.native_library")
  local kind = "uint32_t (*)(uint32_t, const double*, size_t, const double**, size_t*)"
  if type(place) == "string" then
    ffi.cdef("uint32_t luajoon_call(uint32_t, const double*, size_t, const double**, size_t*);")
    native.library = ffi.load(place)
    call = ffi.cast(kind, native.library.luajoon_call)
  else
    call = ffi.cast(kind, ffi.cast("void*", place))
  end
  native.output, native.written = ffi.new("const double*[1]"), ffi.new("size_t[1]")
end

---Call a function with what was written, and get ready to read the result.
local function start(number)
  if not call then connect() end
  local status = call(number, words, n, native.output, native.written)
  from, at = native.output[0], 0
  chars = ffi.cast("const uint8_t*", from)
  return tonumber(status)
end

---The same on another thread, whose Lua calls this. Goes from text to text, because
---that is what threads can give each other.
---@param number number
---@param input string
function native.remote(number, input)
  n = 0
  local count = #input / 8
  if count >= capacity then grow(count + 1) end
  ffi.copy(words, input, #input)
  n = count
  local status = start(number)
  local result = ffi.string(chars, native.written[0] * 8)
  native.shrink()
  return { status = status, result = result }
end

---Don't keep the memory of a large call.
function native.shrink()
  if capacity > KEPT then capacity, words, bytes, n = 0, nil, nil, 0 end
end

---Call a function on a thread, if there are some. The arguments are in `input`.
local function away(number, input)
  local answer = Effect.run(Effect.withFiber(function(fiber)
    if not (worker.possible() and fiber.scheduler.spawn) then
      return Effect.sync(function() return native.remote(number, input) end)
    end
    return Effect.async(function(resume)
      return fiber.scheduler:spawn(function()
        local ok, result = worker.run("luajoon.native", "remote", number, input)
        -- Without `thread_pool` in nginx.conf.
        if not ok and not host then return native.remote(number, input) end
        return ok and result or error(result, 0)
      end, function(ok, result)
        resume(ok and Effect.succeed(result) or Effect.die(result.defect))
      end)
    end)
  end))
  -- Aligned, which a text needn't be.
  local copy = ffi.new("double[?]", #answer.result / 8 + 1)
  ffi.copy(copy, answer.result, #answer.result)
  from, at, chars = copy, 0, ffi.cast("const uint8_t*", copy)
  return answer.status
end

---Say once for each function that it should be on a thread.
local told = {}
local function tooSlow(name, ms)
  if told[name] then return end
  told[name] = true
  local text = "luajoon: `%s` held up other requests for %d ms; with `/// luajoon: slow` above it, it runs on a thread"
  host.log(text:format(name, ms))
end

local function bind(module, name, number, arguments, result, failures, slow)
  local shown = module .. "." .. name
  local count = #arguments
  return function(...)
    if not (words or hasFfi) then connect() end
    n = 0
    if capacity == 0 then grow(1) end
    for i = 1, count do
      local v = (select(i, ...))
      local ok, problem = pcall(arguments[i].write, v, 0)
      if not ok then error("`" .. shown .. "`: argument " .. i .. ": " .. tostring(problem), 2) end
    end
    local status
    if slow then
      local input = ffi.string(words, n * 8)
      native.shrink()
      status = away(number, input)
    else
      local since = host and host.clock()
      status = start(number)
      if since and host.clock() - since > MAX_TIME then tooSlow(shown, host.clock() - since) end
      native.shrink()
    end
    if status == 0 then return result and result.read() end
    if status == 1 then
      local failure = failures[take() + 1]
      return Effect.run(Effect.fail(readFields(failure[2], { _tag = module .. "/" .. failure[1] })))
    end
    error("`" .. shown .. "`: " .. native.text.read(), 2)
  end
end

---@param name string as in `native.pdf`
---@param functions table<string, table> the number, arguments, result and errors of each
function native.module(name, functions)
  local out = {}
  for key, f in pairs(functions) do
    -- `f[3]` can be nil.
    out[key] = bind(name, key, f[1], f[2], f[3], f[4], f[5])
  end
  return out
end

return native
