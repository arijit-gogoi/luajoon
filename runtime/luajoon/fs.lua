-- Files for .joon programs, declared in lib/luajoon.d.joon. With luv, other
-- fibers keep running meanwhile. Without it, plain Lua's `io` is used.

local Effect = require("luajoon.effect")
require("luajoon.scope") -- adds acquireUseRelease

local CHUNK = 65536
local DEFAULT_MODE = 438 -- 0666, before the umask

local function fail(path, message)
  return Effect.fail({ _tag = "luajoon.fs/FsError", path = path, message = message })
end

-- Call `uv.fs_<name>(...)` and wait for its result.
local function request(uv, path, name, ...)
  local args = { ... }
  return Effect.async(function(resume)
    args[#args + 1] = function(err, result)
      if err then return resume(fail(path, err)) end
      resume(Effect.succeed(result))
    end
    local req = uv["fs_" .. name]((unpack or table.unpack)(args))
    return function() req:cancel() end
  end)
end

local function withFile(uv, path, flags, use)
  return Effect.acquireUseRelease(
    Effect.suspend(function() return request(uv, path, "open", path, flags, DEFAULT_MODE) end),
    use,
    function(fd) return request(uv, path, "close", fd) end
  )
end

local function readAsync(uv, path)
  return withFile(uv, path, "r", function(fd)
    local chunks = {}
    local function nextChunk()
      return request(uv, path, "read", fd, CHUNK, -1):flatMap(function(chunk)
        if chunk == "" then return Effect.succeed(table.concat(chunks)) end
        chunks[#chunks + 1] = chunk
        return nextChunk()
      end)
    end
    return nextChunk()
  end)
end

local function writeAsync(uv, path, flags, text)
  return withFile(uv, path, flags, function(fd)
    local function rest(from)
      if from > #text then return Effect.void end
      return request(uv, path, "write", fd, text:sub(from), -1):flatMap(function(n) return rest(from + n) end)
    end
    return rest(1)
  end)
end

local function readBlocking(path)
  return Effect.suspend(function()
    local file, err = io.open(path, "rb")
    if not file then return fail(path, err) end
    local text, problem = file:read("*a")
    file:close()
    if not text then return fail(path, problem) end
    return Effect.succeed(text)
  end)
end

local function writeBlocking(path, flags, text)
  return Effect.suspend(function()
    local file, err = io.open(path, flags .. "b")
    if not file then return fail(path, err) end
    local ok, problem = file:write(text)
    local closed, late = file:close()
    if not (ok and closed) then return fail(path, problem or late) end
    return Effect.void
  end)
end

local function write(path, flags, text)
  Effect.run(Effect.withFiber(function(fiber)
    local uv = fiber.scheduler.uv
    return uv and writeAsync(uv, path, flags, text) or writeBlocking(path, flags, text)
  end))
end

local fs = {}

function fs.readFile(path)
  return Effect.run(Effect.withFiber(function(fiber)
    local uv = fiber.scheduler.uv
    return uv and readAsync(uv, path) or readBlocking(path)
  end))
end

function fs.writeFile(path, text) write(path, "w", text) end
function fs.appendFile(path, text) write(path, "a", text) end

return fs
