-- The CSS files that a program names with `styles`. Each module adds its own when
-- it is loaded, so a module's CSS comes after that of the ones it imports.

local styles = {}

local order, files = {}, {}
local text, version

---@param name string the start of its class names, which no other file has
---@param css string
---@param fingerprint number changes with the CSS
function styles.add(name, css, fingerprint)
  if not files[name] then order[#order + 1] = name end
  files[name] = { css = css, fingerprint = fingerprint }
  text = nil
end

local function join()
  if text then return end
  local out, sum = {}, 0
  for i, name in ipairs(order) do
    out[i] = files[name].css
    sum = (sum * 31 + files[name].fingerprint) % 2 ^ 32
  end
  text, version = table.concat(out), ("%x"):format(sum)
end

---@return string
function styles.css()
  join()
  return text
end

---@return string
function styles.version()
  join()
  return version
end

return styles
