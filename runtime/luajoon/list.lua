-- The methods of lists, such as `xs:map(f)`. The compiler writes `rt.list.map(xs, f)`,
-- since lists have no metatable. Each gives a new list and leaves the old one alone.
-- A callback may fail or wait, so none is called through one of Lua's C functions.

local list = {}

---Goes over the list as it is at each step, so what is added meanwhile comes too.
---@generic T
---@param xs T[]
---@return fun(): T?
function list.iter(xs)
  local i = 0
  return function()
    local x = xs[i + 1]
    if x ~= nil then i = i + 1 end
    return x
  end
end

---@generic T, U
---@param xs T[]
---@param f fun(x: T): U
---@return U[]
function list.map(xs, f)
  local out = {}
  for i = 1, #xs do out[i] = f(xs[i]) end
  return out
end

---@generic T
---@param xs T[]
---@param keep fun(x: T): boolean
---@return T[]
function list.filter(xs, keep)
  local out, n = {}, 0
  for i = 1, #xs do
    local x = xs[i]
    if keep(x) then
      n = n + 1
      out[n] = x
    end
  end
  return out
end

---@generic T, U
---@param xs T[]
---@param f fun(x: T): U[]
---@return U[]
function list.flatMap(xs, f)
  local out, n = {}, 0
  for i = 1, #xs do
    local more = f(xs[i])
    for k = 1, #more do
      n = n + 1
      out[n] = more[k]
    end
  end
  return out
end

---@generic T
---@param xs T[]
---@param count number
---@return T[]
function list.take(xs, count)
  local out = {}
  for i = 1, math.min(count, #xs) do out[i] = xs[i] end
  return out
end

---@generic T
---@param xs T[]
---@param count number
---@return T[]
function list.drop(xs, count)
  local out, skipped = {}, math.max(math.floor(count), 0)
  for i = 1, #xs - skipped do out[i] = xs[i + skipped] end
  return out
end

---@generic T
---@param xs T[]
---@param test fun(x: T): boolean
---@return T?
function list.find(xs, test)
  for i = 1, #xs do
    local x = xs[i]
    if test(x) then return x end
  end
  return nil
end

---@generic T
---@param xs T[]
---@param test fun(x: T): boolean
---@return boolean
function list.any(xs, test)
  for i = 1, #xs do
    if test(xs[i]) then return true end
  end
  return false
end

---@generic T
---@param xs T[]
---@param test fun(x: T): boolean
---@return boolean
function list.all(xs, test)
  for i = 1, #xs do
    if not test(xs[i]) then return false end
  end
  return true
end

---@generic T, A
---@param xs T[]
---@param start A
---@param f fun(sum: A, x: T): A
---@return A
function list.fold(xs, start, f)
  for i = 1, #xs do start = f(start, xs[i]) end
  return start
end

---@generic T, K
---@param xs T[]
---@param key fun(x: T): K
---@return table<K, T[]>
function list.groupBy(xs, key)
  local groups = {}
  for i = 1, #xs do
    local x = xs[i]
    local k = key(x)
    local group = groups[k]
    if group then
      group[#group + 1] = x
    else
      groups[k] = { x }
    end
  end
  return groups
end

---From the smallest key to the largest. Items with the same key stay in their order,
---which `table.sort` doesn't promise. `key` is called once for each item.
---@generic T, K
---@param xs T[]
---@param key fun(x: T): K
---@return T[]
function list.sortBy(xs, key)
  local from, keys, count = {}, {}, #xs
  for i = 1, count do
    local x = xs[i]
    from[i], keys[i] = x, key(x)
  end
  -- Merge runs of 1, 2, 4 and so on, back and forth between two lists.
  local to, toKeys, size = {}, {}, 1
  while size < count do
    for first = 1, count, size * 2 do
      local a, b = first, first + size
      local aEnd, bEnd = math.min(b, count + 1), math.min(b + size, count + 1)
      for at = first, bEnd - 1 do
        if a < aEnd and not (b < bEnd and keys[b] < keys[a]) then
          to[at], toKeys[at] = from[a], keys[a]
          a = a + 1
        else
          to[at], toKeys[at] = from[b], keys[b]
          b = b + 1
        end
      end
    end
    from, to, keys, toKeys = to, from, toKeys, keys
    size = size * 2
  end
  return from
end

return list
