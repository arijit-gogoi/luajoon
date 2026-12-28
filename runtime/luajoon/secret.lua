-- Texts that must not be shown, such as passwords. A secret is an empty table, so
-- nothing that looks through its fields finds the text. Whatever LuaJoon writes to a
-- log goes through `hide`, which also covers secrets that the program has revealed.

local secret = {}

secret.SHOWN = "<secret>"

---Shorter texts than this appear in ordinary words, so `hide` leaves them.
local MIN_LENGTH = 4

---The text of every secret that is still in use.
local texts = setmetatable({}, { __mode = "k" })
---Texts from the environment, which stay secret until the program ends.
local kept = {}

---@class luajoon.Secret
local Secret = {
  __tostring = function() return secret.SHOWN end,
  __eq = function(a, b) return texts[a] == texts[b] end,
}

---@param text string
---@return luajoon.Secret
function secret.make(text)
  local out = setmetatable({}, Secret)
  texts[out] = text
  return out
end

---Hide `text` for as long as the program runs, even after its secret is gone.
function secret.keep(text) kept[text] = true end

---Stop hiding a secret that a test made up. Nothing can `reveal` it any more.
---@param value luajoon.Secret
function secret.forget(value) texts[value] = nil end

function secret.is(value) return type(value) == "table" and getmetatable(value) == Secret end

---@param value luajoon.Secret
---@return string
function secret.reveal(value) return texts[value] end

---The ways in which a text can appear: as it is, in an address, and in quotes.
local function forms(text, out)
  if #text < MIN_LENGTH then return end
  out[text] = true
  out[text:gsub("[^%w._~-]", function(c) return ("%%%02X"):format(c:byte()) end)] = true
  out[text:gsub('[\\"]', "\\%0")] = true
end

---`text` without any secret in it.
---@param text string
---@return string
function secret.hide(text)
  if next(texts) == nil and next(kept) == nil then return text end
  local found = {}
  for _, value in pairs(texts) do forms(value, found) end
  for value in pairs(kept) do forms(value, found) end
  local all = {}
  for form in pairs(found) do
    if text:find(form, 1, true) then all[#all + 1] = form end
  end
  -- One secret can be part of another.
  table.sort(all, function(a, b) return #a > #b end)
  for _, form in ipairs(all) do text = text:gsub(form:gsub("%p", "%%%0"), secret.SHOWN) end
  return text
end

return secret
