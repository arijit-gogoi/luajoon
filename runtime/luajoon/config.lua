-- Settings for .joon programs, declared in lib/observe.d.joon.

local Effect = require("luajoon.effect")
local json = require("luajoon.json")
local secret = require("luajoon.secret")

local config = {}

config.secret = secret.make
config.reveal = secret.reveal

local WANTED = { number = "a number", boolean = "true or false" }

---`redisPassword` is REDIS_PASSWORD outside, unless the record names it with `as`.
local function outside(field)
  if field.outside ~= field.name then return field.outside end
  return (field.name:gsub("(%l)(%u)", "%1_%2"):gsub("(%d)(%u)", "%1_%2"):upper())
end

local function contains(list, wanted)
  for _, one in ipairs(list) do
    if one == wanted then return true end
  end
  return false
end

---The value of a field, or nil and what it must be.
local function parse(field, text)
  if field.kind == "string" then return text end
  if field.kind == "secret" then return secret.make(text) end
  if field.kind == "number" then
    if text:find("^%-?%d+$") or text:find("^%-?%d+%.%d+$") then return tonumber(text) end
  elseif field.kind == "boolean" then
    if text == "true" or text == "1" then return true end
    if text == "false" or text == "0" then return false end
  elseif contains(field.choices, text) then
    return text
  end
  local choices = {}
  for i, choice in ipairs(field.choices) do choices[i] = json.encode(choice) end
  return nil, WANTED[field.kind] or "one of " .. table.concat(choices, ", ")
end

local function refuse(field, message)
  Effect.run(Effect.fail({ _tag = "luajoon.derive/DeriveError", field = field.name, message = message }))
end

---What a record that derives `Config` gets. This also runs in the compiler.
function config.Config(shape)
  local defaults = {}
  for _, field in ipairs(shape.fields) do
    local kind, default = field.kind, field.option("default")
    if not (kind == "string" or kind == "number" or kind == "boolean" or kind == "secret" or kind == "choice") then
      refuse(field, "a setting is text, a number, a boolean, a choice or a `Secret`, not a " .. kind)
    end
    if default ~= nil then
      if kind == "secret" then refuse(field, "a secret in the program's code isn't secret, so it can't have a default") end
      if field.optional then refuse(field, "with a default it is never nil, so leave out the `?`") end
      local fits = kind == "choice" and contains(field.choices, default) or type(default) == kind
      if not fits then refuse(field, "the default doesn't fit the type of the field") end
      local broken = field.problem(default)
      if broken then refuse(field, "the default " .. broken) end
      defaults[field.name] = default
    end
  end

  ---`hint` says more about a missing setting.
  local function read(get, hint)
    local values, problems = {}, {}
    for _, field in ipairs(shape.fields) do
      local name = outside(field)
      local text = get(name)
      if text == nil or text == "" then
        values[field.name] = defaults[field.name]
        if defaults[field.name] == nil and not field.optional then
          problems[#problems + 1] = "`" .. name .. "` is missing" .. (hint and hint(name) or "")
        end
      else
        local value, wanted = parse(field, text)
        values[field.name] = value
        if wanted then
          problems[#problems + 1] = "`" .. name .. "` must be " .. wanted .. ", but is " .. json.encode(text)
        else
          local broken = field.problem(value)
          if broken then problems[#problems + 1] = "`" .. name .. "` " .. broken end
        end
      end
    end
    if problems[1] then
      Effect.run(Effect.fail({ _tag = "luajoon.config/ConfigError", message = table.concat(problems, "; ") }))
    end
    return values
  end

  return {
    fromEnv = function()
      local values = read(os.getenv, rawget(_G, "ngx") and function(name)
        return " (nginx.conf must pass it on, with `env " .. name .. ";`)"
      end)
      for _, value in pairs(values) do
        if secret.is(value) then secret.keep(secret.reveal(value)) end
      end
      return values
    end,
    fromMap = function(map) return read(function(name) return map[name] end) end,
  }
end

return config
