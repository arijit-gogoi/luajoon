//! `luajoon serve`: compile a web app and answer its visitors, with the server in `server/`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use luajoon_server::{Module, Options, Program};

use crate::attach;
use crate::graph::serves;
use crate::layout::{first_file, here, Layout, NO_PROGRAM};
use crate::native::cargo;
use crate::project::{Output, RUNTIME};
use crate::run::{compiled, find, named, read};

/// What follows `serve` on the command line.
pub struct Request {
    pub(crate) file: PathBuf,
    pub(crate) options: Options,
}

impl Request {
    /// Gives what is wrong with the command, if it isn't just unknown.
    pub fn read(args: &[&str]) -> Result<Request, Option<String>> {
        match Options::read(args)? {
            (options, rest) if rest.len() == 1 => Ok(Request { file: PathBuf::from(rest[0]), options }),
            (options, rest) if rest.is_empty() => {
                first_file().map(|file| Request { file, options }).ok_or(Some(NO_PROGRAM.into()))
            }
            _ => Err(None),
        }
    }
}

pub(crate) fn program(entry: &Path, compiled: Vec<Output>) -> Result<Program, String> {
    let module = |path: &str, file: String, lua: &str| Module { name: named(path), file, lua: lua.to_string() };
    let mut modules: Vec<Module> = RUNTIME.iter().map(|(path, lua)| module(path, path.to_string(), lua)).collect();
    let mut main = None;
    for m in compiled {
        let new = module(&m.path, m.file, &m.lua);
        if m.runs {
            main = Some(new);
        } else {
            modules.push(new);
        }
    }
    let main = main.ok_or("error: there is no `fn main()`\n")?;
    Ok(Program { modules, main, dirs: Layout::of(entry).roots().cloned().collect(), native: None })
}

pub fn serve(request: &Request) -> ExitCode {
    let program = match compiled(&request.file).and_then(|all| program(&request.file, all)) {
        Ok(program) => program,
        Err(text) => {
            eprint!("{text}");
            return ExitCode::FAILURE;
        }
    };
    let ready = |address| eprintln!("Serving {} on http://{address} until Ctrl+C", request.file.display());
    match luajoon_server::serve(program, &request.options, ready) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}

/// Run a program's `main` once, on the server's Lua.
pub fn run_once(entry: &Path, modules: Vec<Output>, args: &[&str]) -> ExitCode {
    let args = args.iter().map(|a| a.to_string()).collect();
    match program(entry, modules).and_then(|p| luajoon_server::run_once(p, args)) {
        Ok(status) => ExitCode::from(status),
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}

/// Run a Lua program that comes with the compiler, with one more module. Gives its status.
pub fn run_lua(name: &str, lua: &str, extra: (&str, String)) -> Result<u8, String> {
    let new = |name: &str, lua: &str| Module { name: name.to_string(), file: name.to_string(), lua: lua.to_string() };
    let mut modules: Vec<Module> = RUNTIME.iter().map(|(path, lua)| new(&named(path), lua)).collect();
    modules.push(new(extra.0, &extra.1));
    let program = Program { modules, main: new(name, lua), dirs: Vec::new(), native: None };
    luajoon_server::run_once(program, Vec::new())
}

/// Make one file of a program in `dir`, with everything that it needs from LuaJoon, and the Lua
/// files that it declares. Gives its path, and what the program will miss elsewhere.
pub fn build(entry: &Path, modules: Vec<Output>, dir: &Path) -> Result<(PathBuf, Vec<String>), String> {
    let layout = Layout::of(entry);
    let web = serves(entry, &read);
    let rust: Vec<_> = modules.iter().filter_map(|m| m.rust.clone()).collect();
    let own = modules.len() - 1;
    let mut program = program(entry, modules)?;
    // Those of the program follow the runtime.
    program.modules.rotate_left(RUNTIME.len());
    let mut declared = Vec::new();
    let near = here(&layout.modules);
    find(near, |name| name.ends_with(".d.joon"), &mut declared);
    let (mut added, mut missing) = (Vec::new(), Vec::new());
    for file in declared {
        let lua = PathBuf::from(file.to_string_lossy().replace(".d.joon", ".lua"));
        let path = lua.strip_prefix(near).unwrap_or(&lua).to_string_lossy().replace('\\', "/");
        let name = named(&path);
        if let Some(text) = read(&lua) {
            added.push(Module { name, file: lua.display().to_string(), lua: text });
            continue;
        }
        let wanted = format!("require(\"{name}\")");
        if !program.modules[..own].iter().chain([&program.main]).any(|m| m.lua.contains(&wanted)) {
            continue;
        }
        if name == "luv" {
            return Err("a program in one file has no `luv`, since its timers and connections are Rust's; \
                        `luajoon build` writes Lua files that can use it"
                .into());
        }
        let why = format!("since there is no `{}`", lua.display());
        let what = "It has to be on the computer, and in Lua, since libraries in C can't be used";
        missing.push(format!("note: `{name}` isn't in the program, {why}. {what}"));
    }
    let path = attach::path(entry, &layout, dir);
    let path = path.strip_prefix(".").map(Path::to_path_buf).unwrap_or(path);
    std::fs::create_dir_all(dir).map_err(|e| format!("can't write `{}`: {e}", dir.display()))?;
    if rust.is_empty() {
        let all = [&program.main].into_iter().chain(&program.modules[..own]).chain(&added);
        attach::write(&path, web, &all.collect::<Vec<_>>())?;
        return Ok((path, missing));
    }
    // Before Cargo takes its minutes.
    attach::clear(&path)?;
    program.modules.extend(added);
    let made = cargo::program(&layout.project, &program, &rust, web)?;
    std::fs::copy(&made, &path).map_err(|e| format!("can't write `{}`: {e}", path.display()))?;
    Ok((path, missing))
}
