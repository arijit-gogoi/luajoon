# Album

A page with pictures, to which you can add more. It shows how a LuaJoon app takes files.

You need `luajoon` (`cargo install --path .` in the root of this repository). Then, in this
directory:

```sh
luajoon dev main.joon
```

Open http://127.0.0.1:8080 and add a photo. It is turned the right way up, made smaller, and loses
what the camera has hidden in it, such as the place. The files are then in `uploads/`, and their
names and titles in `album.db`.

- `app.joon` has the page and its routes: `receive` takes the form with the files, and `sendFile` answers with one.
- `store.joon` makes a picture smaller with `shrink`, keeps it with `Files.save`, and notes its name in SQLite.
- `luajoon test` runs `test.joon`, which keeps the files in memory.

For a real site, `luajoon serve main.joon` needs to know where the files go: `FILES_URL=file:uploads`, or
a bucket online, such as `FILES_URL=https://key:secret@account.r2.cloudflarestorage.com/album`. Everyone
who can open this page can add and delete pictures, so give it a login first; `examples/bookmarks` has one.
