# LuaJoon

A typed Lua dialect with effects (`.joon` files): a compiler in Rust that emits
plain Lua, and the Lua runtime library its output calls. The runtime was
previously planned as "Leffect".

New to the language? Read `docs/GUIDE.md` first. It is what `luajoon guide` prints, for
agents that write programs in LuaJoon, so keep it short and up to date.

`docs/SPEC.md` is the reference for the language, so change it together with the
language. The tests run its examples. `docs/DECISIONS.md` records why things are so, and
details; add to it when you make another choice.

## Status

| Part | State |
|---|---|
| Compiler steps 1 to 4 (parser, types, effects, declarations) | Done |
| Typed layers (`layer`, `provide a, b in`) | Done |
| `derives Json, Row` on records | Done |
| Rules on fields (`age: number with { min = 0 }`) | Done |
| Whole numbers (`integer`), also in routes (`/posts/:id(integer)`), checked SQL, JSON and forms | Done |
| JSON Schema of records (`Note.jsonSchema()`) | Done |
| Records that are text outside (`derives Text`) | Done |
| Checked SQL (`database Notes from "schema.sql"`) | Done |
| Checked Postgres (`database Blog from postgres "migrations"`) | Done |
| Migrations like sqlx's, for both (`luajoon migrate`, `luajoon database`) | Done |
| Admin pages for the tables of a database (`Blog.admin(req, { password = ... })`) | Done |
| HTML in code (`<p>{text}</p>`) | Done |
| Typed routes (`route req { GET "/notes/:id" => ... }`), also with forms (`POST "/notes" (new: NewNote) => ...`) | Done |
| Clients from OpenAPI files (`import { getPet } from "pets"`) | Done |
| The program's own API as OpenAPI (`luajoon openapi`, `openapi()`) | Done |
| Functions in Rust (`import { render } from "native.pdf"`) | Done |
| Programs in one file, for the command line and the web, without Rust unless they have functions in it (`build --program`) | Done |
| Values worked out while compiling (`const table = build()`) | Done |
| Functions that keep their answers (`cached fn card(title: string): Html`), checked to depend on nothing else | Done |
| Own derives (`derives Form`, where `Form` is a function) | Done |
| Checked CSS (`styles Card from "card.css"`) | Done |
| Enums, with fields and methods in their cases, choices of texts, and `match` | Done |
| `match` that looks into fields, with conditions, numbers and booleans | Done |
| Copies with changes (`User { ...user, age = 3 }`), pipes (`x \|> f(a)`), `newtype UserId = string` | Done |
| Opaque records, which only their own module can make (`opaque record Email { ... }`) | Done |
| Methods, interfaces, operators, `read` fields and lists | Done |
| Methods of lists and iterators (`posts:filter(f):map(g)`), and `for post in posts do` | Done |
| Several results, `...args`, defaults, `+=`, `continue`, `` `Hi {name}` `` | Done |
| Calls that can fail: `f()?`, `match f() { Ok v => ..., NotFound e => ... }`, `f() expect "why"` | Done |
| Tests with names (`test "a post is gone" ... end`), and `assert`, which shows the values that differ | Done |
| Projects (`src/main.joon`, `tests/`, and `native/` and `migrations/` beside them), and `luajoon new my-app` | Done |
| For agents: `run`, `test`, `doc`, `guide`, `--json`, hints in errors | Done |
| What a change would reach (`luajoon impact`), and an overview (`luajoon map`) | Done |
| Tests that make up their own data (`forAll(fn(user: User) => ...)` of `luajoon.samples`), and show the smallest that breaks them | Done |
| Benchmarks (`luajoon bench`, `luajoon.bench`) | Done |
| Language server (`luajoon lsp`) | Done; not packaged for any editor |
| `luajoon serve`, a server in Rust: one Lua for each core, with the waiting in Rust | Done |
| `luajoon dev`: saving a file refreshes the browser, which also shows compile errors | Done |
| Web apps (`luajoon.server`, `luajoon.json`), for `luajoon serve` first and OpenResty as the fallback | Done |
| Web pages (`luajoon.web`, `luajoon.auth`): forms (`derives Form`), cookies, passwords | Done |
| Cookies with a type (`cookie theme: Theme = Dark with { days = 365 }`, then `theme:get(req)` and `theme:set(page, Light)`) | Done |
| Safe without asking: `Secure` cookies over https, and changes from other websites refused, except from those that a route names (`from "https://pay.example.com"`) | Done |
| Subdomains (`local site = newSite(...)`, `site:subdomain(req)`), with a cookie that they share (`with { domain = site }`) and forms between them (`from site`) | Done |
| Pages that load before the click (`GET "/posts/:slug" prefetch => ...` and `{prefetchLinks()}`), refused for lines that change something | Done |
| Streams, and pages that change while open (`luajoon.datastar`), with checked attributes | Done |
| Code in the browser (`signal $count = 0`, `data-on:click={$count += 1; post("/votes")}`), so far only expressions, changes of signals and requests | Done |
| Counts of requests, errors and times in `luajoon serve --metrics`, and those of the program (`luajoon.metrics`) | Done |
| Sending logs, traces and metrics by OpenTelemetry's protocol (`OTEL_EXPORTER_OTLP_ENDPOINT`), and keeping a share of the traces | Done |
| Logs and traces (`luajoon.log`), settings and secrets (`luajoon.config`) | Done |
| How stable everything in `lib/` is (`unstable extern module`, `stable fn`), shown by `luajoon doc` | Done |
| Sets, ordered maps, queues, priority queues and caches, also with a time limit and loading once (`luajoon.collections`) | Done |
| Channels between fibers (`luajoon.channels`), with a size and `close` | Done |
| One question to a database for many who ask for one thing each (`batched` in `luajoon.std`), and a warning for loops that ask one by one | Done |
| Dates, times and zones (`luajoon.time`), also as fields and columns | Done |
| Schedules (`luajoon.schedule`), jobs that outlast the program (`luajoon.jobs` in SQLite, `luajoon.postgres_jobs`), background work in `luajoon serve` | Done |
| A clock for tests that jumps instead of waiting (`luajoon.test_clock`) | Done |
| Limits that all visitors share (`luajoon.limits`), and limits for each address in `luajoon serve` | Done |
| Messages for all who listen (`luajoon.pubsub`), also between servers (`luajoon.postgres_pubsub`) | Done |
| Mail (`luajoon.mail`): written like a page, by SMTP, to a file, or shown by `luajoon dev` | Done |
| Files (`luajoon.files`): forms with files, pictures made smaller, and storage on disk or S3 | Done |
| Running other programs (`luajoon.process`) | Done |
| Clients (`luajoon.http`, `luajoon.redis`, `luajoon.sqlite`, `luajoon.postgres`, `luajoon.shared`) | Done |
| Runtime M0 to M4 (effects, services, fibers, scopes, layers, luv) | Done |

What comes next is undecided. Not planned: a formatter, classes and metatables, a block that
handles the errors of all its statements, concurrency syntax.

## Layout

```
src/lexer.rs, parser.rs, ast.rs   text to syntax tree
src/html.rs                       the part of the lexer that reads HTML in code, and its rules
src/check/                        types and effects; mod.rs explains the passes, matching.rs has `match`, cover.rs whether its cases cover everything, members.rs methods, interfaces and operators
src/check/attempt.rs              calls that can fail, and `?`, `match` and `expect` after them
src/check/lists.rs                methods of lists and iterators, which lib/lists.d.joon declares
src/check/cast.rs                 what `x as T` checks, and types it refuses
src/check/cached.rs               what a `cached` function may use; runtime/luajoon/cached.lua keeps the answers
src/loops.rs                      warns of questions to a database that a loop asks one by one
src/prefetch.rs                   refuses `prefetch` on a line that changes something; add what changes something in `lib/` to its list
src/check/cookies.rs              what a `cookie` can hold; `web.typed` in runtime/luajoon/web.lua reads and writes it
src/check/samples.rs              what `forAll` has to make up; runtime/luajoon/samples.lua does, and makes it smaller
src/emit.rs                       syntax tree to Lua, keeping line numbers
src/emit/fuse.rs                  writes chains of list and iterator methods as one loop
src/sql/                          reads a schema or migrations and types queries; queries.txt has examples, postgres.txt those for Postgres
src/check/admin.rs                what the admin pages know of the tables, and which columns are secret; runtime/luajoon/admin*.lua make the pages
src/migrate.rs, migrate.lua       `luajoon migrate` and `database`; runtime/luajoon/migrations.lua has the rules
src/datastar.rs                   reads Datastar's attributes, and compares them with the routes and signals
src/browser.rs, check/browser.rs   turns LuaJoon in attributes into JavaScript, and checks it; runtime/luajoon/browser.lua is what that calls
src/css.rs                        reads a CSS file and names its classes
src/openapi.rs                    turns an OpenAPI description into LuaJoon source
src/describe/                     describes the program's own API as OpenAPI; answers.rs follows a request, shapes.rs names the types
src/native/                       reads Rust functions, writes the code around them and runs Cargo; mod.rs explains it
src/sandbox.rs, sandbox.lua       runs LuaJoon code inside the compiler, for `const` and own derives
src/project.rs                    finds, checks and compiles modules
src/layout.rs                     where a program's modules, tests, Rust and data are: in a project with `src/`, or next to each other
src/new.rs, new/                  `luajoon new`, and the files that it writes
src/run.rs, doc.rs                `luajoon run`, `test` and `doc`
src/serve.rs                      `luajoon serve`, which gives the program to server/
src/attach.rs                     `build --program`: puts a program at the end of a copy of `luajoon`, which runs it
src/dev.rs                        `luajoon dev`, which looks for changes; server/src/dev.rs swaps the program, and dev.js runs in the page
server/                           the web server, a package of its own; lib.rs explains its parts
src/graph.rs, impact.rs           what uses what in a program, for `luajoon impact` and `map`
src/check/probe.rs                checks a program as if a function had a new error or service
src/check/rules.rs                rules on fields; runtime/luajoon/rules.lua applies them, and schema.lua describes them
runtime/luajoon/testing.lua       runs `test` blocks; assert.lua says what a failed `assert` shows
src/bench.rs                      `luajoon bench`, which measures with runtime/luajoon/bench.lua
src/check/hints.rs                what an error suggests to write instead
src/lsp.rs, check/facts.rs        language server, and what the checker notes for it
lib/*.d.joon                      declarations for Lua and the runtime's modules
runtime/luajoon/                  the runtime; lang.lua is what output calls
spec/                             runtime tests (busted); helper.lua runs effects on a virtual clock
tests/                            compiler tests; programs.rs explains them, watch.lua finds asserts that never ran, lsp.rs plays an editor, cli.rs, project.rs and impact.rs run the command
examples/                         users/ is the one in the spec; tasks/ is a task runner for the command line; links/ is a web app with Redis; bookmarks/ is a larger one, with logins, SQLite and pages; poll/ is a page that changes for everyone, with Datastar; goat/ is a playable lesson, drawn and checked on the server; album/ takes and keeps pictures; markdown/ uses a Rust library
```

## Commands

```sh
cargo test --workspace          # needs luajit and lua5.4 on the PATH
cargo clippy --workspace --all-targets
cargo fmt --all
luajit /usr/bin/busted          # runtime tests; run with both Luas
lua5.4 /usr/bin/busted
```

On Debian and Ubuntu: `apt install luajit lua5.4 lua-busted lua-luv`.

`tests/postgres.rs` starts a Postgres of its own, and is skipped without the package `postgresql`, unless `CI_POSTGRES=1`.
`tests/luajit/` needs `libsqlite3-0`, `libssl3` and `libargon2-1`. `tests/openresty.rs` is skipped without
nginx, and its Redis tests without `redis-server`. `tests/browser.rs` needs node, and for its real page Playwright; `CI_BROWSER=1` makes it fail without. `tests/dev.rs` changes programs under `luajoon dev`. `tests/serve.rs` runs the same programs with
`luajoon serve`; give a new feature of the web runtime a test in both. To run it all, install
`luajit2 nginx libnginx-mod-http-lua lua-resty-core redis-server openssl libargon2-1`. `tests/native.rs` makes one program only with `CI_PROGRAM=1`, since that takes minutes. `luajit2` is OpenResty's
LuaJIT: it replaces `luajit`, and everything else runs on it too.

GitHub keeps compiled libraries between runs; `.github/workflows/ci.yml` explains how. The first run
after `Cargo.lock`, a `Cargo.toml` or Rust's version changes is slower.

GitHub doesn't run `tests/openresty.rs`. When you change the web runtime or anything else it
covers, run `CI_OPENRESTY=1 cargo test --test openresty` yourself; the variable makes it fail,
and not skip, when nginx is missing.

## Compiler rules

- Every statement is emitted on its source line. Lua's error messages rely on it.
- An error says what to write instead, wherever the compiler can know. When you write
  LuaJoon and an error doesn't help, improve the error too.
- Report an error once. Give anything already wrong the type `Bad`, which fits
  everywhere.
- A new check needs a line in `tests/reject/`; new behaviour needs a program in
  `tests/run/`, which runs on both targets. Its `main` asserts what should be true, and prints nothing.
- `mlua`, with LuaJIT inside, and `syn`, which reads Rust, are the only dependencies of the
  compiler. Keep it that way unless another clearly pays for itself. `server/` has its own, and only `web.rs` there uses Rama.
  `cargo build --no-default-features` leaves the server out.
- Code that the compiler runs may come from anyone's library. Whatever the sandbox
  offers it needs a test in `reports_problems_while_compiling`.

## Runtime rules

- **Targets:** LuaJIT 2.1 and Lua 5.4. Write Lua 5.1 syntax plus yieldable
  `pcall`: no `//`, bitwise operators, `<close>`, or integer-only functions.
- **Effect TS (v4) is the reference.** When in doubt, match its behaviour, and
  write specs for the edge cases first.
- Effects are data: tables with an `_op`. Nothing runs until a fiber runs it.
- The run loop is a `while` loop over an explicit stack of frames. It never
  recurses.
- Every wakeup goes through `scheduler:schedule`, so run loops never nest. A
  scheduler has `schedule(fn)`, `after(ms, fn)` returning a cancel function, and
  `now()`. `test_clock.lua` stands in for one, so what is under way outside must go through `expect`, `spawn`
  or `hold`. Whatever asks for the time in another way looks at `clock.running` first.
- Every async operation returns a canceler: a function, an effect, or nil.
- Interruption is a Cause, not a failure, so `catchAll` never sees it.
  Finalizers always run, uninterruptibly, and their errors join the Cause.
- The runtime never throws into user code. On failure or interrupt, the `gen`
  coroutine is abandoned.
- Follow `docs/DESIGN-fibers.md`. Change the document before deviating in code.
- Whatever writes to a log, or shows an error, passes it through `secret.hide`. A client
  for another server is a `log.step`, whose name and fields never hold values. Its last argument says what
  OpenTelemetry calls it: use the names of its semantic conventions, and `luajoon.` only before what they lack.
- Everything in `lib/` is stable, unstable or deprecated: `unstable extern module "..."`,
  or `stable fn ...` before one name in it. New things start as unstable. Nothing is stable
  yet. What becomes so also goes in `tests/stable.txt`, and a test fails when it changes.
- In `lib/`, `pure fn` marks what only depends on its arguments and does nothing else, so that a `cached` function can
  use it. Leave it out if you aren't sure.
- Annotate public functions with LuaLS `---@` types.
