-- What `database Notes from "schema.sql"` needs when the program runs. The
-- compiler has checked the SQL, so this only gives it to SQLite, and brings a
-- file's tables up to date when it opens it.

local derive = require("luajoon.derive")
local Effect = require("luajoon.effect")
local host = require("luajoon.host")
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

---See `derive.columns`.
local function convert(rows, columns) return columns and derive.columns(rows, columns) or rows end

---@param holder table where to put `open`
---@param tag string such as `notes/Notes`
---@param statements string[]
function database.define(holder, tag, statements)
  local name = tag:match("[^/]*$")
  -- Files that are up to date. An nginx worker opens them for every request.
  local current = {}

  function holder.open(path)
    local db = sqlite.open(path)
    if not current[path] then
      update(db, name, path, statements)
      current[path] = (host or rawget(_G, "ngx")) and path ~= "" and not path:find(":memory:", 1, true) and not path:find("mode=memory", 1, true)
    end
    return {
      query = function(sql, values, columns) return convert(db.query(sql, values), columns) end,
      first = function(sql, values, columns) return convert(db.query(sql, values), columns)[1] end,
      execute = db.execute,
      transaction = db.transaction,
      unchecked = db.query,
      sqlite = function() return db end,
    }
  end
end

return database
