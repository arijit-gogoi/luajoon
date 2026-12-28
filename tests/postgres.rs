//! Runs programs and `luajoon migrate` on a real Postgres, which this starts for itself. It is
//! skipped where Postgres isn't installed, unless `CI_POSTGRES` is set.

#![cfg(all(unix, feature = "serve"))]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Where the package puts the programs, besides the PATH.
fn programs() -> Option<PathBuf> {
    let versions = std::fs::read_dir("/usr/lib/postgresql").into_iter().flatten().flatten();
    let mut all: Vec<PathBuf> = versions.map(|v| v.path().join("bin")).collect();
    all.extend(std::env::var_os("PATH").iter().flat_map(std::env::split_paths));
    all.into_iter().find(|dir| dir.join("initdb").is_file() && dir.join("postgres").is_file())
}

struct Postgres {
    server: Child,
    port: u16,
    dir: PathBuf,
}

impl Postgres {
    fn start() -> Option<Postgres> {
        let Some(bin) = programs() else {
            assert!(std::env::var_os("CI_POSTGRES").is_none(), "Postgres is missing");
            eprintln!("skipped: Postgres isn't installed");
            return None;
        };
        let dir = std::env::temp_dir().join(format!("luajoon-postgres-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("a directory");
        // It refuses to run as root.
        let root = Command::new("id").arg("-u").output().is_ok_and(|o| o.stdout.trim_ascii() == b"0");
        let command = |name: &str| {
            let program = bin.join(name);
            if !root {
                return Command::new(program);
            }
            let mut c = Command::new("setpriv");
            c.args(["--reuid=postgres", "--regid=postgres", "--clear-groups"]).arg(program);
            c
        };
        if root {
            let owned = Command::new("chown").arg("postgres").arg(&dir).status();
            assert!(owned.is_ok_and(|s| s.success()), "can't give {} to `postgres`", dir.display());
        }
        let data = dir.join("data");
        let mut make = command("initdb");
        make.arg("-D").arg(&data).args(["-U", "ann", "-A", "trust", "--no-sync", "-E", "SQL_ASCII", "--locale=C"]);
        // The hardest for `luajoon database create`, which makes them UTF8 anyway.
        let made = make.current_dir(&dir).output().expect("initdb");
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let port = TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr()).expect("a free port").port();
        let mut server = command("postgres");
        server.arg("-D").arg(&data).args(["-p", &port.to_string(), "-F", "-c", "unix_socket_directories="]);
        let server = server.current_dir(&dir).stderr(Stdio::null()).stdout(Stdio::null()).spawn().expect("postgres");
        Some(Postgres { server, port, dir })
    }

    fn url(&self, name: &str) -> String {
        format!("postgres://ann:secret@127.0.0.1:{}/{name}", self.port)
    }
}

impl Drop for Postgres {
    fn drop(&mut self) {
        // This stops at once, and closes its processes too.
        let _ = Command::new("kill").args(["-QUIT", &self.server.id().to_string()]).status();
        let _ = self.server.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn luajoon(dir: &Path, args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_luajoon"));
    c.args(args).current_dir(dir).env_remove("DATABASE_URL").stdin(Stdio::null());
    c
}

fn text(out: &Output) -> String {
    let all = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(!all.contains("secret"), "{all}");
    all
}

fn here() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/postgres")
}

/// Everything in one test, since they share the server.
#[test]
fn works_with_postgres() {
    let Some(server) = Postgres::start() else { return };
    let empty = |name: &str| {
        let url = server.url(name);
        let started = Instant::now();
        loop {
            let out = luajoon(&here(), &["database", "create", "-D", &url]).output().expect("luajoon");
            if out.status.success() {
                return url;
            }
            assert!(started.elapsed() < Duration::from_secs(30), "{}", text(&out));
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    let urls = ["program", "together", "site", "jobs", "work", "leaves", "stops", "pubsub", "listen", "admin", "clock"]
        .map(empty);
    std::thread::scope(|s| {
        s.spawn(|| runs_a_program("database.joon", &urls[0]));
        s.spawn(|| runs_a_program("jobs.joon", &urls[3]));
        s.spawn(|| runs_a_program("stops.joon", &urls[6]));
        s.spawn(|| runs_a_program("pubsub.joon", &urls[7]));
        s.spawn(|| servers_tell_each_other(&urls[8]));
        s.spawn(|| runs_a_program("admin.joon", &urls[9]));
        s.spawn(|| runs_a_program("clock.joon", &urls[10]));
        s.spawn(|| servers_share_jobs(&urls[4]));
        s.spawn(|| starts_many_at_once(&urls[1]));
        s.spawn(|| finishes_a_migration_alone(&urls[5]));
        s.spawn(|| serves_a_site(&urls[2]));
        s.spawn(|| migrates(&server.url("shop")));
    });
}

fn runs_a_program(name: &str, url: &str) {
    let source = std::fs::read_to_string(here().join(name)).expect("the program");
    let expected: Vec<&str> = source.lines().filter_map(|l| Some(l.split_once("--> ")?.1.trim_end())).collect();
    let url = format!("{url}?sslmode=disable");
    let out = luajoon(&here(), &["run", name, &url]).output().expect("luajoon");
    assert_eq!(text(&out).lines().collect::<Vec<_>>(), expected);
    assert!(out.status.success());
}

/// Only one of them runs the migrations, and the others wait for it.
fn starts_many_at_once(url: &str) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("postgres-together");
    std::fs::create_dir_all(dir.join("migrations")).expect("a directory");
    let program = "database Shop from postgres \"migrations\"\n\nfn run() fails PostgresError requires Fiber\n  provide layer Shop => Shop.open(args()[1] or \"\")? in\n    \
        print(#Shop.query(\"SELECT id FROM things\")?)\n  end\nend\n\nfn main() match run() { Ok => nil, PostgresError e => print(e.message) } end\n";
    let program = format!(
        "import {{ PostgresError }} from \"luajoon.postgres\"\nimport {{ args }} from \"luajoon.std\"\n{program}"
    );
    std::fs::write(dir.join("main.joon"), program).expect("write");
    let slow = "CREATE TABLE things (id INT);\nINSERT INTO things VALUES (1);\n-- unchecked\nSELECT pg_sleep(0.3);\n";
    std::fs::write(dir.join("migrations/1_things.sql"), slow).expect("write");
    let start = |_| {
        let mut c = luajoon(&dir, &["run", "main.joon", url]);
        c.stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("luajoon")
    };
    let all: Vec<Child> = (0..5).map(start).collect();
    for one in all {
        assert_eq!(text(&one.wait_with_output().expect("an end")), "1\n");
    }
}

/// Nothing undoes a migration without a transaction, so it also ends when whoever opened the
/// database has left.
fn finishes_a_migration_alone(url: &str) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("postgres-leaves");
    std::fs::create_dir_all(dir.join("migrations")).expect("a directory");
    let program = "import { PostgresError } from \"luajoon.postgres\"\nimport { args, timeout } from \"luajoon.std\"\n\
        database Shop from postgres \"migrations\"\n\n\
        fn count(): number fails PostgresError requires Fiber\n  provide layer Shop => Shop.open(args()[1] or \"\")? in\n    \
        return #Shop.query(\"SELECT id FROM things\")?\n  end\nend\n\n\
        fn main()\n  match timeout(300, count) { Ok => nil, _ => nil }\n  print(match count() { Ok n => tostring(n), PostgresError e => e.message })\nend\n";
    std::fs::write(dir.join("main.joon"), program).expect("write");
    let slow = "-- no-transaction\nBEGIN;\nCREATE TABLE things (id INT);\nCOMMIT;\n-- unchecked\nSELECT pg_sleep(1);\n";
    std::fs::write(dir.join("migrations/1_things.sql"), slow).expect("write");
    let out = luajoon(&dir, &["run", "main.joon", url]).output().expect("luajoon");
    assert_eq!(text(&out), "0\n");
}

fn get(port: u16, path: &str) -> String {
    ask("GET", port, path, "")
}

fn ask(method: &str, port: u16, path: &str, body: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    s.set_read_timeout(Some(Duration::from_secs(30))).expect("a limit");
    let length = body.len();
    write!(s, "{method} {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: {length}\r\n\r\n{body}")
        .expect("send");
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    out.split_once("\r\n\r\n").map_or(out.clone(), |(_, body)| body.to_string())
}

/// A server with a program, which ends with this, also when a test fails.
struct Serving {
    process: Child,
    port: u16,
    log: Arc<Mutex<String>>,
    reader: Option<JoinHandle<()>>,
}

impl Serving {
    fn start(name: &str, url: &str) -> Serving {
        let mut process = luajoon(&here(), &["serve", name, "--listen", "0"])
            .env("DATABASE_URL", url)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("luajoon");
        let mut lines = BufReader::new(process.stderr.take().expect("stderr"));
        let mut serving = Serving { process, port: 0, log: Arc::default(), reader: None };
        let mut first = String::new();
        lines.read_line(&mut first).expect("a line");
        let port = first.split("http://127.0.0.1:").nth(1).and_then(|p| p.split(' ').next()?.parse().ok());
        serving.port = port.unwrap_or_else(|| panic!("it didn't start: {first}"));
        let log = serving.log.clone();
        serving.reader = Some(std::thread::spawn(move || {
            for line in lines.lines().map_while(Result::ok) {
                *log.lock().expect("the log") += &(line + "\n");
            }
        }));
        serving
    }

    /// Wait until the program has printed this.
    fn printed(&self, line: &str) {
        let begin = Instant::now();
        while !self.log.lock().expect("the log").lines().any(|l| l == line) {
            assert!(begin.elapsed() < Duration::from_secs(20), "it never printed `{line}`");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Ask it to stop, and give all of its log.
    fn stop(mut self) -> String {
        let _ = Command::new("kill").arg(self.process.id().to_string()).status();
        let _ = self.process.wait();
        self.reader.take().expect("a reader").join().expect("the log");
        let log = self.log.lock().expect("the log");
        log.clone()
    }
}

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// Two servers do the jobs of one database, and one of them is killed.
fn servers_share_jobs(url: &str) {
    // Both start with an empty database.
    let (one, two) = (Serving::start("work.joon", url), Serving::start("work.joon", url));
    let (first, second) = (one.port, two.port);
    let await_answer = |port: u16, path: &str, wanted: &str| {
        let begin = Instant::now();
        loop {
            let answer = get(port, path);
            if answer.contains(wanted) {
                return answer;
            }
            assert!(begin.elapsed() < Duration::from_secs(20), "no `{wanted}` at {path} in: {answer}");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let begin = Instant::now();
    for _ in 0..30 {
        assert_eq!(ask("POST", first, "/?ms=50", "mail"), "added");
    }
    await_answer(second, "/mail", "n=30 ");
    assert!(get(second, "/mail-began").starts_with("n=30 "));
    // More slow jobs than one server does at once, so each has some of them.
    for _ in 0..8 {
        assert_eq!(ask("POST", first, "/?ms=2500", "slow"), "added");
    }
    await_answer(second, "/slow-began", "n=8 ");
    // Kills it.
    drop(one);
    // The other one's go on, and those of the killed one come back after their lease.
    await_answer(second, "/slow", "n=8 ");
    let began = get(second, "/slow-began");
    let began: u32 = began.split(['=', ' ']).nth(1).and_then(|n| n.parse().ok()).expect("a number");
    assert!((9..=12).contains(&began), "{began} began");
    // The regular job goes on, though it had to wait while the slow ones took all the room, and it
    // runs no more often than its schedule says.
    let ticks = || -> u128 {
        let answer = get(second, "/tick");
        answer.split(['=', ' ']).nth(1).and_then(|n| n.parse().ok()).expect("a number")
    };
    let (before, waited) = (ticks(), Instant::now());
    while ticks() < before + 2 {
        assert!(waited.elapsed() < Duration::from_secs(20), "it stopped after {before} ticks");
        std::thread::sleep(Duration::from_millis(50));
    }
    // The servers started a little before `begin`.
    let ticks = ticks();
    assert!(ticks <= begin.elapsed().as_millis() / 600 + 5, "{ticks} ticks");
    let log = two.stop();
    assert!(!log.contains("secret") && !log.contains("problem"), "{log}");
}

/// What is said on either of two servers reaches those who listen on both, in the same order. There
/// are more of them than connections for statements.
fn servers_tell_each_other(url: &str) {
    let servers = [Serving::start("listen.joon", url), Serving::start("listen.joon", url)];
    let listen = |port: u16| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        s.set_read_timeout(Some(Duration::from_secs(30))).expect("a limit");
        write!(s, "GET /listen HTTP/1.0\r\nHost: x\r\n\r\n").expect("send");
        let mut lines = BufReader::new(s).lines().map(|l| l.expect("a line"));
        assert!(lines.any(|l| l == "ready"), "it doesn't listen");
        lines
    };
    let all: Vec<_> = (0..10).map(|i| listen(servers[i % 2].port)).collect();
    for i in 0..20 {
        assert_eq!(get(servers[i % 2].port, &format!("/?word={i}")), "said");
    }
    assert_eq!(get(servers[0].port, "/?word=end"), "said");
    let wanted = (0..20).map(|i| i.to_string()).chain(["end".to_string()]).collect::<Vec<_>>();
    for lines in all {
        assert_eq!(lines.collect::<Vec<_>>(), wanted);
    }
}

fn serves_a_site(url: &str) {
    let server = Serving::start("serve.joon", url);
    let port = server.port;
    // More visitors than connections, and one in a transaction who leaves, as many times as there are
    // connections. None of these may stay taken.
    let ask = |path: &str| {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").expect("send");
        std::thread::sleep(Duration::from_millis(50));
        s
    };
    for _ in 0..5 {
        ask("/slow");
    }
    // One Lua hangs, and holds a connection and a lock too.
    let stuck = ask("/stuck");
    // What the same Lua began before would never get an answer.
    server.printed("stuck");
    let answers = std::thread::scope(|s| {
        let all: Vec<_> = (0..40).map(|_| s.spawn(|| get(port, "/"))).collect();
        all.into_iter().map(|a| a.join().expect("an answer")).collect::<Vec<_>>()
    });
    let mut counts: Vec<u32> = answers.iter().map(|a| a.parse().unwrap_or_else(|_| panic!("{a}"))).collect();
    counts.sort_unstable();
    assert_eq!(counts.last(), Some(&40));
    drop(stuck);
    // What was given up has left nothing behind, neither rows nor the lock on `email`.
    assert_eq!(get(port, "/"), "41");
    let log = server.stop();
    assert!(!log.contains("secret"), "{log}");
}

/// The commands, on a database of their own.
fn migrates(url: &str) {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("postgres-shop");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("migrations")).expect("a directory");
    let write = |name: &str, sql: &str| std::fs::write(dir.join(name), sql).expect("write");
    write(".env", &format!("DATABASE_URL=\"{url}\"\n"));
    write("migrations/1_users.sql", "CREATE TABLE users (id INT PRIMARY KEY, about TEXT);\n");
    write("migrations/2_drop_about.up.sql", "ALTER TABLE users DROP COLUMN about;\n");
    write("migrations/2_drop_about.down.sql", "ALTER TABLE users ADD COLUMN about TEXT;\n");
    write("migrations/3_find.up.sql", "-- no-transaction\nCREATE INDEX CONCURRENTLY found ON users (id);\n");
    write("migrations/3_find.down.sql", "DROP INDEX found;\n");
    let port = url.split(['/', ':']).find_map(|p| p.parse::<u16>().ok()).expect("a port");
    let shop = format!("`shop` on 127.0.0.1:{port}");
    // Without how long it took.
    let run = |args: &[&str]| -> String {
        let out = luajoon(&dir, args).output().expect("luajoon");
        let text = text(&out).replace(&shop, "the shop");
        text.lines().map(|l| l.split(" (").next().unwrap_or(l).to_string() + "\n").collect()
    };
    assert_eq!(
        run(&["migrate", "info"]),
        "error: can't connect to 127.0.0.1:".to_string()
            + &format!("{port}/shop: database \"shop\" does not exist; `luajoon database setup` makes it\n")
    );
    assert_eq!(
        run(&["database", "setup"]),
        "Created the shop\n3 migrations to run on the shop:\n  1 users\n  2 drop about\n    careful: it drops the column `users.about`\n  3 find\n\
         Applied 1/migrate users\nApplied 2/migrate drop about\nApplied 3/migrate find\n"
    );
    assert_eq!(run(&["migrate", "run"]), "Nothing to run: the shop is up to date\n");
    assert_eq!(run(&["database", "create"]), "the shop is there already\n");
    let old =
        luajoon(&dir, &["database", "create", "-D", &url.replace("/shop", "/postgres")]).output().expect("luajoon");
    assert!(text(&old).ends_with("only a new one can hold every language well\n"), "{}", text(&old));
    assert_eq!(
        run(&["migrate", "revert", "--target-version", "1"]),
        "2 migrations to undo on the shop:\n  3 find\n  2 drop about\nApplied 3/revert find\nApplied 2/revert drop about\n"
    );
    assert_eq!(
        run(&["migrate", "run", "--target-version", "2", "--dry-run"]),
        "1 migration to run on the shop:\n  2 drop about\n    careful: it drops the column `users.about`\n  3 find\n"
    );
    // A failure changes nothing, and names the file and the line.
    write("migrations/4_more.sql", "CREATE TABLE more (id INT);\nINSERT INTO users (id)\nVALUES (1), (1);\n");
    let failed = run(&["migrate", "run"]);
    assert!(failed.contains("error: migration 4\n"), "{failed}");
    assert!(run(&["migrate", "info"]).ends_with("3/installed find\n4/pending more\n"));
    assert_eq!(run(&["database", "drop"]), "Delete the shop with everything in it? [y/N] error: nothing was deleted\n");
    assert_eq!(run(&["database", "drop", "-y"]), "Deleted the shop\n");
}
