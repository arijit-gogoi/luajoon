# Two planks, one goat

A playable lesson on the *two pointers* technique, for people preparing for coding
interviews. You help a goat over a river, and find out for yourself why it is safe to
throw a plank away after a single test.

There is no JavaScript to write. The server draws the river, checks each answer and
remembers where every learner is, and [Datastar](https://data-star.dev) puts what changed
into the page.

## Run it

On Ubuntu, also inside WSL, you need nginx with Lua, and `luajoon`:

```sh
sudo apt install nginx libnginx-mod-http-lua lua-resty-core libsqlite3-0
cargo install --path .      # in the root of the LuaJoon repository
examples/goat/run.sh
```

Open http://127.0.0.1:8080. Ctrl+C stops it. [OpenResty](https://openresty.org) works too,
and the script uses it if it is there. Progress is kept in `data/goat.db`.

The fonts come from Google. Without a connection, the page uses the computer's own.

## Change it

- `lesson.joon` has the text of every step, and what each tap does. To change what the
  lesson says, this is the only file to edit.
- `river.joon` draws the goat, the river and the planks.
- `page.joon` is the rest of the page.
- `app.joon` has the routes, and `store.joon` keeps each learner's place.
- `luajoon test` plays the lesson from start to finish, without nginx.

The folder doesn't use anything around it, so it can become a repository of its own.
