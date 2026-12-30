//! Runs LuaJoon programs as web servers.
//!
//! Each processor core has a thread with a Lua of its own, which runs the whole program and
//! never waits for anything but events. A request stays with one of them.
//! Everything that takes time happens elsewhere, and ends with an [`Event`]:
//!
//! - `web.rs` has the connections from visitors. It is the only part that uses Rama.
//! - `socket.rs` has the connections to other servers.
//! - `postgres/` has the connections to Postgres.
//! - `threads.rs` runs Lua code that would hold up the others, such as SQLite.
//! - `secrets.rs` hashes passwords and makes tokens.
//! - `uploads.rs` reads forms with files, `pictures.rs` makes pictures smaller, and `disk.rs` keeps files.
//! - `commands.rs` runs other programs.
//! - `visitors.rs` finds out who a request comes from, and what each address takes up.
//! - `shared.rs` has what all Luas can reach, and `permits.rs` how much they do at once.
//! - `topics.rs` passes messages to all who listen, whichever Lua they are in.
//! - `metrics.rs` counts requests, and what the program counts.
//! - `telemetry.rs` sends that, traces and logs by OpenTelemetry's protocol, which `protobuf.rs` writes.
//! - `desks.rs` chooses the Lua for each request, and replaces one that is stuck.
//! - `dev.rs` has what `luajoon dev` adds, and `dev.js` what it adds to pages.
//! - `mails.rs` keeps the mails that a program sends in `luajoon dev`, and shows them.
//! - `engine.rs` is the loop of a Lua thread, with the timers, and what Lua can call.
//! - `direct.rs` has those functions for Lua that every request needs, made to be fast.
//!
//! `runtime/luajoon/scheduler/server.lua` is the other half of `engine.rs`: it decides
//! which fiber goes on when an event comes.

mod address;
mod commands;
mod desks;
mod dev;
mod direct;
mod disk;
mod engine;
mod mails;
mod metrics;
mod options;
mod permits;
mod pictures;
mod postgres;
mod protobuf;
mod secrets;
mod shared;
mod socket;
mod telemetry;
mod threads;
mod topics;
mod uploads;
mod value;
mod visitors;
mod web;

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;

use desks::Engines;
pub use dev::Dev;
pub use options::OPTIONS;
use telemetry::Telemetry;
pub use visitors::Network;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[cfg(unix)]
const MAX_FILES: u64 = 65536;

/// A Lua module of a program, under the name that `require` takes.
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
    pub dirs: Vec<PathBuf>,
    /// Calls the Rust functions that are part of the program, if there are some.
    /// Otherwise the module `luajoon.native_library` says which library has them.
    pub native: Option<NativeCall>,
}

/// See `luajoon_call` in src/native/glue.rs of the compiler.
pub type NativeCall = unsafe extern "C" fn(u32, *const u64, usize, *mut *const u64, *mut usize) -> u32;

#[derive(Clone)]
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
    /// Where to show what the server has counted, if anywhere. Not for visitors.
    pub metrics: Option<SocketAddr>,
    /// How many Luas answer requests, each on a thread of its own.
    pub luas: usize,
    /// Whether someone works on the program, whose modules see this as `dev` in `luajoon.host`.
    pub dev: bool,
    /// The mails that it has sent then. They outlast each version of the program.
    pub(crate) mails: Arc<mails::Mails>,
    /// What sends traces, logs and metrics, if the environment asks for it.
    pub(crate) telemetry: Option<Arc<Telemetry>>,
}

/// Run a program that `luajoon build --program` made. The first module has `main`. If the program
/// is for the `web`, it answers requests, and otherwise `main` runs once.
pub fn run(web: bool, modules: Vec<Module>, native: Option<NativeCall>) -> std::process::ExitCode {
    use std::process::ExitCode;
    let mut modules = modules.into_iter();
    let Some(main) = modules.next() else { return ExitCode::FAILURE };
    let dir = std::env::current_exe().ok().and_then(|p| Some(p.parent()?.to_path_buf())).unwrap_or_default();
    let program = Program { main, modules: modules.collect(), dirs: vec![dir], native };
    // Files can have names that aren't text.
    let arguments = std::env::args_os().skip(1).map(|a| a.to_string_lossy().into_owned());
    let arguments: Vec<String> = arguments.collect();
    if !web {
        return match run_once(program, arguments) {
            Ok(status) => ExitCode::from(status),
            Err(problem) => {
                eprintln!("error: {problem}");
                ExitCode::FAILURE
            }
        };
    }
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
    match serve(program, &options, |address| eprintln!("Serving on http://{address} until Ctrl+C")) {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}

/// What a program that runs once can hold, and each of its dictionaries, in bytes. Nobody else
/// needs the computer's memory to be protected from it.
const SIZES: (usize, usize) = (64 << 30, 10 << 20);

/// Wait for a request to end. Gives the status that says so.
async fn signal() -> u8 {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        if let Ok(mut terminate) = signal(SignalKind::terminate()) {
            return tokio::select! {
                _ = tokio::signal::ctrl_c() => 130,
                _ = terminate.recv() => 143,
            };
        }
    }
    let _ = tokio::signal::ctrl_c().await;
    130
}

/// Run a program's `main` once, with the same Lua and connections as in a server, and give its
/// status. Ctrl+C interrupts it and waits for its cleanup; a second one stops at once.
pub fn run_once(program: Program, arguments: Vec<String>) -> Result<u8, String> {
    let wrong = |e: std::io::Error| format!("can't start: {e}");
    let runtime = runtime().map_err(wrong)?;
    let (telemetry, warnings) = Telemetry::start(runtime.handle());
    warn(&warnings);
    let common = engine::Common::new(program, runtime.handle(), SIZES, Some(arguments), telemetry.clone());
    let common = common.map_err(wrong)?;
    let desk = desks::Desk::new();
    let events = desk.events.clone();
    let interrupted = std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let status = interrupted.clone();
    runtime.spawn(async move {
        loop {
            let new = signal().await;
            if status.swap(new, std::sync::atomic::Ordering::Relaxed) != 0 {
                std::process::exit(new.into());
            }
            let _ = events.send(engine::Event::Stop);
        }
    });
    let engine = engine::Engine::new(common, desk).map_err(|e| engine::message(&e))?;
    let status = engine.run_once();
    if let Some(telemetry) = telemetry {
        telemetry.stop(runtime.handle());
    }
    runtime.shutdown_background();
    match interrupted.load(std::sync::atomic::Ordering::Relaxed) {
        0 => Ok(status),
        signal => Ok(signal),
    }
}

fn runtime() -> std::io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(std::thread::available_parallelism().map_or(1, |n| n.get().min(4)))
        .enable_all()
        .build()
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
    let (listener, runtime) = listen(options)?;
    let metrics = listen_for_metrics(options)?;
    let address = listener.local_addr().map_err(|e| e.to_string())?;
    let (telemetry, warnings) = Telemetry::start(runtime.handle());
    let options = Options { telemetry, ..options.clone() };
    let engines = Engines::start(program, runtime.handle(), &options)?;
    ready(address);
    tell(metrics.as_ref(), &options, &warnings);
    let served = runtime.block_on(web::serve(listener, metrics, web::Source::Program(engines.clone()), &options));
    // What is left can still clean up.
    engines.stop();
    if let Some(telemetry) = &options.telemetry {
        telemetry.stop(runtime.handle());
    }
    runtime.shutdown_background();
    served
}

/// Serve a program that changes. `work` gets it on a thread of its own, and gives it the first
/// program and those that follow, for as long as the server runs.
pub fn develop(
    mut options: Options,
    ready: impl FnOnce(SocketAddr),
    work: impl FnOnce(&Dev) + Send + 'static,
) -> Result<(), String> {
    options.dev = true;
    let (listener, runtime) = listen(&options)?;
    let metrics = listen_for_metrics(&options)?;
    let (telemetry, warnings) = Telemetry::start(runtime.handle());
    options.telemetry = telemetry;
    ready(listener.local_addr().map_err(|e| e.to_string())?);
    tell(metrics.as_ref(), &options, &warnings);
    let dev = Arc::new(Dev::new(runtime.handle(), options.clone()));
    let given = dev.clone();
    let worker = std::thread::Builder::new().name("luajoon-dev".into()).spawn(move || work(&given));
    worker.map_err(|e| format!("can't start a thread: {e}"))?;
    let served = runtime.block_on(web::serve(listener, metrics, web::Source::Dev(dev.clone()), &options));
    dev.stop();
    if let Some(telemetry) = &options.telemetry {
        telemetry.stop(runtime.handle());
    }
    runtime.shutdown_background();
    served
}

fn warn(warnings: &[String]) {
    for warning in warnings {
        eprintln!("luajoon: {warning}");
    }
}

fn bind(address: SocketAddr) -> Result<TcpListener, String> {
    let problem = |e: std::io::Error| format!("can't listen on {address}: {e}");
    let listener = TcpListener::bind(address).map_err(problem)?;
    listener.set_nonblocking(true).map_err(problem)?;
    Ok(listener)
}

fn listen_for_metrics(options: &Options) -> Result<Option<TcpListener>, String> {
    options.metrics.map(bind).transpose()
}

/// Tell the person who starts the server where to see what it does.
fn tell(listener: Option<&TcpListener>, options: &Options, warnings: &[String]) {
    warn(warnings);
    if let Some(telemetry) = &options.telemetry {
        telemetry.tell();
    }
    if let Some(address) = listener.and_then(|l| l.local_addr().ok()) {
        eprintln!("Metrics are on http://{address}");
    }
}

fn listen(options: &Options) -> Result<(TcpListener, tokio::runtime::Runtime), String> {
    let listener = bind(options.address)?;
    allow_many_connections();
    let runtime = runtime().map_err(|e| format!("can't start: {e}"))?;
    Ok((listener, runtime))
}
