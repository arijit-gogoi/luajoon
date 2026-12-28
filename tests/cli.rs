//! Runs the `luajoon` command as a person or an agent would.

use std::path::PathBuf;
use std::process::{Command, Output};

/// A directory of its own, with these files in it.
fn dir(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("cli-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    for (path, text) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
        std::fs::write(path, text).expect("write file");
    }
    dir
}

fn luajoon(dir: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_luajoon")).args(args).current_dir(dir).output().expect("run luajoon")
}

/// What was printed, with the line endings and slashes that Linux has.
fn text(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).to_string();
    if cfg!(windows) {
        text.replace("\r\n", "\n").replace("a\\", "a/")
    } else {
        text
    }
}

const MAIN: &str = "import { args } from \"luajoon.std\"
import { twice } from \"lib.numbers\"
fn main()
  for _, a in ipairs(args()) do print(a) end
  print(twice(4))
  if #args() == 0 then error(\"no arguments\") end
end
";
const LIB: &str = "export fn twice(n: number): number\n  if n < 0 then error(\"negative\") end\n  return n * 2\nend\n";

#[test]
fn runs_a_program() {
    let dir = dir("run", &[("app/main.joon", MAIN), ("app/lib/numbers.joon", LIB)]);
    for lua in ["luajit", "lua5.4"] {
        let out = luajoon(&dir, &["run", "--lua", lua, "app/main.joon", "one", "--json", "--lua"]);
        assert_eq!(text(&out.stdout), "one\n--json\n--lua\n8\n", "{}", text(&out.stderr));
        assert!(out.status.success());
        // Bugs name the source file.
        let out = luajoon(&dir, &["run", "--lua", lua, "app/main.joon"]);
        let err = text(&out.stderr);
        assert!(err.starts_with("luajoon: app/main.joon:6: no arguments"), "{err}");
        assert_eq!(out.status.code(), Some(1));
    }
    let out = luajoon(&dir, &["run", "app/lib/numbers.joon"]);
    assert!(text(&out.stderr).contains("has no `fn main()` or test to run"));
    assert_eq!(out.status.code(), Some(1));
    let out = luajoon(&dir, &["run", "--lua", "no-such-lua", "app/main.joon"]);
    assert!(text(&out.stderr).contains("can't run `no-such-lua`"));
    // Nothing is left next to the program.
    assert_eq!(std::fs::read_dir(&dir).expect("the directory").count(), 1);
}

#[test]
fn traces_a_program() {
    let main = "import { logInfo, span } from \"luajoon.log\"
fn main()
  span(\"load\", fn() logInfo(\"loaded\", { n = 2 }) end)
  print(\"done\")
end
";
    let here = dir("trace", &[("main.joon", main)]);
    for lua in ["luajit", "lua5.4"] {
        for args in [["--lua", lua, "--trace"], ["--trace", "--lua", lua]] {
            let out = luajoon(&here, &[&["run"], &args[..], &["main.joon"]].concat());
            let err = text(&out.stderr);
            assert_eq!(text(&out.stdout), "done\n", "{err}");
            assert!(err.contains("Z  INFO  loaded  n=2  [main > load]\ntrace: main  "), "{err}");
            assert!(err.contains("\n  load  ") && err.ends_with("\n    info: loaded  n=2\n"), "{err}");
        }
    }
    let run = |name: &str, value: &str| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
        let out = command.args(["run", "main.joon"]).current_dir(&here).env(name, value).output().expect("run luajoon");
        text(&out.stderr)
    };
    assert_eq!(run("LUAJOON_LOG", "warning"), "");
    assert!(run("LUAJOON_LOG", "all").contains("LUAJOON_LOG can be debug, info, warning, error or none, not `all`"));
    assert!(run("LUAJOON_TRACE", "none/t.jsonl").contains("traces can't be written: none/t.jsonl"));
    run("LUAJOON_TRACE", "t.jsonl");
    run("LUAJOON_TRACE", "t.jsonl");
    let lines = std::fs::read_to_string(here.join("t.jsonl")).expect("traces");
    assert_eq!(lines.lines().filter(|l| l.starts_with("{\"resourceSpans\":[")).count(), 2, "{lines}");
}

/// `luajoon` has all that `luajoon.auth` needs. Another Lua takes it from the system.
#[cfg(all(feature = "serve", target_os = "linux"))]
#[test]
fn needs_no_libraries_for_passwords() {
    let broken = [("libcrypto.so", ""), ("libcrypto.so.3", ""), ("libcrypto.so.1.1", ""), ("libargon2.so.1", "")];
    let program = include_str!("luajit/auth.joon");
    let dir = dir("auth", &[&broken[..], &[("libargon2.so", ""), ("auth_test.joon", program)]].concat());
    let test = |lua: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
        command.arg("test").args(lua).current_dir(&dir).env("LD_LIBRARY_PATH", &dir);
        command.output().expect("run luajoon")
    };
    let here = test(&[]);
    assert!(here.status.success(), "{}", text(&here.stdout));
    let other = test(&["--lua", "luajit"]);
    assert!(text(&other.stdout).contains("OpenSSL's crypto library isn't installed"), "{}", text(&other.stdout));
}

/// The same tests of the clock as on other Luas, but on the server's scheduler and with its threads.
#[cfg(feature = "serve")]
#[test]
fn jumps_ahead_on_the_servers_lua() {
    // With this, `luajoon test` takes its own Lua.
    let here = |program: &str| format!("import {{ hashPassword }} from \"luajoon.auth\"\n{program}");
    let (basics, jobs) = (here(include_str!("run/test_clock.joon")), here(include_str!("luajit/clock_jobs.joon")));
    let out = luajoon(&dir("clock", &[("basics_test.joon", &basics), ("jobs_test.joon", &jobs)]), &["test"]);
    assert!(out.status.success(), "{}", text(&out.stdout));
}

/// What `build --program` makes, for the command line.
#[cfg(feature = "serve")]
#[test]
fn makes_a_program() {
    let tool = "import { args } from \"luajoon.std\"
import { twice } from \"lib.numbers\"
import { shout } from \"words\"
import { unused } from \"site\"
fn main()
  print(shout(args()[1] or \"nobody\"), io.read(\"*l\") or \"no input\", twice(4))
  if args()[2] == \"bug\" then error(\"broken\") end
  os.exit(3)
end
";
    let site = "import { serve, text } from \"luajoon.server\"
export fn unused() needs Fiber serve(fn(req) => text(200, \"hi\")) end
";
    let files = [
        ("app/tool.joon", tool),
        ("app/site.joon", site),
        ("app/lib/numbers.joon", LIB),
        ("app/words.d.joon", "extern module \"words\"\n  fn shout(text: string): string\nend\n"),
        ("app/words.lua", "return { shout = function(text) return text:upper() .. \"!\" end }\n"),
        ("app/loop.joon", "import { now } from \"luv\"\nfn main() print(now()) end\n"),
        ("app/luv.d.joon", "extern module \"luv\"\n  fn now(): number\nend\n"),
        ("app/other.joon", "import { now } from \"elsewhere\"\nfn main() print(now()) end\n"),
        ("app/elsewhere.d.joon", "extern module \"elsewhere\"\n  fn now(): number\nend\n"),
        ("app/notes.joon", "fn main() end\n"),
        ("notes", "to do\n"),
    ];
    let dir = dir("program", &files);
    let make = |file: &str| {
        let out = luajoon(&dir, &["build", "--program", file]);
        (out.status.success(), text(&out.stderr))
    };
    // Twice, since the second one takes the place of the first.
    for _ in 0..2 {
        assert_eq!(make("app/tool.joon"), (true, "Made tool\n".to_string()));
    }
    // It needs nothing of what it was made from, and no Lua.
    let alone = dir.join("elsewhere");
    std::fs::rename(dir.join("tool"), &alone).expect("move");
    std::fs::remove_file(dir.join("app/words.lua")).expect("remove file");
    let run = |args: &[&str]| {
        let mut command = Command::new(&alone);
        command.args(args).current_dir(dir.join("app")).env("PATH", "").stdin(std::process::Stdio::null());
        command.output().expect("run the program")
    };
    let out = run(&["--help"]);
    assert_eq!((text(&out.stdout).as_str(), out.status.code()), ("--HELP!\tno input\t8\n", Some(3)), "{out:?}");
    let out = run(&["é", "bug"]);
    assert!(text(&out.stderr).starts_with("luajoon: app/tool.joon:7: broken\n"), "{out:?}");
    assert_eq!(out.status.code(), Some(1));

    let (made, why) = make("app/loop.joon");
    assert!(!made && why.contains("has no `luv`") && !dir.join("loop").exists(), "{why}");
    let (made, why) = make("app/other.joon");
    assert!(made && why.contains("`elsewhere` isn't in the program, since there is no `app/elsewhere.lua`"), "{why}");
    let (made, why) = make("app/notes.joon");
    assert!(!made && why.contains("`notes`: it exists and isn't a program"), "{why}");
    assert_eq!(std::fs::read_to_string(dir.join("notes")).expect("the notes"), "to do\n");
}

/// Databases that change while a program runs, which a server's connections would miss.
#[cfg(feature = "serve")]
#[test]
fn programs_close_their_databases() {
    let programs = [
        ("migrations.joon", include_str!("luajit/migrations.joon")),
        ("upgrade.joon", include_str!("luajit/upgrade.joon")),
    ];
    let dir = dir("program-databases", &programs);
    let from = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/luajit");
    for (file, _) in programs {
        let out = luajoon(&dir, &["build", "--program", &from.join(file).display().to_string()]);
        assert!(out.status.success(), "{}", text(&out.stderr));
        let out = Command::new(dir.join(file.trim_end_matches(".joon"))).current_dir(&dir).output().expect("run it");
        assert!(out.status.success(), "{file}: {}", text(&out.stderr));
    }
}

/// Its test needs the pictures of the server, but none.
#[cfg(feature = "serve")]
#[test]
fn album_example() {
    let out = luajoon(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/album"), &["test"]);
    assert!(out.status.success(), "{}", text(&out.stdout));
    let main = "import { newUpload } from \"luajoon.files\"\nfn main() newUpload(\"a\", \"b\", \"c\") end\n";
    let out = luajoon(&dir("files-elsewhere", &[("main.joon", main)]), &["run", "--lua", "luajit", "main.joon"]);
    assert!(
        text(&out.stderr).contains("works in `luajoon serve`, `run` and `test`, but not here"),
        "{}",
        text(&out.stderr)
    );
}

/// Its tests make files, so they run in a directory of their own.
#[cfg(all(unix, feature = "serve"))]
#[test]
fn runs_other_programs() {
    let show = "import { CommandError, run } from \"luajoon.process\"
fn main()
  print(\"first\")
  match run(\"sh\", { \"-c\", \"read x; echo got $x; echo oh >&2; exit 4\" }, { show = true }) {
    Ok => nil,
    CommandError e => print(e.message .. e.out),
  }
end
";
    let dir = dir("process", &[("test.joon", include_str!("process/test.joon")), ("show.joon", show)]);
    let out = luajoon(&dir, &["test"]);
    assert!(out.status.success(), "{}", text(&out.stdout));

    std::fs::write(dir.join("input"), "hey\n").expect("write file");
    let input = std::fs::File::open(dir.join("input")).expect("the input");
    let mut command = Command::new(env!("CARGO_BIN_EXE_luajoon"));
    let out = command.args(["run", "show.joon"]).current_dir(&dir).stdin(input).output().expect("run luajoon");
    assert_eq!(text(&out.stdout), "first\ngot hey\n`sh` ended with status 4\n");
    assert_eq!(text(&out.stderr), "oh\n");

    let out = luajoon(&dir, &["run", "--lua", "luajit", "show.joon"]);
    assert!(text(&out.stderr).contains("`run` works in `luajoon run`, `test` and `serve`"), "{}", text(&out.stderr));
}

/// The task runner as one file, which stops its commands and gives back its lock on Ctrl+C.
#[cfg(all(unix, feature = "serve"))]
#[test]
fn makes_a_task_runner() {
    let list = "task hello\n  run echo \"hi there\"\ntask bad\n  needs hello\n  run echo no; exit 3\n";
    let long = "task long\n  run echo > begun; sleep 1; echo > ended\n";
    let dir = dir("tasks", &[("list.tasks", list), ("long.tasks", long)]);
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/tasks");
    let to = dir.to_str().expect("a path");
    let out = luajoon(&example, &["build", "--program", "main.joon", "-o", to]);
    assert!(out.status.success(), "{}", text(&out.stderr));

    let run = |args: &[&str]| Command::new(dir.join("main")).args(args).current_dir(&dir).output().expect("run it");
    let out = run(&["list.tasks", "hello"]);
    assert!(out.status.success() && text(&out.stdout).contains("hi there"), "{out:?}");
    let out = run(&["list.tasks"]);
    let said = text(&out.stdout);
    assert!(out.status.code() == Some(1) && said.contains("= hello") && said.contains("exit code 3"), "{out:?}");

    let mut busy = Command::new(dir.join("main")).arg("long.tasks").current_dir(&dir).spawn().expect("start it");
    let begin = std::time::Instant::now();
    while !dir.join("begun").exists() {
        assert!(begin.elapsed().as_secs() < 20, "it didn't begin");
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(text(&run(&["long.tasks"]).stdout).contains("another run is busy"));
    let stopped = Command::new("kill").args(["-INT", &busy.id().to_string()]).status().expect("run kill");
    assert!(stopped.success());
    assert_eq!(busy.wait().expect("wait").code(), Some(130));
    assert!(!dir.join("long.tasks.lock").exists());
    std::thread::sleep(std::time::Duration::from_millis(1200));
    assert!(!dir.join("ended").exists());
}

#[test]
fn runs_tests() {
    let named = "fn twice(n: number): number return n * 2 end\n\ntest \"twice\"\n  assert(twice(2) == 4)\nend\n\n\
        test \"one that says something\"\n  print(\"anything\")\nend\n";
    let files = [
        ("test.joon", named),
        ("a/list_test.joon", "fn main()\n  assert(1 + 1 == 2)\n  print(\"anything\")\nend\n"),
        ("a/main.joon", "fn main() error(\"not a test\") end\n"),
        ("build/test.joon", "not even LuaJoon"),
    ];
    let here = dir("tests-pass", &files);
    let out = luajoon(&here, &["test"]);
    assert_eq!(text(&out.stdout), "ok      a/list_test.joon\nok      test.joon\n3 passed, 0 failed\n");
    assert!(out.status.success());
    let out = luajoon(&here, &["run", "test.joon"]);
    assert_eq!(text(&out.stdout), "ok      twice\nanything\nok      one that says something\n2 passed, 0 failed\n");

    let files = [
        ("bug_test.joon", "fn main()\n  print(1)\n  error(\"boom\")\nend\n"),
        ("type_test.joon", "fn main()\n  local a: string = 1\nend\n"),
        ("wrong_test.joon", "fn main()\n  local n = 1\n  assert(n + 1 == 3)\nend\n"),
    ];
    let here = dir("tests-fail", &files);
    for (file, expected) in [
        ("bug_test.joon", "bug_test.joon:3: boom"),
        ("type_test.joon", "type_test.joon:2:21: error: expected `string`, found `number`"),
        ("wrong_test.joon", "wrong_test.joon:3: this isn't true: n + 1 == 3\n    left: 2\n    right: 3\n"),
    ] {
        let out = luajoon(&here, &["test", file]);
        let shown = text(&out.stdout);
        assert!(shown.starts_with(&format!("FAILED  {file}\n")) && shown.contains(expected), "{shown}");
        assert!(shown.ends_with("0 passed, 1 failed\n"), "{shown}");
        assert_eq!(out.status.code(), Some(1));
    }
    let out = luajoon(&dir("tests-none", &[("main.joon", "")]), &["test"]);
    assert_eq!(out.status.code(), Some(2));
}

/// One that fails doesn't stop the others, and says which values it had.
#[test]
fn explains_failed_tests() {
    let source = r#"import { all, sleep } from "luajoon.std"
import { reveal, secret } from "luajoon.config"
import { printed } from "luajoon.testing"

record Order { id: number, state: string }
error Gone { id: number }

fn check(n: number)
  assert(n > 3, "too few")
end

fn find(id: number): Order fails Gone
  if id > 1 then fail Gone { id = id } end
  return Order { id = id, state = "paid" }
end

test "values"
  local order = Order { id = 7, state = "draft" }
  assert(order.id == 7 and order.state == "paid")
end

test "helper" check(3) end

test "record"
  local order = find(1) expect "an order"
  local other = Order { id = 1, state = "paid" }
  assert(order == other)
end

test "one of several at once"
  all({ fn() sleep(1) end, fn() assert(not true) end })
end

test "an error" find(2) expect "the order" end

test "output"
  assert(printed(fn() for i = 1, 3 do print(i) end end) == "1\n3\n3\n")
end

test "nothing"
  local names: {[string]: string} = {}
  assert(names.ann)
end

test "secret"
  local key = secret("hunter22")
  assert(reveal(key) == "x")
end

test "fine" assert(1 == 1) end
"#;
    let here = dir("tests-explain", &[("test.joon", source)]);
    for lua in ["luajit", "lua5.4"] {
        let out = luajoon(&here, &["test", "--lua", lua]);
        let shown = text(&out.stdout);
        for expected in [
            "FAILED  values\n    test.joon:19: this isn't true: order.state == \"paid\"\n      left: \"draft\"\n      right: \"paid\"\n",
            "FAILED  helper\n    test.joon:9: too few: this isn't true: n > 3\n      left: 3\n      right: 3\n    called at test.joon:22\n",
            "      left: { id = 1, state = \"paid\" }\n      right: { id = 1, state = \"paid\" }\n      they hold the same, but are two tables",
            "test.joon:31: this isn't true: not true\n",
            "the order: test/Gone { id = 2 }",
            "      line 2 is the first that differs:\n        left: \"2\"\n        right: \"3\"\n",
            "test.joon:42: this isn't true: names.ann\n      it is nil\n",
            "  ok      fine\n",
        ] {
            assert!(shown.contains(expected), "{lua}: {expected}\n{shown}");
        }
        assert!(shown.ends_with("  ok      fine\n1 passed, 8 failed\n"), "{shown}");
        assert!(!shown.contains("hunter22"), "{shown}");
        assert_eq!(out.status.code(), Some(1));
    }
}

/// A failed test that made up its data says how to get the same again.
#[test]
fn repeats_made_up_data() {
    let source = "import { forAll } from \"luajoon.samples\"\nfn main()\n  forAll(fn(names: string[], n: number) => #names < 2 or n < 9)\nend\n";
    let here = dir("tests-seed", &[("test.joon", source)]);
    let first = text(&luajoon(&here, &["test"]).stdout);
    assert!(first.contains("test.joon:3: `forAll` found something that breaks this, after "), "{first}");
    assert!(first.contains("\n    names = { \"\", \"\" }\n    n = 9\n  it gave false\n"), "{first}");
    let seed = first.split("luajoon test --seed ").nth(1).and_then(|s| s.lines().next()).expect("a seed");
    for lua in ["luajit", "lua5.4"] {
        let again = text(&luajoon(&here, &["test", "--seed", seed, "--lua", lua]).stdout);
        let shown = |s: &str| s.lines().take(6).map(str::to_string).collect::<Vec<_>>();
        assert_eq!(shown(&again), shown(&first), "{lua}");
    }
    assert_eq!(luajoon(&here, &["test", "--seed", "x"]).status.code(), Some(2));
}

#[test]
fn measures_and_compares() {
    let program = |n: u32| {
        format!(
            "import {{ bench }} from \"luajoon.bench\"
fn main()
  local xs: string[] = {{}}
  for i = 1, {n} do table.insert(xs, tostring(i)) end
  print(\"not shown\")
  bench(\"join\", fn() => table.concat(xs, \",\"))
end
"
        )
    };
    let here = dir("bench", &[("a/join_bench.joon", &program(2000)), ("main.joon", "fn main() end\n")]);
    let out = luajoon(&here, &["bench", "--save"]);
    let shown = text(&out.stdout);
    assert!(out.status.success(), "{shown}");
    let lines: Vec<&str> = shown.lines().collect();
    assert_eq!(lines[0], "a/join_bench.joon");
    assert!(lines[1].starts_with("  join  luajit  ") && lines[1].contains("s ±"), "{shown}");
    assert!(lines[2].starts_with("        lua5.4  ") && !shown.contains("not shown"), "{shown}");
    let saved = || std::fs::read_to_string(here.join("a/join_bench.saved.json")).expect("saved results");
    let first = saved();

    // Ten times less work, which no noise can hide.
    std::fs::write(here.join("a/join_bench.joon"), program(200)).expect("write file");
    let out = luajoon(&here, &["bench", "--lua", "luajit", "--json", "--save", "a/join_bench.joon"]);
    let json = text(&out.stdout);
    assert!(json.starts_with("{\"ok\":true,\"results\":[{\"file\":\"a/join_bench.joon\",\"name\":\"join\""), "{json}");
    assert!(json.ends_with("\"change\":\"faster\"}],\"problems\":[]}\n"), "{json}");
    // Only LuaJIT was measured again.
    let other = |all: &str| all.lines().find(|l| l.contains("lua5.4")).map(|l| l.trim_end_matches(',').to_string());
    assert!(saved() != first && other(&saved()).is_some() && other(&saved()) == other(&first));
}

#[test]
fn explains_failed_benchmarks() {
    let files = [
        ("bug_bench.joon", "fn main()\n  error(\"boom\")\nend\n"),
        ("none_bench.joon", "fn main() end\n"),
        ("old_bench.joon", "fn main() end\n"),
        ("old_bench.saved.json", "{}{"),
        ("type_bench.joon", "fn main()\n  local a: string = 1\nend\n"),
    ];
    let here = dir("bench-fail", &files);
    for (file, expected) in [
        ("bug_bench.joon", "bug_bench.joon:2: boom"),
        ("none_bench.joon", "it measures nothing; call `bench` from \"luajoon.bench\""),
        ("old_bench.joon", "`old_bench.saved.json` isn't something that `luajoon bench --save` wrote"),
        ("type_bench.joon", "type_bench.joon:2:21: error: expected `string`, found `number`"),
    ] {
        let out = luajoon(&here, &["bench", file]);
        let shown = text(&out.stdout);
        assert!(shown.starts_with(&format!("FAILED  {file}\n")) && shown.contains(expected), "{shown}");
        assert_eq!(out.status.code(), Some(1));
    }
    assert_eq!(luajoon(&dir("bench-none", &[("main.joon", "")]), &["bench"]).status.code(), Some(2));
    assert_eq!(luajoon(&here, &["bench", "--fast"]).status.code(), Some(2));
}

#[test]
fn writes_errors_as_json() {
    let bad = "fn f(x: string)\n  f(\n    1)\n  g(x)\nend\n";
    let here = dir("json", &[("bad.joon", bad), ("good.joon", "fn main() end\n")]);
    let out = luajoon(&here, &["check", "--json", "bad.joon"]);
    let expected = concat!(
        r#"{"ok":false,"problems":["#,
        r#"{"severity":"error","message":"expected `string`, found `number`","notes":[],"#,
        r#""file":"bad.joon","line":3,"column":5,"endLine":3,"endColumn":6},"#,
        r#"{"severity":"error","message":"`g` isn't defined","notes":[],"#,
        r#""file":"bad.joon","line":4,"column":3,"endLine":4,"endColumn":4}]}"#,
        "\n"
    );
    assert_eq!(text(&out.stdout), expected);
    assert_eq!((text(&out.stderr).as_str(), out.status.code()), ("", Some(1)));
    let out = luajoon(&here, &["check", "good.joon", "--json"]);
    assert_eq!(text(&out.stdout), "{\"ok\":true,\"problems\":[]}\n");
    let out = luajoon(&here, &["check", "--json", "missing.joon"]);
    assert!(text(&out.stdout).contains("can't read `missing.joon`"));
    // Several files at once, with one count.
    let out = luajoon(&here, &["check", "good.joon", "bad.joon", "bad.joon"]);
    assert!(text(&out.stderr).ends_with("2 errors\n"));
    let many = dir("many", &[("many.joon", &format!("fn f()\n{}end\n", "  g()\n".repeat(60)))]);
    let err = text(&luajoon(&many, &["check", "many.joon"]).stderr);
    assert!(err.ends_with("60 errors, of which the first 50 are shown\n") && !err.contains("many.joon:52:"), "{err}");
}

#[test]
fn explains_itself() {
    let here = dir("doc", &[("x", "")]);
    assert!(text(&luajoon(&here, &["guide"]).stdout).starts_with("# Writing LuaJoon"));
    assert!(text(&luajoon(&here, &["doc"]).stdout).contains("luajoon.fs, unstable: FsError, readFile"));
    assert!(text(&luajoon(&here, &["doc", "readFile"]).stdout).contains("import { readFile } from \"luajoon.fs\""));
    assert_eq!(luajoon(&here, &["doc", "nothing"]).status.code(), Some(1));
    assert_eq!(luajoon(&here, &["compile"]).status.code(), Some(2));
}

#[test]
fn strict_fails_for_warnings() {
    let app = "import { Html } from \"luajoon.html\"\nstyles Card from \"card.css\"\n\
        fn page(): Html return <p class={Card.box}>a</p> end\nfn main() print(page()) end\n";
    let here = dir("strict", &[("main.joon", app), ("card.css", ".box { color: red }\n.old { color: blue }\n")]);
    let out = luajoon(&here, &["check", "main.joon"]);
    let shown = text(&out.stderr);
    assert!(out.status.success() && shown.contains("card.css:2:2: warning: nothing uses the class `old`"), "{shown}");

    let out = luajoon(&here, &["check", "--strict", "main.joon"]);
    let shown = text(&out.stderr);
    assert!(shown.ends_with("\n1 warning, which `--strict` treats as errors\n"), "{shown}");
    assert_eq!(out.status.code(), Some(1));
    let out = luajoon(&here, &["check", "--strict", "--json", "main.joon"]);
    assert!(text(&out.stdout).starts_with(r#"{"ok":false,"problems":[{"severity":"warning""#));

    assert_eq!(luajoon(&here, &["build", "main.joon", "--strict"]).status.code(), Some(1));
    assert!(!here.join("build").exists());
    std::fs::write(here.join("card.css"), ".box { color: red }\n").expect("write file");
    assert!(luajoon(&here, &["check", "--strict", "main.joon"]).status.success());
    assert!(luajoon(&here, &["build", "--strict", "main.joon"]).status.success());
    assert!(here.join("build/main.lua").exists());
}

#[cfg(feature = "serve")]
#[test]
fn migrates_a_file() {
    let here = dir(
        "migrate",
        &[("later/3_c.sql", "DROP TABLE a;\nDROP TABLE c;\n"), ("later/4_d.sql", "CREATE TABL d (x);\n")],
    );
    let run = |args: &[&str]| -> String {
        let out = luajoon(&here, args);
        let all = text(&out.stdout) + &text(&out.stderr);
        // Without how long it took.
        all.lines().map(|l| l.split(" (").next().unwrap_or(l).to_string() + "\n").collect()
    };
    let write = |name: &str, sql: &str| std::fs::write(here.join("migrations").join(name), sql).expect("write");
    assert_eq!(run(&["migrate", "add", "make", "a", "-s"]), "Creating migrations/0001_make_a.sql\n");
    write("0001_make_a.sql", "CREATE TABLE a (id INTEGER PRIMARY KEY);\nCREATE TABLE c (a REFERENCES a);\n");
    assert_eq!(
        run(&["migrate", "add", "b", "-r"]),
        "Creating migrations/0002_b.up.sql\nCreating migrations/0002_b.down.sql\n"
    );
    write("0002_b.up.sql", "CREATE TABLE b (id INTEGER PRIMARY KEY);\n");
    write("0002_b.down.sql", "DROP TABLE b;\n");
    let on = ["-D", "sqlite:app.db"];
    let missing = "error: there is no file `app.db`; `luajoon database setup` makes it\n";
    assert_eq!(run(&["migrate", "run", on[0], on[1]]), missing);
    assert_eq!(
        run(&["database", "setup", on[0], on[1]]),
        "Created `app.db`\n2 migrations to run on `app.db`:\n  1 make a\n  2 b\nApplied 1/migrate make a\nApplied 2/migrate b\n"
    );
    assert_eq!(
        run(&["migrate", "revert", on[0], on[1]]),
        "1 migration to undo on `app.db`:\n  2 b\nApplied 2/revert b\n"
    );
    let stuck = "error: migration 1\n";
    assert_eq!(run(&["migrate", "revert", on[0], on[1]]), stuck);
    // One that drops what others refer to, and one that can't be read, which only stops itself.
    std::fs::rename(here.join("later/3_c.sql"), here.join("migrations/3_c.sql")).expect("move");
    let shown = run(&["migrate", "run", "--dry-run", on[0], on[1]]);
    assert!(shown.contains("careful: it drops `a` while other rows refer to it"), "{shown}");
    std::fs::rename(here.join("later/4_d.sql"), here.join("migrations/4_d.sql")).expect("move");
    assert!(run(&["migrate", "run", on[0], on[1]]).starts_with("error: migrations/4_d.sql:1:"));
    let done = run(&["migrate", "run", "--target-version", "3", on[0], on[1]]);
    assert!(done.ends_with("Applied 2/migrate b\nApplied 3/migrate c\n"), "{done}");
    write("0001_make_a.sql", "CREATE TABLE a (id INTEGER PRIMARY KEY, x TEXT);\nCREATE TABLE c (a REFERENCES a);\n");
    assert!(run(&["migrate", "run", on[0], on[1]]).starts_with("error: migration 1\n"));
    assert!(run(&["migrate", "info", on[0], on[1]]).starts_with("1/installed\n    ran with: "));
    assert_eq!(run(&["database", "drop", "-y", on[0], on[1]]), "Deleted `app.db`\n");
    assert!(run(&["migrate", "run"]).starts_with("error: which database?"));
}

/// `tests/run/chains.joon` has what they do. This is only about how.
#[test]
fn writes_chains_as_loops() {
    let source = "fn twice(n: number): number return n * 2 end
fn main()
  local xs = { 1, 2, 3 }
  local a = xs:filter(fn(x) => x > 1):map(fn(x) => x + 1)
  local b = xs:iter():map(twice):toList()
  for x in xs:iter():take(2) do print(x) end
  local c = xs:map(twice):filter(fn(x) => x > 2)
  print(#a, #b, #c)
end
";
    let dir = dir("chains", &[("main.joon", source)]);
    assert!(luajoon(&dir, &["build", "main.joon"]).status.success());
    let lua = std::fs::read_to_string(dir.join("build/main.lua")).expect("the output");
    let calls: Vec<bool> = lua.lines().map(|l| l.contains(".list.") || l.contains(".iterator.")).collect();
    // `twice` might do anything, so on a list it has to end before the next step begins.
    assert_eq!(calls.iter().filter(|c| **c).count(), 1, "{lua}");
    assert!(calls[6], "{lua}");
}

/// tests/modules/api/main.joon asks the program with the client that its description gives.
#[test]
fn describes_an_api() {
    let api = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/modules/api");
    let out = luajoon(&api, &["openapi", "app.joon"]);
    let expected = std::fs::read_to_string(api.join("own.openapi.json")).expect("a description");
    assert_eq!(text(&out.stdout), expected, "`luajoon openapi app.joon > own.openapi.json` writes it anew");
    assert_eq!(
        text(&out.stderr),
        "note: left out 2 lines of a `route` for pages, which answer with HTML or the like\n\n"
    );
}

#[test]
fn says_what_a_description_lacks() {
    let app = r#"import { decode, JsonError, Problem } from "luajoon.json"
import { json, openapi, Request, Response } from "luajoon.server"

fn again(n: number): Response
  if n > 3 then return json(200, n) end
  return again(n + 1)
end

fn wrong(problems: Problem[]): Response return json(400, problems) end

fn answer(req: Request): Response needs Fiber
  return route req {
    GET "/a/:id(integer)" => again(1),
    GET "/a/:name" => json(200, name),
    POST "/b" => match decode(req.body) { Ok v => json(200, v), JsonError e => wrong(e.problems) },
    GET "/api" => openapi(),
  }
end

fn main()
  print(answer(Request { method = "GET", path = "/api", query = {}, headers = {}, body = "" }).status)
end
"#;
    let dir = dir("cli-lacks", &[("main.joon", app), ("none.joon", "fn main() end\n")]);
    let out = luajoon(&dir, &["openapi", "main.joon"]);
    let (shown, said) = (text(&out.stdout), text(&out.stderr));
    assert!(said.contains("main.joon:15:61: warning: the description can't say what this is"), "{said}");
    assert!(said.contains("main.joon:14:9: warning: OpenAPI can't tell this from another path"), "{said}");
    assert!(shown.contains("\"/a/{id}\"") && !shown.contains("{name}"), "{shown}");
    assert!(shown.contains("\"Problem\"") && shown.contains("\"operationId\": \"postB\""), "{shown}");
    // They matter to a program only if it answers with its description.
    let strict = luajoon(&dir, &["check", "--strict", "main.joon"]);
    assert!(!strict.status.success() && text(&strict.stderr).contains("2 warnings"), "{}", text(&strict.stderr));
    let none = luajoon(&dir, &["openapi", "none.joon"]);
    assert!(text(&none.stderr).contains("no request gets to a `route`"), "{}", text(&none.stderr));
}
