# Decisions made while building

The spec leaves these open. Each can still change.

## Language

- **Statements:** a `catch` around a call can be a statement, as in
  `save(x) catch Failed => print("not saved")`. Its results are dropped.
- **Several variables:** `local a, b = f()` and `a, b = b, a` work, because
  declared Lua functions can return several values. LuaJoon functions return at
  most one.
- **Extra results are cut off.** A declared function with several results gives
  only the first wherever one value is wanted. So
  `table.insert(xs, s:gsub("a", "b"))` inserts a string, where plain Lua would
  pass a third argument.
- **`as` binds tightly:** `x as number + 1` is `(x as number) + 1`.
- **Order of definitions:** functions can call functions defined further down.
  Variables, and code outside functions, only see what is above them.
- **`for` loops** go over `ipairs(...)`, `pairs(...)`, or a declared function
  that returns an iterator, such as `s:gmatch(...)`.
- **Map entries** can be set to nil, which removes them. List entries can't.
- **Comparing with `==`** is an error when the two types have no value in common.
- **Ternaries:** `a and b or c` has the type of `b` or `c`, not of `a`.

## Modules and declarations

- `import ... from "db.users"` reads `db/users.joon`, or `db/users.d.joon`,
  relative to the entry file. Only functions and variables need `export`; types,
  errors and services can always be imported.
- Modules can't import each other in a cycle, because Lua's `require` can't
  either.
- `lib/lua.d.joon` lists the parts of Lua's standard library that programs can
  use. It leaves out what differs between the two targets, such as `unpack`.
- `build` writes the runtime next to the program, so the output runs as it is.

## Resources and concurrency

- `luajoon.std` has `all`, `forEach`, `scoped` and `acquireRelease`.
- **Limits:** in LuaJoon programs, `all(tasks)` and `forEach(xs, f)` run
  everything at once unless given a limit. The runtime's own `Effect.all` and
  `Effect.forEach` run one at a time by default, as in Effect TS.
- **`Scope` is a service**, so the compiler reports a resource acquired outside
  `scoped`. Programs can't provide it themselves.
- **`release` can't fail.** It can use services, and gets the ones that were
  provided when the resource was acquired.

- **`start(body)`** runs `body` next to its caller and returns a function that
  waits for the result. The errors are in that function's type, so they show up
  where the program waits. It needs `Scope`, so a task never outlives its scope:
  the end of the scope stops it. There is no task type, since records can't have
  error parameters.
- A task that fails before anything waits for it stays silent until then, as a
  fiber in Effect does. Waiting for a task that was stopped stops the waiter too.
- **`retry(times, body, delay)`** runs `body` at most `times + 1` times.

## Errors that aren't known by name

- `catch _ err` also works where the errors include a parameter such as `fails e`,
  which the spec rejects (effect rule 7). `err` then has the type `e`, or
  `Busy | e` with other errors. It can be passed on or given to `fail`, but has
  no fields.
- `e` can be written as a type, as in `again: fn(e): boolean`. The errors are
  still worked out from what the callbacks can fail with, never from such a type.

## Real I/O

- Programs run on libuv when the `luv` module is installed, and in plain Lua
  otherwise.
- With luv, Ctrl+C interrupts `main` and waits for its cleanup, then exits with
  status 130. A second Ctrl+C stops at once.
- `args` in `luajoon.std` gives the command line's arguments, without the
  script's name. `main` itself still takes no parameters.
- `luajoon.fs` has `readFile`, `writeFile` and `appendFile`. For anything else,
  `async` in `luajoon.std` turns a callback into an ordinary call.
- Fiber references are for plain Lua code. LuaJoon has no way to use them yet.

## Layers

A layer is a recipe for building services. The spec doesn't have them.

```
local database = layer Db => openDb()          -- layer Db fails Refused requires Config
local storage: layer Db fails Refused = layer { database, config }

provide database, config, Clock = fakeClock in
  ...
end
```

- **`layer S => expr`** runs `expr` each time the layer is built, not before. Its
  errors and services are worked out, like those of a short function.
- **Resources:** `expr` can use `Scope`. What it acquires is released when the
  `provide` ends, last first.
- **`provide` takes a list** of layers and `Service = value` entries. Each layer
  gets what it needs from the others, in any order, and the compiler sorts them.
  What none of them provides must come from outside. Effect has `provide`,
  `provideMerge` and `mergeAll` for this, which leave the order to the programmer.
- **`layer { a, b }`** wires layers in the same way and gives one layer.
- Two entries that provide the same service, and layers that need each other, are
  compile errors.
- **Hiding:** a layer fits a type that lists fewer services. The others are
  still built, but aren't provided.
- A layer that needs the service it provides gets it from outside. This is how
  one `Log` can add to another.
- `Service = value` entries are evaluated before any layer is built, so they
  can't use the services of the same `provide`.
- A layer that appears twice in one `provide`, inside other layers, is built once.
  A layer is the same when it is the same value: calling a function that returns
  `layer S => ...` twice gives two. Each `provide` builds its layers anew.
- Layers are built one after another, where Effect builds them at the same time.
- `layer` is a keyword only before a service or `{`, and as the start of a type.

## OpenResty

- **`main` runs once for each request**, through `content_by_lua_file`. This way
  the usual check of `main` covers a web app: every error has an answer, and
  every service is provided. `serve(handler)` reads the request, calls the
  handler and writes the response.
- Layers are built for each request too. What must last longer goes in a shared
  dictionary, in a module-level variable (one for each nginx worker), or in a
  cosocket's connection pool.
- Each request has a scheduler of its own. It runs fibers on the request's Lua
  thread and waits on an `ngx.semaphore` when none can go on, so other requests
  are served meanwhile.
- **`blocking(f)`** runs `f` on an nginx thread of its own. Without it, code that
  waits, such as a `resty.redis` call, still works and lets other requests go on,
  but holds up the other fibers of its own request.
- A bug in a request is logged and answered with status 500. With
  `lua_check_client_abort on`, a client that leaves interrupts `main`, and
  cleanup runs.
- `ngx.exit` and `ngx.redirect` end the request without any cleanup. Return a
  response instead.
- `print` writes to nginx's error log.
- **Limits:** a header can be sent only once, so there can be one `Set-Cookie`.
  Responses can't be streamed. `luajoon.fs` holds up the whole worker, because
  nginx has no other way to read files from Lua. Only the content phase works.

## Clients

`luajoon.http` and `luajoon.redis` work only inside OpenResty, on its sockets.
They are written here because OpenResty has no HTTP client of its own.

- They run on `blocking`, so other fibers go on. An interrupt or a `timeout`
  drops the connection. Others go back to nginx's pool, which requests share.
- **`fetch` is a function and not a service.** An app usually has its own service
  for what it asks of others, such as `Web` in the links example.
- An answer with any status is a success. Redirects aren't followed.
- A request is sent again only if a kept connection turns out closed, and only
  for methods that may be repeated. Redis commands are never sent again.
- Certificates are always checked. nginx.conf must name the trusted ones
  (`lua_ssl_trusted_certificate`), and usually needs `lua_ssl_verify_depth 5`.
- nginx looks up names only through its `resolver`, not in /etc/hosts. `localhost`
  is an exception made here.
- **`Redis` is a service.** Commands without a function of their own go through
  `call`. Every call may use another connection, so a transaction is one
  `pipeline` from `MULTI` to `EXEC`. After a command such as `SELECT` or
  `SUBSCRIBE`, the connection is closed instead of kept.
- **Limits:** no HTTP/2, no compression, and answers of any size are read into
  memory. Redis can't push messages, as with `SUBSCRIBE`.

## Shared dictionaries

- `luajoon.shared` wraps nginx's `lua_shared_dict`. An app can have several, so a
  dictionary is a value and not a service.
- Values are text, and counters are numbers that `get` gives as text.
- When a dictionary is full, `set` drops what was used least recently, as nginx
  does. `SharedFull` means that this wasn't enough. Queues never make room.
- A missing dictionary, or using a queue as a text, is a bug and so a defect.
- **`receive`** looks at the queue again after 1 ms, then less and less often, up
  to every 50 ms, because nginx can't wake one worker from another. Each value
  reaches one receiver; there is no way to reach all workers at once.

## SQLite

- It calls the C library through LuaJIT's FFI, so nothing has to be compiled.
  Plain Lua 5.4 would need a C module, and there `open` fails with `SqliteError`.
  This is the only part of the runtime that doesn't run on both.
- **Threads:** in nginx, statements run on the threads of `thread_pool luajoon`,
  through `ngx.run_worker_thread`. An interrupt or a `timeout` stops a statement
  that is running. Without the pool, a statement holds up the whole worker, and a
  warning in the log says so. A small query costs about 30% more on a thread.
- Outside nginx, a statement holds up the whole program until it is done.
- Waiting for another connection's transaction never holds up anything else.
- Each connection runs one statement at a time. Fibers of the same request share
  a connection, so their queries take turns; those of other requests don't.
- Prepared statements are kept only when there are no threads, because a thread
  can't hand them to the next.
- After 5 seconds of waiting for a lock, a statement fails with "database is
  locked".
- `open` turns on foreign keys and the write-ahead log, which adds two files next
  to the database. nginx's worker, often a user of its own, must be allowed to
  write to that directory.
- **Transactions belong to fibers.** Those started inside take part, and others
  with the same connection wait. Inside another, a transaction is a savepoint.
  `BEGIN` written by hand would let other fibers in.
- A row is a map, since the compiler doesn't read SQL. Whole numbers above 2^53
  lose their last digits.
- An nginx worker keeps up to 8 unused connections to each file.

## JSON

- `decode` gives `unknown`. `asString`, `asMap` and the others check a value when
  the program runs, unlike `as`.
- An empty table is written as `[]`, because Lua can't tell an empty list from an
  empty map and the types are gone by then.
- `null` in an object is left out. In a list it keeps its place, and every `as...`
  function gives nil for it.
- It is written in Lua instead of using `cjson`, so that results are the same
  everywhere.

## Derive

```
record Note derives Json, Row { id: number, title: string, about: string? }

Note.fromJson(text)      -- fails JsonError; `listFromJson` reads a list of them
Note.toJson(note)
Note.fromRow(row)        -- fails SqliteError; takes 1 and 0 for a boolean
```

- The compiler checks that every field can be converted. A record inside must
  derive `Json` as well.
- Reading checks everything and says what is wrong and where, as in
  "`next.tags.a` must be a number, but is a string". Fields that the record
  doesn't have are ignored, and an optional one may be missing or null.
- `toJson` knows the types, so an empty map is written as `{}`.
- The compiler emits a description of the fields, and `derive.lua` does the work.
  This keeps the output small. The record's name becomes a value that exists at
  runtime, and importing it imports that value.
- Records with type parameters can't derive anything.

## Language server

- Every change checks the open files again from scratch. The largest example takes
  about 30 ms in a debug build, so there is no incremental checking.
- An open file is checked as if it were the program's entry point. Its imports
  are looked up from the nearest directory where all of them exist.
- While a file has a syntax error, only that error is shown and hover is empty.
  Completion still works, by filling in what is missing around the cursor.
- JSON and the protocol are written by hand, to stay free of dependencies.

## Lua output

- A `catch _` handler is passed to `rt.catch` under the key `_`.
- A handler that doesn't name its error gets a parameter `e`, as in the spec,
  unless it uses a variable called `e` of its own.
- Functions used before their definition are declared on the first line.

## Known gaps

- A variable defined by calling a function can run code that uses a function
  defined further down, which is still nil then. The compiler doesn't notice.
- On Lua 5.4, `4 / 2` prints as `2.0`, and on LuaJIT as `2`. There is one
  `number` type, so the compiler can't tell them apart.
- Without luv, `sleep` and `timeout` keep the CPU busy while they wait, because
  plain Lua can't sleep, and reading a file holds up other fibers.
- Only locals are narrowed, so `e.name and f(e.name)` needs a copy or a helper.
- There are no string literal types. A status such as "ok" is a plain `string`.
- Something started in an outer scope can outlive a `provide` it was started in,
  and use a service whose layer has already been released.
- The parser stops at the first syntax error in each file.
