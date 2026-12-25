//! The threads that run the program's Lua, one for each core: a loop that waits for events and timers, and
//! the functions that Lua can call. None of them waits; those that start something give
//! its number, with which `complete` is called when it is done.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mlua::{
    Function, IntoLua, LightUserData, Lua, LuaString, MultiValue, Table, UserData, UserDataMethods, Value, Variadic,
};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::desks::{Desk, Turn};
use crate::permits::Caps;
use crate::shared::{Dictionary, Item, Shared};
use crate::socket::{self, Amount, Place, Pool};
use crate::threads::{add_modules, Job, Threads};
use crate::value::Plain;
use crate::web::{Answer, Content, Request};
use crate::{Options, Program};

/// Events to take at a time, before fibers go on.
const MAX_EVENTS: usize = 256;
/// How long to wait for cleanup after the last connection has closed.
pub const GRACE: Duration = Duration::from_secs(2);

/// How something ended.
pub enum Done {
    Nothing,
    Text(Vec<u8>),
    Value(Plain),
    /// A problem, and what had been received before it.
    Problem(String, Option<Vec<u8>>),
}

pub enum Event {
    Request(Box<Request>),
    /// The visitor of a request has left.
    Left(u64),
    Done(u64, Done),
    /// Do the background work, instead of requests.
    Background,
    /// Another engine has taken this one's place, so it ends with its last request.
    Retire,
    Stop,
}

/// An error's text, without where in Lua it was.
pub fn message(e: &mlua::Error) -> String {
    match e {
        mlua::Error::CallbackError { cause, .. } => message(cause),
        mlua::Error::RuntimeError(text) => text.split("\nstack traceback:").next().unwrap_or_default().to_string(),
        e => e.to_string(),
    }
}

fn wrong(problem: impl Into<String>) -> mlua::Error {
    mlua::Error::runtime(problem.into())
}

#[derive(Default)]
struct Timers {
    order: BTreeSet<(Instant, u64)>,
    due: HashMap<u64, Instant>,
}

impl Timers {
    fn add(&mut self, id: u64, due: Instant) {
        self.order.insert((due, id));
        self.due.insert(id, due);
    }

    fn remove(&mut self, id: u64) {
        if let Some(due) = self.due.remove(&id) {
            self.order.remove(&(due, id));
        }
    }

    fn next(&self) -> Option<Instant> {
        self.order.first().map(|(due, _)| *due)
    }

    /// Take the first one that is due.
    fn take(&mut self, now: Instant) -> Option<u64> {
        let (due, id) = *self.order.first()?;
        (due <= now).then(|| {
            self.remove(id);
            id
        })
    }
}

/// How far the answer to a request is.
enum Answering {
    Waiting(oneshot::Sender<Answer>),
    Streaming(mpsc::Sender<Vec<u8>>, Arc<AtomicBool>),
}

/// What waits for a queue: the dictionary, the queue, and the number it has there.
type Waiting = (Arc<Dictionary>, Vec<u8>, u64);

/// What the functions for Lua share.
struct Host {
    desk: Arc<Desk>,
    runtime: Handle,
    next: Cell<u64>,
    timers: RefCell<Timers>,
    /// What runs on Tokio.
    tasks: RefCell<HashMap<u64, AbortHandle>>,
    answers: RefCell<HashMap<u64, Answering>>,
    pool: Arc<Pool>,
    queues: RefCell<HashMap<u64, Waiting>>,
    threads: Arc<Threads>,
    shared: Arc<Shared>,
    caps: Arc<Caps>,
    since: Instant,
}

impl Host {
    fn number(&self) -> u64 {
        self.next.set(self.next.get() + 1);
        self.next.get()
    }

    fn start(&self, what: impl Future<Output = Done> + Send + 'static) -> u64 {
        let (id, events) = (self.number(), self.desk.events.clone());
        let task = self.runtime.spawn(async move {
            let done = what.await;
            let _ = events.send(Event::Done(id, done));
        });
        self.tasks.borrow_mut().insert(id, task.abort_handle());
        id
    }

    fn cancel(&self, id: u64) {
        self.timers.borrow_mut().remove(id);
        if let Some(task) = self.tasks.borrow_mut().remove(&id) {
            task.abort();
        }
        if let Some((dictionary, key, number)) = self.queues.borrow_mut().remove(&id) {
            dictionary.forget(&key, number);
        }
    }

    fn answer(&self, id: u64, status: u16, headers: Vec<LuaString>, body: Value) -> mlua::Result<()> {
        let pairs: Vec<_> =
            headers.as_chunks().0.iter().map(|[k, v]| (k.as_bytes().to_vec(), v.as_bytes().to_vec())).collect();
        let mut streaming = None;
        let content = match body {
            Value::Nil => Content::Nothing,
            Value::String(text) => Content::Whole(text.as_bytes().to_vec()),
            _ => {
                let (sender, parts) = mpsc::channel(1);
                let finished = Arc::new(AtomicBool::new(false));
                streaming = Some(Answering::Streaming(sender, finished.clone()));
                Content::Parts(parts, finished)
            }
        };
        let answer = Answer::new(status, &pairs, content).map_err(wrong)?;
        let mut answers = self.answers.borrow_mut();
        let Some(Answering::Waiting(sender)) = answers.remove(&id) else {
            return Err(wrong("this request has been answered"));
        };
        // Without a receiver, the visitor has left, and an event says so.
        let _ = sender.send(answer);
        if let Some(streaming) = streaming {
            answers.insert(id, streaming);
        }
        Ok(())
    }

    fn write(&self, id: u64, text: Vec<u8>) -> mlua::Result<u64> {
        let sender = match self.answers.borrow().get(&id) {
            Some(Answering::Streaming(sender, _)) => sender.clone(),
            _ => return Err(wrong("this response has ended")),
        };
        Ok(self.start(async move {
            match sender.send(text).await {
                Ok(()) => Done::Nothing,
                Err(_) => Done::Problem("closed".into(), None),
            }
        }))
    }

    /// Forget a request. A stream that isn't `whole` closes the connection.
    fn finish(&self, id: u64, whole: bool) {
        self.desk.forget(id);
        if let Some(Answering::Streaming(_, finished)) = self.answers.borrow_mut().remove(&id) {
            finished.store(whole, Ordering::Release);
        }
    }
}

/// A connection to another server, as Lua has it.
struct Socket {
    host: Rc<Host>,
    place: Place,
    key: String,
    reused: bool,
}

impl UserData for Socket {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method_mut("connect", |_, s, (host, port, key): (String, u16, String)| {
            let kept = s.host.pool.find(&key);
            s.key = key;
            s.reused = kept.is_some();
            if kept.is_some() {
                *s.place.lock().unwrap_or_else(|e| e.into_inner()) = kept;
                return Ok(None);
            }
            Ok(Some(s.host.start(socket::connect(host, port, s.place.clone()))))
        });
        methods.add_method("reused", |_, s, ()| Ok(s.reused));
        methods.add_method("secure", |_, s, host: String| {
            Ok(s.host.start(socket::secure(socket::take(&s.place), host, s.place.clone())))
        });
        methods.add_method("send", |_, s, text: LuaString| {
            Ok(s.host.start(socket::send(socket::take(&s.place), text.as_bytes().to_vec(), s.place.clone())))
        });
        methods.add_method("receive", |_, s, what: Value| {
            let amount = match what {
                Value::Integer(n) if n >= 0 => Amount::Bytes(n as usize),
                Value::Number(n) if n >= 0.0 => Amount::Bytes(n as usize),
                Value::String(t) if t == "*a" => Amount::Everything,
                Value::Nil => Amount::Line,
                Value::String(t) if t == "*l" => Amount::Line,
                _ => return Err(wrong("bad amount to receive")),
            };
            Ok(s.host.start(socket::receive(socket::take(&s.place), amount, s.place.clone())))
        });
        methods.add_method("keep", |_, s, ()| {
            if let Some(connection) = socket::take(&s.place) {
                s.host.pool.keep(s.key.clone(), connection);
            }
            Ok(())
        });
        methods.add_method("close", |_, s, ()| {
            socket::take(&s.place);
            Ok(())
        });
    }
}

/// A dictionary, with the methods and results of nginx's.
struct Memory(Arc<Dictionary>, Rc<Host>);

impl IntoLua for Item {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        match self {
            Item::Text(t) => Ok(Value::String(lua.create_string(t)?)),
            Item::Number(n) => Ok(Value::Number(n)),
        }
    }
}

fn item(value: &Value) -> mlua::Result<Item> {
    Ok(match value {
        Value::String(t) => Item::Text(t.as_bytes().to_vec()),
        Value::Integer(n) => Item::Number(*n as f64),
        Value::Number(n) => Item::Number(*n),
        other => return Err(wrong(format!("a dictionary can't hold a {}", other.type_name()))),
    })
}

/// A result as Lua functions give it: the value, or nil and the problem.
type Answered<T> = (Option<T>, Option<&'static str>);

fn answered<T>(result: Result<T, &'static str>) -> mlua::Result<Answered<T>> {
    Ok(match result {
        Ok(value) => (Some(value), None),
        Err(problem) => (None, Some(problem)),
    })
}

impl UserData for Memory {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("get", |_, d, key: LuaString| {
            Ok(match d.0.get(&key.as_bytes()) {
                Ok(found) => (found, None),
                Err(problem) => (None, Some(problem)),
            })
        });
        methods.add_method("set", |_, d, (key, value, seconds): (LuaString, Value, f64)| {
            answered(d.0.set(&key.as_bytes(), item(&value)?, seconds).map(|()| true))
        });
        methods.add_method("add", |_, d, (key, value, seconds): (LuaString, Value, f64)| {
            answered(d.0.add(&key.as_bytes(), item(&value)?, seconds).map(|()| true))
        });
        methods.add_method("delete", |_, d, key: LuaString| {
            d.0.delete(&key.as_bytes());
            Ok(())
        });
        methods.add_method("incr", |_, d, (key, by, start, seconds): (LuaString, f64, f64, f64)| {
            answered(d.0.increment(&key.as_bytes(), by, start, seconds))
        });
        methods.add_method("ttl", |_, d, key: LuaString| Ok(d.0.lasts(&key.as_bytes())));
        methods.add_method("get_keys", |lua, d, limit: usize| {
            let keys = d.0.keys(limit);
            lua.create_sequence_from(keys.iter().map(|k| lua.create_string(k)).collect::<mlua::Result<Vec<_>>>()?)
        });
        methods.add_method("lpush", |_, d, (key, value): (LuaString, Value)| {
            answered(d.0.push(&key.as_bytes(), item(&value)?))
        });
        // Gives a number, like all that takes time. Done when the queue may have something.
        methods.add_method("wait", |_, d, key: LuaString| {
            let (host, key) = (&d.1, key.as_bytes().to_vec());
            let (id, events) = (host.number(), host.desk.events.clone());
            let wake = Box::new(move || drop(events.send(Event::Done(id, Done::Nothing))));
            let number = d.0.wait(&key, wake);
            host.queues.borrow_mut().insert(id, (d.0.clone(), key, number));
            Ok(id)
        });
        methods.add_method("rpop", |_, d, key: LuaString| {
            Ok(match d.0.pop(&key.as_bytes()) {
                Ok(found) => (found, None),
                Err(problem) => (None, Some(problem)),
            })
        });
    }
}

/// The module `luajoon.host`, which programs have only in this server.
fn host_module(lua: &Lua, host: &Rc<Host>) -> mlua::Result<Table> {
    let module = lua.create_table()?;
    // Milliseconds, by a clock that never goes back.
    let h = host.clone();
    module.set("clock", lua.create_function(move |_, ()| Ok(h.since.elapsed().as_secs_f64() * 1000.0))?)?;
    // Milliseconds since 1970.
    let now = |_: &Lua, ()| Ok(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0));
    module.set("now", lua.create_function(now)?)?;
    let h = host.clone();
    let timer = move |_: &Lua, ms: f64| {
        // Longer than this is as good as forever.
        let time = Duration::try_from_secs_f64((ms / 1000.0).clamp(0.0, 1e9)).unwrap_or_default();
        let id = h.number();
        h.timers.borrow_mut().add(id, Instant::now() + time);
        Ok(id)
    };
    module.set("timer", lua.create_function(timer)?)?;
    let h = host.clone();
    module.set(
        "cancel",
        lua.create_function(move |_, id: u64| {
            h.cancel(id);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    let answer = move |_: &Lua, (id, status, headers, body): (u64, u16, Vec<LuaString>, Value)| {
        h.answer(id, status, headers, body)
    };
    module.set("answer", lua.create_function(answer)?)?;
    let h = host.clone();
    let write = move |_: &Lua, (id, text): (u64, LuaString)| h.write(id, text.as_bytes().to_vec());
    module.set("write", lua.create_function(write)?)?;
    let h = host.clone();
    module.set(
        "finish",
        lua.create_function(move |_, (id, whole): (u64, bool)| {
            h.finish(id, whole);
            Ok(())
        })?,
    )?;
    let h = host.clone();
    let thread = move |_: &Lua, (module, function, arguments): (String, String, Variadic<Value>)| {
        let arguments = arguments.iter().map(Plain::read).collect::<mlua::Result<Vec<_>>>()?;
        let id = h.number();
        h.threads.start(Job { events: h.desk.events.clone(), id, module, function, arguments });
        Ok(id)
    };
    module.set("thread", lua.create_function(thread)?)?;
    let h = host.clone();
    let socket =
        move |_: &Lua, ()| Ok(Socket { host: h.clone(), place: Place::default(), key: String::new(), reused: false });
    module.set("socket", lua.create_function(socket)?)?;
    let h = host.clone();
    let dictionary = move |_: &Lua, name: String| Ok(Memory(h.shared.dictionary(name), h.clone()));
    module.set("dictionary", lua.create_function(dictionary)?)?;
    // A place under a cap: its number, and whether it is there already. Otherwise it comes, like all
    // that takes time. `release` gives it back, and also takes back the wish for one.
    let h = host.clone();
    let permit = move |_: &Lua, (name, size, wait): (String, usize, bool)| {
        let cap = h.caps.find(name, size).map_err(wrong)?;
        if let Ok(permit) = cap.clone().try_acquire_owned() {
            let id = h.number();
            h.desk.hold(id, permit);
            return Ok((Some(id), true));
        }
        if !wait {
            return Ok((None, false));
        }
        let (id, desk) = (h.number(), h.desk.clone());
        let task = h.runtime.spawn(async move {
            if let Ok(permit) = cap.acquire_owned().await {
                desk.hold(id, permit);
                let _ = desk.events.send(Event::Done(id, Done::Nothing));
            }
        });
        h.tasks.borrow_mut().insert(id, task.abort_handle());
        Ok((Some(id), false))
    };
    module.set("permit", lua.create_function(permit)?)?;
    let h = host.clone();
    let release = move |_: &Lua, id: u64| {
        h.cancel(id);
        h.desk.release(id);
        Ok(())
    };
    module.set("release", lua.create_function(release)?)?;
    // Whole messages, so that those of several Luas don't mix.
    let log = |_: &Lua, text: LuaString| {
        eprintln!("{}", text.to_string_lossy());
        Ok(())
    };
    module.set("log", lua.create_function(log)?)?;
    Ok(module)
}

/// Let a Lua hold only so much, so that a program that uses too much memory gets an error,
/// rather than the whole server being stopped by the system.
pub fn limit_memory(lua: &Lua, limit: usize) -> mlua::Result<()> {
    match lua.set_memory_limit(limit) {
        // On some processors LuaJIT insists on getting memory by itself.
        Ok(_) | Err(mlua::Error::MemoryControlNotAvailable) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The program, ready for requests.
pub struct Engine {
    lua: Lua,
    host: Rc<Host>,
    program: Function,
    request: Function,
    background: Function,
    left: Function,
    complete: Function,
    tick: Function,
    stop: Function,
    /// The most that this Lua can hold, in bytes.
    memory: usize,
    /// When all garbage was last collected because it was nearly full.
    cleared: Cell<Option<Instant>>,
}

/// What all engines have in common.
#[derive(Clone)]
pub struct Common {
    program: Arc<Program>,
    runtime: Handle,
    threads: Arc<Threads>,
    shared: Arc<Shared>,
    caps: Arc<Caps>,
    pool: Arc<Pool>,
    memory: usize,
}

/// The function for background work, in `luajoon.openresty`.
const BACKGROUND: &str = "serveAndRun";

impl Common {
    /// Whether the program may have background work. If it only mentions the name, it
    /// runs `main` once more than necessary, which does nothing.
    pub fn has_background(&self) -> bool {
        let own = self.program.modules.iter().filter(|m| !m.name.starts_with("luajoon."));
        own.chain([&self.program.main]).any(|m| m.lua.contains(BACKGROUND))
    }

    pub fn new(program: Program, runtime: &Handle, options: &Options) -> std::io::Result<Common> {
        let program = Arc::new(program);
        Ok(Common {
            threads: Arc::new(Threads::new(&program, options.memory)?),
            program,
            runtime: runtime.clone(),
            shared: Arc::new(Shared::new(options.shared)),
            caps: Arc::default(),
            pool: Arc::default(),
            memory: options.memory,
        })
    }
}

impl Engine {
    pub fn new(common: Common, desk: Arc<Desk>) -> mlua::Result<Engine> {
        let Common { program, runtime, threads, shared, caps, pool, memory } = common;
        // SAFETY: the program is trusted as much as one that runs by itself. The runtime
        // uses the FFI for SQLite and OpenSSL.
        let lua = unsafe { Lua::unsafe_new() };
        limit_memory(&lua, memory)?;
        add_modules(&lua, &program)?;
        let package: Table = lua.globals().get("package")?;
        let dir = if program.dir.as_os_str().is_empty() { ".".into() } else { program.dir.display().to_string() };
        package.set("path", format!("{dir}/?.lua;{dir}/?/init.lua;{}", package.get::<String>("path")?))?;
        // The output may go to a file, where Lua would hold it back.
        let print = |lua: &Lua, all: Variadic<Value>| {
            let tostring: Function = lua.globals().get("tostring")?;
            let shown = all.iter().map(|v| Ok(tostring.call::<LuaString>(v)?.to_string_lossy()));
            eprintln!("{}", shown.collect::<mlua::Result<Vec<_>>>()?.join("\t"));
            Ok(())
        };
        lua.globals().set("print", lua.create_function(print)?)?;
        // Otherwise every Lua would have the same random numbers.
        static LUAS: AtomicU64 = AtomicU64::new(0);
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos()) as u64
            + LUAS.fetch_add(1, Ordering::Relaxed);
        lua.globals().get::<Table>("math")?.get::<Function>("randomseed")?.call::<()>(seed)?;
        let host = Rc::new(Host {
            runtime,
            next: Cell::new(0),
            timers: RefCell::default(),
            tasks: RefCell::default(),
            answers: RefCell::default(),
            pool,
            queues: RefCell::default(),
            threads,
            shared,
            caps,
            since: Instant::now(),
            desk: desk.clone(),
        });
        let module = host_module(&lua, &host)?;
        module.set("turn", LightUserData(std::ptr::from_ref::<Turn>(&desk.turn).cast_mut().cast()))?;
        package.get::<Table>("loaded")?.set("luajoon.host", module)?;
        let require: Function = lua.globals().get("require")?;
        let server: Table = require.call("luajoon.scheduler.server")?;
        let main = lua.load(program.main.lua.as_str()).set_name(format!("@{}", program.main.file)).into_function()?;
        Ok(Engine {
            program: main,
            request: server.get("request")?,
            background: server.get("startBackground")?,
            left: server.get("left")?,
            complete: server.get("complete")?,
            tick: server.get("tick")?,
            stop: server.get("stop")?,
            host,
            lua,
            memory,
            cleared: Cell::new(None),
        })
    }

    /// Make values for Lua without its limit, with which each of them takes longer to make.
    /// What comes from outside has limits of its own.
    fn without_limit<T>(&self, make: impl FnOnce() -> mlua::Result<T>) -> mlua::Result<T> {
        limit_memory(&self.lua, 0)?;
        let made = make();
        limit_memory(&self.lua, self.memory)?;
        made
    }

    /// Give a request to the program.
    fn begin(&self, r: Request) -> mlua::Result<()> {
        let request = self.without_limit(|| self.request_table(&r))?;
        self.host.answers.borrow_mut().insert(r.id, Answering::Waiting(r.answer));
        self.request.call((r.id, request, &self.program))
    }

    fn request_table(&self, r: &Request) -> mlua::Result<Table> {
        let text = |t: &[u8]| self.lua.create_string(t);
        let table = |pairs: &mut dyn Iterator<Item = (&[u8], &[u8])>| {
            let t = self.lua.create_table()?;
            for (k, v) in pairs {
                t.raw_set(text(k)?, text(v)?)?;
            }
            mlua::Result::Ok(t)
        };
        let request = self.lua.create_table()?;
        request.set("method", r.method.as_str())?;
        request.set("path", text(&r.path)?)?;
        request.set("rawPath", r.raw_path.as_str())?;
        request.set("address", r.address.to_string())?;
        request.set("query", table(&mut r.query.iter().map(|(k, v)| (k.as_slice(), v.as_slice())))?)?;
        request.set("headers", table(&mut r.headers.iter().map(|(k, v)| (k.as_bytes(), v.as_slice())))?)?;
        request.set("body", text(&r.body)?)?;
        Ok(request)
    }

    /// The runtime itself failed, as when memory runs out, so nothing else ends the request.
    fn give_up(&self, id: u64) {
        let _ = self.left.call::<()>(id);
        self.host.finish(id, false);
    }

    /// Collect all garbage if this Lua is nearly full. Lua doesn't do that by itself.
    fn make_room(&self) {
        let recent = self.cleared.get().is_some_and(|at| at.elapsed() < Duration::from_secs(1));
        if !recent && self.lua.used_memory() > self.memory / 4 * 3 {
            let _ = self.lua.gc_collect();
            self.cleared.set(Some(Instant::now()));
        }
    }

    fn finished(&self, id: u64, done: Done) -> mlua::Result<()> {
        self.host.tasks.borrow_mut().remove(&id);
        self.host.queues.borrow_mut().remove(&id);
        let result = self.complete(id, done);
        if let Err(mlua::Error::MemoryError(_)) = &result {
            // Whoever waits for this has to hear of it.
            self.lua.gc_collect()?;
            return self.complete(id, Done::Problem("not enough memory".into(), None));
        }
        result
    }

    fn complete(&self, id: u64, done: Done) -> mlua::Result<()> {
        let lua = &self.lua;
        let mut values = MultiValue::new();
        match done {
            Done::Nothing => values.push_back(Value::Boolean(true)),
            Done::Text(text) => values.push_back(Value::String(lua.create_string(text)?)),
            Done::Value(value) => values.push_back(value.into_lua(lua)?),
            Done::Problem(problem, part) => {
                values.push_back(Value::Nil);
                values.push_back(problem.into_lua(lua)?);
                if let Some(part) = part {
                    values.push_back(Value::String(lua.create_string(part)?));
                }
            }
        }
        self.complete.call((id, values))
    }

    pub fn run(self) {
        // Bugs in the program end in the fiber that has them, so this is about bugs in the runtime.
        let check = |result: mlua::Result<()>| {
            if let Err(e) = result {
                eprintln!("luajoon: {e}");
            }
        };
        let inbox = || self.host.desk.inbox.lock().unwrap_or_else(|e| e.into_inner());
        let (mut end, mut retired) = (None, false);
        loop {
            let (busy, open) = self.tick.call::<(bool, usize)>(()).unwrap_or_else(|e| {
                check(Err(e));
                self.give_up(self.host.desk.turn.request());
                (true, 1)
            });
            self.make_room();
            if retired && open == 0 {
                return;
            }
            if end.is_some_and(|end| open == 0 || Instant::now() > end) {
                return;
            }
            let now = Instant::now();
            let mut fired = false;
            loop {
                let due = self.host.timers.borrow_mut().take(now);
                let Some(id) = due else { break };
                fired = true;
                check(self.finished(id, Done::Nothing));
            }
            let next = [self.host.timers.borrow().next(), end].into_iter().flatten().min();
            self.host.desk.busy.store(busy || fired, Ordering::Relaxed);
            let mut event = if busy || fired {
                inbox().try_recv().ok()
            } else if let Some(next) = next {
                match inbox().recv_timeout(next.saturating_duration_since(now)) {
                    Err(RecvTimeoutError::Disconnected) => return,
                    event => event.ok(),
                }
            } else {
                let Ok(event) = inbox().recv() else { return };
                Some(event)
            };
            self.host.desk.busy.store(true, Ordering::Relaxed);
            for more in (0..MAX_EVENTS).rev() {
                let Some(e) = event else { break };
                self.host.desk.turn.next(if let Event::Request(r) = &e { r.id } else { 0 });
                check(match e {
                    Event::Request(r) => {
                        let id = r.id;
                        self.begin(*r).inspect_err(|_| self.give_up(id))
                    }
                    Event::Left(id) => self.left.call(id),
                    Event::Done(id, done) => self.finished(id, done),
                    Event::Background => self.background.call(&self.program),
                    Event::Retire => {
                        retired = true;
                        Ok(())
                    }
                    Event::Stop => {
                        end = Some(Instant::now() + GRACE);
                        self.stop.call(())
                    }
                });
                event = if more > 0 { inbox().try_recv().ok() } else { None };
            }
        }
    }
}
