//! Threads for Lua code that holds up whoever calls it, such as SQLite and passwords. Each
//! has a Lua of its own, so only plain values go there and back.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use mlua::{Function, Lua, MultiValue, Table};

use crate::engine::{Done, Event};
use crate::value::Plain;
use crate::Module;

const THREADS: usize = 8;

pub struct Job {
    pub id: u64,
    pub module: String,
    pub function: String,
    pub arguments: Vec<Plain>,
}

pub struct Threads {
    jobs: Sender<Job>,
}

/// Prepare a Lua that finds the modules.
pub fn add_modules(lua: &Lua, modules: &[Module]) -> mlua::Result<()> {
    let preload: Table = lua.globals().get::<Table>("package")?.get("preload")?;
    for m in modules {
        let (file, text) = (format!("@{}", m.file), m.lua.clone());
        let load = move |lua: &Lua, name: String| {
            lua.load(text.as_str()).set_name(file.as_str()).into_function()?.call::<MultiValue>(name)
        };
        preload.set(m.name.as_str(), lua.create_function(load)?)?;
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

fn work(modules: &[Module], jobs: &Mutex<Receiver<Job>>, events: &Sender<Event>) {
    let mut lua = None;
    loop {
        let next = jobs.lock().unwrap_or_else(|e| e.into_inner()).recv();
        let Ok(mut job) = next else { return };
        let lua = lua.get_or_insert_with(|| {
            // SAFETY: the runtime's own modules use the FFI, and are trusted with it.
            let lua = unsafe { Lua::unsafe_new() };
            add_modules(&lua, modules).map(|()| lua)
        });
        let result = match lua {
            Ok(lua) => run(lua, &mut job),
            Err(e) => Err(e.clone()),
        };
        let done = match result {
            Ok(value) => Done::Value(value),
            Err(e) => Done::Problem(crate::engine::message(&e), None),
        };
        if events.send(Event::Done(job.id, done)).is_err() {
            return;
        }
    }
}

impl Threads {
    pub fn new(modules: &Arc<Vec<Module>>, events: &Sender<Event>) -> std::io::Result<Threads> {
        let (jobs, inbox) = channel();
        let inbox = Arc::new(Mutex::new(inbox));
        for _ in 0..THREADS {
            let (modules, inbox, events) = (modules.clone(), inbox.clone(), events.clone());
            let body = move || work(&modules, &inbox, &events);
            std::thread::Builder::new().name("luajoon-worker".into()).spawn(body)?;
        }
        Ok(Threads { jobs })
    }

    pub fn start(&self, job: Job) {
        // The threads live as long as this does.
        let _ = self.jobs.send(job);
    }
}
