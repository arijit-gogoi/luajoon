//! Runs LuaJoon code inside the compiler, for `const` and for functions that
//! records derive. The code may come from a library, so it can't do more than
//! compute and read files in the program's directory. `sandbox.lua` is the part
//! written in Lua.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};

use crate::emit::lua_string;
use crate::layout::{here, Layout};
use crate::lexer::KEYWORDS;
use crate::project::{Reader, RUNTIME};

const SETUP: &str = include_str!("sandbox.lua");

/// Lua instructions for one constant or one module's records: a second or two.
const MAX_STEPS: u64 = 200_000_000;
const STEPS: u32 = 10_000;
/// Some steps are slow, such as raising an error. Steps come first, so that the
/// result doesn't depend on the computer.
const MAX_TIME: Duration = Duration::from_secs(10);
const MAX_MEMORY: usize = 512 * 1024 * 1024;

/// LuaJIT allows 65536 constants in a function, and each table takes one.
const MAX_TABLES: usize = 60_000;
/// A table with this many others inside gets a function of its own.
const MANY_TABLES: usize = 1_000;
/// Lua's own parser stops at 200 levels.
const MAX_DEPTH: usize = 150;

const SLOW: &str = "it takes too long; the compiler stops after 200 million steps or 10 seconds";

/// Something that went wrong in code the compiler ran.
#[derive(Default)]
pub struct Problem {
    pub msg: String,
    pub notes: Vec<String>,
    /// For what a record derives: the record, the function, and the field.
    pub record: String,
    pub derive: Option<String>,
    pub field: Option<String>,
}

impl Problem {
    fn new(msg: impl Into<String>) -> Problem {
        Problem { msg: msg.into(), ..Problem::default() }
    }
}

pub struct Sandbox<'a> {
    layout: Layout,
    read: Reader<'a>,
    /// Modules compiled so far, as Lua.
    modules: HashMap<String, String>,
    /// Started when first needed, because most programs don't.
    running: Option<Running>,
}

struct Running {
    lua: Lua,
    host: Table,
    api: Table,
    limits: Rc<Limits>,
}

/// How far the code has come.
struct Limits {
    steps: Cell<u64>,
    since: Cell<Instant>,
}

impl Limits {
    fn exceeded(&self) -> bool {
        self.steps.get() > MAX_STEPS || self.since.get().elapsed() > MAX_TIME
    }
}

/// Where a program's file is, if it is inside one of the program's directories.
fn inside(root: &Path, path: &str) -> Option<PathBuf> {
    let path = Path::new(path);
    if path.components().any(|c| !matches!(c, Component::Normal(_) | Component::CurDir)) {
        return None;
    }
    let full = root.join(path);
    // A link may lead out of it.
    match (here(root).canonicalize(), full.canonicalize()) {
        (Ok(root), Ok(real)) if !real.starts_with(&root) => None,
        _ => Some(full),
    }
}

impl<'a> Sandbox<'a> {
    pub fn new(layout: Layout, read: Reader<'a>) -> Sandbox<'a> {
        Sandbox { layout, read, modules: HashMap::new(), running: None }
    }

    /// Let later code import a module.
    pub fn add(&mut self, name: &str, lua: &str) {
        self.modules.insert(name.to_string(), lua.to_string());
    }

    /// The source of a module, and what to call it in messages.
    fn find(&self, name: &str) -> Option<(String, String)> {
        let path = format!("{}.lua", name.replace('.', "/"));
        if let Some(lua) = self.modules.get(name) {
            return Some((lua.clone(), format!("{}.joon", name.replace('.', "/"))));
        }
        if let Some((_, lua)) = RUNTIME.iter().find(|(p, _)| *p == path) {
            return Some((lua.to_string(), path));
        }
        self.layout.roots().find_map(|dir| (self.read)(&inside(dir, &path)?)).map(|lua| (lua, path))
    }

    fn file(&self, path: &str) -> Result<String, String> {
        let Some(full) = inside(&self.layout.project, path) else {
            return Err("only files in the program's directory can be read while compiling".into());
        };
        let place = if self.layout.is_project() { "the directory with `src/`" } else { "the program's directory" };
        (self.read)(&full).ok_or_else(|| format!("there is no such text file in {place}"))
    }

    /// Call `body` with the functions that the code needs from the compiler.
    fn with<T>(&mut self, body: impl FnOnce(&Running) -> mlua::Result<T>) -> mlua::Result<T> {
        let running = match self.running.take() {
            Some(r) => r,
            None => Running::new()?,
        };
        running.limits.steps.set(0);
        running.limits.since.set(Instant::now());
        let result = running.lua.scope(|scope| {
            let find = scope.create_function(|_, name: String| {
                Ok(self.find(&name).map_or((None, None), |(text, path)| (Some(text), Some(path))))
            })?;
            let read = scope.create_function(|_, path: String| {
                Ok(match self.file(&path) {
                    Ok(text) => (Some(text), None),
                    Err(problem) => (None, Some(problem)),
                })
            })?;
            running.host.set("find", find)?;
            running.host.set("read", read)?;
            running.start()?;
            body(&running)
        });
        self.running = Some(running);
        result
    }

    /// Run what gives records their members. Returns what doesn't work.
    pub fn derives(&mut self, module: &str, lua: &str) -> Vec<Problem> {
        let path = format!("{}.joon", module.replace('.', "/"));
        let result = self.with(|r| {
            let list: Vec<Table> = r.api.get::<Function>("derives")?.call((lua, path))?;
            list.iter()
                .map(|t| {
                    Ok(Problem {
                        msg: t.get("message")?,
                        record: t.get::<Option<String>>("record")?.unwrap_or_default(),
                        derive: t.get("derive")?,
                        field: t.get("field")?,
                        ..Problem::default()
                    })
                })
                .collect()
        });
        result.unwrap_or_else(|e| vec![explain(&e)])
    }

    /// Whether the last call of `derives` asked for an option of a field.
    pub fn used(&self, record: &str, field: &str, option: &str) -> bool {
        let Some(r) = &self.running else { return false };
        let used = r.api.get::<Function>("used").and_then(|f| f.call(format!("{record}.{field}.{option}")));
        used.unwrap_or(false)
    }

    /// Run the function that `lua` gives, and write its result as Lua. `rt` is
    /// what the module calls the runtime.
    pub fn value(&mut self, module: &str, lua: &str, rt: &str) -> Result<String, Problem> {
        let path = format!("{}.joon", module.replace('.', "/"));
        let result = self.with(|r| {
            let (ok, value): (bool, Value) = r.api.get::<Function>("value")?.call((lua, path))?;
            if !ok {
                return Ok(Err(Problem::new(value.to_string()?)));
            }
            let html: Table = r.api.get("html")?;
            let mut w = Writer { rt, html, out: String::new(), open: Vec::new() };
            Ok(match w.value(&value, "")? {
                Ok(n) if n > MAX_TABLES => {
                    Err(Problem::new(format!("it holds {n} lists and records, and LuaJIT allows about {MAX_TABLES}")))
                }
                Ok(_) => Ok(w.out),
                Err(problem) => Err(Problem::new(problem)),
            })
        });
        result.unwrap_or_else(|e| Err(explain(&e)))
    }

    /// Run the function that `lua` gives, which returns a text.
    pub fn text(&mut self, lua: &str) -> Result<String, String> {
        let result = self.with(|r| r.api.get::<Function>("value")?.call::<(bool, String)>((lua, "compiler")));
        match result {
            Ok((true, text)) => Ok(text),
            Ok((false, problem)) => Err(problem),
            Err(e) => Err(explain(&e).msg),
        }
    }
}

fn explain(e: &mlua::Error) -> Problem {
    match e {
        mlua::Error::CallbackError { cause, .. } => explain(cause),
        mlua::Error::MemoryError(_) => Problem::new("it needs more than 512 MB of memory"),
        mlua::Error::RuntimeError(msg) => Problem::new(msg.lines().next().unwrap_or_default()),
        e => Problem::new(e.to_string()),
    }
}

impl Running {
    fn new() -> mlua::Result<Running> {
        // `coroutine` comes with the base library.
        let libs = StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::JIT;
        let lua = Lua::new_with(libs, LuaOptions::default())?;
        // Machine code never calls the hook below, so nothing could stop it.
        lua.load("jit.off() jit.flush() jit = nil").set_name("=compiler").exec()?;
        lua.set_memory_limit(MAX_MEMORY)?;
        let limits = Rc::new(Limits { steps: Cell::new(0), since: Cell::new(Instant::now()) });
        let l = limits.clone();
        let host = lua.create_table()?;
        let api = lua.create_table()?;
        lua.set_global_hook(HookTriggers::new().every_nth_instruction(STEPS), move |_, _| {
            l.steps.set(l.steps.get() + u64::from(STEPS));
            if l.exceeded() {
                return Err(mlua::Error::runtime(SLOW));
            }
            Ok(VmState::Continue)
        })?;
        let l = limits.clone();
        let stopped = lua.create_function(move |_, ()| Ok(l.exceeded().then_some(SLOW)))?;
        host.set("stopped", stopped)?;
        let print = |_: &Lua, line: String| {
            eprintln!("{line}");
            Ok(())
        };
        host.set("print", lua.create_function(print)?)?;
        let load = |lua: &Lua, (text, path): (String, String)| {
            lua.load(text).set_name(format!("@{path}")).set_mode(ChunkMode::Text).into_function()
        };
        host.set("load", lua.create_function(load)?)?;
        Ok(Running { lua, host, api, limits })
    }

    /// Run `sandbox.lua`, unless that has been done.
    fn start(&self) -> mlua::Result<()> {
        if !self.api.is_empty() {
            return Ok(());
        }
        let api: Table = self.lua.load(SETUP).set_name("=compiler").call(&self.host)?;
        api.for_each(|k: Value, v: Value| self.api.set(k, v))
    }
}

/// Writes a value as Lua, on one line.
struct Writer<'a> {
    rt: &'a str,
    html: Table,
    out: String,
    /// The tables around the current one, to notice one inside itself.
    open: Vec<*const std::ffi::c_void>,
}

/// The number of tables written, or why it can't be.
type Written = mlua::Result<Result<usize, String>>;

fn quoted(s: &mlua::LuaString) -> String {
    match std::str::from_utf8(&s.as_bytes()) {
        Ok(s) => lua_string(s),
        Err(_) => {
            let bytes: String = s.as_bytes().iter().map(|b| format!("\\{b:03}")).collect();
            format!("\"{bytes}\"")
        }
    }
}

fn number(n: f64) -> String {
    match n {
        n if n.is_nan() => "(0/0)".into(),
        n if n.is_infinite() => if n > 0.0 { "(1/0)" } else { "(-1/0)" }.into(),
        // The shortest text that reads back the same, with a point or exponent, so
        // that Lua 5.4 doesn't make it an integer.
        n => format!("{n:?}"),
    }
}

impl Writer<'_> {
    fn value(&mut self, v: &Value, path: &str) -> Written {
        match v {
            Value::Nil => self.out += "nil",
            Value::Boolean(b) => self.out += if *b { "true" } else { "false" },
            // Written out, this one would be too large for an integer.
            Value::Integer(i64::MIN) => self.out += "(-9223372036854775807 - 1)",
            Value::Integer(n) => self.out += &n.to_string(),
            Value::Number(n) => self.out += &number(*n),
            Value::String(s) => self.out += &quoted(s),
            Value::Table(t) => return self.table(t, path),
            other => {
                let place = if path.is_empty() { "it is".into() } else { format!("`{path}` is") };
                return Ok(Err(format!("{place} a {}, and only data can be kept", other.type_name())));
            }
        }
        Ok(Ok(0))
    }

    fn table(&mut self, t: &Table, path: &str) -> Written {
        let shown = if path.is_empty() { "it" } else { path };
        if self.open.contains(&t.to_pointer()) {
            return Ok(Err(format!("`{shown}` contains itself, and only a tree of data can be kept")));
        }
        if self.open.len() >= MAX_DEPTH {
            return Ok(Err(format!("it is more than {MAX_DEPTH} levels deep")));
        }
        if let Some(meta) = t.metatable() {
            if meta.raw_get::<Option<bool>>("__moment")?.unwrap_or(false) {
                let text: mlua::LuaString = meta.raw_get::<Function>("__text")?.call(t)?;
                self.out += &format!("{}.moment({})", self.rt, quoted(&text));
                return Ok(Ok(1));
            }
            if meta != self.html {
                return Ok(Err(format!("`{shown}` has a metatable, and only data can be kept")));
            }
            let text: mlua::LuaString = t.raw_get(1)?;
            self.out += &format!("{}.html({{ {} }})", self.rt, quoted(&text));
            return Ok(Ok(2));
        }
        self.open.push(t.to_pointer());
        let start = self.out.len();
        let mut tables = 1;
        let mut first = true;
        self.out.push('{');
        let length = t.raw_len();
        let mut entry = |w: &mut Self, key: &str, v: &Value, path: String| -> Written {
            w.out += if std::mem::take(&mut first) { " " } else { ", " };
            w.out += key;
            w.value(v, &path)
        };
        for i in 1..=length {
            match entry(self, "", &t.raw_get(i)?, format!("{path}[{i}]"))? {
                Ok(n) => tables += n,
                Err(e) => return Ok(Err(e)),
            }
        }
        // Sorted, so that compiling twice gives the same text.
        let mut named: BTreeMap<String, (String, Value)> = BTreeMap::new();
        for pair in t.pairs::<Value, Value>() {
            let (k, v) = pair?;
            match &k {
                Value::Integer(i) if (1..=length as i64).contains(i) => {}
                Value::Integer(i) => drop(named.insert(format!("[{i}] = "), (format!("{path}[{i}]"), v))),
                Value::Number(n) => drop(named.insert(format!("[{}] = ", number(*n)), (format!("{path}[{n}]"), v))),
                Value::Boolean(b) => drop(named.insert(format!("[{b}] = "), (format!("{path}[{b}]"), v))),
                Value::String(s) => {
                    let name = s.to_string_lossy();
                    let plain = !name.is_empty()
                        && !name.starts_with(|c: char| c.is_ascii_digit())
                        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                        && !KEYWORDS.contains(&name.as_str());
                    let key = if plain { format!("{name} = ") } else { format!("[{}] = ", quoted(s)) };
                    let path = if path.is_empty() { name } else { format!("{path}.{name}") };
                    named.insert(key, (path, v));
                }
                k => return Ok(Err(format!("`{shown}` has a {} as a key", k.type_name()))),
            }
        }
        for (key, (path, v)) in named {
            match entry(self, &key, &v, path)? {
                Ok(n) => tables += n,
                Err(e) => return Ok(Err(e)),
            }
        }
        self.out += if first { "}" } else { " }" };
        self.open.pop();
        if tables > MANY_TABLES && tables <= MAX_TABLES {
            self.out.insert_str(start, "(function() return ");
            self.out += " end)()";
            tables = 1;
        }
        Ok(Ok(tables))
    }
}
