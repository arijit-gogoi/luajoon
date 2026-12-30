-- Running other programs, declared in lib/process.d.joon. server/src/commands.rs starts them and
-- waits for them, so this needs the Lua in `luajoon`.

local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local log = require("luajoon.log")

local process = {}

---How much of a program's last line a message shows, in bytes.
local LONGEST = 300

local function fail(command, code, message, out, err)
  return Effect.run(Effect.fail({
    _tag = "luajoon.process/CommandError",
    command = command,
    code = code,
    message = message,
    out = out or "",
    err = err or "",
  }))
end

---Wait until a program has ended. An interrupt stops it, and waits for that.
---@param begin fun(): integer
local function finished(begin)
  return Effect.withFiber(function(fiber)
    return Effect.async(function(resume)
      local ended, wake = false, nil
      local id = begin()
      fiber.scheduler:expect(id, function(...)
        ended = true
        if wake then return wake(Effect.void) end
        resume(Effect.succeed({ ... }))
      end)
      return Effect.async(function(stopped)
        if ended then return stopped(Effect.void) end
        wake = stopped
        host.stopRunning(id)
      end)
    end)
  end)
end

---The last line that isn't empty, which mostly says what went wrong.
local function lastLine(text) return (text:sub(-4 * LONGEST):match("(%S[^\r\n]*)%s*$") or ""):sub(1, LONGEST) end

---@param command string
---@param arguments string[]?
---@param options { dir: string?, env: table<string, string>?, input: string?, show: boolean? }?
function process.run(command, arguments, options)
  if not (host and host.run) then
    error("`run` works in `luajoon run`, `test` and `serve`, and in programs of `luajoon build --program`, but not here", 0)
  end
  options = options or {}
  local show = options.show == true
  if show and options.input then error("`input` can't go with `show`, with which the program reads from the terminal", 0) end
  -- The arguments may hold secrets.
  return log.step(function() return "run " .. command end, function()
    -- What was printed before comes before what the program writes.
    if show then io.stdout:flush() end
    local result = Effect.run(finished(function()
      return host.run(command, arguments or {}, options.dir, options.env or {}, options.input or "", show)
    end))
    local code, out, err = result[1], result[2], result[3]
    if not code then return fail(command, nil, out) end
    if code == 0 then return { out = out, err = err } end
    log.annotate({ code = code }, { ["process.exit.code"] = code })
    local why = lastLine(err)
    fail(command, code, "`" .. command .. "` ended with status " .. ("%d"):format(code) .. (why ~= "" and ": " .. why or ""), out, err)
  end, "client", function()
    local name = command:match("[^/\\]*$")
    return name, { ["process.executable.name"] = name }
  end)
end

return process
