-- The methods of iterators, such as `it:map(f)`. An iterator is a function that gives the
-- next value each time and nil at the end, as Lua's `for` takes. `map`, `filter`, `flatMap`,
-- `take` and `drop` give another one and do nothing until it is used. The others go through
-- all of it, or as far as they need to.

local list = require("luajoon.list")

local iterator = {}

---@generic T
---@param step fun(): T?
---@return T[]
function iterator.toList(step)
  local out, n = {}, 0
  for x in step do
    n = n + 1
    out[n] = x
  end
  return out
end

---@generic T, U
---@param step fun(): T?
---@param f fun(x: T): U
---@return fun(): U?
function iterator.map(step, f)
  return function()
    local x = step()
    if x == nil then return nil end
    return (f(x))
  end
end

---@generic T
---@param step fun(): T?
---@param keep fun(x: T): boolean
---@return fun(): T?
function iterator.filter(step, keep)
  return function()
    for x in step do
      if keep(x) then return x end
    end
  end
end

---@generic T, U
---@param step fun(): T?
---@param f fun(x: T): U[]
---@return fun(): U?
function iterator.flatMap(step, f)
  local current, i = {}, 0
  return function()
    while true do
      i = i + 1
      local value = current[i]
      if value ~= nil then return value end
      local x = step()
      if x == nil then
        current, i = {}, 0
        return nil
      end
      current, i = f(x), 0
    end
  end
end

---Never asks for more than `count` values, so what is behind them stays untouched.
---@generic T
---@param step fun(): T?
---@param count number
---@return fun(): T?
function iterator.take(step, count)
  local left = math.floor(count)
  return function()
    if left <= 0 then return nil end
    left = left - 1
    return (step())
  end
end

---@generic T
---@param step fun(): T?
---@param count number
---@return fun(): T?
function iterator.drop(step, count)
  local left = math.floor(count)
  return function()
    while left > 0 do
      left = left - 1
      if step() == nil then
        left = 0
        return nil
      end
    end
    return (step())
  end
end

---@generic T
---@param step fun(): T?
---@param test fun(x: T): boolean
---@return T?
function iterator.find(step, test)
  for x in step do
    if test(x) then return x end
  end
  return nil
end

---@generic T
---@param step fun(): T?
---@param test fun(x: T): boolean
---@return boolean
function iterator.any(step, test)
  for x in step do
    if test(x) then return true end
  end
  return false
end

---@generic T
---@param step fun(): T?
---@param test fun(x: T): boolean
---@return boolean
function iterator.all(step, test)
  for x in step do
    if not test(x) then return false end
  end
  return true
end

---@generic T, A
---@param step fun(): T?
---@param start A
---@param f fun(sum: A, x: T): A
---@return A
function iterator.fold(step, start, f)
  for x in step do start = f(start, x) end
  return start
end

---@generic T, K
---@param step fun(): T?
---@param key fun(x: T): K
---@return table<K, T[]>
function iterator.groupBy(step, key) return list.groupBy(iterator.toList(step), key) end

---@generic T, K
---@param step fun(): T?
---@param key fun(x: T): K
---@return T[]
function iterator.sortBy(step, key) return list.sortBy(iterator.toList(step), key) end

return iterator
