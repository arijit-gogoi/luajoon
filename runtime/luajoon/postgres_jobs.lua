-- Jobs in Postgres, declared in lib/postgres_jobs.d.joon. job_queue.lua has the rules.

local clock = require("luajoon.clock")
local Effect = require("luajoon.effect")
local time = require("luajoon.time")

local run = Effect.run

---Several programs can start at once, and `IF NOT EXISTS` alone doesn't keep them apart.
local TABLES = [[
  SELECT pg_advisory_xact_lock(1819634543);
  CREATE TABLE IF NOT EXISTS luajoon_jobs (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    queue TEXT NOT NULL,
    key TEXT,
    body TEXT NOT NULL,
    added BIGINT NOT NULL,
    due BIGINT NOT NULL,
    runs BIGINT NOT NULL DEFAULT 0,
    attempts BIGINT NOT NULL DEFAULT 0,
    problem TEXT,
    failed BIGINT
  );
  CREATE INDEX IF NOT EXISTS luajoon_jobs_due ON luajoon_jobs (queue, due, id) WHERE failed IS NULL;
  CREATE UNIQUE INDEX IF NOT EXISTS luajoon_jobs_key ON luajoon_jobs (queue, key) WHERE failed IS NULL;
  CREATE TABLE IF NOT EXISTS luajoon_schedules (
    queue TEXT NOT NULL,
    name TEXT NOT NULL,
    plan TEXT NOT NULL,
    next BIGINT NOT NULL,
    PRIMARY KEY (queue, name)
  );
]]

---How long to believe what was measured about the server's clock, in milliseconds.
local TRUST = 60000

---What is known about each database, by its address.
---@type table<string, { ready: boolean?, ahead: number?, measured: number? }>
local known = {}

local function postgres() return run(Effect.service("luajoon.postgres/Postgres")) end

local function about(db)
  local key = db.url or db
  known[key] = known[key] or {}
  return known[key]
end

---Make the tables if they are missing. That can't wait for an error, which would undo the
---transaction around it, nor be a part of that transaction, which can still fail.
local function prepare(db, ask)
  local state = about(db)
  if state.ready then return end
  if not ask("SELECT to_regclass('luajoon_schedules') IS NOT NULL AS ready", {})[1].ready then
    (db.apart or db.script)(TABLES)
  end
  state.ready = true
end

local store = { differs = "IS DISTINCT FROM", lock = " FOR UPDATE" }

function store.query(sql, values, loud)
  local db = postgres()
  -- One that a program wrote itself, for a test, has only what is declared.
  local ask = not loud and db.quiet or db.query
  prepare(db, db.quiet or db.query)
  return run(Effect.gen(function() return ask(sql, values) end):catchAll(function(err)
    -- Someone has deleted the tables, so look for them next time.
    if err.code == "42P01" then about(db).ready = nil end
    return Effect.fail(err)
  end))
end

---The clocks of several computers can differ by more than a lease, so this is the server's.
function store.now()
  if clock.running then return time.now().ms end
  local db, here = postgres(), time.now().ms
  local state = about(db)
  if not state.measured or math.abs(here - state.measured) >= TRUST then
    local there = (db.quiet or db.query)("SELECT floor(extract(epoch FROM clock_timestamp()) * 1000)::bigint AS now", {})[1].now
    local back = time.now().ms
    state.ahead, state.measured = math.floor(there - (here + back) / 2), back
    here = back
  end
  return here + state.ahead
end

function store.transaction(body) return postgres().transaction(body) end

function store.take(queue, now, due, problem)
  return store.query("WITH found AS (SELECT id, problem FROM luajoon_jobs WHERE queue = ? AND failed IS NULL AND due <= ? "
    .. "ORDER BY due, id LIMIT 1 FOR UPDATE SKIP LOCKED) "
    .. "UPDATE luajoon_jobs j SET due = ?, runs = runs + 1, attempts = attempts + 1, problem = ? FROM found "
    .. "WHERE j.id = found.id RETURNING j.id, j.runs, j.attempts, j.added, j.body, found.problem AS before",
    { queue, now, due, problem })[1]
end

return require("luajoon.job_queue")(store)
