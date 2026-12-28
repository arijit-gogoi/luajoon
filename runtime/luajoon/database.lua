-- What `database Notes from "migrations"` needs when the program runs. The compiler has
-- checked the SQL, so this only gives it to SQLite or Postgres, and brings the tables up to
-- date when it opens a database. migrations.lua does that, except for a program with a
-- schema file instead, such as `from "schema.sql"`.

local derive = require("luajoon.derive")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")
local migrations = require("luajoon.migrations")
local sqlite = require("luajoon.sqlite")

local database = {}

---Where a file notes which statements of the schema have run.
local HISTORY = "luajoon_schema"

local function fail(message)
  return Effect.run(Effect.fail({ _tag = "luajoon.sqlite/SqliteError", message = message }))
end

---The number of statements that have run on a file, which must be the first ones.
local function applied(db, name, path, statements)
  if #db.query("SELECT 1 FROM sqlite_master WHERE name = ?", { HISTORY }) == 0 then return 0 end
  local rows = db.query("SELECT sql FROM " .. HISTORY .. " ORDER BY position")
  local shared = math.min(#rows, #statements)
  for at = 1, shared do
    if rows[at].sql ~= statements[at] then
      fail(path .. " was made with another schema: statement " .. at .. " of " .. name .. " was `" .. rows[at].sql
        .. "`. Statements that have run can't change; add new ones, such as ALTER TABLE, at the end")
    end
  end
  if #rows > #statements then
    fail(path .. " was made with a newer schema of " .. name .. ", which has " .. #rows .. " statements, not "
      .. #statements)
  end
  return #rows
end

local function update(db, name, path, statements)
  if applied(db, name, path, statements) == #statements then return end
  db.transaction(function()
    db.execute("CREATE TABLE IF NOT EXISTS " .. HISTORY .. " (position INTEGER PRIMARY KEY, sql TEXT NOT NULL)")
    -- Another program may have done it meanwhile.
    for at = applied(db, name, path, statements) + 1, #statements do
      db.execute(statements[at])
      db.execute("INSERT INTO " .. HISTORY .. " VALUES (?, ?)", { at, statements[at] })
    end
  end)
end

---@param holder table where to put `open`
---@param tag string such as `notes/Notes`
---@param spec table the statements of a schema file, or `migrations`, for `postgres` or SQLite; and `tables`
function database.define(holder, tag, spec)
  local name = tag:match("[^/]*$")
  local isPostgres = spec.postgres
  local failure = isPostgres and "luajoon.postgres/PostgresError" or "luajoon.sqlite/SqliteError"
  -- Databases that are up to date. A server opens them for every request.
  local current = {}

  local function lasts(path)
    if not (host or rawget(_G, "ngx")) then return false end
    -- A program that runs once doesn't keep SQLite's connections either.
    return isPostgres or not (host and host.once) and path ~= "" and not path:find(":memory:", 1, true) and not path:find("mode=memory", 1, true)
  end

  ---See `derive.columns`.
  local function convert(rows, columns) return columns and derive.columns(rows, columns, failure) or rows end

  ---Answer a request for the pages that show and change every table; see admin.lua.
  function holder.admin(request, options)
    return require("luajoon.admin").answer(tag, Effect.use(tag), spec, request, options)
  end

  function holder.open(path, options)
    options = options or {}
    local db = (isPostgres and require("luajoon.postgres") or sqlite).open(path, options)
    if not current[path] then
      if spec.migrations then
        migrations.new(db, isPostgres, spec.migrations).update(options)
      else
        update(db, name, path, spec)
      end
      current[path] = lasts(path)
    end
    local function itself() return db end
    return {
      query = function(sql, values, columns) return convert(db.query(sql, values), columns) end,
      first = function(sql, values, columns) return convert(db.query(sql, values), columns)[1] end,
      execute = db.execute,
      transaction = db.transaction,
      unchecked = db.query,
      sqlite = not isPostgres and itself or nil,
      postgres = isPostgres and itself or nil,
    }
  end
end

return database
