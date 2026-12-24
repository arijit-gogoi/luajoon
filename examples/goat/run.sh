#!/bin/sh
# Builds the lesson and starts it on http://127.0.0.1:8080. Ctrl+C stops it.
set -e
cd "$(dirname "$0")"
luajoon build main.joon -o build
mkdir -p data
if command -v openresty >/dev/null; then
  exec openresty -p . -c nginx.conf
fi
# Ubuntu's nginx has the same Lua module, but as a file of its own.
modules=/usr/lib/nginx/modules
if [ ! -e $modules/ngx_http_lua_module.so ]; then
  echo "This needs nginx with Lua: sudo apt install nginx libnginx-mod-http-lua lua-resty-core libsqlite3-0" >&2
  exit 1
fi
{
  echo "load_module $modules/ndk_http_module.so;"
  echo "load_module $modules/ngx_http_lua_module.so;"
  # Where it may keep temporary files without being root.
  sed "s|^http {|&\n$(for t in client_body proxy fastcgi uwsgi scgi; do printf '  %s_temp_path build/%s_temp;\\n' $t $t; done)|" nginx.conf
} > build/nginx.conf
exec nginx -e stderr -p . -c build/nginx.conf
