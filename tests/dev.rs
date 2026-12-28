//! Changes web apps while `luajoon dev` runs them. The script for the browser is only
//! looked for here, and not run.

#![cfg(all(unix, feature = "serve"))]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Mutex;
use std::time::{Duration, Instant};

const MAIN: &str = r#"import { html, Request, Response, serve, text } from "luajoon.server"
import { title } from "words"

fn answer(req: Request): Response
  return route req {
    GET "/" => html(200, <html><body><h1>{title()}</h1></body></html>),
    GET "/text" => text(200, "a < b"),
    POST "/" => html(200, <p>sent</p>),
    GET "/loop" => forever(),
  }
end

fn forever(): Response
  while true do end
end

fn main()
  serve(answer)
end
"#;

fn words(title: &str) -> String {
    format!("export fn title(): string\n  return {title}\nend\n")
}

struct App {
    dir: PathBuf,
    server: Child,
    port: u16,
    log: Mutex<Receiver<String>>,
}

impl App {
    fn start(name: &str, files: &[(&str, &str)]) -> App {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("dev-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        for (file, text) in files {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().expect("a directory")).expect("create directory");
            std::fs::write(path, text).expect("write");
        }
        let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
        command.current_dir(&dir).args(["dev", "--listen", "0", "--threads", "2"]);
        let mut server = command.stderr(Stdio::piped()).spawn().expect("start the server");
        let mut lines = BufReader::new(server.stderr.take().expect("stderr")).lines().map_while(Result::ok);
        let first = lines.next().unwrap_or_default();
        let port = first.split("127.0.0.1:").nth(1).and_then(|p| p.split(' ').next()?.parse().ok());
        let port = port.unwrap_or_else(|| panic!("it didn't start: {first}"));
        let (sender, log) = channel();
        std::thread::spawn(move || lines.for_each(|line| drop(sender.send(line))));
        App { dir, server, port, log: Mutex::new(log) }
    }

    fn write(&self, file: &str, text: &str) {
        std::fs::write(self.dir.join(file), text).expect("write");
    }

    /// The whole answer to a browser, or with other headers to someone else.
    fn ask(&self, method: &str, path: &str, headers: &str) -> String {
        let mut s = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        write!(s, "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n{headers}\r\n").expect("send");
        s.set_read_timeout(Some(Duration::from_secs(40))).expect("a timeout");
        let mut out = String::new();
        s.read_to_string(&mut out).expect("an answer");
        out
    }

    fn page(&self, path: &str) -> String {
        self.ask("GET", path, "Sec-Fetch-Dest: document\r\n")
    }

    /// The names of the state and the program, and what is wrong, once the state isn't `seen`.
    fn news(&self, seen: &str) -> (String, String, String) {
        let answer = self.ask("GET", &format!("/_luajoon/news?seen={seen}"), "");
        let mut parts = answer.split_once("\r\n\r\n").expect("a body").1.splitn(3, '\n').map(str::to_string);
        let mut next = || parts.next().expect("three parts");
        (next(), next(), next())
    }

    #[track_caller]
    fn wait_for(&self, text: &str) {
        let mut all = String::new();
        while !all.contains(text) {
            let line = self.log.lock().expect("the log").recv_timeout(Duration::from_secs(40));
            all += &line.unwrap_or_else(|_| panic!("no `{text}` in: {all}"));
        }
    }
}

impl Drop for App {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

#[test]
fn shows_changes() {
    let app = App::start("changes", &[("main.joon", MAIN), ("words.joon", &words("\"one\""))]);
    let page = app.page("/");
    let (state, program, problem) = app.news("");
    let script = format!("<h1>one</h1><script src=\"/_luajoon/dev.js?program={program}\"></script></body>");
    assert!(page.contains(&script) && problem.is_empty(), "{page}\n{problem}");
    assert!(app.ask("GET", "/_luajoon/dev.js", "").contains("text/javascript"));
    assert!(app.page("/text").contains("a &lt; b</pre><script"));
    assert!(app.ask("POST", "/", "Accept: text/html\r\n").contains("&amp;sent\"></script>"));
    // Only pages get it.
    assert!(app.ask("GET", "/", "Accept: text/event-stream, text/html\r\n").ends_with("</h1></body></html>"));
    assert!(app.ask("GET", "/text", "").ends_with("\r\n\r\na < b"));

    let metrics = app.ask("GET", "/_luajoon/metrics", "");
    assert!(metrics.contains("<td>POST /</td><td>1</td>") && metrics.contains("href=\"metrics/text\""), "{metrics}");
    let text = app.ask("GET", "/_luajoon/metrics/text", "");
    assert!(text.contains("route=\"/text\",status=\"200\"} 2\n"), "{text}");

    // A page that waits hears of the change.
    std::thread::scope(|s| {
        let waiting = s.spawn(|| app.news(&state));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!waiting.is_finished());
        app.write("words.joon", &words("\"two\""));
        let (_, new, problem) = waiting.join().expect("news");
        assert!(new != program && problem.is_empty(), "{new} {problem}");
    });
    assert!(app.page("/").contains("<h1>two</h1>"));
}

#[test]
fn shows_what_is_wrong() {
    let app = App::start("problems", &[("main.joon", MAIN)]);
    let page = app.page("/");
    assert!(page.starts_with("HTTP/1.1 500 ") && page.contains("words") && page.contains("<script"), "{page}");
    // The file that was missing.
    let (state, none, problem) = app.news("");
    assert!(problem.contains("main.joon:2:"), "{problem}");
    app.write("words.joon", &words("\"one\""));
    let (state, program, problem) = app.news(&state);
    assert!(program != none && problem.is_empty(), "{problem}");
    // The program from before still answers.
    app.write("words.joon", &words("nope"));
    let (state, same, problem) = app.news(&state);
    assert!(same == program && problem.contains("words.joon:2:10: error: `nope` isn't defined"), "{problem}");
    assert!(app.page("/").contains("<h1>one</h1>"));
    // It is what it was, so no page has to load again.
    app.write("words.joon", &words("\"one\""));
    let (_, same, problem) = app.news(&state);
    assert!(same == program && problem.is_empty(), "{problem}");
}

#[test]
fn notices_other_files() {
    let main = r#"import { serve, stylesheet } from "luajoon.server"
import { size } from "size"
styles Look from "look.css"

fn main()
  serve(fn(req)
    local css = stylesheet()
    css.body = css.body .. Look.big .. size()
    return css
  end)
end
"#;
    let files = [
        ("main.joon", main),
        ("look.css", ".big { color: red }"),
        ("size.d.joon", "extern module \"size\"\n  fn size(): number\nend\n"),
        ("size.lua", "return { size = function() return 11 end }\n"),
    ];
    let app = App::start("files", &files);
    let (state, _, problem) = app.news("");
    assert!(problem.is_empty(), "{problem}");
    let answer = app.page("/");
    assert!(answer.contains("red") && answer.ends_with("11"), "{answer}");
    app.write("look.css", ".big { color: blue }");
    let (state, ..) = app.news(&state);
    assert!(app.page("/").contains("blue"));
    app.write("size.lua", "return { size = function() return 222 end }\n");
    app.news(&state);
    assert!(app.page("/").ends_with("222"));
}

/// In a project, migrations are beside `src/`.
#[test]
fn notices_files_beside_src() {
    let main = r#"import { serve, text } from "luajoon.server"
database Shop from "migrations"

fn main()
  serve(fn(req) => text(200, "fine"))
end
"#;
    let app = App::start("beside", &[("src/main.joon", main)]);
    let (state, _, problem) = app.news("");
    assert!(problem.contains("can't read `migrations`"), "{problem}");
    std::fs::create_dir(app.dir.join("migrations")).expect("a directory");
    let (state, _, problem) = app.news(&state);
    assert!(problem.contains("there are no migrations in `migrations`"), "{problem}");
    app.write("migrations/1_items.sql", "CREATE TABLE items (name TEXT NOT NULL);");
    let (_, _, problem) = app.news(&state);
    assert!(problem.is_empty() && app.page("/").contains("fine"), "{problem}");
}

#[test]
fn loads_new_rust_functions() {
    let main = r#"import { serve, text } from "luajoon.server"
import { number } from "native"

fn main()
  serve(fn(req) => text(200, "it is " .. number()))
end
"#;
    let rust = |n: u32| format!("pub fn number() -> f64 {{\n    {n}.0\n}}\n");
    let manifest = "[package]\nname = \"native\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n";
    let files = [("main.joon", main), ("native/Cargo.toml", manifest), ("native/src/lib.rs", &rust(1))];
    let app = App::start("rust", &files);
    assert!(app.page("/").contains("it is 1<"), "{}", app.page("/"));
    let (state, ..) = app.news("");
    app.write("native/src/lib.rs", &rust(2));
    app.news(&state);
    assert!(app.page("/").contains("it is 2<"), "{}", app.page("/"));
}

#[test]
fn goes_on_after_an_endless_loop() {
    let mut app = App::start("loop", &[("main.joon", MAIN), ("words.joon", &words("\"one\""))]);
    let (state, ..) = app.news("");
    let mut stuck = TcpStream::connect(("127.0.0.1", app.port)).expect("connect");
    stuck.write_all(b"GET /loop HTTP/1.1\r\nHost: x\r\n\r\n").expect("send");
    std::thread::sleep(Duration::from_millis(200));
    app.write("words.joon", &words("\"two\""));
    app.wait_for("is still busy");
    let (state, ..) = app.news(&state);
    assert!(app.page("/").contains("<h1>two</h1>"));
    // A page that waits doesn't hold up the end.
    std::thread::scope(|s| {
        s.spawn(|| app.news(&state));
        std::thread::sleep(Duration::from_millis(200));
        let begin = Instant::now();
        let pid = app.server.id().to_string();
        assert!(Command::new("kill").args(["-INT", &pid]).status().expect("kill").success());
        while TcpStream::connect(("127.0.0.1", app.port)).is_ok() {
            assert!(begin.elapsed() < Duration::from_secs(10), "it goes on");
            std::thread::sleep(Duration::from_millis(20));
        }
    });
    assert_eq!(app.server.wait().expect("an end").code(), Some(0));
}

/// Nobody who only serves a program gets any of this.
#[test]
fn leaves_serve_alone() {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("dev-serve");
    std::fs::create_dir_all(&dir).expect("create directory");
    std::fs::write(dir.join("main.joon"), MAIN).expect("write");
    std::fs::write(dir.join("words.joon"), words("\"one\"")).expect("write");
    let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
    command.current_dir(&dir).args(["serve", "main.joon", "--listen", "0"]).stderr(Stdio::piped());
    let mut server = command.spawn().expect("start the server");
    let mut first = String::new();
    BufReader::new(server.stderr.take().expect("stderr")).read_line(&mut first).expect("a line");
    let port = first.split("127.0.0.1:").nth(1).and_then(|p| p.split(' ').next()?.parse().ok()).expect("a port");
    let app = App { dir, server, port, log: Mutex::new(channel().1) };
    assert!(app.page("/").ends_with("<h1>one</h1></body></html>"));
    assert!(app.page("/_luajoon/dev.js").starts_with("HTTP/1.1 404 "));
}

#[test]
fn keeps_mails_when_the_program_changes() {
    let main = r#"import { Mail, Mailer, mailer } from "luajoon.mail"
import { Request, serve, text } from "luajoon.server"
import { title } from "words"

fn main()
  provide mailer(nil, { from = "a@b.c" }): Mailer in
    serve(fn(_: Request)
      Mailer.send(Mail { to = "ann@example.com", subject = title(), html = <p>Hi</p> }) expect "it goes to the browser"
      return text(200, "sent")
    end)
  end
end
"#;
    let app = App::start("mails", &[("main.joon", main), ("words.joon", &words("\"one\""))]);
    assert!(app.page("/").contains("sent"));
    let (state, _, _) = app.news("");
    app.write("words.joon", &words("\"two\""));
    app.news(&state);
    assert!(app.page("/").contains("sent"));
    let mails = app.page("/_luajoon/mail");
    assert!(mails.contains("<h2>two</h2>") && mails.contains("<b>one</b>"), "{mails}");
}
