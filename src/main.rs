//! The `luajoon` command.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use luajoon::project::{compile_warning, describe, RUNTIME};

const USAGE: &str = "\
Usage:
  luajoon check <file.joon>             Report errors
  luajoon build <file.joon> [-o <dir>]  Write Lua to <dir> (default: build)
  luajoon client <file.openapi.json>    Show what importing an API's description gives
  luajoon lsp                           Serve an editor over stdin and stdout

The file is the program's entry point; the modules it imports are found next to
it. The output includes the runtime, so `cd build && luajit main.lua` runs it.
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (file, out) = match args.as_slice() {
        ["check", file] => (*file, None),
        ["build", file] => (*file, Some(PathBuf::from("build"))),
        ["build", file, "-o", dir] | ["build", "-o", dir, file] => (*file, Some(PathBuf::from(dir))),
        ["lsp"] | ["lsp", "--stdio"] => return ExitCode::from(luajoon::lsp::run()),
        ["client", file] => {
            return match describe(Path::new(file), &|p| std::fs::read_to_string(p).ok()) {
                Ok(text) => {
                    print!("{text}");
                    ExitCode::SUCCESS
                }
                Err(msg) => {
                    eprintln!("error: {msg}");
                    ExitCode::FAILURE
                }
            };
        }
        ["--version" | "-V"] => {
            println!("luajoon {}", env!("CARGO_PKG_VERSION"));
            return ExitCode::SUCCESS;
        }
        ["--help" | "-h" | "help"] => {
            print!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprint!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let modules = match compile_warning(Path::new(file), &|p| std::fs::read_to_string(p).ok()) {
        Ok((modules, warnings)) => {
            warnings.iter().for_each(|w| eprintln!("{w}"));
            modules
        }
        Err(errors) => {
            eprintln!("{}", errors.join("\n"));
            let n = errors.len();
            eprintln!("{n} error{}", if n == 1 { "" } else { "s" });
            return ExitCode::FAILURE;
        }
    };
    let Some(dir) = out else { return ExitCode::SUCCESS };
    let files = modules.iter().map(|m| (m.path.as_str(), m.lua.as_str())).chain(RUNTIME.iter().copied());
    for (path, text) in files {
        let path = dir.join(path);
        let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(&path, text));
        if let Err(e) = written {
            eprintln!("error: can't write `{}`: {e}", path.display());
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}
