//! Runs the programs under `tests/`:
//!
//! - `reject/*.joon` must fail to compile. `--! text` on a line expects an
//!   error there containing `text`, and there must be no others.
//! - `syntax/*.joon` do the same for syntax errors, one per file.
//! - `run/*.joon` and `modules/*/main.joon` must compile and end well, on both LuaJIT and
//!   Lua 5.4. They check themselves with `assert`, so they print nothing, and each `assert`
//!   must run at least once.
//! - `loops/main.joon` compiles, and `--~ text` on a line expects a warning there that contains `text`.
//! - `luajit/*.joon` do the same on LuaJIT only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use luajoon::project::{compile, compile_warning, RUNTIME};

// Windows looks for `lua5.4.exe` only if it is asked to.
const TARGETS: [&str; 2] = ["luajit", if cfg!(windows) { "lua5.4.exe" } else { "lua5.4" }];

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn joon_files(dir: &str) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = fs::read_dir(root().join("tests").join(dir))
        .expect("test directory")
        .map(|e| e.expect("entry").path())
        .filter(|p| p.extension().is_some_and(|x| x == "joon"))
        .collect();
    files.sort();
    assert!(!files.is_empty());
    files
}

fn read(p: &Path) -> Option<String> {
    fs::read_to_string(p).ok()
}

fn out_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
    fs::write(path, text).expect("write file");
}

/// Compile, then run on every target.
fn run_program(entry: &Path, name: &str) {
    run_program_on(&TARGETS, entry, name);
}

fn run_program_on(targets: &[&str], entry: &Path, name: &str) {
    let modules = compile(entry, &read).unwrap_or_else(|e| panic!("{name}:\n{}", e.join("\n")));
    let dir = out_dir(name);
    for m in &modules {
        write(&dir, &m.path, &m.lua);
    }
    for (path, text) in RUNTIME {
        write(&dir, path, text);
    }
    write(&dir, "watch.lua", include_str!("watch.lua"));
    let main = format!("{}.lua", entry.file_stem().and_then(|s| s.to_str()).expect("a name"));
    // Without luv, programs fall back to a scheduler in plain Lua.
    for (lua, luv) in targets.iter().flat_map(|t| [(t, true), (t, false)]) {
        // Tests may add Lua modules of their own next to the program.
        let path = format!("./?.lua;./?/init.lua;{}/?.lua", entry.parent().expect("a parent").display());
        let mut command = Command::new(lua);
        if !luv {
            command.env("LUA_CPATH", "./none/?.so");
        }
        let out = command
            .args(["watch.lua", &main, "one", "two words"])
            .env("LUA_PATH", path)
            .current_dir(&dir)
            .output()
            .unwrap_or_else(|e| panic!("can't run {lua}: {e}"));
        let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        // Named tests say how each of them went.
        let quiet = match modules.iter().any(|m| m.tests) {
            true => text.lines().all(|l| l.starts_with("ok      ") || l.ends_with(" passed, 0 failed")),
            false => text.is_empty(),
        };
        assert!(out.status.success() && quiet, "{name} on {lua}, luv: {luv}\n{text}");
    }
}

/// Whether a line of a message quotes the source, as in ` 12 | code`.
fn quoted(line: &str) -> bool {
    line.split_once(" |").is_some_and(|(n, _)| n.chars().all(|c| c == ' ' || c.is_ascii_digit()))
}

/// Compare the errors for a file with its `--!` comments.
fn check_rejected(entry: &Path) -> Vec<String> {
    let name = entry.file_name().and_then(|n| n.to_str()).expect("a name").to_string();
    let text = read(entry).expect("source");
    let mut expected: Vec<(usize, &str)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        expected.extend(line.split("--!").skip(1).map(|m| (i + 1, m.trim())));
    }
    let errors = compile(entry, &read).err().unwrap_or_default();
    let mut problems = Vec::new();
    for e in &errors {
        let line: usize =
            e.split(".joon:").nth(1).and_then(|r| r.split(':').next()).and_then(|n| n.parse().ok()).unwrap_or(0);
        // Leave out the quoted source, which includes the comments.
        let text: String = e.lines().filter(|l| !quoted(l)).collect();
        match expected.iter().position(|(l, m)| *l == line && text.contains(m)) {
            Some(i) => drop(expected.remove(i)),
            None => problems.push(format!("{name}: unexpected\n{e}")),
        }
    }
    problems.extend(expected.iter().map(|(l, m)| format!("{name}:{l}: expected an error with: {m}\n")));
    problems
}

#[test]
fn rejects_programs() {
    let problems: Vec<String> =
        joon_files("reject").iter().chain(&joon_files("syntax")).flat_map(|f| check_rejected(f)).collect();
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn runs_programs() {
    for f in joon_files("run") {
        let stem = f.file_stem().and_then(|s| s.to_str()).expect("a name").to_string();
        run_program(&f, &stem);
    }
}

#[test]
fn runs_luajit_programs() {
    for f in joon_files("luajit") {
        let stem = f.file_stem().and_then(|s| s.to_str()).expect("a name").to_string();
        run_program_on(&["luajit"], &f, &stem);
    }
}

/// The example's tests replace its shell, files and clock with fakes.
#[test]
fn task_runner_example() {
    let dir = root().join("examples/tasks");
    run_program(&dir.join("test.joon"), "example-tasks");
    compile(&dir.join("main.joon"), &read).unwrap_or_else(|e| panic!("{}", e.join("\n")));
}

/// The web app's tests call it without nginx; `openresty.rs` runs the rest.
#[test]
fn links_example() {
    run_program(&root().join("examples/links/test.joon"), "example-links");
}

/// The bookmark manager's tests keep everything in memory.
#[test]
fn bookmarks_example() {
    run_program_on(&["luajit"], &root().join("examples/bookmarks/test.joon"), "example-bookmarks");
}

/// The poll's tests keep it in a table.
#[test]
fn poll_example() {
    run_program_on(&["luajit"], &root().join("examples/poll/test.joon"), "example-poll");
}

/// The lessons' tests play them from start to finish.
#[test]
fn goat_example() {
    run_program_on(&["luajit"], &root().join("examples/goat/test.joon"), "example-goat");
}

#[test]
fn runs_programs_with_several_modules() {
    for dir in fs::read_dir(root().join("tests/modules")).expect("modules") {
        let dir = dir.expect("entry").path();
        let name = format!("modules-{}", dir.file_name().and_then(|n| n.to_str()).expect("a name"));
        run_program(&dir.join("main.joon"), &name);
    }
}

/// Every example in the guide compiles, and what it asserts is true.
#[test]
fn guide_examples() {
    document_examples("GUIDE.md", "guide");
}

/// The same for those in the spec that are marked as `joon`.
#[test]
fn spec_examples() {
    document_examples("SPEC.md", "spec");
}

fn document_examples(file: &str, name: &str) {
    let document = read(&root().join("docs").join(file)).expect("document");
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("{name}-source"));
    // The language of each block, and what is in it.
    let blocks: Vec<(&str, &str)> = document
        .split("\n```")
        .skip(1)
        .step_by(2)
        .filter_map(|b| b.split_once('\n'))
        .filter(|(lang, _)| matches!(*lang, "joon" | "lua" | "rust" | "sql"))
        .collect();
    assert!(blocks.len() >= 8, "{file}");
    for (i, (lang, block)) in blocks.iter().enumerate() {
        if let Some(path) = block.strip_prefix("// file: ").and_then(|b| b.split(',').next()) {
            write(&dir, path, block);
            write(&dir, "native/src/lib.rs", "pub mod words;\n");
            write(&dir, "native/Cargo.toml", "[package]\nname = \"native\"\n");
            continue;
        }
        let named = block.strip_prefix("-- file: ").and_then(|b| b.lines().next());
        write(&dir, named.unwrap_or("only.joon"), &format!("{block}\n"));
        let path = dir.join(named.unwrap_or("only.joon"));
        if block.contains("luajoon.bench") || block.contains("from \"native.") || block.contains(" args()") {
            // It prints how long something took, or needs Cargo, as in native.rs, or a file to read.
            compile(&path, &read).unwrap_or_else(|e| panic!("{}", e.join("\n")));
        } else if block.contains("luajoon.sqlite") {
            run_program_on(&["luajit"], &path, &format!("{name}-{i}"));
        } else if *lang == "joon" && (block.contains("fn main()") || block.contains("\ntest \"")) {
            run_program(&path, &format!("{name}-{i}"));
        }
    }
}

/// The example from the spec compiles to exactly the Lua shown there.
#[test]
fn spec_example() {
    let spec = read(&root().join("docs/SPEC.md")).expect("spec");
    let block = |after: &str, n: usize| -> String {
        let rest = &spec[spec.find(after).expect("heading")..];
        rest.split("```").nth(n * 2 + 1).expect("code block").to_string()
    };
    let strip = |s: String, lang: &str| s.strip_prefix(lang).unwrap_or(&s).trim_start_matches('\n').to_string();
    let source = |p: &Path| match p.to_str() {
        Some("users.joon") => Some(strip(block("### users.joon", 0), "")),
        Some("main.joon") => Some(strip(block("### main.joon", 0), "")),
        _ => None,
    };
    let out = compile(Path::new("main.joon"), &source).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    assert_eq!(out[0].path, "users.lua");
    assert_eq!(out[0].lua, strip(block("### users.joon", 1), "lua"));
    assert_eq!(out[1].path, "main.lua");
    assert_eq!(out[1].lua, strip(block("### main.joon", 1), "lua"));
}

/// Lua's messages name the line of the `.joon` file, because lines are kept.
#[test]
fn defects_point_at_the_source_line() {
    let source = "fn main()\n  local xs: string[] = {}\n\n  -- a comment\n  error(\"boom\")\nend\n";
    let modules = compile(Path::new("main.joon"), &|_| Some(source.to_string())).expect("compiles");
    let dir = out_dir("defect");
    write(&dir, "main.lua", &modules[0].lua);
    for (path, text) in RUNTIME {
        write(&dir, path, text);
    }
    for lua in TARGETS {
        let out = Command::new(lua).arg("main.lua").current_dir(&dir).output().expect("run");
        assert_eq!(out.status.code(), Some(1), "{lua}");
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.starts_with("luajoon: main.lua:5: boom"), "{lua}: {err}");
    }
}

#[test]
fn a_match_stops_at_an_unknown_value() {
    // The Lua file gives something else than its declaration says.
    let source = "import { letter } from \"letters\"\nfn main()\n  match letter() {\n    \"a\" => print(1),\n    \"b\" => print(2),\n  }\nend\n";
    let letters = "extern module \"letters\"\n  fn letter(): \"a\" | \"b\"\nend\n";
    let files = [("main.joon", source), ("letters.d.joon", letters)];
    let read = |p: &Path| files.iter().find(|(name, _)| p.ends_with(name)).map(|(_, text)| text.to_string());
    let modules = compile(Path::new("main.joon"), &read).expect("compiles");
    let dir = out_dir("unmatched");
    write(&dir, "letters.lua", "return { letter = function() return \"c\" end }\n");
    write(&dir, "main.lua", &modules[0].lua);
    for (path, text) in RUNTIME {
        write(&dir, path, text);
    }
    for lua in TARGETS {
        let out = Command::new(lua).arg("main.lua").current_dir(&dir).output().expect("run");
        let err = String::from_utf8_lossy(&out.stderr).to_string();
        assert!(err.starts_with("luajoon: main.lua:5: no case of this `match` takes \"c\""), "{lua}: {err}");
    }
}

#[test]
fn reports_luas_limits() {
    let compile_text = |s: String| compile(Path::new("main.joon"), &move |_| Some(s.clone()));
    let many = |n: usize| (0..n).map(|i| format!("local v{i} = {i}\n")).collect::<String>();
    assert!(compile_text(many(199)).is_ok()); // and one for the runtime
    let err = compile_text(many(200)).err().expect("too many locals");
    assert!(err[0].contains("200 local variables"), "{}", err[0]);
    let sum = |n: usize| {
        many(n) + "fn main() print(" + &(0..n).map(|i| format!("v{i}")).collect::<Vec<_>>().join(" + ") + ") end\n"
    };
    assert!(compile_text(sum(60)).is_ok());
    let err = compile_text(sum(61)).err().expect("too many captures");
    assert!(err[0].contains("61 variables from outside"), "{}", err[0]);
}

#[test]
fn reports_import_problems() {
    let run = |files: &'static [(&'static str, &'static str)]| {
        let read = move |p: &Path| files.iter().find(|(n, _)| p.to_str() == Some(n)).map(|(_, t)| t.to_string());
        compile(Path::new("main.joon"), &read).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    let missing = run(&[("main.joon", "import { x } from \"nowhere\"\n")]);
    assert!(missing.contains("module `nowhere` can't be found"), "{missing}");
    let fibers = run(&[("main.joon", "import { wrap } from \"coroutine\"\n")]);
    assert!(fibers.contains("LuaJoon has fibers instead"), "{fibers}");
    let cycle = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.joon", "import { y } from \"main\"\n")]);
    assert!(cycle.contains("modules import each other: main -> a -> main"), "{cycle}");
    let private = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.joon", "fn x() end\n")]);
    assert!(private.contains("`x` isn't exported from `a`"), "{private}");
    let signal = |a: &'static str| {
        let main = "import { $x } from \"a\"\nsignal $y = 1\nlocal b = <b data-text={$x}/>\n";
        let files = move |p: &Path| match p.to_str() {
            Some("main.joon") => Some(main.to_string()),
            Some("a.joon") => Some(a.to_string()),
            _ => None,
        };
        compile(Path::new("main.joon"), &files).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    assert_eq!(signal("export signal $x = 1\n"), "");
    assert!(signal("signal $x = 1\n").contains("`$x` isn't exported from `a`"));
    assert!(signal("signal $z = 1\n").contains("module `a` has no `$x`"));
    let twice = signal("export signal $x = 1\nsignal $y = 2\n");
    assert!(twice.contains("has a signal `$y` too, and a page has only one of each name"), "{twice}");
    let shared = "import { theme } from \"a\"\nimport { text } from \"luajoon.server\"\nlocal page = theme:set(text(200, \"\"), \"b\")\n";
    let cookies = |main: &str| {
        let files = |p: &Path| match p.to_str() {
            Some("main.joon") => Some(main.to_string()),
            Some("b.joon") => Some("import { theme } from \"a\"\nenum Theme { Dark }\n".to_string()),
            Some("a.joon") => Some("export cookie theme: string = \"a\"\n".to_string()),
            _ => None,
        };
        compile(Path::new("main.joon"), &files).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    assert_eq!(cookies(shared), "");
    let twice = cookies("import { Theme } from \"b\"\ncookie theme: string = \"b\"\n");
    assert!(twice.contains("`a` has a cookie `theme` too"), "{twice}");
    let undeclared = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.d.joon", "extern module \"b\"\nend\n")]);
    assert!(undeclared.contains("doesn't declare `extern module \"a\"`"), "{undeclared}");
    // How stable something is comes first. A value can be called so too.
    let labelled = |lib: &str| {
        let files = |p: &Path| match p.to_str() {
            Some("main.joon") => Some("import { x } from \"a\"\nprint(x)\n".to_string()),
            Some("a.d.joon") => Some(lib.to_string()),
            _ => None,
        };
        compile(Path::new("main.joon"), &files).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    let fine = labelled("unstable extern module \"a\"\n  stable x: number\n  stable: number\n  pure deprecated: number\n  deprecated record R { n: number }\nend\n");
    assert!(fine.is_empty(), "{fine}");
    let after = labelled("extern unstable module \"a\"\n  x: number\nend\n");
    assert!(after.contains("write `unstable extern module`, in this order"), "{after}");
    let after = labelled("extern module \"a\"\n  pure stable fn x()\nend\n");
    assert!(after.contains("write `stable pure`, in this order"), "{after}");
    const OLD: &str = "extern module \"a\"\n  x: fn(): number\nend\n";
    let old = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.d.joon", OLD)]);
    assert!(old.contains("write a function here as `fn x(...)`"), "{old}");
}

/// A cached function may only use what never changes, also in other modules.
#[test]
fn follows_cached_functions_into_other_modules() {
    let source = |p: &Path| match p.to_str() {
        Some("main.joon") => Some(
            "import { page, tag, count, tax, Labeled } from \"site\"\n\
             import { stamp } from \"clock\"\n\
             cached fn a(t: string): string return page(t) end\n\
             cached fn b(t: string): string return tag(t) end\n\
             cached fn c(n: number): number return n + count end\n\
             cached fn d(n: number): number return n * tax end\n\
             cached fn e(t: string): string return stamp(t) end\n\
             cached fn f(): string return Labeled.label end\n\
             fn main() end\n"
                .to_string(),
        ),
        Some("site.joon") => Some(
            "import { stamp } from \"clock\"\n\
             import { Label } from \"labels\"\n\
             record Labeled derives Label { x: number }\n\
             export local count = 0\n\
             export local tax = 0.18\n\
             export fn grow() count += 1 end\n\
             fn footer(): string return stamp(\"x\") end\n\
             export fn page(t: string): string return t .. footer() end\n\
             export fn tag(t: string): string return \"#\" .. t:lower() end\n"
                .to_string(),
        ),
        Some("labels.joon") => Some(
            "import { Shape } from \"luajoon.derive\"\n\
             record Labels { label: string }\n\
             export fn Label<T>(shape: Shape<T>): Labels return Labels { label = shape.name .. os.time() } end\n"
                .to_string(),
        ),
        Some("clock.d.joon") => Some("extern module \"clock\"\n  fn stamp(t: string): string\nend\n".to_string()),
        _ => None,
    };
    let errors = compile(Path::new("main.joon"), &source).err().expect("these depend on more").join("\n");
    for wanted in [
        "main.joon:3:39: error: `a` can't be `cached`, because `footer`, which it uses, depends on `stamp`",
        "note: it gets there through `page`, `footer`",
        "write `pure fn stamp` where `extern module \"clock\"` declares it",
        "main.joon:5:43: error: `c` can't be `cached`, because it reads `count`, which can change",
        "main.joon:7:39: error: `e` can't be `cached`, because it depends on `stamp`, and the compiler can't see what that does",
        "main.joon:8:38: error: `f` can't be `cached`, because `Label`, which it uses, calls `time`, which reads the clock",
    ] {
        assert!(errors.contains(wanted), "{wanted}\n\n{errors}");
    }
    assert_eq!(errors.matches(": error: ").count(), 4, "{errors}");
}

#[test]
fn reports_schema_problems() {
    let run = |sql: &'static str| {
        let read = move |p: &Path| match p.to_str() {
            Some("app/main.joon") => Some("database Db from \"db/schema.sql\"\n".to_string()),
            Some("app/db/schema.sql") => Some(sql.to_string()),
            _ => None,
        };
        compile(Path::new("app/main.joon"), &read).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    for (sql, expected) in [
        ("CREATE TABLE a (x TEXT);\nCREATE TABLE a (y TEXT);", "schema.sql:2:14: error: there is already a table `a`"),
        ("CREATE TABLE a (x TEXT, X TEXT);", "column `X` is declared twice"),
        ("CREATE TABLE a (x MONEY);", "use INTEGER, REAL, TEXT, BLOB, BOOLEAN, DATE or TIMESTAMP"),
        (
            "CREATE TABLE a (x TIMESTAMP DEFAULT CURRENT_TIMESTAMP);",
            "write a `?`, or `strftime('%Y-%m-%dT%H:%M:%fZ', 'now')`",
        ),
        ("CREATE TABLE a (x TEXT REFERENCES b (id));", "there is no table `b`"),
        ("CREATE TABLE a (x TEXT, CHECK (y > 1));", "there is no column `y` here"),
        ("CREATE TABLE a (x TEXT);\nCREATE INDEX i ON a (y);", "there is no column `y` here"),
        ("CREATE TABLE a (x TEXT);\nALTER TABLE a ADD y TEXT NOT NULL;", "needs a `DEFAULT`"),
        ("CREATE TABLE a (x TEXT NOT NULL);\nINSERT INTO a VALUES (NULL);", "`x` can't be null"),
        ("CREATE TABLE a (x TEXT);\nSELECT * FROM a;", "does nothing in a schema"),
        ("-- nothing yet\n", "this file has no statements"),
    ] {
        let got = run(sql);
        assert!(got.starts_with("app/db/schema.sql:") && got.contains(expected), "{sql}\n{got}");
    }
    assert_eq!(run("CREATE TABLE a (x TEXT)"), "");
}

#[test]
fn reports_mistakes_in_html() {
    for (html, expected) in [
        ("<p>one", "this `<p>` is never closed"),
        ("<p>one</b>", "expected `</p>`, found `</b>`"),
        ("<p></p></b>", "found"),
        ("<br></br>", "expected"),
        ("<b><br></br></b>", "`<br>` holds nothing"),
        ("<dvi></dvi>", "there is no element `<dvi>`"),
        ("<p><path/></p>", "`<path>` belongs inside `<svg>`"),
        ("<Div></Div>", "write `<div>` in lower case"),
        ("<p><div></div></p>", "a `<div>` can't be inside a `<p>`"),
        ("<p><b><ul></ul></b></p>", "a `<ul>` can't be inside a `<p>`"),
        ("<a href=\"/\"><b><a></a></b></a>", "a `<a>` can't be inside another"),
        ("<form><div><form></form></div></form>", "a `<form>` can't be inside another"),
        ("<form><input type=\"file\"></form>", "this form sends only the name of the file"),
        ("<form method=\"post\"><p><input name=\"a\" type=\"file\"/></p></form>", "sends only the name of the file"),
        ("<form enctype=\"multipart/form-data\"><input type=\"file\"></form>", "sends only the name of the file"),
        ("<div><li></li></div>", "`<li>` belongs directly inside `<ul>`, `<ol>` or `<menu>`, not `<div>`"),
        ("<ul><b></b></ul>", "`<ul>` can only hold `<li>`, not `<b>`"),
        ("<ul>one</ul>", "`<ul>` can only hold `<li>`, not text"),
        ("<table><td></td></table>", "`<td>` belongs directly inside `<tr>`"),
        ("<div><html></html></div>", "`<html>` must be the outermost element"),
        ("<p clas=\"x\"></p>", "`<p>` has no attribute `clas`"),
        ("<div href=\"/\"></div>", "`<div>` has no attribute `href`"),
        ("<p id=\"a\" id=\"b\"></p>", "`id` is written twice"),
        ("<p id=a></p>", "put the value in quotes"),
        ("<p id=\"a></p>", "this value is never closed"),
        ("<p id=\"a\"class=\"b\"></p>", "expected a space"),
        ("<p {x}></p>", "write an attribute as `name={value}`"),
        ("<p id={}></p>", "this needs a value"),
        ("<input disabled=\"no\">", "`disabled` has no value"),
        ("<p onclick={x}></p>", "`onclick` holds code"),
        ("<iframe srcdoc=\"{x}\"></iframe>", "`srcdoc` holds code"),
        ("<p style={x}></p>", "a whole style can't come from a value"),
        ("<script src={x}></script>", "which script to run can't come from a value"),
        ("<script src=\"{x}/a.js\"></script>", "which script to run can't come from a value"),
        ("<script>1", "this `<script>` is never closed"),
        ("<p>}</p>", "this `}` closes nothing"),
        ("<p>{x</p>", "this `{` is never closed"),
        ("<p>{x", "this `{` is never closed"),
        ("<p>a < b</p>", "a tag needs a name"),
        ("<!DOCTYPE html><html></html>", "leave this out"),
        ("<p><!-- x</p>", "this comment is never closed"),
        ("<p data-on-click=\"$a = 1\"/>", "write `data-on:click`"),
        ("<p data-on-load=\"$a = 1\"/>", "write `data-init`"),
        ("<p data-signals-a=\"1\"/>", "write `data-signals:a`"),
        ("<p data-bind:firstName/>", "write `data-bind:first-name`, which makes `$firstName`"),
        ("<p data-on:myEvent=\"1\"/>", "write `data-on:my-event`"),
        ("<p data-bind=\"$a\"/>", "write it without `$`"),
        ("<p data-bind=\"a b\"/>", "only the name of a signal"),
        ("<p data-on:click={x}/>", "only changes of signals and requests can run in the browser yet"),
        ("<p data-on:click=go/>", "put the value in quotes"),
        ("<p data-on:click=\"{x}\"/>", "a value can be inside a text"),
        ("<p data-on:click=\"$a = {x}\"/>", "a value can be inside a text"),
        ("<p data-class=\"{x}\"/>", "write `data-class={value}`"),
        ("<p data-text=\"$a + {x.y}\"/>", "these braces are JavaScript's"),
        ("<p data-text=\"{x}\"/>", "write `data-text={value}`"),
        ("<p data-text=\"'a\"/>", "this text is never closed"),
        ("<p data-text=\"`${$a\"/>", "this text is never closed"),
        ("<p data-text=\"a", "this value is never closed"),
        ("<p data-text=\"/a\"/>", "this regular expression is never closed"),
        ("<p data-init=\"@gte('/')\"/>", "did you mean `@get`?"),
        ("<p data-init=\"@get\"/>", "an action is called"),
        ("<p data-init=\"@get('{x}')\"/>", "which server to ask can't come from a value"),
        ("<p data-init=\"@get('/a')\" data-signals={x}/>", "signals come from the fields of a record"),
        ("<p data-show={print}/>", "this becomes a value in JavaScript"),
    ] {
        let source = format!("fn page(x: string): unknown\n  return {html}\nend\n");
        let got = compile(Path::new("main.joon"), &|_| Some(source.clone())).err().map(|e| e.join("\n"));
        let got = got.unwrap_or_default();
        assert!(got.starts_with("main.joon:2:") && got.contains(expected), "{html}\n{got}");
    }
}

#[test]
fn reports_mistakes_in_routes() {
    for (routes, expected) in [
        ("GET \"/a/:x\" => 1, GET \"/a/:y\" => 2", "`/a/:y` matches the same as `/a/:x`"),
        ("GET \"/:a/b\" => 1, GET \"/a/:b\" => 2", "some paths match both `/:a/b` and `/a/:b`, equally well"),
        ("GET \"/:a/b\" => 1, GET \"/a/*b\" => 2", "some paths match both `/:a/b` and `/a/*b`, equally well"),
        ("GET \"/a\" => 1, POST \"/a\" => 2, GET \"/a\" => 2", "`/a` matches the same as `/a`"),
        ("GET \"/:a(number)/:b\" => 1, GET \"/:a/x\" => 2", "equally well"),
        ("GET \"/:a(integer)/:b\" => 1, GET \"/:a(number)/x\" => 2", "equally well"),
        ("GET \"a\" => 1", "a path starts with `/`"),
        ("GET \"/a/:\" => 1", "`:` needs a name after it"),
        ("GET \"/a/:end\" => 1", "`:` needs a name after it"),
        ("GET \"/a/:x/:x\" => 1", "`x` is in this path twice"),
        ("GET \"/a/:x(text)\" => 1", "or a whole number with `:id(integer)`"),
        ("GET \"/a-:x\" => 1", "a path can't have `:` here"),
        ("GET \"/*x/b\" => 1", "nothing can follow a part with `*`"),
        ("get \"/\" => 1", "expected a method"),
        ("POST \"/\" (new: Nothing) => 1", "there is no type `Nothing`"),
        ("POST \"/\" (new: Request) => 1", "`Request` can't be read from a form"),
        ("POST \"/\" (new: Request?) => 1", "a form is the name of a record, and nothing more"),
        ("POST \"/\" (new: A, old: B) => 1", "a line of a `route` takes one form"),
        ("POST \"/:id\" (id: Request) => 1", "`id` is in this path already"),
        ("_ (new: Request) => 1", "expected `=>`"),
        ("POST \"/\" from anywhere => 1", "`anywhere` isn't defined"),
        ("POST \"/\" from \"*\" => 1", "each website has to be named, so `*` can't stand here"),
        ("POST \"/\" from \"https://*.example.com\" => 1", "each website has to be named"),
        ("POST \"/\" from \"null\" => 1", "`null` isn't the address of a website"),
        ("POST \"/\" from \"pay.example.com\" => 1", "as `https://pay.example.com`, so write that"),
        ("POST \"/\" from \"http://pay.example.com\" => 1", "as `https://pay.example.com`, so write that"),
        ("POST \"/\" from \"https://Pay.example.com/back?a=1\" => 1", "as `https://pay.example.com`, so write that"),
        ("POST \"/\" from \"https://pay.example.com:443\" => 1", "as `https://pay.example.com`, so write that"),
        ("POST \"/\" from \"https://pay.example.com:x\" => 1", "isn't the address of a website"),
        ("POST \"/\" from \"https://ari@example.com\" => 1", "isn't the address of a website"),
        ("POST \"/\" from \"https://पैसा.example\" => 1", "starts with `xn--`"),
        ("POST \"/\" from { \"https://a.example\", \"b.example\" } => 1", "as `https://b.example`, so write that"),
        ("POST \"/\" from {} => 1", "this names no website"),
        ("POST \"/\" from { req.path } => 1", "a list after `from` has only addresses"),
        ("POST \"/\" from req.path => 1", "after `from` comes a website"),
        ("POST \"/\" from req => 1", "`Request`"),
        ("POST \"/:x\" from x => 1", "`x` isn't defined"),
        ("GET \"/\" from \"https://a.example\" => 1", "other websites can always send `GET`, so leave out `from`"),
        ("QUERY \"/\" from \"https://a.example\" => 1", "other websites can always send `QUERY`"),
        ("_ from \"https://a.example\" => 1", "`_` can't have `from`"),
        ("POST \"/\" from \"https://a.example\" (new: Request) => 1", "expected `=>`"),
        ("", "`route` needs at least one path"),
        ("_ => 1, GET \"/\" => 2", "must come last"),
        ("GET \"/:x\" => x, _ => 2", "this gives `number`, but the result so far is `string`"),
        ("GET \"/:x\" => 1", "this gives `Response`, but the result so far is `number`"),
        ("GET \"/:x\" => y, _ => 1", "`y` isn't defined"),
        ("GET \"/:x(number)\" => x:upper(), _ => \"\"", "`number`"),
    ] {
        let import = "import { Request } from \"luajoon.server\"";
        let source = format!("{import}\nfn page(req: Request): unknown\n  return route req {{ {routes} }}\nend\n");
        let got = compile(Path::new("main.joon"), &|_| Some(source.clone())).err().map(|e| e.join("\n"));
        let got = got.unwrap_or_default();
        assert!(got.starts_with("main.joon:3:") && got.contains(expected), "{routes}\n{got}");
    }
}

#[test]
fn checks_websites_of_other_modules() {
    let main = r#"import { Request, text } from "luajoon.server"
import { shops } from "shops"
export fn answer(req: Request): unknown
  return route req { POST "/" from shops => text(200, "") }
end
"#;
    let read = |p: &Path| {
        let shops = "export local shops = \"https://a.example/x\"\n";
        Some(if p.ends_with("shops.joon") { shops.to_string() } else { main.to_string() })
    };
    let got = compile(Path::new("main.joon"), &read).err().map(|e| e.join("\n")).unwrap_or_default();
    assert!(got.contains("main.joon:4:") && got.contains("as `https://a.example`, so write that"), "{got}");
    assert!(got.contains("it is written in the module `shops`"), "{got}");
}

/// Ctrl+C interrupts `main`, which still cleans up.
#[cfg(unix)]
#[test]
fn stops_cleanly_on_a_signal() {
    let source = "import { scoped, acquireRelease, sleep } from \"luajoon.std\"
fn main()
  scoped(fn()
    acquireRelease(fn() => 1, fn(n) print(\"released\") end)
    print(\"ready\")
    sleep(20000)
  end)
end
";
    let modules = compile(Path::new("main.joon"), &|_| Some(source.to_string())).expect("compiles");
    let dir = out_dir("signal");
    write(&dir, "main.lua", &format!("io.stdout:setvbuf('no') {}", modules[0].lua));
    for (path, text) in RUNTIME {
        write(&dir, path, text);
    }
    for lua in TARGETS {
        let mut child = Command::new(lua)
            .arg("main.lua")
            .current_dir(&dir)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .expect("run");
        let mut lines = std::io::BufRead::lines(std::io::BufReader::new(child.stdout.take().expect("stdout")));
        assert_eq!(lines.next().expect("a line").expect("text"), "ready", "{lua}");
        let killed = Command::new("kill").args(["-INT", &child.id().to_string()]).status().expect("kill");
        assert!(killed.success());
        assert_eq!(lines.next().expect("a line").expect("text"), "released", "{lua}");
        assert_eq!(child.wait().expect("exit").code(), Some(130), "{lua}");
    }
}

/// What goes wrong in code that the compiler runs is an error in the program.
#[test]
fn reports_problems_while_compiling() {
    let run = |files: &[(&str, &str)]| {
        let files: Vec<(String, String)> = files.iter().map(|(p, t)| (p.to_string(), t.to_string())).collect();
        let read = move |p: &Path| files.iter().find(|(n, _)| p.to_str() == Some(n)).map(|(_, t)| t.clone());
        compile(Path::new("main.joon"), &read).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    let constant = |value: &str| {
        let main = format!(
            "import {{ readFile, writeFile }} from \"luajoon.fs\"\nimport {{ decode }} from \"luajoon.json\"\n\
             import {{ run }} from \"luajoon.process\"\n\
             import {{ sleep }} from \"luajoon.std\"\nerror Odd {{ n: number }}\n\
             fn spin(): number\n  local n = 0\n  while true do\n    n = n + 1\n  end\n  return 1\nend\n\
             fn odd(n: number): number fails Odd\n  if n > 2 then\n    fail Odd {{ n = n }}\n  end\n  return n\nend\n\
             record Loop {{ next: Loop?, run: (fn())? }}\n\
             fn loop(): Loop\n  local l = Loop {{}}\n  l.next = l\n  return l\nend\n\
             fn slept(): number needs Fiber\n  sleep(5)\n  return 1\nend\n\
             fn ran(): string needs Fiber\n  return (run(\"true\") expect \"x\").out\nend\n\
             fn wrote(): number fails FsError\n  writeFile(\"x\", \"y\")?\n  return 1\nend\n\
             const x = {value}\n"
        );
        run(&[("main.joon", &main.replace("readFile, writeFile", "FsError, readFile, writeFile")), ("data.txt", "{")])
    };
    for (value, expected) in [
        ("odd(3)?", "main.joon:36:7: error: `x` can't be worked out: it fails with `Odd { n = 3 }`"),
        ("decode(readFile(\"data.txt\")?)?", "it fails with `JsonError`: "),
        ("readFile(\"none.txt\")?", "it fails with `FsError`: `none.txt`: there is no such text file"),
        ("readFile(\"../main.joon\")?", "only files in the program's directory can be read"),
        ("readFile(\"/etc/passwd\")?", "only files in the program's directory can be read"),
        ("wrote()?", "files can't be written while compiling"),
        ("os.getenv(\"HOME\")", "`os.getenv` can't be used while compiling"),
        ("slept()", "waiting for something"),
        ("ran()", "`run` works in `luajoon run`"),
        ("spin()", "it takes too long"),
        ("string.rep(\"x\", 1e10)", "resulting string too large"),
        ("loop()", "`next` contains itself, and only a tree of data can be kept"),
        ("Loop { next = Loop { run = fn() end } }", "`next.run` is a function, and only data can be kept"),
        ("assert(nil as string?, \"boom\")", "boom"),
    ] {
        let got = constant(value);
        assert!(got.contains(expected), "{value}\n{got}");
    }
    assert_eq!(constant("odd(1)?"), "");

    // Code in plain Lua can try more.
    let lua = |body: &str| {
        run(&[
            ("main.joon", "import { f } from \"lib\"\nconst x = f()\n"),
            ("lib.d.joon", "extern module \"lib\"\n  fn f(): unknown\nend\n"),
            ("lib.lua", &format!("return {{ f = function() {body} end }}")),
        ])
    };
    assert_eq!(lua("return 1"), "");
    for name in [
        "load",
        "loadfile",
        "dofile",
        "loadstring",
        "collectgarbage",
        "string.dump",
        "package",
        "newproxy",
        "getfenv",
        "setfenv",
        "jit",
        "bit",
    ] {
        assert_eq!(lua(&format!("assert({name} == nil)")), "", "{name}");
    }
    let cases = [
        ("return io.open('/etc/passwd')", "`io.open` can't be used while compiling"),
        ("return os.execute('true')", "`os.execute` can't be used while compiling"),
        ("return require('../../secret')", "can't be used while compiling"),
        ("return require('ffi')", "module `ffi` can't be used while compiling"),
        ("return debug.getregistry()", "nil value"),
        ("return setmetatable({}, { __gc = function() while true do end end })", "`__gc` can't be used"),
        ("while true do pcall(function() while true do end end) end", "it takes too long"),
        ("while true do xpcall(function() while true do end end, function() end) end", "it takes too long"),
        (
            "while true do local c = coroutine.create(function() while true do end end) coroutine.resume(c) end",
            "it takes too long",
        ),
        ("while true do pcall(coroutine.wrap(function() while true do end end)) end", "it takes too long"),
        ("local t = {} while true do t[#t + 1] = ('x'):rep(1e6) .. #t end", "not enough memory"),
        (
            "local function f() local ok, e = pcall(f) return ok and e or error(e, 0) end return f()",
            "too many nested calls",
        ),
        ("return setmetatable({}, {})", "has a metatable"),
        ("return { [{}] = 1 }", "has a table as a key"),
        ("local t = {} for i = 1, 70000 do t[i] = {} end return t", "LuaJIT allows about 60000"),
        ("local t = {} for i = 1, 200 do t = { t } end return t", "levels deep"),
    ];
    // Some take a second or two.
    std::thread::scope(|s| {
        for part in cases.chunks(cases.len().div_ceil(4)) {
            s.spawn(move || {
                for (body, expected) in part {
                    let got = lua(body);
                    assert!(got.contains(expected), "{body}\n{got}");
                }
            });
        }
    });
}

#[test]
fn reports_what_a_derive_rejects() {
    let dir = root().join("tests/modules/form");
    let run = |main: &'static str| {
        let dir = dir.clone();
        let read =
            move |p: &Path| if p.ends_with("main.joon") { Some(main.to_string()) } else { fs::read_to_string(p).ok() };
        compile(&dir.join("main.joon"), &read).err().map(|e| e.join("\n")).unwrap_or_default()
    };
    let got = run("import { Form } from \"form\"\nrecord A derives Form {\n  x: number,\n  y: string[],\n}\n");
    assert!(got.contains("main.joon:4:3: error: a form can't hold a list"), "{got}");
    let got = run("import { Form } from \"form\"\nrecord A derives Form {\n  x: number with { mxa = 5 },\n}\n");
    assert!(got.contains("main.joon:3:20: error: nothing that `A` derives looks at the option `mxa`"), "{got}");
}

#[test]
fn looks_at_prefetch() {
    let run = |more: &str, page: &str| {
        let main = format!(
            "import {{ index }} from \"search\"\nimport {{ html, Request, Response }} from \"luajoon.server\"\n\
             import {{ prefetchLinks }} from \"luajoon.web\"\nfn a(req: Request): Response\n  return route req {{\n    \
             GET \"/\" prefetch => html(200, <p>{page}</p>),\n  }}\nend\n"
        );
        let main = if page.contains("prefetchLinks") {
            main
        } else {
            main.replace("import { prefetchLinks } from \"luajoon.web\"\n", "")
        };
        let library = format!("extern module \"search\"\n  {more}fn index(): string\nend\n");
        let read = move |p: &Path| match p.to_str() {
            Some("app/main.joon") => Some(main.clone()),
            Some("app/search.d.joon") => Some(library.clone()),
            _ => None,
        };
        compile_warning(Path::new("app/main.joon"), &read).map(|(_, warnings)| warnings)
    };
    assert_eq!(run("pure ", "{index()}{prefetchLinks()}"), Ok(vec![]));
    let warnings = run("pure ", "{index()}").expect("compiles");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("no page tells browsers about `prefetch`"), "{}", warnings[0]);
    // What Lua or Rust does could be anything.
    let errors = run("", "{index()}{prefetchLinks()}").expect_err("not pure");
    assert!(errors[0].contains("the compiler can't see whether that changes something"), "{}", errors[0]);
}

#[test]
fn warns_of_questions_in_loops() {
    let entry = root().join("tests/loops/main.joon");
    let (_, warnings) = compile_warning(&entry, &read).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    let text = read(&entry).expect("source");
    let expected = text.lines().enumerate().filter_map(|(i, l)| Some((i + 1, l.split_once("--~ ")?.1)));
    let expected: Vec<(usize, &str)> = expected.collect();
    let shown = warnings.join("\n");
    assert_eq!(warnings.len(), expected.len(), "{shown}");
    for ((line, text), warning) in expected.iter().zip(&warnings) {
        let first = warning.lines().next().unwrap_or("");
        assert!(first.contains(&format!("main.joon:{line}:")) && first.contains(text), "line {line}: {text}\n{shown}");
    }
    // Where it asks, if that is elsewhere, and what to do.
    assert!(shown.contains("writers.joon:11") && shown.contains("IN (SELECT value FROM json_each(?))"), "{shown}");
    assert!(shown.contains("call it in `forEach` of `luajoon.std`"), "{shown}");
    assert!(shown.contains("`for ... in oneByOne(list) do`") && shown.contains("`oneByOne(list):map(...)`"), "{shown}");
}

#[test]
fn reports_problems_in_css() {
    let run = |main: &'static str, css: &'static str| {
        let read = move |p: &Path| match p.to_str() {
            Some("app/main.joon") => Some(main.to_string()),
            Some("app/css/card.css") => Some(css.to_string()),
            _ => None,
        };
        compile_warning(Path::new("app/main.joon"), &read).map(|(_, warnings)| warnings)
    };
    let main = "styles Card from \"css/card.css\"\nlocal box = Card.box\n";
    assert_eq!(run(main, ".box { color: red }"), Ok(vec![]));
    let warnings = run(main, ".box { color: red }\n.box .old {}\n").expect("compiles");
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].starts_with("app/css/card.css:2:7: warning: nothing uses the class `old`"), "{}", warnings[0]);
    // The mistake in the file is the only error.
    let errors = run(main, "\n.box { colr: red }").expect_err("a misspelled property");
    assert_eq!(errors.len(), 1);
    assert!(errors[0].starts_with("app/css/card.css:2:8: error: there is no property `colr`"), "{}", errors[0]);
}
