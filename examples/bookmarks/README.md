# Bookmarks

Saves, tags and searches links. It runs on your own computer, and only that computer
can open it. Everything is kept in one file, `data/bookmarks.db`.

## Run it

You need [OpenResty](https://openresty.org/en/installation.html), SQLite, and `luajoon`
(`cargo install --path .` in the root of this repository). Then, in this directory:

```sh
luajoon build main.joon -o build
mkdir -p data
openresty -p . -c nginx.conf
```

Open http://127.0.0.1:8080 and choose a name and password. Ctrl+C stops the app, and
the last command starts it again.

On macOS, change `lua_ssl_trusted_certificate` in `nginx.conf` to `/etc/ssl/cert.pem`.
Without it, the app can't read the titles of pages.

### On Windows

`examples/start.nu` does all of the above. It needs [Nushell](https://www.nushell.sh), and
`luajoon` built with `cargo build --release` or installed:

```sh
nu ../start.nu bookmarks
```

It looks for OpenResty, SQLite, OpenSSL and certificates in the
[Scoop](https://scoop.sh) packages `openresty`, `mingw-winlibs-llvm-ucrt` and `git`.
`nu ../start.nu --help` lists options for files that are elsewhere. Errors go to
`logs/error.log`.

OpenResty must come with its `lualib` folder. The Windows package of 1.31.9.1 lacks it;
1.29.2.1 works.

## Optional: put it on a server

You only need this to use the same bookmarks from several devices.

- Make your account before you open the app to the internet. There is one account, and
  the first visitor makes it.
- Leave `nginx.conf` as it is, and put a web server with HTTPS in front that passes
  requests on to `127.0.0.1:8080`. It must keep the `Host` header and set
  `X-Forwarded-Proto` to `https`.
- The limit on password guesses then counts everyone together, because all requests
  come from that web server.
