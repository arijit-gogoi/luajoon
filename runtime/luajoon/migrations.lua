-- Brings the tables of a database up to date, with the migrations that the compiler has
-- read. `database.lua` does this when a program opens a database, and src/migrate.lua for
-- `luajoon migrate`. What has run is noted the same way as by sqlx, so both can work with
-- the same database.

local Effect = require("luajoon.effect")
local log = require("luajoon.log")

local gen, run = Effect.gen, Effect.run

local migrations = {}

---@class Migration
---@field version integer
---@field description string
---@field checksum string SHA-384 of the file
---@field sql string the whole file
---@field alone boolean? whether it runs outside of a transaction
---@field statements string[]? the same for SQLite, as programs with a schema file noted them

---Where sqlx notes what has run, and where programs with a schema file did.
local TABLE, OLD = "_sqlx_migrations", "luajoon_schema"
---What sqlx's lock on a Postgres server is made from, with the name of the database.
local LOCK = "1026731422"
---How long to wait for another program's migrations before saying so, in milliseconds.
local QUIET = 3000

local function clock()
  return run(Effect.withFiber(function(fiber) return Effect.succeed(fiber.scheduler:precise()) end))
end

local function name(step) return step.version .. " (" .. step.description .. ")" end

local function list(steps)
  local names = {}
  for i, step in ipairs(steps) do names[i] = name(step) end
  return table.concat(names, ", ")
end

-- What differs between the two --------------------------------------------------------

local sqlite = {
  tag = "luajoon.sqlite/SqliteError",
  exists = "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = '" .. TABLE .. "'",
  checksum = "lower(hex(checksum))",
  bytes = "x'%s'",
  create = "CREATE TABLE IF NOT EXISTS " .. TABLE .. [[ (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMP NOT NULL DEFAULT CURRENT_TIMESTAMP,
    success BOOLEAN NOT NULL,
    checksum BLOB NOT NULL,
    execution_time BIGINT NOT NULL
  )]],
}

---Each migration takes the lock for writing, and then looks again whether it has to run.
function sqlite.locked(_, body) return body() end

local postgres = {
  tag = "luajoon.postgres/PostgresError",
  exists = "SELECT 1 WHERE to_regclass('" .. TABLE .. "') IS NOT NULL",
  checksum = "encode(checksum, 'hex')",
  bytes = "'\\x%s'",
  create = "CREATE TABLE IF NOT EXISTS " .. TABLE .. [[ (
    version BIGINT PRIMARY KEY,
    description TEXT NOT NULL,
    installed_on TIMESTAMPTZ NOT NULL DEFAULT now(),
    success BOOLEAN NOT NULL,
    checksum BYTEA NOT NULL,
    execution_time BIGINT NOT NULL
  )]],
}

---As in zip files, for sqlx's lock.
local function crc32(text)
  local bit = require("bit")
  local crc = -1
  for i = 1, #text do
    crc = bit.bxor(crc, text:byte(i))
    for _ = 1, 8 do
      local odd = bit.band(crc, 1) == 1
      crc = bit.rshift(crc, 1)
      if odd then crc = bit.bxor(crc, 0xedb88320) end
    end
  end
  return bit.bnot(crc) % 2 ^ 32
end

---Several servers can start at the same time, and only one may change the tables. The lock
---belongs to the connection, so it is gone if the program is.
function postgres.locked(db, body)
  return db.session(function()
    local key = crc32(db.quiet("SELECT current_database()::text AS name")[1].name)
    local take = "SELECT pg_try_advisory_lock(" .. LOCK .. "::bigint * ?::bigint) AS mine"
    local waited, pause = 0, 50
    while not db.quiet(take, { key })[1].mine do
      if waited < QUIET and waited + pause >= QUIET then
        log.logInfo("waiting for another program that is running migrations")
      end
      run(Effect.sleep(pause))
      waited, pause = waited + pause, math.min(pause * 2, 1000)
    end
    return body()
  end)
end

-- What has run ------------------------------------------------------------------------

---@class Applied
---@field version integer
---@field description string
---@field checksum string
---@field success boolean
---@field from integer? for a file from a program with a schema file: how much has run

---Read which statements a program with a schema file has run, as migrations. The last of
---them can have run in part.
local function adopted(db, dialect, steps, problem)
  if dialect ~= sqlite or #db.quiet("SELECT 1 FROM sqlite_master WHERE name = ?", { OLD }) == 0 then return nil end
  local rows, at, applied = db.quiet("SELECT sql FROM " .. OLD .. " ORDER BY position"), 0, {}
  for _, step in ipairs(steps) do
    if at >= #rows then break end
    local from = 0
    for i, statement in ipairs(step.statements) do
      if at >= #rows then break end
      at, from = at + 1, i
      if rows[at].sql ~= statement then
        problem("this file was made by a program with a schema file, and its statement " .. at .. " was `"
          .. rows[at].sql .. "`, which isn't what migration " .. name(step)
          .. " has there. The first migrations must be what the schema file was")
      end
    end
    applied[#applied + 1] = {
      version = step.version, description = step.description, checksum = step.checksum, success = true,
      from = from < #step.statements and from or nil,
    }
  end
  if at < #rows then
    problem("this file was made by a program with a schema file of " .. #rows .. " statements, but the migrations have "
      .. at)
  end
  return applied
end

---@param db table what `open` of sqlite.lua or postgres.lua gave
---@param isPostgres boolean?
---@param steps Migration[]
function migrations.new(db, isPostgres, steps)
  local dialect = isPostgres and postgres or sqlite
  local self = {}

  local function problem(message) return run(Effect.fail({ _tag = dialect.tag, message = message })) end
  self.problem = problem

  ---Everything that has run, in order. The second result says that the notes about it are
  ---those of a program with a schema file.
  ---@return Applied[], boolean
  local function applied()
    if #db.quiet(dialect.exists) == 0 then
      local old = adopted(db, dialect, steps, problem)
      return old or {}, old ~= nil
    end
    local rows = db.quiet("SELECT version, description, success, " .. dialect.checksum .. " AS checksum FROM " .. TABLE
      .. " ORDER BY version")
    for _, row in ipairs(rows) do row.success = row.success == true or row.success == 1 end
    return rows, false
  end
  self.applied = applied

  ---Compare them with the program's, and give those by their version.
  ---@param ignoreMissing boolean?
  function self.compare(all, ignoreMissing)
    local known, done = {}, {}
    for _, step in ipairs(steps) do known[step.version] = step end
    for _, row in ipairs(all) do
      if not row.success then
        problem("migration " .. name(row) .. " has run only in part. Put the tables in order by hand, and then remove its row from `"
          .. TABLE .. "`")
      end
    end
    for _, row in ipairs(all) do
      local step = known[row.version]
      done[row.version] = row
      if not step and not ignoreMissing then
        problem("migration " .. name(row) .. " has run on this database, but its file is missing. Maybe a newer version of the program ran it")
      elseif step and step.checksum ~= row.checksum then
        problem("migration " .. name(step) .. " has changed since it ran. Undo the change to its file, and put what is new in another migration")
      end
    end
    return done
  end

  local function note(step)
    db.execute("INSERT INTO " .. TABLE .. " (version, description, success, checksum, execution_time) VALUES (?, ?, TRUE, "
      .. dialect.bytes:format(step.checksum) .. ", -1)", { step.version, step.description })
  end

  ---Give a failure the name of its migration.
  local function named(step, what, body)
    return run(gen(body):catchAll(function(err)
      local out = {}
      for k, v in pairs(err) do out[k] = v end
      out.message = what .. " " .. name(step) .. " failed: " .. tostring(err.message)
      return Effect.fail(out)
    end))
  end

  ---Create the table for the notes, and move what a program with a schema file noted there.
  local function prepare()
    if #db.quiet(dialect.exists) > 0 then return end
    db.transaction(function()
      -- Another program may have done it meanwhile.
      if #db.quiet(dialect.exists) > 0 then return end
      local old = adopted(db, dialect, steps, problem) or {}
      db.execute(dialect.create)
      for i, row in ipairs(old) do
        for at = (row.from or math.huge) + 1, #(steps[i].statements or {}) do
          named(steps[i], "migration", function() db.execute(steps[i].statements[at]) end)
        end
        note(row)
      end
    end)
  end
  self.prepare = prepare

  ---Run `body` while no other program changes the tables.
  function self.locked(body) return dialect.locked(db, body) end

  local function hasRun(step)
    return #db.quiet("SELECT 1 FROM " .. TABLE .. " WHERE version = ?", { step.version }) > 0
  end

  ---Do what a file that runs alone says, and `after` it.
  local function performAlone(step, isDone, after)
    if isDone() then return false end
    local work = gen(function() db.script(step.sql) end)
    local open = false
    if dialect == sqlite then
      -- What it has changed about the connection isn't for the rest of the program.
      local undo = gen(function()
        db.quiet("ROLLBACK")
        open = true
      end)
      work = work:ensuring(gen(function()
        run(undo:catchAll(function() return Effect.void end))
        db.quiet("PRAGMA foreign_keys = ON")
      end))
    end
    run(work)
    if open then problem("it has a `BEGIN` without a `COMMIT`") end
    after()
    return true
  end

  ---Do what a file says, and `after` it, both or nothing unless the file is to run alone.
  local function perform(step, isDone, after)
    if step.alone then
      -- Nothing would undo it if it stopped before the note, such as when the visitor whose
      -- request opened the database leaves. It would then fail for ever, as what it makes exists.
      return run(Effect.uninterruptible(gen(function() return performAlone(step, isDone, after) end)))
    end
    return db.transaction(function()
      if isDone() then return false end
      db.script(step.sql)
      after()
      return true
    end)
  end

  ---Run a migration, unless another program did meanwhile. Gives how many milliseconds it took.
  ---@param step Migration
  ---@return number?
  function self.apply(step)
    local start = clock()
    local ran = named(step, "migration", function()
      return perform(step, function() return hasRun(step) end, function() note(step) end)
    end)
    if not ran then return nil end
    local took = clock() - start
    db.execute("UPDATE " .. TABLE .. " SET execution_time = ? WHERE version = ?", { math.floor(took * 1e6), step.version })
    return took
  end

  ---Note a migration as if it had run.
  function self.skip(step)
    db.transaction(function()
      if not hasRun(step) then note(step) end
    end)
  end

  ---Undo a migration with its `.down.sql`.
  ---@param step Migration
  ---@param down { sql: string, alone: boolean? }
  function self.revert(step, down)
    local start = clock()
    named(step, "undoing migration", function()
      perform(down, function() return not hasRun(step) end, function()
        db.execute("DELETE FROM " .. TABLE .. " WHERE version = ?", { step.version })
      end)
    end)
    return clock() - start
  end

  ---The migrations that haven't run, in order.
  ---@param ignoreMissing boolean?
  ---@return Migration[] pending
  ---@return boolean adopt whether `prepare` still has to run
  function self.pending(ignoreMissing)
    local all, adopt = applied()
    local done, pending = self.compare(all, ignoreMissing), {}
    for _, step in ipairs(steps) do
      if not done[step.version] or done[step.version].from then pending[#pending + 1] = step end
    end
    return pending, adopt
  end

  ---What a program does when it opens a database.
  ---@param options { migrate: boolean?, ignoreMissing: boolean? }
  function self.update(options)
    local pending, adopt = self.pending(options.ignoreMissing)
    if #pending == 0 and not adopt then return end
    if options.migrate == false then
      if #pending == 0 then return end
      problem((#pending == 1 and "a migration hasn't" or #pending .. " migrations haven't") .. " run on this database: "
        .. list(pending) .. ". `luajoon migrate run` runs " .. (#pending == 1 and "it" or "them"))
    end
    log.step("migrations", function()
      self.locked(function()
        prepare()
        for _, step in ipairs((self.pending(options.ignoreMissing))) do self.apply(step) end
      end)
    end)
  end

  return self
end

return migrations
