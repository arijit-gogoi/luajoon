-- Runs a compiled program, and says which of its `assert`s never ran. programs.rs uses it:
-- a test that skips what it should check would pass otherwise.
local name = table.remove(arg, 1)
local rt = require("luajoon.lang")

local ran = {}
for _, check in ipairs({ "compared", "refuted", "holds" }) do
  local original = rt[check]
  rt[check] = function(...)
    local from = debug.getinfo(2, "Sl")
    if from.short_src == name then ran[from.currentline] = true end
    -- One level more, so that an error still names the program's line. Its message has it then.
    local ok, value = pcall(original, ...)
    if not ok then error(value, 2) end
    return value
  end
end

dofile(name)

local number = 0
for line in io.lines(name) do
  number = number + 1
  local checks = line:find('%.compared%("') or line:find('%.refuted%("') or line:find('%.holds%("')
  if checks and not ran[number] then print("never ran: the `assert` in line " .. number) end
end
