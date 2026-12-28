-- Settings for .joon programs, declared in lib/observe.d.joon.

local Effect = require("luajoon.effect")
local json = require("luajoon.json")
local secret = require("luajoon.secret")

local config = {}

config.secret = secret.make
config.reveal = secret.reveal

---The kinds that one text can hold.
local KINDS = {
  string = true, number = true, integer = true, boolean = true, secret = true, choice = true, date = true, time = true, text = true,
}

---`redisPassword` is REDIS_PASSWORD outside, unless the record names it with `as`.
local function outside(field)
  if field.outside ~= field.name then return field.outside end
  return (field.name:gsub("(%l)(%u)", "%1_%2"):gsub("(%d)(%u)", "%1_%2"):upper())
end

---The value of a field, or nil and what it must be.
local function parse(field, text)
  if field.kind.kind == "secret" then return secret.make(text) end
  local value = field.fromText(text)
  if value == nil then return nil, field.wanted end
  return value
end

local function refuse(field, message)
  Effect.run(Effect.fail({ _tag = "luajoon.derive/DeriveError", field = field.name, message = message }))
end

---What a record that derives `Config` gets. This also runs in the compiler.
function config.Config(shape)
  local defaults = {}
  for _, field in ipairs(shape.fields) do
    local kind, default = field.kind.kind, field.option("default")
    if not KINDS[kind] then
      refuse(field, "a setting is text, a number, a boolean, a choice, a date or a `Secret`, not a " .. kind)
    end
    if default ~= nil then
      if kind == "secret" then refuse(field, "a secret in the program's code isn't secret, so it can't have a default") end
      if field.optional then refuse(field, "with a default it is never nil, so leave out the `?`") end
      if kind == "date" or kind == "time" then default = field.fromText(tostring(default)) end
      if kind == "text" and type(default) == "string" then
        -- The program's own functions aren't there yet.
        defaults[field.name] = function() return parse(field, default) end
      else
        local broken = default == nil and "must be " .. field.wanted or field.problem(default)
        if broken then refuse(field, "the default " .. broken) end
        defaults[field.name] = function() return default end
      end
    end
  end

  ---`hint` says more about a missing setting.
  local function read(get, hint)
    local values, problems = {}, {}
    for _, field in ipairs(shape.fields) do
      local name = outside(field)
      local text = get(name)
      if text == nil or text == "" then
        local default, wanted
        if defaults[field.name] then default, wanted = defaults[field.name]() end
        values[field.name] = default
        if wanted then
          problems[#problems + 1] = "the default of `" .. name .. "` must be " .. wanted
        elseif default == nil and not field.optional then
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
