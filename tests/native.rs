//! Programs with functions in Rust, in the crate `tests/native/native`. `openresty.rs` runs
//! the same web app in nginx.
//!
//! Making one program of it compiles the whole server, which takes minutes. That only
//! happens with `CI_PROGRAM` set.

#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A copy of the programs, so that no two tests share what Cargo makes.
fn copy(name: &str) -> PathBuf {
    copy_of("tests/native", name)
}

fn copy_of(what: &str, name: &str) -> PathBuf {
    fn copy_into(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).expect("create directory");
        for e in std::fs::read_dir(from).expect("a directory").flatten() {
            let to = to.join(e.file_name());
            if e.path().is_file() {
                std::fs::copy(e.path(), to).expect("copy file");
            } else if e.file_name() != "target" {
                copy_into(&e.path(), &to);
            }
        }
    }
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("native-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    copy_into(&Path::new(env!("CARGO_MANIFEST_DIR")).join(what), &dir);
    dir
}

fn luajoon(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_luajoon")).args(args).current_dir(dir).output().expect("run luajoon")
}

/// What a command prints, and whether it succeeds.
#[track_caller]
fn expect(dir: &Path, args: &[&str], success: bool, wanted: &[&str]) -> String {
    let out = luajoon(dir, args);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success() == success && wanted.iter().all(|w| text.contains(w)), "{args:?}: {text}");
    text
}

#[test]
fn calls_rust() {
    let dir = copy("calls");
    expect(&dir, &["test", "main.joon"], true, &["1 passed"]);
    // Nothing is left to compile.
    let again = expect(&dir, &["test", "main.joon"], true, &["1 passed"]);
    assert!(!again.contains("Compiling"), "{again}");
    expect(&dir, &["run", "--lua", "lua5.4", "main.joon"], false, &["Rust functions need LuaJIT"]);
    // The Lua files work alone, wherever they are.
    expect(&dir, &["build", "main.joon", "-o", "made"], true, &[]);
    std::fs::rename(dir.join("made"), dir.join("moved")).expect("move");
    let out = Command::new("luajit").arg("main.lua").current_dir(dir.join("moved")).output().expect("run luajit");
    assert!(out.status.success() && out.stdout.is_empty(), "{out:?}");
}

/// With a library from crates.io.
#[test]
fn shows_markdown() {
    let dir = copy_of("examples/markdown", "markdown");
    expect(&dir, &["test"], true, &["3 passed"]);
}

#[test]
fn explains_what_rust_offers() {
    let dir = copy("doc");
    let wanted = [
        "  -- Takes `ms` milliseconds.\n  fn doze(ms: integer, text: string): string fails Late needs Fiber\n",
        "  error Late { ms: integer }\n",
        "  fn blocks(ms: integer)\n",
        "same text.\n  pure fn drawn(text: string): string needs Fiber\n",
    ];
    expect(&dir, &["doc", "native.slow"], true, &wanted);
    expect(
        &dir,
        &["doc", "native.kinds"],
        true,
        &["-- Not `waits`: LuaJoon can't call `waits`, because it is `async`"],
    );
}

#[test]
fn reports_problems() {
    let dir = copy("problems");
    let check = |code: &str, wanted: &[&str]| {
        std::fs::write(dir.join("one.joon"), code).expect("write file");
        expect(&dir, &["check", "one.joon"], false, wanted);
    };
    check("import { add } from \"native\"\nfn main() print(add(1, \"2\")) end\n", &["one.joon:2:24: error", "number"]);
    check(
        "import { pair } from \"native.kinds\"\nfn main() end\n",
        &["kinds.rs:", "LuaJoon has no type for `(f64, f64)`"],
    );
    check("import { generic } from \"native.kinds\"\nfn main() end\n", &["because it is generic", "1 error\n"]);
    check("import { nope } from \"native.kinds\"\nfn main() end\n", &["module `native.kinds` has no `nope`"]);
    check("import { nope } from \"native.nope\"\nfn main() end\n", &["can't read `native/src/nope.rs`"]);
    let hidden = ["can use `native/src/hidden.rs`", "write `pub mod hidden;` in `native/src/lib.rs`"];
    check("import { never } from \"native.hidden\"\nfn main() end\n", &hidden);
    check(
        "import { add } from \"native\"\nconst three = add(1, 2)\nfn main() print(three) end\n",
        &["module `native` can't be used while compiling"],
    );

    let hint =
        ["depends on `add`, and the compiler can't see what that does", "write `/// luajoon: pure` above it in Rust"];
    check("import { add } from \"native\"\ncached fn three(): number return add(1, 2) end\nfn main() end\n", &hint);

    // What only Rust's compiler can know.
    let lib = dir.join("native/src/lib.rs");
    let code = std::fs::read_to_string(&lib).expect("the crate");
    std::fs::write(&lib, code.clone() + "pub fn wrong() -> f64 { \"text\" }\n").expect("write file");
    std::fs::write(dir.join("one.joon"), "import { add } from \"native\"\nfn main() print(add(1, 2)) end\n")
        .expect("write");
    expect(&dir, &["run", "one.joon"], false, &["mismatched types", "lib.rs:", "the Rust code doesn't compile"]);
    std::fs::write(&lib, code.clone() + "/// luajoon: slwo\npub fn wrong() {}\n").expect("write file");
    check(
        "import { wrong } from \"native\"\nfn main() end\n",
        &["LuaJoon only knows `/// luajoon: slow` and `/// luajoon: pure`"],
    );
    std::fs::write(&lib, code + "pub fn wrong( {}\n").expect("write file");
    check("import { add } from \"native\"\nfn main() end\n", &["lib.rs:", "this isn't Rust"]);
    std::fs::remove_file(dir.join("native/Cargo.toml")).expect("remove file");
    check(
        "import { add } from \"native\"\nfn main() end\n",
        &["there is no `native/Cargo.toml`", "cargo init --lib native"],
    );
}

#[cfg(feature = "serve")]
mod serve {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::process::{Child, Stdio};
    use std::time::{Duration, Instant};

    struct App(Child, u16);

    impl App {
        fn start(command: &mut Command) -> App {
            let mut server =
                command.args(["--listen", "0", "--threads", "1"]).stderr(Stdio::piped()).spawn().expect("start it");
            let mut lines = BufReader::new(server.stderr.take().expect("stderr")).lines();
            let mut seen = String::new();
            // Cargo says what it does before.
            let port = lines.by_ref().map_while(Result::ok).find_map(|line| {
                seen += &(line.clone() + "\n");
                line.split("http://127.0.0.1:").nth(1)?.split(' ').next()?.parse().ok()
            });
            std::thread::spawn(move || lines.for_each(drop));
            App(server, port.unwrap_or_else(|| panic!("it didn't start: {seen}")))
        }

        #[track_caller]
        fn expect(&self, path: &str, status: u16, wanted: &str) {
            let mut s = TcpStream::connect(("127.0.0.1", self.1)).expect("connect");
            write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").expect("send");
            let mut out = String::new();
            s.read_to_string(&mut out).expect("a response");
            assert!(out.starts_with(&format!("HTTP/1.1 {status} ")) && out.ends_with(wanted), "{path}: {out}");
        }
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn try_all(app: &App) {
        app.expect("/add/1/2.5", 200, "\r\n\r\n3.5");
        app.expect("/shout", 200, "\r\n\r\nHELLO!");
        std::thread::scope(|s| {
            let slow = s.spawn(|| app.expect("/doze/390", 200, "\r\n\r\nwoke after 390"));
            std::thread::sleep(Duration::from_millis(50));
            let begin = Instant::now();
            app.expect("/add/1/1", 200, "\r\n\r\n2");
            assert!(begin.elapsed() < Duration::from_millis(200) && !slow.is_finished(), "the slow one was in the way");
        });
        app.expect("/doze/401", 200, "\r\n\r\nlate 401");
        app.expect("/break", 500, "");
        app.expect("/block/30", 200, "blocked");
        app.expect("/add/2/2", 200, "\r\n\r\n4");
    }

    #[test]
    fn serves_with_rust() {
        let dir = copy("serves");
        let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
        try_all(&App::start(command.args(["serve", "app.joon"]).current_dir(&dir)));
    }

    #[test]
    fn makes_one_program() {
        if std::env::var_os("CI_PROGRAM").is_none() {
            eprintln!("skipped: this takes minutes, and only runs with CI_PROGRAM");
            return;
        }
        let dir = copy("program");
        // What Cargo made the last time is kept beside it, so that only what changed is
        // compiled again. GitHub keeps this directory between runs.
        let (made, kept) = (dir.join("target"), dir.with_file_name("native-program-target"));
        if kept.exists() {
            std::fs::rename(&kept, &made).expect("bring back what Cargo made");
        }
        expect(&dir, &["build", "--program", "app.joon", "-o", "made"], true, &["Made made/app"]);
        // One for the command line, with the same Rust.
        expect(&dir, &["build", "--program", "main.joon", "-o", "made"], true, &["Made made/main"]);
        let out = Command::new(dir.join("made/main")).current_dir("/").output().expect("run it");
        assert!(out.status.success(), "{out:?}");
        // It needs nothing else.
        let alone = dir.with_file_name("native-program-alone");
        std::fs::rename(dir.join("made/app"), &alone).expect("move");
        std::fs::rename(&made, &kept).expect("keep what Cargo made");
        std::fs::remove_dir_all(&dir).expect("remove the rest");
        try_all(&App::start(&mut Command::new(&alone)));
        let out = Command::new(&alone).arg("--nope").output().expect("run it");
        assert!(String::from_utf8_lossy(&out.stderr).contains("--shared-memory <MB>"), "{out:?}");
    }
}
