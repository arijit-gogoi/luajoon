# One goat, many ways home

Playable lessons for people who meet an idea of programming for the first time, or prepare for
coding interviews. Each is a short trip with a goat, where you tap, guess and see why:

- **Two planks, one goat** is about *two pointers*. You help the goat over a river, and find out
  for yourself why it is safe to throw a plank away after a single test.
- **The dark mountain** is about *binary search*. The goat has 4 matches to find its home among 15
  caves, and you find out which cave to light first, and why.

The server draws the pictures, checks each answer and
remembers where every learner is, and [Datastar](https://data-star.dev) puts what changed
into the page. The only JavaScript written for it scrolls to the top.

## Run it

You need SQLite and `luajoon` (`cargo install --path .` in the root of this
repository). Then, in this directory:

```sh
mkdir -p data
luajoon serve main.joon
```

Open http://127.0.0.1:8080. Ctrl+C stops it, and the last command starts it again. Progress
is kept in `data/goat.db`.

The fonts come from Google. Without a connection, the page uses the computer's own.

## Change it

- `planks.joon` and `caves.joon` have the text of every step, and what each tap does. To change
  what a lesson says, these are the only files to edit.
- `river.joon` and `mountain.joon` draw the pictures, and `goat.joon` the goat in both.
- `planks_page.joon` and `caves_page.joon` are the rest of each lesson's page. `frame.joon` has what
  they share, and the front page.
- `app.joon` has the routes, and `store.joon` keeps each learner's place.
- `luajoon test` plays the lessons from start to finish, without a server.

Another lesson needs a file for its steps, one for its picture and one for its page, its name in
`Lesson` in `store.joon`, and its routes in `app.joon`.

The folder doesn't use anything around it, so it can become a repository of its own.
