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

## Real I/O

- Programs run on libuv when the `luv` module is installed, and in plain Lua
  otherwise.
- With luv, Ctrl+C interrupts `main` and waits for its cleanup, then exits with
  status 130. A second Ctrl+C stops at once.
- `args` in `luajoon.std` gives the command line's arguments, without the
  script's name. `main` itself still takes no parameters.
- `luajoon.fs` has `readFile`, `writeFile` and `appendFile`. For anything else,
  `async` in `luajoon.std` turns a callback into an ordinary call.
- **Layers and fiber references are for plain Lua code.** LuaJoon programs use
  `provide`; the type system has no way to describe a layer yet.
- Merged layers are built in order, where Effect builds them at the same time.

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
- `catch _` can't be used around a function parameter with unknown errors, so a
  program can't write a general `retry`.
- There are no string literal types. A status such as "ok" is a plain `string`.
- Programs can't start a task and wait for it later: `all` and `forEach` are the
  only ways to run things together.
- The parser stops at the first syntax error in each file.
