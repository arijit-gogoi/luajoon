//! `luajoon serve`: compile a web app and answer its visitors, with the server in `server/`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use luajoon_server::{Module, Options, Program};

use crate::native::cargo;
use crate::project::{join, Output, RUNTIME};
use crate::run::{compiled, find, named, read};

/// What follows `serve` on the command line.
pub struct Request<'a> {
    pub(crate) file: &'a Path,
    pub(crate) options: Options,
}

impl<'a> Request<'a> {
    /// Gives what is wrong with the command, if it isn't just unknown.
    pub fn read(args: &[&'a str]) -> Result<Request<'a>, Option<String>> {
        match Options::read(args)? {
            (options, rest) if rest.len() == 1 => Ok(Request { file: Path::new(rest[0]), options }),
            _ => Err(None),
        }
    }
}

pub(crate) fn program(entry: &Path, compiled: Vec<Output>) -> Result<Program, String> {
    let dir = entry.parent().unwrap_or(Path::new(""));
    let module = |path: &str, file: String, lua: &str| Module { name: named(path), file, lua: lua.to_string() };
    let mut modules: Vec<Module> = RUNTIME.iter().map(|(path, lua)| module(path, path.to_string(), lua)).collect();
    let mut main = None;
    for m in compiled {
        let file = join(dir, &m.path).with_extension("joon").display().to_string();
        let new = module(&m.path, file, &m.lua);
        if m.runs {
            main = Some(new);
        } else {
            modules.push(new);
        }
    }
    let main = main.ok_or("error: there is no `fn main()`\n")?;
    Ok(Program { modules, main, dir: dir.to_path_buf(), native: None })
}

pub fn serve(request: &Request) -> ExitCode {
    let program = match compiled(request.file).and_then(|all| program(request.file, all)) {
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
    let program = Program { modules, main: new(name, lua), dir: PathBuf::new(), native: None };
    luajoon_server::run_once(program, Vec::new())
}

/// Compile a web app into one program in `dir`, with the server, its Rust functions and
/// the Lua files that it declares. Gives its path.
pub fn build(entry: &Path, modules: Vec<Output>, dir: &Path) -> Result<PathBuf, String> {
    let root = entry.parent().unwrap_or(Path::new(""));
    let rust: Vec<_> = modules.iter().filter_map(|m| m.rust.clone()).collect();
    let mut program = program(entry, modules)?;
    let mut declared = Vec::new();
    let near = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    find(near, |name| name.ends_with(".d.joon"), &mut declared);
    for file in declared {
        let lua = PathBuf::from(file.to_string_lossy().replace(".d.joon", ".lua"));
        let path = lua.strip_prefix(near).unwrap_or(&lua).to_string_lossy().replace('\\', "/");
        if let Some(text) = read(&lua) {
            program.modules.push(Module { name: named(&path), file: lua.display().to_string(), lua: text });
        }
    }
    let made = cargo::program(root, &program, &rust)?;
    let name = entry.file_stem().unwrap_or_default().to_string_lossy() + std::env::consts::EXE_SUFFIX;
    let path = dir.join(&*name);
    let copied = std::fs::create_dir_all(dir).and_then(|()| {
        // A program that runs can't be written to, but another can take its name.
        let _ = std::fs::remove_file(&path);
        std::fs::copy(&made, &path)
    });
    copied.map_err(|e| format!("can't write `{}`: {e}", path.display()))?;
    Ok(path)
}
