//! Finding, checking and compiling a program's modules.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::ast::Module;
use crate::check::{check_externs, check_module, Modules, Notes};
use crate::diag::{Diag, Source, Span};
use crate::emit::emit;
use crate::parser::parse;
use crate::types::World;

const LUA_LIB: &str = include_str!("../lib/lua.d.joon");
const STD_LIB: &str = include_str!("../lib/luajoon.d.joon");

/// The runtime, copied next to compiled programs.
pub const RUNTIME: &[(&str, &str)] = &[
    ("luajoon/base.lua", include_str!("../runtime/luajoon/base.lua")),
    ("luajoon/cause.lua", include_str!("../runtime/luajoon/cause.lua")),
    ("luajoon/effect.lua", include_str!("../runtime/luajoon/effect.lua")),
    ("luajoon/exit.lua", include_str!("../runtime/luajoon/exit.lua")),
    ("luajoon/fiber.lua", include_str!("../runtime/luajoon/fiber.lua")),
    ("luajoon/fiber_ref.lua", include_str!("../runtime/luajoon/fiber_ref.lua")),
    ("luajoon/fs.lua", include_str!("../runtime/luajoon/fs.lua")),
    ("luajoon/layer.lua", include_str!("../runtime/luajoon/layer.lua")),
    ("luajoon/scheduler/luv.lua", include_str!("../runtime/luajoon/scheduler/luv.lua")),
    ("luajoon/init.lua", include_str!("../runtime/luajoon/init.lua")),
    ("luajoon/lang.lua", include_str!("../runtime/luajoon/lang.lua")),
    ("luajoon/scope.lua", include_str!("../runtime/luajoon/scope.lua")),
    ("luajoon/std.lua", include_str!("../runtime/luajoon/std.lua")),
    ("luajoon/scheduler/blocking.lua", include_str!("../runtime/luajoon/scheduler/blocking.lua")),
    ("luajoon/scheduler/test.lua", include_str!("../runtime/luajoon/scheduler/test.lua")),
];

/// A compiled module and the path it belongs at, such as `db/users.lua`.
pub struct Output {
    pub path: String,
    pub lua: String,
}

/// Rendered messages, one per error.
pub type Errors = Vec<String>;

struct Unit {
    name: String,
    source: Source,
    ast: Module,
    notes: Notes,
}

/// Reads a source file. Tests use one that reads from memory.
pub type Reader<'a> = &'a (dyn Fn(&Path) -> Option<String> + Sync);

/// The checker recurses into nested code, which can need more stack than a
/// thread has by default.
const STACK: usize = 256 * 1024 * 1024;

struct Loader<'a> {
    root: PathBuf,
    read: Reader<'a>,
    world: World,
    modules: Modules,
    units: Vec<Unit>,
    /// Modules being loaded, outermost first, to notice cycles.
    loading: Vec<String>,
    /// Modules that failed, so each is reported once.
    failed: HashMap<String, ()>,
    errors: Errors,
}

/// Check the program that starts at `entry` and compile it to Lua.
pub fn compile(entry: &Path, read: Reader) -> Result<Vec<Output>, Errors> {
    std::thread::scope(|s| {
        let worker = std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, || compile_here(entry, read));
        match worker.map(|w| w.join()) {
            Ok(Ok(result)) => result,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(e) => Err(vec![format!("error: can't start a thread: {e}\n")]),
        }
    })
}

fn compile_here(entry: &Path, read: Reader) -> Result<Vec<Output>, Errors> {
    let name = entry.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".joon"));
    let Some(name) = name.filter(|n| !n.contains('.')) else {
        return Err(vec![format!("error: `{}` isn't a .joon source file\n", entry.display())]);
    };
    let mut l = Loader {
        root: entry.parent().map(Path::to_path_buf).unwrap_or_default(),
        read,
        world: World::default(),
        modules: Modules::new(),
        units: Vec::new(),
        loading: Vec::new(),
        failed: HashMap::new(),
        errors: Vec::new(),
    };
    for (file, text) in [("lua.d.joon", LUA_LIB), ("luajoon.d.joon", STD_LIB)] {
        l.externs(Source { path: file.into(), text: text.into() });
    }
    let Some(text) = (l.read)(entry) else {
        return Err(vec![format!("error: can't read `{}`\n", entry.display())]);
    };
    l.source_module(name, Source { path: entry.display().to_string(), text }, true);
    if !l.errors.is_empty() {
        return Err(l.errors);
    }
    let mut out = Vec::new();
    for u in &l.units {
        match emit(&u.ast, &u.notes, &u.source.text, u.name == name) {
            Ok(lua) => out.push(Output { path: format!("{}.lua", u.name.replace('.', "/")), lua }),
            Err(diags) => l.errors.extend(diags.iter().map(|d| u.source.render(d))),
        }
    }
    if l.errors.is_empty() {
        Ok(out)
    } else {
        Err(l.errors)
    }
}

impl Loader<'_> {
    fn report(&mut self, source: &Source, mut diags: Vec<Diag>) {
        diags.sort_by_key(|d| d.span);
        self.errors.extend(diags.iter().map(|d| source.render(d)));
    }

    fn source_module(&mut self, name: &str, source: Source, entry: bool) {
        let ast = match parse(&source.text, false) {
            Ok(ast) => ast,
            Err(d) => {
                self.failed.insert(name.to_string(), ());
                return self.report(&source, vec![d]);
            }
        };
        self.loading.push(name.to_string());
        let ok = self.imports(&source, &ast);
        self.loading.pop();
        if !ok {
            self.failed.insert(name.to_string(), ());
            return;
        }
        let checked = check_module(&mut self.world, &self.modules, name, &ast, entry);
        self.report(&source, checked.diags);
        self.modules.insert(name.to_string(), checked.info);
        self.units.push(Unit { name: name.to_string(), source, ast, notes: checked.notes });
    }

    /// Read a declaration file and add the modules it describes.
    fn externs(&mut self, source: Source) -> bool {
        let ast = match parse(&source.text, true) {
            Ok(ast) => ast,
            Err(d) => {
                self.report(&source, vec![d]);
                return false;
            }
        };
        if !self.imports(&source, &ast) {
            return false;
        }
        let (infos, diags) = check_externs(&mut self.world, &self.modules, &ast);
        let ok = diags.is_empty();
        self.report(&source, diags);
        self.modules.extend(infos);
        ok
    }

    /// Load what a file imports. False if any of it couldn't be loaded.
    fn imports(&mut self, source: &Source, ast: &Module) -> bool {
        let mut ok = true;
        for imp in &ast.imports {
            if self.modules.contains_key(&imp.from) {
                continue;
            }
            if self.failed.contains_key(&imp.from) {
                ok = false;
                continue;
            }
            if let Err(msg) = self.load(&imp.from, imp.from_span) {
                self.failed.insert(imp.from.clone(), ());
                self.errors.extend(msg.map(|d| source.render(&d)));
                ok = false;
            }
        }
        ok
    }

    /// Load a module by name. `Err(None)` means its own errors were reported.
    fn load(&mut self, name: &str, span: Span) -> Result<(), Option<Diag>> {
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
            return Err(Some(Diag::new(span, format!("the runtime has no module `{name}` for LuaJoon programs"))));
        }
        let base = self.root.join(name.replace('.', "/"));
        let file = |ext: &str| PathBuf::from(format!("{}{ext}", base.display()));
        let (joon, decl) = (file(".joon"), file(".d.joon"));
        if let Some(text) = (self.read)(&joon) {
            self.source_module(name, Source { path: joon.display().to_string(), text }, false);
            return if self.modules.contains_key(name) { Ok(()) } else { Err(None) };
        }
        if let Some(text) = (self.read)(&decl) {
            let path = decl.display().to_string();
            self.loading.push(name.to_string());
            let ok = self.externs(Source { path: path.clone(), text });
            self.loading.pop();
            return match self.modules.contains_key(name) {
                true => Ok(()),
                false if !ok => Err(None),
                false => Err(Some(Diag::new(span, format!("`{path}` doesn't declare `extern module \"{name}\"`")))),
            };
        }
        let d = Diag::new(span, format!("module `{name}` can't be found"));
        Err(Some(d.note(format!("looked for `{}` and `{}`", joon.display(), decl.display()))))
    }
}
