//! Runs web apps in a real nginx: OpenResty, or nginx with its Lua module.
//! Without either these tests do nothing, unless `CI_OPENRESTY` is set.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use luajoon::project::{compile, RUNTIME};

/// Where Debian and Ubuntu put the modules that OpenResty has built in.
const MODULES: &str = "/usr/lib/nginx/modules";

struct App {
    server: Child,
    dir: PathBuf,
    port: u16,
}

/// The command to run, and what its configuration must start with.
fn nginx() -> Option<(&'static str, String)> {
    let exists = |c: &str| Command::new(c).arg("-v").stderr(Stdio::null()).status().is_ok();
    if exists("openresty") {
        return Some(("openresty", String::new()));
    }
    if exists("nginx") && Path::new(MODULES).join("ngx_http_lua_module.so").exists() {
        let load = |m: &str| format!("load_module {MODULES}/{m}_module.so;\n");
        return Some(("nginx", load("ndk_http") + &load("ngx_http_lua")));
    }
    assert!(std::env::var_os("CI_OPENRESTY").is_none(), "nginx with Lua isn't installed");
    eprintln!("skipped: nginx with Lua isn't installed");
    None
}

impl App {
    /// Build a program and serve it with the links example's configuration.
    fn start(name: &str, main: &str) -> Option<App> {
        let (command, load) = nginx()?;
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let entry = root.join(main);
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("openresty-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        let modules =
            compile(&entry, &|p| std::fs::read_to_string(p).ok()).unwrap_or_else(|e| panic!("{}", e.join("\n")));
        let files = modules.iter().map(|m| (m.path.as_str(), m.lua.as_str())).chain(RUNTIME.iter().copied());
        for (path, text) in files {
            let path = dir.join("build").join(path);
            std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
            std::fs::write(path, text).expect("write file");
        }
        let native = entry.with_file_name("native.lua");
        if native.exists() {
            std::fs::copy(native, dir.join("build/native.lua")).expect("copy file");
        }
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
        let temp: String = ["client_body", "proxy", "fastcgi", "uwsgi", "scgi"]
            .iter()
            .map(|t| format!("  {t}_temp_path {t};\n"))
            .collect();
        let conf = std::fs::read_to_string(root.join("examples/links/nginx.conf")).expect("nginx.conf");
        let conf = conf
            .replace("127.0.0.1:8080", &format!("127.0.0.1:{port}"))
            .replace("error_log stderr", "error_log errors.log notice")
            .replace("http {\n", &format!("http {{\n{temp}"));
        std::fs::write(dir.join("nginx.conf"), load + &conf).expect("write file");
        let server = Command::new(command)
            .args(["-e", "errors.log", "-c", "nginx.conf", "-p"])
            .arg(&dir)
            .stderr(Stdio::null())
            .spawn()
            .expect("start nginx");
        let app = App { server, dir, port };
        let begin = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(begin.elapsed() < Duration::from_secs(10), "nginx didn't start: {}", app.log());
            std::thread::sleep(Duration::from_millis(20));
        }
        Some(app)
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.join("errors.log")).unwrap_or_default()
    }

    fn connect(&self, method: &str, path: &str, body: &str) -> TcpStream {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        let n = body.len();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nX-Test: yes\r\nConnection: close\r\nContent-Length: {n}\r\n\r\n{body}"
        )
        .expect("send");
        s
    }

    /// The whole response, headers included.
    fn send(&self, method: &str, path: &str, body: &str) -> String {
        let mut out = String::new();
        self.connect(method, path, body).read_to_string(&mut out).expect("a response");
        out
    }

    #[track_caller]
    fn expect(&self, method: &str, path: &str, body: &str, status: u16, wanted: &str) -> String {
        let answer = self.send(method, path, body);
        let good = answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.contains(wanted);
        assert!(good, "{method} {path}: {answer}\n{}", self.log());
        answer
    }
}

impl Drop for App {
    fn drop(&mut self) {
        // Asking nginx to stop also stops its workers.
        let _ = Command::new("kill").arg(self.server.id().to_string()).status();
        let _ = self.server.wait();
    }
}

#[test]
fn serves_requests() {
    let Some(app) = App::start("serve", "tests/openresty/main.joon") else { return };
    let answer = app.expect("GET", "/hello", "", 200, "\r\n\r\nhello");
    assert!(answer.contains("Content-Type: text/plain; charset=utf-8\r\n"), "{answer}");
    assert!(answer.contains("Content-Length: 5\r\n"), "{answer}");
    app.expect(
        "PUT",
        "/echo/a%20b?x=1&x=2&flag&y=%C3%A9",
        "12345",
        200,
        r#"{"header":"yes","method":"PUT","path":"/echo/a b","query":{"flag":"","x":"1","y":"é"},"size":5}"#,
    );
    // nginx puts a body of this size in a file.
    app.expect("POST", "/echo/a%20b", &"x".repeat(200_000), 200, "\"size\":200000");
    app.expect("GET", "/empty", "", 204, "X-Kind: none\r\n");
    app.expect("GET", "/other", "", 404, "no such path");
}

#[test]
fn waits_without_holding_up_others() {
    let Some(app) = App::start("wait", "tests/openresty/main.joon") else { return };
    let begin = Instant::now();
    app.expect("GET", "/together", "", 200, "\r\n\r\n1 2 3");
    let took = begin.elapsed().as_millis();
    assert!((200..400).contains(&took), "took {took} ms");
    let begin = Instant::now();
    app.expect("GET", "/late", "", 504, "late");
    assert!(begin.elapsed().as_millis() < 1000);
    app.expect("GET", "/direct", "", 200, "\r\n\r\n7");
    app.expect("GET", "/busy", "", 200, "\r\n\r\n6000");
    // One worker answers many requests that wait at the same time.
    let begin = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..20 {
            s.spawn(|| app.expect("GET", "/together", "", 200, "1 2 3"));
        }
    });
    let took = begin.elapsed().as_millis();
    assert!(took < 1000, "took {took} ms");
}

#[test]
fn survives_bugs_and_clients_that_leave() {
    let Some(app) = App::start("bugs", "tests/openresty/main.joon") else { return };
    app.expect("GET", "/broken", "", 500, "");
    app.expect("GET", "/broken-inside", "", 500, "");
    let log = app.log();
    assert!(log.contains("a bug") && log.contains("a hidden bug"), "{log}");
    let client = app.connect("GET", "/abandoned", "");
    std::thread::sleep(Duration::from_millis(100));
    drop(client);
    let begin = Instant::now();
    while !app.log().contains("cleaned up") {
        assert!(begin.elapsed() < Duration::from_secs(5), "{}", app.log());
        std::thread::sleep(Duration::from_millis(20));
    }
    app.expect("GET", "/hello", "", 200, "hello");
}

#[test]
fn links_example() {
    let Some(app) = App::start("links", "examples/links/main.joon") else { return };
    let here = format!("http://127.0.0.1:{}/", app.port);
    app.expect("POST", "/links", &format!("{{\"url\":\"{here}\",\"code\":\"up\"}}"), 201, "\"visits\":0");
    // Nothing listens on port 1.
    app.expect("POST", "/links", r#"{"url":"http://127.0.0.1:1/","code":"gone"}"#, 201, "");
    app.expect("GET", "/up", "", 302, &format!("Location: {here}\r\n"));
    app.expect("GET", "/links", "", 200, "\"visits\":1");
    app.expect("GET", "/check", "", 200, r#"[{"code":"gone","status":"down"},{"code":"up","status":"up"}]"#);
    app.expect("POST", "/links", r#"{"url":"http://lua.org","code":"up"}"#, 409, "`up` is taken");
    app.expect("POST", "/links", "oops", 400, "expected a value at character 1");
}
