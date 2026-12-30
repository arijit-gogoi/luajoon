//! `luajoon run` and `luajoon test`: compile a program and run it at once,
//! without leaving files behind.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::layout::{here, Layout};
use crate::native::cargo;
use crate::project::{compile_messages, Output, Reader, RUNTIME};

/// Interpreters to look for, best first.
const LUAS: &[&str] = &["luajit", "lua5.4", "lua54", "lua"];

/// A test that takes longer has probably hung.
const LIMIT: Duration = Duration::from_secs(60);

pub(crate) fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Text as a Lua string that keeps its lines.
fn quoted(text: &str) -> String {
    let mut level = 0;
    while text.contains(&format!("]{}]", "=".repeat(level))) {
        level += 1;
    }
    let fence = "=".repeat(level);
    // The first line break is dropped by Lua, and the last keeps a `]` away.
    format!("[{fence}[\n{text}\n]{fence}]")
}

/// What `require` calls the module in a file.
pub(crate) fn named(path: &str) -> String {
    path.trim_end_matches(".lua").trim_end_matches("/init").replace('/', ".")
}

/// The whole program as one Lua file. Each module is loaded under the name of its
/// source file, so that messages about bugs point there.
fn bundle(entry: &Path, modules: &[Output]) -> String {
    let mut out = String::from("os.remove(arg[0])\nlocal load = loadstring or load\n");
    out += "local function add(name, file, text)\n  package.preload[name] = function(...) ";
    out += "return assert(load(text, \"@\" .. file))(...) end\nend\n";
    // Lua modules of the program itself.
    out += "local function look(near)\n  near = near:sub(1, -2)\n";
    out += "  package.path = near .. \"/?.lua;\" .. near .. \"/?/init.lua;\" .. package.path\nend\n";
    let layout = Layout::of(entry);
    // What comes last is looked at first.
    for dir in layout.roots().collect::<Vec<_>>().into_iter().rev() {
        out += &format!("look({})\n", quoted(&here(dir).display().to_string()));
    }
    for (path, text) in RUNTIME {
        out += &format!("add(\"{}\", \"{path}\", {})\n", named(path), quoted(text));
    }
    let mut main = String::new();
    for m in modules {
        out += &format!("add(\"{}\", ({}):sub(1, -2), {})\n", named(&m.path), quoted(&m.file), quoted(&m.lua));
        if m.runs {
            main = named(&m.path);
        }
    }
    out + &format!("require(\"{main}\")\n")
}

/// The command for an interpreter. In `lua5.4`, Windows would take `.4` for the end of
/// a file's name, and not look for `lua5.4.exe`.
pub(crate) fn interpreter(name: &str) -> Command {
    let numbered = name.rsplit('.').next().is_some_and(|end| end.parse::<u32>().is_ok());
    Command::new(if cfg!(windows) && numbered { format!("{name}.exe") } else { name.to_string() })
}

/// Compile a program that has a `main`.
pub(crate) fn compiled(entry: &Path) -> Result<Vec<Output>, String> {
    compiled_with(entry, &read, Ok)
}

/// The same with files from `read`. `place` can put the library of Rust functions elsewhere.
pub(crate) fn compiled_with(
    entry: &Path,
    read: Reader,
    place: impl FnOnce(PathBuf) -> Result<PathBuf, String>,
) -> Result<Vec<Output>, String> {
    let modules = compile_messages(entry, read).map_err(|all| {
        let texts: Vec<String> = all.iter().map(|m| m.text.clone()).collect();
        texts.join("\n") + &count(all.len(), "error") + "\n"
    })?;
    let mut modules = modules.0;
    if !modules.iter().any(|m| m.runs) {
        return Err(format!("error: `{}` has no `fn main()` or test to run\n", entry.display()));
    }
    let library = library(entry, &modules).and_then(|path| path.map(place).transpose());
    if let Some(path) = library.map_err(|e| format!("error: {e}\n"))? {
        modules.push(native_library(format!("return {}\n", quoted_line(&path.display().to_string()))));
    }
    Ok(modules)
}

/// Compile the Rust functions of a program, if it has some, and give the library's path.
pub fn library(entry: &Path, modules: &[Output]) -> Result<Option<PathBuf>, String> {
    let rust: Vec<_> = modules.iter().filter_map(|m| m.rust.clone()).collect();
    if rust.is_empty() {
        return Ok(None);
    }
    cargo::library(&Layout::of(entry).project, &rust).map(Some)
}

/// The module that says where the library is; see runtime/luajoon/native.lua.
fn native_library(lua: String) -> Output {
    let path = "luajoon/native_library.lua".to_string();
    Output { file: path.clone(), path, lua, runs: false, tests: false, rust: None }
}

/// The same for a library with this name beside that module.
pub fn native_library_beside(name: &str) -> Output {
    native_library(format!(
        "local here = debug.getinfo(1, \"S\").source:match(\"^@(.*[/\\\\])\") or \"./\"\nreturn here .. \"{name}\"\n"
    ))
}

/// Text as a Lua string on one line.
fn quoted_line(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"))
}

/// Whether a program needs what only `luajoon serve` has, although it is none for the web.
fn needs_server(modules: &[Output]) -> bool {
    modules.iter().any(|m| m.lua.contains("\"luajoon.postgres\"") || m.lua.contains("{ postgres = true, migrations"))
}

/// Whether to use the server's Lua: if a program needs it, if it has passwords or tokens, which
/// need libraries of the system on another Lua, or if it has mail, files or other programs to run,
/// for the connections, the pictures, the disk and the waiting.
fn runs_here(modules: &[Output], lua: Option<&str>) -> Result<bool, String> {
    if needs_server(modules) {
        return no_server(lua).map_or(Ok(true), Err);
    }
    let better = |m: &Output| {
        ["\"luajoon.auth\"", "\"luajoon.files\"", "\"luajoon.mail\"", "\"luajoon.process\""]
            .iter()
            .any(|name| m.lua.contains(name))
    };
    Ok(cfg!(feature = "serve") && lua.is_none() && modules.iter().any(better))
}

/// Whether the environment asks to send traces and the like, which only `luajoon`'s own Lua can.
fn sends(lua: Option<&str>) -> bool {
    let asks = |name: &str, value: &str| {
        name.starts_with("OTEL_EXPORTER_OTLP_") && name.ends_with("ENDPOINT") && !value.is_empty()
            || name.starts_with("OTEL_") && name.ends_with("_EXPORTER") && value.contains("otlp")
    };
    let mut all = std::env::vars_os();
    cfg!(feature = "serve")
        && lua.is_none()
        && all.any(|(name, value)| asks(&name.to_string_lossy(), &value.to_string_lossy()))
}

/// Why this can't run a program that needs the server.
fn no_server(lua: Option<&str>) -> Option<String> {
    if let Some(lua) = lua {
        return Some(format!("error: a program with Postgres runs on the Lua in `luajoon`, not on `{lua}`\n"));
    }
    let missing = "error: Postgres needs the server, and this `luajoon` was built without it\n";
    (!cfg!(feature = "serve")).then(|| missing.to_string())
}

#[cfg(feature = "serve")]
fn run_here(entry: &Path, modules: Vec<Output>, args: &[&str]) -> ExitCode {
    crate::serve::run_once(entry, modules, args)
}

#[cfg(not(feature = "serve"))]
fn run_here(_: &Path, _: Vec<Output>, _: &[&str]) -> ExitCode {
    ExitCode::FAILURE
}

/// Compile a program to one Lua file, which removes itself when it starts.
pub(crate) fn prepare(entry: &Path) -> Result<PathBuf, String> {
    write_bundle(entry, &compiled(entry)?)
}

fn write_bundle(entry: &Path, modules: &[Output]) -> Result<PathBuf, String> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let name = format!("luajoon-{}-{}.lua", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
    let path = std::env::temp_dir().join(name);
    let mut file = std::fs::OpenOptions::new();
    let file = file.write(true).create_new(true).open(&path);
    let written = file.and_then(|mut f| std::io::Write::write_all(&mut f, bundle(entry, modules).as_bytes()));
    written.map_err(|e| format!("error: can't write `{}`: {e}\n", path.display()))?;
    Ok(path)
}

pub fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn no_lua(lua: Option<&str>) -> String {
    match lua {
        Some(lua) => format!("error: can't run `{lua}`"),
        None => "error: this needs LuaJIT or Lua 5.4; install one, or name it with `--lua <command>`".to_string(),
    }
}

/// Run a program in place of this one, with the same input and output. With `trace`, it
/// also writes what `luajoon.log` calls a trace.
pub fn run(entry: &Path, lua: Option<&str>, trace: bool, args: &[&str]) -> ExitCode {
    let prepared = compiled(entry).and_then(|modules| match runs_here(&modules, lua)? || sends(lua) {
        true => Ok(Err(modules)),
        false => write_bundle(entry, &modules).map(Ok),
    });
    let path = match prepared {
        Ok(Ok(path)) => path,
        Ok(Err(modules)) => {
            if trace {
                std::env::set_var("LUAJOON_TRACE", "tree");
            }
            return run_here(entry, modules, args);
        }
        Err(text) => {
            eprint!("{text}");
            return ExitCode::FAILURE;
        }
    };
    let luas = lua.map_or(LUAS.to_vec(), |l| vec![l]);
    for command in luas {
        let mut command = interpreter(command);
        command.arg(&path).args(args);
        if trace {
            command.env("LUAJOON_TRACE", "tree");
        }
        // Ctrl+C must reach the program, and its cleanup must finish first.
        #[cfg(unix)]
        let _ = std::os::unix::process::CommandExt::exec(&mut command);
        #[cfg(not(unix))]
        if let Ok(status) = command.status() {
            return ExitCode::from(status.code().unwrap_or(1) as u8);
        }
    }
    let _ = std::fs::remove_file(&path);
    eprintln!("{}", no_lua(lua));
    ExitCode::FAILURE
}

// Tests -------------------------------------------------------------------------------

/// Whether a file is a test, going by its name.
pub(crate) fn is_test(name: &str) -> bool {
    name == "test.joon" || name.ends_with("_test.joon")
}

/// The files in a directory whose names `pick` takes, in order.
pub(crate) fn find(dir: &Path, pick: fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let mut all: Vec<_> = entries.flatten().collect();
    all.sort_by_key(|e| e.file_name());
    for e in all {
        let (path, name) = (e.path(), e.file_name().to_string_lossy().to_string());
        // Links could lead back here.
        let Ok(kind) = e.file_type() else { continue };
        if kind.is_dir() {
            if !name.starts_with('.') && !matches!(name.as_str(), "build" | "target" | "node_modules") {
                find(&path, pick, out);
            }
        } else if pick(&name) {
            out.push(path);
        }
    }
}

/// Wait for a program, whose output goes to pipes. Gives its status and what it wrote.
pub(crate) fn finish(mut child: Child, limit: Duration) -> Result<(ExitStatus, String, String), String> {
    type Kept = Arc<Mutex<Vec<u8>>>;
    fn collect(from: Option<impl Read + Send + 'static>) -> (JoinHandle<()>, Kept) {
        let kept = Kept::default();
        let into = kept.clone();
        let reader = std::thread::spawn(move || {
            let Some(mut from) = from else { return };
            let mut part = [0; 8192];
            while let Ok(n @ 1..) = from.read(&mut part) {
                into.lock().unwrap_or_else(|e| e.into_inner()).extend(&part[..n]);
            }
        });
        (reader, kept)
    }
    let text = |kept: &Kept| String::from_utf8_lossy(&kept.lock().unwrap_or_else(|e| e.into_inner())).to_string();
    let ((out, printed), (err, problems)) = (collect(child.stdout.take()), collect(child.stderr.take()));
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() < limit => std::thread::sleep(Duration::from_millis(2)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                // Something that it started may still hold the pipes, so don't wait for their end.
                let all = text(&printed) + &text(&problems);
                return Err(format!("{all}it was stopped after {} seconds\n", limit.as_secs()));
            }
        }
    };
    let _ = (out.join(), err.join());
    Ok((status, text(&printed), text(&problems)))
}

/// How many tests passed and failed, by the last line of a program with tests.
fn counts(printed: &str) -> Option<(usize, usize)> {
    let (passed, failed) = printed.lines().last()?.strip_suffix(" failed")?.split_once(" passed, ")?;
    Some((passed.parse().ok()?, failed.parse().ok()?))
}

/// How a file did: how many tests passed and failed, where a `main` is one, and what is wrong.
struct Tested {
    passed: usize,
    failed: usize,
    problem: Option<String>,
}

/// Run the tests of one file. Gives an error if that wasn't possible.
fn test_one(entry: &Path, lua: Option<&str>) -> Result<Tested, String> {
    let modules = compiled(entry)?;
    let named = modules.iter().any(|m| m.tests);
    let mut commands = Vec::new();
    let mut path = None;
    if runs_here(&modules, lua)? {
        // In a process of its own, so that it can be stopped.
        let this = std::env::current_exe().map_err(|e| format!("error: can't find `luajoon`: {e}\n"))?;
        let mut command = Command::new(this);
        command.arg("run").arg(entry);
        commands.push(command);
    } else {
        let file = write_bundle(entry, &modules)?;
        for name in lua.map_or(LUAS.to_vec(), |l| vec![l]) {
            let mut command = interpreter(name);
            command.arg(&file);
            commands.push(command);
        }
        path = Some(file);
    }
    let mut child = None;
    for mut command in commands {
        command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        if let Ok(c) = command.spawn() {
            child = Some(c);
            break;
        }
    }
    let Some(child) = child else {
        let _ = path.map(std::fs::remove_file);
        return Err(no_lua(lua) + "\n");
    };
    let (status, out, err) = finish(child, LIMIT)?;
    let counted = named.then(|| counts(&out)).flatten();
    if status.success() {
        return Ok(Tested { passed: counted.map_or(1, |(passed, _)| passed), failed: 0, problem: None });
    }
    // The last line has the numbers, which are added to those of the other files.
    let shown = counted.map_or(out.as_str(), |_| out.trim_end().rsplit_once('\n').map_or("", |(rest, _)| rest));
    let mut problem = format!("{}\n{err}", shown.trim_end());
    let Some((passed, failed)) = counted else {
        problem += &match status.code() {
            Some(code) => format!("it ended with status {code}\n"),
            None => "it was killed\n".to_string(),
        };
        return Ok(Tested { passed: 0, failed: 1, problem: Some(problem) });
    };
    Ok(Tested { passed, failed: failed.max(1), problem: Some(problem) })
}

/// Run the tests in some files and directories.
pub fn test(paths: &[&str], lua: Option<&str>) -> ExitCode {
    let mut files = Vec::new();
    for path in paths {
        let path = Path::new(path);
        if path.is_dir() {
            find(path, is_test, &mut files);
        } else {
            files.push(path.to_path_buf());
        }
    }
    if files.is_empty() {
        eprintln!("error: there are no files called `test.joon` or `..._test.joon` here");
        return ExitCode::from(2);
    }
    let (mut passed, mut failed) = (0, 0);
    for file in &files {
        // Shorter, and the way that the errors name it.
        let file = file.strip_prefix(".").unwrap_or(file);
        let done = test_one(file, lua).unwrap_or_else(|e| Tested { passed: 0, failed: 1, problem: Some(e) });
        passed += done.passed;
        failed += done.failed;
        match done.problem {
            None => println!("ok      {}", file.display()),
            Some(problem) => {
                println!("FAILED  {}", file.display());
                problem.lines().for_each(|l| println!("{}", format!("  {l}").trim_end()));
            }
        }
    }
    println!("{passed} passed, {failed} failed");
    if failed == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_any_text() {
        assert_eq!(quoted("a"), "[[\na\n]]");
        assert_eq!(quoted("t[x[1]] ]=]"), "[==[\nt[x[1]] ]=]\n]==]");
    }
}
