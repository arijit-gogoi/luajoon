# Builds and starts one of the web examples on Windows:
#
#   nu start.nu bookmarks
#
# bookmarks/README.md says what it needs.

const here = path self | path dirname

# The first of these files that exists.
def first-of [what: string, option: string, paths: list<path>]: nothing -> path {
  let found = $paths | where {|p| $p | path exists }
  if ($found | is-empty) {
    error make --unspanned { msg: $"($what) isn't in any known place. Give its path with ($option)." }
  }
  $found | first
}

# nginx wants forward slashes.
def slashes []: string -> string { str replace --all '\' '/' }

def main [
  app: string            # the example's folder, such as bookmarks
  --port: int = 8080     # where the app listens, on this computer only
  --openresty: path      # OpenResty's folder
  --sqlite: path         # SQLite's DLL
  --crypto: path         # OpenSSL's libcrypto DLL
  --argon2: path         # libargon2's DLL, for apps with passwords
  --certificates: path   # the certificates to trust, as one PEM file
] {
  let app = $here | path join $app
  if not ($app | path join nginx.conf | path exists) {
    error make --unspanned { msg: $"($app) isn't a web example: it has no nginx.conf." }
  }
  let scoop = $env.SCOOP? | default ($env.USERPROFILE | path join scoop) | path join apps
  let gcc = $scoop | path join mingw-winlibs-llvm-ucrt current bin
  let git = $scoop | path join git current

  let openresty = $openresty | default ($scoop | path join openresty current)
  let nginx = first-of "nginx.exe" "--openresty" [($openresty | path join nginx.exe)]
  let lualib = $openresty | path join lualib
  # Some Windows packages of OpenResty have only nginx.exe, which can't start.
  if not ($lualib | path join resty core.lua | path exists) {
    error make --unspanned { msg: $"($openresty) has no Lua libraries. Use another version of OpenResty." }
  }
  # Python's sqlite3.dll doesn't work: it crashes when a program opens a database.
  let sqlite = $sqlite | default { first-of "SQLite" "--sqlite" [($gcc | path join libsqlite3-0.dll)] }
  let crypto = $crypto | default { first-of "OpenSSL" "--crypto" [($gcc | path join libcrypto-3-x64.dll)] }
  let certificates = $certificates | default {
    first-of "A file of certificates" "--certificates" [
      ($git | path join ucrt64 etc ssl certs ca-bundle.crt)
      ($git | path join mingw64 etc ssl certs ca-bundle.crt)
    ]
  }

  cd $app
  let local = $here | path join .. target release luajoon.exe | path expand
  let luajoon = if ($local | path exists) { $local } else { "luajoon" }
  ^$luajoon build main.joon -o build
  mkdir data logs build/dll

  # The names that the runtime looks for. An app that is running keeps them open.
  for dll in [[from, to]; [$sqlite, build/dll/sqlite3.dll], [$crypto, build/dll/crypto.dll]] {
    if not ($dll.to | path exists) { cp $dll.from $dll.to }
  }
  if $argon2 != null and not ("build/dll/argon2.dll" | path exists) { cp $argon2 build/dll/argon2.dll }

  let lib = $lualib | slashes
  let temporary = [client_body proxy fastcgi uwsgi scgi]
    | each {|name| $"  ($name)_temp_path ($name)_temp;" }
    | str join "\n"
  open --raw nginx.conf
    | str replace --all "\r\n" "\n"
    # OpenResty has no threads on Windows.
    | str replace --regex 'thread_pool [^;]*;\n' ""
    | str replace "error_log stderr notice;" "error_log logs/error.log notice;"
    | str replace "/etc/ssl/certs/ca-certificates.crt" $"\"($certificates | slashes)\""
    | str replace "127.0.0.1:8080" $"127.0.0.1:($port)"
    | str replace 'init.lua;;";' $"init.lua;($lib)/?.lua;($lib)/?/init.lua;;\";\n  lua_package_cpath \"($lib)/?.dll;;\";\n($temporary)"
    | save --force build/nginx-windows.conf

  $env.Path = ($env.Path | prepend ($app | path join build dll))
  print $"Open http://127.0.0.1:($port). Ctrl+C stops the app."
  ^$nginx -p $"($app | slashes)/" -c build/nginx-windows.conf
}
