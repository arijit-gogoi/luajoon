//! Threads for Lua code that holds up whoever calls it, such as SQLite and passwords. Each
//! has a Lua of its own, so only plain values go there and back.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use mlua::{Function, LightUserData, Lua, MultiValue, Table};

use crate::engine::{limit_memory, Done, Event};
use crate::value::Plain;
use crate::Program;

const THREADS: usize = 8;

pub struct Job {
    /// Who wants the result.
    pub events: Sender<Event>,
    pub id: u64,
    pub module: String,
    pub function: String,
    pub arguments: Vec<Plain>,
}

pub struct Threads {
    jobs: Sender<Job>,
}

/// Prepare a Lua that finds the modules.
pub fn add_modules(lua: &Lua, program: &Program) -> mlua::Result<()> {
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    for m in &program.modules {
        let (file, text) = (format!("@{}", m.file), m.lua.clone());
        let load = move |lua: &Lua, name: String| {
            lua.load(text.as_str()).set_name(file.as_str()).into_function()?.call::<MultiValue>(name)
        };
        preload.set(m.name.as_str(), lua.create_function(load)?)?;
    }
    preload.set("luajoon.auth_native", lua.create_function(|lua, ()| crate::secrets::module(lua))?)?;
    if let Some(call) = program.native {
        let address = move |_: &Lua, ()| Ok(LightUserData(call as *mut std::ffi::c_void));
        preload.set("luajoon.native_library", lua.create_function(address)?)?;
    }
    Ok(())
}

fn run(lua: &Lua, job: &mut Job) -> mlua::Result<Plain> {
    let require: Function = lua.globals().get("require")?;
    let function: Function = require.call::<Table>(job.module.as_str())?.get(job.function.as_str())?;
    let arguments: MultiValue = std::mem::take(&mut job.arguments)
        .into_iter()
        .map(|a| mlua::IntoLua::into_lua(a, lua))
        .collect::<mlua::Result<_>>()?;
    Plain::read(&function.call(arguments)?)
}

fn work(program: &Program, memory: usize, jobs: &Mutex<Receiver<Job>>) {
    let mut lua = None;
    loop {
        let next = jobs.lock().unwrap_or_else(|e| e.into_inner()).recv();
        let Ok(mut job) = next else { return };
        let lua = lua.get_or_insert_with(|| {
            // SAFETY: the runtime's own modules use the FFI, and are trusted with it.
            let lua = unsafe { Lua::unsafe_new() };
            limit_memory(&lua, memory).and_then(|()| add_modules(&lua, program)).map(|()| lua)
        });
        let result = match lua {
            Ok(lua) => run(lua, &mut job),
            Err(e) => Err(e.clone()),
        };
        let done = match result {
            Ok(value) => Done::Value(value),
            Err(e) => Done::Problem(crate::engine::message(&e), None),
        };
        // Without a receiver, the server is stopping.
        let _ = job.events.send(Event::Done(job.id, done));
    }
}

impl Threads {
    pub fn new(program: &Arc<Program>, memory: usize) -> std::io::Result<Threads> {
        let (jobs, inbox) = channel();
        let inbox = Arc::new(Mutex::new(inbox));
        for _ in 0..THREADS {
            let (program, inbox) = (program.clone(), inbox.clone());
            let body = move || work(&program, memory, &inbox);
            std::thread::Builder::new().name("luajoon-worker".into()).spawn(body)?;
        }
        Ok(Threads { jobs })
    }

    pub fn start(&self, job: Job) {
        // The threads live as long as this does.
        let _ = self.jobs.send(job);
    }
}
