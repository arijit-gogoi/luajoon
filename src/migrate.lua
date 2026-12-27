-- What `luajoon migrate` and `luajoon database` do with a database. src/migrate.rs has read
-- the command and the files, and `luajoon.plan` is what it found.

local Effect = require("luajoon.effect")
local lang = require("luajoon.lang")
local migrations = require("luajoon.migrations")
local plan = require("luajoon.plan")
local postgres = require("luajoon.postgres")
local sqlite = require("luajoon.sqlite")
require("luajoon.scope")

local gen, run = Effect.gen, Effect.run

local isPostgres = plan.postgres
local commands = {}

local function fail(message) return run(Effect.fail({ _tag = "luajoon.migrate/Problem", message = message })) end

local function count(n, what) return n .. " " .. what .. (n == 1 and "" or "s") end

local function took(ms) return ms and ("%.1f ms"):format(ms) or "another program did it" end

local function open(url)
  if isPostgres then return postgres.open(url or plan.url, { connections = 2 }) end
  local file = not plan.memory and io.open(plan.url, "rb")
  if file then
    file:close()
  elseif not plan.memory then
    return fail("there is no file " .. plan.title .. "; `luajoon database setup` makes it")
  end
  return sqlite.open(plan.url)
end

local function state(db) return migrations.new(db, isPostgres, plan.steps) end

---Say what a migration can do that someone may not expect.
local function warn(step)
  for _, risk in ipairs(step.risks) do print("    careful: it " .. risk) end
end

local function known(version)
  for _, step in ipairs(plan.steps) do
    if step.version == version then return step end
  end
end

---The number of the latest migration that has run.
local function latest(all) return #all > 0 and all[#all].version or 0 end

---Those that `run` or `override skip` is about, and what has run.
local function wanted(m)
  local all = m.applied()
  local target, pending, later = plan.target, {}, {}
  if target then
    if not known(target) then return fail("there is no migration " .. target .. " in " .. plan.source) end
    if target < latest(all) then
      return fail("migration " .. target .. " is older than the latest that has run, " .. latest(all)
        .. "; `luajoon migrate revert --target-version " .. target .. "` goes back to it")
    end
  end
  for _, step in ipairs((m.pending(plan.ignoreMissing))) do
    table.insert((not target or step.version <= target) and pending or later, step)
  end
  -- What the compiler can't read, no program can use afterwards.
  for _, step in ipairs(pending) do
    if plan.problem and step.version >= plan.problemAt then return fail(plan.problem) end
  end
  return pending, later
end

local function perform(verb, does)
  local db = open()
  local m = state(db)
  local pending, later = wanted(m)
  if #pending == 0 then
    -- Also what a program with a schema file noted belongs in the new place.
    if not plan.dry then m.locked(m.prepare) end
    return print("Nothing to " .. verb .. ": " .. plan.title .. " is up to date")
  end
  print(count(#pending, "migration") .. " to " .. verb .. " on " .. plan.title .. ":")
  for _, step in ipairs(pending) do
    print("  " .. step.version .. " " .. step.description)
    if verb == "run" then warn(step) end
  end
  for _, step in ipairs(later) do print("  " .. step.version .. " " .. step.description .. " (not now)") end
  if plan.dry then return end
  m.locked(function()
    m.prepare()
    for _, step in ipairs((wanted(m))) do does(m, step) end
  end)
end

function commands.run()
  perform("run", function(m, step)
    print("Applied " .. step.version .. "/migrate " .. step.description .. " (" .. took(m.apply(step)) .. ")")
  end)
end

function commands.skip()
  perform("skip", function(m, step)
    m.skip(step)
    print("Skipped " .. step.version .. "/migrate " .. step.description)
  end)
end

---Those to undo, the latest first.
local function undone(m)
  local all = m.applied()
  m.compare(all, plan.ignoreMissing)
  local target, out = plan.target, {}
  if target and target ~= 0 and not known(target) then
    return fail("there is no migration " .. target .. " in " .. plan.source)
  end
  if target and target > latest(all) then
    return fail("migration " .. target .. " hasn't run yet; the latest that has is " .. latest(all))
  end
  for at = #all, 1, -1 do
    if target and all[at].version <= target or not target and #out == 1 then break end
    local step = known(all[at].version)
    -- With `--ignore-missing`, others can be there that this can't undo.
    if step and not step.down then
      return fail("migration " .. step.version .. " (" .. step.description .. ") can't be undone, since it has no `.down.sql`")
    end
    out[#out + 1] = step
  end
  return out
end

function commands.revert()
  local db = open()
  local m = state(db)
  local all = undone(m)
  if #all == 0 then return print("Nothing to undo on " .. plan.title) end
  print(count(#all, "migration") .. " to undo on " .. plan.title .. ":")
  for _, step in ipairs(all) do print("  " .. step.version .. " " .. step.description) end
  if plan.dry then return end
  m.locked(function()
    m.prepare()
    for _, step in ipairs(undone(m)) do
      print("Applied " .. step.version .. "/revert " .. step.description .. " (" .. took(m.revert(step, step.down)) .. ")")
    end
  end)
end

function commands.info()
  local db = open()
  local all, done = state(db).applied(), {}
  for _, row in ipairs(all) do
    done[row.version] = row
    if not known(row.version) then print(row.version .. "/installed (its file is missing) " .. row.description) end
  end
  for _, step in ipairs(plan.steps) do
    local row, how = done[step.version], "installed"
    if not row then
      how = "pending"
    elseif not row.success then
      how = "ran only in part"
    elseif row.checksum ~= step.checksum then
      how = "installed (its file has changed since)"
    elseif row.from then
      how = "the first " .. count(row.from, "statement") .. " installed"
    end
    print(step.version .. "/" .. how .. " " .. step.description)
    if row and row.checksum ~= step.checksum then
      print("    ran with: " .. row.checksum)
      print("    is now:   " .. step.checksum)
    elseif not row then
      warn(step)
    end
  end
  if plan.problem and not done[plan.problemAt] then return fail(plan.problem) end
end

-- The database itself -------------------------------------------------------------------

---Do something on the server, in a database that is always there.
local function onServer(body)
  local function with(url) return run(Effect.scoped(gen(function() return body(postgres.open(url)) end))) end
  return run(gen(function() return with(plan.server) end):catchAll(function(err)
    if err.code ~= "3D000" then return Effect.fail(err) end
    return gen(function() return with(plan.otherServer) end)
  end))
end

local function quoted(name) return '"' .. name:gsub('"', '""') .. '"' end

local function exists(db)
  return #db.query("SELECT 1 FROM pg_database WHERE datname = ?", { plan.name }) > 0
end

---What texts are in that database, such as "UTF8".
local function encoding(db, name)
  local row = db.query("SELECT pg_encoding_to_char(encoding) AS name FROM pg_database WHERE datname = ?", { name })[1]
  return row and row.name
end

local function create()
  if isPostgres then
    return onServer(function(db)
      if exists(db) then
        local has = encoding(db, plan.name)
        local note = has == "UTF8" and "" or ("\n    careful: its texts are %s and not UTF8, so only a new one can hold every language well"):format(has)
        return print(plan.title .. " is there already" .. note)
      end
      -- A new database is a copy of `template1`. On a server set up without a language, that one
      -- counts bytes and not letters. Only `template0` may be copied with another encoding.
      local other = encoding(db, "template1") == "UTF8" and "" or " ENCODING 'UTF8' LC_COLLATE 'C' LC_CTYPE 'C' TEMPLATE template0"
      db.execute("CREATE DATABASE " .. quoted(plan.name) .. other)
      print("Created " .. plan.title)
    end)
  end
  local file = io.open(plan.url, "rb")
  if file then
    file:close()
    return print(plan.title .. " is there already")
  end
  run(Effect.scoped(gen(function() sqlite.open(plan.url) end)))
  print("Created " .. plan.title)
end

local function drop()
  if not plan.yes then
    io.write("Delete " .. plan.title .. " with everything in it? [y/N] ")
    io.flush()
    if not (io.read() or ""):lower():find("^%s*y") then return fail("nothing was deleted") end
  end
  if isPostgres then
    return onServer(function(db)
      if not exists(db) then return print(plan.title .. " isn't there") end
      if plan.force then
        db.query("SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE datname = ? AND pid <> pg_backend_pid()", { plan.name })
      end
      db.execute("DROP DATABASE IF EXISTS " .. quoted(plan.name))
      print("Deleted " .. plan.title)
    end)
  end
  local gone, problem = os.remove(plan.url)
  for _, suffix in ipairs({ "-wal", "-shm" }) do os.remove(plan.url .. suffix) end
  print(gone and "Deleted " .. plan.title or "can't delete it: " .. tostring(problem))
end

commands.create = create
commands.drop = drop

function commands.setup()
  create()
  commands.run()
end

function commands.reset()
  drop()
  commands.setup()
end

lang.main(function()
  local failed = false
  local work = Effect.scoped(gen(commands[plan.command])):catchAll(function(err)
    failed = true
    if err.code == "3D000" then err.message = err.message .. "; `luajoon database setup` makes it" end
    io.stdout:flush()
    io.stderr:write("error: ", (tostring(err.message):gsub("^error: ", "")), "\n")
    return Effect.void
  end)
  run(work)
  if failed then os.exit(1) end
end)
