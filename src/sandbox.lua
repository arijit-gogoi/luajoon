-- Runs LuaJoon code inside the compiler; see sandbox.rs, which passes `host`.

local host = ...

-- What the code can use of Lua. Everything it could reach outside with is gone.
local function missing(name)
  return setmetatable({}, {
    __index = function(_, member)
      error("`" .. name .. "." .. member .. "` can't be used while compiling", 2)
    end,
  })
end

local realPcall, realResume, create, setmeta = pcall, coroutine.resume, coroutine.create, setmetatable
local unpack = unpack
local function pack(...) return { n = select("#", ...), ... } end

-- Code that ran out of time can't go on by catching the error.
local function stopped(...)
  if host.stopped() then error(host.stopped(), 0) end
  return ...
end

-- Lua takes very long to leave thousands of nested calls of `pcall`.
local MAX_NESTED = 200
local depths = setmeta({}, { __mode = "k" })

local function leave(co, depth, ...)
  depths[co] = depth
  return stopped(...)
end

function pcall(...)
  local co = coroutine.running() or "main" -- LuaJIT gives nil there
  local depth = depths[co] or 0
  if depth >= MAX_NESTED then error("too many nested calls of `pcall`", 2) end
  depths[co] = depth + 1
  return leave(co, depth, realPcall(...))
end
function coroutine.resume(...) return stopped(realResume(...)) end

function xpcall(body, handler, ...)
  local result = pack(pcall(body, ...))
  if result[1] then return unpack(result, 1, result.n) end
  return false, handler(result[2])
end

function coroutine.wrap(body)
  local co = create(body)
  return function(...)
    local result = pack(coroutine.resume(co, ...))
    if not result[1] then error(result[2], 0) end
    return unpack(result, 2, result.n)
  end
end

-- Nothing limits how long a finalizer runs.
function setmetatable(t, meta)
  if meta and rawget(meta, "__gc") ~= nil then error("`__gc` can't be used while compiling", 2) end
  return setmeta(t, meta)
end

load, loadstring, loadfile, dofile, collectgarbage, string.dump = nil, nil, nil, nil, nil, nil
-- The first can have a finalizer too.
newproxy, getfenv, setfenv, gcinfo = nil, nil, nil, nil

-- LuaJIT gives an empty text for more than it can count to.
local rep = string.rep
function string.rep(text, n, between)
  if type(n) == "number" and n >= 2 ^ 31 then error("resulting string too large", 2) end
  return rep(text, n, between)
end

math.randomseed(0)
math.randomseed = function() end
os, io = missing("os"), missing("io")
debug = { traceback = function(message) return type(message) == "string" and message or "" end }

function print(...)
  local shown = pack(...)
  for i = 1, shown.n do shown[i] = tostring(shown[i]) end
  host.print(table.concat(shown, "\t"))
end

local loaded = {}

function require(name)
  if loaded[name] ~= nil then return loaded[name] end
  local text, path = host.find(name)
  if not text then error("module `" .. tostring(name) .. "` can't be used while compiling", 2) end
  local result = host.load(text, path)(name)
  loaded[name] = result == nil and true or result
  return loaded[name]
end

local Effect = require("luajoon.effect")
local Cause = require("luajoon.cause")
local derive = require("luajoon.derive")
local Html = getmetatable(require("luajoon.html").make({}))

-- Files come from the compiler, which only reads the program's own directory.
local function read(path)
  local text, problem = host.read(path)
  if text then return text end
  return Effect.run(Effect.fail({ _tag = "luajoon.fs/FsError", path = path, message = problem }))
end
local function write() error("files can't be written while compiling", 2) end
loaded["luajoon.fs"] = { readFile = read, writeFile = write, appendFile = write }

-- What went wrong, in a sentence.
local function describe(cause)
  for _, reason in ipairs(cause.reasons) do
    if reason._tag == "Fail" then
      local e = reason.error
      if type(e) == "table" and type(e.message) == "string" then
        local where = type(e.path) == "string" and "`" .. e.path .. "`: " or ""
        return "it fails with `" .. tostring(e._tag):match("[^/]*$") .. "`: " .. where .. e.message
      end
      return "it fails with `" .. Cause.pretty({ reasons = { reason } }):gsub("^failed with [^ {]*/", "") .. "`"
    end
    if reason._tag == "Die" then return tostring(reason.defect) end
  end
  return Cause.pretty(cause)
end

local function run(body)
  local exit = stopped(Effect.runSyncExit(Effect.gen(body)))
  if exit._op == "Success" then return true, exit.value end
  return false, describe(exit.cause)
end

local used, problems

function derive.onOption(record, field, option) used[record .. "." .. field .. "." .. option] = true end

function derive.onFailure(record, name, cause)
  local found = { record = record, derive = name }
  for _, reason in ipairs(cause.reasons) do
    local e = reason._tag == "Fail" and reason.error
    if e and e._tag == "luajoon.derive/DeriveError" then found.field, found.message = e.field, e.message end
  end
  if not found.message then found.message = describe(cause) end
  problems[#problems + 1] = found
end

local api = { html = Html }

function api.value(text, path)
  return run(function() return host.load(text, path)()() end)
end

function api.derives(text, path)
  used, problems = {}, {}
  local ok, problem = realPcall(function() return host.load(text, path)() end)
  if not ok then problems[#problems + 1] = { message = tostring(problem) } end
  return problems
end

function api.used(key) return used[key] == true end

return api
