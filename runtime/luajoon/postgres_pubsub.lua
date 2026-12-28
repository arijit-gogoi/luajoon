-- Messages for all who listen on any server with the same database, declared in lib/pubsub.d.joon.
-- They go through Postgres's NOTIFY. server/src/postgres/listen.rs hears them and puts their parts
-- together again.

local Effect = require("luajoon.effect")
local pubsub = require("luajoon.pubsub")

---The most bytes in one part. Postgres takes less than 8000, and each part begins with some numbers.
local PART = 7900

-- In one statement, so that they go out together even without a transaction.
local NOTIFY = "SELECT pg_notify('luajoon', part) FROM unnest(?::text[]) WITH ORDINALITY AS parts (part, at) ORDER BY at"

local function postgres() return Effect.run(Effect.service("luajoon.postgres/Postgres")) end

---Postgres sends the same text only once for each transaction, so every message has a number.
local first, count = math.random(1, 2 ^ 31 - 1), 0

---A text in parts: the message's number, which part it is, and of how many.
local function split(text)
  local parts, at = {}, 1
  repeat
    local stop = math.min(at + PART - 1, #text)
    -- Not inside a letter, which can have up to four bytes.
    for _ = 1, 3 do
      local after = text:byte(stop + 1)
      if not after or after < 0x80 or after > 0xBF then break end
      stop = stop - 1
    end
    parts[#parts + 1] = text:sub(at, stop)
    at = stop + 1
  until at > #text
  count = count + 1
  for i, part in ipairs(parts) do parts[i] = ("%d-%d %d %d "):format(first, count, i, #parts) .. part end
  return parts
end

---@class luajoon.PostgresTopic
local Topic = {}
Topic.__index = Topic

function Topic:publish(key, message)
  local channel = pubsub.channel(self.name, key)
  postgres().query(NOTIFY, { split(#channel .. ":" .. channel .. self.write(message)) })
end

function Topic:subscribe(key)
  local listen = postgres().listen
  if not listen then error("`subscribe` needs a `Postgres` that `open` or `Blog.postgres()` gave", 0) end
  local source = pubsub.keep(function() return pubsub.source(listen(pubsub.channel(self.name, key))) end)
  return pubsub.messages(source, self.name, self.read)
end

local postgres_pubsub = {}

---@param name string
---@param write fun(message: any): string
---@param read fun(text: string): any
function postgres_pubsub.newTopic(name, write, read)
  return setmetatable({ name = name, write = write, read = read }, Topic)
end

return postgres_pubsub
