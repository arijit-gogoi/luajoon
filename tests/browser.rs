//! LuaJoon in the browser. `does_the_same_as_lua` runs the JavaScript that the compiler makes
//! with node, next to the same code in Lua. `works_in_a_browser` opens a page of
//! `luajoon serve` in Chromium, with Playwright for node, and `loads_pages_early` one with links; they are
//! skipped without that, unless `CI_BROWSER=1`.

use std::fmt::Write;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use luajoon::project::{compile, RUNTIME};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/browser")
}

fn out_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    dir
}

/// Expressions with `A` and `B`, which are signals in the browser and variables on the server.
const NUMBERS: &[&str] = &[
    "A",
    "A + B * 2 - 1",
    "-A - -B",
    "A / B",
    "A % B",
    "(A + B) % 7",
    "A .. \" \" .. B",
    "A / 3 .. \"\"",
    "A * 1e13 .. \"\"",
    "`{A / B}:{A * B}`",
    "A < B and \"less\" or A == B and \"same\" or \"more\"",
    "A <= B and \"yes\"",
    "A >= B and A or B",
    "A > 0x10 and A ~= 010 and \"a\\tb\\65\\\\\" or \"no\"",
    "A and \"even 0 is true\" or \"never\"",
    "not (A == B) and not (not B) and 1.50",
    "#(A .. \"\")",
];
const TEXTS: &[&str] = &[
    "A",
    "#A + #B",
    "A .. B .. 1",
    "A < B and \"less\" or \"not\"",
    "A <= B and \"most\" or \"not\"",
    "A > B and \"more\" or \"not\"",
    "A and \"even an empty one is true\" or \"never\"",
    "A ~= \"\" and A or \"nothing\"",
    "`é{A}\\\"'\\n{#B}`",
];
const BOOLEANS: &[&str] = &[
    "A and \"a\" or \"b\"",
    "(A or B) and \"some\" or \"none\"",
    "not A and B and \"only b\"",
    "A == B and 1 or 0",
    "(A and B) == (not A) and \"x\" or \"y\"",
];

#[test]
fn does_the_same_as_lua() {
    let mut functions = String::new();
    let mut calls = String::new();
    let kinds = [("n", "number", "1", NUMBERS), ("t", "string", "\"\"", TEXTS), ("b", "boolean", "true", BOOLEANS)];
    let (mut records, mut signals) = (String::new(), String::new());
    for (kind, ty, start, all) in kinds {
        writeln!(signals, "signal ${kind}a: {ty} = {start}\nsignal ${kind}b: {ty} = {start}").unwrap();
        writeln!(records, "record S{kind} {{ {kind}a: {ty}, {kind}b: {ty} }}").unwrap();
        for (i, e) in all.iter().enumerate() {
            let there = e.replace('A', &format!("${kind}a")).replace('B', &format!("${kind}b"));
            let here = e.replace('A', "a").replace('B', "b");
            writeln!(
                functions,
                "fn {kind}{i}(a: {ty}, b: {ty})\n  put(<b data-text={{{there}}}/>, <i>{{{here}}}</i>, \
                 encode(S{kind} {{ {kind}a = a, {kind}b = b }}))\nend"
            )
            .unwrap();
            writeln!(calls, "  for a in {kind} do for b in {kind} do {kind}{i}(a, b) end end").unwrap();
        }
    }
    let program = format!(
        r#"
import {{ script }} from "luajoon.datastar"
import {{ Html, render }} from "luajoon.html"
import {{ encode }} from "luajoon.json"

{records}{signals}
fn plain(text: string): string
  return (text:gsub("^<i>(.*)</i>$", "%1"):gsub("&quot;", '"'):gsub("&#39;", "'"))
end

fn put(browser: Html, server: Html, signals: string)
  local name = render(browser):match('data%-text="(.-)"') or ""
  print(`[{{encode(plain(name))}},{{signals}},{{encode(plain(render(server)))}}]`)
end

{functions}
fn main()
  local n: number[] = {{ 0, 1, -1, 2.5, -7, 0.1, 1 / 3, 1e15, 123456789012345, -1e-7, 99999.99999, 4.76837158203125e-07, 2 ^ 53, 1e300 }}
  local t: string[] = {{ "", "a", "b", "ab", "0", "é", "\u{{FF5E}}", "\u{{1F600}}", "it's \\", "two\nlines" }}
  local b: boolean[] = {{ true, false }}
  for seed = 1, 40 do table.insert(n, math.sin(seed) * 10 ^ (seed % 23 - 9)) end
{calls}
  print(script().body)
end
"#
    );
    let read = |p: &Path| (p == Path::new("main.joon")).then(|| program.clone());
    let modules = compile(Path::new("main.joon"), &read).unwrap_or_else(|e| panic!("{}", e.join("\n")));
    let dir = out_dir("browser-same");
    for (path, text) in modules.iter().map(|m| (m.path.as_str(), m.lua.as_str())).chain(RUNTIME.iter().copied()) {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
        fs::write(path, text).expect("write file");
    }
    let run = Command::new("luajit").arg("main.lua").current_dir(&dir).output().expect("luajit");
    let script = String::from_utf8(run.stdout).expect("text");
    let (cases, script) =
        script.split_once("// Datastar").unwrap_or_else(|| panic!("{}", String::from_utf8_lossy(&run.stderr)));
    // Datastar itself needs a browser.
    let start = script.find("const $lj=").unwrap_or_else(|| panic!("{script}"));
    let end = start + script[start..].find("\n};\n").expect("the end of what is ours") + 4;
    fs::write(dir.join("code.js"), &script[start..end]).expect("write file");
    fs::write(dir.join("cases"), cases).expect("write file");
    let node = Command::new("node").arg(root().join("same.js")).args([dir.join("code.js"), dir.join("cases")]).output();
    let node = node.expect("node");
    assert!(
        node.status.success(),
        "{}{}",
        String::from_utf8_lossy(&node.stdout),
        String::from_utf8_lossy(&node.stderr)
    );
}

struct Server(std::process::Child);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// Run a script in browsers against a program under `luajoon serve`. Skipped without Playwright.
fn visit(program: &str, script: &str) {
    let modules = Command::new("npm").args(["root", "-g"]).output().ok().map(|o| o.stdout).unwrap_or_default();
    let playwright = Path::new(String::from_utf8_lossy(&modules).trim()).join("playwright");
    if !playwright.exists() {
        assert!(std::env::var_os("CI_BROWSER").is_none(), "there is no Playwright");
        eprintln!("skipped, since node has no Playwright");
        return;
    }
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let mut serve = Command::new(env!("CARGO_BIN_EXE_luajoon"));
    serve.args(["serve", program, "--listen", "0"]).current_dir(&tests).stderr(Stdio::piped());
    let mut server = Server(serve.spawn().expect("luajoon serve"));
    let mut line = String::new();
    BufReader::new(server.0.stderr.take().expect("its output")).read_line(&mut line).expect("a line");
    let address = line.split_whitespace().find(|w| w.starts_with("http://")).unwrap_or_else(|| panic!("{line}"));
    let run = Command::new("node").arg(tests.join(script)).arg(playwright).arg(address).output().expect("node");
    assert!(run.status.success(), "{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    eprint!("{}", String::from_utf8_lossy(&run.stdout));
}

#[test]
fn works_in_a_browser() {
    visit("browser/main.joon", "browser/page.js");
}

/// In Chromium, and in Firefox and WebKit if Playwright has them.
#[test]
fn loads_pages_early() {
    visit("openresty/prefetch.joon", "prefetch/page.js");
}
