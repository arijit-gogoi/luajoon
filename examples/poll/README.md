# Live poll

Everyone who has the page open sees each vote and suggestion at once, and how many others
are looking. There is no JavaScript to write: the server sends HTML, and
[Datastar](https://data-star.dev) puts it into the page. What happens in the browser, such as
sending a vote or counting the characters left while someone types, is LuaJoon too.

You need `luajoon` (`cargo install --path .` in the root of this repository). Then, in this
directory:

```sh
luajoon serve main.joon
```

Open http://127.0.0.1:8080 in two windows and vote in one of them. For a second voter,
make one of them a private window. Ctrl+C stops the app, and the votes are gone then.

It also runs in [OpenResty](https://openresty.org/en/installation.html):

```sh
luajoon build main.joon -o build
openresty -p . -c nginx.conf
```

On Windows, run `nu ../start.nu poll` instead of these two commands. The
[bookmark manager's README](../bookmarks/README.md#on-windows) says what it needs.

`luajoon test` runs `test.joon`, which needs no nginx.

- `poll.joon` keeps the options and votes in memory that all requests share, and tells every
  open page of a change through a `Topic` of `luajoon.pubsub`.
- `page.joon` is the page, with Datastar's attributes such as `data-on:click`. In braces they
  hold LuaJoon, which the compiler checks and turns into JavaScript.
- `app.joon` has the routes. `follow` runs for as long as a page is open, and what it
  acquired is released when the visitor leaves.
