//! The threads that run the program's Lua, one for each core: a loop that waits for events and timers, and
//! the functions that Lua can call. None of them waits; those that start something give
//! its number, with which `complete` is called when it is done.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::ffi::OsString;
use std::future::Future;
use std::hash::{BuildHasherDefault, Hasher};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use mlua::{
    Function, IntoLua, LightUserData, Lua, LuaString, MultiValue, Table, UserData, UserDataMethods, Value, Variadic,
};
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot};
use tokio::task::AbortHandle;

use crate::commands::{self, Ran, Wanted};
use crate::desks::{Desk, Turn};
use crate::direct;
use crate::mails::Mails;
use crate::metrics::{Change, Kind, Metrics, Route};
use crate::permits::Semaphores;
use crate::pictures::{self, Picture};
use crate::postgres::{self, Ended, Pools, Refusal, Rows, Work};
use crate::protobuf;
use crate::shared::{Dictionary, Item, Shared};
use crate::socket::{self, Amount, Place, Pool};
use crate::telemetry::{self, Record, Span, Telemetry};
use crate::threads::{add_modules, Job, Threads};
use crate::topics::{Next, Subscriber, Topics};
use crate::uploads::{self, Form, Upload};
use crate::value::Plain;
use crate::web::{Answer, Content, Incoming, Request};
use crate::{disk, Program};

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
    Rows(Rows),
    /// Postgres has given a connection, which has this number from now on.
    Lease(u64),
    /// What someone has subscribed to.
    Subscribed(Subscriber),
    /// Postgres doesn't want to, or can't be reached.
    Refused(Refusal),
    /// A form with files, for the request with this number.
    Form(u64, Form),
    /// The visitor's form can't be taken.
    Unfit(uploads::Refusal),
    Picture(Picture),
    /// Another program has ended.
    Ran(Ran),
}

pub enum Event {
    Request(Box<Request>),
    /// The visitor of a request has left.
    Left(u64),
    Done(u64, Done),
    /// Do the background work, instead of requests.
    Background,
    /// Run `main` once, instead of requests.
    Once,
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
    due: Numbered<Instant>,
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

/// Puts the server's own numbers in a table. They need no protection from who chose them.
#[derive(Default)]
struct Spread(u64);

impl Hasher for Spread {
    fn finish(&self) -> u64 {
        self.0
    }

    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.write_u64(self.0 ^ u64::from(*byte));
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n.wrapping_mul(0x9E37_79B9_7F4A_7C15).rotate_left(32);
    }
}

type Numbered<T> = HashMap<u64, T, BuildHasherDefault<Spread>>;

/// How far the answer to a request is.
enum Answering {
    Waiting(oneshot::Sender<Answer>),
    Streaming(mpsc::Sender<Vec<u8>>, Arc<AtomicBool>),
}

pub type Stop = oneshot::Receiver<()>;

/// What waits for a queue: the dictionary, the queue, and the number it has there.
type Waiting = (Arc<Dictionary>, Vec<u8>, u64);

/// What the functions for Lua share.
pub struct Host {
    desk: Arc<Desk>,
    runtime: Handle,
    next: Cell<u64>,
    timers: RefCell<Timers>,
    /// What runs on Tokio.
    tasks: RefCell<Numbered<AbortHandle>>,
    /// Tells what works with Postgres to stop, which then still takes a moment.
    stops: RefCell<Numbered<oneshot::Sender<()>>>,
    answers: RefCell<Numbered<Answering>>,
    /// Where to write which route a request has taken.
    routes: RefCell<Numbered<Route>>,
    /// Forms with files that no program has asked for yet, by request.
    incoming: RefCell<Numbered<Incoming>>,
    /// The files that requests have received. Lua doesn't know how large they are, so they go with
    /// the request, and not when Lua collects its garbage.
    uploads: RefCell<Numbered<Vec<Upload>>>,
    pool: Arc<Pool>,
    databases: Arc<Pools>,
    queues: RefCell<Numbered<Waiting>>,
    threads: Arc<Threads>,
    shared: Arc<Shared>,
    semaphores: Arc<Semaphores>,
    topics: Arc<Topics>,
    metrics: Arc<Metrics>,
    telemetry: Option<Arc<Telemetry>>,
    since: Instant,
    /// When SQLite began with a statement; see direct.rs.
    pub statement: Cell<Option<Instant>>,
    /// With what status a program ends that runs once.
    status: Cell<u8>,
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

    /// The same for what can't just be dropped. `stop` ends it early, and it says when it has ended.
    fn start_stoppable<F: Future<Output = Done> + Send + 'static>(&self, what: impl FnOnce(u64, Stop) -> F) -> u64 {
        let (id, events) = (self.number(), self.desk.events.clone());
        let (stop, stopped) = oneshot::channel();
        self.stops.borrow_mut().insert(id, stop);
        let what = what(id, stopped);
        self.runtime.spawn(async move {
            let done = what.await;
            let _ = events.send(Event::Done(id, done));
        });
        id
    }

    fn stop(&self, id: u64) {
        if let Some(stop) = self.stops.borrow_mut().remove(&id) {
            let _ = stop.send(());
        }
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

    /// Send an answer. Without content, `write` gives its parts later.
    pub fn answer(&self, id: u64, mut answer: Answer, content: Option<Content>) -> Result<(), &'static str> {
        let mut streaming = None;
        answer.content = content.unwrap_or_else(|| {
            let (sender, parts) = mpsc::channel(1);
            let finished = Arc::new(AtomicBool::new(false));
            streaming = Some(Answering::Streaming(sender, finished.clone()));
            Content::Parts(parts, finished)
        });
        let mut answers = self.answers.borrow_mut();
        let Some(Answering::Waiting(sender)) = answers.remove(&id) else {
            return Err("this request has been answered");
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

    /// A request has taken the route with this number.
    pub fn take_route(&self, id: u64, number: usize) {
        if let Some(route) = self.routes.borrow().get(&id) {
            route.store(number, Ordering::Relaxed);
        }
    }

    /// Forget a request. A stream that isn't `whole` closes the connection.
    pub fn finish(&self, id: u64, whole: bool) {
        self.desk.forget(id);
        self.routes.borrow_mut().remove(&id);
        self.incoming.borrow_mut().remove(&id);
        for upload in self.uploads.borrow_mut().remove(&id).into_iter().flatten() {
            upload.clear();
        }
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
            Ok(match d.0.read(&key.as_bytes(), |item| item.cloned()) {
                Ok(found) => (found, None),
                Err(problem) => (None, Some(problem)),
            })
        });
        // For `get` in direct.rs, which does the same faster.
        methods.add_method("pointer", |_, d, ()| Ok(LightUserData(Arc::as_ptr(&d.0).cast_mut().cast())));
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

/// What someone in this Lua has subscribed to, until it is closed or garbage.
struct Subscription(Option<Subscriber>, Rc<Host>);

impl UserData for Subscription {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // The next message, or nil and whether some were lost.
        methods.add_method("take", |lua, s, ()| {
            Ok(match s.0.as_ref().map_or(Next::Lost, Subscriber::take) {
                Next::Message(text) => (Some(lua.create_string(&*text)?), false),
                Next::Nothing => (None, false),
                Next::Lost => (None, true),
            })
        });
        // Gives a number, like all that takes time. Done when there may be something to take.
        methods.add_method("wait", |_, s, ()| {
            let ready = s.0.as_ref().map(Subscriber::ready);
            Ok(s.1.start(async move {
                if let Some(ready) = ready {
                    ready.await;
                }
                Done::Nothing
            }))
        });
        methods.add_method_mut("close", |_, s, ()| {
            s.0 = None;
            Ok(())
        });
    }
}

/// A database on a Postgres server.
struct Database {
    host: Rc<Host>,
    pool: Arc<crate::postgres::Pool>,
    patience: Duration,
}

fn ended(ended: Ended<Rows>) -> Done {
    match ended {
        Ended::Done(Ok(rows)) => Done::Rows(rows),
        Ended::Done(Err(why)) => Done::Refused(why),
        Ended::Stopped => Done::Nothing,
    }
}

impl Database {
    /// Do something with a connection that was taken, or with any.
    fn work(&self, lease: Option<u64>, work: Work) -> u64 {
        let (pool, patience, desk) = (self.pool.clone(), self.patience, &self.host.desk);
        // It is gone if this Lua was stuck.
        let place = lease.map(|id| desk.lease(id).unwrap_or_default());
        self.host.start_stoppable(|_, stop| async move {
            ended(match place {
                Some(place) => postgres::within(place, work, stop).await,
                None => pool.once(patience, work, stop).await,
            })
        })
    }
}

impl UserData for Database {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        // These give a number, like all that takes time. The first argument is the number of a
        // connection, or nil.
        methods.add_method("run", |_, d, (lease, sql, values): (Option<u64>, String, Option<Table>)| {
            let value = |pair: mlua::Result<(usize, Value)>| pair.and_then(|(at, v)| Ok((at, Plain::read(&v)?)));
            let values = values.iter().flat_map(|v| v.pairs()).map(value).collect::<mlua::Result<_>>()?;
            Ok(d.work(lease, Work::Run(sql, values)))
        });
        methods.add_method("script", |_, d, (lease, sql): (Option<u64>, String)| Ok(d.work(lease, Work::Script(sql))));
        // Gives a connection to keep, with a transaction if `begin`.
        methods.add_method("take", |_, d, begin: bool| {
            let (pool, patience, desk) = (d.pool.clone(), d.patience, d.host.desk.clone());
            Ok(d.host.start_stoppable(|id, stop| async move {
                match pool.take(patience, begin, stop).await {
                    Ended::Done(Ok(lease)) => {
                        desk.keep(id, lease);
                        Done::Lease(id)
                    }
                    Ended::Done(Err(why)) => Done::Refused(why),
                    Ended::Stopped => Done::Nothing,
                }
            }))
        });
        methods.add_method("give", |_, d, (lease, clean): (u64, bool)| {
            d.host.desk.give(lease, clean);
            Ok(())
        });
        // Gives a subscription to a channel, once Postgres would tell of its messages.
        methods.add_method("listen", |_, d, channel: LuaString| {
            let (pool, channel) = (d.pool.clone(), channel.as_bytes().to_vec());
            Ok(d.host.start(async move {
                match pool.listen(&channel).await {
                    Ok(subscriber) => Done::Subscribed(subscriber),
                    Err(why) => Done::Refused(why),
                }
            }))
        });
        methods.add_method("stop", |_, d, id: u64| {
            d.host.stop(id);
            Ok(())
        });
    }
}

/// What `luajoon.files` needs.
fn add_files(lua: &Lua, module: &Table, host: &Rc<Host>) -> mlua::Result<()> {
    // Receive the form of a request, which can have so many bytes and files. Nil if there is none,
    // or if it has been received before.
    let h = host.clone();
    let receive = move |_: &Lua, (request, size, files): (u64, u64, usize)| {
        let incoming = h.incoming.borrow_mut().remove(&request);
        Ok(incoming.map(|form| h.start(uploads::receive(form, request, size, files))))
    };
    module.set("receive", lua.create_function(receive)?)?;
    // The same for a form that is a text already, as in tests.
    let h = host.clone();
    let parse = move |_: &Lua, (body, kind, size, files): (LuaString, String, u64, usize)| {
        Ok(h.start(uploads::parse(body.as_bytes().to_vec(), kind, size, files)))
    };
    module.set("parseForm", lua.create_function(parse)?)?;
    module.set("upload", lua.create_function(|_, content: LuaString| Ok(Upload::new(&content.as_bytes())))?)?;
    let h = host.clone();
    let shrink = move |_: &Lua, (upload, longest): (mlua::UserDataRef<Upload>, u32)| {
        Ok(h.start(pictures::shrink(upload.content()?, longest)))
    };
    module.set("shrink", lua.create_function(shrink)?)?;
    let h = host.clone();
    let save = move |_: &Lua, (path, content): (String, LuaString)| {
        Ok(h.start(disk::save(path.into(), content.as_bytes().to_vec())))
    };
    module.set("save", lua.create_function(save)?)?;
    let h = host.clone();
    module.set("load", lua.create_function(move |_, path: String| Ok(h.start(disk::load(path.into()))))?)?;
    let h = host.clone();
    module.set("remove", lua.create_function(move |_, path: String| Ok(h.start(disk::remove(path.into()))))?)
}

/// What `luajoon.process` needs.
fn add_commands(lua: &Lua, module: &Table, host: &Rc<Host>) -> mlua::Result<()> {
    let h = host.clone();
    type Given = (OsString, Vec<OsString>, Option<PathBuf>, HashMap<OsString, OsString>, LuaString, bool);
    let run = move |_: &Lua, (command, arguments, dir, env, input, show): Given| {
        let wanted = Wanted { command, arguments, dir, env, input: input.as_bytes().to_vec(), show };
        Ok(h.start_stoppable(|_, stop| commands::run(wanted, stop)))
    };
    module.set("run", lua.create_function(run)?)?;
    let h = host.clone();
    let stop = move |_: &Lua, id: u64| {
        h.stop(id);
        Ok(())
    };
    module.set("stopRunning", lua.create_function(stop)?)
}

/// What `luajoon.metrics` and `luajoon.route` need. Labels come as `metrics.lua` writes them.
fn add_metrics(lua: &Lua, module: &Table, host: &Rc<Host>) -> mlua::Result<()> {
    let metrics = host.metrics.clone();
    let route = move |_: &Lua, path: LuaString| Ok(metrics.route(&path.to_string_lossy()));
    module.set("routeNumber", lua.create_function(route)?)?;
    let metrics = host.metrics.clone();
    let declare = move |_: &Lua, (name, about, kind): (String, LuaString, String)| {
        let kind = Kind::read(&kind).ok_or_else(|| wrong("no such kind of metric"))?;
        Ok(match metrics.declare(&name, &about.to_string_lossy(), kind) {
            Ok(number) => (Some(number), None),
            Err(problem) => (None, Some(problem)),
        })
    };
    module.set("metric", lua.create_function(declare)?)?;
    for (name, change) in
        [("addMetric", Change::Add as fn(f64) -> Change), ("setMetric", Change::Set), ("timeMetric", Change::Time)]
    {
        let metrics = host.metrics.clone();
        let change = move |_: &Lua, (metric, labels, value): (usize, LuaString, f64)| {
            metrics.change(metric, &labels.to_string_lossy(), change(value));
            Ok(())
        };
        module.set(name, lua.create_function(change)?)?;
    }
    let metrics = host.metrics.clone();
    let read = move |_: &Lua, (metric, labels): (usize, LuaString)| Ok(metrics.read(metric, &labels.to_string_lossy()));
    module.set("readMetric", lua.create_function(read)?)?;
    let metrics = host.metrics.clone();
    module.set("metrics", lua.create_function(move |_, ()| Ok(metrics.text()))?)
}

/// Attributes as a table of texts, numbers and booleans, by name.
fn attributes(table: &Table) -> mlua::Result<Vec<(String, protobuf::Value)>> {
    let mut out = Vec::new();
    for pair in table.pairs::<LuaString, Value>() {
        let (name, value) = pair?;
        let value = match value {
            Value::String(text) => protobuf::Value::Text(text.to_string_lossy()),
            Value::Boolean(yes) => protobuf::Value::Yes(yes),
            Value::Integer(n) => protobuf::Value::Whole(n),
            Value::Number(n) => protobuf::Value::number(n),
            _ => continue,
        };
        out.push((name.to_string_lossy(), value));
    }
    // So that the same data is always the same message.
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

fn id<const N: usize>(hex: &LuaString) -> mlua::Result<[u8; N]> {
    telemetry::id(&hex.to_string_lossy()).ok_or_else(|| wrong("this isn't an id"))
}

/// What `log.lua` needs to send traces and logs. It has none of it if they aren't to be sent. The
/// fields are those of [`Span`] and [`Record`].
fn add_telemetry(lua: &Lua, module: &Table, host: &Rc<Host>) -> mlua::Result<()> {
    // For what is wrong with the environment, which every Lua finds out.
    let warn = |_: &Lua, text: LuaString| {
        static SAID: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
        let text = text.to_string_lossy();
        if SAID.lock().unwrap_or_else(|e| e.into_inner()).insert(text.clone()) {
            eprintln!("{text}");
        }
        Ok(())
    };
    module.set("warnOnce", lua.create_function(warn)?)?;
    let Some(telemetry) = &host.telemetry else { return Ok(()) };
    if telemetry.takes_traces() {
        let telemetry = telemetry.clone();
        let send = move |_: &Lua, span: Table| {
            let name: LuaString = span.get("name")?;
            let state: Option<LuaString> = span.get("state")?;
            let failed: Option<LuaString> = span.get("failed")?;
            let parent: Option<LuaString> = span.get("parent")?;
            telemetry.span(&Span {
                trace: id(&span.get("trace")?)?,
                id: id(&span.get("id")?)?,
                parent: parent.as_ref().map(id).transpose()?,
                remote: span.get::<Option<bool>>("remote")?.unwrap_or_default(),
                state: state.map(|s| s.to_string_lossy()).as_deref(),
                name: &name.to_string_lossy(),
                kind: span.get("kind")?,
                start: span.get("start")?,
                end: span.get("stop")?,
                attributes: attributes(&span.get("attributes")?)?,
                failed: failed.map(|s| s.to_string_lossy()).as_deref(),
            });
            Ok(())
        };
        module.set("sendSpan", lua.create_function(send)?)?;
    }
    if telemetry.takes_logs() {
        let telemetry = telemetry.clone();
        let send = move |_: &Lua, record: Table| {
            let (level, text): (LuaString, LuaString) = (record.get("level")?, record.get("text")?);
            let trace: Option<LuaString> = record.get("trace")?;
            let place = match trace {
                Some(trace) => Some((id(&trace)?, id(&record.get("span")?)?, record.get("sampled")?)),
                None => None,
            };
            telemetry.record(&Record {
                at: record.get("at")?,
                severity: record.get("severity")?,
                level: &level.to_string_lossy(),
                text: &text.to_string_lossy(),
                attributes: attributes(&record.get("attributes")?)?,
                place,
            });
            Ok(())
        };
        module.set("sendLog", lua.create_function(send)?)?;
    }
    Ok(())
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
    // SAFETY: an engine drops its Lua before its host.
    unsafe { direct::add(lua, &module, host)? };
    let h = host.clone();
    let write = move |_: &Lua, (id, text): (u64, LuaString)| h.write(id, text.as_bytes().to_vec());
    module.set("write", lua.create_function(write)?)?;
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
    let h = host.clone();
    let publish = move |_: &Lua, (channel, text): (LuaString, LuaString)| {
        h.topics.publish(&channel.as_bytes(), &text.as_bytes());
        Ok(())
    };
    module.set("publish", lua.create_function(publish)?)?;
    let h = host.clone();
    let subscribe =
        move |_: &Lua, channel: LuaString| Ok(Subscription(h.topics.subscribe(&channel.as_bytes()), h.clone()));
    module.set("subscribe", lua.create_function(subscribe)?)?;
    // A database by its address, how many connections it can have, and how many seconds to wait for
    // one. Or nil, and what is wrong with the address.
    let h = host.clone();
    let database = move |_: &Lua, (url, size, seconds): (String, usize, f64)| {
        let patience = Duration::try_from_secs_f64(seconds.clamp(0.0, 1e9)).unwrap_or_default();
        Ok(match h.databases.find(&url, size.clamp(1, 10_000)) {
            Ok(pool) => (Some(Database { host: h.clone(), pool, patience }), None),
            Err(problem) => (None, Some(problem)),
        })
    };
    module.set("postgres", lua.create_function(database)?)?;
    // A place in a semaphore: its number, and whether it is there already. Otherwise it comes, like
    // all that takes time. `release` gives it back, and also takes back the wish for one.
    let h = host.clone();
    let permit = move |_: &Lua, (name, size, wait): (String, usize, bool)| {
        let semaphore = h.semaphores.find(name, size).map_err(wrong)?;
        if let Ok(permit) = semaphore.clone().try_acquire_owned() {
            let id = h.number();
            h.desk.hold(id, permit);
            return Ok((Some(id), true));
        }
        if !wait {
            return Ok((None, false));
        }
        let (id, desk) = (h.number(), h.desk.clone());
        desk.wish(id);
        let task = h.runtime.spawn(async move {
            if let Ok(permit) = semaphore.acquire_owned().await {
                desk.grant(id, permit);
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
    let h = host.clone();
    let status = move |_: &Lua, status: u8| {
        h.status.set(status);
        Ok(())
    };
    module.set("status", lua.create_function(status)?)?;
    // Whole messages, so that those of several Luas don't mix.
    let log = |_: &Lua, text: LuaString| {
        eprintln!("{}", text.to_string_lossy());
        Ok(())
    };
    module.set("log", lua.create_function(log)?)?;
    add_files(lua, &module, host)?;
    add_commands(lua, &module, host)?;
    add_metrics(lua, &module, host)?;
    add_telemetry(lua, &module, host)?;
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
    once: Function,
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
    semaphores: Arc<Semaphores>,
    topics: Arc<Topics>,
    pub metrics: Arc<Metrics>,
    pool: Arc<Pool>,
    databases: Arc<Pools>,
    memory: usize,
    telemetry: Option<Arc<Telemetry>>,
    /// The arguments of a program that runs once, instead of for each request.
    arguments: Option<Arc<Vec<String>>>,
    /// Where mails go in `luajoon dev`. Nothing elsewhere.
    pub mails: Option<Arc<Mails>>,
}

/// The function for background work, in `luajoon.server`.
const BACKGROUND: &str = "serveAndRun";

impl Common {
    /// Whether the program may have background work. If it only mentions the name, it
    /// runs `main` once more than necessary, which does nothing.
    pub fn has_background(&self) -> bool {
        let own = self.program.modules.iter().filter(|m| !m.name.starts_with("luajoon."));
        own.chain([&self.program.main]).any(|m| m.lua.contains(BACKGROUND))
    }

    pub fn new(
        program: Program,
        runtime: &Handle,
        (memory, shared): (usize, usize),
        arguments: Option<Vec<String>>,
        telemetry: Option<Arc<Telemetry>>,
    ) -> std::io::Result<Common> {
        let metrics = Arc::default();
        if let Some(telemetry) = &telemetry {
            telemetry.watch(&metrics);
        }
        let program = Arc::new(program);
        Ok(Common {
            threads: Arc::new(Threads::new(&program, memory)?),
            program,
            runtime: runtime.clone(),
            shared: Arc::new(Shared::new(shared)),
            semaphores: Arc::default(),
            topics: Arc::default(),
            metrics,
            telemetry,
            pool: Arc::default(),
            databases: Arc::default(),
            memory,
            arguments: arguments.map(Arc::new),
            mails: None,
        })
    }
}

impl Engine {
    pub fn new(common: Common, desk: Arc<Desk>) -> mlua::Result<Engine> {
        let Common {
            program,
            runtime,
            threads,
            shared,
            semaphores,
            topics,
            metrics,
            telemetry,
            pool,
            databases,
            memory,
            arguments,
            mails,
        } = common;
        // SAFETY: the program is trusted as much as one that runs by itself. The runtime
        // uses the FFI for SQLite.
        let lua = unsafe { Lua::unsafe_new() };
        limit_memory(&lua, memory)?;
        add_modules(&lua, &program)?;
        let package: Table = lua.globals().get("package")?;
        let near = program.dirs.iter().map(|dir| {
            let dir = if dir.as_os_str().is_empty() { ".".into() } else { dir.display().to_string() };
            format!("{dir}/?.lua;{dir}/?/init.lua;")
        });
        package.set("path", near.collect::<String>() + &package.get::<String>("path")?)?;
        // The output may go to a file, where Lua would hold it back.
        let print = |lua: &Lua, all: Variadic<Value>| {
            let tostring: Function = lua.globals().get("tostring")?;
            let shown = all.iter().map(|v| Ok(tostring.call::<LuaString>(v)?.to_string_lossy()));
            eprintln!("{}", shown.collect::<mlua::Result<Vec<_>>>()?.join("\t"));
            Ok(())
        };
        if let Some(arguments) = &arguments {
            // It writes to stdout, like any other program.
            let arg = lua.create_sequence_from(arguments.iter().map(String::as_str))?;
            arg.set(0, program.main.file.as_str())?;
            lua.globals().set("arg", arg)?;
        } else {
            lua.globals().set("print", lua.create_function(print)?)?;
        }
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
            stops: RefCell::default(),
            answers: RefCell::default(),
            routes: RefCell::default(),
            incoming: RefCell::default(),
            uploads: RefCell::default(),
            pool,
            databases,
            queues: RefCell::default(),
            threads,
            shared,
            semaphores,
            topics,
            metrics,
            telemetry,
            since: Instant::now(),
            statement: Cell::new(None),
            status: Cell::new(0),
            desk: desk.clone(),
        });
        let module = host_module(&lua, &host)?;
        module.set("dev", mails.is_some())?;
        module.set("once", arguments.is_some())?;
        if let Some(mails) = mails {
            module.set("mail", lua.create_function(move |_, mail: Table| mails.add(&mail))?)?;
        }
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
            once: server.get("startOnce")?,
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
        let request = self.without_limit(|| direct::request_table(&self.lua, &r))?;
        self.host.answers.borrow_mut().insert(r.id, Answering::Waiting(r.answer));
        self.host.routes.borrow_mut().insert(r.id, r.route);
        if let Some(incoming) = r.incoming {
            self.host.incoming.borrow_mut().insert(r.id, incoming);
        }
        self.request.call((r.id, request, &self.program))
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
            // Only if that didn't help is it too early to try again. Otherwise one request that needs
            // too much, again and again, would leave no room for the others.
            let full = self.lua.used_memory() > self.memory / 4 * 3;
            self.cleared.set(full.then(Instant::now));
        }
    }

    fn finished(&self, id: u64, done: Done) -> mlua::Result<()> {
        self.host.tasks.borrow_mut().remove(&id);
        self.host.stops.borrow_mut().remove(&id);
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
            Done::Rows(rows) => {
                values.push_back(Value::Table(self.without_limit(|| rows.table(lua))?));
                values.push_back(Value::Number(rows.changed as f64));
            }
            Done::Form(request, form) => {
                let (table, uploads) = self.without_limit(|| form.table(lua))?;
                self.host.uploads.borrow_mut().entry(request).or_default().extend(uploads);
                values.push_back(Value::Table(table));
            }
            Done::Unfit(uploads::Refusal(status, why)) => {
                values.push_back(Value::Nil);
                values.push_back(why.into_lua(lua)?);
                values.push_back(Value::Number(status.into()));
            }
            Done::Picture(picture) => values.push_back(Value::Table(self.without_limit(|| picture.table(lua))?)),
            Done::Ran(Ran { code, out, err }) => {
                values.push_back(Value::Number(code.into()));
                for text in [out, err] {
                    values.push_back(Value::String(self.without_limit(|| lua.create_string(text))?));
                }
            }
            Done::Lease(number) => values.push_back(Value::Number(number as f64)),
            Done::Subscribed(subscriber) => {
                let subscription = Subscription(Some(subscriber), self.host.clone());
                values.push_back(Value::UserData(lua.create_userdata(subscription)?));
            }
            Done::Refused(why) => {
                values.push_back(Value::Nil);
                for text in [Some(why.message), why.code, why.constraint] {
                    values.push_back(text.into_lua(lua)?);
                }
            }
        }
        self.complete.call((id, values))
    }

    /// Run `main` once. Gives the program's status.
    pub fn run_once(self) -> u8 {
        let host = self.host.clone();
        let _ = host.desk.events.send(Event::Once);
        self.run();
        host.status.get()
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
        let mut once = false;
        loop {
            let (busy, open) = self.tick.call::<(bool, usize)>(()).unwrap_or_else(|e| {
                check(Err(e));
                self.give_up(self.host.desk.turn.request());
                (true, 1)
            });
            self.make_room();
            if (retired || once) && open == 0 {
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
                    Event::Once => {
                        once = true;
                        self.once.call(&self.program)
                    }
                    Event::Retire => {
                        retired = true;
                        Ok(())
                    }
                    Event::Stop => {
                        // A program that runs once can take its time.
                        end = (!once).then(|| Instant::now() + GRACE);
                        self.stop.call(())
                    }
                });
                event = if more > 0 { inbox().try_recv().ok() } else { None };
            }
        }
    }
}
