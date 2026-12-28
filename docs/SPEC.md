# LuaJoon language spec

The reference for the language as the compiler has it, on 2026-12-26. It replaces the first draft of 2026-12-24, which was written before there was a compiler. The text is also a [Claude Doc](https://claude.ai/artifact/2jFVm1vQtm2sYZF9kGWquy).

[GUIDE.md](GUIDE.md) teaches the language, [DECISIONS.md](DECISIONS.md) says why things are as they are, and `luajoon doc` lists what the library offers.

## Scope

LuaJoon is a typed Lua dialect. The compiler works out which errors a function can fail with and which services it needs, and rejects a program that forgets one. It writes plain Lua that runs on the LuaJoon runtime.

- **Source files** end in `.joon`, and declarations for Lua code in `.d.joon`. The command, packages and Lua modules are called `luajoon`.
- **Targets:** LuaJIT 2.1 and Lua 5.4. SQLite, `luajoon.auth` and functions in Rust need LuaJIT. Postgres works in `luajoon serve`, `run` and `test`.
- **Calling a function runs it.** To delay, retry or time out work, pass a function.
- **Nothing is stable yet.** Every module of the library is `unstable`, and the language can still change too.

**Not in the language:** classes and inheritance, metatables written by hand, `goto`, bitwise operators, coroutines, a block that handles the errors of all statements in it, and syntax for concurrency, which is ordinary functions in `luajoon.std`. There is no formatter.

## A complete example

This two-file program prints `Ari` and then `guest`. The compiler's tests check that it becomes exactly the Lua shown.

### users.joon

```
error NotFound { id: string }
record User { id: string, name: string }
service Db fn find(id: string): User? end

export fn getUser(id: string): User fails NotFound needs Db
  return Db.find(id) or fail NotFound { id = id }
end

export fn map<T, U, fails e, needs r>(xs: T[], f: fn(T): U fails e needs r): U[] fails e needs r
  local out: U[] = {}
  for i, x in ipairs(xs) do out[i] = f(x)? end
  return out
end
```

Compiles to:

```lua
local rt = require("luajoon.lang")



local function getUser(id)
  return rt.use("users/Db").find(id) or rt.fail({ _tag = "users/NotFound", id = id })
end

local function map(xs, f)
  local out = {}
  for i, x in ipairs(xs) do out[i] = f(x) end
  return out
end
return { getUser = getUser, map = map }
```

### main.joon

```
import { getUser, map, User, NotFound, Db } from "users"
local guest: User = { id = "0", name = "guest" }
local memoryDb: Db = { find = fn(id) if id == "a" then return { id = "a", name = "Ari" } end return nil end }

fn nameOf(id: string): string needs Db
  local user = match getUser(id) { Ok user => user, NotFound => guest }
  return user.name
end

fn main()
  provide memoryDb: Db in
    for name in map({ "a", "zz" }, nameOf) do print(name) end
  end
end
```

Compiles to:

```lua
local rt = require("luajoon.lang"); local getUser, map = require("users").getUser, require("users").map
local guest = { id = "0", name = "guest" }
local memoryDb = { find = function(id) if id == "a" then return { id = "a", name = "Ari" } end; return nil end }

local function nameOf(id)
  local user; do local tag, value = rt.try(getUser, id); if tag == true then user = value elseif tag == "users/NotFound" then user = guest else rt.unmatched(tag) end end
  return user.name
end

local function main()
  rt.provide("users/Db", memoryDb, function()
    for _, name in ipairs(map({ "a", "zz" }, nameOf)) do print(name) end
  end)
end
rt.main(main)
```

Two mistakes the compiler must reject:

- Calling only `getUser(id)` in `nameOf`: “`getUser` can fail with `NotFound`, and nothing here deals with that.” With a `?` after it: “`nameOf` can fail with `NotFound`, but its signature doesn’t say so.”
- Removing the `provide` in `main`: “`main` needs the service `Db`, which nothing provides.”

## Grammar

The notation: `{ x }` repeats, `[ x ]` is optional, quoted text is literal, and `list(x)` is `x { "," x } [ "," ]`.

```
module    = { import } { [ "export" ] decl | [ "export" ] function | [ "export" ] cached | [ "export" ] "local" ... | test | stat }
import    = "import" "{" list([ "$" ] Name) "}" "from" String
decl      = record | enum | interface | error | service | alias | newtype | const | database | styles | signal | cookie
test      = "test" String block "end"

record    = [ "opaque" ] "record" Name [ generics ] [ derives ] "{" [ list(field) ] "}"
enum      = "enum" Name [ generics ] [ derives ] [ "with" "{" "tag" "=" String "}" ] "{" list(variant) "}"
variant   = Name [ "as" String ] [ "{" [ list(field) ] "}" ]
interface = "interface" Name [ generics ] "{" [ list(member) ] "}"
error     = "error" Name "{" [ list(plain) ] "}"
service   = "service" Name { named [ "," ] } "end"
alias     = "type" Name [ generics ] [ derives ] "=" type
newtype   = "newtype" Name "=" ( "string" | "number" | "integer" )
const     = "const" Name [ ":" type ] "=" expr
database  = "database" Name "from" ["postgres"] String
styles    = "styles" Name "from" String
signal    = "signal" "$"Name [ ":" type ] "=" ( String | [ "-" ] Number | "true" | "false" )
cookie    = "cookie" Name ":" type [ "=" expr ] [ "with" "{" option { "," option } "}" ]
option    = ( "days" | "seconds" ) "=" Number | "domain" "=" expr

derives   = "derives" Name { "," Name }
plain     = [ "read" ] Name ":" type
field     = [ "read" ] Name [ "as" String ] ":" type [ "with" "{" list(option) "}" ]
option    = Name "=" ( String | [ "-" ] Number | "true" | "false" | Name )
member    = plain | "fn" Name fntype
named     = Name ":" type | "fn" Name fntype

function  = "fn" Name [ generics ] [ ( ":" | "." ) Name [ generics ] ] "(" [ params ] ")" signature block "end"
cached    = "cached" "fn" Name [ ( ":" | "." ) Name ] "(" [ params ] ")" signature [ "with" "{" "max" "=" Number "}" ] block "end"
generics  = "<" generic { "," generic } ">"
generic   = Name | "fails" Name | "needs" Name
params    = param { "," param } [ "," rest ] | rest
param     = Name ":" type [ "=" expr ]
rest      = "..." Name ":" type
signature = [ ":" result ] effects
effects   = [ "fails" Name { "|" Name } ] [ "needs" Name { "&" Name } ]
result    = type | "(" type "," type { "," type } ")"

type      = opt { "|" opt }
opt       = [ "read" ] prim { "[" "]" | "?" }
prim      = "nil" | String
          | Name [ "<" type { "," type } ">" ]
          | "{" "[" type "]" ":" type "}"
          | "fn" fntype
          | "layer" Name { "&" Name } effects
          | "(" type ")"
fntype    = [ generics ] "(" [ tparams ] ")" signature
tparams   = tparam { "," tparam } [ "," "..." tparam ] | "..." tparam
tparam    = [ Name ":" ] type

stat      = Lua's statements, without `goto` and `local function`
          | "local" Name [ ":" type ] { "," Name [ ":" type ] } [ "=" exprs ]
          | function
          | target ( "+=" | "-=" | "*=" | "/=" | "%=" | "^=" | "..=" ) expr
          | "continue"
          | "provide" list(given) "in" block "end"
          | call-like expr
given     = expr ":" Name | expr

expr      = Lua's expressions, where the last argument of a call can be "..." expr
          | "fail" expr
          | expr "?"
          | expr "expect" String
          | Name "{" ... "}"
          | [ Name ] "{" "..." expr { "," Name "=" expr } "}"
          | expr "|>" expr
          | expr "as" type
          | "`" { text | "{" expr "}" } "`"
          | "fn" "(" [ lparams ] ")" ( "=>" expr | signature block "end" )
          | "match" expr "{" list(case) "}"
          | "route" Name { "." Name } "{" list(line) "}"
          | "layer" Name "=>" expr
          | "layer" "{" list(expr) "}"
          | HTML
lparams   = like params, where each type can be left out
line      = ( Name String [ "(" Name ":" Name ")" ] [ "from" sites ] | "_" ) "=>" expr
sites     = String | Name | "{" list( String | Name ) "}"
case      = ( pattern | "Ok" ( [ list(Name) ] | fields [ Name ] ) ) [ "if" expr ] "=>" ( expr | "do" block "end" )
pattern   = ( Name { "|" Name } [ fields ] | plains { "|" plains } | "_" ) [ Name ]
plains    = String | [ "-" ] Number | "true" | "false" | "nil"
fields    = "{" list( Name [ "=" pattern ] ) "}"
path      = ( Method String | "_" ) "=>" expr

declaration file = { import } { [ stability ] "extern" "module" String { [ stability ] ( decl | [ "pure" ] named ) [ "," ] } "end" }
stability = "stable" | "unstable" | "deprecated"
```

**Rules the grammar can't show**

- **Declarations** stand at the top level of a module, after the imports. Functions can also be defined inside others.
- **`?`** stands right after a call or a closing parenthesis, without a space, and more can follow: `find(id)?.name`. After `as`, a `?` belongs to the type, so it takes parentheses, as in `(x as number)?`. So does one for an operator: `(a / b)?`.
- **`expect`** and **`as`** bind tightly: `f() expect "why" + 1` is `(f() expect "why") + 1`. The text can also be in backticks. `expect` stands on the same line as the end of the call.
- **Services** are joined with `&`, since a comma would be ambiguous in a parameter list, as in `f: fn() needs A, b: string`.
- **Calls** need parentheses: `f"..."` isn't supported, and `Name{...}` makes a record or an error. The `(` must be on the same line as the function. A record that is written out needs parentheses before `:` or `.`, as in `(Box { value = 3 }):get()`.
- **Short functions:** the body of `fn(x) => expr` extends as far as possible. It can't have a written result or effects.
- **A statement** that is an expression must be a call, also with `?` or `expect` after it, a `fail` or a `match`.
- **Reserved words** are Lua's, `goto` included, and `export`, `fail`, `fails`, `fn` and `provide`. These five still work as names of fields. Other words with a meaning, such as `needs`, `match` and `cookie`, are ordinary names wherever that meaning doesn't fit.
- **All other words are names** except where they start something: `error("x")` and `type(x)` are calls, and variables can be called `match`, `expect`, `cached`, `cookie`, `read`, `layer`, `route` or `const`.
- **`match`** is a keyword only before a name, a text or a number on the same line. So a table made on the spot goes in a `local` first.
- **`|>`** binds more tightly than comparisons, and less than `..` and arithmetic: `a + b |> f == c` is `f(a + b) == c`. On its right stands one function or call, with what follows it, such as `?` or a method. It can start a line.
- **`do ... end` in a case** works only where the `match` stands as a statement.
- **`<` starts HTML** where a value can start, and compares everywhere else.
- **Text in backticks** takes strings and numbers, and can span lines. A brace is written `\{`.

## Modules and programs

- `import { x } from "db.users"` reads `db/users.joon`, or else `db/users.d.joon`, relative to the program's first file or, in a [project](#projects), to `src/`. Modules can't import each other in a cycle.
- Functions and variables need `export` to be imported. Types, errors and services don't.
- `"native.pdf"` stands for the Rust file `native/src/pdf.rs`, and `"pets"` also for an API's description in `pets.openapi.json`. See [Other sources of modules](#other-sources-of-modules).
- A program starts at `fn main()`, which takes and returns nothing. In a web app it runs once for each request. A file with [tests](#tests) has those instead.
- Code outside functions can't fail, use a service or wait.
- Functions can call functions defined further down in the same module. Variables, and code outside functions, see only what is above them. Inside a function, everything is seen only from its definition on.
- `string`, `table`, `math`, `os`, `io` and Lua's basic functions need no import. Only what is the same on both targets is there.

### Projects

A directory with `src/main.joon` is a project. There is no project file.

- Commands without a file take `src/main.joon`, or else `main.joon`, in the current directory. `luajoon run -- a b` passes arguments to it.
- Modules in `src/` have their names from there, also for imports in a deeper directory and for tests beside the code.
- Files in `tests/` can import what is in `src/` and in `tests/`. A name that both have is an error. A module in `src/` can't import one in `tests/`.
- The crate `native/` is beside `src/`. A `database` looks for its schema or migrations next to the module, and then beside `src/`. `const` reads files from the project's directory.
- `luajoon new my-app` makes a project. `luajoon build --program` gives the program of `src/main.joon` the name of the project's directory.

## Types

Checking is local: parameters are annotated, expected types flow inward to tables and short functions, and results flow outward.

| Type | Values |
|---|---|
| `nil`, `boolean`, `number`, `string` | As in Lua |
| `integer` | A `number` without a fraction. See [Whole numbers](#whole-numbers). |
| `unknown` | Anything. `x as T` checks what it is. |
| `never` | None: the result of a function that doesn't return, such as `error`. |
| `"open"` | Exactly this text. |
| A `newtype`, such as `UserId` | A string or number with a type of its own. See [Newtypes](#newtypes). |
| `T?` | `T` or nil |
| `T[]` | A list. It can't hold nil. |
| `{[K]: V}` | A map |
| `read T[]`, `read {[K]: V}` | A list or map that can't be changed through this name |
| A record, enum, case of an enum, error, service or interface | By name, such as `User` or `Box<number>` |
| `fn(T, U): V fails E needs S` | A function |
| `layer S fails E needs R` | A recipe for a service |

- **Names count:** two records with the same fields are different types. A table literal is accepted where a record, an error or a service is expected, if its fields match.
- **Lists and maps:** indexing gives `T?` or `V?`, while `ipairs` and `pairs` give the plain type. Setting an entry of a map to nil removes it.
- **What they hold must match exactly**, because they can be written to: a `Page[]` isn't a `Link[]`. It is a `read Link[]`, since nothing can be added through that.
- **Enums** list the cases of a type, and `|` joins texts, cases or errors, never a mix. See [Enums and match](#enums-and-match).
- **`x as T`** works on `unknown`, and `x as integer` also on a `number`. The running program checks the value, with the rules on its fields, and gives a copy with the parts that `T` has. It fails with `CastError` of `luajoon.std` if the value doesn't fit. Functions, interfaces, services, errors and type parameters can't be checked, so the compiler refuses them.
- **`==`** between types that have no value in common is an error.
- **`a and b or c`** has the type of `b` or `c`. It gives `c` when `b` is nil or false, as in Lua.
- **An empty table**, and nil, need a type that says what they can hold: `local names: string[] = {}`.
- **A `type`** can have type parameters, but can't refer to itself. A record can.

### Whole numbers

```joon
import { parseInteger } from "luajoon.std"

fn pages(posts: integer, size: integer): integer
  return math.floor((posts + size - 1) / size)
end

fn sum(votes: read integer[]): integer
  local total = 0
  for v in votes do total += v end
  return total
end

fn main()
  assert(pages(21, 10) == 3 and sum({ 2, 3 }) == 5 and parseInteger("12") == 12 and parseInteger("1.5") == nil)
end
```

- **An `integer` fits a `number`**, and not the other way. It is for ids, counts and positions. It goes from -9007199254740991 to 9007199254740991 (2^53 - 1), since Lua can't tell larger ones apart. Reading one from outside checks that, but arithmetic doesn't.
- **What gives one:** `1` and `60 * 60` where one is wanted; `+`, `-`, `*` and `%` of two; `#list`; `math.floor` and `math.ceil`; `math.max`, `math.min`, `math.abs` and `math.random` of others. `/` and `^` give a `number`.
- **From a `number`:** `math.floor(x)`, or `x as integer`, which fails with `CastError` if `x` isn't whole. `parseInteger(text)` of `luajoon.std` reads one from a text.
- **A local without a type** that starts as an `integer` is one, unless something else is assigned to it anywhere. Then it is a `number`.
- **A list without a type**, `local xs = { 1, 2 }`, is a `number[]`. Write `local xs: integer[] = { 1, 2 }` for the other.

### Newtypes

```joon
newtype UserId = string
newtype OrderId = string
record Order { id: OrderId, by: UserId }

fn greet(id: UserId): string return "Hello " .. id end

fn main()
  local order = Order { id = OrderId("o1"), by = UserId("u7") }
  assert(greet(order.by) == "Hello u7" and order.id:upper() == "O1")
  -- `greet(order.id)` and `greet("u7")` don't compile.
end
```

- **`UserId(text)`** makes one. It costs nothing: the running program has only the text.
- **It fits its string or number**, so everything that takes a `string` takes a `UserId`. The other way needs `UserId(...)`.
- **Two different ones** are never equal, and `+`, `-`, `%`, `<` and the like can't mix them. Arithmetic gives a plain number, as `price * count` is no count: write `Cents(a + b)`.
- **From outside:** JSON, `as` and the rows of checked SQL give one where a record's field says so. They check only that it is a string, a number or a whole number. Rules on the field work as on any other.
- It can't have functions of its own. For that, and for anything but strings and numbers, use a record.

### Checks for nil

A value of type `T?` counts as `T` after a check: `== nil`, `~= nil`, plain truth, `and`, `or`, `not`, `assert(x)` as a value, or a branch that returns, fails or stops the program.

- **On a local**, the check lasts until something assigns to it. In a nested function it counts only if nothing in the function around it assigns to the local.
- **On a field**, such as `user.boss.name`, and on an entry, such as `groups[name]` or `xs[1]`, it ends with a call of one of the program's functions, and with an assignment to a field of the same name, or to any entry. `print`, `table.insert` and Lua's other functions that take no function don't end a check on a field. `table.insert`, `table.remove` and `table.sort` end those on entries of lists.
- **On a field declared with `read`** in a record, it lasts like one on a local.
- **A key** can be a variable, a field or a literal. For others, such as `xs[i + 1]`, copy the entry to a local.

## Records

```joon
record User {
  read id: number,       -- set when the record is made, and never again
  name: string,
  email: string?,        -- can be left out
}

record Box<T> { value: T, next: Box<T>? }

fn User:greet(greeting: string = "Hello"): string
  return `{greeting} {self.name}`
end

fn User.new(name: string): User
  return User { id = 1, name = name }
end

fn Box<T>:get(): T return self.value end

fn main()
  assert(User.new("Ann"):greet() == "Hello Ann")
  local box = Box { value = 3 }
  assert(box:get() == 3)
end
```

- A record is a plain table without a metatable, so one from JSON, SQL or Lua has its methods too.
- **Methods** stand at the top level of the module that declares the record. Their signatures are written out in full, and they need no `export` or import.
- `fn User:greet()` has the record as `self`. `fn User.new()` has none. A method can't have the name of a field.
- As a value, `User.greet` takes the record first.

### Copies with changes

```joon
record User { read id: number, name: string, age: number? }

fn birthday(user: User): User
  return User { ...user, age = (user.age or 0) + 1 }
end

fn main()
  local ann = User { id = 1, name = "Ann", age = 30 }
  local older = birthday(ann)
  assert(ann.age == 30 and older.age == 31 and older.name == "Ann")
end
```

- `...user` comes first and only once. What follows takes the place of what it copies, also in `read` fields, and `age = nil` leaves a field empty.
- It works on a record, a case of an enum or an error, not on a list, a map or an enum. Use `match` to see which case an enum is.
- The copy isn't deep: a list in it is the same list. Only the fields that the type declares are copied.

### Opaque records

```joon
error BadEmail { text: string }

opaque record Email { text: string }

fn Email.new(text: string): Email fails BadEmail
  if not text:find("@", 1, true) then fail BadEmail { text = text } end
  return Email { text = text:lower() }
end

fn main()
  assert((match Email.new("Ann@Example.com") { Ok e => e.text, BadEmail => nil }) == "ann@example.com")
  assert((match Email.new("nobody") { Ok => nil, BadEmail e => "not " .. e.text }) == "not nobody")
end
```

- **Only the module that declares it** can make one or change its fields. In that module it is a record like any other.
- **Other modules** can hold one, pass it on, call its methods and read its fields, also in a `match`. They see a list or map in a field, and those inside it, as `read`. A plain record in a field can still be changed.
- **The other ways to make one** are closed to them too: `{ ...email, text = "x" }`, `x as Email`, also inside another type, and the rows of a query.
- **`derives Text`** is the only derive it can have, since that calls `Email.fromText`. So JSON, forms, settings and rows can hold an `Email`, and it is checked there as well.
- As an interface, its fields count as `read`.
- Only a record can be opaque. An enum or a list goes in one of its fields.

### Operators

`fn Vec:__add(other: Vec): Vec` makes `a + b` work. The names are `__add`, `__sub`, `__mul`, `__div`, `__mod`, `__pow`, `__concat`, `__eq`, `__lt`, `__le`, `__unm` and `__len`.

- The left side decides, so there is no `2 * v`. `a > b` is `b < a`.
- They can fail or use services, like any method.
- Without `__eq`, `==` asks whether both are the same table. With it, nil equals only nil.

### Interfaces

`interface Named { read name: string, fn show(): string }` is met by every record, or enum, that has all of it. Nothing has to be declared.

- A field without `read` can be assigned, so the record's field must have exactly that type and not be `read` itself.
- A record gets a metatable when it becomes an interface with methods. That happens to the value itself, so a `User[]` isn't a `Named[]`.
- `|` can't join interfaces, and `match` can't take one apart.

## Functions

- **Signatures:** if nothing of result, `fails` and `needs` is written, the compiler works them all out. If any part is written, all of it is checked. An exported function is always checked, so one with nothing written returns nothing and has no effects.
- **Defaults:** `n: number = 1` can be left out or be nil, and is a `number` inside. The default is worked out at each call and may use the parameters before it.
- **Any number of arguments:** `...parts: string` is a list inside the function. `f(...list)` passes a list on, as the last argument, to a function that takes any number.
- **Several results:** `fn divide(a: number, b: number): (number, number)` ends with `return x, y`. Wherever one value is wanted, only the first counts. Where a function takes any number, as `print` does, a call as the last argument gives all of its results.
- **Optional parameters:** one of type `T?` can be left out if it comes last.
- **A function fits a function type** if it takes what the type gives, gives what the type wants, and has no more effects. It may take fewer parameters, but can't give more results.
- **`for` loops** go over a list, as in `for post in posts do`, an iterator, or numbers. `ipairs(list)` gives the positions too, and `pairs(map)` the keys and values.

### Cached functions

```joon
cached fn area(width: number, height: number): number with { max = 500 }
  return width * height
end

fn main()
  assert(area(2, 3) == 6 and area(2, 3) == 6)
end
```

A `cached` function keeps its answers, and gives one again for the same arguments.

- **Arguments are the same** if everything in them is, however deep. `f(x)` and `f(x, nil)` are the same call.
- **It keeps `max` answers,** or 1000. When there are more, the one that was used longest ago goes.
- **The answer may depend only on the arguments.** The compiler follows everything that the function uses, also into other modules, and refuses services, functions that aren't `pure` and variables that can change. So it can use these variables: a `const` that is `read` all the way in, and a variable that nothing assigns to and that holds a text, a number, a boolean, a date or HTML.
- **`pure`** in a declaration file, as in `pure fn upper(s: string): string`, says that a function of Lua gives the same for the same arguments and does nothing else. What it returns, such as a `Set`, may have methods that are the same. This is trusted, not checked.
- **Its parameters and results are data:** no functions, services, layers, interfaces, `unknown`, `Secret` or records with methods from Lua. It has at least one result, and no type parameters.
- **Tables are copied** on the way in and out, unless nobody can change them, so the program runs as it would without `cached`.
- **A failure isn't kept.** If the function `needs Fiber`, others who ask for the same answer meanwhile wait for the first.
- It stands at the top level of a module, and can be exported or belong to a record, as in `cached fn Post:html(): Html`.

### Pipes

```joon
fn trim(text: string): string return (text:gsub("^%s+", "")) end
fn surround(text: string, with: string): string return with .. text .. with end

fn main()
  local loud = "  hello"
    |> trim
    |> surround("*")
    |> string.upper
  assert(loud == "*HELLO*")
  assert((3 |> (fn(n) => n * 2)) == 6)
end
```

- `x |> f` is `f(x)`, and `x |> f(a)` is `f(x, a)`: the value comes before the other arguments.
- The value goes to the first call on the right. What follows goes on with its result: `id |> load?` is `load(id)?`, `id |> load expect "why"` is `load(id) expect "why"`, and `list |> newest(3):map(f)` is `newest(list, 3):map(f)`. To call what a call gives, use parentheses: `x |> (pick(a))`.
- `x |> user:greet()` is `user:greet(x)`. For the methods of `x` itself, `x:trim()` needs no pipe.
- `match id |> load { ... }` handles the errors of `load`.

## Lists and iterators

Lists and iterators have the same methods, without an import.

```joon
record Post { title: string, score: number, tags: string[] }

fn main()
  local posts: Post[] = {
    { title = "Lua", score = 3, tags = { "language" } },
    { title = "Goats", score = 1, tags = { "animals", "climbing" } },
    { title = "Rust", score = 2, tags = { "language" } },
  }
  local best = posts
    :filter(fn(p) => p.score > 1)
    :sortBy(fn(p) => p.score)
    :map(fn(p) => p.title)
  assert(table.concat(best, ", ") == "Rust, Lua")

  -- One item at a time, only until there are two.
  local tags = posts:iter():flatMap(fn(p) => p.tags):take(2):toList()
  assert(table.concat(tags, ", ") == "language, animals")
end
```

| Method | On a list | On an iterator |
|---|---|---|
| `map(f)`, `filter(test)`, `take(count)`, `drop(count)` | A new list | An iterator |
| `flatMap(f)`, where `f` gives a list | One new list | An iterator over the items of each |
| `sortBy(key)`, `groupBy(key)` | A new list; a map of lists | The same, so these go through all of it |
| `find(test)` | The first item that passes, or nil | The same |
| `any(test)`, `all(test)` | A boolean | The same |
| `fold(start, f)` | What `f(sum, item)` gives in the end | The same |
| `iter()` | An iterator | |
| `toList()` | | A list |

- **An iterator** is any function that takes nothing, and gives the next value or nil at the end: `xs:iter()`, `text:gmatch("%a+")`, `set:each()`, or one of the program's own. Its type is `fn(): T?`. If it gives several values, the methods see the first.
- **A list** goes through each step as a whole: `filter` is done before `map` begins. It is never changed.
- **An iterator** does nothing until something uses it: a `for` loop, `toList`, `fold` and so on. Then each value goes through all the steps before the next one is made. It can be used once.
- **Errors and services** of a callback are those of the call, as in `ids:map(load)?`. On an iterator they are part of its type, and show where it is used: `ids:iter():map(load):toList()?`. The first failure ends it.
- **Speed:** a chain that ends where it is written, as in `posts:iter():filter(f):map(g):toList()`, becomes one loop without lists in between. On a list that needs short functions that only work something out, since the steps would otherwise run in another order. A chain that ends elsewhere works the same, only slower.
- **`map`** can't give nil, which would end the result. `flatMap` with a list of none or one leaves items out.
- **`sortBy`** takes keys that are numbers, strings, dates or times. Items with the same key keep their order.
- A result that nothing uses, as in the statement `posts:sortBy(...)`, is an error.

## Enums and match

```joon
type Status = "open" | "done"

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

fn Video:hours(): number return self.minutes / 60 end

fn main()
  local links: Link[] = {
    Page { title = "Lua", status = "open" },
    Video { title = "Rust", minutes = 90 },
    Missing,
  }
  assert(table.concat(links:map(fn(link) => link:label()), "; ") == "Lua; Rust (90 min); nothing here")
  assert((Video { title = "Zig", minutes = 90 }):hours() == 1.5)
end
```

- **An enum** is a type whose values are one of its cases. A case goes by its own name, `Page` and not `Link.Page`, so two cases in one module can't share a name, nor a case and a record. Importing a case needs its name too: `import { Link, Page } from "links"`.
- **Each case is a type of its own**, with everything that a record has: `with`, `read`, `as`, copies and methods. A function can take only a `Page`. A `Page` is a `Link`, and a `Link` becomes a `Page` through `match`.
- **A case without fields** is written as just its name, also as a value.
- **Methods:** `fn Link:label()` belongs to every case, and `fn Video:hours()` to one. A method of the enum can't have the name of a field or a method of a case. `fn Link.parse(text: string): Link` has no `self`. Operators such as `__add` and `__eq` work as in a record.
- **`==` with a case that has no fields** asks whether it is that one, and narrows like a check for nil. Two other values are equal only if they are the same table, unless `__eq` says otherwise.
- **Fields and methods** that all cases have, with one type, can be used without a `match`.
- **Type parameters** belong to the enum: `enum Maybe<T> { Some { value: T }, None }`.
- **`|` joins cases** where a type needs only some, as in `Page | Video`, also those of different enums. It doesn't join records: `match` couldn't tell them apart.
- **Texts:** `Status` fits `string`. A `string` doesn't fit `Status` until a `match` has looked at it. A text in the program is a `string` unless a choice is expected there.
- **`flag and Page { ... } or Missing`** is a `Link`, since both are cases of it. Cases of different enums need a place that expects them.
- **`match`** works on enums, records, choices, strings, numbers, booleans and errors, each also with nil. Every case must be covered, and one that can't happen or happens twice is an error. `_` takes the rest and comes last.
- **`match` on a call that can fail** looks at whether it did, not at the value. See [Calls that can fail](#calls-that-can-fail).

### Cases that look inside

```joon
enum Place {
  Home { city: string },
  Shop { name: string, open: boolean },
}
record Order { total: number, express: boolean, to: Place, note: string? }

fn plan(order: Order): string
  return match order {
    Order { express = true, total } if total > 1000 => `free, for {total}`,
    Order { to = Home { city = "Pune" | "Goa" } } => "by bike",
    Order { to = Shop { open = false, name } } => `{name} is closed`,
    Order { note = nil, total = _ sum } => `by post, for {sum}`,
    Order o => `by post: {o.note}`,
  }
end

fn size(n: number): string
  return match n { 0 => "none", 1 | 2 => "few", _ if n < 0 => "less than none", _ => "many" }
end

fn main()
  local home = Home { city = "Goa" }
  assert(plan(Order { total = 2000, express = true, to = home }) == "free, for 2000")
  assert(plan(Order { total = 20, express = false, to = home }) == "by bike")
  assert(plan(Order { total = 20, express = false, to = Shop { name = "Ink", open = true } }) == "by post, for 20")
  assert(size(2) == "few" and size(-1) == "less than none" and size(7) == "many")
end
```

- **`Order { total }`** names the field `total`. `total = 5`, `state = "a" | "b"`, `note = nil` and `to = Home { city }` ask something of a field, and the case applies only if all of it holds. Fields that aren't listed can be anything.
- **A name after a pattern** names that value: `to = Home h`. So `total = _ sum` gives a field another name.
- **`if`** after a pattern adds a condition, which can use the names.
- **Every value needs a case**, and the message names one without: `Order { express = false }`. A case with an `if` doesn't count for this, since its condition may be false.
- **A case takes only what the ones before it left.** After `User { email = nil }`, the `email` of the next `User` isn't nil.
- `Ok { name }` and `NotFound { id }` look inside in the same way.

## Calls that can fail

```joon
error NotFound { id: string }
error Refused { why: string }

fn find(id: string): (string, number) fails NotFound | Refused
  if id == "" then fail Refused { why = "no id" } end
  if id == "zz" then fail NotFound { id = id } end
  return "Ann", 30
end

-- Pass the errors on. The signature lists them.
fn greet(id: string): string fails NotFound | Refused
  return "Hello " .. find(id)?
end

-- Handle them.
fn show(id: string): string needs Fiber
  return match find(id) {
    Ok name, age => `{name}, {age}`,
    NotFound e => "no " .. e.id,
    _ => "refused",
  }
end

fn main()
  assert(show("a") == "Ann, 30" and show("zz") == "no zz" and show("") == "refused")
  -- Stop the program.
  assert((greet("a") expect "Ann is there") == "Hello Ann")
end
```

A call of something that can fail must say what happens then, in one of three ways. That also goes for `x as T`, and for an operator of a record that can fail.

- **`f()?`** passes every error on: it leaves the function at once, and the error must be in its `fails`. In a short function it leaves only that one, as in `timeout(50, fn() => f()?)?`.
- **`match f() { ... }`** handles them. `Ok` is the case for a call that didn't fail, and can name what it gave, also several values. There must be a case for `Ok` and for each error, or `_` for the errors that are left. `_` never stands for `Ok`. An error can't be called `Ok`; a record can, for a `match` on a value. The errors in the arguments of `f` aren't part of it, and need a `?` or a `match` of their own.
- **`f() expect "why"`** makes a failure a defect, with this text and what the error says. Nothing shows it in the signature.

Where nothing can fail, `?`, `expect` and `Ok` are errors. So the places where a function can be left early are exactly those with a `?`, a `fail` or a `return`.

- **To look at the value too**, write `match f()? { ... }`, or another `match` inside `Ok v => ...`.
- **To handle some errors**, pass the others on with `_ e => fail e`.
- **A layer that can fail** is built by a `provide`, so the `?` stands there: `provide database? in`. One that is written out in the `provide` has it in its own code, as in `provide layer Db => open()? in`.
- **A `for` loop** has no place for a `?` at each step, so an iterator that can fail can't be looped over. Go over `it:toList()?`, or call what can fail in the body.
- **`const x = f()?`** fails while compiling.

## Effects

Every function type has two sets: the errors it can fail with (`fails`), and the services it needs from outside (`needs`).

| Expression | Errors | Services |
|---|---|---|
| `f()`, `f()?` | adds the errors of `f`, which need the `?` | adds the services of `f` |
| `fail e` | adds the error `e`; its own type is `never` | adds `Fiber` |
| `Db.member` | nothing | adds `Db` and `Fiber` |
| `match f() { Ok v => a, E => b }` | those of `a` and `b`, and of the arguments of `f` | those of `f`, `a` and `b`, and `Fiber` |
| `f() expect "why"` | those of the arguments of `f` | those of `f`, and `Fiber` |
| `provide v: S in b` | those of `v` and `b` | removes `S` from `b`, then adds those of `v`, and `Fiber` |
| `provide l in b`, with a layer | those of `l` and `b` | removes what `l` gives from `b`, then adds what `l` needs, and `Fiber` |
| `fn ... end`, `layer S => x` | nothing until it is called or built | nothing until it is called or built |

### Fiber

`Fiber` is a built-in service that means "this must run inside a LuaJoon fiber", a task that can wait. It exists because a function without errors and services isn't always safe as a callback from C: a `table.sort` comparator that handles all of its errors would still crash, because handling them suspends.

- Any other error or service implies it. So it is written only when nothing else shows, as in `fn sleep(ms: number) needs Fiber`.
- `match`, `expect` and `provide` never remove it. Only running `main` does, and no program can provide it.
- `Scope`, for resources that are released at the end of a `scoped`, can't be provided by a program either. Nor can `TestClock`, which `advance` in `luajoon.test_clock` needs: only `withTestClock` gives it.

### Rules

1. **Functions as values:** a function with fewer errors and services fits where more are allowed, never the reverse. A function type with nothing written takes only functions without effects.
2. **Effect variables:** `fails e` and `needs r` in `<...>` stand for the sets of a callback or a layer. At each call they take the smallest sets that fit. A signature can have several, as in `fails e | f | Timeout`.
3. **Where they may appear:** each must be in the type of at least one callback or layer parameter, since nothing else determines it.
4. **Recursion:** functions that call each other are worked out together, starting from empty sets, until nothing changes.
5. **Cases by name** with a variable in the set leave the variable, so the `match` needs a `_` too.
6. **Useless cases:** one for an error that can't happen is an error, unless the set has a variable.
7. **Everything else:** `_ err => h` takes every error that is left, and `err` has their union type. A variable `e` is part of that as the type `e`: it has no fields, but can be passed on or given to `fail`.
8. **Errors of a case** aren't handled by the other cases of the same `match`.
9. **Defects:** Lua's runtime errors, `error(...)`, a failed `assert` and `expect` are in no type, and no `match` sees them. They end the program, or the request in a web app. `pcall` catches defects only, and a `fail` passes through it.
10. **Entry point:** `main` must have no errors left, and no services except `Fiber`.

### Services and layers

```joon
error Refused { url: string }
service Config fn get(key: string): string? end
service Db fn find(id: string): string end

fn connect(): Db fails Refused needs Config
  local url = Config.get("db") or fail Refused { url = "" }
  return { find = fn(id) => `{id}@{url}` }
end

local database = layer Db => connect()?    -- a `layer Db fails Refused needs Config`

fn show(id: string): string needs Db
  return Db.find(id)
end

fn run() fails Refused needs Fiber
  provide database?, { get = fn(key) => key }: Config in
    assert(show("ann") == "ann@db")
  end
end

fn main()
  match run() { Ok => nil, Refused => print("refused") }
end
```

- **A function in a service** is written like any other, without its body: `fn find(id: string): User?`. Whatever isn't a function has a name and a type, as in `path: string`.
- **A service isn't a value.** Only `Db.member` can be written. What stands in for it, such as the table that `connect` gives, is a value of type `Db`.
- **`layer S => expr`** runs `expr` each time the layer is built. If `expr` uses `Scope`, what it acquires is released when the `provide` ends, last first.
- **`provide`** takes layers and `value: Service` entries in any order, as in `provide database, clock: Clock in`. Each layer gets what it needs from the others, and the rest from outside. The compiler works out the order.
- **`layer { a, b }`** joins layers in the same way.
- Two entries for one service, and layers that need each other, are errors. A layer that needs the service it gives gets that from outside.
- `value: Service` entries are worked out before any layer is built.
- A layer that is in one `provide` twice, inside others, is built once. A layer also fits a type that lists fewer services, and the others then stay hidden.
- **`return`** can leave a `provide` only if the `provide` is the last statement of its function. `break` and `continue` can't leave it.

## Data

### Derives

`derives` gives a record or an enum members that convert it. The compiler checks that every field can be converted.

| Written | Members |
|---|---|
| `derives Json` | `fromJson`, `listFromJson`, `toJson`, `jsonSchema`, `problems` |
| `derives Row` | `fromRow`, for rows of `luajoon.sqlite`, and `problems` |
| `derives Text` | Makes the record one text in JSON, rows, settings and forms. It needs `fn Money.fromText(text: string): Money?` and `fn Money:toText(): string`. |
| `derives F` | What the imported function `F` gives, such as `Config` of `luajoon.config` or `Form` of `luajoon.web` |

- `fromJson` checks everything, and fails with a `JsonError` that has every mistake and where it is. Fields that the record doesn't have are ignored.
- `url as "html_url": string` is a field with another name outside.
- `json(200, value)` of `luajoon.server` writes the same as `toJson`, for any type. A type parameter works in a function, as in `fn created<T>(value: T): Response`, but not in a method.
- **An enum** derives for all its cases, so `Link.fromJson` gives a `Link` and `Page.fromJson` a `Page`. In JSON, the field `kind` says which case it is, with the name of the case starting small: `SentBack` is `"sentBack"`. `enum Event derives Json with { tag = "type" } { Paid as "payment.paid" { ... } }` chooses both. `derives Text` is only for records.
- `type Quiet derives Json = Unpaid | Lost` does the same for cases that `|` joins, if they have the same tag.
- `Date` and `Time` of `luajoon.time` can be fields. A record or enum with type parameters can't derive anything.
- **Own derives** are functions such as `fn Form<T>(shape: Shape<T>): Forms<T> fails DeriveError`, from another module. The function runs in the compiler, where a `DeriveError` is a compile error, and again when the program starts.

### Rules on fields

```joon
import { JsonError } from "luajoon.json"

record Signup derives Json {
  name: string with { min = 1, max = 80 },
  age: integer with { min = 0, max = 150 },
}

fn main()
  assert((match Signup.fromJson('{"name":"","age":200}') { Ok => nil, JsonError e => e.message }) == "`name` must have at least 1 character, but has none; `age` must be at most 150, but is 200")
end
```

| Rule | For | Meaning |
|---|---|---|
| `min`, `max` | Numbers; strings, lists and maps | The value; the number of characters or entries |
| `pattern` | Strings | A Lua pattern that the whole text must match |
| `format` | Strings; `Time` | `"email"`, `"url"` or `"uuid"`; `"seconds"` or `"milliseconds"` since 1970 |
| `check` | Any | A function that gives a boolean, or a `string?` with what is wrong. It has no effects. |
| `description` | Any | Text for the JSON Schema |

- Whatever reads a record applies the rules. Making one in the program doesn't, except that numbers and texts written out there are compared while compiling. `Signup.problems(value)` checks the rest.
- Other names are options for the program's own derives. One that nothing asks for is an error.

### Made-up values

```joon
import { forAll } from "luajoon.samples"

error BadCode { text: string }
opaque record Code { text: string }

fn Code.new(text: string): Code fails BadCode
  if not text:find("^%w+$") then fail BadCode { text = text } end
  return Code { text = text:upper() }
end

fn Code.sample(text: string): Code? needs Fiber
  return match Code.new(text) { Ok code => code, BadCode => nil }
end

fn main()
  forAll(fn(code: Code, count: number) => code.text:rep(3):upper() == code.text:rep(3))
end
```

`forAll(f, runs?)` of `luajoon.samples` calls `f` with made-up values of its parameters' types, 200 times unless `runs` says otherwise. If `f` gives false, fails or stops, the program stops with the simplest values for which it still does the same.

- **It can make up** booleans, numbers, whole numbers, strings, choices, newtypes, dates, times, secrets, `unknown`, and lists, maps, records and enums of these, also with type arguments. Numbers without a rule are between -2³¹ and 2³¹. For anything else, `forAll` is an error.
- **The rules on a field** hold for its values. If too few fit a `check` or a pattern, the program stops and says so.
- **`fn T.sample(...): T`**, or `T?`, makes the values of a record or enum `T` instead, from parameters that are made up. Nil means that they don't fit. It can't fail or use services. An opaque record needs one everywhere, also in its own module.
- **The types** must be known where `forAll` is called, by its name. A type parameter isn't.
- **`luajoon test --seed 48213`**, or the variable `LUAJOON_SEED`, makes up the same values again, on both targets.

### Values worked out while compiling

`const squares = build()`, at the top level of a module, runs `build` in the compiler and writes the result into the Lua.

- It can use imports, the module's functions, and constants above it, but no services. If it fails, that is a compile error.
- The value must be data or HTML, not a function.
- The code runs in a sandbox: it can read text files in the program's directory, or the project's, but can't write, use the network or run for long.

## Tests

```joon
import { printed } from "luajoon.testing"

record Order { total: number, by: string? }

fn cheapest(orders: Order[]): Order?
  return orders:sortBy(fn(order) => order.total)[1]
end

test "the cheapest order comes first"
  local first = cheapest({ Order { total = 9 }, Order { total = 4, by = "Ann" } })
  assert(first ~= nil and first.total == 4)
  assert(first.by == "Ann", "who ordered it")
end

test "nothing is the cheapest of nothing"
  assert(cheapest({}) == nil)
end

test "a list is printed line by line"
  assert(printed(fn() for n in { 1, 2 } do print("no.", n) end end) == "no.\t1\nno.\t2\n")
end
```

- **`test "name" ... end`** stands at the top level of a file. Only `luajoon test` runs it, and only in the files that it was given: tests in an imported module are checked, but don't run.
- **Order:** tests run one after the other, from the top. If one fails, the others still run. What stands outside of tests runs once, before the first.
- **What is left to handle:** a test must have no errors left, and no services except `Fiber`, like `main`. A file can't have both.
- **`luajoon test`** runs every `test.joon` and `something_test.joon`. With `main` instead of tests, the program fails if it stops with a defect. A file may take 60 seconds.
- **`test`** is only a keyword before a string on the same line, so it can still be the name of a function.
- **`printed(f)`** of `luajoon.testing` gives what `f` prints with `print`, also in the fibers that it starts.

`assert(condition, message?)` works everywhere, not only in tests. When the condition isn't true, that is a defect, and the message has the code and its values:

```
shop_test.joon:11: who ordered it: this isn't true: first.by == "Ann"
  left: "Bob"
  right: "Ann"
```

- **`a and b`** is looked at in parts, and the message has the first that isn't true. If the message is anything but a written text, the condition stays in one piece.
- **What follows** knows that the condition holds: after `assert(x ~= nil)`, `x` can't be nil.
- **Values** are written on one line, cut if they are long, and without [secrets](#types). Of texts with several lines, the first line that differs is shown.
- **`==`** asks whether two tables are the same one, unless the record has `__eq`. The message says so if both hold the same.

## Web forms of the language

These need `luajoon serve` or OpenResty only where they answer requests. Tests can use them anywhere.

### HTML

```joon
import { each, Html, render } from "luajoon.html"

fn list(names: string[], note: string?): Html
  return <section class="names">
    {note and <p>{note}</p>}
    <ul>{each(names, fn(name) => <li><a href="/people/{name}">{name}</a></li>)}</ul>
  </section>
end

fn main()
  assert(render(list({ "a<b" }, nil)) == '<section class="names"><ul><li><a href="/people/a%3Cb">a&lt;b</a></li></ul></section>')
end
```

- The value is an `Html`. Braces hold text, a number, a `Date`, `Html`, a list of these, or nothing. Text is always escaped.
- There are no components: a function that gives `Html` is called in braces.
- The compiler checks the names of elements and attributes, closing tags, and nesting that a browser would silently repair.
- An attribute whose value is nil is left out. One like `disabled` takes a boolean.
- Addresses are checked: `href={url}` lets `https:` and the like through and blocks `javascript:`. Values can't go into `<script>`, `<style>`, or attributes that hold code, such as `onclick`.
- Attributes of [Datastar](https://data-star.dev), such as `data-on:click`, are known by name. Their addresses are checked against the program's routes, and every `$signal` must be made somewhere.
- Where a link leads (`<a href="/notes">`), and where a form is sent, by `action` or a button's `formaction`, is checked against the routes too, along with the form's method. Not checked are addresses that are all in braces, relative ones and those of other sites, and programs without a `route`.
- `redirect("/notes")` of `luajoon.web` must fit a route for `GET` in the same way, also when the address is put together, as in `` redirect(`/notes/{id}`) ``, or chosen, as in `redirect(new and "/new" or "/")`. An address that starts with a value, such as a variable, isn't checked. The path in `site:url("/notes", "ann")` of a [`Site`](#subdomains) must fit a route for `GET` or `POST`.

### Code in the browser

```joon
import { Html, render } from "luajoon.html"

signal $count = 0
signal $name: string = ""

fn counter(step: integer): Html
  return <form>
    <button type="button" data-on:click={$count += step}>Add {step}</button>
    <p data-text={`{$count} so far`} data-show={$count > 0}></p>
    <input data-bind={$name}>
    <button data-attr:disabled={$name == ""}>Send</button>
  </form>
end

fn main()
  assert(render(counter(5)):match("Add %d") == "Add 5")
end
```

- `signal $count = 0` at the top level declares a variable of the page, which lives in the visitor's browser. It is a text, a number, a boolean, or a choice of texts, and starts as a literal. Without a type, `0` makes it an `integer`. `export` and `import { $count } from "page"` work as for functions.
- **In braces, an attribute of Datastar holds LuaJoon.** With a signal in it, it runs in the browser, and again whenever a signal in it changes. Without one, the server works it out once. **In quotes it holds JavaScript**, of which only the names of signals and the addresses are checked.
- `data-text` takes text or a number, `data-show` and `data-class:name` a boolean, `data-attr:name` any of these, and `data-style:name` text or a number. As between tags, `$open and "yes"` shows nothing if `$open` is false.
- Attributes that act, such as `data-on:click`, `data-init` and `data-effect`, hold changes of signals and requests, with a new line or a `;` between: `data-on:click={$count += 1; $open = not $open}`.
- **`post("/votes")` asks the server**, and so do `get`, `query`, `put`, `patch` and `delete`. They have these names only in attributes that act. The address starts with a written `/`, must fit a route of that method, and can hold values of the server and signals: `` get(`/search/{$text}`) ``. Each value is encoded, so it can't add a `/` or `?`. A request sends the signals as they are then. Its answer can change the page, see `luajoon.datastar`; the code doesn't wait for it.
- A request takes these options of Datastar, as in `get("/live", { retryMaxCount = math.huge })`: `contentType` (`"form"` sends the form around the element, also its files if its `enctype` is `multipart/form-data`), `selector` (another form), `openWhenHidden`, `requestCancellation`, `retry`, `retryInterval`, `retryScaler`, `retryMaxWait` and `retryMaxCount`. Others need quotes.
- `data-bind={$name}` ties a field to a signal. A `boolean` needs a checkbox, and a `number` an `<input type="number">`. An `integer` can't be tied, since a visitor can type a fraction.
- An expression has signals, literals, `` `texts {$count}` ``, `and`, `or`, `not`, `#`, `..`, comparisons and `+ - * / %`. They do the same as on the server: `0` and `""` count as true, and `#` counts bytes. Other calls, functions, lists and records can't use a signal yet.
- The server works out each part without a signal, such as `step`, and sends its value along. It does so even if an `and` before it turns out false, so `user ~= nil and $open and user.name` is an error; put the name in a `local` first. The visitor can read these values, so only text, numbers and booleans can go there.
- A page has only one signal of each name, whichever function uses it, so two modules can't declare the same. Datastar sends all signals of the page with every request, except those whose names start with `_`. What the server sets, `data-signals:count={3}` or `page.signals(record)`, must be of the signal's type, and so must what `Vote.fromJson(signals(req))` reads.
- The functions are part of `script()` of `luajoon.datastar`, so a page needs its `scriptTag`.

### Routes

```joon
import { Request, Response, text } from "luajoon.server"

fn answer(req: Request): Response
  return route req {
    GET "/notes/:id(integer)" => text(200, `note {id + 1}`),
    GET "/tags/:name" => text(200, name),
    PUT "/files/*path" => text(200, path),
  }
end

fn main()
  local req = Request { method = "GET", path = "/notes/7", query = {}, headers = {}, body = "" }
  assert(answer(req).body == "note 8")
end
```

- The methods are `GET`, which also answers `HEAD`, `POST`, `PUT`, `PATCH`, `DELETE`, `OPTIONS` and `QUERY`.
- **`QUERY`** ([RFC 10008](https://www.rfc-editor.org/rfc/rfc10008.html)) only reads, like `GET`, and has a body, like `POST`. It suits a search with more than fits into an address. Links and HTML forms can't send it. One without a `Content-Type` is answered with 400 before the program runs.
- `:name` is a string, `:id(integer)` an `integer`, `:price(number)` a `number`, and `*path` the rest of the path. If a part isn't such a number, as in `/notes/1.5`, the line doesn't match.
- The order doesn't matter: text wins over an integer, that over a number, a number over a string, and `*` comes last. Two routes that match equally well are an error.
- `_ =>` takes everything else. Without it, the answer is 404, or 405 if only the method is wrong.
- **Other websites** can't use a line for `POST`, `PUT`, `PATCH` or `DELETE`: the answer is 403, and nothing in the line runs. `POST "/paid" from "https://pay.example.com" => ...` lets that one do it. For several, write `from { "https://pay.example.com", "https://bank.example.com" }`, or `from paySites` with the name of such a text or list at the top level of a module. There is no way to allow all. It goes right before the `=>`, after the form if there is one. If a `route` is inside a line of another one, both lines need it.
- A website is written as browsers send it in `Origin`: `https://`, the name in lower case and maybe a port, but no path. `http://` is only for `localhost`. The compiler checks those that are written out. If another one is wrong, such as one put together from parts, every request fails and the log says why.
- `serve` refuses the same before the program gets the request, unless a line somewhere in the program fits it and allows that website with `from`. So this also holds without a `route`, and in a line with `_`.
- Only browsers say which website a request comes from, so what other programs send is never refused.

A line can take a form, as a record that derives `Form` of `luajoon.web`:

```joon
import { Request, Response, text } from "luajoon.server"
import { Form, form, FormError } from "luajoon.web"

record NewPost derives Form { title: string with { min = 1 }, public: boolean }
record Search derives Form { text as "q": string? }

fn posts(req: Request): Response fails FormError
  return route req {
    GET "/posts" (search: Search) => text(200, `all with {search.text or "anything"}`),
    POST "/posts" (new: NewPost) => text(201, new.title),
    POST "/posts/:id(integer)" => change(req, id),
  }
end

-- Shows the page again, with what was typed.
fn change(req: Request, id: integer): Response needs Fiber
  local sent = form(req)
  return match NewPost.fromForm(sent) {
    Ok new => text(200, `{id}: {new.title}`),
    FormError e => text(422, `not saved: {sent.title or ""}, because {e.message}`),
  }
end

fn answer(req: Request): Response needs Fiber
  return match posts(req) { Ok res => res, FormError e => text(400, e.message) }
end

fn main()
  local req = Request { method = "POST", path = "/posts", query = {}, headers = {}, body = "title=Tea" }
  assert(answer(req).body == "Tea")
  assert(answer(Request { ...req, body = "title=" }).body == "`title` must have at least 1 character, but has none")
end
```

- `(new: NewPost)` after the path is the same as `NewPost.fromForm(form(req))?` in the line, for a name that the line can use. After `GET` it is `NewPost.fromForm(req.query)?`, since such a form puts its fields into the address. After `QUERY`, a body with another `Content-Type` than `application/x-www-form-urlencoded` is a `FormError` too.
- Only the line that matches reads its form, before anything else in it runs.
- A form that is filled in wrongly fails with `FormError`. This leaves the `route`, so the function's signature needs `fails FormError`, and one `match` can answer it for all lines. A line that shows its page again calls `fromForm` itself, and has what was typed in `form(req)`.
- It works with every type that has a function `fromForm(sent: {[string]: string})`, so also with a derive of your own. It is a record's name, and there is one for each line.

### Descriptions of an API

```joon
import { json, openapi, Request, Response } from "luajoon.server"

record Note { id: integer, title: string }

fn answer(req: Request): Response
  return route req {
    -- One note.
    GET "/notes/:id(integer)" => json(200, Note { id = id, title = "Milk" }),
    GET "/openapi.json" => openapi(),
  }
end

fn main()
  local req = Request { method = "GET", path = "/openapi.json", query = {}, headers = {}, body = "" }
  assert(answer(req).body:match('"/notes/{id}"') == '"/notes/{id}"')
end
```

`openapi(about?)` of `luajoon.server` answers with the program's own API as OpenAPI 3.2, and `luajoon openapi main.joon` prints it. The compiler works it out from the code, starting at `main`, or at the exported functions of a program without one:

- Every line of a `route` that a request can get to is an operation, except those that only answer with HTML, CSS or Datastar's texts, or that read an HTML form.
- Its answers are those that the line can give, followed through functions, with their statuses and the types given to `json`. An error counts with the answer of the `match` case that handles it.
- Its parameters are those of the path, and what it reads from `req.query`, `req.headers` and cookies, or takes as the form of a `GET`. Its body is the record whose `fromJson` reads `req.body`.
- Rules on fields become limits. A comment right above a line or a record becomes its text.
- `about` can have a `title`, `version`, `description` and `url`.
- A type that is `unknown`, and two routes that OpenAPI can't tell apart, are warnings.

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

- `cookie theme: Theme = Dark` at the top level declares a cookie, which is called `theme` in the browser too. `export` and `import { theme } from "settings"` work as for functions. Two modules can't declare the same name.
- **It holds** a text, a number, a boolean, a date or time, a choice of texts, a `newtype`, a record that `derives Text`, or an enum whose cases have no fields, by the text of the case, as in JSON: `light`, or what follows `as`.
- **`theme:get(req)`** gives what the browser sent. If there is nothing, or nothing that fits the type, it gives the default, which is worked out each time.
- **Without a default**, the type is optional, as in `cookie voter: string?`, and `get` gives nil.
- **`theme:set(page, Light)`** gives a copy of the response with the cookie, and `theme:clear(page)` one that makes the browser forget it, as `set` with nil does. A statement that drops the copy is an error. `get` still gives the old value for the same request.
- **`with { days = 365 }`**, or `seconds`, says how long the browser keeps it, 400 days at most. Without it, that is until the browser is closed.
- Any text can go in: what a cookie can't hold is written as `%20` and the like, and `get` turns it back.
- A visitor can change a cookie to anything else that fits its type. It is for settings, or for a random token, not for who may do what.
- **`with { domain = site }`** shares it with all subdomains of a [`Site`](#subdomains). Without it, only the name that set it gets it back.
- As a value, `theme` is a `Cookie<Theme>` of `luajoon.web`.

### Subdomains

```joon
import { Request, Response, text } from "luajoon.server"
import { newSite, redirect } from "luajoon.web"

local site = newSite("https://writers.example")

cookie session: string? with { days = 90, domain = site }

fn answer(req: Request): Response
  local writer = site:subdomain(req)
  if writer then return ofWriter(writer) end
  return route req {
    GET "/" => text(200, "All writers"),
    POST "/logout" from site => session:clear(redirect(site:url("/"))),
  }
end

fn ofWriter(writer: string): Response
  return text(200, `The page of {writer}`)
end

fn main()
  local req = Request { method = "GET", path = "/", query = {}, headers = { host = "ann.writers.example" }, body = "" }
  assert(answer(req).body == "The page of ann")
  assert(site:url("/", "ann") == "https://ann.writers.example/")
end
```

- **`newSite(address)`** of `luajoon.web` gives a `Site`: a website whose subdomains belong to it too. `https://` is needed, except for names that end in `.localhost`. `localhost` itself and numbers such as `127.0.0.1` are refused, because browsers don't let their subdomains share a cookie. A wrong address is a crash. At the top level of a module, where a `Site` belongs, every request then fails and the log says why.
- **`site:subdomain(req)`** is the part in front of the site's name, from the `Host` of the request, in lower case. It is nil at the site itself, and at a name that isn't the site's. The log mentions the first few of those.
- **`site:url(path, subdomain?)`** gives a whole address. A subdomain with anything but letters, digits, `-` and `_` is a crash, since it could lead elsewhere.
- **`site:includes(url)`** says whether a whole address leads to the site or a subdomain, with the same `https://` and port. A path alone doesn't.
- **`from site`** before the `=>` of a line lets the site and all its subdomains send to it, by the same rule. A list can have both, as in `from { site, "https://pay.example.com" }`. Without `from`, a subdomain counts as another website.
- A page whose `Referrer-Policy` is `same-origin` or `no-referrer` hides its name from another subdomain, so its forms are refused there. `strict-origin-when-cross-origin`, which browsers use without that header, works.

### Prefetching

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

With **`prefetch`** before the `=>`, browsers may load a page when the pointer rests on a link to it, or as someone presses it, so that the click feels instant. It is only for `GET`, and not for `_`.

- **`prefetchLinks(nonce?)`** of `luajoon.web` belongs in the `<head>` of the pages that have the links. It lists all lines of the program with `prefetch`. Without it nothing is prefetched, and if no page has it, the compiler warns. With a Content-Security-Policy it takes the page's nonce.
- **A line that changes something can't have `prefetch`.** The compiler follows what the line calls, also through services and other modules, to changes of a database, cookies, jobs, mail, files, Redis, shared dictionaries, `take` of a limit, `add` of a counter, `fetch` with another method, and to Lua or Rust functions without `pure`. Streams are refused too.
- `serve` and `route` answer 403 when a browser asks early (`Sec-Purpose: prefetch`) for a line without `prefetch`, or for a program without a `route`, before any code of the line runs. A response with a cookie is refused in the same way. The browser then loads the page as usual after a click.
- **Old pages:** once a program has a line with `prefetch`, every answer to `POST`, `PUT`, `PATCH` or `DELETE`, and every one that sets a cookie, makes the browser forget what it has loaded early (`Clear-Site-Data: "prefetchCache"`). It also forgets that when the visitor comes back to the tab, and every 30 seconds.
- **`isPrefetch(req)`** says whether a browser asks early.
- `luajoon serve` gives pages that are loaded early at most a tenth of `--requests`, and counts them apart in the metrics, as the method `prefetch`.

### CSS

`styles Card from "card.css"` reads a CSS file next to the module. `Card.mainTitle` is the class `.main-title`, as a string. A class that isn't there is an error, and one that nothing uses is a warning. The classes get the file's name in front, so that files can't clash.

## Checked SQL

`database` declares a service from a directory of migrations, SQL files that make the tables step by step. After `from`, `postgres` says that it is for Postgres; without it, it is for SQLite.

```sql
-- file: migrations/1_notes.sql
CREATE TABLE notes (
  id INTEGER PRIMARY KEY,
  title TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT 'open' CHECK (state IN ('open', 'done'))
);
```

```joon
import { SqliteError } from "luajoon.sqlite"

database Notes from "migrations"

fn titles(): string[] fails SqliteError needs Notes
  local out: string[] = {}
  for row in Notes.query("SELECT title FROM notes WHERE state = ?", "open")? do
    table.insert(out, row.title)
  end
  return out
end

fn run() fails SqliteError needs Fiber
  provide layer Notes => Notes.open(":memory:")? in
    Notes.execute("INSERT INTO notes (title) VALUES (?)", "milk")?
    assert(table.concat(titles()?, ", ") == "milk")
  end
end

fn main()
  run() expect "the database"
end
```

- `query` gives every row, `first` the first row or nil, and `execute` how many rows changed. The SQL must be one string, written in the call.
- The compiler works out the type of every `?` and every column. A row has a type of its own, unless a record is expected.
- `INTEGER` columns, and what is compared with one or stored in it, are `integer`. For something else, write `CAST(? AS REAL)`, or `CAST(... AS INTEGER)` for what goes into the column. `count(*)` gives an `integer` too, and `avg` a `number`.
- `BOOLEAN` columns are booleans, `DATE` is `Date`, `TIMESTAMP` and `DATETIME` are `Time`, and a `CHECK (column IN (...))` makes a column a choice.
- A `?` is a list, such as `integer[]`, in `id IN (SELECT value FROM json_each(?))` and `NOT IN` for SQLite, and in `id = ANY(?)` for Postgres. No other use of `json_each` is known.
- A question in a `for` loop, or in a function given to `map`, `filter`, `flatMap`, `sortBy`, `groupBy` or `fold`, is a warning if it depends on the item, also if a function that is called there asks it. So is a call of a function that `batched` made. Changes to the database, loops that `break` or `return`, and lists that are written out don't count. `oneByOne` of `luajoon.std`, which gives back what it gets, turns the warning off where the loop goes over its result, as in `for post in oneByOne(posts) do` and `oneByOne(posts):map(f)`.
- `transaction(body)` runs `body` as a whole, and `unchecked` takes SQL that the compiler doesn't know. A transaction inside another can fail alone.
- `sqlite()` gives the plain `Sqlite` service, and `postgres()` the plain `Postgres` service.
- For SQLite, `from` can also name one file, such as `"notes.sql"`. `open` then runs the statements of it that the database hasn't had yet, so changes go at its end.

### Admin pages

`Blog.admin(req, options)` answers a request with pages about the tables, and has the type

```
fn(req: Request, options: { password: Secret?, path: string?, hide: (...)[]?, show: (...)[]? }): Response fails SqliteError needs Blog
```

or `fails PostgresError` for Postgres. The types come from `luajoon.server` and `luajoon.config`.

- The pages are at `path`, or else at `/admin`, and below it. A request for anything else is a defect.
- `hide` and `show` take columns as `"table.column"`, and their types are choices of those that exist. `hide` offers the columns that are shown, and `show` those that are hidden because of their name, except passwords. Without any such column there is no such field.
- A hidden column is never read from the database, except whether it is null. This also goes for a column that refers to a hidden one.
- Nobody can log in without a `password`, and one with fewer than 12 characters is a defect.
- The forms follow the columns: `NOT NULL` without a default is required, a choice or a boolean is a list to pick from, and so is a reference to a table with few rows. The database checks what the form can't.
- A table without a primary key or another key that names its rows can only be looked at, and so can a view.

### Postgres

```
database Blog from postgres "migrations"
```

- Everything fails with `PostgresError` from `luajoon.postgres`, which has the `code` that Postgres gives, and in `constraint` the name of the rule that was broken.
- `Blog.open(url)` takes an address such as `postgres://user:password@localhost/blog`.
- Enums and `CHECK (column IN (...))` make choices, arrays are lists, `DATE` is `Date` and `TIMESTAMPTZ` is `Time`.
- After a failure in a transaction, Postgres accepts nothing more in it, so it can't be kept. What may fail needs a `transaction` of its own inside.

### Migrations

A migration is `<version>_<name>.sql`, or a pair that ends in `.up.sql` and `.down.sql`, where the second undoes the first. The rules, the checksums and the table `_sqlx_migrations` are those of sqlx.

- `open` runs those that the database hasn't had, in the order of their versions. Several programs that start at once do so in turn.
- Each is a transaction, unless its first line is `-- no-transaction`.
- One that has run can't change: `open` fails if its checksum no longer fits.
- The compiler reads them all to know the tables. `-- unchecked` before a statement runs what it can't read.
- `luajoon migrate` adds, runs, undoes and lists them, and `luajoon database` creates and drops a database. `migrate` warns before it throws data away.

## Other sources of modules

### Lua

A declaration file next to `words.lua`, called `words.d.joon`, describes it. The types are trusted, not checked.

```
extern module "words"
  record Counter { fn add(word: string): number }
  error TooLong { limit: number }
  fn counter(limit: number?): Counter
  fn each(text: string, f: fn(word: string))
end
```

- A callback type with nothing written, such as `f` here, takes only functions without effects. That is right for all Lua code that calls them itself.
- A Lua error is a defect. For a typed one, write a function that checks the result and uses `fail`.
- A record can have methods here, which Lua finds itself. Such a record can't be made from a table.
- `unstable extern module "words"` says that a later version may change what is in it, `stable` that it stays, and `deprecated` that it will go. Before one name, as in `stable fn counter(...)`, the word counts for that name only. `luajoon doc` shows it for LuaJoon's own library. The compiler doesn't warn of anything because of it.

### Rust

`import { count } from "native.words"` calls a `pub fn` of `native/src/words.rs`, in a crate next to the program, or to `src/` in a [project](#projects). The LuaJoon types come from the Rust ones, and a `Result` becomes `fails`. A function marked `/// luajoon: slow` runs on another thread and `needs Fiber`, and one marked `/// luajoon: pure` can be used by a [cached function](#cached-functions). This needs LuaJIT.

### OpenAPI

`import { getPet, Pet } from "pets"` reads `pets.openapi.json`: a record or an enum for each schema, a function for each operation, and one service that sends requests. `luajoon client pets.openapi.json` shows it as LuaJoon. The other direction is under [Descriptions of an API](#descriptions-of-an-api).

## Compilation to Lua

Types are erased, ordinary code stays ordinary Lua, and only the special forms call the runtime. `mod` stands for the module that declares something, so two modules can each have a `NotFound`.

| Source | Lua |
|---|---|
| `f(x)`, with or without effects | `f(x)` |
| `fail E { a = 1 }` | `rt.fail({ _tag = "mod/E", a = 1 })` |
| `Db.find(id)` | `rt.use("mod/Db").find(id)` |
| `f(x)?` | `f(x)` |
| `match f(x) { Ok v => a, E e => b }` | `local tag, value = rt.try(f, x); if tag == true then local v = value; ... elseif tag == "mod/E" then local e = value; ... end` |
| `f(x) expect "why"` | `rt.expect("why", f, x)` |
| `provide v: Db in b end` | `rt.provide("mod/Db", v, function() b end)` |
| `provide l, v: Db in b end` | `rt.provideAll(order, { { "mod/A", layer = l }, { "mod/Db", value = v } }, function() b end)` |
| `layer Db => x` | `rt.layer("mod/Db", function() return x end)` |
| `fn(x) => y` | `function(x) return y end` |
| `x as string` | `rt.cast("string", x)` |
| `x as User` | `rt.cast(kinds[1], x)`, with the types described on the first line |
| `user:greet(a)` | `User.greet(user, a)` |
| `x \|> f(a)` | `f(x, a)` |
| `UserId(text)` | `text` |
| `User { ...user, age = 3 }` | `{ id = user.id, name = user.name, age = 3 }` |
| `xs:map(f)` | `rt.list.map(xs, f)` |
| `xs:map(fn(x) => x + 1)`, and chains that end where they are written | A loop |
| `xs:iter():map(f)` | `rt.iterator.map(rt.list.iter(xs), f)` |
| `for x in xs do` | `for _, x in ipairs(xs) do` |
| `a + b`, with `Vec:__add` | `Vec.__add(a, b)` |
| `x += 1` | `x = x + 1` |
| `cached fn f(x: number): number ... end` | `local function f(x) ... end; f = rt.cached(f, 1000, true, false)` |
| `continue` | `goto continue` |
| `f(...list)` | `f(rt.unpack(list))` |
| `Page { title = "Lua" }`, a case of an enum | `{ kind = "page", title = "Lua" }` |
| `Unpaid`, `x == Unpaid` | `{ kind = "unpaid" }`, `x.kind == "unpaid"` |
| `match x { Page p => a, _ => b }` | `if x.kind == "page" then local p = x; ... else ... end` |
| `match x { P { a = 1, b } if b > 2 => c, _ => d }` | `if x.a == 1 then local b = x.b; if b > 2 then c goto matched end end do d end ::matched::` |
| `route req { ... }` | `rt.route(req, "1 GET /notes/:id", { function(id) ... end })` |
| `POST "/posts" (new: NewPost) => ...` in it | One more argument, `{ [2] = NewPost.fromForm }`, and `function(new) ... end` |
| `POST "/paid" from paySites => ...` in it | A last argument, `{ [2] = paySites }`, and `rt.from("main#0", "POST", "/paid", paySites)` at the end of the module |
| `<p>{x}</p>` | `rt.html("<p>" .. rt.text(x) .. "</p>")` |
| `Card.title` | `"card__title"` |
| `<p data-text={$count + n}/>` | `rt.html("<p" .. rt.browserAttribute("data-text", "2db0...", 1, n) .. "></p>")`, and the JavaScript in `rt.browser(...)` on the first line |
| `const n = f()` | `local n = 42` |
| `assert(a == b)` | `rt.compared("==", "a == b", nil, a, b)` |
| `assert(not a)`, `assert(a)` | `rt.refuted("not a", a)`, `rt.holds("a", a)` |
| `test "name" ... end` in the first file | `rt.test("name", function() ... end)`, and `rt.runTests()` at the end |
| `fn main()` in the first file | the function, then `rt.main(main)` |

- **Line numbers:** every statement is written on its source line, so Lua's own messages point to the right place.
- **`return` in a `provide`** becomes `return rt.provide(...)`.
- **Several results** go through `rt.tryMany`, `rt.expectMany`, `rt.provideMany` and `rt.provideAllMany`.
- **Lua's limits:** more than 200 locals in a function or at the top of a module, or more than 60 variables from outside a function, are compile errors.

### What the runtime must provide

The output needs the module `luajoon.lang`. Everything else in the runtime is behind it, or is a library that the program imports.

| Function | Behavior |
|---|---|
| `rt.fail(err)` | Fails the current fiber and never returns |
| `rt.use(id)` | Gives the provided service |
| `rt.try(f, ...)` | Calls `f`. Gives `true` and its value, or the `_tag` of its error and the error. |
| `rt.expect(why, f, ...)` | Calls `f` and gives its value. If it fails, that is a defect. |
| `rt.provide(id, impl, body)` | Runs `body` with the service added. The one before returns afterwards, also after a failure. |
| `rt.layer`, `rt.layers`, `rt.provideAll` | Make a layer, join several, and run a body with what they give, releasing it afterwards |
| `rt.main(fn)` | Runs `fn` as a fiber. If it stops with a defect, the program exits with status 1. |
| `rt.compared(op, code, f, a, b, message)`, `rt.refuted`, `rt.holds` | Stop with the code and its values if it isn't true. `f` compares instead of `op`, as for `__eq`. |
| `rt.test(name, f)`, `rt.runTests()` | Add a test, and run them all. The program exits with status 1 if one fails. |
| `rt.cases(enum, cases)` | Gives the cases the methods of their enum |
| `rt.is(value, tag, text)` | Whether a value that may be nil is this case |
| `rt.view`, `rt.viewUnion` | Let a record or an enum find its methods, where it becomes an interface |
| `rt.cast(kind, value)`, `rt.kinds(all)` | Check and copy a value for `as`, or fail with `CastError`; describe the types for that |
| `rt.shaped(f, shapes)`, `rt.shapes()` | Tell a function such as `forAll` or `json` the types of its values |
| `rt.cached(f, max, shared, waits)` | Gives `f` with a memory. `shared` means that nobody can change its answers, `waits` that it may wait. |
| `rt.list`, `rt.iterator` | The methods of lists and iterators |
| `rt.unmatched(value)` | Stops at a value that no case of a `match` takes, which only a wrong declaration can cause |
| `rt.browser(functions, starts)`, `rt.browserAttribute(attribute, name, count, ...)` | Add JavaScript for the browser, and write an attribute that names some of it |
| `rt.html`, `rt.text`, `rt.route` and others | HTML, routes, CSS, databases and derives |

[DESIGN-fibers.md](DESIGN-fibers.md) describes how fibers, interruption and scopes work.

## The command

| Command | What it does |
|---|---|
| `new` | Make a [project](#projects) with a first page and a test |
| `check`, `build` | Report every error, and write Lua. `--strict` makes warnings errors, and `--json` prints for programs. |
| `build --program` | Make one file of a command-line program or a web app, which runs without LuaJoon |
| `run`, `serve` | Run a program, or a web app |
| `test`, `bench` | Run [tests](#tests), and measurements. `test --seed` makes up the same data again. |
| `doc`, `guide` | Show what the library offers, and how to write LuaJoon |
| `impact`, `map` | Show what a change would reach, and what a program consists of |
| `client`, `lsp` | Show what an API's description gives, and serve an editor |

`luajoon` without arguments explains them all.

## Cases that must hold

The compiler's tests in `tests/` cover these and many more.

| Case | Expected |
|---|---|
| `map(ids, getUser)` | Fails with `NotFound`, needs `Db` |
| `table.sort` with a comparator that handles all its errors | Rejected: needs `Fiber` |
| Two functions that call each other, one failing | Both list the error |
| The case for `A` fails with `B`, and a `match` further out has a case for `B` | That case runs |
| The case for `A` fails with `A` | Error `A` remains |
| A failing call without `?`, `match` or `expect` | Rejected: names the call and its errors |
| Failure inside an inner `provide`, handled outside | The case sees the outer service |
| `pcall` around a failing call | The failure passes through it |
| 10,000 nested calls that each handle errors | No stack overflow |
| `break` out of `provide` | Rejected |
| A `match` on an enum without one of its cases | Rejected: names the one that is missing |
| A `match` whose cases ask for `express = true` only | Rejected: names `Order { express = false }` |
| A `string` or an `OrderId` where a `UserId` is expected | Rejected |
| A checked field used after a call that may change it | Rejected: points to the call |

## Questions from the first draft

1. **Array indexing returns `T?`.** The nil checks are real, but a check on an entry counts afterwards, and `ipairs` needs none.
2. **A generic function can handle an error that came from its callback**, as in Effect. The callback's `NotFound` can then be handled by a case that was meant for something else. The draft left this open, and it hasn't been looked at again.
