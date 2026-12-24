-- Stands in for a third-party library written in plain Lua.
local M = {}
function M.inspect(value, options)
  return "<" .. tostring(value) .. (options and options.suffix or "") .. ">"
end
function M.parse(text)
  local n = tonumber(text)
  if n then return n end
  return nil, "not a number: " .. text
end
M.version = "1.0"
return M
