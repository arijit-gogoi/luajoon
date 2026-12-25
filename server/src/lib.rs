//! Runs LuaJoon programs as web servers.
//!
//! Each processor core has a thread with a Lua of its own, which runs the whole program and
//! never waits for anything but events. A request stays with one of them.
//! Everything that takes time happens elsewhere, and ends with an [`Event`]:
//!
//! - `web.rs` has the connections from visitors. It is the only part that uses Rama.
//! - `socket.rs` has the connections to other servers.
//! - `threads.rs` runs Lua code that would hold up the others, such as SQLite.
//! - `shared.rs` has what all Luas can reach.
//! - `engine.rs` is the loop of a Lua thread, with the timers, and what Lua can call.
//!
//! `runtime/luajoon/scheduler/server.lua` is the other half of `engine.rs`: it decides
//! which fiber goes on when an event comes.

mod address;
mod engine;
mod shared;
mod socket;
mod threads;
mod value;
mod web;

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::Arc;

use engine::Engines;

#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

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
    /// The file with `main`, which runs once for each request.
    pub main: Module,
    /// Where to find modules that are written in Lua.
    pub dir: PathBuf,
}

pub struct Options {
    pub address: SocketAddr,
    /// The size of each of the dictionaries of `luajoon.shared`, in bytes.
    pub shared: usize,
    /// How many Luas answer requests, each on a thread of its own.
    pub luas: usize,
}

/// Serve a program until Ctrl+C or a request to terminate. `ready` gets the address, whose
/// port the system chose if `options` has port 0.
pub fn serve(program: Program, options: &Options, ready: impl FnOnce(SocketAddr)) -> Result<(), String> {
    let problem = |e: std::io::Error| format!("can't listen on {}: {e}", options.address);
    let listener = TcpListener::bind(options.address).map_err(problem)?;
    listener.set_nonblocking(true).map_err(problem)?;
    let address = listener.local_addr().map_err(problem)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(std::thread::available_parallelism().map_or(1, |n| n.get().min(4)))
        .enable_all()
        .build()
        .map_err(|e| format!("can't start: {e}"))?;
    let engines = Arc::new(Engines::start(program, runtime.handle(), options)?);
    ready(address);
    let served = runtime.block_on(web::serve(listener, engines.clone()));
    // What is left can still clean up.
    engines.stop();
    runtime.shutdown_background();
    served
}
