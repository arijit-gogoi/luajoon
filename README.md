# LuaJoon

A typed Lua with effects. The compiler works out which errors a function can
fail with and which services it needs, and emits plain Lua for LuaJIT 2.1 and
Lua 5.4.

```
error NotFound { id: string }
service Db fn find(id: string): string? end

fn getName(id: string): string fails NotFound needs Db
  return Db.find(id) or fail NotFound { id = id }
end

fn main()
  provide { find = fn(id) => id == "a" and "Ari" or nil }: Db in
    print(match getName("a") { Ok name => name, NotFound => "guest" })
  end
end
```

Leave out the `match` or the `provide`, and it doesn't compile.

A layer builds a service from others, and closes what it opened afterwards. List
them in any order, and the compiler wires them together:

```
local database = layer Db => openDb()   -- needs Config and Log

fn main()
  provide database, config, console in
    print(match getName("a") { Ok name => name, NotFound => "guest" })
  end
end
```

An `enum` lists the cases of a type. They have fields and methods, and `match` has to
cover each of them:

```
enum Link {
  Page { title: string },
  Video { title: string, minutes: number },
  Missing,
}

fn Link:label(): string
  return match self {
    Page { title } => title,
    Video { title, minutes } => `{title} ({minutes} min)`,
    Missing => "nothing here",
  }
end
```

`Page { title = "Lua" }` is a plain table with `kind = "page"`, in Lua and in JSON.
Texts work too, as in `type Status = "unread" | "done"`.

Records can have methods and operators, and an interface takes every record that has what
it names:

```
record User { read id: integer, name: string }
fn User:greet(greeting: string = "Hello"): string return `{greeting} {self.name}` end

interface Greeter { fn greet(greeting: string?): string }
fn welcome(...all: Greeter)
  for one in all do print(one:greet()) end
end
```

## Use

```sh
cargo install --path .
luajoon guide                            # how to write LuaJoon
luajoon new my-app                       # make a project with a first page and a test
luajoon check examples/users/main.joon   # report errors
luajoon run examples/users/main.joon     # compile and run
luajoon run --trace examples/users/main.joon   # the same, and show each step with its time
luajoon test examples                    # run every test.joon and ..._test.joon
luajoon test --seed 48213                # with the same made-up data as before
luajoon bench                            # run every bench.joon and ..._bench.joon
luajoon doc luajoon.std                  # what a module offers
luajoon build examples/users/main.joon   # write Lua and the runtime to build/
cd build && luajit main.lua
```

In a project, the commands need no file: they find `src/main.joon`. Imports start at `src/`, also those
of the tests in `tests/`. Rust functions (`native/`) and `migrations/` are beside `src/`:

```sh
cd my-app
luajoon dev                              # serve it, and refresh the browser on every save
luajoon test
luajoon build --program                  # make one file, `my-app`, with everything in it
```

`build --program` makes one file of a command-line program or a web app. It runs on other computers of the
same kind, without LuaJoon or Lua, and takes about a second to make:

```sh
luajoon build --program hello.joon
./hello Ari
```

Install the [luv](https://github.com/luvit/luv) module for real timers, files and
clean stops on Ctrl+C (`luarocks install luv`, or `apt install lua-luv`). Programs
run without it too, but then `sleep` keeps the CPU busy.

## Web apps

`main` runs once for each request, and `serve` answers it:

```
import { serve, text } from "luajoon.server"

fn main()
  serve(fn(req) => text(200, "You asked for " .. req.path))
end
```

`luajoon serve` runs it, with a server of its own that is written in Rust:

```sh
luajoon serve main.joon                          # on http://127.0.0.1:8080
luajoon serve main.joon --listen 0.0.0.0:9000    # for other computers too
luajoon serve main.joon --proxy 127.0.0.1        # behind Caddy or nginx on this computer
```

While you work on an app, start it with `luajoon dev main.joon` instead. When you save a file, the
app starts again and the browser shows the new page. If it doesn't compile, the page shows why.

`serve` uses every processor core. It has no HTTPS, so for a public app put a web server such as
[Caddy](https://caddyserver.com) in front, which gets the certificates by itself. This is its whole `Caddyfile`:

```
example.com {
  encode
  reverse_proxy 127.0.0.1:8080
}
```

Then start the app with `--proxy 127.0.0.1`, so that it knows each visitor's address and not only
Caddy's. Browsers then send the app's cookies only over https. One address can send 6000 requests
a minute and have 1000 connections, unless `--requests` and `--connections` say otherwise. With Cloudflare in front as well, Caddy's
`trusted_proxies` and `--proxy` both need [its addresses](https://www.cloudflare.com/ips/).

`luajoon serve main.joon --metrics 9090` also shows how many requests and errors each route had and
how slow it was, on http://127.0.0.1:9090. That is a page for you, which visitors can't reach, and
Prometheus can read the same at `/metrics`. A program adds counts of its own with `luajoon.metrics`:

```
local signups = newCounter("signups", "New accounts, by plan.")

signups:add(1, { plan = "free" })
```

To see logs, traces and metrics in Grafana or another service that takes OpenTelemetry, say where to send them:

```sh
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318 OTEL_SERVICE_NAME=notes luajoon serve main.joon
```

`luajoon guide` has the other variables, such as those that keep only a share of the traces.

The same program also runs in OpenResty, after `luajoon build main.joon -o build`:

```nginx
lua_package_path "$prefix/build/?.lua;$prefix/build/?/init.lua;;";
location / { content_by_lua_file build/main.lua; }
```

An error that no handler answers doesn't compile. [examples/links](examples/links)
is a link shortener with a JSON API that keeps its links in Redis, its
`nginx.conf`, and tests that run without either.

`Mailer` sends mail that is written like a page, and `luajoon dev` shows it in the browser.
`receive` takes files from a form, `shrink` checks a picture, makes it smaller and removes where it was taken, and
`Files` keeps it in a directory or in any storage online that speaks S3. [examples/album](examples/album) shows all three.
`fetch` asks other servers, and Redis and SQLite are services, so tests can
replace them:

```
import { fetch, HttpError } from "luajoon.http"
import { connect, Redis, RedisError } from "luajoon.redis"
import { timeout, Timeout } from "luajoon.std"

fn page(url: string): string fails HttpError | RedisError | Timeout needs Redis
  local known = Redis.get(url)
  if known then return known end
  local answer = timeout(2000, fn() => fetch(url))
  Redis.set(url, answer.body, 60)
  return answer.body
end

local cache = layer Redis => connect({ host = "10.0.0.5" })
```

SQLite also works outside a server, on LuaJIT:

```
import { open, Sqlite, SqliteError } from "luajoon.sqlite"

fn rename(id: integer, name: string) fails SqliteError needs Sqlite
  Sqlite.transaction(fn()
    Sqlite.execute("UPDATE users SET name = ? WHERE id = ?", { name, id })
    Sqlite.execute("INSERT INTO changes (user) VALUES (?)", { id })
  end)
end

local database = layer Sqlite => open("/var/lib/app/app.db")
```

Inside nginx, put `thread_pool luajoon threads=8;` at the top of nginx.conf.
Queries then run on those threads, and nginx answers other requests meanwhile.
`luajoon serve` has threads without that.

Requests can share memory, also between nginx's workers, for caches, counters and queues
(`luajoon.shared`). `luajoon.limits` counts for all visitors together. This allows 5
logins a minute for each account, and 10 calls to the payment company at once:

```
import { newLimit, newSemaphore } from "luajoon.limits"

local logins = newLimit("login", 5, 60)
local payments = newSemaphore("payments", 10)

logins.take(email)                                  -- fails with `TooMany`
local receipt = payments.run(fn() => charge(order)) -- waits for a place
```

A topic of `luajoon.pubsub` tells everyone who is listening, such as all who have a post open, and
`luajoon.postgres_pubsub` does the same between several servers:

```
import { newTopic, Topic } from "luajoon.pubsub"

local comments: Topic<Comment> = newTopic("comments", Comment.toJson, Comment.fromJson)

comments:publish(tostring(post.id), comment)
for comment in comments:subscribe(tostring(post.id)) do show(comment) end
```

A channel of `luajoon.channels` hands values from one task of a program or request to others, each value once,
and makes the sender wait while it is full:

```
import { Channel, newChannel } from "luajoon.channels"

local found: Channel<string> = newChannel(100)

found:send(url)?                                    -- in one task
for url in found:each() do save(url)? end           -- in others, until `found:close()`
```

[lib/clients.d.joon](lib/clients.d.joon) lists everything the clients can do.

## HTML

HTML goes directly in the code. Text is always escaped, and a misspelled tag, a
missing closing tag or a `<div>` inside a `<p>` doesn't compile:

```
import { each, Html } from "luajoon.html"

fn page(title: string, names: string[]): Html
  return <html lang="en">
    <head><title>{title}</title></head>
    <body>
      <h1>{title}</h1>
      <ul>{each(names, fn(name) => <li><a href="/users/{name}">{name}</a></li>)}</ul>
    </body>
  </html>
end
```

`html(200, page("Users", names))` from `luajoon.server` makes a response of it.

## Routes

```
fn answer(req: Request): Response fails SqliteError needs Notes
  return route req {
    GET "/" => home(),
    GET "/notes/:id(integer)" => show(id),
    POST "/notes" => create(req),
  }
end
```

Here `id` is a whole number, and an address such as `/notes/1.5` or `/notes/x` gives 404. The compiler
refuses two routes that match the same address.

## A larger example

`examples/markdown` shows Markdown with a Rust library: every `pub fn` of a crate `native/` next
to a program can be imported, with its types. `luajoon guide` explains how.

`examples/bookmarks` is a bookmark manager with a login, tags and search. It uses
checked SQL, HTML, CSS and routes, and runs on your own computer. Its
[README](examples/bookmarks/README.md) says how.

## Pages that change while they are open

`stream` answers bit by bit, and whoever closes the page stops it, cleanup included.
On top of it, `luajoon.datastar` works with [Datastar](https://data-star.dev), a small
script in the browser that puts in what the server sends:

```
import { live, scriptTag } from "luajoon.datastar"

return <button data-on:click={post(`/votes/{option.id}`)}>Vote</button>

GET "/live" => live(fn(page)
  while true do
    page.patch(<p id="count">{Poll.count()} votes</p>)
    sleep(1000)
  end
end),
```

A `post` that no route takes doesn't compile, and neither does a misspelled signal,
which is what Datastar calls a variable of the page. [examples/poll](examples/poll) is
a poll that everyone sees change.

In braces, such an attribute holds LuaJoon that runs in the browser, with the same types. The
compiler turns it into JavaScript. Not all of it has to ask the server:

```
signal $count = 0

return <button data-on:click={$count += 1}>Add one</button>
```

## Clients for other APIs

Many services describe their API in an OpenAPI file. Put it next to your program as
`pets.openapi.json`, and import typed functions and records from it:

```
import { connectPets, getPet, Pets, PetsError } from "pets"

fn name(id: integer): string fails PetsError needs Pets
  return getPet(id).name
end

local pets = layer Pets => connectPets("https://pets.example", { Authorization = "Bearer ..." })
```

`luajoon client pets.openapi.json` lists what it offers.

## A description of your own API

`luajoon openapi main.joon` describes the API that your program offers, as OpenAPI 3.2, for
documentation, for tools and for clients in other languages. There is nothing to write for it:
the compiler follows every route to the records it takes and gives, and to the answer for each
error. A program can also serve it:

```
import { openapi } from "luajoon.server"

GET "/openapi.json" => openapi(),
```

## Checked CSS

```
styles Card from "card.css"

return <article class={Card.box}><h2 class={Card.title}>{note.title}</h2></article>
```

`card.css` is ordinary CSS. A misspelled class doesn't compile, classes of different
files can't clash, and you get a warning for one that nothing uses. In a web app,
one route sends the CSS of the whole program:

```
GET "/app.css" => stylesheet()
```

Link to it in the page with `<link rel="stylesheet" href={stylesheetUrl("/app.css")}>`.

## Values worked out while compiling

`const` runs code while your program is compiled and keeps the result:

```
const config = Config.fromJson(readFile("config.json"))
const squares = table_of_squares(1000)
```

If `config.json` is missing or wrong, the program doesn't compile. The code runs in a
sandbox: it can read files in the directory of your program or project, and nothing else.

## Functions that keep their answers

`cached` keeps what a function gives, and uses it again for the same arguments:

```
cached fn heading(post: Post): Html with { max = 500 }
  return <h1>{post.title}</h1>
end
```

If anything in `post` changes, the function runs again. One that depends on more than its
arguments, such as a database, the clock or a variable that can change, doesn't compile.

## Your own derives

`derives` also takes a function. It gets a description of the record, and returns
the members to add:

```
import { Form } from "form"

record Signup derives Form {
  name: string with { label = "Your name", max = 40 },
  age: number,
}

local signup = Signup.fromForm(sent)
```

`tests/modules/form/form.joon` is what `Form` can look like. It can also refuse a
record while compiling, for example because a form can't hold a list.

## Checked SQL

The compiler can check your SQL against the migrations that create the tables, for SQLite and
Postgres. It gives every `?` and every column its type, and a misspelled column doesn't compile:

```
import { SqliteError } from "luajoon.sqlite"

database Notes from "migrations"      -- or `from postgres "migrations"`

fn unfinished(after: number): string[] fails SqliteError needs Notes
  local titles: string[] = {}
  for note in Notes.query("SELECT title FROM notes WHERE NOT done AND id > ?", after) do
    table.insert(titles, note.title)
  end
  return titles
end

local notes = layer Notes => Notes.open("notes.db")
```

`migrations/` has files such as `1_users.sql`. Opening a database runs those that it hasn't
had, once, also when several servers start together. `luajoon migrate` makes, shows, runs and
undoes them by hand, and `luajoon database` creates and deletes databases. All of it works
like [sqlx](https://github.com/launchbadge/sqlx)'s, and on the same databases.

Postgres works in `luajoon serve`, `run` and `test`, which share its connections between all
requests.

`Blog.admin(req, { password = ... })` gives any app private pages with all its tables, where you
search, add, change and delete rows in forms that follow the migrations. `luajoon guide` shows how.

## Editors

`luajoon lsp` is a language server: it speaks the Language Server Protocol over
stdin and stdout. Set it up in your editor as the server for `.joon` files. It
shows errors as you type, types and comments on hover, definitions, completions
and an outline.

## JSON

A record can derive its conversions. Reading checks every field, and says what is
wrong and where:

```
import { JsonError } from "luajoon.json"

record Note derives Json { id: integer, title: string, tags: string[] }

fn titleOf(text: string): string fails JsonError
  return Note.fromJson(text).title
end
```

## A bigger example

[examples/tasks](examples/tasks) is a small task runner, like `make`. It runs
commands in parallel with timeouts, retries and a cache.

```sh
cd examples/tasks
luajoon build --program main.joon
./main demo/demo.tasks
```

Its `test.joon` runs the same code without running any command, by providing
fakes for the shell, the files and the clock.

## Read more

- [docs/GUIDE.md](docs/GUIDE.md): how to write programs, for people and coding agents
- [docs/SPEC.md](docs/SPEC.md): the reference for the language
- [docs/DECISIONS.md](docs/DECISIONS.md): why it is so, and details
- [docs/DESIGN-fibers.md](docs/DESIGN-fibers.md): how the runtime works
- [CLAUDE.md](CLAUDE.md): layout, commands, and what is done
