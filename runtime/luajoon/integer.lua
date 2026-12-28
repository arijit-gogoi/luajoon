-- What an `integer` is while a program runs: a number of Lua without a fraction, up to
-- 2^53 - 1. Beyond that, two whole numbers can become the same one.

local integer = {}

integer.MAX = 2 ^ 53 - 1

---What is wrong with a number that should be an `integer`, or nil.
---@param n number
---@return string?
function integer.problem(n)
  if n % 1 ~= 0 or n == math.huge or n == -math.huge then return "must be a whole number" end
  if n > integer.MAX or n < -integer.MAX then return "must be a whole number from -9007199254740991 to 9007199254740991" end
end

---The same value without the `.0` that Lua 5.4 shows for some.
---@param n number an `integer`
---@return integer
function integer.exact(n) return math.floor(n) end

---The `integer` that a text is, or nil.
---@param text string
---@return integer?
function integer.read(text)
  if #text > 17 or not text:find("^%-?%d+$") then return nil end
  local n = tonumber(text)
  if integer.problem(n) then return nil end
  return n
end

return integer
