# Writing LuaJoon

For anyone who has never seen it, people and coding agents alike. `luajoon guide`
prints this. Every example here is compiled and run by the compiler's own tests.

LuaJoon is Lua with types. The types also say how a function can fail (`fails`) and
what it needs from outside (`needs`), and a program that forgets an error or a
service doesn't compile. It becomes plain Lua for LuaJIT and Lua 5.4.

## Working with the compiler

```sh
luajoon new my-app              # a project with a first page and a test
luajoon check                   # every error at once; silent when there are none
luajoon check --json            # the same as JSON
luajoon check --strict          # warnings are errors too
luajoon run -- one two          # compile and run, with arguments
luajoon run --trace             # also show every step, its time and how it failed
luajoon build --program         # make one file that runs without LuaJoon or Lua
luajoon dev                     # serve a web app, and refresh the browser on every save
luajoon test                    # run every test.joon and ..._test.joon below here
luajoon impact find             # what a change to `find` would reach
luajoon test --seed 48213       # the same made-up data again, which a failed test asks for
luajoon bench                   # measure every bench.joon and ..._bench.joon
luajoon doc                     # every module that comes with LuaJoon
luajoon doc luajoon.std         # one module, with types and comments
luajoon doc fetch               # one name, and the import it needs
```

- These find `src/main.joon`, or else `main.joon`. For another program, name its first file:
  `luajoon check app.joon`, `luajoon run app.joon one two`.
- Check after each step. A check takes a few milliseconds and also covers every
  imported module.
- Read the notes under an error. They name what was probably meant, the import that is
  missing, or the block that lacks its `end`.
- Don't guess what a module offers: ask `luajoon doc`.
- Before you change something that other code uses, run `luajoon impact` on it; see
  [below](#changing-a-program).
- `luajoon doc` says how stable each thing is. Everything is `unstable` for now, so a new
  version may change it; check your program again after an update.
- `build --program` works for command-line programs and for web apps, which take the options of `serve`,
  such as `./my-app --listen 80`. The file runs on Linux like the one it was made on. Lua libraries in C, such as `luv`,
  don't work in it.
- If the program compiles, no error is unhandled and no value is unexpectedly nil. What
  is left are mistakes in logic, so test those.

## A project

```
my-app/
  src/
    main.joon          -- the program starts here
    db/users.joon      -- import { ... } from "db.users"
    page.css           -- styles Page from "page.css", next to the module that names it
  tests/
    users_test.joon    -- imports from src/ too: import { ... } from "db.users"
    helpers.joon       -- only tests can import this
  migrations/          -- database Blog from "migrations", in any module
  native/              -- functions in Rust, if there are some
```

- A directory with `src/main.joon` is a project. There is no project file.
- Every import in `src/` and `tests/` starts at `src/`, also from a deeper directory. Tests
  also find what is in `tests/`, but it can't have the name of a module in `src/`.
- Run the commands in the project's directory. Files that a program opens while it runs, and
  those that `const` reads, are found from there.
- A small program needs none of this: files next to each other are enough.

## A whole program

```joon
-- file: count.joon
import { FsError, readFile } from "luajoon.fs"
import { args } from "luajoon.std"

record Count { word: string, times: integer }

export fn words(text: string): string[]
  return text:gmatch("%a+"):map(fn(word) => word:lower()):toList()
end

export fn count(all: string[]): Count[]
  local times: {[string]: integer} = {}
  for word in all do
    times[word] = (times[word] or 0) + 1
  end
  local out: Count[] = {}
  for word, n in pairs(times) do
    table.insert(out, { word = word, times = n })
  end
  table.sort(out, fn(a, b) => a.times > b.times or a.times == b.times and a.word < b.word)
  return out
end

fn main()
  local path = args()[1] or error("which file?")
  match readFile(path) {
    Ok text => do
      for c in count(words(text)) do print(`{c.word} {c.times}`) end
    end,
    FsError e => print(e.message),
  }
end
```

A program starts at `fn main()`, which takes and returns nothing. Command-line arguments
come from `args()` in `luajoon.std`. Its [tests](#tests) are in a file next to it, which
`luajoon test` runs:

```joon
-- file: count_test.joon
import { count, words } from "count"

test "the most frequent word comes first"
  local all = count(words("The cat and the dog"))
  assert(#all == 4)
  assert(all[1] ~= nil and all[1].word == "the" and all[1].times == 2)
end
```

In the examples below, `assert` also shows what something gives.

## What differs from Lua and other languages

| Instead of | Write |
|---|---|
| `function f() end`, `local function` | `fn f() end` |
| `function(x) return x + 1 end`, `(x) => x + 1` | `fn(x) => x + 1` |
| `!=`, `&&`, `\|\|`, `!x` | `~=`, `and`, `or`, `not x` |
| `x++` | `x += 1`; also `-=`, `*=`, `/=`, `%=`, `^=` and `..=` |
| `c ? a : b` | `c and a or b`, if `a` is never nil or false |
| `a ?? b` | `a or b` |
| `a?.b` | `a and a.b` |
| `` `Hi ${name}` `` | `` `Hi {name}` ``, for strings and numbers |
| `else if` | `elseif` |
| `try { f() } catch (e) { g() }` | `match f() { Ok => nil, _ e => g() }` |
| `f()?`, `f().unwrap_or(0)`, `f().expect("why")` in Rust | `f()?`, `match f() { Ok n => n, _ => 0 }`, `f() expect "why"` |
| `throw`, `error("...")` for expected failures | `fail NotFound { id = id }` |
| `require("m")` | `import { name } from "m"` |
| `[1, 2]`, `{ a: 1 }` | `{ 1, 2 }`, `{ a = 1 }` |
| `xs.length`, `xs.push(x)`, `xs.join(",")` | `#xs`, `table.insert(xs, x)`, `table.concat(xs, ",")` |
| `for (const x of xs)`, `for _, x in ipairs(xs)` | `for x in xs do`; `for i, x in ipairs(xs) do` with positions |
| `xs.map(f).filter(g)`, `xs.reduce(f, 0)` | `xs:map(f):filter(g)`, `xs:fold(0, f)`; see [below](#lists-and-iterators) |
| `xs.some(f)`, `xs.every(f)`, `xs.slice(0, n)` | `xs:any(f)`, `xs:all(f)`, `xs:take(n)` |
| `Array<T>`, `Map<string, T>`, `T \| null` | `T[]`, `{[string]: T}`, `T?` |
| `int`, `float`, `bool`, `any`, `void` | `integer`, `number`, `boolean`, `unknown`, nothing at all |
| `class User { greet() { ... } }` | a record, and `fn User:greet() ... end` below it |
| `extends`, metatables | an `interface`, or an `enum` |
| `{ ...user, age: 3 }` | `User { ...user, age = 3 }`, which makes a copy |
| `switch`, `case x if x > 3` | `match n { 0 => ..., _ if n > 3 => ..., _ => ... }` |
| `f(g(x), a)`, read from the inside | also `x \|> g \|> f(a)` |
| branded types, `struct UserId(String)` | `newtype UserId = string`, and `UserId(text)` makes one |
| private constructors, `pub opaque type` | `opaque record Email { text: string }`; only its own module can make one |
| `readonly id: integer`, `readonly T[]` | `read id: integer`, `read T[]` |
| `(a, b = 1) => ...`, `(...args) => ...` | `fn(a: number, b: number = 1)`, `fn(...args: string)` |
| `async`, `await` | nothing; a call waits for its result |

Lists start at 1. There are no bitwise operators and no `goto`. `continue` and `break` work
in every loop.

## Types

```joon
-- A record is a table with these fields. `?` marks what can be nil.


record User { name: string, age: number?, tags: string[] }

-- One of several texts.
type Status = "open" | "done"

-- One of several cases. Each has its own fields, or none.
enum Shape {
  Circle { radius: number },
  Square { side: number },
  Dot,
}

-- A record can hold itself; a `type` can't.
record Tree { value: number, left: Tree?, right: Tree? }

fn area(shape: Shape): number
  return match shape {
    Circle c => 3 * c.radius * c.radius,
    Square { side } => side * side,
    Dot => 0,
  }
end

fn sum(tree: Tree?): number
  if tree == nil then return 0 end
  return tree.value + sum(tree.left) + sum(tree.right)
end

fn first<T>(list: T[], other: T): T
  return list[1] or other
end

fn next(status: Status): Status
  if status == "open" then return "done" end
  return status
end

fn main()
  local ann = User { name = "Ann", tags = {} }  -- `age` can be left out
  local bob: User = { name = "Bob", age = 41, tags = { "new" } }
  local shapes: Shape[] = { Circle { radius = 2 }, Square { side = 3 }, Dot }
  assert(shapes:fold(0, fn(sum, shape) => sum + area(shape)) == 21)
  assert((ann.age or 0) == 0 and bob.age == 41 and first(bob.tags, "none") == "new" and next("open") == "done")
  assert(sum(Tree { value = 1, left = Tree { value = 2 } }) == 3)
end
```

- Parameters need a type. A function that isn't exported can leave the rest of its
  signature out, and the compiler works it out. If you write any part, or `export` the
  function, write all of it: result, `fails` and `needs`.
- `a or b` needs both sides to have one type, so it is `user.age or 0` and not
  `user.age or "none"`.
- An empty table needs a type: `local names: string[] = {}`.
- A case goes by its own name: `Circle { ... }` and `Dot`, not `Shape.Dot`. It is a type of its
  own, so a function can take just a `Circle`. `shape == Dot` asks for a case without fields;
  for the others, use `match`.
- `match` must cover every case; `_ => ...` takes the rest. Where the `match` is a
  statement, a case can be `Circle c => do ... end`, with `return` inside.
- A plain table such as `{ id = 1 }` needs a record that it can be. Name it, as in
  `User { ... }`, or give the variable a type.
- `unknown` is for values from outside. For JSON, use `derives Json`,
  below. For a value that is in Lua already, `x as User` checks it and gives a `User`, or
  fails with `CastError` of `luajoon.std`.

### Looking inside, copies, pipes and newtypes

```joon
newtype UserId = string           -- a text, but not just any
record User { read id: UserId, name: string, email: string?, admin: boolean }

fn about(user: User): string
  return match user {
    User { admin = true, name } => name .. " runs this",
    User { email = nil } => "no mail",
    User { email, name } if #name > 5 => `{name:sub(1, 5)}... at {email}`,
    User u => `{u.name} at {u.email}`,   -- `email` can't be nil here any more
  }
end

fn rename(user: User, name: string): User
  return User { ...user, name = name }   -- a copy; `user` stays as it is
end

fn main()
  local ann = User { id = UserId("u1"), name = "Ann", admin = false }
  assert(about(ann) == "no mail")
  local text = User { ...ann, email = "a@b.c" } |> rename("Annabelle") |> about
  assert(text == "Annab... at a@b.c")
end
```

- `Paid { total, status = "open" }` names one field and asks something of another. `total = _ sum`
  names it `sum`. A case with an `if` never counts as covering anything.
- `x |> f(a)` is `f(x, a)`, and `x |> f?` is `f(x)?`. For something short:
  `x |> (fn(n) => n + 1)`.
- Give ids and amounts a `newtype`, so that they can't be mixed up. It fits a plain `string` or
  `number`; the other way takes `UserId(text)`. JSON and rows turn into it by themselves.

### Whole numbers

- Use `integer` for ids, counts and positions, and `number` for what can have a fraction. An
  `integer` fits a `number`. The other way takes `math.floor(x)`, or `x as integer`, which can fail.
- `+`, `-`, `*` and `%` of two `integer`s give one, and `/` gives a `number`. `#list` is one.
- `parseInteger(text)` of `luajoon.std` gives an `integer?`, and `tonumber(text)` a `number?`.
- `local total = 0` is an `integer` as long as only those are added. A list needs its type:
  `local ids: integer[] = { 1, 2 }`.

### Functions

```joon
-- `sep` can be left out. `words` takes any number of arguments, and is a list here.
fn join(first: string, sep: string = " ", ...words: string): string
  local out = first
  for word in words do out ..= sep .. word end
  return out
end

-- Two results.
fn divide(a: number, b: number): (number, number)
  return math.floor(a / b), a % b
end

fn main()
  assert(join("a") == "a" and join("a", "-", "b", "c") == "a-b-c")
  local list = { "x", "y" }
  assert(join("a", nil, ...list) == "a x y")
  local whole, rest = divide(7, 2)
  assert(`7 is 2 * {whole} + {rest}` == "7 is 2 * 3 + 1")
end
```

- `...list` passes a list on, as the last argument, to a function that takes any number.
- A call in the middle of an expression or a list of values counts as its first result.

### Methods, interfaces and operators

```joon
-- `read` fields are set when the record is made, and never again.


record User { read id: integer, name: string, read tags: read string[] }

-- `self` is the record. Without `self`, write a dot.
fn User:greet(greeting: string = "Hello"): string
  return `{greeting} {self.name}`
end

fn User.new(name: string): User
  return User { id = 1, name = name, tags = {} }
end

-- An enum has methods too, and every case of it has them.
enum Order { Paid { total: number }, Unpaid }

fn Order:label(): string
  return match self { Paid { total } => `Paid {total}`, Unpaid => "Not paid" }
end

-- Any record with these fields and methods is a `Greeter`, without saying so.
interface Greeter { read name: string, fn greet(greeting: string?): string }

fn welcome(all: Greeter[]): string
  return table.concat(all:map(fn(one) => one:greet("Hi")), ", ")
end

record Vec { x: number, y: number }
fn Vec:__add(other: Vec): Vec return Vec { x = self.x + other.x, y = self.y + other.y } end
fn Vec:__eq(other: Vec): boolean return self.x == other.x and self.y == other.y end

fn main()
  local ann = User.new("Ann")
  assert(ann:greet() == "Hello Ann")
  assert(welcome({ ann, User.new("Bob") }) == "Hi Ann, Hi Bob")
  assert((Paid { total = 5 }):label() == "Paid 5" and Unpaid:label() == "Not paid")
  local sum = Vec { x = 1, y = 2 } + Vec { x = 3, y = 4 }
  sum += Vec { x = 1, y = 1 }
  assert(sum.x == 5 and sum == Vec { x = 5, y = 7 })
end
```

- Methods go at the top level of the module that declares the record or enum, not inside its braces. Their signatures are
  complete, as for exported functions: result, `fails` and `needs`. Whoever has the
  record can call them, without an import.
- A record stays a plain table, so one that came from JSON or SQL has its methods too.
- `fn Paid:refund()` belongs to one case only.
- An interface field without `read` can be assigned, so the record's field must have
  exactly that type and not be `read`. A list of records isn't a list of an interface:
  give the list its type where you make it, as in `welcome({ ann })`.
- `read T[]` and `read {[K]: V}` can't be changed through that name. Every list fits
  `read T[]`, so it is the best type for a parameter that is only looked at.
- `opaque record Email { text: string }` can only be made and changed in its own module. Others
  can read its fields. Use it for what has been checked, or proves something: give it one
  function that makes it, such as `Email.new`. The only thing it can derive is `Text`, whose
  `fromText` checks it in JSON, forms and rows too.
- Operators are `__add`, `__sub`, `__mul`, `__div`, `__mod`, `__pow`, `__concat`, `__eq`,
  `__lt`, `__le`, `__unm` and `__len`. The record comes first: `v * 2`, not `2 * v`.
  Without `__eq`, `==` asks whether both are the same table.

### Lists and iterators

```joon
error NotFound { id: integer }
record Post { title: string, score: number }

fn load(id: integer): Post fails NotFound
  if id > 3 then fail NotFound { id = id } end
  return Post { title = `Post {id}`, score = 10 - id }
end

-- If `load` fails for one, the whole call does.
fn titles(ids: integer[]): string[] fails NotFound
  local posts = ids:map(load)?
  return posts:filter(fn(p) => p.score > 7):sortBy(fn(p) => p.score):map(fn(p) => p.title)
end

fn main()
  local best = titles({ 1, 2, 3 }) expect "all are there"
  assert(table.concat(best, ", ") == "Post 2, Post 1")
  local total = ({ 1, 2, 3 }):fold(0, fn(sum, n) => sum + n)
  local even = ({ 1, 2, 3 }):find(fn(n) => n % 2 == 0)
  assert(total == 6 and (even or 0) == 2)
  -- One word at a time, and no more than needed.
  local first = ("the cat and the dog"):gmatch("%a+"):filter(fn(w) => w ~= "the"):take(2):toList()
  assert(table.concat(first, " ") == "cat and")
end
```

- `map`, `filter`, `flatMap`, `take`, `drop`, `sortBy`, `groupBy`, `find`, `any`, `all` and
  `fold`. `luajoon doc luajoon.list` explains each. They never change the list.
- `xs:iter()` gives an iterator, which has the same methods. It takes one item through all
  steps before the next, makes no lists in between, and stops early. `:toList()` ends it.
  Use it for long lists; for others, the list's own methods are simpler.
- Any function that gives nil at the end is an iterator, so `text:gmatch(...)` and
  `set:each()` have the methods too.
- `map` can't give nil. To do something with each item, write a `for` loop. To wait for
  many at once, use `forEach` of `luajoon.std`.

### Nil

`list[i]` and `map[key]` may always be nil, and so may a field like `age: number?`. Check
before use:

```joon
record User { name: string, email: string? }

fn show(user: User, names: string[]): string
  local first = names[1]
  if first == nil then return "nobody" end
  -- From here on, `first` is a string.
  if user.email ~= nil then
    return first .. " " .. user.email:lower()
  end
  return first .. " " .. (names[2] or "alone")
end

fn main()
  assert(show(User { name = "a", email = "A@B.C" }, { "x" }) == "x a@b.c")
  assert(show(User { name = "a" }, { "x" }) == "x alone")
end
```

A check on a field, such as `user.email`, holds until the program calls one of its own
functions or assigns to a field with that name. Copy the field to a `local` to keep it, or
declare it with `read`: a check on such a field lasts.

## Errors

```joon
error NotFound { id: string }
error Refused { why: string }

fn find(id: string): string fails NotFound
  if id == "a" then return "Ann" end
  fail NotFound { id = id }
end

-- `?` passes the errors of a call on to the caller, so the signature lists them.
fn greet(id: string): string fails NotFound | Refused
  if id == "" then fail Refused { why = "no id" } end
  return "Hello " .. find(id)?
end

-- `match` handles them. `Ok` is for a call that didn't fail, and names what it gave.
fn show(id: string): string needs Fiber
  return match greet(id) {
    Ok text => text,
    NotFound e => "no " .. e.id,
    Refused e => e.why,
  }
end

fn main()
  assert(show("a") == "Hello Ann" and show("") == "no id" and show("z") == "no z")
  -- `_` takes every error that is left.
  assert((match greet("z") { Ok text => text, _ => "nobody" }) == "nobody")
  -- `expect` stops the program if the call fails, with this text and the error.
  assert((greet("a") expect "Ann is always there") == "Hello Ann")
end
```

- Every call that can fail needs one of the three. A call without any is an error, so you
  see each place where a function may be left early.
- `?` goes right after the call, and the rest goes on with the value: `find(id)?:upper()`.
  Put parentheses around `as` and operators: `(x as User)?`, `(a / b)?`.
- A `match` needs `Ok` and a case for every error. To handle some of them, pass the others on
  with `_ e => fail e`. If nothing is to be done with the value, write `Ok => nil`. Two results
  are `Ok a, b => ...`.
- Each function handles its own calls: `timeout(50, fn() => find(id)?)?` passes the error out
  of the short function first, and then out of `timeout`.
- Use `expect` where a failure would be a mistake in the program or its setup, such as missing
  settings. Like `error("...")` and `assert`, it is for bugs: no signature shows it and no
  `match` sees it; the program stops with a trace.
- Some functions need `needs Fiber`, which means that they can wait or fail. Lua's own
  callbacks can't: a function given to `table.sort` must not fail or use a service.

## Services

A service is something from outside that a test wants to replace: a database, a clock, the
network. Functions say what they need, and only `main` or a test supplies it.

```joon
-- file: notes.joon
error NotFound { id: integer }
record Note { id: integer, text: string }

service Notes
  fn get(id: integer): Note?,
  fn add(text: string): Note,
end

export fn read(id: integer): string fails NotFound needs Notes
  local note = Notes.get(id) or fail NotFound { id = id }
  return note.text
end

export fn inMemory(): Notes
  local all: Note[] = {}
  return {
    get = fn(id) => all[id],
    add = fn(text)
      local note = Note { id = #all + 1, text = text }
      table.insert(all, note)
      return note
    end,
  }
end
```

```joon
-- file: main.joon
import { inMemory, NotFound, Notes, read } from "notes"

fn main()
  provide inMemory(): Notes in
    Notes.add("milk")
    assert((match read(1) { Ok text => text, NotFound => "nothing" }) == "milk")
    assert((match read(2) { Ok text => text, NotFound => "nothing" }) == "nothing")
  end
end
```

- `import` finds `notes.joon` next to the program's first file, or in the `src/` of a
  [project](#a-project), and `db.users` in
  `db/users.joon`. Imports come first in a file. Functions and variables need `export`;
  types, errors and services don't.
- Modules can't import each other in a circle. Move what they share to a third one.
- `provide value: Service in` says what stands in for a service, and several go with commas:
  `provide inMemory(): Notes, { now = fn() => 0 }: Clock in ... end`.
- `layer Notes => open()` is a recipe for a service, for one that needs others or must be
  closed: `provide layer Notes => connect(), layer Log => console() in ... end`. The
  compiler works out the order.

### `print`, or a service for output

`print` isn't in a signature. Signatures say what can go wrong and what must be supplied, and
`print` has neither, so you can add one anywhere while looking for a mistake. It also means
that a function without `fails` and `needs` may still print, or change a table it was given.

Use `print` for quick output. Where the output is part of what the program does, as in a
command-line tool, make it a service. Then the signature shows it, and a test can check it:

```joon
service Console fn write(text: string) end

fn report(total: number) needs Console
  Console.write(`Total: {total}`)
end

-- The program does `provide { write = print }: Console in report(3) end`.
test "the report has the total"
  local written: string[] = {}
  provide { write = fn(text) table.insert(written, text) end }: Console in
    report(4)
  end
  assert(#written == 1 and written[1] == "Total: 4")
end
```

## Doing several things at once

```joon
import { all, forEach, retry, sleep, timeout, Timeout } from "luajoon.std"

fn slow(n: number): number needs Fiber
  sleep(n)
  return n * 2
end

fn main()
  local doubled = forEach({ 3, 2, 1 }, slow)  -- all at once; a third argument limits it
  assert(table.concat({ tostring(doubled[1]), tostring(doubled[3]) }, " ") == "6 2")
  local both = all({ fn() => slow(1), fn() => slow(2) })
  assert(#both == 2)
  assert((match timeout(5, fn() => slow(5000)) { Ok n => n, Timeout => -1 }) == -1)
  assert(retry(3, fn() => slow(1)) == 2)
end
```

Pass a function, as `timeout` takes: `timeout(5, slow(5000))` would run `slow` first.

Each of these runs in a *fiber*, a task that can wait without stopping the others. There
are no coroutines in LuaJoon, and nothing to create, resume or yield. If only a coroutine
will do, put it in [a Lua file](#calling-lua).

| To | Use |
|---|---|
| wait for something, one after the other | an ordinary call, as in `slow(1)` |
| do something with every item of a list at once | `forEach(list, f)`, or `forEach(list, f, 10)` for 10 at a time |
| ask a database once for what many need one by one | [`batched`](#one-question-for-many) |
| do a few different things at once, with one type of result | `all({ f, g })` |
| go on while something runs, and get its result later | `start(f)` in a `scoped`, which gives a function that waits |
| give up after a while, or try again | `timeout`, `retry`, or `retryWith` for [longer and longer waits](#regular-work-and-lasting-jobs) |
| close something whatever happens | `acquireRelease` in a `scoped` |
| hand values from one task to others while both run | [a channel](#from-one-task-to-another) |
| give many values one by one, as a generator does | a parameter such as `each: fn(item: Item)`, called with each |

```joon
import { scoped, sleep, start } from "luajoon.std"

fn slow(n: number): number needs Fiber
  sleep(n)
  return n * 2
end

fn main()
  local sum = scoped(fn()
    local later = start(fn() => slow(2))
    local now = slow(1)     -- `later` runs in the meantime
    return now + later()    -- waits for it
  end)
  assert(sum == 6)
end
```

When a `scoped` ends, it stops what `start` left running in it.

### From one task to another

If all the work is in a list, `forEach(pages, fetch, 10)` does 10 at a time. If it is only found on the
way, put it in a `Channel`: some tasks send values into it, and others take them out, each value once.

```joon
import { Channel, Closed, newChannel } from "luajoon.channels"
import { all, sleep } from "luajoon.std"

error NotFound { page: integer }

fn fetchPage(page: integer): string fails NotFound needs Fiber
  sleep(1)
  if page > 1000 then fail NotFound { page = page } end
  return `page {page}`
end

fn fetchAll(count: integer): string[] fails NotFound | Closed needs Fiber
  local found: Channel<integer> = newChannel(100)   -- holds at most 100
  local texts: string[] = {}
  local sides: (fn() fails NotFound | Closed needs Fiber)[] = {
    fn()
      for page = 1, count do found:send(page)? end  -- waits while it is full
      found:close()                                 -- nothing more comes, so the loops below end
    end,
  }
  for _ = 1, 10 do                                  -- at most 10 pages at once
    table.insert(sides, fn()
      for page in found:each() do table.insert(texts, fetchPage(page)?) end
    end)
  end
  all(sides)?
  return texts
end

fn main()
  local texts = fetchAll(25) expect "the pages are there"
  assert(#texts == 25)
end
```

- **Run both sides in one `all`.** When one fails, `all` stops the others and fails with its error. With
  `start`, a side that has failed stays silent, and the other can wait for it forever.
- `close` belongs after the last `send`. With several senders, call it once all are done, as after a
  `forEach` that sends. To send into a closed channel fails with `Closed`.
- `receive()` takes a single value, and gives nil once the channel is closed and empty.
- There is no channel without a size, since a fast sender would fill the memory.
- A channel belongs to one program, or to one request of a server. Between requests, use
  [a topic](#telling-everyone-who-is-listening) or [jobs](#regular-work-and-lasting-jobs). What is in a
  channel is lost when the program stops.

### One question for many

A feed shows 50 posts and needs the name of each writer. `batched` lets the code ask for one writer
where it needs one, and still asks the database only once:

```joon
import { batched, forEach } from "luajoon.std"

record Post { title: string, author: integer }

const names: read string[] = { "Ann", "Bob" }

local asked = 0

-- Takes all the keys, and gives the answers by key. This would be a query.
fn writers(ids: integer[]): {[integer]: string}
  asked += 1
  local out: {[integer]: string} = {}
  for id in ids do
    local name = names[id]
    if name then out[id] = name end
  end
  return out
end

local writer = batched(writers)    -- at the top of a module

fn line(post: Post): string needs Fiber
  return `{post.title} by {writer(post.author) or "nobody"}`
end

fn main()
  local posts = { Post { title = "One", author = 2 }, Post { title = "Two", author = 1 }, Post { title = "Three", author = 2 } }
  assert(table.concat(forEach(posts, line), ", ") == "One by Bob, Two by Ann, Three by Bob")
  assert(asked == 1)
end
```

- **Use `forEach`, not `for` or `map`.** Those take one post after the other, so each would ask alone.
  Prepare the data with `forEach` first, and then make the page of it.
- `luajoon check` warns of a loop that asks a database, or a `batched` function, again for each item, also through
  other functions. If that is right, say so in the loop:
  `for post in oneByOne(posts) do` or `oneByOne(posts):map(f)`, with `oneByOne` of `luajoon.std`.
- With a database, ask for a list: `WHERE id = ANY(?)` in Postgres, and in SQLite
  `WHERE id IN (SELECT value FROM json_each(?))`. The `?` is then a list, such as `number[]`.
- For several rows per key, such as the tags of each post, end with `:groupBy(fn(row) => row.post)`.
- What has no answer gives nil. If the question fails, everyone who asked gets the error.
- Nothing is kept: who asks later asks the database again, and sees what has changed.
- Requests never share a question, and neither do those inside and outside of a transaction.

## Regular work, and lasting jobs

A `Schedule` says when something happens again, after a failure or regularly:

```joon
import { cron, daily, growing, retryWith, runOn, every } from "luajoon.schedule"
import { parseTime, zone } from "luajoon.time"

error Busy {}

fn main()
  local tries = 0
  fn ask(): string fails Busy
    tries += 1
    if tries < 3 then fail Busy {} end
    return "answer " .. tries
  end
  -- Waits 1 ms, 2 ms, 4 ms and so on, but no longer than 1000, and for at most a minute.
  local patient = growing(1):capped(1000):within(60000)
  assert((match retryWith(patient, ask) { Ok answer => answer, Busy => "none" }) == "answer 3")

  local ticks = 0
  runOn(every(5):times(2), fn() ticks += 1 end)
  assert(ticks == 2)

  local india = zone("Asia/Kolkata")
  local start = parseTime("2026-12-24T12:00:00Z") or error("no time")
  assert(tostring(daily(india, 2):next(start)) == "2026-12-24T20:30:00.000Z")
  assert(tostring(cron("30 9 * * 1-5", india):next(start)) == "2026-12-25T04:00:00.000Z")
end
```

`runOn` forgets everything when the program stops. What must happen anyway, such as sending
an email, is a job. `luajoon.jobs` keeps it in SQLite, or `luajoon.postgres_jobs` in Postgres, until it is done, and tries again when
it fails:

```joon
import { Jobs, newJobs, runDue } from "luajoon.jobs"
import { open, Sqlite, SqliteError } from "luajoon.sqlite"

enum Mail derives Json {
  Welcome { to: string },
  Reminder { to: string, days: number },
}

local mails: Jobs<Mail> = newJobs("mails", Mail.toJson, Mail.fromJson)

local sent: string[] = {}

fn send(mail: Mail)
  table.insert(sent, match mail {
    Welcome { to } => `welcome, {to}`,
    Reminder { to, days } => `{to}: {days} days left`,
  })
end

fn demo() fails SqliteError needs Sqlite & Fiber
  mails:add(Welcome { to = "Ann" })?
  mails:add(Reminder { to = "Bo", days = 3 }, { key = "bo" })?
  mails:add(Reminder { to = "Bo", days = 3 }, { key = "bo" })?  -- the first still waits
  assert(runDue(mails, send)? == 2)   -- for tests; a real program has `work`, as below
  assert(table.concat(sent, "; ") == "welcome, Ann; Bo: 3 days left")
end

fn run() fails SqliteError needs Fiber
  provide layer Sqlite => open(":memory:")? in demo()? end
end

fn main()
  run() expect "the database"
end
```

In a web app, `serveAndRun` instead of `serve` also does the jobs, once for the whole server:

```
serveAndRun(answer, fn() work(mails, send, {
  regular = { { name = "reminders", when = daily(india, 8), job = Remind {} } },
}) end)
```

- With Postgres, everything is the same, but import `Jobs`, `newJobs`, `work` and `runDue` from
  `luajoon.postgres_jobs`, and use `layer Postgres => Blog.postgres()`. Then servers on several
  computers can share the jobs.
- A job can run twice, if the server is killed just before it notes that the job is done.
  Where twice would be wrong, let the job look first whether its work is done.
- With `layer Sqlite => Notes.sqlite()`, or `Blog.postgres()`, jobs are in the file of a checked database. One
  added inside `Notes.transaction` exists only if the transaction succeeds.
- After 10 attempts within about a day, a job is kept as failed. `mails:failed()` lists these,
  and `mails:retry(id)` tries again.
- A regular job that came due while the server was down runs once when it is back.
- In nginx there is no background work. Run `work` in a program of its own, on the same file.

## More than lists and maps

```joon
import { Cache, newCache, newOrderedMap, newPriorityQueue, newQueue, newSet, OrderedMap, Set } from "luajoon.collections"

record Job { name: string, due: number }

fn main()
  local seen: Set<string> = newSet()                  -- each item once
  assert(seen:add("a") and not seen:add("a") and not seen:has("b"))
  assert(newSet({ 1, 2 }):union(newSet({ 2, 3 })):size() == 3)

  local ages: OrderedMap<string, number> = newOrderedMap()  -- keeps the order of its keys
  ages:set("Zoe", 40)
  ages:set("Ann", 30)
  local names = ""
  for name, age in ages:each() do names ..= `{name} {age} ` end
  assert(names == "Zoe 40 Ann 30 ")

  local waiting = newQueue({ "x", "y" })              -- first in, first out
  waiting:push("z")
  assert(waiting:pop() == "x" and waiting:size() == 2)

  local jobs = newPriorityQueue(fn(a: Job, b: Job) => a.due < b.due)  -- the soonest first
  jobs:push({ name = "later", due = 9 })
  jobs:push({ name = "now", due = 1 })
  local job = jobs:pop()
  assert((job and job.name) == "now")

  local pages: Cache<string, string> = newCache(2)    -- drops what was used longest ago
  pages:set("/a", "A")
  pages:set("/b", "B")
  pages:set("/c", "C")
  assert(pages:get("/a") == nil and pages:get("/c") == "C")

  local rates: Cache<string, number> = newCache(100, 600)  -- forgets each after 10 minutes
  rates:set("EUR", 1.1)
  rates:set("BTC", 90000, 5)                          -- this one after 5 seconds
end
```

- A list and a map are enough for most programs. Use an `OrderedMap` where `pairs` would
  give another order each time, and a `Queue` instead of `table.remove(list, 1)`.
- An empty one needs a type, as `seen` has here. They are made only by these functions.
- Loop with `each()`. `toList()`, and `keys()` and `values()` of a map, give lists.
- A record is found again only by the same table, so use its id as the key.
- Fill a cache with `load`, not with `get` and then `set`. If many ask for the same key at the
  same time, one does the work and all get its result, or its error:

  ```joon
  local page = pages:load(req.path, fn() => render(req.path), 600)
  ```

- **In a web app**, one made inside a request is gone after it. To keep one, `export` it
  from a module that `main.joon` imports; `main.joon` itself runs anew each time.
  Each processor core (in nginx, each worker) then has its own copy, which the others don't
  see. That is fine for a cache of what can be worked out again, if it never changes or may be
  a little old: give the cache a time limit then. For what all
  must agree on, such as counters, logins and jobs, use `luajoon.shared`. If it must
  outlast the server or be seen by other servers, use Redis or a database.

## Functions that keep their answers

A `cached` function runs once for the same arguments. After that, it gives the answer that it
kept:

```joon
record Post { title: string, tags: string[] }

const small: read string[] = { "a", "of", "the" }

cached fn heading(post: Post, width: number): string with { max = 500 }
  local words = post.title:upper()
  for word in small do words = words:gsub(" " .. word:upper() .. " ", " " .. word .. " ") end
  return words:sub(1, width)
end

fn main()
  local post = Post { title = "the end of the road", tags = {} }
  assert(heading(post, 100) == "THE END of the ROAD")
  assert(heading(post, 100) == "THE END of the ROAD")
  post.title = "a new road"
  assert(heading(post, 100) == "A NEW ROAD")
end
```

- **Nothing has to be named or cleared.** All that it is given decides which answer fits, also what is
  deep inside a record. If any of it changes, the function runs again.
- **The compiler refuses one that depends on more:** a service, the clock, random numbers, a variable that
  can change, or a function that uses one of these, also in another module. Get such a thing outside, and
  pass it as an argument. Printing and logging are refused too, since they would only happen the first time.
- It can read a `const` whose type is `read` all the way in, and a `local` with a text, a number or a boolean that nothing assigns to.
- It takes and gives data: texts, numbers, lists, maps, records, enums, dates and `Html`. What it gives is
  a copy, so changing it doesn't change what is kept.
- It keeps 1000 answers, or `max`, and drops the ones that were used longest ago. The arguments stay in memory too, so
  choose a smaller `max` for long texts. Failures aren't kept.
- **Functions in Lua and Rust** have to say that they only depend on what they are given: `pure fn draw(...)` in
  the `.d.joon` file, or `/// luajoon: pure` above the function in Rust. `luajoon doc` shows
  which ones of the library are `pure`.
- Each processor core keeps its own answers. In OpenResty, put the function in an imported module, because the first
  file starts anew for each request.
- For what goes out of date, such as rows of a database, use a `newCache` with a time limit.

## Limits that all visitors share

```joon
import { Busy, newLimit, newSemaphore, TooMany } from "luajoon.limits"

error WrongPassword {}

local logins = newLimit("login", 5, 60)       -- 5 for each account in 60 seconds
local payments = newSemaphore("payments", 10) -- 10 at once, for everyone together

fn logIn(email: string, password: string) fails TooMany | WrongPassword
  logins.take(email)?                          -- counts before the check, so nobody gets past
  if password ~= "right" then fail WrongPassword {} end
  logins.reset(email)
end

fn pay(amount: number): string needs Fiber
  return payments.run(fn() => `paid {amount}`)    -- waits for a place
end

fn main()
  fn guess(): string needs Fiber
    return match logIn("ann@example.com", "guess") {
      Ok => "welcome",
      WrongPassword => "wrong",
      TooMany e => `wait {e.seconds} seconds`,
    }
  end
  for _ = 1, 5 do assert(guess() == "wrong") end
  assert(guess() == "wait 60 seconds")
  assert(pay(5) == "paid 5")
  assert((match payments.tryRun(fn() => pay(5)) { Ok text => text, Busy => "busy" }) == "paid 5")
end
```

- They count for all processor cores together. A restart starts them again, so what must
  last, such as "3 articles a month", belongs in a database.
- Anyone can use up the limit of an account and so lock its owner out for a while. To count
  who asks instead, use `take(visitor(req))`, with a higher number, since many phones can
  share one address.
- Answer `TooMany` with status 429 and the header `Retry-After`. To give up waiting for a
  place, put `run` inside `timeout`, which then also limits the work itself.
- `luajoon serve` also limits how much one address can ask, before any LuaJoon runs. If
  Caddy or nginx is in front, start it with `--proxy 127.0.0.1`.

## Telling everyone who is listening

A `Topic` passes a message to all who have subscribed at that moment, whichever processor core
they are on. That is how a page that is open shows a new comment at once:

```joon
import { newTopic, Topic } from "luajoon.pubsub"
import { scoped } from "luajoon.std"

record Comment derives Json { id: integer, text: string }

local comments: Topic<Comment> = newTopic("comments", Comment.toJson, Comment.fromJson)

fn main()
  scoped(fn()                                      -- listens until this ends
    local new = comments:subscribe("7")            -- the key: here, the number of a post
    comments:publish("7", Comment { id = 1, text = "Nice!" })
    comments:publish("8", Comment { id = 2, text = "On another post" })
    comments:publish("7", Comment { id = 3, text = "I agree" })
    local texts = new:take(2):map(fn(comment) => comment.text):toList()
    assert(table.concat(texts, ", ") == "Nice!, I agree")
  end)
end
```

In a page made with `live`, subscribe first and load after that, so that nothing falls in between:

```
live(fn(page)
  while true do                                    -- starts again if messages were lost
    scoped(fn()
      local new = comments:subscribe(tostring(post))
      page.patch(list(Comments.of(post)))
      for _ in new do page.patch(list(Comments.of(post))) end
    end)
  end
end)
```

- Nothing is kept. Save a comment in the database first, and then publish it.
- What is published between `subscribe` and loading is in both, so adding each message to what is
  there can show one twice. Show the whole again, as above, or compare the ids.
- The loop ends if messages were lost, because the visitor was 1000 messages or 1 MB behind.
- **Several servers** need a topic from `luajoon.postgres_pubsub`, which has the same names, with
  `layer Postgres => Blog.postgres()`. Published inside `Blog.transaction`, a message goes out only if
  that succeeds. The loop then also ends when the connection to Postgres is lost, and `subscribe`
  fails until it is back, so `sleep` before you try again.
- For work that has to be done, and only once, use [jobs](#regular-work-and-lasting-jobs).

## Data from outside

```joon
import { JsonError } from "luajoon.json"

record Item derives Json { name: string, price: number, note: string? }
record Order derives Json { id: integer, items: Item[], customer as "customer_name": string }

fn main()
  local text = '{"id":1,"customer_name":"Ann","items":[{"name":"tea","price":3}]}'
  local order = match Order.fromJson(text) { Ok order => order, _ => nil }
  assert(order ~= nil and order.customer == "Ann" and #order.items == 1)
  assert(Item.toJson(Item { name = "tea", price = 3 }) == '{"name":"tea","price":3}')
  assert((match Item.fromJson('{"name":"tea","price":"x"}') { Ok => nil, JsonError e => e.message }) == "`price` must be a number, but is a string")
end
```

### Dates, and types of your own

```joon
import { JsonError } from "luajoon.json"
import { date, Date, Time, today, zone } from "luajoon.time"

-- `Money` is one text outside, such as "12.50". That needs these two functions.
record Money derives Text { cents: number }

fn Money.fromText(text: string): Money?          -- nil if the text doesn't fit
  local n = tonumber(text)
  if n == nil then return nil end
  return Money { cents = math.floor(n * 100 + 0.5) }
end

fn Money:toText(): string return string.format("%.2f", self.cents / 100) end

record Invoice derives Json {
  issued: Date,                                  -- "2026-12-24", a day without a time
  paidAt: Time?,                                 -- "2026-12-24T21:31:52Z", an exact moment
  total: Money,
}

fn main()
  local text = '{"issued":"2026-12-24","paidAt":"2026-12-24T21:31:52Z","total":"12.50"}'
  local invoice = Invoice.fromJson(text) expect "an invoice"
  local india = zone("Asia/Kolkata")
  local due = invoice.issued:addDays(30)
  assert(tostring(due) == "2027-01-23" and due < date(2027, 2, 1) and invoice.total.cents == 1250)
  assert(invoice.paidAt ~= nil and invoice.paidAt:format("%e %B %Y, %H:%M", india) == "25 December 2026, 03:01")
  if today(india) > due then print("late") end
  assert(Invoice.toJson(invoice) == '{"issued":"2026-12-24","paidAt":"2026-12-24T21:31:52.000Z","total":"12.50"}')
  assert((match Invoice.fromJson('{"issued":"24.12.26","total":"a"}') { Ok => nil, JsonError e => e.message }) == '`issued` must be a date such as "2026-12-24", but is "24.12.26"; `total` must be a valid Money')
end
```

- The same works with `Row`, with `Config`, and with `Form` from `luajoon.web`, which reads
  what a page's form sent: `Signup.fromForm(form(req))` fails with a `FormError`. A line of a
  `route` can do that for you, see [Web apps](#web-apps).
- Use a `Date` for what is on a calendar, such as when an invoice is due, and a `Time` for
  when something happened. Which day a `Time` is on depends on the zone, so `toDate`,
  `format` and `today` take one. `luajoon doc luajoon.time` has everything.
- For numbers since 1970, write `created: Time with { format = "seconds" }`.
- In a database's schema, a `DATE` column holds a `Date` and a `TIMESTAMP` a `Time`. Pass
  `now()` for a `?`; SQLite's `CURRENT_TIMESTAMP` is written in another way. A `Money` goes
  into a `TEXT` column, with `total:toText()`.

## Calling Lua

What LuaJoon can't express, or what a library already does, can stay in a Lua file. A
`.d.joon` file with the same name says what is in it:

```lua
-- file: words.lua
local M = {}

function M.each(text)
  return coroutine.wrap(function()
    for word in text:gmatch("%a+") do coroutine.yield(word) end
  end)
end

return M
```

```joon
-- file: words.d.joon
extern module "words"
  fn each(text: string): (fn(): string?)
end
```

```joon
-- file: letters.joon
import { each } from "words"

fn main()
  local next = each("one two")
  assert((next() or "") == "one" and (next() or "") == "two")
  assert(next() == nil)
end
```

- The compiler believes the declaration, so check it against the Lua. `unknown` is right
  for what isn't certain.
- Such a file can't call `sleep`, `fetch` or anything else that needs `Fiber`, and a
  coroutine must not be left waiting for one.
- `luajoon run` and `luajoon test` find the Lua file. After `luajoon build`, copy it next
  to the other files in `build`.

## Calling Rust

What must be fast, or what a Rust library does already, can be a Rust function. Put a crate
called `native` next to the program, or next to `src/` (`cargo init --lib native`). Every `pub fn` in it can be
imported, and gets its LuaJoon type from the Rust:

```rust
// file: native/src/words.rs, with `pub mod words;` in native/src/lib.rs
use std::collections::HashMap;

pub struct TooLong { pub limit: u32 }

/// How often each word is in a text.
pub fn count(text: &str) -> Result<HashMap<String, u32>, TooLong> {
    if text.len() > 1_000_000 { return Err(TooLong { limit: 1_000_000 }); }
    let mut out = HashMap::new();
    for word in text.split_whitespace() { *out.entry(word.to_lowercase()).or_default() += 1; }
    Ok(out)
}
```

```joon
import { count } from "native.words"

fn main()
  local words = count("the cat and the dog") expect "a short text"
  assert(words.the == 2)
end
```

- `run`, `serve`, `test` and `build` compile the Rust when it has changed. `check` only reads
  it. `luajoon doc native.words` shows what LuaJoon sees, and why anything is left out.
- These types go across, as copies: numbers, `bool`, `String` and `&str`, `Vec<u8>` (any
  bytes, a string here), `Vec`, `Option`, maps with `String` keys, and structs of the same
  file with `pub` fields, which are records. A `Result` fails with a struct, or with one of
  the variants of an enum, such as `Missing` or `Bad { line: u32 }`.
- A function holds up all other requests of its core until it returns. With the line
  `/// luajoon: slow` above it, it runs on a thread and `needs Fiber`. Use that from about
  a millisecond on. Interrupting it doesn't stop the Rust.
- With the line `/// luajoon: pure`, a `cached` function can call it. Write that only if the result
  depends on nothing but the arguments. A function can have both lines.
- A call takes about 0.1 microseconds and copies its values, so give Rust a whole list and
  not one item at a time.
- A panic is a bug like `error("...")`: it ends the request, and not the server.
- It needs LuaJIT, so use `luajoon bench --lua luajit`. `const` can't call Rust.
- `luajoon build --program` puts the Rust into the program too, and then needs Cargo and
  a few minutes the first time. `examples/markdown` uses a library from crates.io.

## Settings and secrets

```joon
import { Config, ConfigError, reveal, Secret } from "luajoon.config"

record Settings derives Config {
  port: integer with { default = 8080 },  -- PORT
  apiKey: Secret,                        -- API_KEY
  region as "AWS_REGION": string?,
}

fn main()
  -- In a real program, `Settings.fromEnv()`.
  local settings = Settings.fromMap({ API_KEY = "abc123" }) expect "the settings"
  assert(settings.port == 8080 and tostring(settings.apiKey) == "<secret>")
  assert(#reveal(settings.apiKey) == 6)
  assert((match Settings.fromMap({ PORT = "x" }) { Ok => nil, ConfigError e => e.message }) == '`PORT` must be a whole number, but is "x"; `API_KEY` is missing')
end
```

Read settings at the start of `main`, so that a missing one shows at once. Use `reveal` only
where the text is needed.

## Logs and traces

```joon
import { annotate, capture, logInfo, span } from "luajoon.log"

error NotFound { id: integer }

fn load(id: integer): string fails NotFound needs Fiber
  return span("load", fn()
    if id > 1 then fail NotFound { id = id } end
    annotate({ size = 4 })
    return "milk"
  end, { id = id })?
end

fn main()
  -- `capture` gives the steps as text, for tests.
  assert(capture(fn()
    logInfo("start", { user = "Ann" })
    match load(1) { Ok => nil, NotFound => nil }
    match load(2) { Ok => nil, NotFound => nil }
  end) == [[
info: start  user=Ann
load  id=1 size=4
load  id=2  FAILED NotFound id=2]])
end
```

- When something goes wrong and you don't see why, use `luajoon run --trace app.joon`. It
  shows every step inside the one that started it, with its time and how it failed.
- Give a name to each step worth seeing with `span`. Web requests, SQL, `fetch` and Redis
  are steps already.
- Any function can log, without a change to its signature. Values belong in the fields, not
  in the message. `LUAJOON_LOG=debug` also shows `logDebug`.
- With `luajoon serve`, set `LUAJOON_TRACE=tree` instead. In nginx both go to the error log. nginx.conf needs `error_log stderr notice;`,
  `env LUAJOON_LOG;` and `env LUAJOON_TRACE;`. With `env LUAJOON_TRACE=tree;` it traces.

To see logs, traces and metrics in Grafana or another service, tell `luajoon serve` where to send them, with the
variables that all programs with OpenTelemetry have:

```
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318     # or the address that the service gives you
OTEL_EXPORTER_OTLP_HEADERS=Authorization=Basic%20abc  # if it wants a key
OTEL_SERVICE_NAME=notes
OTEL_TRACES_SAMPLER=parentbased_traceidratio          # keep one trace of ten; without these two, all
OTEL_TRACES_SAMPLER_ARG=0.1
```

- `OTEL_LOGS_EXPORTER=none` leaves out the logs. For the others it is `OTEL_TRACES_EXPORTER` and `OTEL_METRICS_EXPORTER`.
- A program needs no change. `logInfo`, `span` and `newCounter` are all sent, and what `LUAJOON_LOG` hides isn't.
- `LUAJOON_TRACE=traces.jsonl` writes the traces to a file instead, which OpenTelemetry's collector can read. That
  also works in nginx, where nothing is sent.

## Counters and timings

`luajoon serve` counts all requests by itself: how many there were for each route, with which
status, and how long they took. `luajoon.metrics` counts what only the program knows:

```joon
import { newCounter, newTiming } from "luajoon.metrics"
import { sleep } from "luajoon.std"

-- At the top of a module. The second text says what it counts.
local signups = newCounter("signups", "New accounts, by plan.")
local resizing = newTiming("resizing", "Making pictures smaller.")

fn main()
  signups:add(1, { plan = "free" })
  signups:add(1, { plan = "free" })
  assert(signups:value({ plan = "free" }) == 2)
  assert(resizing:measure(fn()
    sleep(5)
    return "small"
  end) == "small")
  assert(resizing:count() == 1)
end
```

- Start with `luajoon serve --metrics 9090` and open http://127.0.0.1:9090. Prometheus
  reads http://127.0.0.1:9090/metrics. `luajoon dev` shows the same at `/_luajoon/metrics`.
- Visitors can't see it: it isn't on the site's own address, and it answers only the server's
  own network. Never put another server such as Caddy in front of that port.
- `newGauge` is for what goes up and down, with `set` and `add`.
- The counts of all Luas of a server are one. They begin again from 0 when it restarts.
- Labels are for a few kinds of things, such as a plan. Never use an id, an address or
  anything else that visitors choose. After 1000 different ones, the rest is counted together.
- With `OTEL_EXPORTER_OTLP_ENDPOINT`, they are also sent once a minute.
- `report()` gives everything as text, for a page of your own. Put it behind a login.

### Rules and lists of mistakes

```joon
import { JsonError } from "luajoon.json"

record Signup derives Json {
  name: string with { min = 1, max = 80 },
  age: integer with { min = 0, max = 150 },
  email: string? with { format = "email" },
  code: string with { check = isCode },
}

-- True if it is fine. A check can also return `string?`: what is wrong, or nil.
fn isCode(code: string): boolean
  return code:sub(1, 1) == "x"
end

fn main()
  assert(wrong('{"name":"","age":200,"code":"a"}') == [[
name: must have at least 1 character, but has none
age: must be at most 150, but is 200
code: doesn't pass `isCode`]])
  assert(wrong('{"name":"Ann","age":"x"}') == "age: must be a whole number, but is a string\ncode: is missing")
  local zero = 0
  local made = Signup { name = "Ann", age = zero - 1, code = "x" }
  assert(#Signup.problems(made) == 1)
end

-- `e.message` has all of it as one text.
fn wrong(json: string)
  return match Signup.fromJson(json) {
    Ok => "",
    JsonError e => table.concat(e.problems:map(fn(p) => `{p.path}: {p.message}`), "\n"),
  }
end
```

- `min` and `max` compare a number, or count the characters of a text and the entries of a
  list or map. `pattern` is a Lua pattern for the whole text.
  `format` is `"email"`, `"url"` or `"uuid"`.
- `Signup.jsonSchema()` describes the record to other programs, as JSON Schema with these
  rules in it. Give that to a language model as the form of its answer, and read the answer
  with `fromJson`. `with { description = "..." }` adds what a field means.
- Everything that reads a record applies them: `fromJson`, `fromRow`, and `fromEnv` of a
  record that `derives Config`. A record that the program builds isn't checked, except for
  numbers and texts written out in it. Call `Signup.problems(value)` for the rest.

## Tests

Tests are in files called `test.joon` or `something_test.joon`. Each has a name, and one that
fails doesn't stop the others:

```joon
import { printed } from "luajoon.testing"

fn total(prices: number[]): number
  return prices:fold(0, fn(sum, price) => sum + price)
end

fn show(prices: number[])
  for price in prices do print("tea", price) end
end

test "the total of nothing is 0"
  assert(total({}) == 0)
end

test "a list shows each price"
  assert(total({ 2, 3 }) == 5, "the total")   -- a text says more, but is rarely needed
  assert(printed(fn() show({ 2, 3 }) end) == "tea\t2\ntea\t3\n")
end
```

A failed `assert` shows the code and its values:

```
FAILED  shop_test.joon
  FAILED  the total of nothing is 0
    shop_test.joon:12: this isn't true: total({}) == 0
      left: 1
      right: 0
  ok      a list shows each price
1 passed, 1 failed
```

- `assert(a == b and c < d)` shows the part that isn't true. After `assert(user ~= nil)`, `user` can't be nil.
- `==` asks whether two tables are the same one. Compare their fields, or `Note.toJson(a)`.
- `printed(f)` gives what `f` prints. Better, let a function return its text, and compare that.
- A test is like `main`: it handles every error, for example with `expect`, and provides every
  service. A file has tests or a `main`, not both. With a `main`, that is its only test.

A project's checks, in CI or before a commit, are both of these:

```sh
luajoon check --strict   # also fails for warnings, such as CSS that nothing uses, or a query in a loop
luajoon test
```

Give the code under test its services with `provide`, as in `main.joon` above, and it
needs no network or files.

Code that waits is tested in an instant with `withTestClock`. The time stands still in it while
anything runs. When everything waits for time to pass, it jumps ahead:

```joon
import { growing, retryWith } from "luajoon.schedule"
import { scoped, start } from "luajoon.std"
import { advance, withTestClock } from "luajoon.test_clock"
import { now, parseTime, utc } from "luajoon.time"

error Down {}

-- Waits 10 minutes, then 20, then 40.
fn deliver(send: fn() fails Down) fails Down needs Fiber
  retryWith(growing(600000):times(3), send)?
end

fn main()
  local tries = 0
  fn send() fails Down
    tries += 1
    if tries < 4 then fail Down {} end
  end
  withTestClock(fn()
    assert((match deliver(send) { Ok => now():format("%H:%M", utc), Down => "gave up" }) == "13:10")

    -- To look at what happens on the way, start it and move the clock.
    tries = 0
    scoped(fn()
      start(fn() deliver(send)? end)
      advance(30 * 60000)
      assert(tries == 3)
    end)
  end, parseTime("2026-12-24T12:00:00Z"))
end
```

- `sleep`, `timeout`, `retry`, schedules, jobs, `now()`, caches and limits all go by it. `os.time`,
  `CURRENT_TIMESTAMP` in SQL, and what Redis and `luajoon.shared` forget after a time don't.
- After `advance(ms)`, all that was due by then has run. After a `sleep` as long, something due
  at that very moment may still come.
- The clock waits for files and databases, so a `timeout` around a query doesn't end early.
- Create caches, and start what runs in the background, inside `withTestClock`.
- A function that calls `advance` has `needs TestClock` in its signature.

### Tests that make up their own data

`forAll` calls a function with 200 made-up values, and it has to give true for all of them.
LuaJoon knows the types and the rules on fields, so it tries odd ones that fit: empty texts,
the limits of numbers, accents, the same item twice. Use it for what is always true, such as
that writing and reading give the same, or that a total is never negative.

```joon
import { forAll } from "luajoon.samples"

record Item derives Json { name: string with { min = 1 }, count: integer with { min = 1, max = 99 } }

fn initials(text: string): string
  return text:gsub("(%S)%S*%s*", "%1")
end

fn main()
  forAll(fn(item: Item) => Item.fromJson(Item.toJson(item))?.name == item.name)
  forAll(fn(name: string) => #initials(name) <= #name)
end
```

If it finds values that break it, the test stops and shows the smallest ones, as code:

```
shop_test.joon:9: `forAll` found something that breaks this, after 12 tries:
  item = Item { name = "a", count = 10 }
it gave false
to try the same values again: luajoon test --seed 48213
```

- Every run tries other values. `--seed` repeats one while you look for the mistake. Then keep
  the values that it showed in a test of their own.
- It counts as broken too if the function fails, or stops as with `assert`.
- The function takes one to four values. Rules stand on the fields of a record, so write one for
  a number from 1 to 10. `forAll(f, 1000)` tries more.
- An opaque record needs a function in its module that makes one from other made-up values. Nil
  means that they don't fit, and others are tried. Any record or enum can have one, for what
  its rules can't say:

  ```
  fn Email.sample(name: string): Email? needs Fiber
    return match Email.new(name .. "@a.example") { Ok email => email, BadEmail => nil }
  end
  ```
- Whatever `provide` gives around `forAll` is the same for all values. For an empty database
  each time, `provide` it inside the function.

## Benchmarks

Measure before you say that something is faster. A benchmark is a program called
`bench.joon` or `something_bench.joon`:

```joon
import { bench } from "luajoon.bench"

fn main()
  local numbers: number[] = {}
  for i = 1, 1000 do table.insert(numbers, i * 7919 % 1009) end
  bench("copy and sort 1000 numbers", fn()
    local copy: number[] = {}
    for n in numbers do table.insert(copy, n) end
    table.sort(copy)
    return copy
  end)
end
```

1. `luajoon bench --save` before the change keeps the results in `something_bench.saved.json`.
2. `luajoon bench` after it says what got faster or slower, on LuaJIT and on Lua 5.4.
   Code that is fast on one can be slow on the other.

- "no clear change" means less than 10%, or that it could be chance. Don't run it again
  until it says "faster".
- Return the result, and take the input from a variable, as above. LuaJIT may leave out
  work that nobody uses.
- Only the time that the processor works counts, not waiting. `provide` a service that
  answers at once in place of the network.
- Saved results only mean something on the machine that made them, so don't commit them.

## Changing a program

`luajoon impact <name>` shows, before you make a change, what it would reach:

```
$ luajoon impact find
fn find(id: string): User fails NotFound needs Db
  store.joon:12

Used in 1 place:
  app.joon:30  show  local user = find(id)?

Through them it reaches:
  app.joon: answer
  main.joon: main

Routes: GET /users/:id

Tables behind it: reads users

If it can fail with a new error, or needs a new service:
 add it to `fails` or `needs` of
  app.joon: show, answer
 or handle or provide it before it gets to
  main.joon:7  serve(answer)

Tests that reach it: luajoon test app_test.joon  (2 uses in them)
```

- The name can be a function, a type, a field or a member of a service (`User.name`,
  `Links.find`), a method (`User:greet`), a route (`"GET /users/:id"`), an SQL table or column (`users.name`), or
  a place (`store.joon:12`).
- Use it instead of searching for the name. The compiler knows which `find` is meant, and
  follows it through services, routes and SQL, which a search can't.
- The part about a new error is not a guess: the compiler checks the program as if the
  change were made. Edit the signatures listed there in one go.
- For a route, it lists the links, forms and redirects that lead there. It doesn't see addresses
  that come from a value, or code that isn't LuaJoon.
- `luajoon map` is an overview of a program you don't know: each file with what it
  offers, its routes and tables. `--json` works with both.

## Web apps

`luajoon serve` runs a web app, on http://127.0.0.1:8080. `main` runs once for
each request. `luajoon dev` does the same while you work on it: after each save the
app starts again and open pages reload, or show why it doesn't compile. The same program also runs in OpenResty, an nginx with Lua.
HTML is part of the language, and so are routes, SQL and CSS that the compiler checks:

```joon
import { each, Html } from "luajoon.html"
import { html, Request, Response, text } from "luajoon.server"

record Note { id: integer, title: string }

fn page(title: string, notes: Note[]): Html
  return <html lang="en">
    <head><title>{title}</title></head>
    <body>
      <ul>{each(notes, fn(note) => <li><a href="/notes/{note.id}">{note.title}</a></li>)}</ul>
    </body>
  </html>
end

fn answer(req: Request): Response
  local notes = { Note { id = 1, title = "a < b" } }
  return route req {
    GET "/" => html(200, page("Notes", notes)),
    GET "/notes/:id(integer)" => text(200, "note " .. id),
  }
end

fn get(path: string): string
  local res = answer(Request { method = "GET", path = path, query = {}, headers = {}, body = "" })
  return res.status .. " " .. res.body
end

fn main()
  assert(get("/notes/7") == "200 note 7")
  assert(get("/notes/x"):sub(1, 3) == "404")
  assert(get("/"):match("<li>.*</li>") == '<li><a href="/notes/1">a &lt; b</a></li>')
end
```

- A real app has `serve(answer)` in `main`.
- `:id(integer)` doesn't match `/notes/1.5` or `/notes/x`, so those are 404. `:price(number)`
  also takes fractions, and `:slug` any text.
- `href="/notes/{id}"` of an `<a>` and `action="/notes/{id}"` of a form must fit a `route` of
  the program, and so must the form's method, and `redirect("/notes/" .. id)`. For something else on
  the same site, such as a file that another server gives, write `href={"/other"}`, or put the
  address in a variable for `redirect(other)`.
- **Other websites** can't make a visitor's browser send `POST`, `PUT`, `PATCH` or `DELETE` to the app: `serve`
  and `route` answer 403. For a page that has to, such as a payment company's that sends the visitor back
  with a form, name the website: `POST "/paid" (sent: Paid) from "https://pay.example.com" => ...`. For several, write
  `from { "https://a.example", "https://b.example" }`, or `from paySites` with a list at the top of a
  module. For your own subdomains, write [`from site`](#subdomains). There is no way to allow all. The log names a website that was refused, unless it hides its name. Such a request comes without the
  app's cookies, and any program can send it, so check its signature. Messages from another company's
  server (webhooks) aren't from a browser, so they need nothing, except a check of the signature too.
- **Cookies** of `setCookie` can't be read by scripts, and `serve` sends them only over https if the visitor came that way.
  `req.https` says whether that is so.
- `POST "/notes" (new: NewNote) => add(new)?` reads a form into a `record NewNote derives Form`
  before the line runs. After `GET` it reads what follows `?` in the address. `QUERY "/search" (filters: Filters)` is for
  a search too large for an address: it only reads, but has a body. Links and HTML forms can't send it. A wrong form fails
  with `FormError`, which the function passes on (`fails FormError`) for one `match` to answer. To show the page
  again with what was typed, leave `(new: NewNote)` out, and in the line's function
  use `match NewNote.fromForm(sent) { Ok new => ..., FormError e => ... }` with `local sent = form(req)`.
- For a page that changes while it is open, use `live` from `luajoon.datastar` and
  Datastar's attributes, not JavaScript of your own. Write `data-on:click` with a colon.
  In braces they hold LuaJoon: `` data-on:click={post(`/votes/{id}`)} ``. The compiler
  checks such addresses against the routes, and every `$signal`,
  see [In the browser](#in-the-browser). To hear of changes that others make,
  use [a topic](#telling-everyone-who-is-listening). `examples/poll` is a whole app.
- SQL is checked against your tables, see [Databases](#databases).
- `styles Card from "card.css"` makes `Card.title` out of `.title`.
- In the compiler's repository, `examples/bookmarks` is a whole app with logins, and
  `docs/DECISIONS.md` has every rule.
- Values in HTML are escaped. Never build HTML or SQL by joining strings.

For an API, `json(200, value)` answers with a record. `luajoon openapi` describes
the whole API as OpenAPI, and `GET "/openapi.json" => openapi()` lets the app do so itself.
You write nothing extra: it follows each line of a `route` through your functions, to the
records that it reads and gives, every status, and the answer to every error.

```joon
import { JsonError } from "luajoon.json"
import { json, openapi, Request, Response } from "luajoon.server"

record NewNote derives Json { title: string with { min = 1, description = "Shown in lists" } }
record Problem { error: string }

fn create(req: Request): Response needs Fiber
  return match NewNote.fromJson(req.body) {
    Ok note => json(201, note),
    JsonError e => json(400, Problem { error = e.message }),
  }
end

fn answer(req: Request): Response needs Fiber
  return route req {
    -- Adds a note.
    POST "/notes" => create(req),
    GET "/openapi.json" => openapi({ title = "Notes", version = "1.2.0" }),
  }
end

fn main()
  local req = Request { method = "GET", path = "/openapi.json", query = {}, headers = {}, body = "" }
  local api = answer(req).body
  assert(api:match('"summary":"[^"]*"') == '"summary":"Adds a note"')
  assert(api:match('"201"') and api:match('"400"'))
end
```

- A comment right above a line of the `route` or above a record goes into the description.
- Answer with records. The compiler warns where a type is `unknown`, which says nothing.
- `GET "/notes" (search: Search) => ...`, with `record Search derives Form`, gives the parameters
  after `?` their types and rules.
- Lines that answer with HTML are left out.

### Cookies

```joon
import { Request, Response, text } from "luajoon.server"

enum Theme { Dark, Light }

cookie theme: Theme = Dark with { days = 365 }

fn switch(req: Request): Response
  local other = match theme:get(req) { Dark => Light, Light => Dark }
  return theme:set(text(200, "switched"), other)
end

fn main()
  local req = Request { method = "GET", path = "/", query = {}, headers = { cookie = "theme=Blue" }, body = "" }
  assert(theme:get(req) == Dark)
  assert((switch(req).headers["Set-Cookie"] or ""):match("^[^;]*") == "theme=light")
end
```

- A cookie holds a text, a number, a boolean, a date, a choice of texts, a record that `derives Text`, or an enum
  without fields. What a visitor made up, and doesn't fit, counts as no cookie: `get` gives the default.
- Without a default, write `cookie voter: string? with { days = 30 }`; `get` gives nil then.
- `set` and `clear` give a new response, so return that one.
- Without `with`, the cookie is gone when the browser is closed.
- A visitor can still turn their own `Dark` into `Light`, so never keep there who is an admin. For a login, keep a
  `randomToken()` of `luajoon.auth` in the cookie, and its `digest` in the database.
- `cookie(req, "name")` and `setCookie(page, "name", text)` of `luajoon.web` do the same with plain text, for a name that is
  only known while the program runs, or that isn't a name in LuaJoon.
- Subdomains get a cookie only with [`domain = site`](#subdomains).

### Subdomains

For a site where `ann.writers.example` is Ann's page, make a `Site` at the top level of a module. Its address
comes from outside, since it is another one on your computer:

```joon
import { Request, Response, text } from "luajoon.server"
import { newSite, redirect } from "luajoon.web"

export local site = newSite(os.getenv("SITE_URL") or "http://writers.localhost:8080")

-- One login for all subdomains.
cookie session: string? with { days = 90, domain = site }

fn answer(req: Request): Response
  local writer = site:subdomain(req)
  if writer then return ofWriter(req, writer) end
  return route req {
    GET "/" => text(200, "All writers"),
    -- The pages of the writers send this too.
    POST "/logout" from site => session:clear(redirect(site:url("/"))),
  }
end

fn ofWriter(req: Request, writer: string): Response
  return route req { GET "/:slug" => text(200, `{slug} by {writer}`) }
end

fn main()
  local req = Request { method = "GET", path = "/tea", query = {}, headers = { host = "ann.writers.localhost:8080" }, body = "" }
  assert(answer(req).body == "tea by ann")
  assert(site:url("/tea", "ann") == "http://ann.writers.localhost:8080/tea")
end
```

- With `luajoon dev`, open http://writers.localhost:8080. Browsers take every name that ends in `.localhost` to your own computer.
  It needs a name before `.localhost`, because browsers don't let `ann.localhost` and `localhost` share a login.
- `site:subdomain(req)` is nil at the site itself. It is what the visitor typed, so look it up before you trust it.
- Links to another subdomain need `site:url("/tea", "ann")`. The compiler checks its path against the routes, but it doesn't
  know which subdomain answers which of them.
- A form that one subdomain sends to another needs `from site` on its line. If those pages have a `Referrer-Policy`, it
  has to be `strict-origin-when-cross-origin`, and a `Content-Security-Policy` needs the other address in `form-action`.
- `site:includes(next)` says whether a whole address that a visitor sent, as in `/login?next=...`, stays on the site.
- Every subdomain gets the shared cookies, so never point one at a server of someone else.
- Online, all subdomains need to reach the server: a DNS entry for `*.writers.example`, and a certificate for it.

### Loading pages before the click

```joon
import { Html } from "luajoon.html"
import { html, Request, Response, text } from "luajoon.server"
import { prefetchLinks } from "luajoon.web"

fn page(title: string): Html
  return <html>
    <head><title>{title}</title>{prefetchLinks()}</head>
    <body><a href="/posts/tea">Tea</a> <a href="/posts/new">Write</a></body>
  </html>
end

fn answer(req: Request): Response
  return route req {
    GET "/" => html(200, page("Home")),
    GET "/posts/:slug" prefetch => html(200, page(slug)),
    GET "/posts/new" => text(200, "a form"),
  }
end

fn main()
  local early = { ["sec-purpose"] = "prefetch" }
  local req = Request { method = "GET", path = "/posts/tea", query = {}, headers = early, body = "" }
  assert(answer(req).status == 200)
  -- This line doesn't have the word.
  assert(answer(Request { ...req, path = "/posts/new" }).status == 403)
end
```

- `prefetch` lets the browser load a page as soon as the pointer rests on a link to it. `{prefetchLinks()}` goes in the `<head>` of every page with such
  links, so put it in the layout. With a Content-Security-Policy, pass the nonce: `prefetchLinks(nonce)`.
- Use it for pages that people read one after the other. **It must not be on a line that changes something**, and the compiler refuses that, also for a cookie,
  a counter or `limit.take`.
- To count who opened a page, let the open page say so: `<body data-init={post("/posts/{slug}/seen")}>`, which needs `luajoon.datastar`. It doesn't run
  before the click. The server can't tell, since no request comes when someone clicks on a page that is there already.
- A visitor can see a page that is up to 30 seconds old, but none from before they changed something, logged in or logged out in that browser.
- Links to another subdomain aren't loaded early.

### In the browser

A `signal` is a variable of the page. In braces, Datastar's attributes hold LuaJoon that uses
it, and the compiler turns that into JavaScript:

```joon
import { Html, render } from "luajoon.html"

signal $text = ""
signal $open = false

fn note(longest: integer): Html
  return <form>
    <button type="button" data-on:click={$open = not $open}>Write</button>
    <textarea data-show={$open} data-bind={$text}></textarea>
    <p data-text={`{longest - #$text} left`} data-class:late={#$text > longest - 20}></p>
  </form>
end

fn main()
  assert(render(note(200)):match("Write") == "Write")
end
```

- In braces it is LuaJoon, with the usual types. In quotes it is JavaScript, which the compiler
  can't check, so use quotes only for what braces can't do.
- `data-on:submit={post("/notes")}` asks the server, and so do `get`, `query`, `put`, `patch` and `delete`. A value
  goes in a text between backquotes: `` delete(`/notes/{id}`) ``. The signals go along, for `signals(req)`.
  `post("/pictures", { contentType = "form" })` sends the fields of the form instead, and its files with
  `enctype="multipart/form-data"` on the form.
- There are signals, literals, texts, `and or not`, comparisons, `#`, `..` and arithmetic, and in
  attributes that act, changes such as `$count += 1` and requests. No other call can take a signal yet.
- Parts without a signal, such as `longest`, come from the server, and the visitor can see them.
- `data-signals:text={note.text}` sets a signal to a value of the server.

## Databases

`database` declares a service from a directory of migrations, which are SQL files that make
the tables, step by step. The compiler reads them, so a wrong column doesn't compile, and
rows have types:

```
import { PostgresError } from "luajoon.postgres"

database Blog from postgres "migrations"      -- without `postgres`, it is SQLite

record Post { id: integer, title: string, tags: string[] }

fn tagged(tag: string): Post[] fails PostgresError needs Blog
  return Blog.query("SELECT id, title, tags FROM posts WHERE ? = ANY(tags)", tag)?
end

fn publish(author: integer, title: string): integer fails PostgresError needs Blog & Fiber
  return Blog.transaction(fn()                -- all of it, or nothing
    Blog.execute("UPDATE users SET posts = posts + 1 WHERE id = ?", author)?
    local new = Blog.first("INSERT INTO posts (author, title) VALUES (?, ?) RETURNING id", author, title)?
    return new and new.id or 0
  end)?
end
```

`provide layer Blog => Blog.open(url) in ... end` connects, and first runs the migrations that
the database hasn't had. The address is such as `postgres://user:password@localhost/blog`,
or for SQLite the path of a file. Tests can use SQLite's `":memory:"`.

```sh
luajoon migrate add create users   # makes migrations/<time>_create_users.sql, to fill in
luajoon migrate add likes -r       # with a .down.sql too, which undoes it
luajoon migrate info               # which have run on the database that DATABASE_URL names
luajoon migrate run --dry-run      # what would run, and what it would throw away
luajoon migrate run                # `migrate revert` undoes the latest
luajoon database setup             # creates the database, and runs them
```

- **Never change a migration that has run anywhere else**, not even a comment. Its checksum
  no longer fits then, and `open` fails. Put what is new in another one.
- Each migration is a transaction, so one that fails changes nothing. `CREATE INDEX
  CONCURRENTLY` can't be in one: give it a file whose first line is `-- no-transaction`.
- The same rules and the same table as in sqlx, so a database can be shared with a Rust
  program. The line `-- unchecked` before a statement runs what the compiler can't read.
- `query` gives all rows, `first` the first or nil, and `execute` how many rows changed.
  `unchecked` takes any SQL, and gives rows without types.
- `INT` and `BIGINT` columns are `integer`, and so is a `?` that is compared with one or stored in it.
- `PostgresError` has a `code`, such as "23505" for a second row with the same key, and in
  `constraint` the name of the rule. After any failure in a transaction, Postgres accepts
  nothing more in it, so put what may fail into a `transaction` of its own inside.
- In Postgres, write `TIMESTAMPTZ(3)` for a `Time`, which has milliseconds. Without `(3)`, a time
  that you read is a little earlier than the one in the table, so `=` doesn't find it.
  Whole numbers above 2^53 lose their last digits, so read such an id with `::text`.
- Postgres needs `luajoon serve`, `run` or `test`, and doesn't work in OpenResty.
- A database can also come from one file, `from "schema.sql"`, only for SQLite. To cross over,
  make that file `migrations/1_schema.sql`, write `from "migrations"`, and leave it as it is
  from then on. Files that the program made before keep what they have.

### An admin page

Every database can show its tables on private pages, where you search rows, and add, change and
delete them in forms made from the migrations. A new column appears there by itself:

```
import { fromEnv, Secret } from "luajoon.config"
import { PostgresError } from "luajoon.postgres"
import { Request, Response } from "luajoon.server"
import { redirect } from "luajoon.web"

database Blog from postgres "migrations"

record Settings derives Env { adminPassword: Secret? }

fn admin(req: Request): Response fails PostgresError needs Blog
  local settings = Settings.fromEnv() expect "the settings"
  return Blog.admin(req, { password = settings.adminPassword, hide = { "users.born" } })?
end

fn handle(req: Request): Response fails PostgresError needs Blog
  return route req {
    GET "/admin" => redirect("/admin/"),
    GET "/admin/*page" => admin(req)?,
    POST "/admin/*page" => admin(req)?,
  }
end
```

- It has a login of its own: the one password from the settings, of at least 12 characters.
  Without a password, the pages are "not found" and the log says why.
- It needs https, except on `localhost`. A server in front has to send `X-Forwarded-Proto`, as Caddy does,
  and if it isn't on the same computer, `--proxy` has to name it.
- Columns that sound secret, such as `password` and `token`, are never read. `hide` names more of
  them. `show` names those that only sound so, but never a password.
- `path = "/staff"` is for another address than `/admin`. The route has to fit it.
- Whoever is logged in can change every row, past the rules in your code. Only the database's
  own rules hold there, such as `NOT NULL`, `CHECK` and `REFERENCES`, so write them down.
- nginx.conf needs `lua_shared_dict luajoon_limits 10m;`, as for limits.

## Mail

A mail is written like a page, and `Mailer` sends it. This is a test, which keeps it instead:

```joon
import { Mail, Mailer, MailError, newInbox } from "luajoon.mail"

record User { name: string, email: string }

fn resetMail(user: User, link: string): Mail
  return Mail {
    to = `{user.name} <{user.email}>`,
    subject = "Set a new password",
    html = <div>
      <p>Hello {user.name},</p>
      <p><a href={"/reset/" .. link}>set a new password</a></p>
    </div>,
  }
end

fn main()
  local inbox = newInbox({ from = "Notes <hello@notes.example>", site = "https://notes.example" })
  provide inbox.mailer: Mailer in
    match Mailer.send(resetMail(User { name = "Ann", email = "ann@example.com" }, "k3")) {
      Ok => nil,
      MailError e => print(e.message),
    }
  end
  local sent = inbox.sent[1]
  assert(#inbox.sent == 1 and sent ~= nil and sent.to == "Ann <ann@example.com>")
  assert(sent.text == [[
Hello Ann,

set a new password (https://notes.example/reset/k3)]])
end
```

In a web app, write the link as `href="/reset/{link}"`, which the compiler checks against the routes.
The mailer puts `site` in front. A real app has a mailer from its settings, with `mailUrl: Secret?` and
`site: string`, and sends in the background, with jobs:

```
export local outbox: Jobs<Mail> = newJobs("mail", writeMail, readMail)

outbox:add(resetMail(user, link))?          -- in the code that answers a visitor

provide mailer(settings.mailUrl, { from = "Notes <hello@notes.example>", site = settings.site }): Mailer in
  serveAndRun(answer, fn() work(outbox, fn(mail) Mailer.send(mail)? end) end)
end
```

- `MAIL_URL` is such as `smtp://user:password@mail.example.com:587`, which every company that
  sends mail has, or `file:mails.mbox`. Without one, `luajoon dev` shows each mail in the browser, at
  http://127.0.0.1:8080/_luajoon/mail.
- A job tries again when the mail server is down, but not after a `MailError` with `final = true`,
  such as for an address that doesn't exist. `outbox:failed()` lists those.
- For the link of a reset, use `randomToken()` of `luajoon.auth`, and keep only its `digest` in the
  database. The answer to "I forgot my password" must be the same with and without an account.
- For a newsletter, add one job for each reader, with `unsubscribe = "/unsubscribe/" .. token`. Mail
  programs show a button for it, which sends a `POST` there without a login.
- Mail programs know little CSS. Write it as `style="..."`, not with `styles`.

## Files and pictures

`receive` takes a form with files, `shrink` makes a picture ready for a page, and `Files` keeps it:

```
import { randomToken } from "luajoon.auth"
import { Files, FilesError, PictureError, receive, sendFile, shrink, UploadError } from "luajoon.files"

<form method="post" action="/pictures" enctype="multipart/form-data">
  <input type="file" name="picture" accept="image/jpeg,image/png,image/webp"><button>Send</button>
</form>

fn add(req: Request): Response fails UploadError | PictureError | FilesError needs Files & Fiber
  local sent = receive(req, { size = 20 * 1024 * 1024 })?    -- check the login before this
  local file = sent:file("picture")
  if file == nil then return text(400, "Choose a picture.") end
  local picture = shrink(file, 1600)?                        -- no side longer than 1600 pixels
  local name = `{randomToken()}.{picture.ending}`
  Files.save(name, picture.content)?                         -- and keep `name` in the database
  return redirect("/pictures/" .. name)
end

GET "/pictures/:name" => sendFile(req, name, { forever = true })?,

provide openFiles(settings.filesUrl): Files in serve(answer) end      -- filesUrl: Secret?
```

- `FILES_URL` is `file:uploads` for a directory, or the address of a bucket online that speaks S3, such as
  `https://key:secret@account.r2.cloudflarestorage.com/bucket`. Without one, `luajoon dev` uses `uploads`.
- Nothing of the form is taken before `receive`, so refuse strangers first. `sent.fields` has the texts, for
  `NewPost.fromForm(sent.fields)`. `form(req)` and `POST "/x" (new: X)` can't read such a form.
- Answer an `UploadError` with its `status`. Its `message` and that of a `PictureError` are for the visitor.
- Always `shrink` a visitor's picture: that also proves that it is one, turns it the right way up and removes the place
  where it was taken. Never save under `file.name`, which can be anything.
- `forever` is for names that nobody can guess and that are never used again. Leave it out for what only some may see,
  and check that in the route.
- In a test, `newFormRequest("/pictures", {}, { newUpload("picture", "a.gif", bytes) })` is what a browser sends,
  and `newMemoryFiles()` stands in for `Files`. `examples/album` is a whole app.
- Uploads are held in memory, so this is for pictures and documents, not for videos. It doesn't work in OpenResty.

## Running other programs

`run` of `luajoon.process` runs a program, and gives what it wrote:

```
import { CommandError, run } from "luajoon.process"

fn changed(dir: string): boolean fails CommandError needs Fiber
  return run("git", { "status", "--short" }, { dir = dir })?.out ~= ""
end

run("cargo", { "build" }, { show = true })?              -- its output goes to the terminal at once
run("sort", {}, { input = "b\na\n", env = { LC_ALL = "C" } })?.out

match run("grep", { "-c", word, "--", path }) {
  Ok done => print(done.out),
  CommandError { code = 1 } => print("not there"),       -- the program's own status
  CommandError e => print(e.message),                    -- `grep` ended with status 2: ...
}
```

- A status other than 0 is a `CommandError`, with `code`, `out` and `err`. `code` is nil if the program couldn't start.
- Each argument arrives as it is, because no shell reads it. So write `{ "log", "-n", "5" }`, not `"log -n 5"`. A text from
  outside that begins with `-` can still be an option; put `"--"` before it where the program knows that.
- For pipes and `*`, start a shell, and give it texts from outside as arguments, never inside of the script:
  `run("sh", { "-c", "ls *.txt | grep -- \"$1\"", "sh", word })`.
- `timeout`, Ctrl+C and a visitor who leaves stop the program, with all that it has started.
- It works in `luajoon run`, `test` and `serve` and in programs of `build --program`, not in OpenResty or in Lua files.

## In another project

Put this in that project's CLAUDE.md or AGENTS.md:

> The code is in LuaJoon. Run `luajoon guide` before writing any. Run `luajoon impact
> <name>` before changing anything that other code uses, `luajoon check` after each change,
> and `luajoon check --strict` and `luajoon test` before finishing. Use `luajoon doc <name>` instead of guessing.
