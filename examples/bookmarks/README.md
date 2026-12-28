# Bookmarks

Saves, tags and searches links. It runs on your own computer, and only that computer
can open it. Everything is kept in one file, `data/bookmarks.db`.

## Run it

You need SQLite and `luajoon` (`cargo install --path .` in the root of this
repository). Then, in this directory:

```sh
mkdir -p data
luajoon serve main.joon
```

Open http://127.0.0.1:8080 and choose a name and password. Ctrl+C stops the app, and
the last command starts it again.

### In OpenResty

It also runs in [OpenResty](https://openresty.org/en/installation.html), which needs the library
libargon2 for passwords (`apt install libargon2-1` on Debian and Ubuntu, `brew install argon2` on macOS):

```sh
luajoon build main.joon -o build
openresty -p . -c nginx.conf
```

On macOS, change `lua_ssl_trusted_certificate` in `nginx.conf` to `/etc/ssl/cert.pem`.
Without it, the app can't read the titles of pages.

### On Windows

In WSL, do the same as on Linux. Without it, `examples/start.nu` starts the app in OpenResty. It needs [Nushell](https://www.nushell.sh), and
`luajoon` built with `cargo build --release` or installed:

```sh
nu ../start.nu bookmarks
```

It looks for OpenResty, SQLite, OpenSSL and certificates in the
[Scoop](https://scoop.sh) packages `openresty`, `mingw-winlibs-llvm-ucrt` and `git`.
For passwords, name libargon2's DLL with `--argon2`; MSYS2 has it in the package
`mingw-w64-ucrt-x86_64-argon2`. `nu ../start.nu --help` lists options for files that are elsewhere. Errors go to
`logs/error.log`.

OpenResty must come with its `lualib` folder. The Windows package of 1.31.9.1 lacks it;
1.29.2.1 works.

## Optional: put it on a server

You only need this to use the same bookmarks from several devices.

- Make your account before you open the app to the internet. There is one account, and
  the first visitor makes it.
- Put a web server with HTTPS in front that passes requests on to `127.0.0.1:8080`, such as
  Caddy (see [Web apps](../../README.md#web-apps)). It must keep the `Host` header and set
  `X-Forwarded-Proto` to `https`, as Caddy does. The login's cookie is then sent only over https.
- After ten wrong passwords in a minute, an address has to wait. Start the app with
  `--proxy 127.0.0.1`, so that it knows each visitor's address. In OpenResty, add
  `set_real_ip_from 127.0.0.1;` and `real_ip_header X-Forwarded-For;` to `nginx.conf`.
  Otherwise everyone counts together.
