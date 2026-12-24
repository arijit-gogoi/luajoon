//! Runs the programs under `tests/`:
//!
//! - `reject/*.joon` must fail to compile. `--! text` on a line expects an
//!   error there containing `text`, and there must be no others.
//! - `syntax/*.joon` do the same for syntax errors, one per file.
//! - `run/*.joon` and `modules/*/main.joon` must compile and print the lines
//!   given in comments starting with `--> `, on both LuaJIT and Lua 5.4.
//! - `luajit/*.joon` do the same on LuaJIT only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use luajoon::project::{compile, RUNTIME};

const TARGETS: [&str; 2] = ["luajit", "lua5.4"];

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

/// Compile, then run on every target and compare what is printed.
fn run_program(entry: &Path, name: &str) {
    run_program_on(&TARGETS, entry, name);
}

fn run_program_on(targets: &[&str], entry: &Path, name: &str) {
    let expected: Vec<String> = read(entry)
        .expect("source")
        .lines()
        .filter_map(|l| l.split_once("--> ").map(|(_, out)| out.trim_end().to_string()))
        .collect();
    let modules = compile(entry, &read).unwrap_or_else(|e| panic!("{name}:\n{}", e.join("\n")));
    let dir = out_dir(name);
    for m in &modules {
        write(&dir, &m.path, &m.lua);
    }
    for (path, text) in RUNTIME {
        write(&dir, path, text);
    }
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
            .args([&main, "one", "two words"])
            .env("LUA_PATH", path)
            .current_dir(&dir)
            .output()
            .unwrap_or_else(|e| panic!("can't run {lua}: {e}"));
        let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines, expected, "{name} on {lua}, luv: {luv}");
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

#[test]
fn runs_programs_with_several_modules() {
    for dir in fs::read_dir(root().join("tests/modules")).expect("modules") {
        let dir = dir.expect("entry").path();
        let name = format!("modules-{}", dir.file_name().and_then(|n| n.to_str()).expect("a name"));
        run_program(&dir.join("main.joon"), &name);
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
    let cycle = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.joon", "import { y } from \"main\"\n")]);
    assert!(cycle.contains("modules import each other: main -> a -> main"), "{cycle}");
    let private = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.joon", "fn x() end\n")]);
    assert!(private.contains("`x` isn't exported from `a`"), "{private}");
    let undeclared = run(&[("main.joon", "import { x } from \"a\"\n"), ("a.d.joon", "extern module \"b\"\nend\n")]);
    assert!(undeclared.contains("doesn't declare `extern module \"a\"`"), "{undeclared}");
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
        ("CREATE TABLE a (x DATETIME);", "use INTEGER, REAL, TEXT, BLOB or BOOLEAN"),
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
        ("<Div></Div>", "write `<div>` in lower case"),
        ("<p><div></div></p>", "a `<div>` can't be inside a `<p>`"),
        ("<p><b><ul></ul></b></p>", "a `<ul>` can't be inside a `<p>`"),
        ("<a href=\"/\"><b><a></a></b></a>", "a `<a>` can't be inside another"),
        ("<form><div><form></form></div></form>", "a `<form>` can't be inside another"),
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
        ("GET \"a\" => 1", "a path starts with `/`"),
        ("GET \"/a/:\" => 1", "`:` needs a name after it"),
        ("GET \"/a/:end\" => 1", "`:` needs a name after it"),
        ("GET \"/a/:x/:x\" => 1", "`x` is in this path twice"),
        ("GET \"/a/:x(text)\" => 1", "or a number with `:id(number)`"),
        ("GET \"/a-:x\" => 1", "a path can't have `:` here"),
        ("GET \"/*x/b\" => 1", "nothing can follow a part with `*`"),
        ("get \"/\" => 1", "expected a method"),
        ("", "`route` needs at least one path"),
        ("_ => 1, GET \"/\" => 2", "must come last"),
        ("GET \"/:x\" => x, _ => 2", "this gives `number`, but the result so far is `string`"),
        ("GET \"/:x\" => 1", "this gives `Response`, but the result so far is `number`"),
        ("GET \"/:x\" => y, _ => 1", "`y` isn't defined"),
        ("GET \"/:x(number)\" => x:upper(), _ => \"\"", "`number`"),
    ] {
        let import = "import { Request } from \"luajoon.openresty\"";
        let source = format!("{import}\nfn page(req: Request): unknown\n  return route req {{ {routes} }}\nend\n");
        let got = compile(Path::new("main.joon"), &|_| Some(source.clone())).err().map(|e| e.join("\n"));
        let got = got.unwrap_or_default();
        assert!(got.starts_with("main.joon:3:") && got.contains(expected), "{routes}\n{got}");
    }
}

/// Ctrl+C interrupts `main`, which still cleans up.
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
