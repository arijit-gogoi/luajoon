-- Jobs in SQLite, declared in lib/jobs.d.joon. job_queue.lua has the rules.

local Effect = require("luajoon.effect")
local time = require("luajoon.time")

local gen, run = Effect.gen, Effect.run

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

local store = { differs = "IS NOT", lock = "" }

function store.now() return time.now().ms end

local function sqlite() return run(Effect.service("luajoon.sqlite/Sqlite")) end

---Run one statement, and make the tables if they are missing.
function store.query(sql, values, loud)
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

function store.transaction(body) return sqlite().transaction(body) end

function store.take(queue, now, due, problem)
  while true do
    local found = store.query("SELECT id, runs, problem FROM luajoon_jobs WHERE queue = ? AND failed IS NULL AND due <= ? "
      .. "ORDER BY due, id LIMIT 1", { queue, now })[1]
    if not found then return nil end
    local taken = store.query("UPDATE luajoon_jobs SET due = ?, runs = runs + 1, attempts = attempts + 1, problem = ? "
      .. "WHERE id = ? AND runs = ? AND failed IS NULL AND due <= ? RETURNING id, runs, attempts, added, body",
      { due, problem, found.id, found.runs, now })[1]
    -- Without one, another program was faster.
    if taken then
      taken.before = found.problem
      return taken
    end
  end
end

return require("luajoon.job_queue")(store)
