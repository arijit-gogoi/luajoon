//! Runs web apps in a real nginx: OpenResty, or nginx with its Lua module.
//! Without either these tests do nothing, unless `CI_OPENRESTY` is set.

#![cfg(unix)]

#[path = "admin/mod.rs"]
mod admin;
#[path = "mail/mod.rs"]
mod mail;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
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

/// A port that no other test has had. Two that start at the same time could otherwise get
/// the same one, and then one of them talks to the other's nginx.
fn free_port() -> u16 {
    static GIVEN: Mutex<Vec<u16>> = Mutex::new(Vec::new());
    let mut given = GIVEN.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
        if !given.contains(&port) {
            given.push(port);
            return port;
        }
    }
}

impl App {
    /// Build a program and serve it with the configuration next to it, or
    /// else the one of the links example.
    fn start(name: &str, main: &str) -> Option<App> {
        App::start_with(name, main, |conf, _| conf)
    }

    /// The same, after `change` has edited the configuration. It also gets the
    /// directory that nginx runs in.
    fn start_with(name: &str, main: &str, change: impl Fn(String, &Path) -> String) -> Option<App> {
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
        let port = free_port();
        let temp: String = ["client_body", "proxy", "fastcgi", "uwsgi", "scgi"]
            .iter()
            .map(|t| format!("  {t}_temp_path {t};\n"))
            .collect();
        let own = entry.with_file_name("nginx.conf");
        let conf = if own.exists() { own } else { root.join("examples/links/nginx.conf") };
        let conf = std::fs::read_to_string(conf).expect("nginx.conf");
        let conf = conf
            .replace("127.0.0.1:8080", &format!("127.0.0.1:{port}"))
            .replace("build/main.lua", &format!("build/{}.lua", entry.file_stem().expect("a name").to_string_lossy()))
            .replace("error_log stderr notice", "error_log errors.log notice")
            .replace("http {\n", &format!("http {{\n{temp}"));
        let conf = change(conf, &dir);
        std::fs::write(dir.join("nginx.conf"), load + &conf).expect("write file");
        let server = Command::new(command)
            .args(["-e", "errors.log", "-c", "nginx.conf", "-p"])
            .arg(&dir)
            .current_dir(&dir)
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

    /// The same for a request written by hand.
    fn raw(&self, request: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        s.write_all(request.as_bytes()).expect("send");
        let mut out = String::new();
        s.read_to_string(&mut out).expect("a response");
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
        r#"{"method":"PUT","path":"/echo/a b","query":{"flag":"","x":"1","y":"é"},"x-test":"yes","size":5}"#,
    );
    // nginx puts a body of this size in a file.
    app.expect("GET", "/echo/a%20b", "", 200, r#""query":{}"#);
    app.expect("POST", "/echo/a%20b", &"x".repeat(200_000), 200, "\"size\":200000");
    app.expect("GET", "/page?name=%3Cb%3E", "", 200, "Content-Type: text/html; charset=utf-8\r\n");
    app.expect("GET", "/page?name=%3Cb%3E", "", 200, "<p>Hi &lt;b&gt;</p>");
    app.expect("GET", "/tags/a%2Fb%3F?x=/y", "", 200, "\r\n\r\ntag a/b?");
    app.expect("GET", "/tags/12", "", 200, "\r\n\r\n12");
    app.expect("POST", "/tags/12", "name=a+%26+b", 200, "\r\n\r\n12 a & b");
    app.expect("POST", "/tags/12", "other=1", 400, "`name` is missing");
    app.expect("DELETE", "/tags/12", "", 405, "Allow: GET, POST\r\n");
    // The one method that has to say what its body is.
    let query = |kind: &str| {
        let head = "QUERY /tags HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 10";
        app.raw(&format!("{head}{kind}\r\n\r\nname=a+%26"))
    };
    let answer = query("\r\nContent-Type: application/x-www-form-urlencoded");
    assert!(answer.starts_with("HTTP/1.1 200 ") && answer.ends_with("\r\n\r\nfound a &"), "{answer}");
    let answer = query("\r\nContent-Type: application/json");
    assert!(answer.starts_with("HTTP/1.1 400 ") && answer.contains("not as application/json"), "{answer}");
    let answer = query("");
    assert!(answer.starts_with("HTTP/1.1 400 ") && answer.contains("needs a Content-Type"), "{answer}");
    app.expect("GET", "/tags/", "", 404, "not found");
    app.expect("GET", "/posts/12", "", 200, "\r\n\r\npost 12");
    app.expect("GET", "/posts/1.5", "", 404, "not found");
    app.expect("GET", "/posts/9007199254740992", "", 404, "not found");
    app.expect("GET", "/clock", "", 200, "\r\n\r\n2026-12-25 03:01 true");
    app.expect("GET", "/empty", "", 204, "X-Kind: none\r\n");
    app.expect("GET", "/other", "", 404, "no such path");
}

#[path = "sites/mod.rs"]
mod sites;

#[test]
fn refuses_other_websites() {
    let Some(app) = App::start("sites", "tests/openresty/sites.joon") else { return };
    sites::refuses(app.port);
    sites::secures(app.port, "127.0.0.1", true);
    assert_eq!(app.log().matches("which another website sent").count(), 1, "{}", app.log());
    // From another computer the header means nothing, unless nginx trusts that one.
    let trusts = |name: &str, more: &'static str| {
        App::start_with(name, "tests/openresty/sites.joon", |conf, _| {
            conf.replace("127.0.0.1:", "0.0.0.0:").replace("http {\n", &format!("http {{\n{more}"))
        })
    };
    let Some(address) = sites::own_address() else { return };
    let Some(app) = trusts("sites-far", "") else { return };
    sites::secures(app.port, &address, false);
    let Some(app) = trusts("sites-trusted", "set_real_ip_from 0.0.0.0/0;\nreal_ip_header X-Forwarded-For;\n") else {
        return;
    };
    sites::secures(app.port, &address, true);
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

/// Wait until the log has a text.
#[track_caller]
fn wait_for(app: &App, text: &str) {
    let begin = Instant::now();
    while !app.log().contains(text) {
        assert!(begin.elapsed() < Duration::from_secs(5), "no `{text}` in: {}", app.log());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn streams_responses() {
    let Some(app) = App::start("stream", "tests/openresty/main.joon") else { return };
    let mut client = app.connect("GET", "/numbers", "");
    let begin = Instant::now();
    let (mut text, mut buffer) = (String::new(), [0; 4096]);
    while !text.contains("1\n") {
        let n = client.read(&mut buffer).expect("a part");
        assert!(n > 0, "{text}");
        text.push_str(&String::from_utf8_lossy(&buffer[..n]));
    }
    assert!(begin.elapsed().as_millis() < 200 && !text.contains("2\n"), "{text}");
    client.read_to_string(&mut text).expect("the rest");
    assert!(text.contains("Transfer-Encoding: chunked\r\n") && text.contains("\r\n3\n"), "{text}");
    assert!(text.ends_with("\r\n0\r\n\r\n"), "{text}");
    let head = app.expect("HEAD", "/numbers", "", 200, "X-Accel-Buffering: no\r\n");
    assert!(head.ends_with("\r\n\r\n"), "{head}");
    app.expect("GET", "/datastar.js", "", 200, "// Datastar v1.0.5\n");

    // A client that reads slowly holds up what sends, and nothing else.
    let mut slow = app.connect("GET", "/large", "");
    wait_for(&app, "counted to the end");
    app.expect("GET", "/hello", "", 200, "hello");
    assert!(!app.log().contains("sent everything"));
    let mut all = Vec::new();
    slow.read_to_end(&mut all).expect("everything");
    assert_eq!(all.iter().filter(|b| **b == b'~').count(), 20_000_000);
    wait_for(&app, "sent everything");

    // The connection closes without the last chunk, so nobody takes it for the whole.
    let broken = app.send("GET", "/breaks", "");
    assert!(broken.contains("some") && !broken.contains("0\r\n\r\n"), "{broken}");
    assert!(app.log().contains("a bug in a stream"), "{}", app.log());
    app.expect("GET", "/hello", "", 200, "hello");
}

#[test]
fn stops_streams_when_clients_leave() {
    let leave = |app: &App, path: &str| {
        let mut client = app.connect("GET", path, "");
        assert!(client.read(&mut [0; 4096]).expect("a part") > 0);
    };
    let Some(app) = App::start("leave", "tests/openresty/main.joon") else { return };
    leave(&app, "/live");
    wait_for(&app, "live ended");
    leave(&app, "/chatty");
    wait_for(&app, "chatty ended");
    let log = app.log();
    assert!(!log.contains("[error]") && !log.contains("lua_check_client_abort"), "{log}");

    // Without nginx's help, sending is what tells.
    let conf = |conf: String, _: &Path| conf.replace("lua_check_client_abort on;", "");
    let app = App::start_with("leave-unseen", "tests/openresty/main.joon", conf).expect("nginx");
    leave(&app, "/chatty");
    wait_for(&app, "chatty ended");
    let log = app.log();
    assert!(!log.contains("[error]") && log.contains("without `lua_check_client_abort on`"), "{log}");
}

/// A server that gives each connection the next of `answers`, whatever it is
/// asked, and then the requests it got.
fn canned(answers: Vec<&'static str>) -> (u16, std::thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = listener.local_addr().expect("an address").port();
    let serve = move || {
        let answer = |text: &str| {
            let mut s = listener.accept().expect("a client").0;
            let mut buffer = [0; 4096];
            let n = s.read(&mut buffer).expect("a request");
            s.write_all(text.as_bytes()).expect("answer");
            String::from_utf8_lossy(&buffer[..n]).into_owned()
        };
        answers.into_iter().map(answer).collect()
    };
    (port, std::thread::spawn(serve))
}

#[test]
fn asks_other_servers() {
    let Some(app) = App::start("fetch", "tests/openresty/clients.joon") else { return };
    let Some(other) = App::start("fetched", "tests/openresty/main.joon") else { return };
    let to = other.port;
    app.expect("GET", &format!("/get?url=http://127.0.0.1:{to}/hello"), "", 200, "\r\n\r\nhello");
    app.expect("GET", &format!("/twice?url=http://localhost:{to}/hello%23part"), "", 200, "\r\n\r\nhello");
    app.expect("GET", &format!("/get?url=http://127.0.0.1:{to}/none"), "", 404, "no such path");
    app.expect("GET", &format!("/get?url=http://127.0.0.1:{to}/empty"), "", 204, "x-kind: none");
    app.expect("GET", &format!("/get?method=HEAD&url=http://127.0.0.1:{to}/hello"), "", 200, "");
    app.expect(
        "GET",
        &format!("/get?method=QUERY&body=12345&url=http://127.0.0.1:{to}/echo/a%2520b"),
        "",
        200,
        r#"{"method":"QUERY","path":"/echo/a b","query":{},"x-test":"yes","size":5}"#,
    );
    app.expect(
        "GET",
        &format!("/get?method=POST&body=12345&url=http://127.0.0.1:{to}/echo/a%2520b%3Fx=1"),
        "",
        200,
        r#"{"method":"POST","path":"/echo/a b","query":{"x":"1"},"x-test":"yes","size":5}"#,
    );
    app.expect("GET", "/escape", "", 200, "a%20b%26c%2F%C3%A9~");

    app.expect("GET", "/get?url=http://127.0.0.1:1/", "", 502, "can't connect to 127.0.0.1:1: connection refused");
    app.expect("GET", "/get?url=ftp://x/", "", 502, "isn't an http or https address");
    app.expect("GET", "/get?url=http://x/a%20b", "", 502, "can't have spaces");
    app.expect("GET", "/get?url=http://me@x/", "", 502, "can't have a user name");
    app.expect("GET", "/get?url=http://x:99999/", "", 502, "`x:99999` isn't a host");
    app.expect("GET", "/get?url=http://x/&header=a%0d%0ab:c", "", 502, "`X-Test` has a line break");
    app.expect("GET", "/get?url=http://x/&method=G%20T", "", 502, "`G T` isn't a method");
}

#[test]
fn reads_unusual_answers() {
    let Some(app) = App::start("answers", "tests/openresty/clients.joon") else { return };
    let ask = |path: &str, answers: Vec<&'static str>, status: u16, wanted: &str| {
        let (port, server) = canned(answers);
        let answer = app.expect("GET", &format!("{path}url=http://127.0.0.1:{port}"), "", status, wanted);
        (answer, server.join().expect("a server"))
    };
    let chunks =
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\nA\r\n, world!!!\r\n0\r\nT: 1\r\n\r\n";
    let (_, got) = ask("/get?", vec![chunks], 200, "\r\n\r\nhello, world!!!");
    assert!(got[0].starts_with("GET / HTTP/1.1\r\n") && got[0].contains("\r\nx-test: yes\r\n"), "{}", got[0]);
    assert!(got[0].contains("\r\nhost: 127.0.0.1:") && !got[0].contains("ignored"), "{}", got[0]);
    ask("/get?", vec!["HTTP/1.0 200 OK\r\n\r\nuntil the end"], 200, "\r\n\r\nuntil the end");
    let hints = "HTTP/1.1 103 Early Hints\r\nLink: x\r\n\r\nHTTP/1.1 201 Made\r\nContent-Length: 2\r\nX-A: 1\r\nx-a: 2\r\n\r\nok";
    ask("/get?", vec![hints], 201, "x-a: 1, 2\r\n");
    ask("/get?", vec!["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort"], 502, "closed");
    ask("/get?", vec!["HTTP/1.1 200 OK\r\nContent-Length: 1x\r\n\r\nshort"], 502, "broken length");
    ask("/get?", vec!["HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"], 502, "broken chunk");
    // Only as much as `limit` says is read, however the length is given.
    ask("/get?limit=7&", vec![chunks], 200, "\r\n\r\nhello, ");
    ask("/get?limit=5&", vec![chunks], 200, "\r\n\r\nhello");
    ask("/get?limit=15&", vec![chunks], 200, "\r\n\r\nhello, world!!!");
    ask("/get?limit=3&", vec!["HTTP/1.0 200 OK\r\n\r\nuntil the end"], 200, "\r\n\r\nunt");
    ask("/get?limit=99&", vec!["HTTP/1.0 200 OK\r\n\r\nuntil the end"], 200, "\r\n\r\nuntil the end");
    ask("/get?limit=2&", vec!["HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello"], 200, "\r\n\r\nhe");
    ask("/get?", vec!["SSH-2.0\r\n"], 502, "isn't HTTP");
    ask("/get?", vec![""], 502, "closed");
    // The server closes an idle connection, so the second request needs a new one.
    let one = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n1";
    let two = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n2";
    ask("/twice?", vec![one, two], 200, "\r\n\r\n2");

    let silent = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = silent.local_addr().expect("an address").port();
    app.expect("GET", &format!("/late?url=http://127.0.0.1:{port}/"), "", 504, "late");
}

#[test]
fn checks_certificates() {
    let https = |name: &'static str, trusted: bool| {
        App::start_with(&format!("tls-{name}-{trusted}"), "tests/openresty/clients.joon", move |conf, dir| {
            let made = Command::new("openssl")
                .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "key.pem", "-out", "cert.pem"])
                .args(["-subj", "/CN=x", "-addext", &format!("subjectAltName=DNS:{name}")])
                .current_dir(dir)
                .stderr(Stdio::null())
                .status();
            assert!(made.expect("openssl").success());
            let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
            std::fs::write(dir.join("port"), port.to_string()).expect("write file");
            let server = format!(
                "server {{ listen 127.0.0.1:{port} ssl; ssl_certificate cert.pem; ssl_certificate_key key.pem;
                 location / {{ return 200 secure; }} }}\n"
            );
            let own =
                conf.lines().filter(|l| !l.contains("lua_ssl_trusted_certificate")).collect::<Vec<_>>().join("\n");
            let trust = if trusted { "lua_ssl_trusted_certificate cert.pem;\n" } else { "" };
            own.replace("http {\n", &format!("http {{\n{trust}{server}"))
        })
    };
    let ask = |app: &App, path: &str, status, wanted: &str| {
        let port = std::fs::read_to_string(app.dir.join("port")).expect("a port");
        app.expect("GET", &format!("/{path}?url=https://127.0.0.1:{port}/"), "", status, wanted);
    };
    let Some(good) = https("127.0.0.1", true) else { return };
    ask(&good, "twice", 200, "\r\n\r\nsecure");
    ask(&https("127.0.0.1", false).expect("nginx"), "get", 502, "no secure connection to 127.0.0.1");
    ask(&https("other.example", true).expect("nginx"), "get", 502, "certificate host mismatch");
}

struct Redis {
    server: Child,
    port: u16,
}

impl Redis {
    fn start() -> Option<Redis> {
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
        let server = Command::new("redis-server")
            .args(["--port", &port.to_string(), "--bind", "127.0.0.1", "--save", "", "--requirepass", "secret"])
            .stdout(Stdio::null())
            .spawn();
        let Ok(server) = server else {
            assert!(std::env::var_os("CI_OPENRESTY").is_none(), "redis-server isn't installed");
            eprintln!("skipped: redis-server isn't installed");
            return None;
        };
        let redis = Redis { server, port };
        let begin = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(begin.elapsed() < Duration::from_secs(10), "redis-server didn't start");
            std::thread::sleep(Duration::from_millis(20));
        }
        Some(redis)
    }
}

impl Drop for Redis {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn talks_to_redis() {
    let Some(redis) = Redis::start() else { return };
    let Some(app) = App::start("redis", "tests/openresty/clients.joon") else { return };
    let port = redis.port;
    let wrong = "ERR value is not an integer or out of range";
    app.expect(
        "GET",
        &format!("/redis?port={port}&password=secret"),
        "",
        200,
        &format!(
            r#"["null","16","1","42","40","true","false","true","[\"x\",null,\"x\"]","null","[2,[\"a\",\"b\"],[]]","[\"OK\",\"QUEUED\",\"QUEUED\",[1,2]]","[]","\"{wrong}\"","\"{wrong}\"","\"2\"","\"2\"","\"2\"","\"late\"","\"2\"","8","\"8\""]"#
        ),
    );
    app.expect("GET", &format!("/redis?port={port}"), "", 503, "NOAUTH");
    app.expect("GET", &format!("/redis?port={port}&password=no"), "", 503, "WRONGPASS");
    app.expect("GET", "/redis?port=1", "", 503, "can't connect to 127.0.0.1:1: connection refused");
    // Connections are kept between requests.
    let count = || {
        let answer = app.expect("GET", &format!("/connections?port={port}&password=secret"), "", 200, "");
        let line = answer.lines().find_map(|l| l.strip_prefix("total_connections_received:")).expect("a count");
        line.trim().parse::<u32>().expect("a number")
    };
    let before = count();
    assert_eq!((count(), count()), (before, before));
}

#[test]
fn lets_workers_communicate() {
    let app = App::start_with("shared", "tests/openresty/shared.joon", |conf, _| {
        conf.replace("events {}", "worker_processes 4;\nevents {}")
            .replace("http {\n", "http {\nlua_shared_dict test 1m;\n")
            // Spreads connections over the workers.
            .replacen(";\n    # Stop", " reuseport;\n    # Stop", 1)
    });
    let Some(app) = app else { return };
    app.expect("GET", "/basics", "", 200, "nil a true false a 5 7 2 1 2 nil nil late full\n");
    app.expect("GET", "/misuse", "", 500, "");
    assert!(app.log().contains("shared dictionary `test`: value is a list"), "{}", app.log());
    app.expect("GET", "/missing", "", 500, "");
    assert!(app.log().contains("nginx.conf needs `lua_shared_dict none 10m;`"), "{}", app.log());

    let last = |answer: String| answer.lines().last().expect("a line").to_string();
    let answers: Vec<String> = std::thread::scope(|s| {
        let waiting: Vec<_> = (0..40).map(|_| s.spawn(|| last(app.expect("GET", "/receive", "", 200, "")))).collect();
        std::thread::sleep(Duration::from_millis(50));
        for i in 0..40 {
            app.expect("GET", &format!("/push?value={i}"), "", 200, "");
        }
        waiting.into_iter().map(|w| w.join().expect("an answer")).collect()
    });
    let part = |at| answers.iter().filter_map(|a| a.split(' ').nth(at)).collect::<std::collections::HashSet<_>>();
    assert_eq!(part(0).len(), 40, "every value arrives once: {answers:?}");
    assert!(part(1).len() > 1, "only one worker answered: {answers:?}");
    app.expect("GET", "/count", "", 200, "\r\n\r\n40");
}

/// Nothing shows the counts here, but a program that counts works.
#[test]
fn runs_programs_that_count() {
    let Some(app) = App::start_with("metrics", "tests/openresty/metrics.joon", |conf, _| conf) else { return };
    app.expect("GET", "/order/tea", "", 200, "Lua ");
    app.expect("GET", "/slow", "", 200, "packed");
    app.expect("GET", "/report", "", 500, "");
    assert!(app.log().contains("`report` works only in `luajoon serve`, `run` and `test`"), "{}", app.log());
}

/// The same as in tests/serve.rs, through the memory that the workers share.
#[test]
fn tells_all_who_listen() {
    let app = App::start_with("pubsub", "tests/openresty/pubsub.joon", |conf, _| {
        conf.replace("events {}", "worker_processes 4;\nevents {}")
            .replace("http {\n", "http {\nlua_shared_dict luajoon_pubsub 1m;\n")
            .replacen(";\n    # Stop", " reuseport;\n    # Stop", 1)
    });
    let Some(app) = app else { return };
    let listen = |key: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", app.port)).expect("connect");
        write!(s, "GET /listen?key={key} HTTP/1.0\r\nHost: x\r\n\r\n").expect("send");
        let mut lines = BufReader::new(s).lines().map(|l| l.expect("a line"));
        let ready = lines.find_map(|l| Some(l.strip_prefix("ready ")?.to_string()));
        (ready.expect("someone who listens"), lines)
    };
    let all: Vec<_> = (0..20).map(|_| listen("a")).collect();
    let (_, mut other) = listen("b");
    for i in 0..30 {
        app.expect("GET", &format!("/say?key=a&word=a{i}"), "", 200, "said");
    }
    for key in ["a", "b"] {
        app.expect("GET", &format!("/say?key={key}&word=end"), "", 200, "said");
    }
    assert_eq!(other.next().as_deref(), Some("end"));
    let wanted = (0..30).map(|i| format!("a{i}")).chain(["end".to_string()]).collect::<Vec<_>>();
    let mut workers = std::collections::HashSet::new();
    for (worker, lines) in all {
        workers.insert(worker);
        assert_eq!(lines.collect::<Vec<_>>(), wanted);
    }
    assert!(workers.len() > 1, "only one worker had visitors");
    let log = app.log();
    assert!(!log.contains("[error]"), "{log}");
}

#[test]
fn limits_what_all_do() {
    let app = App::start_with("limits", "tests/openresty/limits.joon", |conf, _| {
        conf.replace("events {}", "worker_processes 4;\nevents {}")
            .replace("http {\n", "http {\nlua_shared_dict test 1m;\nlua_shared_dict luajoon_limits 1m;\n")
            .replacen(";\n    # Stop", " reuseport;\n    # Stop", 1)
    });
    let Some(app) = app else { return };
    let status = |path: &str| app.send("GET", path, "")[9..12].to_string();
    // Every one counts, whichever Lua gets it.
    let answers: Vec<String> = std::thread::scope(|s| {
        let all: Vec<_> = (0..20).map(|_| s.spawn(|| status("/take?key=ari"))).collect();
        all.into_iter().map(|a| a.join().expect("an answer")).collect()
    });
    assert_eq!(answers.iter().filter(|a| *a == "200").count(), 5, "{answers:?}\n{}", app.log());
    app.expect("GET", "/take?key=ari", "", 429, "wait ");
    app.expect("GET", "/take?key=eve", "", 200, "left 4");
    app.expect("GET", "/left?key=ari", "", 200, "left 0");
    app.expect("GET", "/reset?key=ari", "", 200, "");
    app.expect("GET", "/take?key=ari", "", 200, "left 4");
    app.expect("GET", &format!("/take?key={}", "x".repeat(5000)), "", 200, "left 4");
    app.expect("GET", "/short", "", 200, "left 0");
    app.expect("GET", "/short", "", 429, "wait 1");
    std::thread::sleep(Duration::from_millis(1100));
    app.expect("GET", "/short", "", 200, "left 0");
    app.expect("GET", "/who", "", 200, "127.0.0.1 127.0.0.1");

    std::thread::scope(|s| {
        for _ in 0..20 {
            s.spawn(|| app.expect("GET", "/work", "", 200, "done"));
        }
    });
    app.expect("GET", "/most", "", 200, "most 3");

    // A visitor who leaves gives the place back.
    app.expect("GET", "/try", "", 200, "free");
    let held = app.connect("GET", "/hold", "");
    let waiting = app.connect("GET", "/hold", "");
    std::thread::sleep(Duration::from_millis(200));
    app.expect("GET", "/try", "", 503, "busy");
    drop(waiting);
    drop(held);
    std::thread::sleep(Duration::from_millis(200));
    app.expect("GET", "/try", "", 200, "free");
}

#[test]
fn says_that_limits_need_memory() {
    let Some(app) = App::start("no-limits", "tests/openresty/limits.joon") else { return };
    app.expect("GET", "/take?key=ari", "", 500, "");
    assert!(app.log().contains("nginx.conf needs `lua_shared_dict luajoon_limits 10m;`"), "{}", app.log());
}

#[test]
fn keeps_what_modules_hold() {
    let Some(app) = App::start("kept", "tests/openresty/kept.joon") else { return };
    for (path, answer) in [("/a", "2 1"), ("/b", "2 2"), ("/c", "2 2")] {
        app.expect("GET", path, "", 200, &format!("\r\n\r\n{answer}"));
    }
    // A cache with a time limit of a second.
    app.expect("GET", "/short", "", 200, "\r\n\r\nnew");
    app.expect("GET", "/short", "", 200, "\r\n\r\nknown");
    std::thread::sleep(Duration::from_millis(1100));
    app.expect("GET", "/short", "", 200, "\r\n\r\nnew");
}

#[test]
fn loads_once_for_several_requests() {
    let Some(app) = App::start("load", "tests/openresty/load.joon") else { return };
    // The first asks a little before the others, and all wait for what it loads.
    let ask = |path: &'static str, status: u16, wanted: &'static str| {
        std::thread::scope(|s| {
            s.spawn(|| app.expect("GET", &format!("{path}?by=first"), "", status, wanted));
            std::thread::sleep(Duration::from_millis(100));
            for _ in 0..3 {
                s.spawn(|| app.expect("GET", &format!("{path}?by=other"), "", status, wanted));
            }
        });
    };
    let loads = |path: &str| app.log().matches(&format!("load {path} for")).count();
    ask("/page", 200, "\r\n\r\nloaded by first");
    app.expect("GET", "/page", "", 200, "\r\n\r\nloaded by first");
    assert_eq!(loads("/page"), 1, "{}", app.log());
    ask("/broken", 200, "\r\n\r\nloaded by broken");
    assert_eq!(loads("/broken"), 1, "{}", app.log());

    // When the first leaves, another one loads.
    let first = app.connect("GET", "/left?by=first", "");
    std::thread::sleep(Duration::from_millis(100));
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| app.expect("GET", "/left?by=other", "", 200, "\r\n\r\nloaded by other"));
        }
        std::thread::sleep(Duration::from_millis(100));
        drop(first);
    });
    assert_eq!(loads("/left"), 2, "{}", app.log());

    // A request that nothing can wake doesn't keep the others waiting forever.
    ask("/stuck", 500, "");
    assert_eq!(loads("/stuck"), 4, "{}", app.log());
    assert_eq!(app.log().matches("something that never happens").count(), 4, "{}", app.log());
    app.expect("GET", "/after", "", 200, "loaded by");
}

/// Serve `main` with threads for SQLite, or without. The directory `data` is for
/// databases: the worker may run as another user, who also adds files next to them.
fn with_sqlite(name: &str, main: &str, threads: bool) -> Option<App> {
    App::start_with(name, main, |conf, dir| {
        let data = dir.join("data");
        std::fs::create_dir(&data).expect("create directory");
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o777)).expect("set permissions");
        let pool = if threads { "thread_pool luajoon threads=4;\n" } else { "" };
        pool.to_string() + &conf
    })
}

#[test]
fn shares_a_sqlite_file() {
    for threads in [true, false] {
        let app = with_sqlite(&format!("sqlite-{threads}"), "tests/openresty/clients.joon", threads);
        let Some(app) = app else { return };
        let path = format!("/count?file={}", app.dir.join("data/counts.db").display());
        app.expect("GET", &path, "", 200, "\r\n\r\n1");
        assert_eq!(app.log().contains("SQLite holds up this worker"), !threads, "{}", app.log());
        // Transactions of different requests wait for each other, but nginx doesn't.
        std::thread::scope(|s| {
            for _ in 0..20 {
                s.spawn(|| app.expect("GET", &path, "", 200, ""));
            }
            std::thread::sleep(Duration::from_millis(10));
            let begin = Instant::now();
            app.expect("GET", "/escape", "", 200, "a%20b");
            assert!(begin.elapsed().as_millis() < 100);
        });
        app.expect("GET", &path, "", 200, "\r\n\r\n22");
        // The first requests all find an empty file, and one of them makes the table.
        let visit = format!("/visit?file={}", app.dir.join("data/visits.db").display());
        std::thread::scope(|s| {
            for _ in 0..20 {
                s.spawn(|| app.expect("GET", &visit, "", 200, " true"));
            }
        });
        app.expect("GET", &visit, "", 200, "\r\n\r\n21 true");
        app.expect("GET", "/count?file=/none/x.db", "", 500, "can't open /none/x.db: unable to open database file");
    }
}

#[test]
fn opens_the_admin_page() {
    let app = App::start_with("admin", "tests/openresty/admin.joon", |conf, dir| {
        let data = dir.join("data");
        std::fs::create_dir(&data).expect("create directory");
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o777)).expect("set permissions");
        let conf = conf
            .replace("events {}", "worker_processes 3;\nevents {}")
            .replace("http {\n", "http {\nlua_shared_dict luajoon_limits 1m;\n")
            .replacen(";\n    # Stop", " reuseport;\n    # Stop", 1);
        "thread_pool luajoon threads=4;\n".to_string() + &conf
    });
    let Some(app) = app else { return };
    admin::logs_in(app.port, &app.dir.join("data/blog.db").display().to_string());
}

#[test]
fn runs_slow_queries_on_threads() {
    let Some(app) = with_sqlite("slow", "tests/openresty/clients.joon", true) else { return };
    let file = app.dir.join("data/slow.db").display().to_string();
    std::thread::scope(|s| {
        let slow = s.spawn(|| {
            let begin = Instant::now();
            app.expect("GET", &format!("/slow?n=2000000&file={file}"), "", 200, "\r\n\r\n2000000");
            begin.elapsed().as_millis()
        });
        std::thread::sleep(Duration::from_millis(30));
        let begin = Instant::now();
        app.expect("GET", "/escape", "", 200, "a%20b");
        let quick = begin.elapsed().as_millis();
        assert!(!slow.is_finished(), "the slow query was too fast to tell");
        let slow = slow.join().expect("an answer");
        assert!(quick < 50 && slow > 100, "quick: {quick} ms, slow: {slow} ms");
    });
    // A deadline stops a query that would take minutes, and undoes its transaction.
    let begin = Instant::now();
    app.expect("GET", &format!("/slow?n=5000000000&file={file}"), "", 504, "late, 0 rows");
    let took = begin.elapsed().as_millis();
    assert!((2000..2500).contains(&took), "took {took} ms");
}

/// The program that runs without nginx gives the same results on its threads.
#[test]
fn runs_the_sqlite_program() {
    let Some(app) = with_sqlite("sqlite-program", "tests/luajit/sqlite.joon", true) else { return };
    app.expect("GET", "/", "", 200, "");
    let log = app.log();
    let mut rest = log.as_str();
    for line in include_str!("luajit/sqlite.joon").lines().filter_map(|l| l.split_once("--> ")) {
        let at = rest.find(&format!(": {}", line.1));
        rest = &rest[at.unwrap_or_else(|| panic!("expected {}\n{log}", line.1))..][1..];
    }
}

#[test]
fn links_example() {
    let Some(redis) = Redis::start() else { return };
    let start = |name, port: u16| {
        App::start_with(name, "examples/links/main.joon", |conf, _| {
            conf.replace("env REDIS_PORT;", &format!("env REDIS_PORT={port};"))
                .replace("env REDIS_PASSWORD;", "env REDIS_PASSWORD=secret;")
        })
    };
    let Some(app) = start("links", redis.port) else { return };
    let here = format!("http://127.0.0.1:{}/", app.port);
    app.expect("POST", "/links", &format!("{{\"url\":\"{here}\",\"code\":\"up\"}}"), 201, "\"visits\":0");
    // Nothing listens on port 1.
    app.expect("POST", "/links", r#"{"url":"http://127.0.0.1:1/","code":"gone"}"#, 201, "");
    app.expect("GET", "/up", "", 302, &format!("Location: {here}\r\n"));
    app.expect("GET", "/links", "", 200, "\"visits\":1");
    app.expect("GET", "/check", "", 200, r#"[{"code":"gone","status":"down"},{"code":"up","status":"up"}]"#);
    app.expect("POST", "/links", r#"{"url":"http://lua.org","code":"up"}"#, 409, "`up` is taken");
    app.expect("POST", "/links", "oops", 400, "expected a value at character 1");
    app.expect("GET", "/openapi.json", "", 200, "\"/check\"");
    start("links-down", 1).expect("nginx").expect("GET", "/links", "", 503, "try again later");
}

/// The steps of a request, in the log or in a file, without passwords and without what
/// follows the `?` of an address.
#[test]
fn traces_requests() {
    let Some(redis) = Redis::start() else { return };
    let start = |name, trace: &str| {
        App::start_with(name, "examples/links/main.joon", |conf, dir| {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o777)).expect("set permissions");
            conf.replace("env REDIS_PORT;", &format!("env REDIS_PORT={};", redis.port))
                .replace("env REDIS_PASSWORD;", "env REDIS_PASSWORD=secret;")
                .replace(
                    "env LUAJOON_TRACE;",
                    &format!("env LUAJOON_TRACE={};", trace.replace("DIR", dir.to_str().expect("a path"))),
                )
        })
    };
    let Some(app) = start("trace", "tree") else { return };
    let here = format!("http://127.0.0.1:{}/?key=private", app.port);
    app.expect("POST", "/links", &format!("{{\"url\":\"{here}\",\"code\":\"up\"}}"), 201, "");
    app.expect("GET", "/check", "", 200, "");
    app.expect("GET", "/nothing", "", 404, "");
    let log = app.log();
    let has = |text: &str| assert!(log.contains(text), "no `{text}` in:\n{log}");
    has("trace: POST /links  ");
    has("path=/links status=201");
    has("\n  Redis HSETNX  ");
    has(&format!("\n  HEAD http://127.0.0.1:{}/  ", app.port));
    has("trace: HEAD /  ");
    has("trace: GET /:code  ");
    let ours = log.split("trace: ").skip(1).map(|t| t.split(", client: ").next().unwrap_or(t));
    assert!(ours.into_iter().all(|t| !t.contains("private") && !t.contains("AUTH")), "{log}");

    let app = start("trace-file", "DIR/traces.jsonl").expect("nginx");
    let here = format!("http://127.0.0.1:{}/", app.port);
    app.expect("POST", "/links", &format!("{{\"url\":\"{here}\",\"code\":\"itself\"}}"), 201, "");
    app.expect("GET", "/check", "", 200, "");
    let text = std::fs::read_to_string(app.dir.join("traces.jsonl")).unwrap_or_else(|e| panic!("{e}\n{}", app.log()));
    let after = |text: &str, name: &str| {
        let from = text.find(name).unwrap_or_else(|| panic!("no `{name}` in {text}")) + name.len();
        text[from..].split('"').next().expect("a value").to_string()
    };
    // The request that this app sends to itself is in the same trace.
    let sent = text.lines().find(|l| l.contains("\"name\":\"GET /check\"")).expect("a line");
    let received = text.lines().filter(|l| l.contains(&after(sent, "\"traceId\":\"")));
    assert_eq!(received.count(), 2, "{text}");
}

#[test]
fn says_when_nginx_leaves_out_the_log() {
    let app = App::start_with("quiet", "tests/openresty/main.joon", |conf, _| {
        conf.replace("errors.log notice", "errors.log error").replace("env LUAJOON_TRACE;", "env LUAJOON_TRACE=tree;")
    });
    let Some(app) = app else { return };
    app.expect("GET", "/hello", "", 200, "hello");
    app.expect("GET", "/broken", "", 500, "");
    let log = app.log();
    assert_eq!(log.matches("write `error_log stderr notice;` in nginx.conf").count(), 1, "{log}");
    assert!(log.contains("a bug") && log.contains("\n  inside: GET /broken"), "{log}");
}

/// The poll in nginx, with one worker for each visitor.
#[test]
fn poll_example() {
    let app = App::start_with("poll", "examples/poll/main.joon", |conf, _| {
        conf.replace("events {}", "worker_processes 2;\nevents {}")
    });
    let Some(app) = app else { return };
    let mut open = app.connect("GET", "/live", "");
    let mut text = String::new();
    let mut until = |wanted: &str| {
        let mut buffer = [0; 4096];
        while !text.contains(wanted) {
            let n = open.read(&mut buffer).expect("an event");
            assert!(n > 0, "no `{wanted}` in: {text}");
            text.push_str(&String::from_utf8_lossy(&buffer[..n]));
        }
    };
    until("0 votes, 1 person looking now");
    let second = app.connect("GET", "/live", "");
    until("0 votes, 2 people looking now");
    drop(second);
    app.expect("POST", "/options", r#"{"suggestion":"<i>","problem":""}"#, 200, "\"suggestion\":\"\"");
    until("&lt;i&gt;");
    app.expect("POST", "/votes/1", "", 400, "Voting needs cookies");
    app.expect("GET", "/", "", 200, "1 person looking now");
    let log = app.log();
    assert!(!log.contains("[error]") && !log.contains("[warn]"), "{log}");
}

/// The bookmark manager in nginx, with threads, a file and its limit on guessing.
#[test]
fn keeps_bookmarks() {
    let Some(app) = with_sqlite("bookmarks", "examples/bookmarks/main.joon", false) else { return };
    let send = |method: &str, path: &str, session: &str, body: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", app.port)).expect("connect");
        let n = body.len();
        write!(
            s,
            "{method} {path} HTTP/1.1\r\nHost: x\r\nCookie: session={session}\r\nConnection: close\r\nContent-Length: {n}\r\n\r\n{body}"
        )
        .expect("send");
        let mut out = String::new();
        s.read_to_string(&mut out).expect("a response");
        out
    };
    let value = |answer: &str, before: &str, after: &str| {
        let start =
            answer.find(before).unwrap_or_else(|| panic!("no `{before}` in {answer}\n{}", app.log())) + before.len();
        let length = answer[start..].find(after).expect("an end");
        answer[start..start + length].to_string()
    };
    let made = send("POST", "/setup", "", "name=ari&password=correct+horse");
    let session = value(&made, "Set-Cookie: session=", ";");
    assert_eq!(session.len(), 64, "{made}");

    // It reads the title of its own login page.
    let url = format!("http://127.0.0.1:{}/login", app.port);
    let saved = send("POST", "/bookmarks", &session, &format!("url={url}&tags=self"));
    assert!(saved.starts_with("HTTP/1.1 303 "), "{saved}");
    let list = send("GET", "/?q=%23self", &session, "");
    assert!(list.contains(&format!("<a href=\"{url}\" rel=\"noreferrer\">Log in</a>")), "{list}");
    assert!(list.contains("Content-Security-Policy: default-src 'none'"), "{list}");
    let css = send("GET", &value(&list, "rel=\"stylesheet\" href=\"", "\""), "", "");
    assert!(css.contains("Content-Type: text/css") && css.contains(".bookmark__title{"), "{css}");
    assert!(send("GET", "/", "guess", "").contains("Location: /login"));

    let guess = || send("POST", "/login", "", "name=ari&password=wrong+horse")[9..12].to_string();
    let answers: Vec<String> = (0..14).map(|_| guess()).collect();
    assert!(answers[0] == "401" && answers[13] == "429", "{answers:?}");
    assert!(send("GET", "/login", "", "").starts_with("HTTP/1.1 200 "));
}

/// The library comes with the Lua files, and slow functions run on nginx's threads.
#[test]
fn calls_rust() {
    let threads = |conf: String, dir: &Path| {
        let mut luajoon = Command::new(env!("CARGO_BIN_EXE_luajoon"));
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        luajoon.args(["build", "tests/native/app.joon", "-o"]).arg(dir.join("build")).current_dir(root);
        assert!(luajoon.status().expect("run luajoon").success());
        std::fs::copy(root.join("tests/native/words.lua"), dir.join("build/words.lua")).expect("copy file");
        "thread_pool luajoon threads=4;\n".to_string() + &conf
    };
    let Some(app) = App::start_with("rust", "tests/native/app.joon", threads) else { return };
    app.expect("GET", "/add/1/2.5", "", 200, "\r\n\r\n3.5");
    app.expect("GET", "/shout", "", 200, "HELLO!");
    std::thread::scope(|s| {
        let slow = s.spawn(|| app.expect("GET", "/doze/390", "", 200, "woke after 390"));
        std::thread::sleep(Duration::from_millis(50));
        let begin = Instant::now();
        app.expect("GET", "/add/1/1", "", 200, "\r\n\r\n2");
        assert!(begin.elapsed() < Duration::from_millis(200) && !slow.is_finished(), "the slow one was in the way");
    });
    app.expect("GET", "/doze/401", "", 200, "late 401");
    app.expect("GET", "/break", "", 500, "");
}

#[test]
fn says_that_background_work_needs_serve() {
    let app = App::start_with("jobs", "tests/openresty/jobs.joon", |conf, dir| {
        let data = dir.join("data");
        std::fs::create_dir(&data).expect("create directory");
        std::fs::set_permissions(&data, std::fs::Permissions::from_mode(0o777)).expect("set permissions");
        format!("env JOBS_DB={};\n{conf}", data.join("jobs.db").display())
    });
    let Some(app) = app else { return };
    app.expect("POST", "/", "mail", 200, "added");
    app.expect("GET", "/mail", "", 200, "n=0 waiting=1");
    assert_eq!(app.log().matches("doesn't run the background work").count(), 1, "{}", app.log());
}

#[test]
fn sends_mail() {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let Some(server) = mail::MailServer::start("plain", &dir) else { return };
    let Some(app) = App::start("mail", "tests/openresty/mail.joon") else { return };
    mail::sends(&server, |path| app.send("GET", path, ""));
}

#[test]
fn sends_mail_encrypted() {
    for (mode, address) in [("starttls", "smtp://"), ("tls", "smtps://"), ("early", "")] {
        let app = App::start_with(&format!("mail-{mode}"), "tests/openresty/mail.joon", |conf, dir| {
            // nginx looks only for names, and these have the address as one.
            assert!(mail::certificate(dir, "DNS:127.0.0.1"), "openssl isn't installed");
            let own =
                conf.lines().filter(|l| !l.contains("lua_ssl_trusted_certificate")).collect::<Vec<_>>().join("\n");
            own.replace("http {\n", "http {\nlua_ssl_trusted_certificate cert.pem;\n")
        });
        let Some(app) = app else { return };
        let Some(server) = mail::MailServer::start(mode, &app.dir) else { return };
        let get = |path: &str| app.send("GET", path, "");
        match mode {
            "early" => mail::refuses_early_answers(&server, get),
            _ => mail::logs_in(&server, address, get),
        }
    }
}
