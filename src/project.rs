//! Finding, checking and compiling a program's modules.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::ast::{Import, Module, Name, StatKind, TypeDeclKind};
use crate::check::{check_externs, check_module, is_rule, Effect, Facts, Modules, Notes, Probe, COROUTINES};
use crate::css::{prefix, read_css, Sheet};
use crate::datastar::{Ask, Program};
use crate::describe::{self, Description, Part};
use crate::diag::{Diag, Source, Span};
use crate::emit::{emit, lua_string, runtime_name, Want};
use crate::json::{object, Json};
use crate::layout::Layout;
use crate::lexer::{lex, Tok};
use crate::loops;
use crate::native::{self, Glue};
use crate::openapi::generate;
use crate::parser::{parse, parse_all};
use crate::prefetch;
use crate::sandbox::{Problem, Sandbox};
use crate::scan::Scan;
use crate::sql::{migrations, read_migrations, read_schema, Dialect, Schema};
use crate::types::{Decl, World};

pub(crate) const LUA_LIB: &str = include_str!("../lib/lua.d.joon");
pub(crate) const LISTS_LIB: &str = include_str!("../lib/lists.d.joon");
pub(crate) const HTML_LIB: &str = include_str!("../lib/html.d.joon");
pub(crate) const JSON_LIB: &str = include_str!("../lib/json.d.joon");
pub(crate) const TIME_LIB: &str = include_str!("../lib/time.d.joon");
pub(crate) const STD_LIB: &str = include_str!("../lib/luajoon.d.joon");
pub(crate) const CLIENTS_LIB: &str = include_str!("../lib/clients.d.joon");
pub(crate) const BENCH_LIB: &str = include_str!("../lib/bench.d.joon");
pub(crate) const SAMPLES_LIB: &str = include_str!("../lib/samples.d.joon");
pub(crate) const OBSERVE_LIB: &str = include_str!("../lib/observe.d.joon");
pub(crate) const SCHEDULE_LIB: &str = include_str!("../lib/schedule.d.joon");
pub(crate) const TESTING_LIB: &str = include_str!("../lib/testing.d.joon");
pub(crate) const TEST_CLOCK_LIB: &str = include_str!("../lib/test_clock.d.joon");
pub(crate) const POSTGRES_JOBS_LIB: &str = include_str!("../lib/postgres_jobs.d.joon");
pub(crate) const JOBS_LIB: &str = include_str!("../lib/jobs.d.joon");
pub(crate) const FILES_LIB: &str = include_str!("../lib/files.d.joon");
pub(crate) const PUBSUB_LIB: &str = include_str!("../lib/pubsub.d.joon");
pub(crate) const CHANNELS_LIB: &str = include_str!("../lib/channels.d.joon");
pub(crate) const PROCESS_LIB: &str = include_str!("../lib/process.d.joon");
pub(crate) const MAIL_LIB: &str = include_str!("../lib/mail.d.joon");
pub(crate) const DATASTAR_LIB: &str = include_str!("../lib/datastar.d.joon");

/// The runtime, copied next to compiled programs.
pub const RUNTIME: &[(&str, &str)] = &[
    ("luajoon/assert.lua", include_str!("../runtime/luajoon/assert.lua")),
    ("luajoon/testing.lua", include_str!("../runtime/luajoon/testing.lua")),
    ("luajoon/auth.lua", include_str!("../runtime/luajoon/auth.lua")),
    ("luajoon/auth_native.lua", include_str!("../runtime/luajoon/auth_native.lua")),
    ("luajoon/web.lua", include_str!("../runtime/luajoon/web.lua")),
    ("luajoon/base.lua", include_str!("../runtime/luajoon/base.lua")),
    ("luajoon/bench.lua", include_str!("../runtime/luajoon/bench.lua")),
    ("luajoon/cause.lua", include_str!("../runtime/luajoon/cause.lua")),
    ("luajoon/config.lua", include_str!("../runtime/luajoon/config.lua")),
    ("luajoon/log.lua", include_str!("../runtime/luajoon/log.lua")),
    ("luajoon/metrics.lua", include_str!("../runtime/luajoon/metrics.lua")),
    ("luajoon/secret.lua", include_str!("../runtime/luajoon/secret.lua")),
    ("luajoon/browser.lua", include_str!("../runtime/luajoon/browser.lua")),
    ("luajoon/cached.lua", include_str!("../runtime/luajoon/cached.lua")),
    ("luajoon/channels.lua", include_str!("../runtime/luajoon/channels.lua")),
    ("luajoon/clock.lua", include_str!("../runtime/luajoon/clock.lua")),
    ("luajoon/collections.lua", include_str!("../runtime/luajoon/collections.lua")),
    ("luajoon/client.lua", include_str!("../runtime/luajoon/client.lua")),
    ("luajoon/admin.lua", include_str!("../runtime/luajoon/admin.lua")),
    ("luajoon/admin_html.lua", include_str!("../runtime/luajoon/admin_html.lua")),
    ("luajoon/admin_rows.lua", include_str!("../runtime/luajoon/admin_rows.lua")),
    ("luajoon/database.lua", include_str!("../runtime/luajoon/database.lua")),
    ("luajoon/datastar.lua", include_str!("../runtime/luajoon/datastar.lua")),
    ("luajoon/datastar_js.lua", include_str!("../runtime/luajoon/datastar_js.lua")),
    ("luajoon/derive.lua", include_str!("../runtime/luajoon/derive.lua")),
    ("luajoon/effect.lua", include_str!("../runtime/luajoon/effect.lua")),
    ("luajoon/exit.lua", include_str!("../runtime/luajoon/exit.lua")),
    ("luajoon/fiber.lua", include_str!("../runtime/luajoon/fiber.lua")),
    ("luajoon/fiber_ref.lua", include_str!("../runtime/luajoon/fiber_ref.lua")),
    ("luajoon/batched.lua", include_str!("../runtime/luajoon/batched.lua")),
    ("luajoon/bucket.lua", include_str!("../runtime/luajoon/bucket.lua")),
    ("luajoon/files.lua", include_str!("../runtime/luajoon/files.lua")),
    ("luajoon/fs.lua", include_str!("../runtime/luajoon/fs.lua")),
    ("luajoon/layer.lua", include_str!("../runtime/luajoon/layer.lua")),
    ("luajoon/scheduler/luv.lua", include_str!("../runtime/luajoon/scheduler/luv.lua")),
    ("luajoon/scheduler/openresty.lua", include_str!("../runtime/luajoon/scheduler/openresty.lua")),
    ("luajoon/html.lua", include_str!("../runtime/luajoon/html.lua")),
    ("luajoon/host.lua", include_str!("../runtime/luajoon/host.lua")),
    ("luajoon/http.lua", include_str!("../runtime/luajoon/http.lua")),
    ("luajoon/init.lua", include_str!("../runtime/luajoon/init.lua")),
    ("luajoon/job_queue.lua", include_str!("../runtime/luajoon/job_queue.lua")),
    ("luajoon/postgres_jobs.lua", include_str!("../runtime/luajoon/postgres_jobs.lua")),
    ("luajoon/postgres_pubsub.lua", include_str!("../runtime/luajoon/postgres_pubsub.lua")),
    ("luajoon/pubsub.lua", include_str!("../runtime/luajoon/pubsub.lua")),
    ("luajoon/jobs.lua", include_str!("../runtime/luajoon/jobs.lua")),
    ("luajoon/json.lua", include_str!("../runtime/luajoon/json.lua")),
    ("luajoon/iterator.lua", include_str!("../runtime/luajoon/iterator.lua")),
    ("luajoon/list.lua", include_str!("../runtime/luajoon/list.lua")),
    ("luajoon/mail.lua", include_str!("../runtime/luajoon/mail.lua")),
    ("luajoon/mail_message.lua", include_str!("../runtime/luajoon/mail_message.lua")),
    ("luajoon/process.lua", include_str!("../runtime/luajoon/process.lua")),
    ("luajoon/smtp.lua", include_str!("../runtime/luajoon/smtp.lua")),
    ("luajoon/limits.lua", include_str!("../runtime/luajoon/limits.lua")),
    ("luajoon/server.lua", include_str!("../runtime/luajoon/server.lua")),
    ("luajoon/lang.lua", include_str!("../runtime/luajoon/lang.lua")),
    ("luajoon/route.lua", include_str!("../runtime/luajoon/route.lua")),
    ("luajoon/native.lua", include_str!("../runtime/luajoon/native.lua")),
    ("luajoon/migrations.lua", include_str!("../runtime/luajoon/migrations.lua")),
    ("luajoon/postgres.lua", include_str!("../runtime/luajoon/postgres.lua")),
    ("luajoon/turns.lua", include_str!("../runtime/luajoon/turns.lua")),
    ("luajoon/redis.lua", include_str!("../runtime/luajoon/redis.lua")),
    ("luajoon/integer.lua", include_str!("../runtime/luajoon/integer.lua")),
    ("luajoon/rules.lua", include_str!("../runtime/luajoon/rules.lua")),
    ("luajoon/samples.lua", include_str!("../runtime/luajoon/samples.lua")),
    ("luajoon/schedule.lua", include_str!("../runtime/luajoon/schedule.lua")),
    ("luajoon/schema.lua", include_str!("../runtime/luajoon/schema.lua")),
    ("luajoon/scope.lua", include_str!("../runtime/luajoon/scope.lua")),
    ("luajoon/shared.lua", include_str!("../runtime/luajoon/shared.lua")),
    ("luajoon/socket.lua", include_str!("../runtime/luajoon/socket.lua")),
    ("luajoon/sqlite.lua", include_str!("../runtime/luajoon/sqlite.lua")),
    ("luajoon/sqlite_native.lua", include_str!("../runtime/luajoon/sqlite_native.lua")),
    ("luajoon/styles.lua", include_str!("../runtime/luajoon/styles.lua")),
    ("luajoon/std.lua", include_str!("../runtime/luajoon/std.lua")),
    ("luajoon/test_clock.lua", include_str!("../runtime/luajoon/test_clock.lua")),
    ("luajoon/time.lua", include_str!("../runtime/luajoon/time.lua")),
    ("luajoon/scheduler/blocking.lua", include_str!("../runtime/luajoon/scheduler/blocking.lua")),
    ("luajoon/worker.lua", include_str!("../runtime/luajoon/worker.lua")),
    ("luajoon/scheduler/server.lua", include_str!("../runtime/luajoon/scheduler/server.lua")),
    ("luajoon/scheduler/test.lua", include_str!("../runtime/luajoon/scheduler/test.lua")),
];

/// A compiled module and the path it belongs at, such as `db/users.lua`.
pub struct Output {
    pub path: String,
    /// The source file, which messages about bugs name.
    pub file: String,
    pub lua: String,
    /// Whether running it does something, because it is the program's first file
    /// and has a `main`.
    pub runs: bool,
    /// Whether it has tests, which run in place of a `main`.
    pub tests: bool,
    /// For a module of Rust functions, what makes them callable.
    pub(crate) rust: Option<Glue>,
}

/// Rendered messages, one per error.
pub type Errors = Vec<String>;

/// An error or a warning, both as people read it and as programs do.
pub struct Message {
    pub text: String,
    json: Json,
}

impl Message {
    /// `kind` is "error" or "warning".
    fn at(kind: &str, source: &Source, d: &Diag) -> Message {
        Message { text: source.render_as(kind, d), json: source.json(kind, d) }
    }

    /// An error that isn't about a place in a file.
    pub fn plain(msg: String) -> Message {
        let notes = Json::Arr(Vec::new());
        let json = object! { "severity" => "error", "message" => msg.as_str(), "notes" => notes };
        Message { text: format!("error: {msg}\n"), json }
    }
}

/// What `--json` prints: whether the program compiles, and every message.
pub fn json_report(ok: bool, messages: &[Message]) -> String {
    let all: Vec<Json> = messages.iter().map(|m| m.json.clone()).collect();
    object! { "ok" => ok, "problems" => all }.to_string()
}

/// A path with `/`, inside a directory. On Windows, all of it gets the kind of slash
/// that the directory is written with.
pub(crate) fn join(dir: &Path, path: &str) -> PathBuf {
    let full = dir.join(path);
    if !cfg!(windows) {
        return full;
    }
    let full = full.display().to_string();
    let native = dir.to_string_lossy().contains('\\');
    PathBuf::from(if native { full.replace('/', "\\") } else { full.replace('\\', "/") })
}

/// The file that `path` means in the source file `source`.
fn beside(source: &str, path: &str) -> PathBuf {
    join(Path::new(source).parent().unwrap_or(Path::new("")), path)
}

/// The endings of files that can be a module.
const MODULES: &[&str] = &[".joon", ".d.joon", ".openapi.json", ".openapi.yaml", ".openapi.yml"];

fn file_of(dir: &Path, name: &str, ext: &str) -> PathBuf {
    PathBuf::from(format!("{}{ext}", join(dir, &name.replace('.', "/")).display()))
}

/// A place in a file that isn't LuaJoon.
fn span_in(text: &str, at: Range<usize>) -> Span {
    let line = text[..at.start].matches('\n').count() as u32 + 1;
    Span { start: at.start as u32, end: at.end as u32, line }
}

struct Unit {
    name: String,
    source: Rc<Source>,
    ast: Module,
    notes: Notes,
    facts: Facts,
    /// Made from a description. Only what the program uses is written.
    generated: bool,
}

/// Reads a source file. Tests use one that reads from memory.
pub type Reader<'a> = &'a (dyn Fn(&Path) -> Option<String> + Sync);

/// The checker recurses into nested code, which can need more stack than a
/// thread has by default.
pub const STACK: usize = 256 * 1024 * 1024;

struct Loader<'a> {
    layout: Layout,
    read: Reader<'a>,
    world: World,
    modules: Modules,
    units: Vec<Unit>,
    /// Modules being loaded, outermost first, to notice cycles.
    loading: Vec<String>,
    /// Modules that failed, so each is reported once.
    failed: HashMap<String, ()>,
    /// The file that defines each module.
    sources: HashMap<String, Rc<Source>>,
    problems: Vec<(Rc<Source>, Diag)>,
    /// CSS files by path. `None` for one with errors.
    sheets: Vec<(PathBuf, Rc<Source>, Option<Rc<Sheet>>)>,
    /// Modules made from Rust files.
    rust: Vec<Output>,
    /// Functions in them that can't be called, with the file they are in and the reason
    /// until it was reported.
    left_out: HashMap<(String, String), (Rc<Source>, Option<Diag>)>,
    /// The files of the project's `tests/`. Only they can import others there.
    in_tests: HashSet<String>,
}

/// What an editor needs to know about one module.
pub(crate) struct Analysis {
    /// Errors in the module and in the ones it imports.
    pub problems: Vec<(Rc<Source>, Diag)>,
    /// The module itself, unless it or something it imports can't be read.
    pub module: Option<(Module, Facts)>,
    pub sources: HashMap<String, Rc<Source>>,
    pub world: World,
}

/// Check one module of a program for an editor. Needs a large stack.
pub(crate) fn analyze(layout: Layout, source: Source, read: Reader) -> Analysis {
    let name = &layout.module.clone();
    let mut l = Loader::new(layout, read);
    let source = Rc::new(source);
    l.starts_at(&source);
    if source.path.ends_with(".d.joon") {
        l.externs(source);
        return Analysis { problems: l.problems, module: None, sources: l.sources, world: l.world };
    }
    l.source_module(name, source.clone(), true);
    let unit = l.units.pop().filter(|u| u.name == *name);
    match &unit {
        Some(u) if l.problems.is_empty() => {
            if let Err(diags) = emit(&u.name, &u.ast, &u.notes, &source.text, Want::Entry) {
                l.report(&source, diags);
            }
        }
        Some(_) => {}
        // Say why nothing in this file was checked.
        None if !l.problems.iter().any(|(s, _)| Rc::ptr_eq(s, &source)) => {
            if let Ok(ast) = parse(&source.text, false) {
                if let Some(imp) = ast.imports.iter().find(|i| l.failed.contains_key(&i.from)) {
                    let msg = format!("`{}` has errors, so this file can't be checked", imp.from);
                    l.report(&source, vec![Diag::new(imp.from_span, msg)]);
                }
            }
        }
        None => {}
    }
    Analysis { problems: l.problems, module: unit.map(|u| (u.ast, u.facts)), sources: l.sources, world: l.world }
}

/// A whole program with what the checker found out about it, even if it has errors.
pub(crate) struct Survey {
    pub modules: Vec<Surveyed>,
    pub sources: HashMap<String, Rc<Source>>,
    pub world: World,
    pub problems: Vec<(Rc<Source>, Diag)>,
}

pub(crate) struct Surveyed {
    pub name: String,
    pub source: Rc<Source>,
    pub ast: Module,
    pub facts: Facts,
    /// Where `redirect` and `site:url` lead, and requests such as `post("/votes")` in attributes.
    pub asks: Vec<Ask>,
    pub generated: bool,
}

/// Check the program that starts with a file. Needs a large stack.
pub(crate) fn survey(layout: Layout, source: Source, read: Reader, probe: Option<Probe>) -> Survey {
    let name = &layout.module.clone();
    let mut l = Loader::new(layout, read);
    l.starts_at(&source);
    l.world.probe = probe.map(|p| {
        // Nothing in a program can have this name.
        let made_up = Decl { name: "?".into(), ..Decl::default() };
        let all = if p.effect == Effect::Error { &mut l.world.errors } else { &mut l.world.services };
        all.push(made_up);
        Probe { id: all.len() as u32 - 1, ..p }
    });
    l.source_module(name, Rc::new(source), true);
    let modules = l.units.into_iter().map(|u| Surveyed {
        name: u.name,
        source: u.source,
        ast: u.ast,
        facts: u.facts,
        asks: u.notes.datastar.asks,
        generated: u.generated,
    });
    Survey { modules: modules.collect(), sources: l.sources, world: l.world, problems: l.problems }
}

/// Check the program that starts at `entry` and compile it to Lua.
pub fn compile(entry: &Path, read: Reader) -> Result<Vec<Output>, Errors> {
    compile_warning(entry, read).map(|(out, _)| out)
}

/// Like [`compile`], and also gives warnings.
pub fn compile_warning(entry: &Path, read: Reader) -> Result<(Vec<Output>, Errors), Errors> {
    let texts = |all: Vec<Message>| all.into_iter().map(|m| m.text).collect::<Errors>();
    compile_messages(entry, read).map(|(out, warnings)| (out, texts(warnings))).map_err(texts)
}

/// Like [`compile_warning`], with messages that can also be written as JSON.
pub fn compile_messages(entry: &Path, read: Reader) -> Result<(Vec<Output>, Vec<Message>), Vec<Message>> {
    on_stack(|| compile_here(entry, read))
}

/// What imports `openapi` of `luajoon.server` answers with it; see runtime/luajoon/server.lua.
const DESCRIPTION: &str = "luajoon/description.lua";

/// The program's API as OpenAPI, and what is worth knowing about it. Compiles the program first.
pub fn openapi(entry: &Path, read: Reader) -> Result<(String, Vec<Message>), Vec<Message>> {
    on_stack(|| {
        let l = load(entry, read)?;
        let (d, title) = l.described()?;
        let mut messages = l.doubts(&d);
        if d.pages > 0 {
            let lines = if d.pages == 1 { "a line".to_string() } else { format!("{} lines", d.pages) };
            let text = format!("note: left out {lines} of a `route` for pages, which answer with HTML or the like\n");
            messages.push(Message { text, json: Json::Null });
        }
        if d.pages == 0 && matches!(&d.rest[0].1, Json::Obj(all) if all.is_empty()) {
            let text = "note: no request gets to a `route` in this program, and only those are described\n".to_string();
            messages.push(Message { text, json: Json::Null });
        }
        let about = |name: &str| d.about.get(name).map(String::as_str);
        let mut info = vec![("title".to_string(), Json::from(about("title").unwrap_or(&title)))];
        info.push(("version".into(), about("version").unwrap_or(FIRST_VERSION).into()));
        info.extend(about("description").map(|text| ("description".to_string(), text.into())));
        let mut all = vec![("openapi".to_string(), describe::VERSION.into()), ("info".into(), Json::Obj(info))];
        all.extend(about("url").map(|url| ("servers".into(), vec![object! { "url" => url }].into())));
        all.extend(d.rest);
        Ok((Json::Obj(all).pretty() + "\n", messages))
    })
}

/// The version of an API that doesn't say it.
const FIRST_VERSION: &str = "1.0.0";

/// Run `body` with the stack that the checker needs.
fn on_stack<T: Send>(body: impl FnOnce() -> Result<T, Vec<Message>> + Send) -> Result<T, Vec<Message>> {
    std::thread::scope(|s| {
        let worker = std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, body);
        match worker.map(|w| w.join()) {
            Ok(Ok(result)) => result,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(e) => Err(vec![Message::plain(format!("can't start a thread: {e}"))]),
        }
    })
}

/// Load and check a program.
fn load<'a>(entry: &Path, read: Reader<'a>) -> Result<Loader<'a>, Vec<Message>> {
    let name = entry.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".joon"));
    if !name.is_some_and(|n| !n.contains('.')) {
        return Err(vec![Message::plain(format!("`{}` isn't a .joon source file", entry.display()))]);
    }
    let layout = Layout::of(entry);
    let name = &layout.module.clone();
    let mut l = Loader::new(layout, read);
    let Some(text) = (l.read)(entry) else {
        return Err(vec![Message::plain(format!("can't read `{}`", entry.display()))]);
    };
    let source = Source { path: entry.display().to_string(), text };
    l.starts_at(&source);
    l.source_module(name, Rc::new(source), true);
    if !l.problems.is_empty() {
        return Err(l.rendered());
    }
    l.check_pages();
    l.check_cookies();
    l.check_prefetched();
    if !l.problems.is_empty() {
        return Err(l.rendered());
    }
    Ok(l)
}

fn compile_here(entry: &Path, read: Reader) -> Result<(Vec<Output>, Vec<Message>), Vec<Message>> {
    let mut l = load(entry, read)?;
    let name = l.units.last().map(|u| u.name.clone()).unwrap_or_default();
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    let answers_it =
        |u: &Unit| u.ast.imports.iter().any(|i| i.from == "luajoon.server" && i.names.iter().any(|n| n.s == "openapi"));
    if l.units.iter().any(answers_it) {
        let (d, title) = l.described()?;
        warnings = l.doubts(&d);
        let rest: Vec<String> = d.rest.iter().map(|(k, v)| format!("{}:{v}", Json::from(k.as_str()))).collect();
        let lua = format!(
            "return {{ openapi = {}, title = {}, version = {}, rest = {} }}\n",
            lua_string(describe::VERSION),
            lua_string(&title),
            lua_string(FIRST_VERSION),
            lua_string(&rest.join(","))
        );
        out.push(Output {
            path: DESCRIPTION.into(),
            file: DESCRIPTION.into(),
            lua,
            runs: false,
            tests: false,
            rust: None,
        });
    }
    warnings.extend(l.asked_in_loops());
    warnings.extend(l.never_prefetched());
    prune(&mut l.units);
    let mut sandbox = Sandbox::new(l.layout.clone(), l.read);
    for u in &mut l.units {
        let want = if u.name == name { Want::Entry } else { Want::Module };
        let runs = u.name == name && (u.notes.has_main || u.notes.has_tests);
        match run_early(&mut sandbox, u).and_then(|()| emit(&u.name, &u.ast, &u.notes, &u.source.text, want)) {
            Ok(lua) => {
                sandbox.add(&u.name, &lua);
                out.push(Output {
                    path: format!("{}.lua", u.name.replace('.', "/")),
                    file: u.source.path.clone(),
                    lua,
                    runs,
                    tests: runs && u.notes.has_tests,
                    rust: None,
                });
            }
            // What imports this module may need it to run.
            Err(diags) => {
                l.problems.extend(diags.into_iter().map(|d| (u.source.clone(), d)));
                break;
            }
        }
    }
    if l.problems.is_empty() {
        out.append(&mut l.rust);
        warnings.extend(l.unused_classes());
        Ok((out, warnings))
    } else {
        Err(l.rendered())
    }
}

/// Run what a module does while compiling: check what its records derive with the
/// program's own functions, and work out its constants.
fn run_early(sandbox: &mut Sandbox, u: &mut Unit) -> Result<(), Vec<Diag>> {
    let text = &u.source.text;
    let show = |d: Diag, p: &Problem| p.notes.iter().fold(d, |d, n| d.note(n));
    if !u.notes.with.is_empty() {
        let lua = emit(&u.name, &u.ast, &u.notes, text, Want::Derives)?;
        let mut found = Vec::new();
        for p in sandbox.derives(&u.name, &lua) {
            let decl = u.ast.types.iter().find(|d| format!("{}/{}", u.name, d.name.s) == p.record);
            let place = decl.map(|d| match &d.kind {
                TypeDeclKind::Record(fields) => {
                    let field = fields.iter().map(|(n, _)| n).find(|n| Some(&n.s) == p.field.as_ref());
                    let derives = d.derives.iter().find(|n| Some(&n.s) == p.derive.as_ref());
                    field.or(derives).unwrap_or(&d.name).span
                }
                _ => d.name.span,
            });
            found.push(show(Diag::new(place.unwrap_or_default(), &p.msg), &p));
        }
        for d in &u.ast.types {
            let own = d.derives.iter().any(|n| u.notes.with.iter().any(|(r, f, _)| *r == d.name.s && *f == n.s));
            if !own {
                continue;
            }
            for (field, options) in &d.options {
                for (option, _) in options {
                    if !is_rule(&option.s) && !sandbox.used(&format!("{}/{}", u.name, d.name.s), &field.s, &option.s) {
                        let msg = format!("nothing that `{}` derives looks at the option `{}`", d.name.s, option.s);
                        found.push(Diag::new(option.span, msg));
                    }
                }
            }
        }
        if !found.is_empty() {
            return Err(found);
        }
    }
    let rt = runtime_name(text);
    for i in 0..u.notes.consts.len() {
        let c = &u.notes.consts[i];
        let item = c.item;
        let lua = emit(&u.name, &u.ast, &u.notes, text, Want::Const(c))?;
        let StatKind::Local(names, _) = &u.ast.stats[item].stat.kind else { continue };
        let name = &names[0].0;
        match sandbox.value(&u.name, &lua, &rt) {
            Ok(value) => drop(u.notes.values.insert(item, value)),
            Err(p) => {
                let msg = format!("`{}` can't be worked out: {}", name.s, p.msg);
                return Err(vec![show(Diag::new(name.span, msg), &p)]);
            }
        }
    }
    Ok(())
}

/// Leave out what nothing uses of modules made from descriptions. A large API has
/// more functions than Lua allows locals.
fn prune(units: &mut [Unit]) {
    for i in 0..units.len() {
        if !units[i].generated {
            continue;
        }
        let imports = units.iter().flat_map(|u| &u.ast.imports).filter(|imp| imp.from == units[i].name);
        let mut open: Vec<String> = imports.flat_map(|imp| imp.names.iter().map(|n| n.s.clone())).collect();
        let mut used: HashSet<String> = HashSet::new();
        let Unit { ast, notes, .. } = &mut units[i];
        while let Some(name) = open.pop() {
            if !used.insert(name.clone()) {
                continue;
            }
            for top in &ast.stats {
                if matches!(&top.stat.kind, StatKind::Fn(f) if f.name.as_ref().is_some_and(|n| n.s == name)) {
                    open.extend(Scan::stat(&top.stat).names);
                }
            }
            for (_, _, fields) in notes.made.iter().filter(|(n, ..)| *n == name) {
                // Other records are the only names in it that matter here.
                let toks = lex(fields).unwrap_or_default();
                open.extend(toks.into_iter().filter_map(|t| if let Tok::Name(n) = t.tok { Some(n) } else { None }));
            }
        }
        ast.stats.retain(|t| match &t.stat.kind {
            StatKind::Fn(f) => f.name.as_ref().is_some_and(|n| used.contains(&n.s)),
            _ => true,
        });
        notes.made.retain(|(n, ..)| used.contains(n));
        notes.value_imports.retain(|n| used.contains(n));
    }
}

/// The LuaJoon that importing an OpenAPI description gives.
pub fn describe(path: &Path, read: Reader) -> Result<String, String> {
    let name = path.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".openapi.json"));
    let Some(name) = name else { return Err(format!("`{}` must end in `.openapi.json`", path.display())) };
    let Some(text) = read(path) else { return Err(format!("can't read `{}`", path.display())) };
    generate(&text, name)
}

/// The LuaJoon that importing a Rust file gives, such as `native.pdf`.
pub fn describe_rust(root: &Path, name: &str, read: Reader) -> Result<String, Vec<Message>> {
    let mut l = Loader::new(Layout::at(root, Path::new("")), read);
    if let Err(Some(d)) = l.rust(name, Span::default()) {
        let notes = d.notes.iter().map(|(_, n)| format!("; {n}")).collect::<String>();
        return Err(vec![Message::plain(d.msg + &notes)]);
    }
    if !l.problems.is_empty() {
        return Err(l.rendered());
    }
    let mut text = l.sources[name].text.clone();
    let mut left_out: Vec<_> = l.left_out.into_iter().filter_map(|((_, f), (_, d))| Some((f, d?.msg))).collect();
    left_out.sort();
    for (function, why) in left_out {
        text += &format!("-- Not `{function}`: {why}.\n");
    }
    Ok(text)
}

/// What is wrong in a file with SQL.
pub(crate) fn sql_problem(text: &str, p: crate::sql::Problem) -> Diag {
    let mut d = Diag::new(span_in(text, p.at.start..p.at.end), p.msg);
    d.notes.extend(p.note.map(|n| (None, n)));
    d
}

impl<'a> Loader<'a> {
    /// Starts with the modules that every program can use.
    fn new(layout: Layout, read: Reader<'a>) -> Loader<'a> {
        let mut l = Loader {
            layout,
            read,
            world: World::default(),
            modules: Modules::new(),
            units: Vec::new(),
            loading: Vec::new(),
            failed: HashMap::new(),
            sources: HashMap::new(),
            problems: Vec::new(),
            sheets: Vec::new(),
            rust: Vec::new(),
            left_out: HashMap::new(),
            in_tests: HashSet::new(),
        };
        for (file, text) in [
            ("lua.d.joon", LUA_LIB),
            ("lists.d.joon", LISTS_LIB),
            ("html.d.joon", HTML_LIB),
            ("json.d.joon", JSON_LIB),
            ("time.d.joon", TIME_LIB),
            ("luajoon.d.joon", STD_LIB),
            ("observe.d.joon", OBSERVE_LIB),
            ("clients.d.joon", CLIENTS_LIB),
            ("schedule.d.joon", SCHEDULE_LIB),
            ("testing.d.joon", TESTING_LIB),
            ("test_clock.d.joon", TEST_CLOCK_LIB),
            ("jobs.d.joon", JOBS_LIB),
            ("postgres_jobs.d.joon", POSTGRES_JOBS_LIB),
            ("pubsub.d.joon", PUBSUB_LIB),
            ("mail.d.joon", MAIL_LIB),
            ("files.d.joon", FILES_LIB),
            ("process.d.joon", PROCESS_LIB),
            ("channels.d.joon", CHANNELS_LIB),
            ("bench.d.joon", BENCH_LIB),
            ("samples.d.joon", SAMPLES_LIB),
            ("datastar.d.joon", DATASTAR_LIB),
        ] {
            l.externs(Rc::new(Source { path: file.into(), text: text.into() }));
        }
        l
    }

    /// Note the program's first file.
    fn starts_at(&mut self, source: &Source) {
        if self.layout.tests.is_some() {
            self.in_tests.insert(source.path.clone());
        }
    }

    /// Describe the program's API. Also gives what to call it.
    fn described(&self) -> Result<(Description, String), Vec<Message>> {
        let units = self.units.iter();
        let parts: Vec<Part> =
            units.map(|u| Part { name: &u.name, source: &u.source, ast: &u.ast, facts: &u.facts }).collect();
        let found = describe::describe(&parts, &self.world, &mut Sandbox::new(self.layout.clone(), self.read));
        let d = found.map_err(|e| vec![Message::plain(format!("can't describe the program: {e}"))])?;
        Ok((d, self.layout.name().unwrap_or("API".into())))
    }

    /// What a description can't say, as warnings.
    fn doubts(&self, d: &Description) -> Vec<Message> {
        d.doubts.iter().map(|(at, d)| Message::at("warning", &self.units[*at].source, d)).collect()
    }

    fn rendered(&self) -> Vec<Message> {
        self.problems.iter().map(|(source, d)| Message::at("error", source, d)).collect()
    }

    fn report(&mut self, source: &Rc<Source>, mut diags: Vec<Diag>) {
        diags.sort_by_key(|d| d.span);
        self.problems.extend(diags.into_iter().map(|d| (source.clone(), d)));
    }

    fn source_module(&mut self, name: &str, source: Rc<Source>, entry: bool) {
        let parsed = parse_all(&source.text, false);
        self.report(&source, parsed.problems);
        if !parsed.complete {
            self.failed.insert(name.to_string(), ());
            return;
        }
        let mut ast = parsed.module;
        self.loading.push(name.to_string());
        let ok = self.imports(&source, &ast);
        self.loading.pop();
        if !ok {
            self.failed.insert(name.to_string(), ());
            return;
        }
        self.schemas(&source, &mut ast);
        self.stylesheets(&source, &mut ast);
        let checked = check_module(&mut self.world, &self.modules, name, &ast, entry);
        self.report(&source, checked.diags);
        self.modules.insert(name.to_string(), checked.info);
        self.sources.insert(name.to_string(), source.clone());
        self.units.push(Unit {
            name: name.to_string(),
            source,
            ast,
            notes: checked.notes,
            facts: checked.facts,
            generated: false,
        });
    }

    /// Read the schema files and migrations that a module's databases name.
    fn schemas(&mut self, source: &Rc<Source>, ast: &mut Module) {
        for d in &mut ast.types {
            let TypeDeclKind::Database(db) = &mut d.kind else { continue };
            let path = self.for_database(&source.path, &db.path);
            if path.is_dir() {
                // There is no text to read, but `luajoon dev` then watches it, even while it is empty.
                let _ = (self.read)(&path);
                db.schema = self.migrations(source, db.path_span, &path, db.dialect);
                continue;
            }
            if db.dialect == Dialect::Postgres {
                let msg = format!("`{}` isn't a directory with migrations", path.display());
                let d = Diag::new(db.path_span, msg)
                    .note("make a file such as `migrations/1_users.sql`, or run `luajoon migrate add users`")
                    .note(self.path_starts());
                self.report(source, vec![d]);
                continue;
            }
            let Some(text) = (self.read)(&path) else {
                let msg = format!("can't read `{}`", path.display());
                self.report(source, vec![Diag::new(db.path_span, msg).note(self.path_starts())]);
                continue;
            };
            let file = path.display().to_string();
            match read_schema(&text, db.dialect) {
                Ok(schema) => db.schema = Some(Rc::new(Schema { files: vec![file], ..schema })),
                Err(p) => self.wrong_sql(file, text, p),
            }
        }
    }

    /// The schema or the directory of migrations that a module names: next to it, or else in the
    /// project's directory, where `luajoon migrate` makes them.
    fn for_database(&self, source: &str, path: &str) -> PathBuf {
        let near = beside(source, path);
        let far = join(&self.layout.project, path);
        if self.layout.is_project() && !near.exists() {
            far
        } else {
            near
        }
    }

    fn path_starts(&self) -> &'static str {
        match self.layout.is_project() {
            true => "the path starts at this file's directory, or at the one with `src/`",
            false => "the path starts at this file's directory",
        }
    }

    fn wrong_sql(&mut self, path: String, text: String, p: crate::sql::Problem) {
        let d = sql_problem(&text, p);
        self.report(&Rc::new(Source { path, text }), vec![d]);
    }

    /// Read a directory of migrations. `None` if something in it is wrong.
    fn migrations(&mut self, source: &Rc<Source>, at: Span, dir: &Path, dialect: Dialect) -> Option<Rc<Schema>> {
        let all = match migrations::load(dir, self.read) {
            Ok(all) if all.is_empty() => {
                let msg = format!("there are no migrations in `{}`", dir.display());
                let d = Diag::new(at, msg)
                    .note("they have names such as `1_users.sql`; `luajoon migrate add users` makes one");
                self.report(source, vec![d]);
                return None;
            }
            Ok(all) => all,
            Err((path, msg)) => {
                self.report(source, vec![Diag::new(at, format!("`{path}`: {msg}"))]);
                return None;
            }
        };
        match read_migrations(&all, dialect) {
            (schema, None) => Some(Rc::new(schema)),
            (_, Some((file, p))) => {
                self.wrong_sql(all[file].path.clone(), all[file].sql.clone(), p);
                None
            }
        }
    }

    /// Read the CSS files that a module names.
    fn stylesheets(&mut self, source: &Rc<Source>, ast: &mut Module) {
        for d in &mut ast.types {
            let TypeDeclKind::Styles(styles) = &mut d.kind else { continue };
            let path = beside(&source.path, &styles.path);
            if let Some((_, _, sheet)) = self.sheets.iter().find(|(p, ..)| *p == path) {
                styles.sheet = sheet.clone();
                continue;
            }
            let Some(text) = (self.read)(&path) else {
                let msg = format!("can't read `{}`", path.display());
                let d = Diag::new(styles.path_span, msg).note("the path starts at this file's directory");
                self.report(source, vec![d]);
                continue;
            };
            // Two directories can each have a `card.css`.
            let stem = prefix(path.file_stem().and_then(|s| s.to_str()).unwrap_or_default());
            let taken = |p: &str| self.sheets.iter().any(|(.., s)| s.as_ref().is_some_and(|s| s.prefix == p));
            let mut unique = stem.clone();
            let mut n = 1;
            while taken(&unique) {
                n += 1;
                unique = format!("{stem}-{n}");
            }
            let file = Rc::new(Source { path: path.display().to_string(), text });
            match read_css(&file.path, &unique, &file.text) {
                Ok(sheet) => styles.sheet = Some(Rc::new(sheet)),
                Err(p) => {
                    let mut d = Diag::new(span_in(&file.text, p.at), p.msg);
                    d.notes.extend(p.note.map(|n| (None, n.to_string())));
                    self.report(&file, vec![d]);
                }
            }
            self.sheets.push((path, file, styles.sheet.clone()));
        }
    }

    /// All pages of a site share their cookies, so one name can't stand for two things.
    fn check_cookies(&mut self) {
        let mut known: HashMap<String, String> = HashMap::new();
        let mut twice = Vec::new();
        for u in &self.units {
            for name in u.ast.stats.iter().filter_map(|top| Some(&top.cookie()?.name)) {
                let Some(other) = known.get(&name.s).filter(|other| **other != u.name) else {
                    known.insert(name.s.clone(), u.name.clone());
                    continue;
                };
                let msg = format!("`{other}` has a cookie `{}` too, and a site has only one of each name", name.s);
                let how =
                    format!("import it, as in `import {{ {} }} from \"{other}\"`, or choose another name", name.s);
                twice.push((u.source.clone(), Diag::new(name.span, msg).note(how)));
            }
        }
        for (source, d) in twice {
            self.report(&source, vec![d]);
        }
    }

    /// Compare what the pages ask for with the routes and signals of the program.
    fn check_pages(&mut self) {
        let mut all = Program::default();
        for u in &self.units {
            all.routes(u.notes.routes.values());
            all.signals(&u.ast.datastar, &u.notes.datastar);
        }
        let twice: Vec<_> =
            self.units.iter().map(|u| (u.source.clone(), all.declare(&u.name, &u.notes.datastar))).collect();
        for (source, diags) in twice {
            self.report(&source, diags);
        }
        let check = |u: &Unit| (u.source.clone(), all.check(&u.ast.datastar, &u.notes.datastar));
        let found: Vec<_> = self.units.iter().map(check).collect();
        for (source, diags) in found {
            self.report(&source, diags);
        }
    }

    /// Lines with `prefetch` that change something.
    fn check_prefetched(&mut self) {
        // Mostly there are none, and then there is no need to look.
        if !self.units.iter().any(|u| u.facts.routes.iter().any(|r| r.prefetch.is_some())) {
            return;
        }
        for (at, d) in prefetch::refused(&self.looked(), &self.world) {
            let source = self.units[at].source.clone();
            self.report(&source, vec![d]);
        }
    }

    /// A program that says what browsers may load early, but not on which pages.
    fn never_prefetched(&self) -> Option<Message> {
        let says = |u: &Unit| {
            u.ast.imports.iter().any(|i| i.from == "luajoon.web" && i.names.iter().any(|n| n.s == "prefetchLinks"))
        };
        if self.units.iter().any(says) {
            return None;
        }
        let mut words =
            self.units.iter().flat_map(|u| u.facts.routes.iter().filter_map(move |r| Some((u, r.prefetch?))));
        let (u, word) = words.next()?;
        let d = Diag::new(word, "no page tells browsers about `prefetch`, so it does nothing");
        let how = "write `{prefetchLinks()}` in the `<head>` of the pages with the links, with `import { prefetchLinks } from \"luajoon.web\"`";
        Some(Message::at("warning", &u.source, &d.note(how)))
    }

    /// Questions to a database that a loop asks one by one.
    fn asked_in_loops(&self) -> Vec<Message> {
        let found = loops::questions(self.looked());
        found.iter().map(|(at, d)| Message::at("warning", &self.units[*at].source, d)).collect()
    }

    /// What uses what in the whole program.
    fn looked(&self) -> loops::Found {
        let units = self.units.iter();
        let parts: Vec<loops::Part> = units
            .map(|u| loops::Part {
                name: &u.name,
                source: &u.source,
                ast: &u.ast,
                facts: &u.facts,
                lists: &u.notes.lists,
            })
            .collect();
        loops::look(&parts, &self.world)
    }

    /// Classes that no code names.
    fn unused_classes(&self) -> Vec<Message> {
        let used: HashSet<&String> = self.units.iter().flat_map(|u| u.notes.classes.values()).collect();
        let mut out = Vec::new();
        for (_, source, sheet) in &self.sheets {
            let mut unused: Vec<_> =
                sheet.iter().flat_map(|s| s.classes.values()).filter(|c| !used.contains(&c.name)).collect();
            unused.sort_by_key(|c| c.at.start);
            for c in unused {
                let msg = format!("nothing uses the class `{}`", c.written);
                out.push(Message::at("warning", source, &Diag::new(span_in(&source.text, c.at.clone()), msg)));
            }
        }
        out
    }

    /// Read a declaration file and add the modules it describes.
    fn externs(&mut self, source: Rc<Source>) -> bool {
        let parsed = parse_all(&source.text, true);
        let good = parsed.problems.is_empty();
        self.report(&source, parsed.problems);
        if !good {
            return false;
        }
        let ast = parsed.module;
        if !self.imports(&source, &ast) {
            return false;
        }
        let (infos, diags) = check_externs(&mut self.world, &self.modules, &ast);
        let ok = diags.is_empty();
        self.report(&source, diags);
        self.sources.extend(infos.iter().map(|(name, _)| (name.clone(), source.clone())));
        self.modules.extend(infos);
        ok
    }

    /// Load what a file imports. False if any of it couldn't be loaded.
    fn imports(&mut self, source: &Rc<Source>, ast: &Module) -> bool {
        let mut ok = true;
        for imp in &ast.imports {
            if let Some(d) = self.twice(source, imp) {
                self.report(source, vec![d]);
                ok = false;
                continue;
            }
            if self.modules.contains_key(&imp.from) {
                ok &= self.callable(&imp.from, &imp.names);
                continue;
            }
            if self.failed.contains_key(&imp.from) {
                ok = false;
                continue;
            }
            if let Err(msg) = self.load(&imp.from, imp.from_span, self.in_tests.contains(&source.path)) {
                self.failed.insert(imp.from.clone(), ());
                self.problems.extend(msg.map(|d| (source.clone(), d)));
                ok = false;
            }
            ok &= self.callable(&imp.from, &imp.names);
        }
        ok
    }

    /// Whether everything that is imported from a Rust file can be called. Others can use the rest
    /// of the file, so that is no problem until someone wants it.
    fn callable(&mut self, module: &str, names: &[Name]) -> bool {
        let mut ok = true;
        for name in names {
            let Some((source, why)) = self.left_out.get_mut(&(module.to_string(), name.s.clone())) else { continue };
            ok = false;
            let source = source.clone();
            self.problems.extend(why.take().map(|d| (source, d)));
        }
        ok
    }

    /// Load a Rust file of the crate `native` as a module.
    fn rust(&mut self, name: &str, span: Span) -> Result<(), Option<Diag>> {
        let dir = join(&self.layout.project, native::CRATE);
        let manifest = dir.join("Cargo.toml");
        if (self.read)(&manifest).is_none() {
            let d = Diag::new(span, format!("`{name}` would be Rust code, but there is no `{}`", manifest.display()));
            let place = if self.layout.is_project() { "`src/`" } else { "the program's first file" };
            return Err(Some(d.note(format!("`cargo init --lib native`, next to {place}, makes one"))));
        }
        let mut path = join(&dir, "src/lib.rs");
        let missing = |p: &Path| Diag::new(span, format!("can't read `{}`", p.display()));
        let mut text = (self.read)(&path).ok_or_else(|| Some(missing(&path)))?;
        let mut inside = "src".to_string();
        for part in name.split('.').skip(1) {
            let above = path;
            inside = format!("{inside}/{part}");
            path = join(&dir, &format!("{inside}.rs"));
            let folder = join(&dir, &format!("{inside}/mod.rs"));
            let parent = text;
            text = match (self.read)(&path) {
                Some(text) => text,
                None => {
                    let text = (self.read)(&folder).ok_or_else(|| Some(missing(&path)))?;
                    path = folder;
                    text
                }
            };
            native::opens(&parent, part).map_err(|line| {
                let d = Diag::new(span, format!("nothing outside of the crate can use `{}`", path.display()));
                Some(d.note(format!("write `{line}` in `{}`", above.display())))
            })?;
        }
        let shown = path.display().to_string();
        let source = Rc::new(Source { path: shown.clone(), text });
        let found = match native::read(&source.text, name) {
            Ok(found) => found,
            Err(d) => {
                self.report(&source, vec![d]);
                return Err(None);
            }
        };
        for (function, why) in found.left_out {
            self.left_out.insert((name.to_string(), function), (source.clone(), Some(why)));
        }
        if !self.externs(Rc::new(Source { path: format!("{shown} (as LuaJoon)"), text: found.declaration })) {
            return Err(None);
        }
        let path = format!("{}.lua", name.replace('.', "/"));
        self.rust.push(Output { path, file: shown, lua: found.lua, runs: false, tests: false, rust: Some(found.glue) });
        Ok(())
    }

    /// Load a module by name. `Err(None)` means its own errors were reported.
    fn load(&mut self, name: &str, span: Span, from_tests: bool) -> Result<(), Option<Diag>> {
        if let Some(at) = self.loading.iter().position(|m| m == name) {
            let mut path: Vec<&str> = self.loading[at..].iter().map(String::as_str).collect();
            path.push(name);
            let d = Diag::new(span, format!("modules import each other: {}", path.join(" -> ")));
            return Err(Some(d.note("move what they share into a third module")));
        }
        let valid =
            name.split('.').all(|p| !p.is_empty() && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-'));
        if !valid {
            let d = Diag::new(span, format!("`{name}` isn't a module name; write it as in Lua, such as `db.users`"));
            return Err(Some(d));
        }
        if name.starts_with("luajoon.") || name == "luajoon" {
            let d = Diag::new(span, format!("the runtime has no module `{name}` for LuaJoon programs"));
            return Err(Some(d.note("`luajoon doc` lists the modules there are")));
        }
        let src = self.layout.modules.clone();
        let tests = self.layout.tests.clone().filter(|dir| from_tests && self.has(dir, name));
        let in_tests = tests.is_some();
        let base = tests.unwrap_or(src);
        let file = |ext: &str| file_of(&base, name, ext);
        let (joon, decl) = (file(".joon"), file(".d.joon"));
        if in_tests {
            self.in_tests.extend([&joon, &decl].map(|path| path.display().to_string()));
        }
        if let Some(text) = (self.read)(&joon) {
            self.source_module(name, Rc::new(Source { path: joon.display().to_string(), text }), false);
            return if self.modules.contains_key(name) { Ok(()) } else { Err(None) };
        }
        if let Some(text) = (self.read)(&decl) {
            let path = decl.display().to_string();
            self.loading.push(name.to_string());
            let ok = self.externs(Rc::new(Source { path: path.clone(), text }));
            self.loading.pop();
            return match self.modules.contains_key(name) {
                true => Ok(()),
                false if !ok => Err(None),
                false => Err(Some(Diag::new(span, format!("`{path}` doesn't declare `extern module \"{name}\"`")))),
            };
        }
        let description = file(".openapi.json");
        if let Some(text) = (self.read)(&description) {
            let path = description.display().to_string();
            return match generate(&text, name) {
                Ok(text) => {
                    self.source_module(name, Rc::new(Source { path: format!("{path} (as LuaJoon)"), text }), false);
                    self.units.last_mut().filter(|u| u.name == name).ok_or(None)?.generated = true;
                    Ok(())
                }
                Err(msg) => Err(Some(Diag::new(span, format!("`{path}` can't be used: {msg}")))),
            };
        }
        if [".openapi.yaml", ".openapi.yml"].iter().any(|e| (self.read)(&file(e)).is_some()) {
            let d = Diag::new(span, format!("the description of `{name}` must be in JSON, not YAML"));
            return Err(Some(d.note("most converters can do that, such as `yq -o json`")));
        }
        if name.split('.').next() == Some(native::CRATE) {
            return self.rust(name, span);
        }
        let d = Diag::new(span, format!("module `{name}` can't be found"));
        if name == "coroutine" {
            return Err(Some(d.note(COROUTINES)));
        }
        let mut d = d.note(format!("looked for `{}` and `{}`", joon.display(), decl.display()));
        if let Some(tests) = self.layout.tests.as_ref().filter(|_| from_tests) {
            d = d.note(format!("and in `{}`", tests.display()));
        } else if self.layout.lacks_main() {
            d = d.note("tests find what is in `src/` once there is a `src/main.joon`");
        }
        Err(Some(d))
    }

    /// Whether a directory has a module.
    fn has(&self, dir: &Path, name: &str) -> bool {
        MODULES.iter().any(|ext| (self.read)(&file_of(dir, name, ext)).is_some())
    }

    /// A test can't tell which of two modules it gets.
    fn twice(&self, source: &Source, imp: &Import) -> Option<Diag> {
        let tests = self.layout.tests.as_ref().filter(|_| self.in_tests.contains(&source.path))?;
        let src = &self.layout.modules;
        if !(self.has(tests, &imp.from) && self.has(src, &imp.from)) {
            return None;
        }
        let msg = format!("both `{}` and `{}` have a module `{}`", src.display(), tests.display(), imp.from);
        Some(Diag::new(imp.from_span, msg).note("give the one for the tests another name"))
    }
}
