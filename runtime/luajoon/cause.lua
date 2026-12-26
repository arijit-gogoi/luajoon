-- Why an effect failed: a flat list of reasons, as in Effect v4.

---@alias Reason
---| { _tag: "Fail", error: any, inside: string? }
---| { _tag: "Die", defect: any, trace: string?, inside: string? }
---| { _tag: "Interrupt", fiberId: integer? }

---@class Cause
---@field reasons Reason[]
local Cause = {}
Cause.__index = Cause

local function make(reasons)
  return setmetatable({ reasons = reasons }, Cause)
end

Cause.empty = make({})

---A cause with a single reason.
function Cause.of(reason) return make({ reason }) end

function Cause.fail(err)
  return make({ { _tag = "Fail", error = err } })
end

function Cause.die(defect, trace)
  return make({ { _tag = "Die", defect = defect, trace = trace } })
end

function Cause.interrupt(fiberId)
  return make({ { _tag = "Interrupt", fiberId = fiberId } })
end

function Cause.combine(a, b)
  if #a.reasons == 0 then return b end
  if #b.reasons == 0 then return a end
  local out = {}
  for _, r in ipairs(a.reasons) do out[#out + 1] = r end
  for _, r in ipairs(b.reasons) do out[#out + 1] = r end
  return make(out)
end

local function find(cause, tag)
  for _, r in ipairs(cause.reasons) do
    if r._tag == tag then return r end
  end
end

---@return Reason?
function Cause.findFail(cause) return find(cause, "Fail") end
function Cause.hasFails(cause) return find(cause, "Fail") ~= nil end
function Cause.hasInterrupts(cause) return find(cause, "Interrupt") ~= nil end

function Cause.hasInterruptsOnly(cause)
  return Cause.hasInterrupts(cause) and not find(cause, "Fail") and not find(cause, "Die")
end

---The most important reason to report: a defect, then a failure, then an
---interrupt.
function Cause.squash(cause)
  return find(cause, "Die") or find(cause, "Fail") or find(cause, "Interrupt")
end

local function show(value)
  if type(value) ~= "table" or getmetatable(value) and getmetatable(value).__tostring then
    return tostring(value)
  end
  local keys = {}
  for k in pairs(value) do
    if k ~= "_tag" then keys[#keys + 1] = k end
  end
  table.sort(keys, function(a, b) return tostring(a) < tostring(b) end)
  local parts = {}
  for _, k in ipairs(keys) do
    parts[#parts + 1] = tostring(k) .. " = " .. tostring(value[k])
  end
  return tostring(value._tag or "table") .. " { " .. table.concat(parts, ", ") .. " }"
end

---An error or defect on one line.
Cause.show = show

---A readable, multi-line description.
function Cause.pretty(cause)
  local lines = {}
  for _, r in ipairs(cause.reasons) do
    if r._tag == "Fail" then
      lines[#lines + 1] = "failed with " .. show(r.error)
    elseif r._tag == "Die" then
      local text = show(r.defect)
      if r.trace and r.trace:sub(1, #text) == text then
        text = r.trace
      elseif r.trace then
        text = text .. "\n" .. r.trace:gsub("^\n", "")
      end
      lines[#lines + 1] = text
    else
      lines[#lines + 1] = r.fiberId and "interrupted by fiber " .. r.fiberId or "interrupted"
    end
    if r.inside then lines[#lines + 1] = "  inside: " .. r.inside end
  end
  return table.concat(lines, "\n")
end

return Cause
