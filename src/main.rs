//! The `luajoon` command.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use luajoon::layout::{first_file, NO_PROGRAM};
use luajoon::project::{compile_messages, describe, describe_rust, json_report, openapi, Message, Output, RUNTIME};
use luajoon::run::count;
use luajoon::{bench, doc, impact, new, run};

const USAGE: &str = "\
Usage:
  luajoon guide                          How to write LuaJoon; start here
  luajoon doc [<module> or <name>]       What the modules that come with it offer
  luajoon new <directory>                Make a project with a first page and a test
  luajoon check [--json] [<file.joon>...] Report errors
  luajoon run [<file.joon>] [<args>...]  Compile and run a program
  luajoon serve [<file.joon>]            Compile a web app and serve it
  luajoon dev [<file.joon>]              The same while you work on it: saving refreshes the browser
  luajoon migrate <command>              Change a database's tables: add, info, run, revert
  luajoon database <command>             Create or delete a database: create, setup, drop, reset
  luajoon test [<file or directory>...]  Run test.joon and ..._test.joon (default: here)
  luajoon bench [<file or directory>...] Measure what bench.joon and ..._bench.joon do
  luajoon build [<file.joon>] [-o <dir>] Write Lua to <dir> (default: build)
  luajoon build --program [<file.joon>] [-o <dir>]
                                         Make one file that runs without LuaJoon (default: here)
  luajoon impact [--json] <name> [<path>] What a change to it would reach, before you make it
  luajoon map [--json] [<path>]          The modules of a program, with what each offers
  luajoon openapi [<file.joon>]          Describe a program's own API as OpenAPI
  luajoon client <file.openapi.json>     Show what importing an API's description gives
  luajoon lsp                            Serve an editor over stdin and stdout

The file is the program's entry point. Without one, it is `src/main.joon`, or else `main.joon`;
`luajoon run -- <args>` then passes arguments. The modules it imports are found next to it. In a
project, a directory with `src/main.joon`, they are in `src/`, also for the tests in `tests/`, and
`native/` and `migrations/` are beside `src/`. `check` also takes a module without `main`. `run` and `test` use LuaJIT, or else
Lua 5.4; `--lua <command>` right after them names another. `run --trace` also writes
every step with its time to stderr, when the program ends. `test --seed <n>` makes up the
same values as before, for tests that call `forAll` of `luajoon.samples`.

`serve` listens on 127.0.0.1:8080, unless `--listen <address or port>` names another.
It uses every processor core, or as many as `--threads <n>` says.
Each dictionary of `luajoon.shared` holds 10 MB, or what `--shared-memory <MB>` says.
Each core's Lua can hold 512 MB, or what `--memory <MB>` says.
One address can send 6000 requests a minute (`--requests <n>`) and have 1000 connections
(`--connections <n>`). 0 is no limit. If another server such as Caddy is in front, name its
address with `--proxy 127.0.0.1`, so that each visitor counts and not that server.
`--metrics 9090` shows how many requests, errors and slow pages there were, on
http://127.0.0.1:9090, where visitors can't see it.

`dev` takes the options of `serve`. When you save a file that the program uses, the program
starts again and open pages reload. If it doesn't compile, they show why.

`migrate` and `database` work with the files in `migrations/`, and with the database that
`--database-url` or DATABASE_URL names. `luajoon migrate` shows all their options.

`impact` takes a function, a type, `Type.field`, a route such as \"GET /notes\", or an SQL
table. It and `map` look at every program in a directory (default: here). A
file narrows the question down to what is in it.

`bench` runs on both LuaJIT and Lua 5.4, unless `--lua <command>` names one. `--save`
keeps the results, and later runs say what got faster or slower. It takes `--json` too.

`build --program hello.joon` makes the program `hello`, which runs on other computers of the same
kind without LuaJoon or Lua. A web app has its server inside, and takes the options of `serve`.
It takes about a second, and needs Rust only for functions in Rust. Those, in a crate `native/`
next to the program or to `src/`, work with `run`, `serve`, `test` and `build` too;
`luajoon doc native.<file>` shows what a file offers.

`build` includes the runtime, so `cd build && luajit main.lua` runs main.joon.
With `--strict`, `build` and `check` treat warnings as errors: they fail, and `build` writes
nothing. Both take `--json`, which prints one object on stdout:
{\"ok\": false, \"problems\": [{\"severity\", \"message\", \"notes\", \"file\", \"line\", \"column\", ...}]}
";

/// More errors than this rarely help, and one mistake can cause many.
const SHOWN: usize = 50;

fn main() -> ExitCode {
    // This may be a program that `build --program` made.
    #[cfg(feature = "serve")]
    if let Some(status) = luajoon::attach::start() {
        return status;
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut args: Vec<&str> = args.iter().map(String::as_str).collect();
    // What follows the file of `run` belongs to the program.
    let own = if args.first() == Some(&"run") { 1 } else { args.len() };
    let json = args[..own].contains(&"--json") && matches!(args[0], "check" | "build" | "impact" | "map");
    if json {
        args.retain(|a| *a != "--json");
    }
    let strict = args[..own.min(args.len())].contains(&"--strict") && matches!(args[0], "check" | "build");
    if strict {
        args.retain(|a| *a != "--strict");
    }
    let program = args[..own.min(args.len())].contains(&"--program") && args[0] == "build";
    if program {
        args.retain(|a| *a != "--program");
    }
    let how = How { json, strict, program };
    // Before the file of `run`, `--trace` can stand on either side of `--lua <command>`.
    let mut trace = false;
    if let ["run", rest @ ..] = args.as_slice() {
        let at = if rest.first() == Some(&"--lua") { 3 } else { 1 };
        if args.get(at) == Some(&"--trace") {
            trace = true;
            args.remove(at);
        }
    }
    let mut lua = None;
    if let (Some("run" | "test"), Some(at)) = (args.first().copied(), args.iter().position(|a| *a == "--lua")) {
        if at + 1 < args.len() && (at == 1 || args[0] == "test") {
            lua = Some(args[at + 1]);
            args.drain(at..at + 2);
        }
    }
    if let (Some(&"test"), Some(at)) = (args.first(), args.iter().position(|a| *a == "--seed")) {
        match args.get(at + 1).and_then(|n| n.parse::<u32>().ok()) {
            // The tests are programs of their own.
            Some(seed) => std::env::set_var("LUAJOON_SEED", seed.to_string()),
            None => {
                eprintln!("error: `--seed` takes the number that a failed test showed");
                return ExitCode::from(2);
            }
        }
        args.drain(at..at + 2);
    }
    // Without the program's file, look for it.
    let found;
    let at = match args.as_slice() {
        ["check" | "build" | "openapi"] | ["build", "-o", _] | ["run"] => Some(1),
        ["run", "--", ..] => {
            args.remove(1);
            Some(1)
        }
        _ => None,
    };
    if let Some(at) = at {
        let Some(file) = first_file() else {
            return report(true, &[Message::plain(NO_PROGRAM.into())], how);
        };
        found = file.display().to_string();
        args.insert(at, &found);
    }
    match args.as_slice() {
        ["new", dir] if !dir.starts_with('-') => new::new(dir),
        ["check", files @ ..] if !files.is_empty() && !files.iter().any(|f| f.starts_with('-')) => check(files, how),
        // A program is one file, which needs no directory of its own.
        ["build", file] => build(file, Path::new(if program { "." } else { "build" }), how),
        ["build", file, "-o", dir] | ["build", "-o", dir, file] => build(file, Path::new(dir), how),
        ["run", word, ..] if !word.starts_with('-') && !word.ends_with(".joon") && first_file().is_some() => {
            let file = first_file().unwrap_or_default();
            let instead = format!("`luajoon run -- {word}` gives it to `{}`", file.display());
            eprintln!("error: `{word}` isn't a .joon source file; {instead}");
            ExitCode::FAILURE
        }
        ["run", file, rest @ ..] if !file.starts_with('-') => run::run(Path::new(file), lua, trace, rest),
        ["serve", rest @ ..] => serve(rest, false),
        ["dev", rest @ ..] => serve(rest, true),
        ["migrate" | "database" | "db", ..] => luajoon::migrate::migrate(&args),
        ["test"] => run::test(&["."], lua),
        ["test", paths @ ..] if !paths.iter().any(|p| p.starts_with('-')) => run::test(paths, lua),
        ["bench", rest @ ..] => match bench::Options::read(rest) {
            Some(options) => bench::bench(&options),
            None => {
                eprint!("{USAGE}");
                ExitCode::from(2)
            }
        },
        ["impact", name] => ask(impact::impact(name, Path::new("."), json)),
        ["impact", name, path] => ask(impact::impact(name, Path::new(path), json)),
        ["map"] => ask(impact::map(Path::new("."), json)),
        ["map", path] => ask(impact::map(Path::new(path), json)),
        ["guide"] => show(doc::GUIDE),
        ["doc"] => show(&doc::list()),
        ["doc", name] => match doc::find(name) {
            Some(text) => show(&text),
            None if name.split('.').next() == Some("native") => match describe_rust(Path::new(""), name, &read) {
                Ok(text) => show(&text),
                Err(errors) => report(true, &errors, how),
            },
            None => {
                eprintln!("error: nothing is called `{name}`; `luajoon doc` lists every name");
                ExitCode::FAILURE
            }
        },
        ["lsp"] | ["lsp", "--stdio"] => ExitCode::from(luajoon::lsp::run()),
        ["openapi", file] if !file.starts_with('-') => match openapi(Path::new(file), &read) {
            Ok((text, messages)) => {
                messages.iter().for_each(|m| eprintln!("{}", m.text));
                show(&text)
            }
            Err(errors) => report(true, &errors, how),
        },
        ["client", file] => match describe(Path::new(file), &read) {
            Ok(text) => show(&text),
            Err(msg) => {
                eprintln!("error: {msg}");
                ExitCode::FAILURE
            }
        },
        ["--version" | "-V"] => show(&format!("luajoon {}\n", env!("CARGO_PKG_VERSION"))),
        ["--help" | "-h" | "help"] => show(USAGE),
        _ => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

#[cfg(feature = "serve")]
fn serve(args: &[&str], dev: bool) -> ExitCode {
    match luajoon::serve::Request::read(args) {
        Ok(request) if dev => luajoon::dev::develop(request),
        Ok(request) => luajoon::serve::serve(&request),
        Err(problem) => {
            match problem {
                Some(problem) => eprintln!("error: {problem}"),
                None => eprint!("{USAGE}"),
            }
            ExitCode::from(2)
        }
    }
}

#[cfg(not(feature = "serve"))]
fn serve(_: &[&str], _: bool) -> ExitCode {
    eprintln!("error: this `luajoon` was built without its server");
    ExitCode::FAILURE
}

#[cfg(feature = "serve")]
fn program(entry: &Path, modules: Vec<Output>, dir: &Path) -> Result<(PathBuf, Vec<String>), String> {
    if !modules.iter().any(|m| m.runs) {
        return Err(format!("`{}` has no `fn main()` or test to run", entry.display()));
    }
    luajoon::serve::build(entry, modules, dir)
}

#[cfg(not(feature = "serve"))]
fn program(_: &Path, _: Vec<Output>, _: &Path) -> Result<(PathBuf, Vec<String>), String> {
    Err("this `luajoon` was built without its server".into())
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

fn show(text: &str) -> ExitCode {
    // A pipe that is closed early, as by `head`, is no reason to panic.
    let _ = std::io::stdout().write_all(text.as_bytes());
    ExitCode::SUCCESS
}

fn ask(answer: Result<String, String>) -> ExitCode {
    match answer {
        Ok(text) => show(&text),
        Err(msg) => {
            eprintln!("error: {msg}");
            ExitCode::FAILURE
        }
    }
}

/// How to report what the compiler said.
#[derive(Clone, Copy)]
struct How {
    json: bool,
    /// Warnings count as errors.
    strict: bool,
    /// Make one program instead of Lua files.
    program: bool,
}

/// Print what the compiler said, and turn it into an exit code. Without errors, the
/// messages are warnings.
fn report(errors: bool, messages: &[Message], how: How) -> ExitCode {
    let ok = !errors && (messages.is_empty() || !how.strict);
    if how.json {
        println!("{}", json_report(ok, messages));
    } else if !messages.is_empty() {
        let texts: Vec<&str> = messages.iter().map(|m| m.text.as_str()).take(SHOWN).collect();
        let all = count(messages.len(), if errors { "error" } else { "warning" });
        let more =
            if messages.len() > SHOWN { format!(", of which the first {SHOWN} are shown") } else { String::new() };
        let why = if errors || ok { "" } else { ", which `--strict` treats as errors" };
        let total = if ok { String::new() } else { format!("\n{all}{why}{more}") };
        eprintln!("{}{total}", texts.join("\n"));
    }
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn check(files: &[&str], how: How) -> ExitCode {
    let (mut errors, mut warnings): (Vec<Message>, Vec<Message>) = (Vec::new(), Vec::new());
    for file in files {
        let (all, new) = match compile_messages(Path::new(file), &read) {
            Ok((_, new)) => (&mut warnings, new),
            Err(new) => (&mut errors, new),
        };
        // Files can share a module, whose messages then come twice.
        for m in new {
            if !all.iter().any(|old| old.text == m.text) {
                all.push(m);
            }
        }
    }
    if errors.is_empty() {
        report(false, &warnings, how)
    } else {
        report(true, &errors, how)
    }
}

fn build(file: &str, dir: &Path, how: How) -> ExitCode {
    let (mut modules, warnings) = match compile_messages(Path::new(file), &read) {
        Ok(done) => done,
        Err(errors) => return report(true, &errors, how),
    };
    if how.strict && !warnings.is_empty() {
        return report(false, &warnings, how);
    }
    let failed = |problem: String| {
        eprintln!("error: {problem}");
        ExitCode::FAILURE
    };
    if how.program {
        return match program(Path::new(file), modules, dir) {
            Ok((path, missing)) => {
                missing.iter().for_each(|note| eprintln!("{note}"));
                eprintln!("Made {}", path.display());
                report(false, &warnings, how)
            }
            Err(problem) => failed(problem),
        };
    }
    match run::library(Path::new(file), &modules) {
        Ok(None) => {}
        Ok(Some(library)) => {
            let name = format!("native_library{}", std::env::consts::DLL_SUFFIX);
            let to = dir.join("luajoon").join(&name);
            // Not over the old one, which a server may still use.
            let _ = std::fs::remove_file(&to);
            if let Err(e) = std::fs::create_dir_all(dir.join("luajoon")).and_then(|()| std::fs::copy(library, &to)) {
                return failed(format!("can't write `{}`: {e}", to.display()));
            }
            modules.push(run::native_library_beside(&name));
        }
        Err(problem) => return failed(problem),
    }
    let files = modules.iter().map(|m| (m.path.as_str(), m.lua.as_str())).chain(RUNTIME.iter().copied());
    for (path, text) in files {
        let path = dir.join(path);
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, text));
        if let Err(e) = written {
            eprintln!("error: can't write `{}`: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }
    report(false, &warnings, how)
}
