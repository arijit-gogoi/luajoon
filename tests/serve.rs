//! Runs web apps with `luajoon serve`: the programs that `openresty.rs` runs in nginx, which
//! should do the same here.

#![cfg(all(unix, feature = "serve"))]

#[path = "admin/mod.rs"]
mod admin;
#[path = "mail/mod.rs"]
mod mail;

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct App {
    server: Child,
    port: u16,
    log: Arc<Mutex<String>>,
}

impl App {
    fn start(main: &str) -> App {
        App::start_with(main, |c| c)
    }

    fn start_with(main: &str, change: impl FnOnce(&mut Command) -> &mut Command) -> App {
        App::start_as("serve", main, change)
    }

    fn start_as(way: &str, main: &str, change: impl FnOnce(&mut Command) -> &mut Command) -> App {
        let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
        command.current_dir(env!("CARGO_MANIFEST_DIR")).args([way, main, "--listen", "0"]);
        App::watch(change(&mut command))
    }

    fn watch(command: &mut Command) -> App {
        let mut server = command.stderr(Stdio::piped()).spawn().expect("start the server");
        let mut lines = BufReader::new(server.stderr.take().expect("stderr"));
        let mut first = String::new();
        lines.read_line(&mut first).expect("a line");
        let port = first.split("http://").nth(1).and_then(|p| p.split(' ').next()?.rsplit(':').next()?.parse().ok());
        let port = port.unwrap_or_else(|| panic!("it didn't start: {first}"));
        let log = Arc::new(Mutex::new(String::new()));
        let kept = log.clone();
        std::thread::spawn(move || {
            for line in lines.lines().map_while(Result::ok) {
                *kept.lock().expect("the log") += &(line + "\n");
            }
        });
        App { server, port, log }
    }

    fn log(&self) -> String {
        self.log.lock().expect("the log").clone()
    }

    fn open(&self) -> TcpStream {
        TcpStream::connect(("127.0.0.1", self.port)).expect("connect")
    }

    fn connect(&self, method: &str, path: &str, body: &str) -> TcpStream {
        let mut s = self.open();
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
        read_all(self.connect(method, path, body))
    }

    /// The same for a request written by hand.
    fn raw(&self, request: &str) -> String {
        let mut s = self.open();
        s.write_all(request.as_bytes()).expect("send");
        read_all(s)
    }

    #[track_caller]
    fn expect(&self, method: &str, path: &str, body: &str, status: u16, wanted: &str) -> String {
        let answer = self.send(method, path, body);
        let good = answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.contains(wanted);
        assert!(good, "{method} {path}: {answer}\n{}", self.log());
        answer
    }

    /// Wait until the log has a text.
    #[track_caller]
    fn wait_for(&self, text: &str) {
        let begin = Instant::now();
        while !self.log().contains(text) {
            assert!(begin.elapsed() < Duration::from_secs(15), "no `{text}` in: {}", self.log());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Ask it to stop, and give the status it ends with.
    fn stop(&mut self) -> Option<i32> {
        let killed = Command::new("kill").arg(self.server.id().to_string()).status().expect("kill");
        assert!(killed.success());
        self.server.wait().expect("an end").code()
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

fn read_all(mut s: TcpStream) -> String {
    let mut out = Vec::new();
    s.set_read_timeout(Some(Duration::from_secs(20))).expect("a timeout");
    s.read_to_end(&mut out).expect("a response");
    String::from_utf8_lossy(&out).into_owned()
}

/// An empty directory for a test.
fn directory(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("serve-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create directory");
    dir
}

const MAIN: &str = "tests/openresty/main.joon";
const CLIENTS: &str = "tests/openresty/clients.joon";

/// One file with the app and its server, made without Rust.
#[test]
fn serves_from_a_program() {
    let dir = directory("program");
    let mut build = Command::new(env!("CARGO_BIN_EXE_luajoon"));
    build.current_dir(env!("CARGO_MANIFEST_DIR")).args(["build", "--program", MAIN, "-o"]).arg(&dir);
    let out = build.output().expect("run luajoon");
    assert!(out.status.success(), "{out:?}");
    let mut app = App::watch(Command::new(dir.join("main")).current_dir(&dir).args(["--listen", "0"]));
    app.expect("GET", "/hello", "", 200, "\r\n\r\nhello");
    app.expect("GET", "/hello", "", 200, "\r\n\r\nhello");
    assert_eq!(app.stop(), Some(0), "{}", app.log());
    let out = Command::new(dir.join("main")).arg("--nope").output().expect("run it");
    assert!(String::from_utf8_lossy(&out.stderr).contains("--shared-memory <MB>"), "{out:?}");
}

#[test]
fn serves_requests() {
    let app = App::start(MAIN);
    let answer = app.expect("GET", "/hello", "", 200, "\r\n\r\nhello");
    assert!(answer.contains("Content-Type: text/plain; charset=utf-8\r\n"), "{answer}");
    assert!(answer.to_lowercase().contains("\r\ncontent-length: 5\r\n"), "{answer}");
    assert!(answer.to_lowercase().contains("\r\ndate: "), "{answer}");
    app.expect(
        "PUT",
        "/echo/a%20b?x=1&x=2&flag&y=%C3%A9",
        "12345",
        200,
        r#"{"method":"PUT","path":"/echo/a b","query":{"flag":"","x":"1","y":"é"},"x-test":"yes","size":5}"#,
    );
    app.expect("GET", "/echo/a%20b", "", 200, r#""query":{}"#);
    app.expect("POST", "/echo/a%20b", &"x".repeat(200_000), 200, "\"size\":200000");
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
    let head = app.expect("HEAD", "/hello", "", 200, "");
    assert!(head.to_lowercase().contains("\r\ncontent-length: 5\r\n") && head.ends_with("\r\n\r\n"), "{head}");
    // One connection for several requests.
    let two = "GET /hello HTTP/1.1\r\nHost: x\r\n\r\nGET /tags/7 HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n";
    let answers = app.raw(two);
    assert!(answers.contains("\r\n\r\nhelloHTTP/1.1 200") && answers.ends_with("\r\n\r\n7"), "{answers}");
}

#[test]
fn refuses_broken_requests() {
    let app = App::start(MAIN);
    app.expect("GET", "/a%00b", "", 400, "The address is broken.");
    app.expect("GET", "/a/../../hello", "", 400, "");
    app.expect("GET", "/tags/../hello", "", 200, "\r\n\r\nhello");
    app.expect("POST", "/hello", &"x".repeat(1024 * 1024 + 1), 413, "That is too large.");
    let chunked = format!(
        "POST /hello HTTP/1.1\r\nHost: x\r\nConnection: close\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{}\r\n0\r\n\r\n",
        1024 * 1024 + 1,
        "x".repeat(1024 * 1024 + 1)
    );
    assert!(app.raw(&chunked).starts_with("HTTP/1.1 413 "));
    for (request, status) in [
        ("GET /a%zz HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n", 400),
        ("GET /hello HTTP/1.1\r\nConnection: close\r\n\r\n", 400),
        ("GET /hello HTTP/1.1\r\nHost: a/b\r\nConnection: close\r\n\r\n", 400),
        ("GET /hello HTTP/1.1\r\nHost: a\r\nHost: b\r\nConnection: close\r\n\r\n", 400),
        ("TRACE /hello HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n", 405),
        ("CONNECT x:80 HTTP/1.1\r\nHost: x:80\r\n\r\n", 405),
        (
            "POST /hello HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: gzip, chunked\r\nConnection: close\r\n\r\n0\r\n\r\n",
            501,
        ),
    ] {
        let answer = app.raw(request);
        assert!(answer.starts_with(&format!("HTTP/1.1 {status} ")), "{request}\n{answer}");
    }
    for request in [
        "nonsense\r\n\r\n",
        "GET /hello HTTP/1.1\r\nHost: x\r\nBroken header\r\n\r\n",
        "POST /hello HTTP/1.1\r\nHost: x\r\nContent-Length: 1\r\nContent-Length: 2\r\nConnection: close\r\n\r\nab",
        "POST /hello HTTP/1.1\r\nHost: x\r\nContent-Length: x\r\nConnection: close\r\n\r\nab",
        "POST /hello HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nzz\r\n",
    ] {
        let answer = app.raw(request);
        assert!(answer.starts_with("HTTP/1.1 400 "), "{request}\n{answer}");
    }
    let large = format!("GET /hello HTTP/1.1\r\nHost: x\r\nX: {}\r\n\r\n", "x".repeat(40_000));
    assert!(app.raw(&large).starts_with("HTTP/1.1 431 "));
    app.expect("GET", "/hello", "", 200, "hello");
}

#[test]
fn waits_without_holding_up_others() {
    let app = App::start(MAIN);
    let begin = Instant::now();
    app.expect("GET", "/together", "", 200, "\r\n\r\n1 2 3");
    let took = begin.elapsed().as_millis();
    assert!((200..400).contains(&took), "took {took} ms");
    let begin = Instant::now();
    app.expect("GET", "/late", "", 504, "late");
    assert!(begin.elapsed().as_millis() < 1000);
    app.expect("GET", "/direct", "", 200, "\r\n\r\n7");
    app.expect("GET", "/busy", "", 200, "\r\n\r\n6000");
    // One Lua answers many requests that wait at the same time.
    let begin = Instant::now();
    std::thread::scope(|s| {
        for _ in 0..100 {
            s.spawn(|| app.expect("GET", "/together", "", 200, "1 2 3"));
        }
    });
    let took = begin.elapsed().as_millis();
    assert!(took < 1000, "took {took} ms");
}

#[test]
fn survives_bugs_and_clients_that_leave() {
    let app = App::start(MAIN);
    app.expect("GET", "/broken", "", 500, "Something went wrong.");
    app.expect("GET", "/broken-inside", "", 500, "");
    app.wait_for("a bug");
    app.wait_for("a hidden bug");
    let client = app.connect("GET", "/abandoned", "");
    std::thread::sleep(Duration::from_millis(100));
    drop(client);
    app.wait_for("cleaned up");
    app.expect("GET", "/hello", "", 200, "hello");
}

#[test]
fn streams_responses() {
    let app = App::start(MAIN);
    let mut client = app.connect("GET", "/numbers", "");
    let begin = Instant::now();
    let (mut text, mut buffer) = (String::new(), [0; 4096]);
    while !text.contains("1\n") {
        let n = client.read(&mut buffer).expect("a part");
        assert!(n > 0, "{text}");
        text.push_str(&String::from_utf8_lossy(&buffer[..n]));
    }
    assert!(begin.elapsed().as_millis() < 200 && !text.contains("2\n"), "{text}");
    text += &read_all(client);
    assert!(text.to_lowercase().contains("transfer-encoding: chunked\r\n") && text.contains("\r\n3\n"), "{text}");
    assert!(text.ends_with("\r\n0\r\n\r\n"), "{text}");
    let head = app.expect("HEAD", "/numbers", "", 200, "X-Accel-Buffering: no\r\n");
    assert!(head.ends_with("\r\n\r\n"), "{head}");
    app.expect("GET", "/datastar.js", "", 200, "// Datastar v1.0.5\n");

    // A client that reads slowly holds up what sends, and nothing else.
    let mut slow = app.connect("GET", "/large", "");
    app.wait_for("counted to the end");
    app.expect("GET", "/hello", "", 200, "hello");
    assert!(!app.log().contains("sent everything"));
    let mut all = Vec::new();
    slow.read_to_end(&mut all).expect("everything");
    assert_eq!(all.iter().filter(|b| **b == b'~').count(), 20_000_000);
    app.wait_for("sent everything");

    // The connection closes without the last chunk, so nobody takes it for the whole.
    let broken = app.send("GET", "/breaks", "");
    assert!(broken.contains("some") && !broken.contains("0\r\n\r\n"), "{broken}");
    app.wait_for("a bug in a stream");
    app.expect("GET", "/hello", "", 200, "hello");
}

#[test]
fn runs_other_programs() {
    let app = App::start("tests/process/serve.joon");
    app.expect("GET", "/upper/hello", "", 200, "HELLO");
    // Other requests are answered while a program runs.
    let begin = Instant::now();
    let many: Vec<_> = (0..8).map(|_| app.connect("GET", "/many", "")).collect();
    app.expect("GET", "/upper/quick", "", 200, "QUICK");
    assert!(many.into_iter().map(read_all).all(|page| page.ends_with("ab")));
    assert!(begin.elapsed() < Duration::from_secs(2), "{:?}", begin.elapsed());
    // A visitor who leaves stops it.
    let client = app.connect("GET", "/long", "");
    app.wait_for("began");
    drop(client);
    app.wait_for("stopped");
    app.expect("GET", "/upper/hello", "", 200, "HELLO");
}

#[test]
fn stops_streams_when_clients_leave() {
    let app = App::start(MAIN);
    for (path, ended) in [("/live", "live ended"), ("/chatty", "chatty ended")] {
        let mut client = app.connect("GET", path, "");
        assert!(client.read(&mut [0; 4096]).expect("a part") > 0);
        drop(client);
        app.wait_for(ended);
    }
    assert!(!app.log().contains("luajoon:"), "{}", app.log());
}

/// Requests that are under way can end, and streams clean up.
#[test]
fn stops_when_asked() {
    let mut app = App::start(MAIN);
    let mut live = app.connect("GET", "/live", "");
    assert!(live.read(&mut [0; 4096]).expect("a part") > 0);
    let slow = app.connect("GET", "/together", "");
    std::thread::sleep(Duration::from_millis(50));
    let begin = Instant::now();
    assert_eq!(app.stop(), Some(0));
    assert!(begin.elapsed() < Duration::from_secs(5));
    assert!(read_all(slow).ends_with("\r\n\r\n1 2 3"));
    app.wait_for("live ended");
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
    let (app, other) = (App::start(CLIENTS), App::start(MAIN));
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
    app.expect("GET", "/get?url=http://127.0.0.1:1/", "", 502, "can't connect to 127.0.0.1:1: connection refused");
    app.expect("GET", "/get?url=http://x/&header=a%0d%0ab:c", "", 502, "`X-Test` has a line break");

    let silent = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = silent.local_addr().expect("an address").port();
    app.expect("GET", &format!("/late?url=http://127.0.0.1:{port}/"), "", 504, "late");
}

#[test]
fn reads_unusual_answers() {
    let app = App::start(CLIENTS);
    let ask = |path: &str, answers: Vec<&'static str>, status: u16, wanted: &str| {
        let (port, server) = canned(answers);
        app.expect("GET", &format!("{path}url=http://127.0.0.1:{port}"), "", status, wanted);
        server.join().expect("a server")
    };
    let chunks =
        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\nA\r\n, world!!!\r\n0\r\nT: 1\r\n\r\n";
    ask("/get?", vec![chunks], 200, "\r\n\r\nhello, world!!!");
    ask("/get?", vec!["HTTP/1.0 200 OK\r\n\r\nuntil the end"], 200, "\r\n\r\nuntil the end");
    ask("/get?", vec!["HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort"], 502, "closed");
    ask("/get?limit=7&", vec![chunks], 200, "\r\n\r\nhello, ");
    ask("/get?limit=3&", vec!["HTTP/1.0 200 OK\r\n\r\nuntil the end"], 200, "\r\n\r\nunt");
    ask("/get?limit=99&", vec!["HTTP/1.0 200 OK\r\n\r\nuntil the end"], 200, "\r\n\r\nuntil the end");
    ask("/get?", vec!["SSH-2.0\r\n"], 502, "isn't HTTP");
    ask("/get?", vec![""], 502, "closed");
    // The server closes an idle connection, so the second request needs a new one.
    let one = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n1";
    let two = "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n2";
    ask("/twice?", vec![one, two], 200, "\r\n\r\n2");
}

#[test]
fn checks_certificates() {
    let dir = directory("tls");
    for name in ["127.0.0.1", "other.example"] {
        let alt = if name.starts_with('1') { format!("IP:{name}") } else { format!("DNS:{name}") };
        let made = Command::new("openssl")
            .args(["req", "-x509", "-newkey", "rsa:2048", "-nodes", "-subj", "/CN=x"])
            // Otherwise it is one that makes others, which no server may have.
            .args(["-addext", "basicConstraints=critical,CA:FALSE", "-addext"])
            .args([&format!("subjectAltName={alt}"), "-keyout", &format!("{name}.key"), "-out", &format!("{name}.pem")])
            .current_dir(&dir)
            .stderr(Stdio::null())
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipped: openssl isn't installed");
            return;
        }
    }
    let ask = |name: &str, trusted: &str, status: u16, wanted: &str| {
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
        let mut other = Command::new("openssl")
            .args(["s_server", "-www", "-accept", &port.to_string()])
            .args(["-cert", &format!("{name}.pem"), "-key", &format!("{name}.key")])
            .current_dir(&dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start openssl");
        let begin = Instant::now();
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(begin.elapsed() < Duration::from_secs(5), "openssl didn't start");
            std::thread::sleep(Duration::from_millis(10));
        }
        let app = App::start_with(CLIENTS, |c| {
            c.env("SSL_CERT_FILE", dir.join(format!("{trusted}.pem"))).env_remove("SSL_CERT_DIR")
        });
        let answer = app.send("GET", &format!("/get?url=https://127.0.0.1:{port}/"), "");
        let _ = other.kill();
        let _ = other.wait();
        assert!(answer.starts_with(&format!("HTTP/1.1 {status} ")) && answer.contains(wanted), "{name}: {answer}");
    };
    ask("127.0.0.1", "127.0.0.1", 200, "s_server");
    ask("127.0.0.1", "other.example", 502, "no secure connection to 127.0.0.1");
    ask("other.example", "other.example", 502, "no secure connection to 127.0.0.1");
}

#[test]
fn talks_to_redis() {
    let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
    let server = Command::new("redis-server")
        .args(["--port", &port.to_string(), "--bind", "127.0.0.1", "--save", "", "--requirepass", "secret"])
        .stdout(Stdio::null())
        .spawn();
    let Ok(mut server) = server else {
        eprintln!("skipped: redis-server isn't installed");
        return;
    };
    let begin = Instant::now();
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(begin.elapsed() < Duration::from_secs(10), "redis-server didn't start");
        std::thread::sleep(Duration::from_millis(20));
    }
    let app = App::start(CLIENTS);
    let all = app.send("GET", &format!("/redis?port={port}&password=secret"), "");
    let refused = app.send("GET", &format!("/redis?port={port}&password=no"), "");
    // Connections are kept between requests.
    let count = || {
        let answer = app.send("GET", &format!("/connections?port={port}&password=secret"), "");
        answer.lines().find_map(|l| l.strip_prefix("total_connections_received:")).map(|n| n.trim().to_string())
    };
    let counts = [count(), count(), count()];
    let _ = server.kill();
    let _ = server.wait();
    assert!(all.starts_with("HTTP/1.1 200 ") && all.contains(r#"["null","16","1","42","40","true","false""#), "{all}");
    assert!(refused.starts_with("HTTP/1.1 503 ") && refused.contains("WRONGPASS"), "{refused}");
    assert!(counts[0].is_some() && counts[0] == counts[1] && counts[1] == counts[2], "{counts:?}");
}

#[test]
fn shares_memory() {
    let app = App::start_with("tests/openresty/shared.joon", |c| c.args(["--shared-memory", "1", "--threads", "4"]));
    app.expect("GET", "/basics", "", 200, "nil a true false a 5 7 2 1 2 nil nil late full\n");
    app.expect("GET", "/misuse", "", 500, "");
    app.wait_for("shared dictionary `test`: value is a list");
    let last = |answer: String| answer.lines().last().expect("a line").to_string();
    let answers: Vec<String> = std::thread::scope(|s| {
        let waiting: Vec<_> = (0..40).map(|_| s.spawn(|| last(app.expect("GET", "/receive", "", 200, "")))).collect();
        let begin = Instant::now();
        while !app.send("GET", "/waiting", "").ends_with("\r\n\r\n40") {
            assert!(begin.elapsed() < Duration::from_secs(10), "the requests didn't arrive");
            std::thread::sleep(Duration::from_millis(5));
        }
        for i in 0..40 {
            app.expect("GET", &format!("/push?value={i}"), "", 200, "");
        }
        waiting.into_iter().map(|w| w.join().expect("an answer")).collect()
    });
    let part = |at| answers.iter().filter_map(|a| a.split(' ').nth(at)).collect::<HashSet<_>>().len();
    assert_eq!(part(0), 40, "every value arrives once: {answers:?}");
    assert_eq!(part(1), 4, "not every Lua answered: {answers:?}");
    app.expect("GET", "/count", "", 200, "\r\n\r\n40");
}

/// Everyone who listens hears everything in order, whichever Lua they are with.
#[test]
fn tells_all_who_listen() {
    let app = App::start_with("tests/openresty/pubsub.joon", |c| c.args(["--threads", "4"]));
    let (workers, answers): (HashSet<_>, Vec<_>) = hear(&app).into_iter().unzip();
    assert_eq!(workers.len(), 4, "not every Lua has someone who listens");
    let wanted = (0..30).map(|i| format!("a{i}")).chain(["end".to_string()]).collect::<Vec<_>>();
    assert!(answers.iter().all(|a| *a == wanted), "{answers:?}");
}

/// Let 20 visitors listen, and give the Lua and the messages of each.
fn hear(app: &App) -> Vec<(String, Vec<String>)> {
    let listen = |key: &str| {
        // Without the lengths of the parts.
        let request = format!("GET /listen?key={key} HTTP/1.0\r\nHost: x\r\n\r\n");
        let mut s = app.open();
        s.set_read_timeout(Some(Duration::from_secs(20))).expect("a timeout");
        s.write_all(request.as_bytes()).expect("send");
        let mut lines = BufReader::new(s).lines().map(|l| l.expect("a line"));
        let ready = lines.find_map(|l| Some(l.strip_prefix("ready ")?.to_string()));
        (ready.expect("someone who listens"), lines)
    };
    let all: Vec<_> = (0..20).map(|_| listen("a")).collect();
    // Who leaves, and who listens to something else.
    drop(listen("a"));
    let (_, mut other) = listen("b");
    for i in 0..30 {
        app.expect("GET", &format!("/say?key=a&word=a{i}"), "", 200, "said");
    }
    for key in ["a", "b"] {
        app.expect("GET", &format!("/say?key={key}&word=end"), "", 200, "said");
    }
    assert_eq!(other.next().as_deref(), Some("end"));
    all.into_iter().map(|(worker, lines)| (worker, lines.collect())).collect()
}

/// The part of a server that shows metrics, and what it says at `path`.
fn metrics(app: &App, path: &str, headers: &str) -> String {
    app.wait_for("Metrics are on http://127.0.0.1:");
    let log = app.log();
    let port = log.split("Metrics are on http://127.0.0.1:").nth(1).and_then(|p| p.lines().next()?.parse().ok());
    let port: u16 = port.expect("a port");
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    let host = if headers.contains("Host:") { "" } else { "Host: localhost\r\n" };
    write!(s, "GET {path} HTTP/1.1\r\n{host}Connection: close\r\n{headers}\r\n").expect("send");
    read_all(s)
}

#[test]
fn counts_over_all_luas() {
    let app = App::start_with("tests/openresty/metrics.joon", |c| c.args(["--threads", "4", "--metrics", "0"]));
    let workers: Mutex<HashSet<String>> = Mutex::default();
    std::thread::scope(|s| {
        for _ in 0..8 {
            s.spawn(|| {
                for _ in 0..50 {
                    let answer = app.expect("GET", "/order/tea", "", 200, "Lua ");
                    workers.lock().expect("a set").insert(answer);
                }
            });
        }
    });
    assert!(workers.lock().expect("a set").len() > 1, "only one Lua has answered");
    app.expect("GET", "/slow", "", 200, "packed");
    app.expect("GET", "/crash", "", 500, "");
    app.expect("GET", "/nowhere", "", 404, "");
    app.expect("GET", "/items/7", "", 200, "item 7");
    app.expect("GET", "/items/1.5", "", 404, "");
    app.expect("GET", "/a%00b", "", 400, "");
    app.expect("QUERY", "/order/tea", "", 400, "");
    app.send("GET", "/breaks", "");
    let mut open = app.connect("GET", "/open", "");
    assert!(open.read(&mut [0; 4096]).expect("a part") > 0);
    let gone = app.connect("GET", "/wait", "");
    std::thread::sleep(Duration::from_millis(100));
    drop(gone);

    let wanted = [
        "# HELP orders_total Orders, by \"kind\".\n# TYPE orders_total counter\norders_total{kind=\"tea\"} 400\n",
        "packing_seconds_bucket{le=\"0.05\"} 0\n",
        "packing_seconds_count 1\n",
        "luajoon_requests_total{method=\"GET\",route=\"/order/:kind\",status=\"200\"} 400\n",
        "luajoon_requests_total{method=\"GET\",route=\"/crash\",status=\"500\"} 1\n",
        "luajoon_requests_total{method=\"GET\",route=\"none\",status=\"404\"} 2\n",
        "luajoon_requests_total{method=\"GET\",route=\"/items/:id(integer)\",status=\"200\"} 1\n",
        "luajoon_requests_total{method=\"GET\",route=\"none\",status=\"400\"} 1\n",
        "luajoon_requests_total{method=\"QUERY\",route=\"none\",status=\"400\"} 1\n",
        "luajoon_requests_total{method=\"GET\",route=\"/wait\",status=\"left\"} 1\n",
        "luajoon_requests_total{method=\"GET\",route=\"/open\",status=\"200\"} 1\n",
        "luajoon_answers_broken_total{method=\"GET\",route=\"/breaks\"} 1\n",
        "luajoon_request_seconds_bucket{method=\"GET\",route=\"/slow\",le=\"0.05\"} 0\n",
        "luajoon_request_seconds_count{method=\"GET\",route=\"/slow\"} 1\n",
        "luajoon_requests_open 1\n",
    ];
    // The server hears a moment later that a visitor has left.
    let begin = Instant::now();
    let mut text = metrics(&app, "/metrics", "");
    while !wanted.iter().all(|line| text.contains(line)) && begin.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
        text = metrics(&app, "/metrics", "");
    }
    for line in wanted {
        assert!(text.contains(line), "no {line} in {text}");
    }
    // The page that asks is open itself.
    app.expect("GET", "/report", "", 200, "luajoon_requests_open 2\n");
    let page = metrics(&app, "/", "");
    assert!(page.contains("<td>GET /crash</td><td>1</td><td class=\"bad\">1</td>"), "{page}");
    assert!(page.contains("<td>kind=&quot;tea&quot;</td><td>400</td>"), "{page}");
}

#[test]
fn hides_metrics_from_visitors() {
    let app = App::start_with("tests/openresty/metrics.joon", |c| c.args(["--metrics", "0"]));
    app.expect("GET", "/metrics", "", 404, "");
    app.expect("GET", "/_luajoon/metrics", "", 404, "");
    assert!(metrics(&app, "/metrics", "").starts_with("HTTP/1.1 200 "));
    for headers in ["X-Forwarded-For: 203.0.113.5\r\n", "Host: evil.example\r\n"] {
        assert!(metrics(&app, "/metrics", headers).starts_with("HTTP/1.1 403 "), "{headers}");
    }
    let app = App::start("tests/openresty/metrics.joon");
    app.expect("GET", "/crash", "", 500, "");
    assert!(!app.log().contains("Metrics"), "{}", app.log());
}

const LIMITS: &str = "tests/openresty/limits.joon";

#[test]
fn limits_what_all_do() {
    let app = App::start_with(LIMITS, |c| c.args(["--threads", "4"]));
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
fn takes_places_from_a_stuck_lua() {
    let app = App::start_with(LIMITS, |c| c.args(["--threads", "2"]));
    let _stuck = app.connect("GET", "/spin", "");
    std::thread::sleep(Duration::from_millis(300));
    app.expect("GET", "/try", "", 503, "busy");
    let begin = Instant::now();
    while !app.send("GET", "/try", "").contains("free") {
        assert!(begin.elapsed() < Duration::from_secs(15), "the place is gone: {}", app.log());
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[path = "sites/mod.rs"]
mod sites;

#[test]
fn refuses_other_websites() {
    const SITES: &str = "tests/openresty/sites.joon";
    let app = App::start_with(SITES, |c| c.args(["--threads", "1"]));
    sites::refuses(app.port);
    sites::secures(app.port, "127.0.0.1", true);
    sites::logged(&app.log());
}

#[path = "prefetch/mod.rs"]
mod prefetch;

const PREFETCH: &str = "tests/openresty/prefetch.joon";

#[test]
fn guards_what_is_loaded_early() {
    let app = App::start_with(PREFETCH, |c| c.args(["--proxy", "127.0.0.1", "--requests", "40", "--metrics", "0"]));
    prefetch::guards(app.port);
    let ask = |visitor: &str, early: bool| {
        let purpose = if early { "Sec-Purpose: prefetch\r\n" } else { "" };
        let from = format!("X-Forwarded-For: {visitor}\r\n{purpose}Connection: close\r\n\r\n");
        app.raw(&format!("GET /posts/tea HTTP/1.1\r\nHost: x\r\n{from}"))
    };
    let good = |visitor: &str, early: bool| ask(visitor, early).starts_with("HTTP/1.1 200");
    // A tenth of the limit is for pages that nobody has asked for yet.
    assert_eq!((0..20).filter(|_| good("1.2.3.4", true)).count(), 4);
    // So a click still works, and those that were refused don't count.
    assert_eq!((0..50).filter(|_| good("1.2.3.4", false)).count(), 36);
    assert!(good("5.6.7.8", true));
}

/// A request that another server passes on for a visitor.
fn passed_on(path: &str, visitor: &str) -> String {
    format!("GET {path} HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: {visitor}\r\nConnection: close\r\n\r\n")
}

#[test]
fn limits_each_visitor() {
    let app = App::start_with(LIMITS, |c| {
        c.args(["--proxy", "127.0.0.1,10.0.0.0/8", "--requests", "5", "--connections", "2"])
    });
    let ask = |visitor: &str| app.raw(&passed_on("/who", visitor));
    assert!(ask("9.9.9.9, 1.2.3.4, 10.0.0.1").contains("\r\n\r\n1.2.3.4 1.2.3.4"), "{}", app.log());
    for i in 0..4 {
        // What the visitor makes up changes nothing.
        assert!(ask(&format!("9.9.9.{i}, 1.2.3.4")).starts_with("HTTP/1.1 200"));
    }
    let refused = ask("1.2.3.4").to_lowercase();
    assert!(refused.starts_with("http/1.1 429") && refused.contains("\r\nretry-after: 1"), "{refused}");
    app.wait_for("1.2.3.4 sends too many requests (see `--requests`)");
    // One network counts as one visitor.
    for i in 0..5 {
        assert!(ask(&format!("2001:db8::{i}")).contains("2001:db8:0:0::/64"));
    }
    assert!(ask("2001:db8::9").starts_with("HTTP/1.1 429"));
    // What comes from this computer isn't limited.
    for _ in 0..10 {
        app.expect("GET", "/who", "", 200, "127.0.0.1");
    }
    let open = || {
        let mut s = app.open();
        s.write_all(passed_on("/hold", "5.6.7.8").as_bytes()).expect("send");
        s
    };
    let held = [open(), open()];
    std::thread::sleep(Duration::from_millis(200));
    assert!(ask("5.6.7.8").starts_with("HTTP/1.1 429"));
    drop(held);
    std::thread::sleep(Duration::from_millis(200));
    assert!(ask("5.6.7.8").starts_with("HTTP/1.1 200"));
}

/// An address of this computer that isn't a local one, if it has a network.
fn own_address() -> Option<std::net::IpAddr> {
    let socket = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // This sends nothing.
    socket.connect("192.0.2.1:9").ok()?;
    socket.local_addr().ok().map(|a| a.ip()).filter(|a| !a.is_loopback())
}

#[test]
fn limits_the_connections_of_an_address() {
    let Some(address) = own_address() else { return };
    let app = App::start_with(LIMITS, |c| c.args(["--listen", "0.0.0.0:0", "--connections", "3", "--requests", "4"]));
    let open = || TcpStream::connect((address, app.port)).expect("connect");
    let ask = |mut s: TcpStream| {
        // Made up, since nothing says that this comes through another server.
        let _ = s.write_all(passed_on("/who", "1.2.3.4").as_bytes());
        let mut out = String::new();
        let _ = s.read_to_string(&mut out);
        out
    };
    let held = [open(), open(), open()];
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(ask(open()), "");
    app.wait_for("has too many connections (see `--connections`)");
    app.expect("GET", "/who", "", 200, "127.0.0.1");
    drop(held);
    std::thread::sleep(Duration::from_millis(200));
    for _ in 0..4 {
        assert!(ask(open()).contains(&format!("\r\n\r\n{address} ")), "{}", app.log());
    }
    assert!(ask(open()).starts_with("HTTP/1.1 429"));
}

#[test]
fn slows_down_guessing_passwords() {
    let file = directory("bookmarks").join("bookmarks.db");
    let app = App::start_with("examples/bookmarks/main.joon", |c| c.env("BOOKMARKS_DB", file));
    let guess = || app.send("POST", "/login", "name=ari&password=wrong+horse");
    let answers: Vec<String> = (0..11).map(|_| guess()).collect();
    assert!(answers[..10].iter().all(|a| a.starts_with("HTTP/1.1 401")), "{answers:?}");
    let last = &answers[10];
    assert!(last.starts_with("HTTP/1.1 429") && last.contains("Too many tries. Wait "), "{last}");
}

#[test]
fn says_that_another_server_is_in_front() {
    let app = App::start(LIMITS);
    assert!(app.raw(&passed_on("/who", "1.2.3.4")).contains("127.0.0.1 127.0.0.1"));
    app.wait_for("start with `--proxy 127.0.0.1`");
}

#[test]
fn keeps_what_modules_hold() {
    let app = App::start_with("tests/openresty/kept.joon", |c| c.args(["--threads", "1"]));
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
    let app = App::start_with("tests/openresty/load.joon", |c| c.args(["--threads", "1"]));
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

#[test]
fn shares_a_sqlite_file() {
    let (app, dir) = (App::start(CLIENTS), directory("sqlite"));
    let path = format!("/count?file={}", dir.join("counts.db").display());
    app.expect("GET", &path, "", 200, "\r\n\r\n1");
    std::thread::scope(|s| {
        for _ in 0..20 {
            s.spawn(|| app.expect("GET", &path, "", 200, ""));
        }
    });
    app.expect("GET", &path, "", 200, "\r\n\r\n22");
    let visit = format!("/visit?file={}", dir.join("visits.db").display());
    std::thread::scope(|s| {
        for _ in 0..20 {
            s.spawn(|| app.expect("GET", &visit, "", 200, " true"));
        }
    });
    app.expect("GET", &visit, "", 200, "\r\n\r\n21 true");
    app.expect("GET", "/count?file=/none/x.db", "", 500, "can't open /none/x.db: unable to open database file");
}

#[test]
fn runs_slow_queries_on_threads() {
    // A read begins in the only Lua, and has to leave it.
    let app = App::start_with(CLIENTS, |c| c.args(["--threads", "1"]));
    let file = directory("slow").join("slow.db").display().to_string();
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

/// Requests that compute don't hold up each other, or the ones that come later.
#[test]
fn opens_the_admin_page() {
    let app = App::start_with("tests/openresty/admin.joon", |c| c.args(["--threads", "3"]));
    admin::logs_in(app.port, &directory("admin").join("blog.db").display().to_string());
}

#[test]
fn uses_several_cores() {
    let app = App::start_with("tests/openresty/cores.joon", |c| c.args(["--threads", "3"]));
    let last = |answer: String| answer.lines().last().expect("a line").to_string();
    std::thread::scope(|s| {
        let slow: Vec<_> = (0..2).map(|_| s.spawn(|| last(app.expect("GET", "/spin/1000", "", 200, "")))).collect();
        std::thread::sleep(Duration::from_millis(100));
        let quick: HashSet<_> = (0..20).map(|_| last(app.expect("GET", "/who", "", 200, ""))).collect();
        assert!(slow.iter().all(|t| !t.is_finished()), "a quick request waited for a slow one");
        let slow: HashSet<_> = slow.into_iter().map(|t| t.join().expect("an answer")).collect();
        assert_eq!((slow.len(), quick.len()), (2, 1));
        assert!(slow.is_disjoint(&quick));
    });
    // Each has a share of the requests that are open at the same time.
    let app = App::start_with(MAIN, |c| c.args(["--threads", "4"]));
    std::thread::scope(|s| {
        for _ in 0..100 {
            s.spawn(|| app.expect("GET", "/together", "", 200, "1 2 3"));
        }
    });
}

/// An endless loop costs only the request that has it, even with a single Lua.
#[test]
fn replaces_a_lua_that_is_stuck() {
    let mut app = App::start_with("tests/openresty/hard.joon", |c| c.args(["--threads", "1"]));
    app.expect("GET", "/", "", 200, "fine");
    let _forever = app.connect("GET", "/forever", "");
    std::thread::sleep(Duration::from_millis(200));
    // This one waits for the loop, until another Lua takes over.
    app.expect("GET", "/", "", 200, "fine");
    app.wait_for("luajoon: GET /forever has run for 5 seconds");
    // What is only slow still gets its answer, from the Lua that it began in.
    let slow = app.connect("GET", "/slow", "");
    app.wait_for("luajoon: GET /slow has run for 5 seconds");
    app.expect("GET", "/", "", 200, "fine");
    assert!(read_all(slow).ends_with("done"));
    let begin = Instant::now();
    assert_eq!(app.stop(), Some(0));
    assert!(begin.elapsed() < Duration::from_secs(10), "{:?}", begin.elapsed());
}

#[test]
fn limits_the_memory_of_a_lua() {
    let app = App::start_with("tests/openresty/hard.joon", |c| c.args(["--threads", "1", "--memory", "50"]));
    for _ in 0..3 {
        app.expect("GET", "/hoard", "", 500, "");
        app.expect("GET", "/", "", 200, "fine");
    }
    app.wait_for("not enough memory");
    app.wait_for("inside: GET /hoard");
}

/// Many people vote at once, twice each. Every one of them counts once.
#[test]
fn poll_counts_right() {
    let app = App::start_with("examples/poll/main.joon", |c| c.args(["--threads", "4"]));
    std::thread::scope(|s| {
        for voter in 0..60 {
            for option in [1, 2] {
                let app = &app;
                s.spawn(move || {
                    let vote = format!(
                        "POST /votes/{option} HTTP/1.1\r\nHost: x\r\nCookie: voter=v{voter}\r\n\
                         Content-Length: 0\r\nConnection: close\r\n\r\n"
                    );
                    assert!(app.raw(&vote).starts_with("HTTP/1.1 204 "));
                });
            }
        }
    });
    let page = app.expect("GET", "/", "", 200, "60 votes, 0 people looking now");
    assert_eq!(page.matches("class=\"poll__option\"").count(), 3, "{page}");
}

/// The program's own API, which the compiler works out. Needs no Redis.
#[test]
fn describes_its_api() {
    let app = App::start("examples/links/main.joon");
    app.expect("GET", "/openapi.json", "", 200, "\"openapi\":\"3.2.0\"");
}

/// Two visitors of the poll, of whom one watches while the other votes.
#[test]
fn poll_example() {
    let app = App::start("examples/poll/main.joon");
    let page = app.expect("GET", "/", "", 200, "What should we build next?");
    assert!(page.contains("Set-Cookie: voter="), "{page}");
    let mut live = BufReader::new(app.connect("GET", "/live", ""));
    let mut wait_for = |text: &str| {
        let mut line = String::new();
        while !line.contains(text) {
            line.clear();
            assert!(live.read_line(&mut line).expect("a line") > 0, "no `{text}`");
        }
    };
    wait_for("0 votes, 1 person looking now");
    let vote =
        "POST /votes/2 HTTP/1.1\r\nHost: x\r\nCookie: voter=ann\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
    assert!(app.raw(vote).starts_with("HTTP/1.1 204 "));
    wait_for("1 vote, 1 person looking now");
}

#[test]
fn says_what_is_wrong_with_the_command() {
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_luajoon")).arg("serve").args(args).output().expect("run");
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let poll = "examples/poll/main.joon";
    assert!(run(&[]).contains("there is no `src/main.joon` or `main.joon` here"));
    assert!(run(&[poll, "other.joon"]).starts_with("Usage:"));
    assert!(run(&["none.joon"]).contains("none.joon"));
    assert!(run(&["examples/poll/poll.joon"]).contains("has no `fn main()` or test to run"));
    assert!(run(&[poll, "--listen", "x y"]).contains("`x y` isn't an address to listen on"));
    assert!(run(&[poll, "--requests", "many"]).contains("`--requests` takes a number, or 0 for no limit, not `many`"));
    assert!(
        run(&[poll, "--proxy", "caddy"]).contains("takes addresses such as `127.0.0.1` or `10.0.0.0/8`, not `caddy`")
    );
    assert!(run(&[poll, "--shared-memory", "0"]).contains("takes a number of megabytes, not `0`"));
    assert!(run(&[poll, "--threads", "x"]).contains("takes a number from 1 to 1024, not `x`"));
    let taken = TcpListener::bind("127.0.0.1:0").expect("a free port");
    let port = taken.local_addr().expect("an address").port().to_string();
    assert!(run(&[poll, "--listen", &port]).contains(&format!("can't listen on 127.0.0.1:{port}: ")));
}

const JOBS: &str = "tests/openresty/jobs.joon";

/// Ask until the answer has a text.
#[track_caller]
fn await_answer(app: &App, path: &str, wanted: &str) {
    let begin = Instant::now();
    loop {
        let answer = app.send("GET", path, "");
        if answer.contains(wanted) {
            return;
        }
        assert!(begin.elapsed() < Duration::from_secs(15), "no `{wanted}` in: {answer}\n{}", app.log());
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn runs_background_work_once() {
    let db = directory("background").join("jobs.db");
    let begin = Instant::now();
    let app = App::start_with(JOBS, |c| c.args(["--threads", "4"]).env("JOBS_DB", &db));
    for _ in 0..8 {
        app.expect("GET", "/tick", "", 200, "n=");
    }
    app.expect("POST", "/", "mail", 200, "added");
    await_answer(&app, "/mail", "n=1 waiting=0");
    // Four Luas, but one of each regular job. A slow disk can delay them, so this goes by how
    // long it really took.
    let ticks = loop {
        let answer = app.send("GET", "/tick", "");
        let ticks = answer.split("n=").nth(1).and_then(|t| t.split(' ').next()?.parse::<u128>().ok());
        if let Some(ticks @ 3..) = ticks {
            break ticks;
        }
        assert!(begin.elapsed() < Duration::from_secs(20), "{answer}\n{}", app.log());
        std::thread::sleep(Duration::from_millis(50));
    };
    let most = begin.elapsed().as_millis() / 600 + 1;
    assert!(ticks <= most, "{ticks} instead of {most} at most");
    assert_eq!(app.log().matches("background ").count(), 1, "{}", app.log());
}

#[test]
fn starts_background_work_again_after_a_crash() {
    let db = directory("crash").join("jobs.db");
    let app = App::start_with(JOBS, |c| c.env("JOBS_DB", &db).env("CRASH", "1"));
    app.expect("POST", "/", "mail", 200, "added");
    app.wait_for("the background work stopped: ");
    app.wait_for("background 2");
    await_answer(&app, "/mail", "n=1");
}

#[test]
fn jobs_outlast_the_server() {
    let db = directory("outlast").join("jobs.db");
    let start = || App::start_with(JOBS, |c| c.env("JOBS_DB", &db));
    let mut app = start();
    app.expect("POST", "/?ms=2500", "slow", 200, "added");
    await_answer(&app, "/slow-began", "n=1");
    // Killed, so nothing can be noted. The job comes back after its lease.
    app.server.kill().expect("kill");
    app.server.wait().expect("an end");
    let mut app = start();
    app.expect("GET", "/slow", "", 200, "n=0");
    await_answer(&app, "/slow-began", "n=2");
    // Stopped, which gives the job back at once.
    let begin = Instant::now();
    assert_eq!(app.stop(), Some(0));
    let mut app = start();
    await_answer(&app, "/slow-began", "n=3");
    assert!(begin.elapsed() < Duration::from_millis(5500), "{:?}", begin.elapsed());
    // It takes longer than the lease, but nobody else takes it meanwhile.
    await_answer(&app, "/slow", "n=1");
    app.expect("GET", "/slow-began", "", 200, "n=3");
    assert_eq!(app.stop(), Some(0));
}

#[test]
fn servers_share_jobs() {
    let db = directory("share").join("jobs.db");
    let start = || App::start_with(JOBS, |c| c.env("JOBS_DB", &db));
    let (one, two) = (start(), start());
    for _ in 0..30 {
        one.expect("POST", "/?ms=100", "mail", 200, "added");
    }
    await_answer(&two, "/mail", "n=30");
    two.expect("GET", "/mail-began", "", 200, "n=30");
}

/// The lesson, which keeps where each learner is in a file. Two taps at once both count.
#[test]
fn goat_example() {
    let file = directory("goat").join("goat.db");
    let app = App::start_with("examples/goat/main.joon", |c| c.env("GOAT_DB", file));
    let send = |method: &str, path: &str| {
        app.raw(&format!(
            "{method} {path} HTTP/1.1\r\nHost: x\r\nCookie: learner=ann\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        ))
    };
    assert!(app.expect("GET", "/", "", 200, "Get the goat across").contains("Set-Cookie: learner="));
    std::thread::scope(|s| {
        for path in ["/planks/3", "/planks/6"] {
            s.spawn(move || assert!(send("POST", path).starts_with("HTTP/1.1 200 ")));
        }
    });
    let page = send("GET", "/");
    assert!(page.contains("Perfect fit") && page.contains("on your first try"), "{page}\n{}", app.log());
}

const MAIL: &str = "tests/openresty/mail.joon";

#[test]
fn sends_mail() {
    let Some(server) = mail::MailServer::start("plain", &directory("mail")) else { return };
    let app = App::start(MAIL);
    mail::sends(&server, |path| app.send("GET", path, ""));
}

#[test]
fn sends_mail_encrypted() {
    for (mode, address) in [("starttls", "smtp://"), ("tls", "smtps://")] {
        let dir = directory(&format!("mail-{mode}"));
        if !mail::certificate(&dir, "IP:127.0.0.1") {
            eprintln!("skipped: openssl isn't installed");
            return;
        }
        let Some(server) = mail::MailServer::start(mode, &dir) else { return };
        let app = App::start_with(MAIL, |c| c.env("SSL_CERT_FILE", dir.join("cert.pem")).env_remove("SSL_CERT_DIR"));
        mail::logs_in(&server, address, |path| app.send("GET", path, ""));
        let other = App::start(MAIL);
        let answer = other.send("GET", &format!("/send?url={address}ann:x@127.0.0.1:{}?tls=yes", server.port), "");
        assert!(answer.contains("no secure connection to 127.0.0.1"), "{answer}");
    }
}

#[test]
fn refuses_early_answers_of_mail_servers() {
    let dir = directory("mail-early");
    if !mail::certificate(&dir, "IP:127.0.0.1") {
        return;
    }
    let Some(server) = mail::MailServer::start("early", &dir) else { return };
    let app = App::start_with(MAIL, |c| c.env("SSL_CERT_FILE", dir.join("cert.pem")).env_remove("SSL_CERT_DIR"));
    mail::refuses_early_answers(&server, |path| app.send("GET", path, ""));
}

#[test]
fn shows_mails_in_the_browser() {
    let app = App::start(MAIL);
    app.expect("GET", "/send", "", 500, "");
    app.wait_for("there is no address for mail");
    app.expect("GET", "/_luajoon/mail", "", 404, "");

    let app = App::start_as("dev", MAIL, |c| c);
    app.expect("GET", "/_luajoon/mail", "", 200, "Nothing yet");
    app.expect("GET", "/_luajoon/mail/latest", "", 200, "\r\n\r\n0");
    app.expect("GET", "/send?subject=%3Cb%3E%22&text=a%3Cb&to=%3Ci%3E%20%3Cann@example.com%3E", "", 200, "sent");
    app.wait_for("sent a mail, which is at /_luajoon/mail/1");
    app.expect("GET", "/_luajoon/mail/latest", "", 200, "\r\n\r\n1");
    let page = app.expect("GET", "/_luajoon/mail", "", 200, "<h2>&lt;b&gt;&quot;</h2>");
    assert!(page.contains("<dt>Bcc</dt><dd>b@example.com, c@example.com</dd>") && page.contains("\na&lt;b"), "{page}");
    assert!(page.contains("&lt;i&gt; &lt;ann@example.com&gt;") && !page.contains("<i>"), "{page}");
    assert_eq!(page.matches("<script").count(), 1, "{page}");
    let mail = app.expect("GET", "/_luajoon/mail/1/html", "", 200, "<a href=\"https://notes.example/notes/1\">");
    let sandbox = mail.to_lowercase().contains("content-security-policy: sandbox ");
    assert!(sandbox && mail.contains("<!doctype html><base target=\"_top\"><html>"), "{mail}");
    app.expect("GET", "/_luajoon/mail/2", "", 404, "no such mail");
    app.expect("GET", "/_luajoon/mail/1/x", "", 404, "no such mail");
    app.expect("GET", "/_luajoon/mailx", "", 404, "");

    // Only the latest stay.
    for _ in 0..20 {
        app.expect("GET", "/many", "", 200, "sent sent sent sent sent");
    }
    app.expect("GET", "/_luajoon/mail/1", "", 404, "no such mail");
    app.expect("GET", "/_luajoon/mail/2", "", 200, "Hello");
    app.expect("GET", "/_luajoon/mail/101", "", 200, "aria-current");
}

const FILES: &str = "tests/files/main.joon";

/// A form with files: for each part what describes it, and its content.
fn form(parts: &[(&str, &str)]) -> String {
    let part =
        |(head, content): &(&str, &str)| format!("--x\r\nContent-Disposition: form-data; {head}\r\n\r\n{content}\r\n");
    parts.iter().map(part).collect::<String>() + "--x--\r\n"
}

/// Send all of a form before reading anything, as browsers do.
fn send_form(app: &App, path: &str, headers: &str, body: &str) -> String {
    app.raw(&format!(
        "POST {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: multipart/form-data; boundary=x\r\n\
         Content-Length: {}\r\n{headers}\r\n{body}",
        body.len()
    ))
}

#[test]
fn receives_files() {
    let dir = directory("files");
    let app = App::start(FILES);
    let add = format!("/add?url=file:{}", dir.display());
    let file = |name: &str| format!("/files/{name}?url=file:{}", dir.display());
    const TEST: &str = "X-Test: yes\r\n";
    let two = "x".repeat(2_000_000);
    let parts = [
        ("name=\"title\"", "Zoë"),
        ("name=\"a/b.txt\"; filename=\"../é.txt\"\r\nContent-Type: text/plain", two.as_str()),
        ("name=\"page.html\"; filename=\"p\"", "<script>"),
        ("name=\"none\"; filename=\"\"", ""),
    ];
    let answer = send_form(&app, &add, TEST, &form(&parts));
    assert!(answer.ends_with("\r\n\r\nZoë a/b.txt=../é.txt,text/plain,2000000 page.html=p,,8"), "{answer}");
    let answer = app.expect("GET", &file("a/b.txt"), "", 200, "Content-Type: text/plain; charset=utf-8\r\n");
    assert!(answer.ends_with(&two) && answer.contains("X-Content-Type-Options: nosniff\r\n"));
    let tag = answer.lines().find_map(|l| l.strip_prefix("ETag: ")).expect("a tag").trim().to_string();
    let again = app.raw(&format!(
        "GET {} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nIf-None-Match: {tag}\r\n\r\n",
        file("a/b.txt")
    ));
    assert!(again.starts_with("HTTP/1.1 304 ") && again.ends_with("\r\n\r\n"), "{again}");
    // What a visitor has sent never runs as a page of the site.
    app.expect("GET", &file("page.html"), "", 200, "Content-Disposition: attachment\r\n");
    assert_eq!(std::fs::read_dir(&dir).expect("the directory").count(), 2);
    for name in ["none", "a", "a/b.txt/c", "%2e%2e/files/page.html", ".hidden", "a%00b"] {
        let answer = app.send("GET", &file(name), "");
        assert!(answer.starts_with("HTTP/1.1 404 ") || answer.starts_with("HTTP/1.1 400 "), "{name}: {answer}");
    }
    app.expect("DELETE", &file("page.html"), "", 200, "deleted");
    app.expect("DELETE", &file("page.html"), "", 200, "deleted");
    app.expect("GET", &file("page.html"), "", 404, "not found");

    // Those who can't send files hear so, although nobody reads what they send.
    let large = form(&[("name=\"a\"; filename=\"a\"", &"x".repeat(20_000_000))]);
    let answer = send_form(&app, &add, "", &large);
    assert!(answer.starts_with("HTTP/1.1 403 ") && answer.ends_with("not you"), "{answer}");
    let answer = send_form(&app, &add, TEST, &large);
    assert!(answer.starts_with("HTTP/1.1 413 ") && answer.contains("this is too large"), "{answer}");
    let three = [("name=\"a\"; filename=\"a\"", "1"); 3];
    assert!(send_form(&app, &add, TEST, &form(&three)).contains("only 2 files can be sent at once"));
    assert!(send_form(&app, &add, TEST, "--x\r\n").starts_with("HTTP/1.1 400 "));
    app.expect("POST", &add, "title=a", 415, "enctype=\"multipart/form-data\"");
    let strange = "POST /add HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: multipart/form-data\r\n\r\n";
    assert!(app.raw(strange).starts_with("HTTP/1.1 400 "));

    // A bad name is a mistake in the program.
    let bad = form(&[("name=\"../x\"; filename=\"a\"", "1")]);
    assert!(send_form(&app, &add, TEST, &bad).starts_with("HTTP/1.1 500 "));
    app.wait_for("`../x` can't be the name of a file");
    app.expect("POST", "/add", "", 500, "");
    app.wait_for("there is no address for files");

    // Some leave in the middle.
    let mut client = app.open();
    let start = "POST /add?url=file:x HTTP/1.1\r\nHost: x\r\nX-Test: yes\r\nContent-Length: 1000\r\n\
                 Content-Type: multipart/form-data; boundary=x\r\n\r\n--x\r\n";
    client.write_all(start.as_bytes()).expect("send");
    std::thread::sleep(Duration::from_millis(50));
    drop(client);
    app.expect("GET", &file("a/b.txt"), "", 200, "");
}

#[test]
fn keeps_files_online() {
    let answer = |status: &str, body: &str| -> &'static str {
        let n = body.len();
        format!("HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {n}\r\n\r\n{body}").leak()
    };
    let (port, server) = canned(vec![
        answer("503 Slow Down", "<Error><Code>SlowDown</Code></Error>"),
        answer("200 OK", ""),
        answer("200 OK", "back"),
        answer("404 Not Found", "<Error><Code>NoSuchKey</Code></Error>"),
        answer("404 Not Found", "<Error><Code>NoSuchBucket</Code></Error>"),
        answer("204 No Content", ""),
    ]);
    let app = App::start(FILES);
    let url = format!("?url=http://KEY:se%252Fcret@127.0.0.1:{port}/pictures");
    let body = form(&[("name=\"a/b.png\"; filename=\"a\"", "content")]);
    let sent = send_form(&app, &format!("/add{url}"), "X-Test: yes\r\n", &body);
    assert!(sent.starts_with("HTTP/1.1 200 "), "{sent}\n{}", app.log());
    app.expect("GET", &format!("/files/a/b.png{url}"), "", 200, "\r\n\r\nback");
    app.expect("GET", &format!("/files/none{url}"), "", 404, "not found");
    app.expect(
        "GET",
        &format!("/files/none{url}"),
        "",
        500,
        "the storage doesn't load `none`: NoSuchBucket, status 404",
    );
    app.expect("DELETE", &format!("/files/a/b.png{url}"), "", 200, "deleted");
    let heard = server.join().expect("the requests");
    assert!(
        heard[0].starts_with("PUT /pictures/a/b.png HTTP/1.1\r\n") && heard[1].ends_with("\r\n\r\ncontent"),
        "{heard:?}"
    );
    assert!(heard[1].contains("content-type: image/png\r\n"), "{heard:?}");
    assert!(heard[5].starts_with("DELETE /pictures/a/b.png HTTP/1.1\r\n"), "{heard:?}");
    for one in &heard {
        assert!(one.contains("authorization: AWS4-HMAC-SHA256 Credential=KEY/") && !one.contains("cret"), "{one}");
    }
}

#[test]
fn album_example() {
    let dir = directory("album");
    let main = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/album/main.joon");
    // Without a setting, `luajoon dev` keeps files next to the program that it was started for.
    let app = App::start_as("dev", main.to_str().expect("a path"), |c| c.current_dir(&dir));
    app.expect("GET", "/", "", 200, "enctype=\"multipart/form-data\"");
    let body = form(&[("name=\"pictures\"; filename=\"a.jpg\"", "nothing"), ("name=\"title\"", "A")]);
    let answer = send_form(&app, "/pictures", "", &body);
    assert!(answer.starts_with("HTTP/1.1 422 ") && answer.contains("isn&#39;t a JPEG, PNG, WebP or GIF"), "{answer}");
    // The smallest GIF there is.
    let dot = b"GIF89a\x01\0\x01\0\x80\0\0\xff\0\0\0\0\0,\0\0\0\0\x01\0\x01\0\0\x02\x02D\x01\0;";
    let mut request = b"--x\r\nContent-Disposition: form-data; name=\"pictures\"; filename=\"a\"\r\n\r\n".to_vec();
    request.extend_from_slice(dot);
    request.extend_from_slice(b"\r\n--x--\r\n");
    let mut client = app.open();
    let kind = "Content-Type: multipart/form-data; boundary=x";
    let n = request.len();
    write!(client, "POST /pictures HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{kind}\r\nContent-Length: {n}\r\n\r\n")
        .expect("send");
    client.write_all(&request).expect("send");
    let answer = read_all(client);
    assert!(answer.starts_with("HTTP/1.1 303 "), "{answer}\n{}", app.log());
    let page = app.send("GET", "/", "");
    let picture = page.split("src=\"").nth(1).and_then(|p| p.split('"').next()).expect("a picture");
    app.expect("GET", picture, "", 200, "Content-Type: image/png\r\n");
    assert_eq!(std::fs::read_dir(dir.join("uploads")).expect("the files").count(), 1);
    app.expect("POST", "/pictures/1/delete", "", 303, "");
    assert_eq!(std::fs::read_dir(dir.join("uploads")).expect("the files").count(), 0);
}

const TELEMETRY: &str = "tests/openresty/telemetry.joon";

/// A server that takes what OpenTelemetry sends. The first request gets a status that asks to try again.
struct Collector {
    port: u16,
    /// The first line and the headers of each request, and its body. Texts in it are as they are.
    heard: Arc<Mutex<Vec<(String, String)>>>,
}

impl Collector {
    fn start() -> Collector {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("an address").port();
        let heard: Arc<Mutex<Vec<(String, String)>>> = Arc::default();
        let kept = heard.clone();
        std::thread::spawn(move || {
            for (at, stream) in listener.incoming().map_while(Result::ok).enumerate() {
                let mut reader = BufReader::new(stream);
                let mut head = String::new();
                while !head.ends_with("\r\n\r\n") && reader.read_line(&mut head).is_ok_and(|n| n > 0) {}
                let length = head.split("Content-Length: ").nth(1).and_then(|l| l.lines().next()?.parse().ok());
                let mut body = vec![0; length.unwrap_or(0)];
                reader.read_exact(&mut body).expect("the body");
                let status = if at == 0 { "503 Busy\r\nRetry-After: 0" } else { "200 OK" };
                let _ = write!(reader.get_mut(), "HTTP/1.1 {status}\r\nContent-Length: 0\r\n\r\n");
                if at > 0 {
                    kept.lock().expect("a list").push((head, String::from_utf8_lossy(&body).into_owned()));
                }
            }
        });
        Collector { port, heard }
    }

    /// All that came to this path.
    fn at(&self, path: &str) -> String {
        let start = format!("POST {path} HTTP/1.1\r\n");
        let heard = self.heard.lock().expect("a list");
        heard.iter().filter(|(head, _)| head.starts_with(&start)).map(|(_, body)| body.as_str()).collect()
    }
}

#[test]
fn sends_to_opentelemetry() {
    let collector = Collector::start();
    let mut app = App::start_with(TELEMETRY, |c| {
        c.env("OTEL_EXPORTER_OTLP_ENDPOINT", format!("http://127.0.0.1:{}/otlp", collector.port))
            .env("OTEL_EXPORTER_OTLP_HEADERS", "api-key=a%20key")
            .env("OTEL_RESOURCE_ATTRIBUTES", "deployment.environment.name=test")
            .env("OTEL_SERVICE_NAME", "notes")
    });
    app.wait_for(&format!("Sending traces, logs, metrics to http://127.0.0.1:{}\n", collector.port));
    app.expect("GET", "/notes/7?key=private", "", 200, "a note");
    app.expect("GET", "/crash", "", 500, "");
    // What is left goes out before the program ends, long before the next minute.
    assert_eq!(app.stop(), Some(0), "{}", app.log());
    assert!(!app.log().contains("can't send"), "{}", app.log());
    for (head, _) in collector.heard.lock().expect("a list").iter() {
        assert!(
            head.contains("Content-Type: application/x-protobuf\r\n") && head.contains("api-key: a key\r\n"),
            "{head}"
        );
    }
    let has = |path: &str, wanted: &[&str]| {
        let all = collector.at(path);
        for wanted in
            wanted.iter().chain(&["service.name", "notes", "deployment.environment.name", "telemetry.sdk.name"])
        {
            assert!(all.contains(wanted), "no {wanted} at {path}: {all}\n{}", app.log());
        }
        for never in ["hunter22", "private", "not worth sending"] {
            assert!(!all.contains(never), "{never} at {path}: {all}");
        }
    };
    has(
        "/otlp/v1/traces",
        &[
            "GET /notes/:id",
            "http.route",
            "url.path",
            "/notes/7",
            "SELECT sqlite_schema",
            "db.query.text",
            "error.type",
        ],
    );
    has("/otlp/v1/logs", &["found the note", "INFO", "<secret>", "a bug", "exception.stacktrace", "ERROR"]);
    has("/otlp/v1/metrics", &["http.server.request.duration", "/notes/:id", "orders", "tea \"green\""]);
    assert!(!collector.at("/otlp/v1/metrics").contains("orders_total"));
}

/// A program that runs once sends everything as it ends.
#[test]
fn sends_what_a_program_did() {
    let (collector, dir) = (Collector::start(), directory("telemetry-once"));
    let main = "import { logInfo, span } from \"luajoon.log\"
fn main()
  span(\"load\", fn() logInfo(\"loaded\") end)
end
";
    std::fs::write(dir.join("main.joon"), main).expect("write");
    let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
    command.args(["run", "main.joon"]).current_dir(&dir);
    command.env("OTEL_EXPORTER_OTLP_ENDPOINT", format!("http://127.0.0.1:{}", collector.port));
    let out = command.output().expect("run luajoon");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success() && err.ends_with("INFO  loaded  [main > load]\n") && err.lines().count() == 1,
        "{err}"
    );
    let (traces, logs) = (collector.at("/v1/traces"), collector.at("/v1/logs"));
    assert!(traces.contains("load") && traces.contains("main") && logs.contains("loaded"), "{traces} {logs}");
}

/// Which traces are kept, and what other servers hear of it.
#[test]
fn keeps_a_share_of_the_traces() {
    let dir = directory("sampled");
    let start = |file: &str, sampler: &str, share: &str| {
        App::start_with(TELEMETRY, |c| {
            c.env("LUAJOON_TRACE", dir.join(file))
                .env("OTEL_TRACES_SAMPLER", sampler)
                .env("OTEL_TRACES_SAMPLER_ARG", share)
                .args(["--threads", "3"])
        })
    };
    let count = |file: &str| std::fs::read_to_string(dir.join(file)).unwrap_or_default().lines().count();
    // A trace is written a moment after the answer.
    let wait_for = |file: &str, wanted: usize| {
        let begin = Instant::now();
        while count(file) < wanted && begin.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(count(file), wanted);
    };
    let trace = "0af7651916cd43dd8448eb211c80319c";
    let ask = |app: &App, flags: &str| {
        let port = app.port;
        let headers = format!("traceparent: 00-{trace}-b7ad6b7169203331-{flags}\r\ntracestate: other=1\r\n");
        app.raw(&format!("GET /ask?port={port} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n"))
    };

    // Another server decides for its own traces, and the share for the rest.
    let app = start("none.jsonl", "parentbased_traceidratio", "0");
    app.expect("GET", "/notes/1", "", 200, "");
    let answer = ask(&app, "00");
    assert!(answer.contains(&format!("00-{trace}-")) && answer.ends_with("-00 other=1"), "{answer}");
    assert_eq!(count("none.jsonl"), 0);
    let answer = ask(&app, "01");
    assert!(answer.contains(&format!("00-{trace}-")) && answer.ends_with("-01 other=1"), "{answer}");
    wait_for("none.jsonl", 2);
    // A broken header begins a new trace.
    let broken = "GET /notes/1 HTTP/1.1\r\nHost: x\r\nConnection: close\r\ntraceparent: 00-0-0-01\r\n\r\n";
    assert!(app.raw(broken).starts_with("HTTP/1.1 200 "));
    assert_eq!(count("none.jsonl"), 2);

    let app = start("some.jsonl", "traceidratio", "0.5");
    for _ in 0..200 {
        app.expect("GET", "/trace", "", 200, "");
    }
    // Fewer or more would happen once in a billion times.
    assert!((55..=145).contains(&count("some.jsonl")), "{}", count("some.jsonl"));

    let app = start("all.jsonl", "traceidratio", "half");
    for _ in 0..12 {
        app.expect("GET", "/trace", "", 200, "");
    }
    wait_for("all.jsonl", 12);
    assert_eq!(app.log().matches("takes a share from 0 to 1, not `half`").count(), 1, "{}", app.log());
}

/// Whether anyone takes the data makes no difference to visitors.
#[test]
fn goes_on_without_a_collector() {
    let nobody = TcpListener::bind("127.0.0.1:0").expect("a port").local_addr().expect("an address").port();
    let mut app = App::start_with(TELEMETRY, |c| {
        c.env("OTEL_TRACES_EXPORTER", "otlp")
            .env("OTEL_EXPORTER_OTLP_ENDPOINT", format!("http://127.0.0.1:{nobody}/?key=private"))
            .env("OTEL_EXPORTER_OTLP_TIMEOUT", "300")
            .env("OTEL_METRICS_EXPORTER", "none")
            .env("OTEL_LOGS_EXPORTER", "none")
            .env("OTEL_BSP_SCHEDULE_DELAY", "50")
    });
    for _ in 0..3 {
        app.expect("GET", "/notes/1", "", 200, "a note");
        app.wait_for("can't send traces to http://127.0.0.1:");
    }
    let begin = Instant::now();
    assert_eq!(app.stop(), Some(0));
    assert!(begin.elapsed() < Duration::from_secs(4), "{:?}", begin.elapsed());
    let log = app.log();
    assert!(
        log.matches("can't send").count() == 1 && log.contains("connection refused") && !log.contains("private"),
        "{log}"
    );
}
