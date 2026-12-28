-- Memory that nginx's workers share, for .joon programs. Declared in
-- lib/clients.d.joon.

local clock = require("luajoon.clock")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")

---The longest pause between two looks at a queue, in milliseconds.
local MAX_PAUSE = 50

local shared = {}

local function find(name)
  if host then return host.dictionary(name) end
  local ngx = rawget(_G, "ngx")
  if not (ngx and ngx.shared) then error("shared dictionaries work only in `luajoon serve` and inside OpenResty", 0) end
  return ngx.shared[name] or error("nginx.conf needs `lua_shared_dict " .. name .. " 10m;`", 0)
end

---Those that this Lua has used, by name.
local known = {}

local function make(name)
  local dict = find(name)

  -- Running out of memory can happen to any program. The other problems, such as
  -- using a queue as a text, are bugs.
  local function check(result, problem)
    if result then return result end
    if problem == "no memory" then
      return Effect.run(Effect.fail({ _tag = "luajoon.shared/SharedFull", dictionary = name }))
    end
    error("shared dictionary `" .. name .. "`: " .. tostring(problem), 0)
  end

  local function pop(key)
    local value, problem = dict:rpop(key)
    if value == nil and problem then check(nil, problem) end
    return value
  end

  local pointer = host and dict:pointer()

  return {
    get = function(key)
      local value, problem
      if pointer then value, problem = host.get(pointer, key) else value, problem = dict:get(key) end
      if value == nil and type(problem) == "string" then check(nil, problem) end
      return value ~= nil and tostring(value) or nil
    end,
    set = function(key, value, seconds) check(dict:set(key, value, seconds or 0)) end,
    add = function(key, value, seconds)
      local ok, problem = dict:add(key, value, seconds or 0)
      if problem == "exists" then return false end
      return check(ok, problem)
    end,
    delete = function(key) dict:delete(key) end,
    increment = function(key, by, seconds) return check(dict:incr(key, by or 1, 0, seconds or 0)) end,
    keys = function(limit) return dict:get_keys(limit or 1000) end,
    push = function(key, value) return check(dict:lpush(key, value)) end,
    pop = pop,
    receive = function(key)
      local pause = 1
      while true do
        local value = pop(key)
        if value ~= nil then return value end
        if host and not clock.running then
          -- Another request may be faster, and then this waits again.
          require("luajoon.scheduler.server").wait(dict:wait(key))
        else
          Effect.run(Effect.sleep(pause))
          pause = math.min(pause * 2, MAX_PAUSE)
        end
      end
    end,
  }
end

---@param name string in nginx, as in `lua_shared_dict name 10m;`
function shared.dictionary(name)
  local dictionary = known[name]
  if not dictionary then
    dictionary = make(name)
    known[name] = dictionary
  end
  return dictionary
end

return shared
