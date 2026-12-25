# Two planks, one goat

A playable lesson on the *two pointers* technique, for people preparing for coding
interviews. You help a goat over a river, and find out for yourself why it is safe to
throw a plank away after a single test.

The server draws the river, checks each answer and
remembers where every learner is, and [Datastar](https://data-star.dev) puts what changed
into the page. The only JavaScript written for it scrolls to the top.

## Run it

You need SQLite, OpenSSL and `luajoon` (`cargo install --path .` in the root of this
repository). Then, in this directory:

```sh
mkdir -p data
luajoon serve main.joon
```

Open http://127.0.0.1:8080. Ctrl+C stops it, and the last command starts it again. Progress
is kept in `data/goat.db`.

The fonts come from Google. Without a connection, the page uses the computer's own.

## Change it

- `lesson.joon` has the text of every step, and what each tap does. To change what the
  lesson says, this is the only file to edit.
- `river.joon` draws the goat, the river and the planks.
- `page.joon` is the rest of the page.
- `app.joon` has the routes, and `store.joon` keeps each learner's place.
- `luajoon test` plays the lesson from start to finish, without a server.

The folder doesn't use anything around it, so it can become a repository of its own.
