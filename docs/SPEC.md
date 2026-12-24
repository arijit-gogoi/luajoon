# LuaJoon language spec, first version (draft)

2026-12-24. Copied from the [LuaJoon spec doc](https://claude.ai/artifact/2jFVm1vQtm2sYZF9kGWquy).
Since then, signatures changed from `!` and `uses` to `fails` and `requires`.
Where the compiler had to decide something the spec leaves open, see [DECISIONS.md](DECISIONS.md).

## Scope and decisions

LuaJoon is a typed Lua dialect. Its compiler infers which errors a function can fail with and which services it needs, and emits plain Lua that runs on the LuaJoon runtime. The scope below is a proposal and can still change.

**Settled**

- The compiler is written in Rust.
- Calling a function runs it. To delay, retry or time out work, pass a function.
- Output runs on LuaJIT 2.1 and Lua 5.4.
- The language and its runtime library are both called LuaJoon (luajoon for the command, packages and repository), and source files end in `.joon`. The runtime was previously planned under the name Leffect.
- The runtime gets services before concurrent fibers.

**In the first version**

- Functions, locals, `if`, loops, tables, modules and `import`
- Records, arrays, maps, generics, optional types and tagged errors
- `fail`, `catch`, `service`, `provide`, and effect signatures with `fails` and `requires`
- Callbacks that carry their effects through generic functions
- Declarations for existing Lua code
- A command-line compiler with `check` and `build`

**Not in the first version**

- Formatter, classes and metatables
- Custom iterators and `goto`
- `catch` around a block of statements
- Concurrency syntax; `timeout` and `all` are declared as ordinary functions once the runtime has fibers

## A complete example

This two-file program prints `Ari` and then `guest`. The Lua below was translated by hand and ran correctly on both targets, using a small stand-in for the runtime.

### users.joon

```
error NotFound { id: string }
record User { id: string, name: string }
service Db find: fn(id: string): User? end

export fn getUser(id: string): User fails NotFound requires Db
  return Db.find(id) or fail NotFound { id = id }
end

export fn map<T, U, fails e, requires r>(xs: T[], f: fn(T): U fails e requires r): U[] fails e requires r
  local out: U[] = {}
  for i, x in ipairs(xs) do out[i] = f(x) end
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

fn nameOf(id: string): string requires Db
  local user = getUser(id) catch NotFound => guest
  return user.name
end

fn main()
  provide Db = memoryDb in
    for _, name in ipairs(map({ "a", "zz" }, nameOf)) do print(name) end
  end
end
```

Compiles to:

```lua
local rt = require("luajoon.lang"); local getUser, map = require("users").getUser, require("users").map
local guest = { id = "0", name = "guest" }
local memoryDb = { find = function(id) if id == "a" then return { id = "a", name = "Ari" } end; return nil end }

local function nameOf(id)
  local user = rt.catch(function() return getUser(id) end, { ["users/NotFound"] = function(e) return guest end })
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

- Removing the `catch` in `nameOf`: “`nameOf` can fail with `NotFound`, but its signature doesn’t say so.”
- Removing the `provide` in `main`: “`main` needs the service `Db`, which nothing provides.”

## Grammar

The grammar is Lua 5.1's statement and expression syntax with types and seven new forms added. In the notation, `{ x }` repeats, `[ x ]` is optional, and quoted text is literal.

```
module    = { import } { decl | stat }
import    = "import" "{" Name { "," Name } "}" "from" String
decl      = [ "export" ] ( function | record | error | service | alias | const )

          | interface

function  = "fn" Name [ generics ] [ ( ":" | "." ) Name [ generics ] ] "(" [ params ] ")" [ signature ] block "end"
generics  = "<" generic { "," generic } ">"
generic   = Name | "fails" Name | "requires" Name
params    = param { "," param } [ "," rest ] | rest
param     = Name ":" type [ "=" expr ]
rest      = "..." Name ":" type
signature = [ ":" result ] [ "fails" Name { "|" Name } ] [ "requires" Name { "&" Name } ]

result    = type | "(" type "," type { "," type } ")"

record    = "record" Name [ generics ] "{" fields "}"
interface = "interface" Name [ generics ] "{" member { "," member } [ "," ] "}"
member    = field | "fn" Name [ generics ] "(" [ tparams ] ")" [ signature ]
error     = "error" Name "{" [ fields ] "}"
service   = "service" Name { Name ":" type [ "," ] } "end"
alias     = "type" Name [ generics ] [ "derives" Name { "," Name } ] "=" type
const     = "local" Name [ ":" type ] "=" expr
fields    = field { "," field } [ "," ]
field     = [ "read" ] Name ":" type

stat      = Lua statements, without goto
          | "local" Name [ ":" type ] [ "=" expr ]
          | function
          | target ( "+=" | "-=" | "*=" | "/=" | "%=" | "^=" | "..=" ) expr
          | "continue"
          | "fail" expr
          | "provide" Name "=" expr "in" block "end"

expr      = operand { "catch" ( arm | "{" arm { "," arm } [ "," ] "}" ) }
arm       = ( Name | "_" ) [ Name ] "=>" operand
operand   = Lua expressions, where the last argument of a call can be "..." expr
          | "`" { text | "{" expr "}" } "`"
          | "fail" operand
          | operand "as" type
          | "fn" "(" [ lparams ] ")" ( "=>" expr | [ signature ] block "end" )
          | "(" expr ")"
          | "match" expr "{" case { "," case } [ "," ] "}"
case      = pattern [ Name ] "=>" ( expr | "do" block "end" )
pattern   = Name { "|" Name } | String { "|" String } | "nil" | "_"
lparams   = like params, where each type can be left out

type      = opt { "|" opt }
opt       = [ "read" ] prim { "[" "]" | "?" }
prim      = Name [ "<" type { "," type } ">" ]
          | String
          | "{" "[" type "]" ":" type "}"
          | "fn" "(" [ tparams ] ")" signature
          | "(" type ")"
tparams   = [ Name ":" ] type { "," [ Name ":" ] type } [ "," "..." type ]
```

**Rules the grammar can't show**

- `catch` binds more loosely than every operator and groups to the left. A handler that itself needs `catch` must use parentheses.
- Services are joined with `&`. A comma would be ambiguous inside a parameter list, as in `f: fn() requires A, B: string`.
- The `(` of a call must be on the same line as the function, which removes Lua's old ambiguity between two statements.
- `f{...}` only constructs records and errors, and `f"..."` isn't supported.
- `error`, `record`, `service`, `type`, `import`, `from` and `as` are keywords only where a declaration, import or cast can start, so `error("x")` and `type(x)` still work.
- `match` is a keyword only before a name on the same line, so `s:match("x")` and a variable called `match` still work. To match a record made there, put it in parentheses.
- A case with `do ... end` is allowed only where the `match` stands as a statement.
- In a short function `fn(x) => expr`, the body extends as far right as possible, except inside a handler, where `catch` ends it.

## Types

Checking is local and predictable: parameters are annotated, expected types flow inward to literals and short functions, and results flow outward.

- **Basic types:** `nil`, `boolean`, `number`, `string`, `unknown` and `never`. There is one `number` type, because LuaJIT has no separate integer.
- **Named types:** records, errors and services are nominal. A table literal is accepted where one is expected if its fields match.
- **Collections:** `T[]` and `{[K]: V}`. Indexing gives `T?` or `V?`, while `ipairs` and `pairs` give the plain type. Both are invariant, because they can be written to. `read T[]` and `read {[K]: V}` can't be, and take any that fits.
- **Optional:** `T?` means `T | nil`. It is narrowed by `== nil`, `~= nil`, truthiness, `and`, `or`, `not`, and by a branch that returns or fails. This works on locals, unless a nested function assigns to them, and on fields such as `p.owner`, until the field may have changed. [DECISIONS.md](DECISIONS.md) says when, under "Checks on fields".
- **Unions:** besides `T?`, a union joins errors, texts such as `"unread" | "done"`, or records that a field tells apart. [DECISIONS.md](DECISIONS.md) has the rules, under "Unions and match".
- **Casts:** `x as T` is allowed only from `unknown`, and isn’t checked at runtime.
- **Inference:** a non-exported function with no return type and no effects written is inferred. If any part of the signature is written, all of it is checked. Exported functions are always checked, so an exported function with nothing written returns nothing and has no effects.

- **Methods, interfaces and operators:** a record can have functions, and an interface is met by every record that has what it names. [DECISIONS.md](DECISIONS.md) has the rules.

## Effects

Every function type carries two sets: the errors it can fail with (`fails`) and the services it needs (`requires`).

| Expression | Errors | Services |
|---|---|---|
| Call to `f` | adds the errors of `f` | adds the services of `f` |
| `fail e` | adds the error type of `e`; its own type is `never` | adds `Fiber` |
| `Db.member` | nothing | adds `Db` and `Fiber` |
| `x catch E => h` | removes `E` from `x`, then adds those of `h` | those of `x` and `h`, plus `Fiber` |
| `provide S = v in b` | those of `v` and `b` | removes `S` from `b`, then adds those of `v` and `Fiber` |
| `fn ... end` | nothing until it is called | nothing until it is called |

### The built-in Fiber service

`Fiber` means “this function must run inside a LuaJoon fiber”. It exists because empty error and service sets don’t prove that a function is safe as a C callback. A `table.sort` comparator that catches all of its own errors still crashes on both targets, because `catch` itself suspends.

- `Fiber` is implied by any other error or service, so people write it only when nothing else shows, as in `sleep: fn(ms: number) requires Fiber`.
- `catch` and `provide` never remove it. Only the program’s entry point does.
- It can’t be provided by user code.

### Rules

1. **Assigning functions:** a function with fewer errors and services fits where more are allowed, never the reverse. A function type with nothing written accepts only functions without effects.
2. **Effect variables:** `fails e` and `requires r` stand for a callback’s sets. At each call they take the smallest sets that fit the arguments. Several variables can appear in one signature, as in `! e1 | e2`.
3. **Where variables may appear:** each must appear in the signature of at least one callback parameter, otherwise nothing determines it.
4. **Recursion:** functions that call each other are inferred together, starting from empty sets and repeating until nothing changes. This ends because a module names a finite number of errors and services.
5. **Catching with an effect variable:** `catch E` removes `E` by name and leaves the variable alone. The result may list an error that can’t happen, but never misses one that can.
6. **Useless catch:** catching an error that can’t occur is an error, unless the set contains a variable.
7. **Catch everything:** `catch _ e => h` handles every listed error, and `e` has their union type. It is rejected if the set contains a variable.
8. **Handlers:** errors raised by a handler are not caught by other arms of the same `catch`.
9. **Defects:** runtime errors and `error(...)` are not part of any type, and `catch` doesn’t see them.
10. **Module level:** code outside functions must have no effects, because `require` doesn’t run in a fiber.
11. **Entry point:** `main` must have no errors left, and no services except `Fiber`.

## Compilation to Lua

Types are erased, ordinary code stays ordinary Lua, and only the effect forms call the runtime.

| Source | Lua |
|---|---|
| `f(x)`, with or without effects | `f(x)` |
| `fail E { a = 1 }` | `rt.fail({ _tag = "mod/E", a = 1 })` |
| `Db.find(id)` | `rt.use("mod/Db").find(id)` |
| `x catch E e => h` | `rt.catch(function() return x end, { ["mod/E"] = function(e) return h end })` |
| `provide Db = v in b end` | `rt.provide("mod/Db", v, function() b end)` |
| `fn(x) => y` | `function(x) return y end` |
| `x as T` | `x` |
| `match x { Page p => a, _ => b }` | `if x.kind == "page" then local p = x; ... else ... end` |
| `fn main()` in the entry file | the function, then `rt.main(main)` |

- **Names:** `mod` is the module that declares the error or service, so two modules can each have a `NotFound`.
- **Line numbers:** every statement is emitted on its source line. Lua’s own error messages then point to the right place without source maps.
- **Leaving a `provide` block:** `return` is allowed only when `provide` is the last statement of its function, and compiles to `return rt.provide(...)`. `break` and `continue` can’t cross the block’s edge.
- **Services aren’t values:** only `Db.member` is allowed, so a service can’t outlive its `provide` block.
- **Lua limits:** exceeding 200 locals in a function, or 60 captured variables on LuaJIT, is reported as a compile error.

### What the runtime must provide

The output needs one module, `luajoon.lang`, with five functions:

| Function | Behavior | Built from |
|---|---|---|
| `rt.fail(err)` | Fails the current fiber and never returns | `run`, `Effect.fail` |
| `rt.use(id)` | Returns the provided service | `run`, Context |
| `rt.catch(body, handlers)` | Runs `body`; a failure whose `_tag` is in `handlers` runs that handler outside the `catch` | `run`, `gen`, `catchTag` |
| `rt.provide(id, impl, body)` | Runs `body` with the service added; the previous one returns afterwards, also on failure | `run`, `gen`, Context |
| `rt.main(fn)` | Runs `fn` as a fiber and reports defects | `runSync`, later `runCallback` |

None of these needs fibers that run concurrently.

### Declarations for existing Lua

A declaration file describes a Lua module. Its types are trusted, not checked.

```
extern module "table"
  sort: fn<T>(xs: T[], less: fn(T, T): boolean)
  concat: fn(xs: string[], sep: string?): string
end

extern module "luajoon.std"
  error Timeout {}
  sleep: fn(ms: number) requires Fiber
  timeout: fn<T, fails e, requires r>(ms: number, body: fn(): T fails e requires r): T fails e | Timeout requires r & Fiber
end
```

- `sort` takes a comparator with no effects, so passing one that suspends is a type error.
- Declarations may also use `<...>` on function types, several return values as in `: (string?, string?)`, and `...T` for varargs.
- A Lua function that raises an error produces a defect. To get a typed error, wrap it in a function that checks the result and calls `fail`.

## Build order

The compiler and the runtime can be built side by side. Compiler steps 1 and 2 need no runtime, and step 3 needs runtime milestone M1.

### Compiler steps

1. **Parser and Lua output.** Done when the example compiles to the Lua shown above, statements keep their line numbers, and syntax errors show the source line.
2. **Types without effects.** Done when records, generics, collections and narrowing are checked, and every rejected program in the test suite gives the expected message.
3. **Effects.** Done when the example is accepted, both listed mistakes are rejected, and the cases below pass.
4. **Declarations and messages.** Done when a small program uses `table`, `string` and one third-party library, and effect errors name the call that introduced the error or service.

### Runtime milestones

| Milestone | Contents | Unlocks |
|---|---|---|
| M0, effects as data | `succeed`, `fail`, `die`, `sync`, `map`, `flatMap`, `catchAll`, Exit, Cause, `runSync`, on the frame-based run loop | M1 |
| M1, language runtime | `gen`, `catchTag`, Context, and the five functions of `luajoon.lang` | Compiler step 3 |
| M2, fibers | Test scheduler, `async`, `fork`, `join`, interruption, `ensuring`, `sleep`, `race`, `timeout` | `sleep` and `timeout` in LuaJoon programs |
| M3, resources and concurrency | Scope, `acquireRelease`, `all`, `forEach` with limits | `all` in LuaJoon programs |
| M4, real hosts | luv adapter, `runCallback`, Layer, FiberRef | Programs with real I/O |

### Cases that must pass

| Case | Expected |
|---|---|
| `map(ids, getUser)` | Fails with `NotFound`, needs `Db` |
| `table.sort` with a comparator that catches all its errors | Rejected: needs `Fiber` |
| Two functions that call each other, one failing | Both list the error |
| Handler for `A` fails with `B`, outer `catch B` | Outer handler runs |
| Handler for `A` fails with `A` in the same `catch` | Error `A` remains |
| Failure inside an inner `provide`, handled outside | Handler sees the outer service |
| User `pcall` around a failing call | Failure passes through it |
| 10,000 nested catches | No stack overflow |
| `break` out of `provide` | Rejected |

## Open questions

1. **Should array indexing return `T?`?** It is safer, but adds nil checks to index-heavy code. The draft says yes.
2. **Should a generic function be able to catch an error that came from its callback?** The draft allows it, as Effect does. The callback’s `NotFound` can then be handled by a `catch` that was meant for something else.
