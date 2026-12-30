# Decisions made while building

Why the language is as [SPEC.md](SPEC.md) describes it, and details that it leaves out. Each can still change.

## Language

- **Extra results are cut off.** A function with several results gives
  only the first wherever one value is wanted. So
  `table.insert(xs, s:gsub("a", "b"))` inserts a string, where plain Lua would
  pass a third argument.
- **`needs` isn't reserved.** It is a common word for a variable, so it only has its meaning in a
  signature, before the name of a service. At the end of a signature's line it counts too, so that the
  error says that a service is missing.
- **`as` binds tightly:** `x as number + 1` is `(x as number) + 1`.
- **Order of definitions:** functions can call functions defined further down.
  Variables, and code outside functions, only see what is above them.
- **`for` loops** go over a list, `ipairs(...)`, `pairs(...)`, or a function that gives nil at
  the end. `for x in xs` gives the items, as in most languages. A map needs `pairs`, since it
  isn't clear whether one variable is the key or the value.
- **Map entries** can be set to nil, which removes them. List entries can't.
- **Comparing with `==`** is an error when the two types have no value in common.
- **Ternaries:** `a and b or c` has the type of `b` or `c`, not of `a`.

- **Compound assignment:** `x += 1`, and the same with `-`, `*`, `/`, `%`, `^` and `..`, is
  a statement. `f().x += 1` is an error, because it would call `f` twice. There is no `++`.
- **`continue`** becomes a `goto`, with the body in a block of its own. In a `repeat`,
  `until` can't use a variable of a body that has a `continue`, which may have skipped
  it. Like `break`, it can't leave a `provide`.
- **Text with values:** `` `Hi {name}` `` takes strings and numbers only, so that nothing
  is printed as `table: 0x...`. It can span lines. `\{` is a brace, and `${` is reported.

## Functions with several results, defaults and any number of arguments

- `fn divide(a: number, b: number): (number, number)` ends with `return x, y`. Without a
  written signature, a `return` with commas gives as many results, but `return f()` gives
  only the first of `f`, so that a function doesn't get more results by accident.
- A function with more results than a function type asks for doesn't fit it. The extra
  ones would show up where Lua takes every result, as in `table.insert(xs, f())`.
- `provide`, `?` and `expect` pass several results on. A `match` names them, as in
  `Ok a, b => ...`, but gives only one value itself.
- `n: number = 1` can be left out by callers, or be nil; inside it is a `number`. The
  default is worked out at each call, and may use the parameters before it.
- `...parts: string` is a list inside the function, made at each call. It can't hold nil,
  because a list with gaps has no length.
- `f(...list)` works only as the last argument and only where `f` takes any number, so
  the compiler can still count the others.

## Lists and iterators

- `xs:map(f)` is a method, so a chain reads from top to bottom, and `map` and `find` stay free
  as names. A list has no metatable: the compiler writes `rt.list.map(xs, f)`.
- `lib/lists.d.joon` declares the methods as functions. What a type can't say, such as that
  `map` can't give nil, is in `src/check/lists.rs`.
- **An iterator has no type of its own.** It is `fn(): T?`, which `gmatch` and `each` of
  collections already gave. So every one of them has the methods, and its errors and services
  are where those of any function are. A function without the `?` in its result has none of
  the methods, because `getPosts:map(f)` is most likely a forgotten `()`.
- **Lists have the methods too,** unlike in Rust, because most lists are short and `:iter()` and
  `:toList()` would be all over the code.
- `sortBy` and `groupBy` on an iterator need all of it before they can give anything, so they
  go through it at once and give a list and a map. The `?` goes there.
- There is no `each`: a `for` loop does that. `map` with a function that gives nothing is an error.
- `sortBy` calls `key` once for each item, and sorts with a merge in Lua. `table.sort` isn't
  stable, and calls back from C, where a callback can't wait or fail.
- A `for` loop can't go over an iterator that can fail, as there is no place for a `?`.
- **Chains become one loop** (fusion), in `src/emit/fuse.rs`. LuaJIT can't compile code that
  makes functions, so a chain cost 2 to 12 times as much as a loop. On short and long lists it is
  now about as fast. Only a chain that is written in one place is joined, without looking into
  functions or variables.
- Several steps on a list are joined only if each callback is written there and does nothing that
  can be noticed. `map(load)` on a list still ends before the next step begins.
- `sortBy` and `groupBy` end what is joined. In the middle of an expression, a loop needs a function
  around it, so a single step stays a call there.

## Fields and lists that stay as they are

- `read id: number` is set when the record is made. TypeScript has the same as `readonly`.
  `read` is still a name elsewhere, also of a field.
- A check on such a field of a record lasts through calls and in nested functions. In an
  interface, `read` only says that it can't be changed from there, so the check ends.
- `read T[]` and `read {[K]: V}` are types of lists and maps that can't be changed through
  this name. Any `T[]` fits, and a `Page[]` fits `read Link[]`, because nothing can add a
  `Video` to it. Nothing is copied or frozen when the program runs.

## Methods

- `fn User:greet()` is a function at the top level of the module that declares `User`,
  with the record as `self`. Elsewhere it is an error, so that a method never depends on
  which modules are loaded. `fn User.new()` is one without `self`.
- Records stay plain tables, without a metatable. `user:greet(a)` becomes
  `User.greet(user, a)`, so records from JSON, SQL and Lua have their methods.
- Signatures are written out, because another module can call every method.
- A method can't have the name of a field. `User.greet` as a value takes the record first.
- Cases joined with `|` have the methods that all of them have with the same parameters. The
  program looks at the field that tells them apart to find the right one.
- `fn Box<T>:map<U>(f: fn(T): U): Box<U>` names the type parameters of the record first.
- An `extern module` declares methods inside the record, as `fn has(value: T): boolean`.
  Lua finds those itself, by a metatable or a field. Such a record can't be made from a
  table. A field such as `has: fn(self: Set<T>, value: T): boolean` still works too.

## Opaque records

- **`opaque record`, as in Gleam**, but other modules can read the fields. What matters is who
  can make one. Reading does no harm, and in Gleam it takes a function for each field.
- **Not private fields, as in Rust.** They have the same effect only as long as nobody opens the
  last one to read it, and a record without fields would need one just for that.
- The compiler refuses it everywhere that another module could make one: a table, a copy, `as`,
  rows and derives. `as` also looks inside other records, and refuses one that derives `Text`,
  because it takes a table with the right fields.
- **It can derive only `Text`.** `fromJson`, `fromRow` and `fromForm` would be functions that anyone
  can call. `fromText` is written by the module itself. `toJson` alone would be safe, but `json` of
  `luajoon.server` writes one already.
- Lists and maps in its fields are `read` for others, all the way in, or `table.insert(trip.stops, x)`
  would change it. A plain record in a field isn't, as with `read` fields.
- An interface can't take its fields as ones to assign, not even in its own module, because
  whoever gets the interface doesn't see what is behind it.
- The running program knows nothing of this. Lua behind a `.d.joon` file, and the function of
  an own derive, get values as `unknown` and are trusted: `make` takes any table with the fields
  of an opaque record.
- Enums and newtypes can't be opaque. A field of an opaque record can hold either.

## Interfaces

- `interface Named { read name: string, fn show(): string }` is met by every record, or
  enum, that has all of it. Nothing has to be declared, as in TypeScript and Go.
- A field without `read` can be assigned, so the record's must have exactly the same type
  and not be `read`.
- Where a record becomes an interface with methods, it gets a metatable that finds them.
  This happens to the value itself, so it is still the same table, and `==` works.
- That can't happen to what is inside another value, so a `User[]` isn't a `Named[]`, and
  a function that returns a `User` doesn't fit one that returns a `Named` with methods.
- `|` can't join interfaces, `match` can't take one apart, and it derives nothing.

## Operators of records

- `fn Vec:__add(other: Vec): Vec` makes `a + b` work. The names are Lua's. The compiler
  picks the function, so an operator can fail or use a service like any call.
- The left side decides, so there is no `2 * v`. `a > b` is `b < a`.
- Without `__eq`, `==` compares tables, as in Lua. With it, nil is equal only to nil.
- There is no `__index`, `__call` or `__tostring`: a method says more.
- If any record has operators, a check on a field ends at each operator on a record.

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
- **A service and an `extern module` write `fn find(id: string): User?`**, not
  `find: fn(id: string): User?`. So a signature looks the same where it is asked for and
  where it is written, and a search for `fn find` leads to both. `fn(...)` without a name is
  only for types, as in `f: fn(T): U`.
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

## Channels

`luajoon.channels` has a typed pipe between fibers, like Go's channels and Effect's `Queue`.

- **It is a type of the library.** `send`, `receive` and `each` are ordinary calls that wait, so neither a keyword nor
  Go's `<-` is needed. `each()` is an iterator, as in `luajoon.collections`, so loops and `map` work.
- **Every channel has a size.** Without one, a sender that is faster than its receivers fills the memory, and only once
  there is much to do. Effect and Go's libraries offer it; whoever wants it here can write a large number and
  sees it. 0, where a sender waits until its value is taken, is refused until a program needs it.
- **To send into a closed channel fails with `Closed`.** Effect's `offer` gives false, which is easily overlooked, and the
  value would be lost in silence. Go panics, but with several senders one can't always know.
- **`close` lets what is inside be received.** Whoever waits to send fails, since nothing says when there would be room.
- **A side that fails doesn't close the channel.** The runtime can't tell whether another fiber will go on with it, as after
  a `timeout` around a loop. `all` already does what is right: it stops the other side, and the error is the real one and
  not `Closed`. So the documentation shows channels with `all`, and not with `start`, where a failure is silent.
- **It needs no `Scope`**, because it holds nothing that has to be released. Whoever waits is stopped by the scope or the
  `all` of its own fiber.
- **Being interrupted loses no value.** Who waits to receive is only woken, and takes the value when it runs. If it is stopped
  before that, the next one is woken. So who has waited longest usually gets the next value, but one that
  asks just then can be faster.
- **`timeout` gives the result if there is one**, also if time is up at the same moment. Before, a value that was taken in the
  same turn was lost. That also goes for whatever else takes something.
- **One request, one channel.** In a server, two requests are only sometimes in the same Lua, and background work never is with
  one. A channel at the top of a module would work in a test and then not, so its first user decides who can use it, and
  any other request gets a defect that names what to use.
- Over a channel, a loop that asks a database is no warning (see below), as its values aren't there at once.
- **Actors** can come with the first game or chat, so that a real program shapes them.

## One question for many

`batched(ask)` in `luajoon.std` gives a function that asks for one key, while `ask` gets all the keys at once.

- **From Effect's `RequestResolver`**, but only the grouping. Effect has a type for each request, a
  resolver and a cache. Here a function goes in and a function comes out, as with `start`, so errors and
  services show in its type and nothing new has to be learned. It is no syntax, since unlike for `cached`
  there is nothing that the compiler would check.
- **A group starts when nobody new has come for a turn.** There is no time to wait, so asking alone costs almost nothing.
  Two turns in a row are looked at, because some take a step more before they ask.
- **Only the same request and the same services share a group.** Services are compared one by one, so a transaction,
  which is one of the values that belong to a fiber, keeps its questions apart. The step of a trace is left out
  of this, or tracing would change how many questions there are. The question itself runs in the step
  of who asked first.
- **Nothing is kept**, not even for the rest of the request, which Facebook's DataLoader does. After a change, a
  kept answer would be wrong, and one would have to remember to clear it. For what may be old there is `newCache`.
- **At most 1000 keys**, and what is more goes into another group, which runs at the same time.
- **Whoever stops waiting leaves the others alone.** When the last one goes, the question is interrupted, and that
  waits for its cleanup, as everywhere.
- **Keys are texts, numbers or booleans.** Two equal dates are two tables, so the answer of one would never be found with the other.
  That is a defect, since the types can't say it.
- **A loop that asks one by one is a warning**, since nothing else tells: the program works, only slowly. What
  matters is found through functions, services and other modules, and `src/loops.rs` does it once the whole
  program is checked, so only `check` and `build` show it.
  - It counts for `for`, and for the methods that go over a whole list, such as `map`, if the question has
    something in it that differs each time. Without that, as when waiting for a change, one question
    can't stand for the others.
  - Changes to the database don't count, nor does a function that also makes some: `batched` is for questions, and
    many rows are usually inserted one by one in a transaction.
  - A loop with `break` or `return`, and `find`, `any` and `all`, may stop early on purpose. A list that is written
    out, or numbers such as `1, 3`, never get many. `while` and `repeat` often need the last answer for the next question.
  - A function that `batched` made always counts, whatever it asks, since grouping is all it is for.
  - `forEach` without `batched` doesn't count. It asks as often, but at once.
  - `for post in oneByOne(posts) do` turns it off. A comment for that would be code that doesn't look like it, so it is an
    ordinary function that gives back what it gets. New syntax would be much for something this rare. It says so where
    the loop is, and works for lists, iterators and numbers.
- **SQLite takes a list** only in `IN (SELECT value FROM json_each(?))`, its usual way to do this. The
  compiler knows just this form, and the runtime writes the list as JSON.

## Schedules

`luajoon.schedule` has what Effect calls a Schedule. `retry` in `luajoon.std` stays for the
simple case.

- **A schedule keeps no state.** It is a function from how often, how long and what time it
  is to the next wait. So `luajoon.jobs` can apply one across restarts.
- Effect combines schedules with each other (`both`, `either`). Here methods add a limit,
  since that is what programs do with it: `growing(500):capped(30000):within(300000)`.
- **`every` keeps its pace** and leaves out what a slow run misses, as Effect's `fixed`.
  `pause` counts from the end of the last run, as `spaced`.
- **`runOn` waits first.** To begin at once, call the function before.
- `cron` has the five parts of Unix, and its rule that a day of the month and a weekday, if both are
  given, are alternatives. A mistake is a defect, as for `date`.
- **When clocks change:** a time that is skipped counts as much later, and one that comes
  twice counts once. Only with `*` as the hour does it follow real time, so that "every
  ten minutes" stays that.
- `capped` and `jittered` can't be used on times of day, which they would move.
- Waiting for a time of day looks at the clock every minute, because it can be set.

## A clock for tests

`luajoon.test_clock` is what Effect calls `TestClock`.

- **It jumps by itself when everything waits.** Effect's stands still until the test moves it, so a
  test that just calls something that waits hangs. Here that works, as with Tokio's paused time,
  and `advance` is for looking at what happens on the way.
- **`advance` is a `sleep` that comes last** of all that is due at its moment, also of what
  only becomes due meanwhile. Otherwise it would depend on who began to wait first
  whether something due after exactly an hour has happened after `advance(3600000)`.
- **It waits for real work.** The clock counts what the server or nginx is doing, and asks libuv whether
  anything but our own timers is open. Tokio's paused time jumps during a query, so that a
  time limit around it ends at once.
- A subscription to messages isn't such work, since a message may never come. Those of
  `luajoon.pubsub` stay in this Lua under a test clock, so they are never late. One from Postgres can come
  after the clock has jumped.
- A callback that the server's Lua waits for with `async` isn't counted, since only another fiber can call it there.
- **`TestClock` is a service**, like `Scope`, so the compiler refuses `advance` in code that
  runs in real time.
- **It is a scheduler between the fiber and the real one**, `test_clock.lua`. Tasks still run on the real one, so
  everything works as it does otherwise. `clock.running` is the test clock whose
  code runs now, for what asks for the time without a scheduler.
- It starts at the real time, so that `CURRENT_TIMESTAMP` in a database is near it. A test that prints
  times gives a `start`.
- A second clock in the same program goes on where the first ended, for caches and limits
  that both use. `now()` begins anew.
- What outlives the clock, in a scope around it, goes on in real time.
- Under a test clock, limits and semaphores count in this Lua and not in the server, which goes by real time.
  Jobs in Postgres use the test's time and not Postgres's.
- `work` still looks for jobs once a second, so an hour is 3600 queries. With SQLite that takes
  about 50 ms.

## Lasting jobs

`luajoon.jobs` is small on purpose, where Effect has a whole workflow engine: a job is one
function call, kept until it succeeded.

- **SQLite, in the app's own file if wanted.** Then a job can be added in the transaction that makes
  it necessary, and there is never one without the other. That is why every checked
  database has `sqlite()`. The tables `luajoon_jobs` and `luajoon_schedules` are made when
  they are first needed.
- **At least once.** Exactly once isn't possible for something outside the database. A
  job that is taken gets a lease of 30 seconds, which is renewed while it runs. After a
  kill, the job comes back when that ends. A server that is stopped normally gives its jobs back at once.
- An attempt cut short by stopping the server doesn't count. One that ended with the program being
  killed does, so that a job that brings the server down stops doing so.
- A job that holds up its Lua for longer than the lease can be taken by another server.
- **The type of a job is a record or an enum that derives `Json`**, so one `match` handles all kinds
  and the compiler notices a forgotten one. Text that can't be read, such as from an
  older version, fails at once and is kept.
- **Regular jobs** have their next time in the file. So one is added once, however many
  servers there are, and what was missed is made up for once. Changing the schedule starts
  its times anew. It adds no second job while the last one isn't done.
- `work` looks for jobs once a second. That is a query on an index, and left out of traces.
- It never fails: a problem with the database is logged, and it goes on.
- **Postgres has a module of its own**, `luajoon.postgres_jobs`, with the same names. So the compiler
  knows which service and which error a program needs, and programs with SQLite stay as they are.
  `job_queue.lua` has the rules for both.
- In Postgres, a job is taken with `FOR UPDATE SKIP LOCKED`, so that many servers never wait for each
  other. The time is that of Postgres's clock, measured once a minute, since those of several
  computers can differ by more than a lease.
- The tables there are made on another connection, not in the transaction that needs them first,
  which could be undone.
- Jobs don't move from SQLite to Postgres by themselves. Let the old program finish them first.

## Calls that can fail

- **`?`, `match` and `expect` replaced `catch`**, on 2026-12-26. With `catch`, a call that could
  fail looked like any other, and only the signature showed that a function could be left there.
  Ari asked for the way that Rust does it, and didn't want `try` before the call, as in Zig.
- **Errors stay in `fails`** and don't become a `Result` value. So `f(): User fails NotFound`
  still gives a `User`, an error can't be kept in a variable by accident, and callbacks pass
  their errors through `fails e`.
- **A call without any of the three is an error**, also when its value isn't used, and even if the
  signature lists what it can fail with. The report names the call, and what the signature would
  still need. It is reported once, not again for each caller.
- **`?` passes on all errors** of a call. Rust converts them; here a union of names is enough.
- **`match` needs every error**, or `_`. Passing on those without a case would hide them, which
  is what `?` is there to show. `_` never takes `Ok`, and `Ok` can't be left out, so that a value
  isn't lost unseen.
- **`match f()` looks at the errors** if `f` can fail, and at the value if it can't. Cases for the
  value of a call that can fail are reported, with the `?` that is missing.
- **`Ok` and `expect` aren't reserved.** `Ok` has a capital letter, as in Rust and like the
  errors beside it. It means this only as a case of such a `match`. A record can be called `Ok`,
  and a `match` on a value then finds that record; an error can't, since no case could name it.
- **`?` has to touch the call**, so that `a ? b : c` still gets its own message. After `as` it is
  part of the type, as in `x as number?`, so an `as` that passes its error on needs parentheses.
- **`expect` takes a text that is written there**, not any expression, so that the report is
  always about this place. The message is the text and the error's `message`, or all of the error
  if it has none. The traceback points to the `expect`.
- **`provide database? in`:** a layer runs where it is provided, and not where it is written, so
  that is where its errors show.
- **`for` can't go over a function that fails**, since no place in the loop shows that each step
  can leave the function.
- `luajoon impact` treats a call without a `?` as if it had one, when it tries out a new error.

## Errors that aren't known by name

- `_ err` also works where the errors include a parameter such as `fails e`. `err` then has the type `e`, or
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

A layer is a recipe for building services.

```
local database = layer Db => openDb()          -- layer Db fails Refused needs Config
local storage: layer Db fails Refused = layer { database, config }

provide database, config, fakeClock: Clock in
  ...
end
```

- **`layer S => expr`** runs `expr` each time the layer is built, not before. Its
  errors and services are worked out, like those of a short function.
- **Resources:** `expr` can use `Scope`. What it acquires is released when the
  `provide` ends, last first.
- **`provide` takes a list** of layers and `value: Service` entries. Each layer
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
- **`value: Service`** is written like `local printer: Mailer`. `Mailer = printer`
  looked like an assignment, `as` already checks a value, and `|`, `[]` and `<>` have
  other meanings in types. A `:` with a name and `(` after it is still a method call.
- `value: Service` entries are evaluated before any layer is built, so they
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
  dictionary, in a variable of an imported module (one for each nginx worker; those of
  the program's first file start anew with each request), or in a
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
  `luajoon.fs` holds up the whole worker, because
  nginx has no other way to read files from Lua. Only the content phase works.
- **GitHub doesn't run the tests in OpenResty**, as Ari asked: `luajoon serve` is the main
  server. They stay in `tests/openresty.rs`, for whoever changes something that runs there.

## The server of `luajoon serve`

`server/` is a package of its own, which gets compiled Lua and doesn't know the compiler.
It is the main server, since one bad request there doesn't harm the others. OpenResty stays
as the fallback: every program must run on both.

- **The same programs run on both.** `main` runs once for each request, both have
  `luajoon.server`, and the results and problems are nginx's. `tests/serve.rs` runs the
  programs of `tests/openresty.rs`.
- **Rust does the waiting.** A thread with a Lua runs the fibers of many requests.
  Whatever takes time (timers, sockets, SQLite, passwords) runs elsewhere, and its end is an
  event for that thread. Lua gets a number for each, and `scheduler/server.lua` knows which
  fiber goes on with it. So nothing in Rust waits inside a call from Lua.
- Requests take turns: only what is queued runs before the next events. A fiber that
  computes for long holds up the others of its Lua, as in nginx.
- **One Lua for each processor core**, or as many as `--threads` says. A request stays with
  the Lua that got it: one that has nothing to do at that moment, and of those the one with
  the fewest open requests. So a long computation doesn't get more requests while another
  core is free.
- The Luas can't see each other's variables, like nginx's workers. What all must agree on
  belongs in `luajoon.shared`, whose calls are each done as a whole, but not several
  together. `add` can be used as a lock, as `examples/poll` does.
- Rust and Lua use mimalloc instead of glibc's `malloc`. A page is mostly small texts and
  tables, and it costs about 13 MB more memory.
- `receive` of a dictionary waits in Rust, which wakes every receiver of that queue. One
  gets the value and the others wait again, so none is lost with a receiver that gave up.
- **LuaJIT, in the compiler too**, because one program can hold only one Lua, and because
  SQLite and passwords use its FFI. Before, the compiler had Lua 5.4.
- **Rama** is used only in `server/src/web.rs`, so that it can be replaced. It ends
  connections that send their headers too slowly or do nothing.
- `luajoon.host` is false everywhere else, and there a module with what Rust offers. Runtime
  modules ask it first, and then for `ngx`.
- SQLite and passwords have 8 threads, each with a Lua of its own. Nothing has to be set up.
- **Short reads from SQLite run in the Lua that asks**, since going to a thread and back takes
  longer than most of them. SQLite stops one after half a millisecond, and it starts again on a
  thread. The next one like it goes there at once, and only now and then is it tried in the Lua
  again. Only statements that begin with `SELECT` do this. Writes wait for the disk, so they
  always go to a thread, but with the statement that the Lua has prepared.
- What every request needs from Rust is in `direct.rs`, written against Lua's C API. mlua's
  conversions took longer than the work itself.
- A dictionary of `luajoon.shared` comes into being when it is first used, with 10 MB.
  They are in Rust, where all Luas reach them. So are unused connections to other servers,
  which any Lua can go on with; nginx keeps them for each worker.
- `fetch` looks up names the way other programs do, and trusts the computer's certificates
  (or those in `SSL_CERT_FILE`).
- `print` and the log go to stderr, one whole message at a time.
- After Ctrl+C, requests have 3 seconds to end. Then what is left is interrupted, and
  its cleanup runs.
- **A Lua that is stuck is replaced.** Nothing can stop an endless loop from outside: LuaJIT's
  hooks don't run in machine code, nor in C such as `string.find`. After 5 seconds in which
  a Lua does the same thing, a new one takes its place and gets the requests that hadn't
  begun, and the log says which request it was. The old Lua goes on with those it had, so
  that what is only slow still gets its answer. An endless loop keeps a core busy until
  the server ends. The variables of modules start anew in the new Lua.
- **Background work** (`serveAndRun`) has a Lua of its own, which gets no requests, so it
  runs once and holds up no visitor. It runs `main` without a request, and `serveAndRun`
  then runs the background function. So the services are provided in one place for both.
  Only a program that mentions `serveAndRun` has this Lua.
  After a crash it starts again, after 1 second and then up to a minute. When it's stuck
  the log says so, but nothing takes its place, since both could do the same work.
  nginx allows threads only while it answers requests, so SQLite would hold up a worker. It
  therefore doesn't run background work, and logs that.
- **Each Lua can hold 512 MB**, or what `--memory` says. A program that needs more gets an
  error in the request that asked for it, where otherwise the system would stop the whole
  server. Lua collects its garbage late, so a program can count on about half of that.
  mlua makes values more slowly when there is a limit, so requests are made without it.
- **Requests that other servers could read differently are refused:** an address with a broken
  `%`, no or a broken `Host`, and an encoding of the body other than `chunked`. `TRACE` and
  `CONNECT` are refused too. nginx refuses the same.
- **Limits:** a request's body can be 1 MB and its headers 32 KB. A form with files can be as large as the
  program says; see [Files](#files). All bodies together can be
  256 MB until a Lua has them, and after that the answer is 503. On Linux, a visitor who
  receives nothing for a minute is disconnected. The server asks the system for up to 65536
  connections, since many systems allow 1024 otherwise.
- **One address can send 6000 requests a minute**, all at once if it wants, and have 1000
  connections. Rama counts the requests, and after them the answer is 429, before the body is
  read. More connections are closed without an answer. The numbers are high
  because in some countries hundreds of phones share one address. They stop one computer from
  taking all there is, not an attack from many. What fits an app better is `luajoon.limits`.
- An IPv6 address counts with all others that have the same first 64 bits, since that is
  what one customer gets. This computer is never limited.
- **`--proxy`** names the servers in front. From them, `X-Forwarded-For` says who the visitor
  is: the last address in it that isn't a server named there, because a visitor can make up
  what is before. From anyone else the header means nothing. Then the 1000 are requests that
  haven't ended, because the connections are the other server's. If the header comes from a
  near address and nothing is named, the log says so.
- Counts are kept for up to 262,144 addresses. When there are more, new ones aren't limited,
  rather than refused.
- **What nginx has and this doesn't:** HTTPS and HTTP/2, compression, files, and new code
  without a restart. So a public app needs a server such as Caddy in front. `luajoon.fs` holds up all requests of a Lua, and Lua libraries that need
  `ngx` don't work.

## `luajoon dev`

- **A command of its own**, not an option of `serve`, so that nobody publishes an app with it by
  mistake. It takes the same options.
- **It looks at the files every 150 ms**, by their time and size. Linux in Windows (WSL) isn't told
  about changes to files of Windows. Where looking takes long, it looks less often.
- It looks at what the compiler has read or looked for, at LuaJoon, Lua, SQL, CSS and Rust
  files beside those, and at `native/`. Other files that a program reads while it runs
  don't count, since they can be its own data.
- **Everything starts anew with each change**, as after stopping and starting `serve`, also the
  dictionaries of `luajoon.shared`. Otherwise a page kept in a cache would look as before the change.
  The old program ends before the new one starts, because both could do the same background work.
  Requests wait meanwhile. If the compiled Lua is the same, as after a change to a comment, nothing happens.
- With an error, the program from before goes on, and the page shows the error over what it
  showed. Without one from before, every request gets the error as text.
- A page gets a `<script>` from `/_luajoon/`, whose paths don't reach the program. Only what the
  browser opens in a tab gets it, so not what scripts ask for, nor streams. Plain text becomes a page
  that looks the same. A `Content-Security-Policy` is changed to allow this one address only, so
  that what it forbids otherwise is still noticed.
- The script asks again and again for news, and each question waits for up to 25 seconds. A hidden tab doesn't
  ask, because browsers allow only six connections to one server; it looks when it's shown.
- A page that answers a form isn't reloaded, which would send the form again. It offers that.
- An endless loop in the old program can't be stopped, so it keeps a core busy, and the terminal says so.
- The library of Rust functions gets a new name each time. The system would take one with the same
  name for the one that it has loaded.

## Streams

- **`stream(status, contentType, body)`** gives a `Response` with a function in it,
  `stream`, that `serve` calls. So functions that change a response still work, and a
  test can call it without nginx.
- The body runs after the handler has returned, with the services that were there when
  `stream` was called. A service from a `provide` around `stream` itself, and not around
  `serve`, has been released by then.
- The body can't fail, because the status has been sent. A bug in it is logged, and
  closes the connection without the end of the answer, so that the browser notices.
- `send` waits until nginx has passed the text on, so a slow visitor doesn't fill the
  memory. Other fibers of the request go on.
- A visitor who leaves interrupts the body. nginx says so with
  `lua_check_client_abort on`. Without it the next `send` notices, and a warning in the
  log says that it is missing.
- A reload of nginx waits for open streams. `worker_shutdown_timeout 5s;` limits that.
- Over HTTP/1.1, browsers open at most six connections to one server, and each open stream
  takes one. HTTP/2, which needs HTTPS, has no such limit.

## Datastar

`luajoon.datastar` is for version 1.0.5 of the script, which the runtime contains.

- **`live(body)`** is a stream of Datastar's two events. `page.patch`, `page.place` and
  `page.remove` send HTML, `page.signals` and `page.defaults` send signals. After 15
  seconds without any, it sends a comment, so that nothing in between closes the
  connection.
- `patch` wants an `id` on the first element. Datastar would only write to the browser's
  console if there were none.
- One change needs no stream: `html(200, <p id="a">...</p>)` and `json(200, record)` work
  as answers to Datastar.
- **The attributes are Datastar's own,** and the compiler knows
  them by name in every program: `data-text`, `data-show`, `data-class` and so on can't
  be used for something else.
- **Values:** in the JavaScript of an attribute, braces are JavaScript's. Inside a text
  they hold a value, as in `"@get('/notes/{id}')"` or `"$name == '{name}'"`, escaped so
  that it can't end the text. After `@get(` and the like it is percent-encoded. A whole
  value, `data-show={open}` or `data-signals={record}`, becomes JSON.
- **Routes:** the address in `@get('/path')` must fit a `GET` in some `route` of the
  program. Not checked are addresses put together in JavaScript, those of other
  servers, and programs without any `route`.
- **Signals:** `$name` must be made somewhere in the program, by `data-signals`,
  `data-bind`, `data-computed`, `data-ref`, `data-indicator`, or a record that the server
  gives to `page.signals`. It needn't be the same page, because the compiler doesn't know
  which functions make up a page. One `data-signals` that isn't a plain object or a
  record turns this check off, because then the names aren't known.
- `Vote.fromJson(signals(req))` checks that the pages have every signal that `Vote` needs.
  Types are compared only for those declared with `signal`; `fromJson` checks all of them when the
  program runs.
- Like the warnings about CSS, the checks on routes and signals need the whole program,
  so the editor doesn't show them. The same goes for links and forms.
- **`Content-Security-Policy`:** Datastar turns the JavaScript in quotes into code, which needs
  `'unsafe-eval'`, or a nonce: a random text, new for each answer, both in the policy
  (`script-src 'self' 'nonce-...'`) and in `<html data-nonce={nonce}>`. A page whose
  attributes have LuaJoon in braces only, or JSON, needs neither: `script-src 'self'` is enough.

### Code in the browser

`data-on:click={$count += 1}` is LuaJoon that src/browser.rs turns into JavaScript.

- **Datastar stays what runs it.** Its attributes, modifiers and signals are the same for both
  kinds of code, so what the server sends and what the browser does work on one page. Only
  where Datastar would turn a text into a function, it asks for ours first. That takes two
  changes to its script; datastar_js.lua says which.
- **Braces or quotes** decide the language, as elsewhere in HTML. The `$` decides where it runs,
  so that nobody has to guess from the types.
- **`signal $count = 0` is a declaration**, because types need a place that says them. Signals
  that quotes or `data-bind:name` make work as before, but only in quotes.
- **The page holds a hash and not the code:** `data-on:click="lj:2c4b... [3]"`. The hash comes
  from the code, so a page that was open during an update can't call another function: it finds
  none, and says so in the browser's console. The list holds the values from the server, as
  JSON, so they can't become code.
- **Whatever names a signal makes it**, with its first value, unless the page has it. So a page
  has only the signals that something on it uses, and a request doesn't send the others.
- **What differs from JavaScript** goes through `$lj` in browser.lua: what counts as true, `%`,
  `#` in bytes, how numbers look as text, and the order of texts. `tests/browser.rs` runs the
  same expressions in LuaJIT and in node, and compares them. `^` is left out, because JavaScript
  gives other results in rare cases.
- **`post("/votes/3")` asks the server.** It is Datastar's `@post`, as a plain call: the names mean
  this only in attributes that act, where no other call can be, so nothing has to be imported. A
  program can have its own `post` or `delete` elsewhere.
- **Addresses start with a written `/`,** so that the compiler can compare them with the routes, and
  no value decides which server is asked. The browser encodes each value, whether it comes
  from the server or a signal.
- **The options are Datastar's too,** by the same names, as far as they are texts, numbers and
  booleans. `payload`, `headers` and `filterSignals` are left out until something needs them.
- **Left for later:** functions, lists, records, the event (`evt`), `if`, checking what an answer holds, and errors that name the
  line in the `.joon` file.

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

## Mail

`luajoon.mail` takes from Laravel that a setting decides where mail goes, and that a mail is a
page of the app.

- **`Mailer` is a service with one function**, so a test can stand in for it. `newInbox` is better than
  a stand-in of one's own, since it checks and makes a mail the same way as a real one.
- **One address decides everything:** `smtp:`, `smtps:`, `file:`, or nothing in `luajoon dev`. A program
  without one stops with an error everywhere else, since mail that silently goes nowhere is found out
  about by the people who wait for it.
- **SMTP and no company's own API**, because all of them take it. An app that wants one can write a
  `Mailer` with `fetch`. It is in Lua, like the other clients, so it runs in OpenResty too.
- **Encryption can't be left out by accident.** With `smtp:`, a server that doesn't offer `STARTTLS`
  gets nothing, because someone in between could have removed the offer. This computer is an exception, and
  `?tls=no` for a network of one's own. What a server says before the encryption begins ends the
  connection; nginx would otherwise take it for the answer to a later command.
- **Links get the address of the site from the settings.** `href="/reset/{token}"` is checked against
  the routes, and `site` goes in front. It doesn't come from the request: whoever sends a wrong
  `Host` would get a stranger's token.
- **All or nobody.** If the server refuses one of several people, nobody gets the mail. Otherwise trying
  again would send it to the others twice.
- `to` is one address, because a list there shows each reader the others.
- **In the name of an address anything is fine**, since people type it: only the last `<...>` counts. A
  line break, with which one could add headers, is an error in an address and a space elsewhere.
- The text for programs without HTML is made from the HTML.
- **Background work is the jobs that exist already.** `writeMail` and `readMail` are what `newJobs` needs.
  A job keeps the finished mail, so its links, also those with a token, are in the database until it is
  sent. An app that doesn't want that makes a job of what the mail is about, and writes it in `work`.
- **`final`:** a job that fails with an error whose field `final` is true isn't tried again. For mail, that is
  a refused address or a refused mail. A wrong password or sender isn't final, since
  someone can correct the settings.
- Errors never show an address that the program gave, because they end up in logs. What the mail server
  answers can have one.
- In `luajoon dev`, the last 100 mails are in Rust (`server/src/mails.rs`), so they stay when the program
  changes. Each is shown in a frame where nothing runs.
- **Limits:** no attachments, no addresses outside of ASCII, and no signature (DKIM), which the mail
  server or the company adds.

## Files

- **The program asks for a form with files** (`receive`), and until then the server takes nothing of it. So
  the program can look first at who sends it, and each route has its own limit. Everything else is still read
  before the program begins, with 1 MB as the limit, since nearly all requests are small.
- That is also why `form(req)` and a form in a line of a `route` don't read such forms: both come before any check of
  who sends it. They stop with an error that names `receive`. The compiler refuses `<input type="file">`
  in a form that could only send the file's name.
- **A refused form is still taken, but thrown away**, up to 64 MB and for 30 seconds. Browsers show an
  answer only after they have sent everything, and otherwise say that the connection broke.
- **Files stay in Rust's memory**, not in Lua's, and count towards the 256 MB for all bodies. They go when the request
  ends, since Lua doesn't know how large they are and would keep them for long. Files on the disk
  would allow videos, but would have to be cleaned up after a crash, and nothing needs them yet.
- `multer` reads the forms, as in most Rust web servers. There is no second reader in Lua, so this needs
  `luajoon serve`, `run` or `test`, like Postgres.
- **`shrink` always writes a picture anew**, also a small one. What comes out has no Exif, and can't be a page or a
  program that also looks like a picture. The description of the colours stays, since photos from
  many phones would be pale without it, but only up to 16 KB.
- It gives JPEG for photos. For anything else it gives PNG if that is smaller or if one can see through it, because
  drawings and screenshots are sharper that way. WebP would be smaller, but several mail
  programs don't show it, and pictures of a post also go into mails.
- **At most two pictures at once**, and none with more than 100 million pixels. A file of a few
  KB can claim to have more. A photo from a phone takes about 0.1 seconds.
- HEIC, the format of iPhones, isn't read, since that would need a library in C. iPhones convert
  photos themselves if `accept` doesn't name it. This hasn't been tried on one.
- **`Files` has three functions with texts**, so a test or another storage can stand in for it. Listing is left out: what
  there is belongs in the database.
- **One address decides where files go,** as for mail: `file:`, or `https:` with the key for S3. No company's own library
  is needed. The requests are signed in Lua (`bucket.lua`), tested with AWS's own example and tried against a real server
  (versitygw), but not yet with a company's.
- A name can only have letters, digits, `-`, `_`, `.` and `/`, and no part can begin with a dot. So it means the
  same on a disk, in a bucket and in an address, and can't lead out of the directory. Saving under
  another is a mistake in the program; loading or deleting one, whose name can come from a visitor, finds nothing.
- On a disk, a file is written under another name first and then renamed, so nobody sees half of one.
- The storage gets three tries, with 0.2 and 1 second in between, since saving the same twice does no harm.
- **`sendFile` goes through the app**, also for a bucket, so that the app decides who sees what and pages have the same
  addresses everywhere. With `forever`, each browser asks only once. It shows only pictures, PDF and plain text: an HTML or SVG file
  from a visitor could act for whoever opens it.
- **Limits:** no parts of a file (`Range`), which players of long videos need, and no addresses that let a browser send
  directly to the storage.

## Logs and traces

`luajoon.log` takes `withSpan`, `annotateCurrentSpan` and the log functions from Effect.

- **Text for agents first.** A trace is a tree of plain lines that is written when its
  outermost step ends, with `FAILED`, `CRASHED` or `interrupted` on what went wrong. The
  same lines without times come from `capture`, so a test can compare them.
- **For dashboards**, `LUAJOON_TRACE=traces.jsonl` appends each trace in the JSON of
  OpenTelemetry, which its collector reads from files. The next section is about sending them.
  Then `fetch` also sends a `traceparent` header, and `serve` reads it.
- **The environment decides** how much is written, so a program needn't change. Without a
  trace, the runtime's own steps cost nothing; those of `serve` and `span` always exist,
  because errors and log messages name them.
- **Logging needs no `needs Fiber`.** The fiber is found by its coroutine, so it also
  works in a callback of `table.sort`. Inside `blocking` there is no fiber, and a message
  there belongs to no step.
- An error that nothing catches says which step it was in: `inside: GET /notes/:id > load`.
- A request is named after its route, and has its path as a field. The names of the
  runtime's steps never hold values: SQL shows its `?`, Redis only the command, and an
  address ends before its `?`.
- Line breaks and control characters in messages and fields are escaped, so that nobody can
  fake a line.
- One trace keeps 1000 entries, so that a stream that stays open doesn't fill the memory. It
  is written only when the stream ends. A program that is killed writes no trace.
- In nginx, times are exact to 1 ms. Its log level hides messages below `notice`, and then a
  warning says so once.

## OpenTelemetry

`server/src/telemetry.rs` sends traces, logs and metrics, and nothing about that is LuaJoon's own.

- **Its own settings:** the variables with `OTEL_` that its specification lists, with the same meaning and the same
  usual values. One differs: without an address or `OTEL_TRACES_EXPORTER=otlp` and the like, nothing is sent, where
  others try `localhost`. A value that can't be used is a warning and counts as missing.
- **Its own format:** OTLP as Protocol Buffers over HTTP, which it calls `http/protobuf` and which every
  collector takes. gRPC would need an HTTP/2 client. The messages are few, so `protobuf.rs` writes them
  by hand, without the crates that make code from their descriptions.
- **Its own names**, from its semantic conventions: `http.route`, `db.query.text`, `http.server.request.duration`.
  So dashboards that others have made fit. The text for people and the page for Prometheus stay as they
  were, so `log.annotate` and `log.within` take both. Only what the conventions have no name for begins with `luajoon.`.
- A counter has no `_total` there and a timing no `_seconds`, since a message has fields for that. Prometheus adds them
  again when it takes them from OpenTelemetry.
- **Left out on purpose:** the address and browser of a visitor, and what follows the `?` in an address. The
  conventions would have them, but they are private or often hold a key. All texts go through `secret.hide`.
- **Logs are messages of their own**, with the numbers of the trace and span that they belong to. A file can hold only one
  kind of data, by its specification, so in `traces.jsonl` they stay events of the span.
- **Sampling** is decided when a trace begins, from its number, so that all servers decide alike. With
  `parentbased_`, which is usual, a request that comes with a `traceparent` does what the other server has decided. So a visitor can
  ask for their request to be kept. `traceidratio` alone doesn't let them.
  A trace that isn't kept costs next to nothing, and its number still goes to other servers and into the logs.
- To keep all traces with errors, and few of the others, is the collector's job (tail sampling). A single
  server doesn't know how the rest of a trace went.
- **No request waits for it.** Lua gives each span to Rust as it ends. A task sends them every 5 seconds, or once there are
  512, logs every second and metrics every minute. At most 2048 wait, and then new ones are dropped with a warning. When the server
  can't be reached, that is said once, and once more when it works again.
- When the program ends, what is left has 5 seconds. That makes it work for `luajoon run` too, which
  takes its own Lua when it has something to send, unless `--lua` names another.
- `http.server.request.duration` ends when the answer begins, like the times on the page, and not with the last part of a
  stream. Early loaded pages count as `GET`. Answers that broke off are only on the page and in the trace.
- It only speaks to one server for each kind of data, over a new connection each time, and not through a proxy.
- In nginx and on plain Lua nothing is sent, only the file is written. A warning says so if there is an address.
- Checked with OpenTelemetry's own collector, version 0.160, which takes both what is sent and the file.

## Metrics

`luajoon.metrics` has Effect's counters, gauges and timers, with labels for its attributes.

- **The server counts requests by itself**, in `web.rs`, where every answer passes: also those of a
  Lua that crashed or is stuck, and those that no Lua got, such as too many from one address.
- **Values are in Rust**, in `server/src/metrics.rs`, one for all Luas. So they add up, and stay
  when a stuck Lua is replaced. A shared dictionary would forget the oldest when it is full.
- **A request counts by its route**, such as `/notes/:id`, and never by its path. Visitors choose
  paths, so each could be a new entry. Without a route it is `none`, and a made-up method is `other`.
- The time is from when the program gets a request until its answer begins, so a page that stays
  open for a day isn't slow, and neither is a visitor who sends slowly. One who leaves before the
  answer counts with the time until then, or the slowest pages would look fast.
- **Nobody sees them by default.** `--metrics` opens an address of its own, by default on this
  computer only. A path on the site itself would be one forgotten rule in Caddy away from everyone.
  It also refuses addresses from outside of private networks, requests that another server
  passed on, and names with a dot in `Host`, with which a page elsewhere could read it through
  the browser of someone here (DNS rebinding).
- **1000 different labels** for each metric, and the rest is counted together as
  `overflow="true"`, as in OpenTelemetry. Otherwise one label with an id would fill the memory.
- Times are counted in fixed parts, from 1 ms to 60 s, as Prometheus wants. So "95% within" on
  the page is rounded up to the end of a part.
- The page's format is Prometheus's, which most tools read. Nothing is kept over a restart.
- Effect's `frequency` is a counter with a label here, and its `summary` is left out, since those of
  several servers can't be added up.
- In OpenResty the functions work and nothing shows the counts. nginx has modules for that.

## Settings and secrets

- **`derives Config`** is an ordinary function that records derive, from the library. So
  there is no new syntax, and a wrong default is an error while compiling.
- `redisPassword` is `REDIS_PASSWORD` in the environment, and `as` gives another name. An
  empty text counts as missing.
- `ConfigError` names all problems at once. It shows a wrong value, but never of a secret.
- In nginx, `main` reads the settings for each request, so a missing one shows at the first
  request and not when nginx starts.
- **`Secret`** can't be joined with text, shown on a page or derive `Json`. `print` and
  `encode` show `<secret>`.
- After `reveal`, the text is an ordinary string. Logs, traces and errors that stop the
  program still replace it, also in the form it has in an address or in quotes. Texts under
  4 letters aren't replaced, since they are in ordinary words. `print` and answers to
  requests aren't changed.

## Stability

- **A word and not a comment**: `unstable extern module "luajoon.std"` counts for everything in
  the module, and `stable fn retry(...)` in it for one name. The words are `stable`, `unstable`
  and `deprecated`. It was `-- Stability: unstable` before, but a comment shouldn't do the work of
  code: a typing mistake in one goes unnoticed. The word comes first, also before `pure` and `opaque`.
- They only have this meaning in a declaration file, so names can still be called `stable`.
  A program can't use them, since `luajoon doc` shows only LuaJoon's own library.
- **No warning for using something unstable.** Everything is, so it would be on every line
  that uses the library. `luajoon doc` says it to whoever asks.
- Everything is unstable for now. Ari thinks it is too early to call anything stable.
- What becomes stable goes in `tests/stable.txt`. A test then fails if a declaration there
  changes or goes, and says how to add one.

## Shared dictionaries

- `luajoon.shared` wraps nginx's `lua_shared_dict`. An app can have several, so a
  dictionary is a value and not a service.
- Values are text, and counters are numbers that `get` gives as text.
- When a dictionary is full, `set` drops what was used least recently, as nginx
  does. `SharedFull` means that this wasn't enough. Queues never make room.
- A missing dictionary, or using a queue as a text, is a bug and so a defect.
- **`receive`**, in nginx, looks at the queue again after 1 ms, then less and less often, up
  to every 50 ms, because nginx can't wake one worker from another. Each value
  reaches one receiver. `luajoon.pubsub` reaches all who listen.

## Messages for all who listen

`luajoon.pubsub` is Phoenix's `PubSub`: a topic and a key, and everyone who has subscribed gets each
message.

- **`Topic` is a type of the library and not a keyword.** The compiler already refuses a wrong message
  because of the type. A keyword would only add that two topics can't have the same name.
- **`write` and `read`, like `newJobs`**, because those who listen are in other Luas, or in another
  program. Each gets a copy.
- Phoenix has one text for topic and key, such as "comments:7". Here the key is apart, so that the type
  belongs to all of them.
- **A subscription is an iterator in a `Scope`.** So a visitor who leaves stops listening, and it needs
  nothing new in a loop. It listens from `subscribe` on, and not from the first look, or what comes while
  the page loads would be lost.
- **Nobody waits for a slow listener**, and memory has a limit: whoever is 1000 messages or 1 MB behind
  loses them all, and the loop ends. Leaving out some in silence would show a page that is wrong. Phoenix
  has no limit. A message that can't be read, such as from a newer version of the program, counts as lost too.
- In `luajoon serve`, subscriptions are in Rust (`server/src/topics.rs`), which wakes the Luas. All who listen
  share the text of a message until they take it.
- In nginx, which can't wake one worker from another, messages are in a shared dictionary for 30 seconds,
  each with a number, and who listens looks ten times a second.
- **Postgres has a module of its own**, `luajoon.postgres_pubsub`, for the same reasons as with jobs. It uses
  `NOTIFY`, so a message belongs to its transaction and needs no other server.
- Every server has one connection that listens, from the first `subscribe` on, and hears all
  topics. Listening to each channel by itself would need a statement for every page that opens.
- If it is lost, all loops end, since nobody knows what was missed. The next `subscribe` connects again.
  It is asked every 30 seconds whether it is alive.
- `NOTIFY` takes less than 8000 bytes, so longer messages go in several parts. Those of a transaction come one after the
  other. Postgres also leaves out a text that a transaction has sent before, so each message has a number.
- **Limits:** Postgres lets only one transaction with `NOTIFY` commit at a time, so for thousands of messages in a second
  this isn't the way. There is no list of who is there, as Phoenix's `Presence` has.

## Limits

- **`newLimit`** counts from the first `take` of a key until its time is over, like Effect's
  "fixed-window", and then starts again. So up to twice the count fits around that
  moment. In return it is a single `increment`, which nothing can get between.
- It isn't Effect's service `RateLimiter`, because a limit has to work without setting
  anything up. It only fails, and never waits. For that, use `retry`.
- Keys longer than 1000 bytes count by how they begin. When the memory is full, what was used
  longest ago is forgotten, as with every shared dictionary.
- **`newSemaphore`** is Effect's `Semaphore`, with a name instead of a value, since the Luas can't
  share values. `run` is `withPermit` and `tryRun` fails with `Busy`, where Effect gives
  an `Option`. There are no permits of other sizes than one.
- In `luajoon serve`, places are in Rust. A Lua that is stuck loses its places when another
  takes over, so an endless loop doesn't stop everyone's payments.
- In nginx, each place is a key in the shared dictionary that lasts 20 seconds, and the worker
  renews those it has every 5. So the places of a worker that crashed come back. Who waits
  looks again every 50 ms at most, and isn't served in order.
- Without a server, one Lua counts by itself, so that tests of an app need no setup.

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
- Prepared statements are kept with their connection, but not in nginx when it has threads,
  because one can't hand them to the next.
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

## Data structures

`luajoon.collections` has `Set`, `OrderedMap`, `Queue`, `PriorityQueue` and `Cache`. More are
added only when a program needs them.

- **They keep an order** wherever a program can see one: sets and maps the one in which
  things were added, as in JavaScript, and equal items of a priority queue too. So a
  program prints the same each time.
- **`each()` is for loops**, and everything else gives a list. A loop may change what it goes
  over: it skips what was removed and reaches what was added.
- Every change takes the same time whatever the size, except in a priority queue, where it
  grows with the logarithm.
- `add` and `remove` say whether they changed anything.
- **Nil can't be held**, because `get` and `pop` give it for "nothing". It is a defect
  instead of being ignored: a cache that silently kept no nil would ask the database for a
  missing row every time. NaN can't be a key.
- Records are the same key only if they are the same table, as in Lua's own maps.
- `encode` writes them as lists, and an ordered map as an object in its order. Records that
  derive `Json` can't have them as fields; use a list there.
- Except for `load`, they never wait, so fibers can share one. Between a `get` and a later `set` others can run,
  if there is something in between that waits.
- **A cache can have a time limit**, for all entries (`newCache(100, 600)`) or for one (the
  third argument of `set`), in seconds as in `luajoon.shared`. It counts from `set`: `get`
  doesn't extend it, or an entry in constant use would never be renewed. This also limits how
  long one worker can miss a change that another made.
- An entry that is too old is dropped when something looks for it, or by `size()`, which then
  goes through them all. Until then it takes up a place, so a full cache can drop another
  entry before it. No timers are needed, and a cache that isn't used costs nothing.
- 0 seconds is a defect. It means "forever" in nginx, but "not at all" is as good a guess.
  `math.huge` is forever.
- **`load` does the work once** for all who ask for a key at the same time, as Effect's
  `Cache` does, also for other requests of the same Lua. Each Lua does its own.
- The fiber that asks first does the work, with its services. If it is interrupted, because
  its visitor left or its `timeout` ended, one of those who wait starts over.
- An error goes to all who wait, and isn't kept. Effect keeps it, but then one failed
  connection would be an error for as long as an entry lasts.
- If `set`, `remove` or `clear` changes the entry meanwhile, what was loaded still goes to those
  who wait, but isn't kept, since it may be from before the change.
- A load that asks for its own key, also through the loads of others, is a defect. This
  isn't noticed if a `timeout`, `all` or `start` is in between: those run on fibers of
  their own.
- A request that nothing can wake is interrupted before it ends, so that it cleans up and
  others don't wait for it forever. `ngx.exit` inside a load still does that to them.
- Without `luv`, nginx or `luajoon serve`, Lua's only real clock counts whole seconds, so an
  entry can end up to a second early or late.

## JSON

- `decode` gives `unknown`. `asString`, `asMap` and the others check a value when
  the program runs, and give nil if it is something else. `as` fails instead.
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
- `url as "html_url": string` is a field that JSON, or a table, calls `html_url`.

## `as`

```
fn load(x: unknown): User fails CastError
  return x as User
end
```

- Ari chose that `as` parses: an `unknown` goes in, and a `User` or a typed error comes out.
  Before, it only told the compiler what to believe, as in TypeScript. `CastError` has the
  same `message` and `problems` as `JsonError`, and is in `luajoon.std`.
- **It gives a copy**, with only the parts that the type has, as `fromJson` does. Otherwise
  whoever has the original could change it and make the type wrong. A `Date`, a `Time` and a
  `Secret` stay the same value, since they can't be changed. A table that contains itself does so
  in the copy as well.
- Rules on fields count, with the functions after `check =`. Names are those of the program, and
  not those written with `as` in the record, because the value isn't JSON. For the same
  reason a `Date` has to be one already, and isn't read from text.
- Any record will do, also one that derives nothing or has type parameters. The compiler
  describes the types on the first line of the output, once each.
- The compiler refuses what a running program can't check: functions, interfaces, services, errors,
  type parameters, and records with methods or without fields from Lua libraries. A `.d.joon`
  file is the place to say what those are.
- `null` in a list from `decode` counts as nil.

## Rules on fields

```
record Signup derives Json {
  name: string with { min = 1, max = 80 },
  age: integer with { min = 0, max = 150 },
  code: string with { check = isCode },
}
```

- Ari chose `with { ... }` over a condition such as `age: number where age <= 150`. The
  compiler can check rules written like this, and other code can read them: a derive of
  the program with `field.option("max")`, and the JSON Schema.
- The names `min`, `max`, `pattern`, `format`, `check` and `description` belong to rules. All
  others are options for the program's own derives. One that nobody knows is an error.
- `min` and `max` count characters, not bytes. `pattern` has to match the whole text, with
  or without `^` and `$`, because forgetting them lets anything through. The compiler
  finds mistakes in a pattern, and `|` and `{2}` from regular expressions.
- `check` names a function written with `fn` or imported. It returns a boolean, or a
  `string?` that says what is wrong and reads on after the field's name. It can't fail or
  use a service, so something like "is this name taken" belongs in the code that calls
  `fromJson`. It runs only if the type and the other rules fit.
- Rules belong to a field, not to what a list holds. For that, use a record or a `check`.
- **Every mistake at once.** Reading goes on after a mistake, up to 100 of them. A field
  has one at most, since the second often follows from the first. `JsonError.problems`
  and `ShapeError.problems` have the path and what is wrong apart, for a form that shows
  it next to the field. `message` has the first ten.
- A message shows a number that breaks a rule, but not a text, which may be a password.
  A text that isn't one of a choice is shown.
- `fromRow` applies rules too, so a stricter rule makes old rows unreadable. Checked SQL
  gives rows without a declared record, and those have no rules.
- `toJson` and building a record don't check, because the program would have to handle an
  error in each place. The compiler compares numbers and texts written out in the
  program with `min` and `max`, and `Signup.problems(value)` checks everything.
  Its paths have the program's names for fields, not those written with `as`.

## JSON Schema

```
Signup.jsonSchema()   -- a string; also for an enum, such as `Tree.jsonSchema()`
```

- Everything that derives `Json` has it, without new syntax. It works in a `const`, too.
- It is draft 2020-12, and describes what `fromJson` takes: an optional field may be null
  or missing, and names that the record doesn't have are allowed. Fields have their names
  outside, as written with `as`.
- Records inside go to `$defs`, so that a record can contain itself. Two of the same name
  from different modules are called by their modules as well.
- `pattern` becomes a regular expression. A few of Lua's patterns have none, such as `%b()`,
  or a `.` that stands for one byte. Those, and a `check`, are named in `$comment`.
  So other programs may let through what `fromJson` refuses. It still has to read the data.
- **`description`** in `with { ... }` is only for the schema, and asks nothing of a value.
- `derives Text` gives a string with the record's name as `title`, since the compiler can't
  know which texts its `fromText` takes.
- `luajoon.json` reads `{}` as an empty list and `[]` as an empty record or map. The schema
  doesn't allow that.

## Dates and types that are text outside

```
record Money derives Text { cents: number }
fn Money.fromText(text: string): Money? ... end
fn Money:toText(): string ... end

record Invoice derives Json, Row { issued: Date, paidAt: Time?, total: Money }
```

- Ari chose to say how a type converts on the type, not on each field. So nobody can forget
  it on one field, and it also works in lists.
- **`derives Text`** makes a record one text in JSON, rows, settings and forms. The two
  functions can't fail or use services. The record can't derive `Json` or `Row` too, since
  it would then have two forms. Its own rules apply after `fromText`.
- An error says "must be a valid Money" and not what the text was, which may be private.
  Settings show it, as they do for every wrong value that isn't a `Secret`.
- **`Date` is a day** without a time or zone, and **`Time` a moment** without a zone. Nothing
  turns one into the other, or a `Time` into text for people, without naming a zone. A
  library with one type for both gives an invoice of the 24th the date of the 23rd as soon
  as a server and a user are in different zones.
- They are tables that `luajoon.time` keeps once for each value, so `==` and keys of maps
  work. `date(2026, 2, 30)` is a defect, and `parseDate` gives nil. `addMonths` stays
  in the month: 31 January and a month is the last of February.
- A `Time` counts milliseconds, and its text always has as many digits, so that
  sorting the texts sorts the times. A text without a zone isn't a `Time` in JSON. A row
  may have one, because SQLite writes `2026-12-24 21:31:52` for UTC.
- Zones come from the system's files, including the rule for years after their last entry.
  `Date:at` counts on from before a change for a time that clocks skip, and takes the first
  of one that comes twice, as JavaScript's Temporal does.
- A page can show a `Date`, as `2026-12-24`, but not a `Time`, which needs `format` and a zone.
- A `const` can hold both. `zone(...)` can't run while compiling, which has no files.
- **`Form`** of `luajoon.web` is an ordinary derive, like `Config`. An empty field is missing,
  except for a `string`, where `min = 1` asks for more. A checkbox that isn't there is false.
- Descriptions from OpenAPI still give `string` for `format: date`.

## Checks on fields

```
if user.boss ~= nil then
  print(user.boss.name)      -- fine
  promote(user)
  print(user.boss.name)      -- error: `promote` may have changed it
end
```

- A check on a field, or on one inside it such as `a.b.c`, counts like one on a local.
  So does setting it, and an entry of a map written like a field, `tags.color`.
- It ends when something may have changed the field: an assignment to a field of the
  same name in any table, because two names can stand for one table, or a call. Lua's
  own functions that take no function, such as `print` and `table.insert`, don't count.
- TypeScript keeps the check after a call, which is wrong when the call changes the
  field. Here the error points to the call, and copying the field to a local solves it.
- In a nested function no check on a field from outside counts, since it may run later.
- A field declared with `read` can't change, so neither of these ends a check on it.

- **Entries** count like fields: `if not groups[name] then groups[name] = {} end` makes
  `groups[name]` a list afterwards. The key can be a variable, a field, or a literal. Two
  keys can be equal, so setting any entry ends the checks on all of them, and
  `table.insert` and `table.remove` end those on entries of lists.
- A check on a local counts in a nested function if nothing in the same function assigns
  to that local. An assignment to one of the same name elsewhere doesn't matter.

## Enums and match

```
type Status = "unread" | "done"

enum Link {
  Page { title: string, status: Status },
  Video { title: string, minutes: number },
  Missing,
}

fn Link:label(): string
  return match self {
    Page p => p.title,
    Video { title, minutes } => `{title} ({minutes} min)`,
    Missing => "nothing here",
  }
end
```

- **`enum` is the only way to say which cases there are.** At first, `type Link = Page | Video`
  joined records that each had a field such as `kind: "page"`. Ari preferred Rust's way: all
  cases sit in one place, and nobody writes the field. Records stay for things with one shape.
- **A case is a type of its own**, unlike in Rust. A function can take just a `Page`, a method can
  belong to one, and `|` picks a few. So a case also has its name to itself in the module:
  `Page`, and not `Link.Page` beside it, since one way to write it is enough.
- **Methods of the enum** belong to all its cases. The compiler knows from the type which
  function to call, so nothing is looked up while the program runs. Only an interface looks them up,
  through the links from cases to their enum that `rt.cases` makes. A case can't have its own method of the same name: with two, what
  `link:label()` does would depend on the type that the compiler sees.
- **A case is a table with `kind = "page"`**, in Lua as in JSON, so that nothing is converted.
  Programs can't read that field. `match` and `==` say the same, and know which cases there are.
- `with { tag = "type" }` on the enum and `as "payment.paid"` on a case are for JSON that someone
  else has designed. Both words already mean this for fields. The cases of a union with `|` must
  have the same tag, because `match` looks at one field.
- **A case without fields** is a new table each time, and `==` compares its `kind`. One shared table
  would not equal one that came from JSON. `==` with a new record that has fields can never be true,
  so that is an error.
- A text in quotes is a type. `Status` fits `string`, but a `string` doesn't fit
  `Status` until a `match` has looked at it. A text in the program stays a `string`
  unless a choice is expected there. Numbers and booleans can't be such types.
- Fields that all cases have can be read without a `match`, and written if they
  have the same type in each.
- Different cases of one enum beside each other, as in `yes and Page { ... } or Missing`, are the
  enum. Cases of different enums are never joined by a guess; an expected type does it.
  `Page[]` isn't a `Link[]`, because one could then add a `Video` to it. It is a `read Link[]`.
- `match` works on enums, choices, texts, numbers, booleans and errors, as in
  `_ err => match err { ... }`, and each may be nil. Every case must be covered.
  A case that can't happen, or happens twice, is an error.
- A case with `do ... end` can use `return` and `break`. This works only where the
  `match` is a statement.
- It becomes a chain of `if`, without a function around it where it is a statement,
  is returned, or is the only value of a variable. At its end, a value that no case
  takes stops the program: only a wrong declaration can cause one.
- Choices can be in JSON and rows, and be the names of a map. An enum
  derives for all its cases. `derives Text` is only for records, since one text has no place
  for the fields of a case; a choice of texts does what an enum without fields would.
- `column TEXT CHECK (column IN ('a', 'b'))` in a schema gives a column its choice.
  Only that form counts, also next to `AND` or `OR column IS NULL`. A `?` that is
  stored there must fit, but one that is only compared with it can be any text.
  Without the `CHECK` nothing changes.

### Cases that look inside

- **A name inside braces is a field**, as in Rust and JavaScript. `total = sum` would look like
  a value called `sum`, so another name is written `total = _ sum`, with the `_` that already
  means "anything". A lowercase name in the wrong place gets this as a hint.
- **`if` and not `when` or `where`:** it is a word that Lua reserves, and Rust uses it.
- **Whether every value has a case** is worked out as in "Warnings for pattern matching" by
  Maranget, in `check/cover.rs`. It also gives the example for the message, and what a field
  can still be after earlier cases. Numbers and strings are never covered without a `_`.
- A case with an `if` doesn't count, even for `if n > 3` and `if n <= 3`. The compiler
  doesn't work with numbers.
- Patterns have no comparisons, as `total > 100`; an `if` says that. There are none for
  lists either.
- With an `if` somewhere, the cases become separate `if`s with a `goto` to the end, because a
  condition that is false goes on with the next case. Otherwise it stays one chain.

## Copies with changes

- **`User { ...user, age = 3 }`** and not `user with { ... }`, since `with` already starts
  the options of a field, and most readers know the dots from JavaScript.
- `...` comes first and once. In JavaScript the order decides who wins, and a copy written last
  silently undoes the changes before it.
- The compiler writes every field out instead of copying in a loop. That is faster on LuaJIT,
  and leaves out what the type doesn't have. Something that isn't a plain name is worked out
  once, in a function around the table.
- It makes a new record, so it can set `read` fields.

## Pipes

- **`x |> f(a)` is `f(x, a)`**, as in Elixir and Gleam, and not `f(a)(x)` as in F#. Functions here
  take all arguments at once, and Lua's own take the subject first: `string.rep`, `table.concat`.
- There is no placeholder such as `f(a, _)`. `x |> (fn(it) => f(a, it))` does that.
- The value goes to the first call on the right, so that `?`, `expect` and methods apply to the
  result. A `?` would otherwise need parentheses around everything before it.
- It is only another way to write a call: nothing later in the compiler knows about it, except
  that the function is written on the line of the value.

## Whole numbers

- **Why:** `/posts/:id(number)` took `/posts/1.5`, and Postgres then failed on it, so a strange
  address was an error of the server and not a 404. The same goes for ids above `BIGINT`.
- **`integer` is a `number`**, so code that takes any number goes on working. Which numbers are
  whole is known only to the compiler: LuaJIT has no type for it, and both targets should
  do the same. Data from outside is checked, and `2.0` in JSON counts as 2, as in JSON Schema.
- **Up to 2^53 - 1**, like JavaScript's safe integers. From 2^53 on, `n + 1` can be `n`, and
  two ids can become the same. `BIGINT` goes further, and such an id has to be read as text.
- **Arithmetic isn't checked** for leaving that range. No count gets there.
- **`with { whole = true }` is gone**, since `integer` says the same and also holds after the
  record was read. Two ways would be one too many.
- `1` alone is a `number`, unless an `integer` is wanted, so that `Box { value = 1 }` and
  `{ 1, 2 }` still take a fraction later. A list written as an argument for a `read` list
  is the exception, because nobody can add to it: `forEach({ 1, 2 }, f)` gives `f` an `integer`.
- **`local total = 0` is an `integer` until something with a fraction is assigned to it.** The
  compiler tries this first, and checks the code again with a `number` for each that got one. Without
  this, every counter would need its type. A written type always counts.
- `x as integer` works on a `number`, where `as` otherwise takes only `unknown`: it is the one
  check at runtime that narrows a plain type. `math.floor` is for rounding down on purpose.
- In `lib/`, results that are whole say so. Parameters stay `number` unless a fraction is an
  error there, such as the limit of a cache, or it is an id, such as that of a job.

## Newtypes

- **A `UserId` fits a `string`**, as a choice of texts does. In Haskell and Rust it wouldn't, but
  then every query and text would need to unwrap it, and what goes wrong is nearly always the
  other way: the wrong text where an id is expected.
- Only `string`, `number` and `integer`, because a record does the job for tables, and a boolean is too little.
- `UserId(text)` looks like a call, since it is one in every language that has this. It isn't a
  value: `list:map(fn(s) => UserId(s))`.
- `price * count` can mix two of them, but `price + count` can't.
- `match` on one keeps its type, also in the case for a text.

## Checked SQL

```
database Notes from "migrations"      -- a directory next to this file, or "schema.sql"

provide layer Notes => Notes.open("notes.db") in
  local rows = Notes.query("SELECT id, title FROM notes WHERE done = ?", false)
  local note = Notes.first("SELECT count(*) AS n FROM notes")   -- the row, or nil
  Notes.execute("DELETE FROM notes WHERE id = ?", 3)            -- how many changed
end
```

- `database` declares a service. `Notes.open` makes one from a file, or from
  `":memory:"` for tests. It also has `transaction`, and `unchecked` for SQL that
  the compiler doesn't know, with rows as `Sqlite.query` gives them.
- The compiler reads the schema and works out the type of every `?` and column.
  The SQL must be one string written in the call. Rows get a type of their own,
  such as `{ id: integer, title: string }`, unless a record is expected, which they
  are then checked against. `n: INTEGER` that may be null is `integer?`.
- `src/sql/` has its own parser, so compiling doesn't need SQLite. Whatever it
  doesn't know is an error that points to `unchecked`: virtual tables such as
  FTS5, triggers, `MATCH`, functions that give tables, and window frames.
- It is stricter than SQLite, which compares a number with text, takes an unknown
  name in double quotes for text, and allows null in most primary keys.
- A column can't be null where a `WHERE` or an inner join's `ON` rules it out, as
  with `email IS NOT NULL` or `age > ?`. An outer join makes a side optional.
- `BOOLEAN` columns and conditions are booleans; the compiler tells the runtime
  which columns to convert from 1 and 0.
- Columns with a whole number as their type are `integer`, and so is a `?` next to one: in a
  comparison, in a calculation, and when it is stored. `CAST(? AS REAL)` is the way out.
  SQLite keeps `1.5` in an `INTEGER` column and Postgres rounds it, both without a word, so
  storing a value that may have a fraction is an error, too.
- Postgres fails with "out of range" if an `INT` column is compared with 3000000000. The compiler
  adds `::bigint` to such a `?`, so that no row fits, as with any other unknown id. Storing one that is
  too large still fails.
- `DATE` columns are `Date`, and `TIMESTAMP` and `DATETIME` are `Time`, both kept as text.
  `date(...)` gives a `Date`. Comparing a `Time` with `datetime('now')`, or filling
  it with `CURRENT_TIMESTAMP`, is an error: those have a space where the others have a `T`, so
  they sort wrong within a day. `strftime('%Y-%m-%dT%H:%M:%fZ', 'now')` is fine.
- Where a record is expected, a `TEXT` column can fill a field that is a date or derives
  `Text`. A text that doesn't fit is a `SqliteError`.
- `from postgres "..."` is for Postgres; `from sqlite "..."` and none are for SQLite. The word is
  there because the same SQL can mean different things, and the compiler has no address.
- A schema file is also the list of changes, only for SQLite. It is the older way, and stays
  for programs that have one. Opening a file runs the statements
  that it hasn't had yet, in one transaction, and notes them in the table
  `luajoon_schema`. So a statement that has run can't be edited; a change goes at
  the end, such as `ALTER TABLE`. Comments and spaces don't count.
- Only what this compiler writes is checked. Another program can put text into an
  INTEGER column, and the types are then wrong. `Row` checks while running.

## Migrations

They behave like sqlx's, version 0.9, whose command and programs can share a database with
LuaJoon. Where something isn't mentioned here, do what sqlx does.

- The names of the files, the table `_sqlx_migrations`, the checksums (SHA-384 of the file) and
  the lock on a Postgres server are sqlx's. So is what is refused: a file that changed
  after it ran, one that ran and is missing (unless `ignoreMissing`), and a migration that ran only in part.
- **The compiler reads every migration**, and checks the program against what all of them
  make together. `.down.sql` files are read against the tables right after their `.up.sql`.
- What it can't read is an error, unless the line `-- unchecked` is above the statement. A
  file that already ran can't get that line, because its checksum would change, so
  a database that another program made can need a LuaJoon program with `unchecked` queries.
- `open` runs what is pending, as `sqlx::migrate!` does. With `migrate = false` it fails instead,
  for those who run `luajoon migrate run` when they deploy.
- **Lock:** on Postgres, a connection of its own holds it, and looks for it at least once a
  second instead of waiting in Postgres, so that it can be interrupted. Programs with sqlx take the
  same lock, but sqlx's command takes none. SQLite has none in sqlx; here each
  migration takes the lock for writing and then looks whether it still has to run.
- **A migration without a transaction can't be interrupted**, since nothing would undo it. Stopped
  before its note, such as by a visitor who leaves, it would run again and fail for ever.
- **Different from sqlx:** `revert` refuses a migration without a `.down.sql`, where sqlx's goes on to
  the one before it. `run` shows what is pending before it begins, with a warning for what drops
  data, can fail on existing rows, or breaks a program that still runs. `database drop` never
  creates anything. A migration can't have `BEGIN` or `COMMIT` unless it is `-- no-transaction`.
- SQLite ignores `PRAGMA foreign_keys` in a transaction, so that is an error without
  `-- no-transaction`, and dropping a table that others refer to is a warning. After each
  such migration, foreign keys are on again.
- **From a schema file to migrations:** `luajoon_schema` has the statements that ran, so opening
  such a file compares them with those of the migrations, notes the migrations that are covered,
  and runs the rest of one that is covered in part. The old table stays, so the previous version of the
  program still works if it has to come back.
- **`luajoon database create` makes UTF-8 databases**, also where `initdb` ran without a language
  and new ones would be `SQL_ASCII`. There Postgres counts bytes, so `left(name, 5)` cuts letters in
  half. Such a database sorts by code, as `C` does. sqlx takes what the server has.
- `src/migrate.lua` does the work of the command, on the server's Lua and with the runtime's
  `migrations.lua`, so that there is only one version of the rules.

## Postgres

- **Only on the Rust server's Lua**: `luajoon serve`, and `run` and `test`, which use it for a program
  with Postgres. There, Rust has the connections (`server/src/postgres/`, with the crate
  `tokio-postgres`), so all cores share one pool. nginx would need a client in Lua, with a pool
  for each worker; `open` fails there.
- A pool has at most 10 connections, or `connections`, and a fiber waits up to 30 seconds for one.
  Unused ones close after 10 minutes and all after 30, as in sqlx. One that rested for 30 seconds is
  asked whether it is alive.
- A statement takes any connection for as long as it runs. A transaction has one for itself,
  which its fibers share in turns; inside another it is a savepoint. `turns.lua` has this for SQLite too.
- **An interrupt asks Postgres to stop the statement** and waits for that. If the state of a connection
  isn't certain, it is closed, which undoes its transaction. The same happens to those of a
  Lua that is stuck.
- Postgres sends two signals for one request to stop, and the second could stop the next statement
  on that connection. So the request ends only when Postgres hangs up, after both. That needs the
  server's address, so with several hosts in `DATABASE_URL` the connection is closed instead.
- After a failure, Postgres answers `COMMIT` with a rollback and no error. A transaction whose
  body caught such a failure fails instead, and says why.
- Statements are prepared, 100 for each connection. One that a migration has made invalid is
  prepared again, and outside of a transaction also run again.
- `?` stands for a value, as in SQLite. In a checked query, Postgres's operators with a `?`, for JSON, need
  their functions, such as `jsonb_exists`.
- `NUMERIC` and `BIGINT` are numbers, `JSONB`, `UUID` and `INTERVAL` texts, arrays lists, and an enum is a
  choice of texts. A list with null in it is refused, since Lua's lists can't hold it.
- **Secure connections** use rustls. `sslmode` works as in libpq: `require` encrypts and doesn't look at
  the certificate, and `verify-full` does. Messages have the host and the database, and never the password.
- Not there yet: sessions and shared limits in Postgres, `LISTEN`, `COPY` and streams of rows.

## HTML

```
import { each, Html } from "luajoon.html"

fn card(note: Note): Html
  return <article class={note.done and "done"}>
    <a href="/notes/{note.id}">{note.title}</a>
    {note.about and <p>{note.about}</p>}
    <ul>{each(note.tags, fn(tag) => <li>{tag}</li>)}</ul>
  </article>
end
```

- `<` starts HTML where a value can start, so `a < b` still compares.
- A hole takes text, a number, `Html`, a list of these, or nothing. Text is always
  escaped. For `a and b`, only the type of `b` counts, since false shows nothing.
  Only `trusted(text)` skips escaping. `Html` can't be made from a table.
- There are no components: a function that returns `Html` is called in braces.
- The compiler checks element and attribute names, closing tags, and nesting that
  a browser would silently repair. Names with a `-` and what is inside `<svg>`
  aren't checked. It can't check what a hole adds, such as text in a `<ul>`.
- A piece can begin with an element of a drawing, such as `<g>` or `<path>`, so that
  functions can give the parts of an `<svg>`. Inside other elements that is an error.
- Attributes: a missing value leaves the attribute out, and one like `disabled`
  takes a boolean. Values can't go in attributes that hold code, such as `onclick`,
  or in `<script>` and `<style>`, which have no holes. A `style` takes only numbers.
- Addresses: `href={url}` allows http, https, mailto, tel, sms and relative ones,
  and gives `#blocked` for others, such as `javascript:`. After the start, as in
  `"/notes/{id}"`, a value is percent-encoded, so it can't add a `/` or `?`.
- **Links and forms:** `href` of an `<a>` or `<area>`, `action`, and `formaction` of a
  button, must fit a line of some `route` in the program, by the rules for
  [Datastar](#datastar)'s addresses. A link sends GET. A form's method counts: without one,
  or with one that forms don't have, such as `delete`, a browser sends GET. If the method is
  a value, or a button's form isn't around it in the same piece of HTML, either GET or POST
  will do. `href={address}` isn't checked, which also serves for what the program doesn't
  answer itself, such as another server behind the same proxy. Other addresses aren't
  checked: those of a `<link>`, an `<img>` or htmx.
- **Redirects:** `redirect` of `luajoon.web` is found by its import.
  What it is given is read as far as it is written there: texts, `..`, and both sides of `and` and
  `or`. A value in it counts as one part between slashes, as in a link, although nothing encodes it
  here. The browser asks with GET, since `redirect` answers 303. `redirect(address)` isn't checked,
  which serves for other servers behind the same proxy.
- Spaces and line breaks become one space, as browsers show them, and go away next
  to blocks such as `<p>`. `<pre>` and `<textarea>` keep them.
- `<html>` gets its doctype. `<div/>` means `<div></div>`, unlike in browsers.

## Routes

```
return route req {
  GET "/notes/:id(integer)" => show(id),
  GET "/tags/:name" => tagged(name),
  PUT "/files/*path" => save(path, req.body),
}
```

- A path sets variables: `:name` is a string, `:id(integer)` a whole number, `:price(number)`
  any number, and `*path` the rest, with its slashes. If a part isn't such a number, the route doesn't match.
- The order doesn't matter. Text wins over a whole number, that over any number, a number over
  a string, and `*` comes last. Two routes that some path would match equally well don't compile.
- `_ =>` takes everything else, and then the result can have any type. Without it,
  the runtime answers 404, or 405 with the methods that the path does take.
- `GET` also answers `HEAD`.
- **`QUERY`** (RFC 10008) counts as reading: `sameSite` lets it through as it does `GET`, and `fetch`
  sends it again if a kept connection turns out closed. The RFC says that a server must refuse one that
  doesn't say what its body is, so `serve` does, with 400. That a body doesn't fit its type only the program
  can know, except for a form in a line, where anything else is a `FormError`. Without that, JSON would
  be a form without fields, and a search would find everything.
- Nothing sends `Accept-Query`, with which a server can say what bodies its `QUERY` takes. It's optional.
- The path is split as it was sent and decoded afterwards, so `%2F` in a value isn't
  a slash. `Request.rawPath` has it; tests can leave it out.
- `route` is a word only before a name, as in `route req {`.

### Forms in a line

```
POST "/posts" (new: NewPost) => save(new)?,
```

- The idea is from Rust's Axum, where a handler's parameters say what it takes. Here it is in the
  line, next to the path's values. As in Axum, `GET` reads the address, and others the body.
- **A wrong form is an error, `FormError`, and not an answer that LuaJoon makes up.** Axum answers
  by itself, with a plain text. A site wants a page of its own there, and an API its own JSON, and
  both already answer their errors in one `match`. The compiler says so if that is missing.
- It has no `?`, because the line isn't a call: that it takes a form is what can fail.
- **Showing the page again** needs the text that was typed and the page to show, which only that
  line knows. It calls `NewPost.fromForm(form(req))` in a `match`, as before. A type for "right or
  wrong" would be a second way to handle an error.
- Rules that need more than the form, such as a name that is taken, come after it, and have
  the whole record to show again.
- `luajoon openapi` sees the same as with `fromForm` in the line, and answers for `FormError` from
  the `match` that handles it.
- A body with JSON isn't read this way. It would need a word for which of the two a record is from.

## Clients from OpenAPI

`import { getPet, Pet, Pets, connectPets } from "pets"` uses `pets.openapi.json` if
there is no `pets.joon`. `luajoon client pets.openapi.json` shows what that gives.

- `src/openapi.rs` writes ordinary LuaJoon: a record or an enum for each schema, a function for
  each operation, and a service with one function, `send`. So there is no new
  syntax, and tests provide a pretend `send`.
- Every function fails with one error, such as `PetsError`: no answer, an answer
  other than 2xx, or one that doesn't fit the description. It has the status and
  body, and the records can read the body.
- Required parameters come first, then the body, then a record with the optional
  ones. Names become `camelCase`, with a number if they are taken or a keyword.
- One of several objects (`oneOf`) is an enum, if a required field has one text in
  each, or if there is a `discriminator`. A schema that two of them list is a case of the
  first, and the second joins it with `|`. Otherwise it is `unknown`, as is a text or
  number. Bodies other than JSON are strings.
- An `enum` stays a `string`. A server that adds a value to it later would otherwise
  break programs that never look at that field.
- Only what a program uses is written, because Lua allows 200 locals and a large API
  has more functions. GitHub's whole description compiles in about a second.
- It has to be OpenAPI 3 in JSON. YAML would need a parser, and converters exist.

## What `json(200, value)` writes

The same as `toJson`: names after `as`, times in their `format`, and `{}` for an empty map.
A value doesn't know its type when the program runs, so the compiler passes the type on, as
it does for `x as T`. `src/check/sent.rs` does it, and `derive.write` writes the JSON.

- It works for every type, also for records that derive nothing but hold one that does.
- In `fn created<T>(value: T)` only the callers know `T`. Each passes it on without anything
  to see in the source: `rt.shaped(created, { kinds[1] })(note)`. That also works through
  several functions and modules, and for a function that is passed on. A call from Lua code
  passes nothing, and then the value is written as it is.
- A method can't be told, nor can a function of a record with type parameters. `json` with
  such a type is an error there, not a warning, because the JSON would be wrong.
- Behind an interface can be any record, and `unknown` can be anything. These are written as
  they are, with the program's own names.
- `encode` of `luajoon.json` takes any value and stays as it was: it knows no types.
- A type whose JSON looks the same either way isn't passed on, which costs nothing.

## Describing an API as OpenAPI

`luajoon openapi main.joon` prints the program's own API, and `openapi()` of `luajoon.server`
serves it. `src/describe/` works it out: `answers.rs` walks the program as a request would,
`shapes.rs` names the types, and `runtime/luajoon/schema.lua` writes them, as it does for
`jsonSchema`.

- There is no new syntax, and nothing to write next to a route. What a person writes beside
  the code gets out of step with it, and everything needed is in the types already.
- It walks instead of reading signatures, because `Response` doesn't say what is in it. So
  calls, functions given as arguments, type parameters and defaults are followed, and a
  status that a helper is given counts for the line that gives it. A status that can't
  be known is OpenAPI's `default`.
- An error leads to the `match` case that answers it, so each operation has only the answers
  to its own errors, even if one function answers all of them.
- `operationId` is the function that only this line calls, or else the method and the path.
  It is what clients name their functions after.
- Comments above a line and above a record are published, those above functions aren't: they
  are for who reads the code. A field's text is its `description`.
- Fields have the names after `as`. Only `encode` of `luajoon.json` writes the program's own.
  A record used in both ways has two schemas, `Note` and `Note2`.
- `authorization` is a security scheme, not a parameter: OpenAPI ignores a parameter of that
  name. It is `bearer` if the program compares it with a text that starts with
  `Bearer`. It is optional unless the operation can answer 401 or 403.
- Pages are left out, and the command says how many. They aren't an API.
- The warnings appear only for a program that imports `openapi`, and with the command.
- It is 3.2 for every program: the first version with a place for `QUERY`, and otherwise 3.1 with additions.
  Tools that read only 3.1 may refuse it. The schemas are JSON Schema, as `jsonSchema` gives, which 3.0 couldn't hold.
- The compiler writes the description into the output as a module, `luajoon.description`, so
  that nothing is worked out while serving.
- `tests/modules/api` reads its own description with `import ... from "own"` and asks itself
  through that client, so the two directions fit each other.

## Cached functions

`cached fn card(title: string): Picture with { max = 500 }` keeps its answers.

- **The compiler checks that it is right to keep them.** With a cache by hand, a program that forgets
  a part of the key shows an old answer, and nothing points at the mistake. Here the key is
  everything that the function is given, and a function that depends on anything else is an error.
- **It is a word before `fn`**, and not a function such as `cached(500, fn ...)`, because the check needs
  the whole function in view, and a wrapper could be given any function value.
- **What is checked:** every name that the function uses, then everything that those use, across modules. So
  mentioning `now` is as bad as calling it, which also covers functions that are passed on. Methods, operators, checks on fields that `as`
  and `fromJson` run, own derives, and the records behind an interface count as well.
- **`pure` is opt-in for Lua and Rust**, where the compiler sees nothing. A function without it is refused, and the
  message says where to write it. The library's own have it where it is true. It also covers the methods of
  what a function returns: a `Set` changes, but only for whoever has it, while a `Cache` reads the clock, so `newCache` isn't `pure`.
- **Printing and logging are refused**, though they don't change the answer, because they would only happen
  the first time. So would a change to an argument, but that can't be seen from outside either way:
  the function gets copies.
- **Copies on the way in and out**, so that `cached` never changes what a program does. A list that is `read`
  can still be changed by whoever has it under another type, which is why only a type that is `read` all the way
  in, records included, is shared. Html and dates never change.
- **A variable that holds a table must be a `const`**, also if its type is `read`: a `local` may be another name for a
  list that changes. The value of a `const` is written into the program, so no other name for it exists.
- **The key is a text with everything in it**, not a hash, so two calls can't get each other's answer. That keeps
  the arguments in memory. A record is compared by what it holds, unlike in a `Cache` or a map.
- **1000 answers unless it says so.** Without a limit, a visitor who tries many addresses could fill the memory. There is no
  time limit: an answer that goes out of date depends on something besides the arguments.
- **Not everything is seen:** `toText` of a record that `encode` or `json` writes is trusted to only look at the record.
- Lua code can pass what the types don't allow, such as a function. Then the function runs, and nothing is kept.

## Functions in Rust

- **Importing `"native.pdf"` reads `native/src/pdf.rs`**, as importing an API's description
  reads that. Nothing is written that could be out of date. `native` is an ordinary crate,
  so `cargo test`, `cargo add` and editors work in it.
- Every `pub fn` is offered, without a mark, because Rust allows no attributes that it doesn't
  know and a macro would need a crate of ours. The mark for a slow function is a comment
  for the same reason. A function that LuaJoon can't call is an error only for whoever imports it.
- LuaJoon reads only the text of the types. Rust's compiler checks the code around the functions
  (the glue) against them, so an alias that looks like another type doesn't compile.
- **One call for everything:** `luajoon_call(number, words, ...)` takes and gives a list of
  64-bit words. The number is a hash of the function's name and types, so a library that
  doesn't fit the program gives an error and not wrong values.
- LuaJIT's FFI makes the call, so the same library works in `luajoon run`, `serve` and
  OpenResty, without the Lua headers. Lua 5.4 has no FFI, and can't call Rust.
- A whole number that doesn't fit the type in Rust, or in Lua (above 2^53), is an error.
- A direct call that takes over 20 ms is logged once in `luajoon serve`, with what to write.
- Slow functions share the 8 threads of SQLite and passwords. In nginx they need
  `thread_pool luajoon threads=8;`, and otherwise hold up the worker.
- Rust can't call LuaJoon, and `async fn` isn't supported: there is no runtime for it in a
  library.
- **With functions in Rust, `luajoon build --program`** writes a crate to `target/luajoon/program/`,
  with the server's source, which `luajoon` contains, and lets Cargo compile it. The first time
  takes minutes, later ones seconds. Without such functions, it needs no Rust; see "Programs in
  one file".
- `syn` reads the Rust. Rama and mlua need it anyway, and its places in the text make good
  messages.

## Programs in one file

`luajoon build --program hello.joon` makes `hello`, for a command-line program or a web app.

- **It is a copy of `luajoon` with the compiled modules at its end** (`src/attach.rs`), as Deno and Bun
  do it. `luajoon` looks at its own end first, and runs what it finds there. That takes no Rust and
  no linker, and about a second. The compiler comes along unused. The runtime isn't attached, since the copy has it.
- **It is a web app if `main` gets to `serve` or `serveAndRun`**, also through functions of its own
  modules. The graph behind `luajoon impact` knows. Then it takes the options of `serve`; otherwise all
  arguments belong to the program, and `main` runs once.
- **It runs on the Lua in `luajoon`**, as `luajoon serve` does, not on the installed one that `luajoon run` prefers.
  Fibers, files, SQLite, Postgres and mail are the same, but Lua libraries in C don't load, since they
  need functions that `luajoon` doesn't show them. `luv` is an error while building: its loop would never run.
  Such programs still work as Lua files, with `luajoon build`.
- **What runs once keeps no connections to SQLite** (`host.once`), unlike a server. They would have missed that
  another one of its databases had changed the file, or that the file was removed.
- Lua files with a `.d.joon` are included; what those load themselves isn't. SQLite is loaded from the
  system by the module that uses it, and the system's C library must not be older than the one that
  `luajoon` was built with.
- It goes where the command runs, unless `-o` names a directory. A file of that name is
  replaced only if it is a program for this system, so that no script or text is lost.
- `strip` cuts off what is attached, and leaves a `luajoon`. The compiled Lua can be read in the
  file, so it is no place for secrets.

## Other programs

`run` of `luajoon.process` starts another program and waits for it (`server/src/commands.rs`).

- **There is no shell in between.** With one, a file name with a space or a visitor's text with `;` in it would be
  read as code. Who needs a shell starts `sh`, and sees that they do.
- **A status other than 0 is an error**, so that nobody overlooks a failed command. For programs such as `grep`, whose
  1 is an answer, `CommandError` has the `code`.
- **Messages and traces name the program, never its arguments**, which may be passwords. A message has the last line
  that the program wrote as a problem, since that mostly says what is wrong.
- **An interrupt stops it with all that it has started**: SIGTERM for its whole session, and SIGKILL after 5 seconds. The
  interrupted code goes on only when they have ended, so a cleanup can delete their files.
- **It has no terminal, unless `show` is set.** Then a program that asks for a password fails, instead of waiting for an
  answer to a question that nobody sees. With `show`, it shares the terminal and Ctrl+C reaches it directly; an
  interrupt then stops only the program itself.
- It has the environment of the program that starts it, with its settings and secrets, as everywhere else.
- `out` and `err` are held in memory, without a limit.
- Only the Lua in `luajoon` has it, as with files and mail. `luajoon run` and `test` choose that one by themselves.

## Projects

- **`src/main.joon` makes a directory a project**, and nothing else does. A file for the project would
  repeat what the directories say. `src/` alone isn't enough, because many people keep all their
  projects in a directory with that name.
- **Commands look only in the current directory** for `src/main.joon`, and then for `main.joon`. Cargo also
  looks further up, but programs open files from the current directory, so it would matter where they were started.
- **`luajoon run add` is an error**, although it could mean an argument for `src/main.joon`: a wrong name of a file
  would then start the program. `luajoon run -- add` is clear.
- **All of `src/` imports from `src/`**, also when a command names a file deep inside, such as
  `src/db/users_test.joon`. Otherwise `users.joon` could be `"users"` for its test and `"db.users"` for all others.
- **A module in `tests/` with the name of one in `src/` is an error** where a test imports it, since a test of the wrong
  module could pass. `src/` can't import from `tests/`: it would work in tests and not in the program.
- **Migrations and schemas** are looked for next to the module, as before, and then beside `src/`, where
  `luajoon migrate` makes them. So `from "migrations"` is right in every module. CSS stays next to its module.
- **`const` reads from the project's directory**, as `readFile` does when the program is started there.
- `build --program` names the program after the project, since `main` says nothing.
- `luajoon new` makes only what a first page and its test need, and no git repository.

## Values worked out while compiling

`const primes = sieve(1000)` runs `sieve` while compiling and writes its result into
the Lua.

- It is one name at the top of a module, with any expression. It can use imports,
  every function of the module, and constants above it. What a program sets up as it
  starts, such as a `local`, doesn't exist yet, so using one is an error.
- It may fail, unlike other code outside functions. The failure is an error in the
  program: `` `config` can't be worked out: it fails with `JsonError`: ... ``.
- The value must be a tree of data or HTML. Functions, metatables and tables that
  contain themselves can't be written as Lua.
- What only constants use, functions and imports, isn't in the program.
- Numbers are worked out by LuaJIT. Whole numbers above 2^53 can differ from what
  Lua 5.4 would give, and `4 / 2` is written as `2`.
- The editor checks a `const` like other code, but doesn't run it.

## Code that runs in the compiler

`src/sandbox.rs` runs it in LuaJIT through `mlua`, without its compiler to machine code,
which would never stop to count steps. A library's code runs when a
program that uses it is compiled, so it gets very little:

- No `os`, `io`, `debug`, `load` or `string.dump`, and no compiled Lua.
- `readFile` only reads text files in the directory of the program's first file, also
  through links. Nothing can be written. There is no network.
- 200 million steps, 10 seconds and 512 MB. Catching the error doesn't help. One
  thing isn't limited: a single call of a Lua function in C, such as `string.find`
  with a pattern made to be slow.
- `math.random` gives the same numbers each time, so that compiling twice gives the
  same program.

## Own derives

A record can derive any imported function like
`fn Form<T>(shape: Shape<T>): Forms<T> fails DeriveError`. The fields of the record
it returns become members, such as `Signup.fromForm`.

- There is no new kind of declaration, and derives don't write code as text. They are
  checked once, in their own module, like other functions.
- The function runs twice: in the compiler, where a `DeriveError` is an error at the
  field it names, and when the program starts, to make the members.
- It must come from another module, because members are made before the module's own
  functions exist.
- `title: string with { max = 80 }` gives a field options. An option that nothing asks
  for during compiling is an error, which catches misspelled ones. So a derive asks
  for all of its options up front.
- `field.kind` is an enum, `FieldKind`, so a `match` on it notices a kind that is forgotten.
  What only some kinds have is in their case, such as `ChoiceField { texts }`. The names end
  in `Field` because a library imports them beside types such as `Date` and `Secret`.
  `field.wanted` says what a field takes in words, for messages.

## Checked CSS

`styles Card from "card.css"` reads an ordinary CSS file next to the module.
`Card.mainTitle` is the class `.main-title`, and a misspelled one is an error.

- Classes get the file's name in front, `card__main-title`, so files can't clash. So
  do animations. Elements, ids and variables such as `--ink` stay as they are, and
  `:global(.name)` keeps a class as it is.
- `Card.title` is a plain string that the compiler fills in.
- A class that no code names is a warning, because it does no harm. The editor
  doesn't show it.
- Browsers skip what they don't understand without a word, so missing braces and
  semicolons are errors. A property is an error only if it is one letter off a known
  one, because new properties appear all the time.
- Each module adds its CSS when it is loaded, after that of its imports. The app
  sends all of it as one file with `stylesheet()`. `stylesheetUrl` puts a number in
  the address that changes with the CSS, so browsers can keep the file.
- `@import` is refused. `style="..."` in HTML isn't checked.

## Web pages and logins

- There is nothing special for middleware. It is a function that takes what comes
  next, as `loggedIn` in `examples/bookmarks/app.joon` does:
  `fn loggedIn<fails e, needs r>(req: Request, next: fn(user: User): Response fails e needs r)`.
- `luajoon.web` has forms, cookies, redirects and `sameSite`. Cookies always get
  `HttpOnly` and `SameSite=Lax`. `sameSite` goes by `Sec-Fetch-Site`, or else
  `Origin`, so forms need no hidden tokens.
- **What another website sends is refused** without the app asking, if it can change something. `serve`
  does it, which also covers programs without a `route`. `route` does it once more for its own line, so that a test without
  `serve` sees it, and because `POST /hooks/admin` can be closed next to `POST /hooks/:id` with `from`.
  A module tells `serve` its lines with `from` when it is loaded, so what follows `from` can't belong to a function.
- **`from "https://..."` is on the line of the `route`**, where a reader sees it, and names each website. There is
  no word for all of them, since on the wrong line that would switch the check off for everyone. A website that hides its name
  (`Origin: null`, as with `Referrer-Policy: no-referrer`) can't be allowed, because every website can do that.
- A request that says nothing about its
  website is let through: every browser of today says it, and only browsers have a visitor's cookies.
  So webhooks need no mark. What needs one is a form that another website's page sends.
- Another subdomain counts as another website, since someone else may have it, unless the line says `from site`.
- **`newSite(address)` makes a `Site`, a value and not a setting of `serve`.** The cookie and the line of a `route` that
  need it name it, so nothing is shared by accident, and forgetting it is an error or a refusal instead of a hole.
  It is made at the top level because both are read before there is a request. With a wrong address nothing works and the log says why, instead of only logins failing.
  The address isn't in the code, since it differs between a computer at home and the real site.
- **`from site` is on each line** rather than for all of them once there is a `Site`. Mostly a page sends to its own subdomain, so few lines need it.
- It goes by `Origin`, which has to have the same `https://` and port. `Sec-Fetch-Site: same-site` isn't enough: it also covers
  names of the same domain over http, where anyone in between can answer. A subdomain that hides its name
  is refused too, since `Origin: null` with `same-site` could also be a frame that shuts someone else's page in. The log says what to change.
- **`localhost` is refused as a site.** Browsers treat it like `com`: a cookie for all of it isn't
  shared, and `ann.localhost` is another website for it. `writers.localhost` behaves as a real domain does.
- `with { domain = site }` takes the `Site` and no text, so that the cookie, the links and the forms can't mean different names.
  A plain `setCookie` can't share, because `clearCookie` would then have to be told too, and otherwise clear nothing.
- A cookie that was set before it got a `domain` stays in the browser beside the new one, and `get` may find the old one. Give the cookie another name then.
- `subdomain` gives nil for a foreign name and doesn't refuse it, because servers in front ask by number whether the app is up.
- `site:url` can't be checked against the routes of the right subdomain: which `route` answers which name is ordinary code.
- **`prefetch` is a word on the line of the `route`**, not a list of addresses in the page. The address is then written once, and whoever reads the line sees
  that it runs before anyone has clicked. `serve` holds other lines back, also when another website or the browser itself wants to load them early.
- **What changes something is an error and no warning**, without a way around it: a page that isn't loaded early is only slower.
  That also refuses a page that fills a cache in Redis; `cached fn` and `newCache` are fine. The compiler can't see
  a change that a function in a variable or behind an interface makes, one inside a SQL function, or a variable of a module that is set.
- **Counting is left to the open page.** A browser that shows a page that it has loaded early doesn't ask the server again, so the server can't know,
  and a page that is loaded as the mouse button goes down also says `prefetch`.
- **Browsers keep such pages for five minutes**, and Chromium and WebKit show them even after a cookie has changed (tried in 159 and 26.6). So:
  `Clear-Site-Data` after each change, which holds for all tabs, but only for the one subdomain that sent it. For the others, a script takes the rules away and
  puts them back when the visitor returns to the tab, and every 30 seconds, since that makes Chromium forget. That is why
  `prefetchLinks` is a script and not only the rules. WebKit doesn't forget then, so the script asks `serve` for a `Clear-Site-Data` if a link was pressed
  without going there. That request has the header `LuaJoon-Forget`, and the program doesn't get it.
- Without a mouse, only pressing a link loads it (`conservative`). With `moderate`, Chrome on phones loads links that are merely in sight.
- Prerendering, which also runs the page's scripts early, is refused. It would connect streams and count visits before a click.
- **Cookies get `Secure`** in `serve`, since `setCookie` doesn't have the request. That covers every
  `Set-Cookie`, also one that the program writes itself.
- **`cookie theme: Theme = Dark`** is a declaration, like `signal $count = 0`, so that the name is written once. It makes
  an ordinary variable, a `Cookie<Theme>`, which is why `get` and `set` are methods and not more syntax. `cookie` starts a
  declaration only before a name on the same line, so the function `cookie(req, "name")` stays.
- A value that doesn't fit is the default and no error: the visitor can't do anything about an old or broken cookie.
- Its type has to be written. `= Dark` alone would make it a cookie that can only be `Dark`.
- The default is a function in Lua, called each time, because a visitor's request could otherwise change a record that
  the next one gets.
- `with { days = 365 }`, like `domain`, belongs to the declaration, since a cookie that lasts longer in one place than in another is a mistake.
  More than 400 days is refused because browsers shorten it without a word.
- Statements that drop the response of `set`, `clear`, `setCookie` or `clearCookie` are errors, because they look as if they changed
  the page.
- Cookies aren't signed. The type says what a value can be, not who wrote it.
- **`Request.https`** is true if `X-Forwarded-Proto` says so and comes from a server that `--proxy` names, or from this
  computer. The second is so that forgetting `--proxy` doesn't leave cookies unprotected. If a server on this
  computer passes on what a visitor made up, only that visitor's own cookies change. In OpenResty it is nginx's own https,
  or the header from this computer or from whoever `set_real_ip_from` names.
- `luajoon.auth` hashes passwords with Argon2id, on threads. A session is a random token, of
  which the app keeps only a digest.
- The numbers for Argon2id are those that OWASP recommends first: 19 MB, 2 passes, 1 lane. The hash is
  the usual text (`$argon2id$v=19$m=19456,t=2,p=1$...`), which other languages read too.
- `luajoon serve`, `run`, `test` and `build --program` do all of it in Rust (`server/src/secrets.rs`),
  so they need no OpenSSL. `run` and `test` use the server's Lua for a program with
  `luajoon.auth`, as for Postgres. `--lua` still chooses another one.
- OpenResty and LuaJIT by itself use `libargon2`, the library of Argon2's authors. OpenSSL has
  Argon2id only since 3.2, and Ubuntu 24.04 has 3.0. Without the library, passwords are an
  error that names it. They don't fall back to scrypt, so that every new hash is Argon2id.
- LuaJoon first used scrypt. `checkPassword` still takes those hashes, so that nobody is locked
  out. They stay as they are until the app hashes the password again.
- An app limits guesses with `luajoon.limits`. `examples/bookmarks` counts them for each
  address and not for each name, since anyone could lock out the owner otherwise.
- A list of all requests is the job of the server in front.
- `fetch` takes a `limit` for the size of an answer. It has none by itself.

## Admin pages

`Blog.admin(req, { password = ... })` is borrowed from Django's admin. `src/check/admin.rs` describes the
tables to the runtime, and `runtime/luajoon/admin.lua`, `admin_rows.lua` and `admin_html.lua` do the rest.

- It is a function that answers a request, not a server or a command, so that the app decides where
  it is, and it has the app's connections. It is a member of the database, since the
  compiler has to know the tables. Programs that don't call it don't load it.
- There is one password, from the settings, as for the database itself. Logins of the app's own users would
  need to know which table has them, and a mistake in the app's roles would open every table. An app
  that wants more, such as a list of addresses, checks it before it calls `admin`.
- The password isn't hashed, since the settings hold it as it is. It has at least 12 characters, and an address
  has 5 tries in 15 minutes. Digests are compared, so that the time says nothing.
- Sessions are on the server: in the shared memory of `luajoon serve`, or nginx's `luajoon_limits`, which the limit
  for guesses needs anyway. A restart, a new password or an hour without a request ends them, and 12
  hours always do. The app's database gets no table for it.
- Without a login, every address gives the login page, so it doesn't tell which tables exist.
- The pages have no scripts, and their `Content-Security-Policy` allows none, so a text in a row
  can't run anything even if a mistake let it through as HTML.
- What is secret goes by the column's name. That misses some, so `hide` adds more, and any value that looks
  like a password hash is masked whatever its column. Columns of passwords can't be shown at all.
  A secret column can't be searched, sorted or filtered either, since the order alone would give it away.
- `hide` and `show` are choices of texts, so a renamed column is an error where it is named.
- Values travel as texts, in both directions, so that no digit of a large number and no part of a time is lost.
- Only what was changed is written. Each form has a digest of what each column was, so that a change that
  someone else made meanwhile isn't overwritten but shown.
- Before deleting, the page says what else goes, by the `ON DELETE` of the tables that refer to the row.
- The log says which row and which columns were changed, without the values, but not by whom, since there is one password.
- Tables are counted up to 1000 rows, and a reference is a list to pick from up to 200. Counting a large table is slow
  in Postgres.
- The description of the app's API leaves the pages out, like other HTML.
- Not there yet: several users with rights of their own, uploads, and changes to many rows at once.

## The command line

- LuaJoon is mostly written by coding agents, so an error should be enough to fix the
  program with, without another look at the documentation.
- **Every mistake at once.** Habits from other languages, such as `!=`, `x += 1` or
  `let`, are errors that say what to write. The compiler goes on as if that had been
  written, and checks the types too. After any other mistake it goes on at the next
  declaration that starts a line without indentation.
- Indentation never changes what a program means. It only helps to say which block lacks
  its `end`.
- A name that doesn't exist gets a note with the closest one, the import it needs, or
  what it is called here (`xs.length` is `#xs`). `src/check/hints.rs` has the lists.
- **`luajoon run`** compiles to one file in the system's temporary directory, which
  removes itself when it starts. Traces name the `.joon` files.
- **`assert` and `test "name" ... end`** are how tests are written. Before, a test was a program whose
  comments said what it prints. A comment looks as if it did nothing, a wrong one was easy to miss, and
  what a function returns had to be printed first.
  - `assert` is Lua's own name, so there is no second one to learn, and it shows the values since the compiler
    writes the code around it. Libraries need `assertEquals` and the like for that.
  - It isn't only for tests. A defect in a running program says more this way too.
  - `a and b` is split, since `assert(user ~= nil and user.age == 3)` is the usual way to look into
    something that may be nil. A message that is worked out isn't split, as it would be worked out for each part.
  - Two tables aren't compared by what they hold. `==` in `assert` would then mean something else than elsewhere.
    The message says when that is what went wrong.
  - Tests have names in quotes, not names of functions, since a sentence says better what should be true.
    `test` is no keyword, so functions can still have that name.
  - They run one after the other in one program. A fiber for each at once would be faster, but tests share what
    the file has at its top.
  - A file has a `main` or tests. With both, it would be unclear which of them `luajoon run` starts.
    Benchmarks and small checks keep using `main`.
  - Tests in modules next to the code, as in Rust, were left out: they would have to be removed from the program.
    So far, an imported file's tests are only checked.
  - `printed` is a function of the library, for what a program prints. It goes by fiber, so it
    doesn't mix up what others print meanwhile. `io.write` isn't caught.
  - The compiler's own tests are programs that `assert` too, and `tests/watch.lua` fails them if one of their
    asserts never ran, which a list of expected lines would have noticed. Only programs that
    must not compile still say so in comments (`--!`, and `--~` for warnings): nothing in them can run.
- **`luajoon test`** stops a file after 60 seconds.
- **`forAll`** of `luajoon.samples` makes up data, as `Arbitrary` and `it.prop` do in Effect.
  - It is a function in an ordinary test, so there is nothing new in the syntax. Its types say
    what to make up; `src/check/samples.rs` describes them, in the way that `json` has.
  - Values are made from a list of whole numbers, and only that list is made smaller, as in
    Hypothesis. So no type needs code for that, and what comes out still fits the rules and
    went through `sample`, like any other value.
  - `sample` belongs to the type, like `fromText`, since a record can be deep inside another.
    An opaque record needs one in its own module too: made from any fields, it would break
    tests with values that can't exist.
  - A new seed for each run finds more over time. The price is that a test can fail without a
    change, so the message says how to repeat it.
  - One seed is for all calls of `forAll` in a run. Each starts from it anew, so the same data
    comes back when tests before it have changed.
  - The random numbers are our own, since those of LuaJIT and Lua 5.4 differ.
  - Strings are always valid UTF-8, and numbers never NaN or infinite, as in JSON. Without a
    rule, numbers end at 32 bits: with larger ones, any test that multiplies would fail only
    because doubles are rounded.
  - A `check` or pattern is met by trying up to 20 values. A pattern is read to make texts that
    fit it, so that only `%f` and rules on the length leave much to chance.
- **`luajoon bench`** measures programs called `bench.joon` or `..._bench.joon`, with
  `bench(name, body)` from `luajoon.bench`. It is a function and not syntax, so `body` can
  fail and use services like any other.
  - Each program runs ten times on each Lua, because LuaJIT compiles the same code
    differently from one process to the next. The result is the middle of the ten.
  - It counts the processor's time (`os.clock`), the only fine clock in plain Lua.
  - Between samples it times a fixed piece of work, and compares by how many times longer
    the body took. A shared machine changes speed by a third within seconds. Without this,
    code that hadn't changed was sometimes called "1.46x faster". The seconds shown are
    for the fastest speed seen.
  - It says "faster" or "slower" only from 10% on, and when a Mann-Whitney test rules out
    chance. On a noisy cloud machine, the same code measured again was mostly
    within 8%, but up to 20% off on LuaJIT, which the test took for chance.
  - Results are kept only with `--save`, beside the program, so that running it twice
    doesn't lose what to compare with. Being slower isn't a failure.
- **`luajoon doc`** shows the declarations in `lib/`, so it can't be out of date. The
  examples in `docs/GUIDE.md`, which `luajoon guide` prints, are run by the tests.
- **`luajoon impact`** answers from what the checker found, never from the text. So that
  an agent can act on the answer without opening files, it shows the line of each use,
  and it stays short: past 40 places it only counts.
- What a new error or service would do is found by checking the program with a made-up
  one, again and again until no signature changes (`src/check/probe.rs`). Errors that the
  program had before are left out.
- Code that stands in for a service's member reaches whoever uses the member. Stand-ins
  in tests don't, since programs don't run them.
- `impact` and `map` look at every program below a directory: files with a `main` first,
  then what none of them imports. A program with errors gets an answer too, with a note.
- `map` shows only names once every signature would take more than 150 lines. It isn't
  meant to be read before every task: a graph helps with "what does this reach", and
  hardly with finding things.

- `coroutine` is refused, with what to use instead. Fibers are coroutines underneath, so
  a `yield` of the program's own would reach the runtime. It is an error and not a
  warning for that reason. A Lua file with a declaration can still use them inside.
- **`--strict`** makes `check` and `build` fail for warnings. It is a flag and not a
  setting, since there is no project file, and whoever writes the command decides. A
  warning is only for what works but is probably a leftover, or much slower than it has to be; what can't work is an error.
- `test` has no `--strict`, because a test can load a part of a program, whose CSS then
  looks unused.

## Windows

- `examples/start.nu` starts a web example. It writes an `nginx.conf` of its own,
  because OpenResty has no threads there and doesn't find its Lua libraries.
- CI doesn't run on Windows; Ari had that job removed. In its last runs the compiler's tests
  passed and the bookmark manager worked, but the poll didn't answer, for a reason not found.
  `tests/openresty.rs` and the test of Ctrl+C run only on Unix.
- The task runner in `examples/tasks` needs `/bin/sh`, so it doesn't run there.
- Paths in messages have the kind of slash that the entry file was given with.

## Language server

- Every change checks the open files again from scratch. The largest example takes
  about 30 ms in a debug build, so there is no incremental checking.
- An open file is checked as if it were the program's entry point. Its imports
  are looked up from the nearest directory where all of them exist.
- While a file has a syntax error whose meaning isn't clear, only syntax errors are shown
  and hover is empty.
  Completion still works, by filling in what is missing around the cursor.
- JSON and the protocol are written by hand, to stay free of dependencies.

## Lua output

- `f(x)?` is just `f(x)`, since an error leaves the function by itself. It costs nothing.
- `match` and `expect` give the function and its arguments to `rt.try`, so that no closure is
  made for each call. The arguments are worked out before, outside of it.
- `Ok user => user` writes the value straight to where the `match` goes, without a variable.
- Functions used before their definition are declared on the first line.

## Known gaps

- A variable defined by calling a function can run code that uses a function
  defined further down, which is still nil then. The compiler doesn't notice.
- On Lua 5.4, `4 / 2` prints as `2.0`, and on LuaJIT as `2`. Both are a `number`;
  `math.floor` and `as integer` give a `2` on both.
- LuaJIT writes a number from 10^14 on as `1e+14` when it becomes a text, also an `integer` in an address.
  `("%.0f"):format(id)` has all the digits. JSON and queries do that by themselves.
- Without luv, `sleep` and `timeout` keep the CPU busy while they wait, because
  plain Lua can't sleep, and reading a file holds up other fibers.
- Entries whose key is worked out, such as `xs[i + 1]`, aren't narrowed. Copy them to a local.
- Something started in an outer scope can outlive a `provide` it was started in,
  and use a service whose layer has already been released.
- A file with a mistake whose meaning isn't clear, such as a missing `end`, has only its
  syntax checked until that is fixed.
