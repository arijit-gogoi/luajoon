# Markdown

A web page that shows Markdown. The page and its routes are LuaJoon, and a Rust library,
[pulldown-cmark](https://crates.io/crates/pulldown-cmark), reads the Markdown.

You need `luajoon` (`cargo install --path .` in the root of this repository) and Rust. Then,
in this directory:

```sh
luajoon serve main.joon
```

Open http://127.0.0.1:8080. The first start compiles the Rust, which takes some seconds.

- `native/` is an ordinary Rust crate. `native/src/markdown.rs` has one `pub fn render`.
- `app.joon` imports it with `import { render } from "native.markdown"`, and
  `luajoon doc native.markdown` shows the types that it has there.
- `luajoon test` runs `test.joon`, and `cargo test` in `native/` tests the Rust alone.

`luajoon build --program main.joon` makes one program, `build/main`, to copy to a server. It
contains the Rust, the LuaJoon code and the web server.
