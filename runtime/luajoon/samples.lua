-- Values that tests make up, declared in lib/samples.d.joon.
--
-- Every value is made from a list of whole numbers, the draws, and 0 is always the simplest
-- choice. At first they are random. Once some values break a test, `shrink` looks for a
-- shorter list with smaller numbers that still does, and makes the values from that. So
-- nothing here has to know how to make a list or a record smaller, and what comes out always
-- fits the rules, also if a function of the program made it.
--
-- src/check/samples.rs describes the types: "string", "number", "integer", "boolean", "unknown",
-- "date", "time", "secret", or a table with one of these.
--   optional, list    the type inside
--   map, key          the types of its values and names
--   choice            a list of texts
--   named, name       a `newtype`
--   fields            of a record: a list of `{ name, type }`. `name` is what it is called,
--                     `rules` the table that derive.lua knows, `tag` and `text` those of a case
--   union             the cases of an enum: a list of `{ text, type }`
--   by, params        the table with a function `sample`, and what that takes

local Cause = require("luajoon.cause")
local derive = require("luajoon.derive")
local Effect = require("luajoon.effect")
local integer = require("luajoon.integer")
local secret = require("luajoon.secret")
local time = require("luajoon.time")

local floor, ceil, huge = math.floor, math.ceil, math.huge
local unpack = table.unpack or unpack

local samples = {}

local RUNS = 200
---How often to try again when something doesn't fit the rules.
local TRIES = 20
---Values from more draws than this are filled up with the simplest ones.
local MAX_DRAWS = 5000
---Deeper inside than this, only what has to be there is made.
local MAX_DEPTH = 5
---When to stop looking for smaller values.
local MAX_SHRINKS, SHRINK_SECONDS = 2000, 10
---As far as numbers without a rule go. It is where 32 bits end.
local FAR = 2147483648

-- Random numbers -----------------------------------------------------------------

---Lua's own differ between versions, and a seed must give the same everywhere. This is
---L'Ecuyer's combined generator, whose products a double can hold.
local function newRandom(seed, run)
  local a = (seed * 7919 + run * 104729) % 2147483562 + 1
  local b = (seed * 31 + run * 15485863) % 2147483398 + 1
  local function step()
    a, b = a * 40014 % 2147483563, b * 40692 % 2147483399
    return (a - b) % 2147483562
  end
  for _ = 1, 5 do step() end
  ---A whole number from 0 to `n`.
  return function(n)
    if n < 1000000 then return floor(step() % (n + 1)) end
    return floor((step() * 2097152 + step() % 2097152) % (n + 1))
  end
end

-- Draws ----------------------------------------------------------------------------

---@class luajoon.Draws
---@field made integer[]
---@field spans table[] `{ from, to, label }`: which draws made each part
local Draws = {}
Draws.__index = Draws

local function newDraws(random, replay, show)
  return setmetatable({ random = random, replay = replay, show = show, made = {}, spans = {}, depth = 0 }, Draws)
end

---A whole number from 0 to `n`. `pick(random, n)` says which ones to try more often.
function Draws:draw(n, pick)
  if n <= 0 then return 0 end
  local at = #self.made + 1
  local value = 0
  if self.replay then
    value = math.min(self.replay[at] or 0, n)
  elseif at <= MAX_DRAWS then
    value = (pick or self.random)(pick and self.random or n, n)
  end
  value = floor(value)
  self.made[at] = value
  return value
end

---Note which draws `make` takes, so that `shrink` can leave them out together.
function Draws:span(label, make, ...)
  local span = { from = #self.made + 1, label = label }
  self.spans[#self.spans + 1] = span
  local value, text = make(self, ...)
  span.to = #self.made
  return value, text
end

local Rejected = {}

---Make something until it fits. `make` gives false as its third value if it doesn't.
function Draws:retry(why, make, ...)
  for _ = 1, TRIES do
    local span = { from = #self.made + 1, label = why }
    self.spans[#self.spans + 1] = span
    local value, text, fits = make(self, ...)
    span.to = #self.made
    if fits then return value, text end
  end
  error(setmetatable({ why = why }, Rejected), 0)
end

---Between `least` and `most` parts, which `each` makes.
function Draws:many(least, most, usual, each)
  local wanted
  if not self.replay then
    local random = self.random
    local kind = random(9)
    if self.depth > MAX_DEPTH or kind == 0 then
      wanted = least
    elseif kind == 1 and most <= 200 and self.depth <= 1 then
      wanted = most
    else
      wanted = least + random(kind < 7 and math.min(usual, 4) or usual)
    end
  end
  local count = 0
  local function more() return count < wanted and 1 or 0 end
  local function part(draws)
    if count >= least and draws:draw(1, more) == 0 then return false end
    count = count + 1
    each(draws)
    return true
  end
  while count < most and self:span("part", part) do end
end

-- Texts ------------------------------------------------------------------------------

local function utf8(code)
  if code < 128 then return string.char(code) end
  if code < 2048 then return string.char(192 + floor(code / 64), 128 + code % 64) end
  if code < 65536 then
    return string.char(224 + floor(code / 4096), 128 + floor(code / 64) % 64, 128 + code % 64)
  end
  return string.char(240 + floor(code / 262144), 128 + floor(code / 4096) % 64, 128 + floor(code / 64) % 64, 128 + code % 64)
end

---Characters, simplest first, and where each group of them ends.
local CHARS, GROUPS = {}, {}
do
  local function group(chars)
    for _, c in ipairs(chars) do CHARS[#CHARS + 1] = c end
    GROUPS[#GROUPS + 1] = #CHARS
  end
  local function range(from, to)
    local out = {}
    for code = from:byte(), to:byte() do out[#out + 1] = string.char(code) end
    return out
  end
  group(range("a", "z"))
  group(range("0", "9"))
  group(range("A", "Z"))
  group({ " " })
  local marks = {}
  for c in ("-_.,'\"<>&/%\\+:;=?!@#$*()[]{}|~^`"):gmatch(".") do marks[#marks + 1] = c end
  group(marks)
  -- Letters that change their length in capitals, an accent and a vowel sign of their own, a
  -- picture, spaces that don't look like one, a mark that turns the direction around, and
  -- characters that end a text in C.
  local odd = { "\n", "\t", "\r" }
  for _, code in ipairs({
    0xE9, 0xDF, 0x130, 0x301, 0x905, 0x93F, 0x4E2D, 0x1F600, 0xA0, 0x200B, 0x202E, 0xFEFF, 0x7F, 1, 0,
  }) do odd[#odd + 1] = utf8(code) end
  group(odd)
end

local function pickChar(random)
  local kind = random(19)
  local g = kind < 10 and 1 or kind < 12 and 2 or kind < 14 and 3 or kind < 16 and 4 or kind < 18 and 5 or 6
  local before = GROUPS[g - 1] or 0
  return before + random(GROUPS[g] - before - 1)
end

---Text as LuaJoon writes it. What nobody could see gets its number.
local function quote(text)
  local out = text:gsub('[%c\127"\\]', function(c)
    local short = ({ ["\n"] = "\\n", ["\t"] = "\\t", ["\r"] = "\\r", ['"'] = '\\"', ["\\"] = "\\\\" })[c]
    return short or ("\\%03d"):format(c:byte())
  end)
  for _, code in ipairs({ 0x301, 0x93F, 0xA0, 0x200B, 0x202E, 0xFEFF }) do
    out = out:gsub(utf8(code), ("\\u{%x}"):format(code))
  end
  return '"' .. out .. '"'
end

local function anyText(draws, least, most)
  local out = {}
  draws:many(least, most, 20, function(d) out[#out + 1] = CHARS[d:draw(#CHARS - 1, pickChar) + 1] end)
  return table.concat(out)
end

---ASCII characters that fit one item of a pattern, such as `%d` or `[%w_]`.
local fitting = setmetatable({}, {
  __index = function(all, item)
    local out = {}
    for _, c in ipairs(CHARS) do
      if #c == 1 and c ~= "\0" and c:find("^" .. item .. "$") then out[#out + 1] = c end
    end
    all[item] = out
    return out
  end,
})

---The end of the set that starts at `at`; the compiler has checked that there is one.
local function endOfSet(pattern, at)
  at = at + (pattern:sub(at + 1, at + 1) == "^" and 2 or 1)
  local first = at
  while pattern:sub(at, at) ~= "]" or at == first do
    at = at + (pattern:sub(at, at) == "%" and 2 or 1)
  end
  return at
end

---Text that fits a Lua pattern. It can still miss, as with `%f`, so the rules are tried too.
local function patternText(draws, pattern, least, most)
  pattern = pattern:gsub("^%^", "")
  local escapes = pattern:match("(%%*)%$$")
  if escapes and #escapes % 2 == 0 then pattern = pattern:sub(1, -2) end
  local out, groups, at = {}, {}, 1
  while at <= #pattern do
    local c, after = pattern:sub(at, at), pattern:sub(at + 1, at + 1)
    if c == "(" then
      groups[#groups + 1] = { from = #out + 1 }
      at = at + 1
    elseif c == ")" then
      for i = #groups, 1, -1 do
        if not groups[i].text then
          groups[i].text = table.concat(out, "", groups[i].from)
          break
        end
      end
      at = at + 1
    elseif c == "%" and after == "b" then
      out[#out + 1] = pattern:sub(at + 2, at + 3)
      at = at + 4
    elseif c == "%" and after == "f" then
      at = endOfSet(pattern, at + 2) + 1
    elseif c == "%" and after:find("%d") then
      out[#out + 1] = groups[tonumber(after)].text
      at = at + 2
    else
      local last = c == "%" and at + 1 or c == "[" and endOfSet(pattern, at) or at
      local item = pattern:sub(at, last)
      local times = pattern:sub(last + 1, last + 1)
      local chars = fitting[item]
      -- A byte of a letter outside ASCII.
      if #item == 1 and item ~= "." then chars = { item } end
      local function one(d) out[#out + 1] = chars[d:draw(#chars - 1) + 1] or "" end
      if times == "*" or times == "+" or times == "-" then
        -- Aim for a length that the other rules allow.
        local usual = math.max(8, math.min(most, least + 8))
        draws:many(times == "+" and 1 or 0, math.min(most, 200), usual, one)
      elseif times == "?" then
        draws:many(0, 1, 1, one)
      else
        one(draws)
        last = last - 1
      end
      at = last + 2
    end
  end
  return table.concat(out)
end

local FORMATS = {
  email = function(draws) return patternText(draws, "%l[%w.+]*@[%l%d]+%.%l%l+", 1, 20) end,
  url = function(draws) return patternText(draws, "https?://[%l%d]+%.%l%l+[%w/?=&#%%-]*", 1, 20) end,
  uuid = function(draws)
    local hex = ("[%da-f]"):rep(4)
    return patternText(draws, hex .. hex .. ("%-" .. hex):rep(4) .. hex .. hex, 1, 36)
  end,
}

local function makeText(draws, rules)
  local least, most = rules and rules.min or 0, rules and rules.max or huge
  if rules and rules.pattern then return patternText(draws, rules.pattern, least, most) end
  if rules and FORMATS[rules.format] then return FORMATS[rules.format](draws) end
  return anyText(draws, least, most)
end

-- Numbers and dates --------------------------------------------------------------------

---Mostly small ones, and the limits.
local function pickNear(random, n)
  local kind = random(9)
  if kind == 0 then return 0 end
  if kind == 1 then return n end
  if kind == 2 then return n - 1 end
  if kind < 7 then return random(math.min(n, 10)) end
  if kind < 9 then return random(math.min(n, 1000)) end
  return random(n)
end

local function rarely(random, n) return random(3) == 0 and 1 + random(n - 1) or 0 end

---How numbers are written, so that reading that gives the same one.
local function showNumber(n)
  local short = ("%.14g"):format(n)
  return tonumber(short) == n and short or ("%.17g"):format(n)
end

---A number, counted from the one that is closest to 0. Gives nil if the rules allow none.
---@param whole boolean? for an `integer`
local function makeNumber(draws, rules, whole)
  local low, high = rules and rules.min, rules and rules.max
  low = low or math.min(-FAR, (high or 0) - FAR)
  high = high or math.max(FAR, low + FAR)
  if whole then low, high = math.max(low, -integer.MAX), math.min(high, integer.MAX) end
  local first, last = ceil(low), floor(high)
  if first > last then
    if whole then return nil end
    return math.min(high, low + (high - low) * draws:draw(1000, pickNear) / 1000)
  end
  local kind = whole and 0 or draws:draw(4, rarely)
  local from = first > 0 and first or last < 0 and last or 0
  local up, down = last - from, from - first
  local sign = 1
  if down > 0 and (up <= 0 or draws:draw(1, function(random) return random(2) == 0 and 1 or 0 end) == 1) then sign = -1 end
  local n = draws:draw(sign == 1 and up or down, pickNear)
  if kind == 1 then
    n = n + 0.5
  elseif kind > 1 then
    local parts = kind == 2 and 10 or kind == 3 and 100 or 1048576
    n = n + (1 + draws:draw(parts - 2)) / parts
  end
  n = from + sign * n
  n = math.min(high, math.max(low, n))
  return n % 1 == 0 and floor(n) or n
end

local function makeDay(draws)
  local before = draws:draw(1) == 1
  local year = 2000 + (before and -1 or 1) * draws:draw(100, pickNear)
  local month = 1 + draws:draw(11)
  local days = month == 2 and (year % 4 == 0 and (year % 100 ~= 0 or year % 400 == 0) and 29 or 28)
    or (month == 4 or month == 6 or month == 9 or month == 11) and 30 or 31
  return year, month, 1 + draws:draw(days - 1, pickNear)
end

-- Types -------------------------------------------------------------------------------

---How deep the smallest value of a type is, or infinity if it always contains another.
local depths = setmetatable({}, { __mode = "k" })

local function depthOf(kind)
  if type(kind) ~= "table" or kind.optional or kind.list or kind.map or kind.choice then return 0 end
  if kind.named then return depthOf(kind.named) end
  return depths[kind] or huge
end

local function measure(root)
  local all, seen = {}, {}
  local function collect(kind)
    if type(kind) ~= "table" or seen[kind] then return end
    seen[kind], all[#all + 1] = true, kind
    for _, name in ipairs({ "optional", "list", "map", "key", "named" }) do collect(kind[name]) end
    for _, part in ipairs(kind.fields or kind.union or kind.params or {}) do collect(part[2]) end
  end
  collect(root)
  local changed = true
  while changed do
    changed = false
    for _, kind in ipairs(all) do
      local depth
      if kind.union then
        depth = huge
        for _, case in ipairs(kind.union) do depth = math.min(depth, 1 + depthOf(case[2])) end
      elseif kind.fields or kind.params then
        depth = 1
        for _, part in ipairs(kind.fields or kind.params) do depth = math.max(depth, 2 + depthOf(part[2])) end
      end
      if depth and depth ~= depths[kind] then depths[kind], changed = depth, true end
    end
  end
  for _, kind in ipairs(all) do
    if kind.union and not kind.cases then
      -- Simplest first, without those that never end.
      kind.cases = {}
      for i, case in ipairs(kind.union) do
        if depthOf(case[2]) < huge then kind.cases[#kind.cases + 1] = { i, case[2] } end
      end
      table.sort(kind.cases, function(a, b)
        local x, y = depthOf(a[2]), depthOf(b[2])
        if x ~= y then return x < y end
        return a[1] < b[1]
      end)
    end
  end
end

local make

local function makeField(draws, field, owner)
  local rules = owner.rules and derive.field(owner.rules, field[1])
  if not rules or not (rules.rules or rules.check) then return make(draws, field[2]) end
  return draws:retry(("the field `%s` of `%s`"):format(field[1], owner.name), function(d)
    local value, text = make(d, field[2], rules.rules)
    if value == nil and depthOf(field[2]) == 0 and not field[2].optional then return nil, nil, false end
    return value, text, derive.broken(rules, value) == nil
  end)
end

local function makeRecord(draws, kind)
  local out, texts = {}, {}
  if kind.tag then out[kind.tag] = kind.text end
  for _, field in ipairs(kind.fields) do
    local value, text = draws:span(field[2], makeField, field, kind)
    out[field[1]] = value
    if draws.show and value ~= nil then texts[#texts + 1] = field[1] .. " = " .. text end
  end
  if not draws.show then return out end
  if #kind.fields == 0 and kind.tag then return out, kind.name end
  local inside = #texts == 0 and "{}" or "{ " .. table.concat(texts, ", ") .. " }"
  return out, (kind.name and kind.name .. " " or "") .. inside
end

local function makeSample(draws, kind)
  return draws:retry(("`%s.sample`, which gives nil too often"):format(kind.name), function(d)
    local values, texts = {}, {}
    for i, param in ipairs(kind.params) do
      local value, text = d:span(param[2], make, param[2])
      values[i], texts[i] = value, text
    end
    local value = kind.by.sample(unpack(values, 1, #kind.params))
    return value, d.show and ("%s.sample(%s)"):format(kind.name, table.concat(texts, ", ")), value ~= nil
  end)
end

local function makeList(draws, kind, rules)
  local out, texts = {}, {}
  local least, most = rules and rules.min or 0, rules and rules.max or huge
  if depthOf(kind.list) == huge then most = 0 end
  draws:many(least, most, 10, function(d)
    local value, text = make(d, kind.list)
    out[#out + 1], texts[#texts + 1] = value, text
  end)
  return out, draws.show and (#out == 0 and "{}" or "{ " .. table.concat(texts, ", ") .. " }")
end

local function makeMap(draws, kind, rules)
  local out, texts, count = {}, {}, 0
  local least, most = rules and rules.min or 0, rules and rules.max or huge
  if depthOf(kind.map) == huge then most = 0 end
  -- A name can come twice, so these can be fewer than `least`, and the rules notice.
  draws:many(least, most, 10, function(d)
    local key, keyText = make(d, kind.key)
    local value, text = make(d, kind.map)
    if out[key] == nil then
      out[key], count = value, count + 1
      if d.show then texts[count] = ("[%s] = %s"):format(keyText, text) end
    end
  end)
  return out, draws.show and (count == 0 and "{}" or "{ " .. table.concat(texts, ", ") .. " }")
end

local UNKNOWN = { "boolean", "number", "string", { list = "unknown" }, { map = "unknown", key = "string" } }

local SIMPLE = {
  boolean = function(draws)
    local value = draws:draw(1) == 1
    return value, tostring(value)
  end,
  string = function(draws, rules)
    local value = makeText(draws, rules)
    return value, draws.show and quote(value)
  end,
  number = function(draws, rules)
    local value = makeNumber(draws, rules)
    return value, value and draws.show and showNumber(value)
  end,
  integer = function(draws, rules)
    local value = makeNumber(draws, rules, true)
    return value, value and draws.show and showNumber(value)
  end,
  unknown = function(draws)
    local function pick(random, n) return draws.depth > 2 and random(3) or random(n) end
    local kind = UNKNOWN[draws:draw(#UNKNOWN, pick)]
    if not kind then return nil, "nil" end
    local value, text = make(draws, kind)
    -- A list can't hold nil.
    if type(value) == "table" and kind.list then
      local out = {}
      for i = 1, #value do out[i] = value[i] end
      return out, text
    end
    return value, text
  end,
  date = function(draws)
    local year, month, day = makeDay(draws)
    return time.date(year, month, day), ("date(%d, %d, %d)"):format(year, month, day)
  end,
  time = function(draws)
    local year, month, day = makeDay(draws)
    local text = ("%04d-%02d-%02dT%02d:%02d:%02d.%03dZ"):format(year, month, day, draws:draw(23, pickNear),
      draws:draw(59, pickNear), draws:draw(59, pickNear), draws:draw(999, pickNear))
    return time.parseTime(text), 'parseTime("' .. text .. '")'
  end,
  secret = function(draws)
    local text = anyText(draws, 0, huge)
    local value = secret.make(text)
    draws.secrets = draws.secrets or {}
    table.insert(draws.secrets, value)
    return value, draws.show and "secret(" .. quote(text) .. ")"
  end,
}

---A value of this type, and how LuaJoon writes it if `draws.show` is set.
function make(draws, kind, rules)
  if type(kind) == "string" then return SIMPLE[kind](draws, rules) end
  if kind.optional then
    local function pick(random) return draws.depth <= MAX_DEPTH and random(2) > 0 and 1 or 0 end
    if depthOf(kind.optional) == huge or draws:draw(1, pick) == 0 then return nil, "nil" end
    return make(draws, kind.optional, rules)
  end
  if kind.named then
    local value, text = make(draws, kind.named, rules)
    return value, draws.show and ("%s(%s)"):format(kind.name, text)
  end
  if kind.choice then
    local value = kind.choice[draws:draw(#kind.choice - 1) + 1]
    return value, draws.show and quote(value)
  end
  draws.depth = draws.depth + 1
  local value, text
  if kind.list then
    value, text = makeList(draws, kind, rules)
  elseif kind.map then
    value, text = makeMap(draws, kind, rules)
  elseif kind.fields then
    value, text = makeRecord(draws, kind)
  elseif kind.by then
    value, text = makeSample(draws, kind)
  else
    local function pick(random, n) return random(MAX_DEPTH) < draws.depth - 1 and 0 or random(n) end
    local case = kind.cases[draws:draw(#kind.cases - 1, pick) + 1]
    value, text = make(draws, case[2])
  end
  draws.depth = draws.depth - 1
  return value, text
end

---One value for each type. Gives nil and why if some didn't fit the rules.
local function makeAll(draws, kinds)
  local ok, values, texts = pcall(function()
    local values, texts = {}, {}
    for i, kind in ipairs(kinds) do values[i], texts[i] = draws:span(kind, make, kind) end
    return values, texts
  end)
  if ok then return values, texts end
  if getmetatable(values) == Rejected then return nil, values.why end
  error(values, 0)
end

-- Trying them -----------------------------------------------------------------------------

---What is wrong with these values, or nil: what to say, and a word for this kind of failure.
local function try(holds, values, count)
  local exit = Effect.run(Effect.exit(Effect.gen(function() return holds(unpack(values, 1, count)) end)))
  if exit._op == "Success" then
    if exit.value then return nil end
    return "it gave false", "false"
  end
  if Cause.hasInterruptsOnly(exit.cause) then Effect.run(Effect.failCause(exit.cause)) end
  local reason = Cause.squash(exit.cause)
  if reason._tag == "Fail" then
    return "it failed with " .. Cause.show(reason.error), type(reason.error) == "table" and reason.error._tag or "error"
  end
  return "it stopped: " .. Cause.show(reason.defect), "defect"
end

local function isSimpler(a, b)
  if #a ~= #b then return #a < #b end
  for i = 1, #a do
    if a[i] ~= b[i] then return a[i] < b[i] end
  end
  return false
end

---Look for simpler draws for which `breaks(draws)` still gives something.
---@param best luajoon.Draws
---@param breaks fun(draws: luajoon.Draws): string?
---@return luajoon.Draws
local function shrink(best, breaks)
  local seen, left, started = {}, MAX_SHRINKS, os.time()

  local function attempt(list)
    if left <= 0 or os.time() - started > SHRINK_SECONDS then return false end
    local draws = newDraws(nil, list)
    local why = breaks(draws, function()
      -- Whether these values are worth a try.
      if not isSimpler(draws.made, best.made) then return false end
      local key = table.concat(draws.made, ",")
      if seen[key] then return false end
      seen[key], left = true, left - 1
      return true
    end)
    if not why then return false end
    best = draws
    return true
  end

  ---The draws of `best`, with `by(i)` in place of those from `from` to `to`.
  local function changed(from, to, by, count)
    local out = {}
    for i = 1, from - 1 do out[i] = best.made[i] end
    for i = 1, count or to - from + 1 do out[#out + 1] = by(i) end
    for i = to + 1, #best.made do out[#out + 1] = best.made[i] end
    return out
  end

  ---The lowest value at all of these places that still breaks it.
  local function lower(places)
    local function with(value)
      local out = {}
      for i, old in ipairs(best.made) do out[i] = old end
      for _, i in ipairs(places) do out[i] = value end
      return attempt(out)
    end
    local top = best.made[places[1]]
    if not top or top == 0 or with(0) then return end
    if #places == 1 then
      -- What this draw decides can make others needless: all that follow in its part, or the
      -- last one.
      local at, inside = places[1], nil
      for _, span in ipairs(best.spans) do
        if span.from <= at and span.to > at then inside = span end
      end
      if inside then
        local function zero() return 0 end
        if attempt(changed(at, inside.to, zero, 1)) then return end
        local made, last = best.made, inside.to - at
        local function shorter(i) return i == 1 and 0 or made[at + i - 1] end
        if attempt(changed(at, inside.to, shorter, last)) then return end
      end
    end
    local low = 0
    while top - low > 1 do
      local middle = low + floor((top - low) / 2)
      if with(middle) then top = middle else low = middle end
    end
  end

  repeat
    local before = best
    -- Leave out parts, such as items of a list. Later ones first, as nothing depends on them.
    local i = #best.spans
    while i > 0 do
      local span = best.spans[i]
      if span and span.to >= span.from and not attempt(changed(span.from, span.to, nil, 0)) then
        -- A list that is as long as it can be has nothing that says where it ends.
        attempt(changed(span.from, span.to, function() return 0 end, 1))
      end
      i = math.min(i - 1, #best.spans)
    end
    -- Put a part in place of the whole, such as a branch in place of its tree.
    i = 1
    while i <= #best.spans do
      local whole, j = best.spans[i], i + 1
      while whole and best.spans[j] and best.spans[j].from <= whole.to do
        local part = best.spans[j]
        if part.label == whole.label and part.label ~= "part" and part.to - part.from < whole.to - whole.from then
          local from, made = part.from, best.made
          if attempt(changed(whole.from, whole.to, function(n) return made[from + n - 1] end, part.to - from + 1)) then
            whole, j = best.spans[i], i
          end
        end
        j = j + 1
      end
      i = i + 1
    end
    -- Make parts as simple as they can be, and then each draw.
    i = 1
    while i <= #best.spans do
      local span = best.spans[i]
      if span.to > span.from then attempt(changed(span.from, span.to, function() return 0 end)) end
      i = i + 1
    end
    i = 1
    while i <= #best.made do
      lower({ i })
      i = i + 1
    end
    -- Some mistakes need the same value twice.
    local places, order = {}, {}
    for at, value in ipairs(best.made) do
      if value > 0 then
        if not places[value] then places[value], order[#order + 1] = {}, value end
        table.insert(places[value], at)
      end
    end
    for _, value in ipairs(order) do
      local same = true
      for _, at in ipairs(places[value]) do same = same and best.made[at] == value end
      if same and #places[value] > 1 then lower(places[value]) end
    end
  until best == before
  return best
end

---What the parameters of a function are called.
local function names(f, count)
  local out = {}
  for i = 1, count do
    local ok, name = pcall(debug.getlocal, f, i)
    out[i] = ok and name or "value " .. i
  end
  return out
end

local function newSeed()
  local given = tonumber(os.getenv("LUAJOON_SEED") or "")
  if given then return floor(given) % 1000000 end
  -- Programs that start in the same second still have their tables in different places.
  local place = tonumber(tostring({}):match("%x+$"), 16) or 0
  return (os.time() * 7 + floor(place / 16) + floor(os.clock() * 1000000)) % 1000000
end

---@param holds fun(...): boolean
---@param runs number?
function samples.forAll(holds, runs)
  local kinds = derive.shapes()
  local info = debug.getinfo(2, "Sl")
  local where = info and info.currentline > 0 and ("%s:%d: "):format(info.short_src, info.currentline) or ""
  local function stop(text) error(where .. text, 0) end
  if not kinds then stop("`forAll` has to be called by its name, as in `forAll(fn(age: number) => ...)`") end
  for _, kind in ipairs(kinds) do
    measure(kind)
    if depthOf(kind) == huge then
      stop("`forAll` can't make this up, because " .. (kind.name and "`" .. kind.name .. "`" or "it") .. " always contains another one")
    end
  end
  runs = runs and floor(math.max(1, runs)) or RUNS

  local seed = newSeed()
  local secrets, done, rejected, run = {}, 0, 0, 0

  ---Make values from these draws, and try them if `wanted` says so.
  local function check(draws, wanted)
    local values, texts = makeAll(draws, kinds)
    for _, one in ipairs(draws.secrets or {}) do secrets[#secrets + 1] = one end
    if not values then return nil, nil, texts end
    if wanted and not wanted() then return nil end
    return try(holds, values, #kinds)
  end

  while done < runs do
    run = run + 1
    -- The simplest values are the first.
    local draws = run == 1 and newDraws(nil, {}) or newDraws(newRandom(seed, run))
    local why, sort, misfit = check(draws)
    if misfit then
      rejected = rejected + 1
      if rejected > runs then
        local owner = misfit:match("^the field .* of `(.*)`$")
        local help = owner and ("; write a function `%s.sample` that makes one that fits"):format(owner) or ""
        stop(("`forAll` made up %d values, and %s the rules. The problem is %s%s")
          :format(run, done == 0 and "none fits" or "only " .. done .. " fit", misfit, help))
      end
    else
      done = done + 1
    end
    if why then
      local again = newDraws(nil, draws.made)
      local still, stillSort = check(again)
      local best, steady = again, stillSort == sort
      if steady then
        why = still
        best = shrink(again, function(d, wanted)
          local new, newSort = check(d, wanted)
          if newSort ~= sort then return nil end
          why = new
          return new
        end)
      end
      -- Made once more, as the function can have changed them.
      local shown = newDraws(nil, best.made, true)
      local _, texts = makeAll(shown, kinds)
      for _, one in ipairs(shown.secrets or {}) do secrets[#secrets + 1] = one end
      -- These are nobody's, and hiding them would leave holes in the message.
      for _, one in ipairs(secrets) do secret.forget(one) end
      local lines = {
        ("`forAll` found something that breaks this, after %d %s:"):format(done, done == 1 and "try" or "tries"),
      }
      for i, name in ipairs(names(holds, #kinds)) do lines[#lines + 1] = ("  %s = %s"):format(name, texts[i]) end
      lines[#lines + 1] = why
      if not steady then
        lines[#lines + 1] = "the second time, the same values gave something else, so more than these decides it"
      end
      lines[#lines + 1] = ("to try the same values again: luajoon test --seed %d"):format(seed)
      stop(table.concat(lines, "\n"))
    end
  end
end

-- For the specs.
samples.newRandom, samples.newDraws, samples.makeAll, samples.measure = newRandom, newDraws, makeAll, measure
samples.shrink = shrink

return samples
