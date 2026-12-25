-- Jobs that outlast the program, declared in lib/jobs.d.joon.
--
-- A job is a row. Whoever takes it moves `due` into the future, by the lease, and keeps
-- moving it for as long as the job runs. So the jobs of a program that was killed come due
-- by themselves. `runs` goes up whenever a job is taken: only who has the latest number may
-- say how the job ended.

local Cause = require("luajoon.cause")
local Effect = require("luajoon.effect")
local log = require("luajoon.log")
local schedule = require("luajoon.schedule")
local std = require("luajoon.std")
local time = require("luajoon.time")

local gen, run = Effect.gen, Effect.run

local jobs = {}

---How often to look for new jobs, in milliseconds.
local LOOK = 1000
local LIMIT, LEASE = 4, 30000
---After 10 s, 30 s, 90 s, ... and at last about 18 hours.
local RETRIES = schedule.growing(10000, 3):times(9)
---What stands in a row while the job runs, and so stays there if the program is killed.
local STOPPED = "the program stopped while it ran"

local TABLES = {
  [[CREATE TABLE IF NOT EXISTS luajoon_jobs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    queue TEXT NOT NULL,
    key TEXT,
    body TEXT NOT NULL,
    added INTEGER NOT NULL,
    due INTEGER NOT NULL,
    runs INTEGER NOT NULL DEFAULT 0,
    attempts INTEGER NOT NULL DEFAULT 0,
    problem TEXT,
    failed INTEGER
  )]],
  "CREATE INDEX IF NOT EXISTS luajoon_jobs_due ON luajoon_jobs (queue, due) WHERE failed IS NULL",
  "CREATE UNIQUE INDEX IF NOT EXISTS luajoon_jobs_key ON luajoon_jobs (queue, key) WHERE failed IS NULL",
  [[CREATE TABLE IF NOT EXISTS luajoon_schedules (
    queue TEXT NOT NULL,
    name TEXT NOT NULL,
    plan TEXT NOT NULL,
    next INTEGER NOT NULL,
    PRIMARY KEY (queue, name)
  )]],
}

---@return number milliseconds since 1970
local function now() return time.now().ms end

local function sqlite() return run(Effect.service("luajoon.sqlite/Sqlite")) end

---Run one statement, and make the tables if they are missing.
local function query(sql, values, loud)
  local db = sqlite()
  -- One that a program wrote itself, for a test, has only what is declared.
  local ask = not loud and db.quiet or db.query
  return run(gen(function() return ask(sql, values) end):catchAll(function(err)
    if not tostring(err.message):find("no such table: luajoon_", 1, true) then return Effect.fail(err) end
    return gen(function()
      for _, statement in ipairs(TABLES) do ask(statement) end
      return ask(sql, values)
    end)
  end))
end

-- What programs do with jobs ---------------------------------------------------------------

---@class luajoon.Jobs
---@field name string
---@field write fun(job: any): string
---@field read fun(text: string): any
local Jobs = {}
Jobs.__index = Jobs

function jobs.newJobs(name, write, read)
  return setmetatable({ name = name, write = write, read = read }, Jobs)
end

local function insert(self, text, due, key, loud)
  local rows = query(
    "INSERT INTO luajoon_jobs (queue, key, body, added, due) VALUES (?, ?, ?, ?, ?) ON CONFLICT DO NOTHING RETURNING id",
    { self.name, key, text, now(), due }, loud)
  return rows[1] and rows[1].id
end

function Jobs:add(job, options)
  options = options or {}
  return insert(self, self.write(job), options.at and options.at.ms or now(), options.key, true)
end

function Jobs:waiting()
  return query("SELECT count(*) AS n FROM luajoon_jobs WHERE queue = ? AND failed IS NULL", { self.name }, true)[1].n
end

function Jobs:failed(limit)
  local rows = query("SELECT id, problem, attempts, added, body FROM luajoon_jobs "
    .. "WHERE queue = ? AND failed IS NOT NULL ORDER BY failed DESC, id DESC LIMIT ?", { self.name, limit or 100 }, true)
  local out = {}
  for i, row in ipairs(rows) do
    out[i] = {
      id = row.id, problem = row.problem, attempts = row.attempts, text = row.body,
      added = time.fromSeconds(row.added / 1000),
    }
  end
  return out
end

function Jobs:retry(id)
  -- From now on, as if it were new. There may be another one with its key by now.
  return #query("UPDATE luajoon_jobs SET failed = NULL, problem = NULL, key = NULL, attempts = 0, added = ?, due = ? "
    .. "WHERE id = ? AND queue = ? AND failed IS NOT NULL RETURNING id", { now(), now(), id, self.name }, true) > 0
end

function Jobs:remove(id)
  return #query("DELETE FROM luajoon_jobs WHERE id = ? AND queue = ? AND (failed IS NOT NULL OR problem IS NOT ?) "
    .. "RETURNING id", { id, self.name, STOPPED }, true) > 0
end

-- Doing them -------------------------------------------------------------------------------

---@class luajoon.Taken
---@field id integer
---@field runs integer
---@field attempts integer
---@field added number
---@field body string
---@field lost boolean? whether the program was killed during the last attempt

---Take the job that is due first, if there is one.
---@return luajoon.Taken?
local function take(self, lease)
  while true do
    local found = query("SELECT id, runs, problem FROM luajoon_jobs WHERE queue = ? AND failed IS NULL AND due <= ? "
      .. "ORDER BY due, id LIMIT 1", { self.name, now() })[1]
    if not found then return nil end
    local taken = query("UPDATE luajoon_jobs SET due = ?, runs = runs + 1, attempts = attempts + 1, problem = ? "
      .. "WHERE id = ? AND runs = ? AND failed IS NULL AND due <= ? RETURNING id, runs, attempts, added, body",
      { now() + lease, STOPPED, found.id, found.runs, now() })[1]
    -- Without one, another program was faster.
    if taken then
      taken.lost = found.problem == STOPPED
      return taken
    end
  end
end

---How long to wait before the next attempt, or nil if there is none.
local function pause(job, retries)
  return retries.wait({ n = job.attempts, elapsed = math.max(now() - job.added, 0), now = now() })
end

---Keep a job that will not be tried again.
local function bury(self, job, problem)
  log.logError("a job has failed for the last time", {
    jobs = self.name, id = job.id, attempts = job.attempts, problem = problem,
  })
  query("UPDATE luajoon_jobs SET failed = ?, problem = ?, attempts = ? WHERE id = ? AND runs = ? RETURNING id",
    { now(), problem, job.attempts, job.id, job.runs })
end

---Note how an attempt ended.
local function settle(self, job, exit, stopped, retries)
  if exit._op == "Success" then
    query("DELETE FROM luajoon_jobs WHERE id = ? AND runs = ? RETURNING id", { job.id, job.runs })
  elseif stopped and Cause.hasInterruptsOnly(exit.cause) then
    -- That wasn't the job's fault, so it doesn't count.
    query("UPDATE luajoon_jobs SET due = ?, attempts = attempts - 1, problem = NULL WHERE id = ? AND runs = ? RETURNING id",
      { now(), job.id, job.runs })
  else
    local problem = log.describe(exit.cause)
    local wait = pause(job, retries)
    if not wait then return bury(self, job, problem) end
    log.logWarning("a job failed and will be tried again", {
      jobs = self.name, id = job.id, attempt = job.attempts, seconds = math.floor(wait / 100 + 0.5) / 10, problem = problem,
    })
    query("UPDATE luajoon_jobs SET due = ?, problem = ? WHERE id = ? AND runs = ? RETURNING id",
      { math.floor(now() + wait), problem, job.id, job.runs })
  end
end

---Log what is wrong with the database, and go on. What it couldn't note comes due again.
local function tolerant(body)
  return gen(body):catchAll(function(err)
    log.logError("the database of the jobs has a problem", { problem = err.message })
    return Effect.void
  end)
end

---Move `due` on for as long as the job runs.
local function hold(job, lease)
  return gen(function()
    while true do
      run(Effect.sleep(lease / 3))
      run(tolerant(function()
        query("UPDATE luajoon_jobs SET due = ? WHERE id = ? AND runs = ? RETURNING id", { now() + lease, job.id, job.runs })
      end))
    end
  end)
end

---Do a job that was taken.
local function perform(self, job, handler, options)
  local retries, lease = options.retries or RETRIES, options.lease or LEASE
  -- A job that brings down the program must not do so forever.
  if job.lost and job.attempts > 1 and retries.wait({ n = job.attempts - 1, elapsed = 0, now = now() }) == nil then
    job.attempts = job.attempts - 1
    return run(tolerant(function() bury(self, job, STOPPED) end))
  end
  local value, unreadable
  run(gen(function() value = self.read(job.body) end):catchAll(function(err)
    unreadable = err
    return Effect.void
  end))
  -- Trying again wouldn't change it.
  if unreadable then
    return run(tolerant(function() bury(self, job, "can't be read: " .. tostring(unreadable.message)) end))
  end
  run(Effect.withFiber(function(fiber)
    local body = gen(function()
      run(hold(job, lease):forkScoped())
      log.within("job " .. self.name, function() handler(value) end, { id = job.id, attempt = job.attempts })
    end)
    return Effect.exit(body:scoped():onExit(function(exit)
      return tolerant(function() settle(self, job, exit, fiber.interruptCause ~= nil, retries) end)
    end))
  end))
end

-- Regular jobs --------------------------------------------------------------------------------

---Add the regular jobs that have come due. `known` has when each comes next, so that this
---asks the database only then.
local function addRegular(self, regular, known)
  for _, one in ipairs(regular or {}) do
    if (known[one.name] or 0) <= now() then
      local at = now()
      -- Two programs must not both add it.
      run(Effect.gen(function()
        sqlite().transaction(function()
          local row = query("SELECT plan, next FROM luajoon_schedules WHERE queue = ? AND name = ?", { self.name, one.name })[1]
          local same = row and row.plan == one.when.text
          local due = same and row.next
          if not due or due <= at then
            if due then insert(self, self.write(one.job), at, "regular:" .. one.name) end
            -- A schedule without another time never comes due again.
            due = one.when:after(at, due) or 9e15
            query("INSERT INTO luajoon_schedules VALUES (?, ?, ?, ?) ON CONFLICT (queue, name) "
              .. "DO UPDATE SET plan = excluded.plan, next = excluded.next", { self.name, one.name, one.when.text, due })
          end
          known[one.name] = due
        end)
      end))
    end
  end
end

function jobs.runDue(self, handler, options)
  options = options or {}
  addRegular(self, options.regular, {})
  local count = 0
  while true do
    local job = take(self, options.lease or LEASE)
    if not job then return count end
    count = count + 1
    perform(self, job, handler, options)
  end
end

function jobs.work(self, handler, options)
  options = options or {}
  local limit, lease = options.limit or LIMIT, options.lease or LEASE
  if not (limit >= 1) then error("the limit must be at least 1", 2) end
  local known, active, wake = {}, 0, nil

  ---Wait until a job has ended, and if there is room for more, not for long.
  local function rest()
    run(Effect.withFiber(function(fiber)
      return Effect.async(function(resume)
        wake = function() resume(Effect.void) end
        return active < limit and fiber.scheduler:after(LOOK, wake) or nil
      end)
    end))
  end

  local function begin()
    addRegular(self, options.regular, known)
    local job = active < limit and take(self, lease)
    if not job then return false end
    active = active + 1
    run(gen(function() perform(self, job, handler, options) end):ensuring(Effect.sync(function()
      active = active - 1
      if wake then wake() end
    end)):forkScoped())
    return true
  end

  std.scoped(function()
    while true do
      local begun
      -- A job that was taken must also begin.
      run(Effect.uninterruptible(tolerant(function() begun = begin() end)))
      if not begun then rest() end
    end
  end)
end

return jobs
