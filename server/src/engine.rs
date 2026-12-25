//! The threads that run the program's Lua, one for each core: a loop that waits for events and timers, and
//! the functions that Lua can call. None of them waits; those that start something give
//! its number, with which `complete` is called when it is done.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::future::Future;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mlua::{Function, IntoLua, Lua, LuaString, MultiValue, Table, UserData, UserDataMethods, Value, Variadic};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::shared::{Dictionary, Item, Shared};
use crate::socket::{self, Amount, Place, Pool};
use crate::threads::{add_modules, Job, Threads};
use crate::value::Plain;
use crate::web::{Answer, Content, Request};
use crate::{Options, Program};

/// Events to take at a time, before fibers go on.
const MAX_EVENTS: usize = 256;
/// How long to wait for cleanup after the last connection has closed.
const GRACE: Duration = Duration::from_secs(2);
const STACK: usize = 8 * 1024 * 1024;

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
    events: Sender<Event>,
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
    since: Instant,
}

impl Host {
    fn number(&self) -> u64 {
        self.next.set(self.next.get() + 1);
        self.next.get()
    }

    fn start(&self, what: impl Future<Output = Done> + Send + 'static) -> u64 {
        let (id, events) = (self.number(), self.events.clone());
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
            let (id, events) = (host.number(), host.events.clone());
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
        h.threads.start(Job { events: h.events.clone(), id, module, function, arguments });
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
    // Whole messages, so that those of several Luas don't mix.
    let log = |_: &Lua, text: LuaString| {
        eprintln!("{}", text.to_string_lossy());
        Ok(())
    };
    module.set("log", lua.create_function(log)?)?;
    Ok(module)
}

/// The program, ready for requests.
struct Engine {
    lua: Lua,
    host: Rc<Host>,
    program: Function,
    request: Function,
    left: Function,
    complete: Function,
    tick: Function,
    stop: Function,
    busy: Arc<AtomicBool>,
}

/// What all engines have in common.
#[derive(Clone)]
struct Common {
    program: Arc<Program>,
    runtime: Handle,
    threads: Arc<Threads>,
    shared: Arc<Shared>,
    pool: Arc<Pool>,
}

impl Engine {
    fn new(common: Common, number: usize, events: Sender<Event>, busy: Arc<AtomicBool>) -> mlua::Result<Engine> {
        let Common { program, runtime, threads, shared, pool } = common;
        // SAFETY: the program is trusted as much as one that runs by itself. The runtime
        // uses the FFI for SQLite and OpenSSL.
        let lua = unsafe { Lua::unsafe_new() };
        add_modules(&lua, &program.modules)?;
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
        let seed = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos()) as usize + number;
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
            since: Instant::now(),
            events,
        });
        let module = host_module(&lua, &host)?;
        package.get::<Table>("loaded")?.set("luajoon.host", module)?;
        let require: Function = lua.globals().get("require")?;
        let server: Table = require.call("luajoon.scheduler.server")?;
        let main = lua.load(program.main.lua.as_str()).set_name(format!("@{}", program.main.file)).into_function()?;
        Ok(Engine {
            program: main,
            request: server.get("request")?,
            left: server.get("left")?,
            complete: server.get("complete")?,
            tick: server.get("tick")?,
            stop: server.get("stop")?,
            host,
            lua,
            busy,
        })
    }

    /// Give a request to the program.
    fn begin(&self, r: Request) -> mlua::Result<()> {
        let text = |t: &[u8]| self.lua.create_string(t);
        let table = |pairs: &mut dyn Iterator<Item = (&[u8], &[u8])>| {
            let t = self.lua.create_table()?;
            for (k, v) in pairs {
                t.raw_set(text(k)?, text(v)?)?;
            }
            mlua::Result::Ok(t)
        };
        let request = self.lua.create_table()?;
        request.set("method", r.method)?;
        request.set("path", text(&r.path)?)?;
        request.set("rawPath", r.raw_path)?;
        request.set("query", table(&mut r.query.iter().map(|(k, v)| (k.as_slice(), v.as_slice())))?)?;
        request.set("headers", table(&mut r.headers.iter().map(|(k, v)| (k.as_bytes(), v.as_slice())))?)?;
        request.set("body", text(&r.body)?)?;
        self.host.answers.borrow_mut().insert(r.id, Answering::Waiting(r.answer));
        self.request.call((r.id, request, &self.program))
    }

    fn finished(&self, id: u64, done: Done) -> mlua::Result<()> {
        self.host.tasks.borrow_mut().remove(&id);
        self.host.queues.borrow_mut().remove(&id);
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

    fn run(self, inbox: Receiver<Event>) {
        // Bugs in the program end in the fiber that has them, so this is about bugs in the runtime.
        let check = |result: mlua::Result<()>| {
            if let Err(e) = result {
                eprintln!("luajoon: {e}");
            }
        };
        let mut end = None;
        loop {
            let (busy, open) = self.tick.call::<(bool, usize)>(()).unwrap_or_else(|e| {
                check(Err(e));
                (true, 1)
            });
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
            self.busy.store(busy || fired, Ordering::Relaxed);
            let mut event = if busy || fired {
                inbox.try_recv().ok()
            } else if let Some(next) = next {
                match inbox.recv_timeout(next.saturating_duration_since(now)) {
                    Err(RecvTimeoutError::Disconnected) => return,
                    event => event.ok(),
                }
            } else {
                let Ok(event) = inbox.recv() else { return };
                Some(event)
            };
            self.busy.store(true, Ordering::Relaxed);
            for more in (0..MAX_EVENTS).rev() {
                let Some(e) = event else { break };
                check(match e {
                    Event::Request(r) => self.begin(*r),
                    Event::Left(id) => self.left.call(id),
                    Event::Done(id, done) => self.finished(id, done),
                    Event::Stop => {
                        end = Some(Instant::now() + GRACE);
                        self.stop.call(())
                    }
                });
                event = if more > 0 { inbox.try_recv().ok() } else { None };
            }
        }
    }
}

/// How others reach an engine.
struct Desk {
    events: Sender<Event>,
    /// How many requests it has.
    open: AtomicUsize,
    /// Whether it runs Lua now.
    busy: Arc<AtomicBool>,
}

/// A request's place with one of the engines, until this is dropped.
pub struct Seat {
    desk: Arc<Desk>,
}

impl Seat {
    pub fn send(&self, event: Event) {
        // An engine without a receiver has stopped. Who waits for an answer then finds out.
        let _ = self.desk.events.send(event);
    }
}

impl Drop for Seat {
    fn drop(&mut self) {
        self.desk.open.fetch_sub(1, Ordering::Relaxed);
    }
}

pub struct Engines {
    desks: Vec<Arc<Desk>>,
    /// Held while a request gets its engine. Otherwise two that come at the same time could
    /// both see the same one with nothing to do.
    choosing: Mutex<()>,
    threads: Mutex<Vec<JoinHandle<()>>>,
}

impl Engines {
    /// Start the threads. Gives what is wrong with the program, if it can't be loaded.
    pub fn start(program: Program, runtime: &Handle, options: &Options) -> Result<Engines, String> {
        let failed = |e: std::io::Error| format!("can't start a thread: {e}");
        let program = Arc::new(program);
        let common = Common {
            threads: Arc::new(Threads::new(&program).map_err(failed)?),
            program,
            runtime: runtime.clone(),
            shared: Arc::new(Shared::new(options.shared)),
            pool: Arc::default(),
        };
        let (ready, loaded) = sync_channel(options.luas);
        let (mut desks, mut threads) = (Vec::new(), Vec::new());
        for number in 0..options.luas {
            let (events, inbox) = channel();
            let busy = Arc::new(AtomicBool::new(false));
            desks.push(Arc::new(Desk { events: events.clone(), open: AtomicUsize::new(0), busy: busy.clone() }));
            let (common, ready) = (common.clone(), ready.clone());
            let body = move || match Engine::new(common, number, events, busy) {
                Ok(engine) => {
                    let _ = ready.send(Ok(()));
                    drop(ready);
                    engine.run(inbox);
                }
                Err(e) => drop(ready.send(Err(message(&e)))),
            };
            let thread =
                std::thread::Builder::new().name(format!("luajoon-lua-{number}")).stack_size(STACK).spawn(body);
            threads.push(thread.map_err(failed)?);
        }
        drop(ready);
        for _ in 0..options.luas {
            loaded.recv().unwrap_or_else(|_| Err("a thread of the program stopped".into()))?;
        }
        Ok(Engines { desks, choosing: Mutex::default(), threads: Mutex::new(threads) })
    }

    /// Choose the engine for a request: one that has nothing to do now, and of those the one
    /// with the fewest requests.
    pub fn seat(&self) -> Seat {
        let load = |d: &&Arc<Desk>| (d.busy.load(Ordering::Relaxed), d.open.load(Ordering::Relaxed));
        let _choosing = self.choosing.lock().unwrap_or_else(|e| e.into_inner());
        let desk = self.desks.iter().min_by_key(load).expect("at least one engine").clone();
        desk.open.fetch_add(1, Ordering::Relaxed);
        // It takes a moment to wake up, in which it shouldn't get all others too.
        desk.busy.store(true, Ordering::Relaxed);
        Seat { desk }
    }

    /// Interrupt what is left, and wait until it has cleaned up.
    pub fn stop(&self) {
        for desk in &self.desks {
            let _ = desk.events.send(Event::Stop);
        }
        for thread in self.threads.lock().unwrap_or_else(|e| e.into_inner()).drain(..) {
            let _ = thread.join();
        }
    }
}
