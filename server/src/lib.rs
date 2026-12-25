//! Runs LuaJoon programs as web servers.
//!
//! Each processor core has a thread with a Lua of its own, which runs the whole program and
//! never waits for anything but events. A request stays with one of them.
//! Everything that takes time happens elsewhere, and ends with an [`Event`]:
//!
//! - `web.rs` has the connections from visitors. It is the only part that uses Rama.
//! - `socket.rs` has the connections to other servers.
//! - `threads.rs` runs Lua code that would hold up the others, such as SQLite.
//! - `visitors.rs` finds out who a request comes from, and what each address takes up.
//! - `shared.rs` has what all Luas can reach, and `permits.rs` how much they do at once.
//! - `desks.rs` chooses the Lua for each request, and replaces one that is stuck.
//! - `engine.rs` is the loop of a Lua thread, with the timers, and what Lua can call.
//! - `direct.rs` has those functions for Lua that every request needs, made to be fast.
//!
//! `runtime/luajoon/scheduler/server.lua` is the other half of `engine.rs`: it decides
//! which fiber goes on when an event comes.

mod address;
mod desks;
mod direct;
mod engine;
mod options;
mod permits;
mod shared;
mod socket;
mod threads;
mod value;
mod visitors;
mod web;

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;

use desks::Engines;
pub use options::OPTIONS;
pub use visitors::Network;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(unix)]
const MAX_FILES: u64 = 65536;

/// A Lua module, under the name that `require` takes.
pub struct Module {
    pub name: String,
    /// What messages about bugs call it.
    pub file: String,
    pub lua: String,
}

/// A compiled program.
pub struct Program {
    /// Everything that it imports, and the runtime.
    pub modules: Vec<Module>,
    /// The file with `main`, which runs once for each request, and once more if the
    /// program has background work.
    pub main: Module,
    /// Where to find modules that are written in Lua.
    pub dir: PathBuf,
    /// Calls the Rust functions that are part of the program, if there are some.
    /// Otherwise the module `luajoon.native_library` says which library has them.
    pub native: Option<NativeCall>,
}

/// See `luajoon_call` in src/native/glue.rs of the compiler.
pub type NativeCall = unsafe extern "C" fn(u32, *const u64, usize, *mut *const u64, *mut usize) -> u32;

pub struct Options {
    pub address: SocketAddr,
    /// The size of each of the dictionaries of `luajoon.shared`, in bytes.
    pub shared: usize,
    /// The most that each Lua can hold, in bytes.
    pub memory: usize,
    /// The most requests a minute from one address, if there is a limit.
    pub requests: Option<u64>,
    /// The most connections at once from one address, if there is a limit.
    pub connections: Option<usize>,
    /// Servers in front of this one, which say who the visitor is.
    pub proxies: Vec<Network>,
    /// How many Luas answer requests, each on a thread of its own.
    pub luas: usize,
}

/// Run a program that `luajoon build --program` made. Each module has its name, its file
/// and its Lua, and the first one has `main`.
pub fn run(modules: &[(&str, &str, &str)], native: Option<NativeCall>) -> std::process::ExitCode {
    use std::process::ExitCode;
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let options = match Options::read(&arguments) {
        Ok((options, rest)) if rest.is_empty() => options,
        other => {
            if let Err(Some(problem)) = other {
                eprintln!("error: {problem}");
            }
            eprintln!("This is a web server. It takes:\n{OPTIONS}");
            return ExitCode::from(2);
        }
    };
    let module = |(name, file, lua): &(&str, &str, &str)| Module {
        name: name.to_string(),
        file: file.to_string(),
        lua: lua.to_string(),
    };
    let mut modules = modules.iter().map(module);
    let Some(main) = modules.next() else { return ExitCode::FAILURE };
    let dir = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf())).unwrap_or_default();
    let program = Program { main, modules: modules.collect(), dir, native };
    match serve(program, &options, |address| eprintln!("Serving on http://{address} until Ctrl+C")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}

/// Each connection needs a file descriptor, and systems often allow only 1024 unless a
/// program asks for more.
fn allow_many_connections() {
    #[cfg(unix)]
    {
        use rustix::process::{getrlimit, setrlimit, Resource, Rlimit};
        let limit = getrlimit(Resource::Nofile);
        let wanted = limit.maximum.unwrap_or(MAX_FILES).min(MAX_FILES);
        if limit.current.is_some_and(|now| now < wanted) {
            // The server works without it, for fewer visitors at a time.
            let _ = setrlimit(Resource::Nofile, Rlimit { current: Some(wanted), maximum: limit.maximum });
        }
    }
}

/// Serve a program until Ctrl+C or a request to terminate. `ready` gets the address, whose
/// port the system chose if `options` has port 0.
pub fn serve(program: Program, options: &Options, ready: impl FnOnce(SocketAddr)) -> Result<(), String> {
    let problem = |e: std::io::Error| format!("can't listen on {}: {e}", options.address);
    let listener = TcpListener::bind(options.address).map_err(problem)?;
    listener.set_nonblocking(true).map_err(problem)?;
    let address = listener.local_addr().map_err(problem)?;
    allow_many_connections();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(std::thread::available_parallelism().map_or(1, |n| n.get().min(4)))
        .enable_all()
        .build()
        .map_err(|e| format!("can't start: {e}"))?;
    let engines = Engines::start(program, runtime.handle(), options)?;
    ready(address);
    let served = runtime.block_on(web::serve(listener, engines.clone(), options));
    // What is left can still clean up.
    engines.stop();
    runtime.shutdown_background();
    served
}
