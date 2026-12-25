//! `luajoon serve`: compile a web app and answer its visitors, with the server in `server/`.

use std::net::{SocketAddr, ToSocketAddrs};
use std::path::Path;
use std::process::ExitCode;

use luajoon_server::{Module, Options, Program};

use crate::project::{join, RUNTIME};
use crate::run::{compiled, named};

const ADDRESS: &str = "127.0.0.1:8080";
/// More threads than this are probably a mistake.
const MAX_THREADS: usize = 1024;
/// Megabytes for each dictionary of `luajoon.shared`.
const SHARED: usize = 10;

/// What follows `serve` on the command line.
pub struct Request<'a> {
    file: &'a Path,
    options: Options,
}

/// An address such as `0.0.0.0:8080`, or only a port.
fn address(text: &str) -> Option<SocketAddr> {
    if let Ok(port) = text.parse::<u16>() {
        return Some(SocketAddr::from(([127, 0, 0, 1], port)));
    }
    text.to_socket_addrs().ok()?.next()
}

impl<'a> Request<'a> {
    /// Gives what is wrong with the command, if it isn't just unknown.
    pub fn read(args: &[&'a str]) -> Result<Request<'a>, Option<String>> {
        let (mut file, mut listen, mut shared) = (None, ADDRESS, SHARED);
        let mut luas = std::thread::available_parallelism().map_or(1, |n| n.get());
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            match *arg {
                "--listen" => listen = args.next().ok_or(None)?,
                "--threads" => {
                    let count = args.next().ok_or(None)?;
                    let fits = |n: &usize| (1..=MAX_THREADS).contains(n);
                    let wrong = || format!("`--threads` takes a number from 1 to {MAX_THREADS}, not `{count}`");
                    luas = count.parse().ok().filter(fits).ok_or_else(wrong)?;
                }
                "--shared-memory" => {
                    let size = args.next().ok_or(None)?;
                    let fits = |n: &usize| (1..=1024 * 1024).contains(n);
                    let wrong = || format!("`--shared-memory` takes a number of megabytes, not `{size}`");
                    shared = size.parse().ok().filter(fits).ok_or_else(wrong)?;
                }
                arg if arg.starts_with('-') || file.is_some() => return Err(None),
                arg => file = Some(Path::new(arg)),
            }
        }
        let wrong = || format!("`{listen}` isn't an address to listen on, such as `{ADDRESS}` or `8080`");
        let address = address(listen).ok_or_else(wrong)?;
        Ok(Request { file: file.ok_or(None)?, options: Options { address, shared: shared * 1024 * 1024, luas } })
    }
}

fn program(entry: &Path) -> Result<Program, String> {
    let dir = entry.parent().unwrap_or(Path::new(""));
    let module = |path: &str, file: String, lua: &str| Module { name: named(path), file, lua: lua.to_string() };
    let mut modules: Vec<Module> = RUNTIME.iter().map(|(path, lua)| module(path, path.to_string(), lua)).collect();
    let mut main = None;
    for m in compiled(entry)? {
        let file = join(dir, &m.path).with_extension("joon").display().to_string();
        let new = module(&m.path, file, &m.lua);
        if m.runs {
            main = Some(new);
        } else {
            modules.push(new);
        }
    }
    let main = main.ok_or("error: there is no `fn main()`\n")?;
    Ok(Program { modules, main, dir: dir.to_path_buf() })
}

pub fn serve(request: &Request) -> ExitCode {
    let program = match program(request.file) {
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
