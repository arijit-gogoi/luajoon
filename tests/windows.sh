#!/bin/bash
# Starts the web examples on Windows with examples/start.nu, and uses them. CI runs
# this, with OpenResty in `openresty` and the libraries from MSYS2.
set -euo pipefail
cd "$(dirname "$0")/.."
bin='C:\msys64\ucrt64\bin'

show() {
  for log in "$1.log" "examples/$1/logs/error.log"; do
    if [ -e "$log" ]; then echo "-- $log"; tail -n 30 "$log"; fi
  done
}

start() {
  nu examples/start.nu "$1" --port "$2" --openresty "$PWD/openresty" --sqlite "$bin\\libsqlite3-0.dll" \
    --crypto "$(ls /c/msys64/ucrt64/bin/libcrypto-*-x64.dll | head -1 | cygpath -w -f -)" \
    --certificates 'C:\msys64\ucrt64\etc\ssl\certs\ca-bundle.crt' >"$1.log" 2>&1 &
  for _ in $(seq 60); do
    if curl -s -o page.html "http://127.0.0.1:$2/"; then return; fi
    sleep 0.5
  done
  echo "$1 doesn't start"; show "$1"; exit 1
}

# Expects `$2` in the answer to a request that the rest describes.
ask() {
  local app=$1 expected=$2; shift 2
  local answer; answer=$(curl -s -i -b cookies -c cookies "$@")
  if ! grep -qF -- "$expected" <<<"$answer"; then
    echo "$app: expected $expected in:"; head -c 2000 <<<"$answer"; show "$app"; exit 1
  fi
}

start bookmarks 8091
at=http://127.0.0.1:8091
ask bookmarks 'Location: /setup' $at/
ask bookmarks 'Set-Cookie: session=' -d 'name=ari&password=correct+horse' $at/setup
# It reads the title from its own page, which needs another request at the same time.
ask bookmarks 'Location: /' -d "url=$at/login&tags=own" $at/bookmarks
ask bookmarks '>Log in</a>' "$at/?q=%23own"
# This one needs HTTPS and a name server.
ask bookmarks 'Location: /' -d 'url=https://example.com/&tags=far' $at/bookmarks
ask bookmarks '>Example Domain</a>' "$at/?q=%23far"
ask bookmarks 'HTTP/1.1 303' -d '' $at/bookmarks/1/delete

start poll 8092
ask poll 'A chat' http://127.0.0.1:8092/

taskkill //F //IM nginx.exe >/dev/null
echo "both examples work"
