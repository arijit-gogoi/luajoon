# LuaJoon

A typed Lua with effects. The compiler works out which errors a function can
fail with and which services it needs, and emits plain Lua for LuaJIT 2.1 and
Lua 5.4.

```
error NotFound { id: string }
service Db find: fn(id: string): string? end

fn getName(id: string): string ! NotFound uses Db
  return Db.find(id) or fail NotFound { id = id }
end

fn main()
  provide Db = { find = fn(id) => id == "a" and "Ari" or nil } in
    print(getName("a") catch NotFound => "guest")
  end
end
```

Leave out the `catch` or the `provide`, and it doesn't compile.

## Use

```sh
cargo install --path .
luajoon check examples/users/main.joon   # report errors
luajoon build examples/users/main.joon   # write Lua and the runtime to build/
cd build && luajit main.lua
```

Install the [luv](https://github.com/luvit/luv) module for real timers, files and
clean stops on Ctrl+C (`luarocks install luv`, or `apt install lua-luv`). Programs
run without it too, but then `sleep` keeps the CPU busy.

## Read more

- [docs/SPEC.md](docs/SPEC.md): the language and the build order
- [docs/DECISIONS.md](docs/DECISIONS.md): choices the spec leaves open
- [docs/DESIGN-fibers.md](docs/DESIGN-fibers.md): how the runtime works
- [CLAUDE.md](CLAUDE.md): layout, commands, and what is done
