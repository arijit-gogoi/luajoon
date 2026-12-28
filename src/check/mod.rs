//! The type and effect checker.
//!
//! One [`Checker`] handles one module. Functions without a signature are
//! inferred first, in dependency order, with messages muted. Then the whole
//! module is checked once in source order, which is when errors are reported and
//! the [`Notes`] for the emitter are taken.

mod admin;
mod attempt;
mod browser;
mod cached;
mod cast;
mod consts;
mod cookies;
mod cover;
mod database;
mod datastar;
mod decls;
mod derive;
mod expr;
mod facts;
mod graph;
mod hints;
mod html;
mod layers;
mod lists;
mod matching;
mod members;
mod narrow;
mod probe;
mod relate;
mod route;
mod rules;
mod samples;
mod sent;
pub use sent::Shape;
mod stat;
mod styles;

pub(crate) use self::hints::{closest, COROUTINES};
pub use self::probe::{Effect, Probe};
pub use self::route::{besides, is_integer};
pub use self::rules::is_rule;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

pub use cached::Nature;
pub use facts::{Facts, Found, GiveFact, Mark, QueryFact, RouteFact, What, PLACEHOLDER};

use self::attempt::{Failures, Handling};
use self::narrow::{Lost, Path, State};
use crate::ast::*;
use crate::browser::is_signal;
use crate::css::Sheet;
use crate::diag::{Diag, Span};
use crate::scan::Scan;
use crate::types::*;

/// Rounds of inference before giving up on a function whose type keeps growing.
const MAX_ROUNDS: usize = 60;

/// Lua's standard modules, available without an import.
pub const AMBIENT: &[&str] = &["string", "table", "math", "os", "io"];

#[derive(Clone, Debug)]
pub enum TypeDef {
    Record(u32),
    Error(u32),
    Service(u32),
    Alias(Vec<Generic>, Ty),
    Enum(u32),
    /// Holds a [`Ty::New`].
    New(Ty),
    /// A CSS file, or `None` if it has errors.
    Styles(Option<Rc<Sheet>>),
}

/// What a checked module offers to others.
#[derive(Clone, Debug, Default)]
pub struct ModuleInfo {
    /// The texts that exported variables are written out with, for `from` in a `route`.
    pub texts: HashMap<String, Vec<String>>,
    pub types: HashMap<String, TypeDef>,
    pub values: HashMap<String, Ty>,
    /// Values that exist but aren't exported, for a better message.
    pub private: HashSet<String>,
    /// Where each exported name is defined.
    pub places: HashMap<String, Span>,
    /// Those declared with `signal`, by their names with `$`.
    pub signals: HashMap<String, Signal>,
}

/// `signal $count: integer = 0`
#[derive(Clone, Debug)]
pub struct Signal {
    pub ty: Ty,
    /// What it starts as, in JavaScript.
    pub start: String,
}

pub type Modules = HashMap<String, ModuleInfo>;

/// What the emitter needs to know beyond the syntax.
#[derive(Debug, Default)]
pub struct Notes {
    /// The `_tag` to add to an error's table.
    pub error_tags: HashMap<ExprId, String>,
    /// Names that refer to a service, with its id.
    pub services: HashMap<ExprId, String>,
    /// Calls with several results where only the first is wanted.
    pub truncate: HashSet<ExprId>,
    /// The service set by `value: Db` in a `provide`, or built by a
    /// `layer Db => ...`, by the start of its name.
    pub provides: HashMap<u32, String>,
    /// The services to take from each layer in a `provide` or `layer { }`. A
    /// layer may build more than its type shows.
    pub gives: HashMap<ExprId, Vec<String>>,
    /// The order in which to build a group, by the id of its first expression.
    pub order: HashMap<ExprId, Vec<usize>>,
    /// For each cached function, by its start: whether nobody can change its answers, and
    /// whether it may wait.
    pub cached: HashMap<u32, (bool, bool)>,
    /// Functions used before the line that defines them.
    pub forward: BTreeSet<String>,
    /// Imported names that exist at runtime.
    pub value_imports: HashSet<String>,
    /// Types that are also values: the name, the function of lang.lua that adds
    /// its members, and more arguments for that.
    pub made: Vec<(String, &'static str, String)>,
    /// The type that each `x as T` checks: a word for `derive.cast`, or one of `kinds`.
    pub casts: HashMap<ExprId, CastTo>,
    /// What each `cookie` can hold, as `derive.lua` reads it.
    pub cookies: HashMap<ExprId, String>,
    /// What to tell each function that has to know its types; see sent.rs.
    pub shapes: HashMap<ExprId, Vec<Option<sent::Shape>>>,
    /// The starts of the functions of this module that are told.
    pub makers: BTreeSet<u32>,
    /// Descriptions of types for lang.lua, which refer to each other by number.
    pub kinds: Vec<String>,
    /// For each call that runs checked SQL, which columns to convert, as Lua for
    /// `derive.columns`.
    pub queries: HashMap<ExprId, Vec<String>>,
    /// SQL with values to take as `bigint`, by where in the source text that goes.
    pub wide: HashMap<ExprId, Vec<usize>>,
    /// The class each `Card.title` stands for, by the id of `Card`.
    pub classes: HashMap<ExprId, String>,
    /// What each `route` matches, by the id of the expression; see route.lua.
    pub routes: HashMap<ExprId, String>,
    /// How to tell the cases of each `match` apart.
    pub matches: HashMap<ExprId, MatchNote>,
    /// Fields that a record needs and that can only hold one text, for tables
    /// that leave them out.
    pub fills: HashMap<ExprId, Vec<(String, String)>>,
    /// The fields that `{ ...user, age = 3 }` takes from `user`.
    pub copies: HashMap<ExprId, Vec<String>>,
    /// Names of cases without fields that stand for a value: the tag and its text.
    pub units: HashMap<ExprId, (String, String)>,
    /// `order == Unpaid`, which looks only at the tag.
    pub is_unit: HashMap<ExprId, UnitTest>,
    /// The enums of this module with methods, and their cases, which have these too.
    pub enums: Vec<(String, Vec<String>)>,
    /// Calls such as `UserId(text)`, which are only the text when the program runs.
    pub erased: HashSet<ExprId>,
    /// What records derive with functions of the program: the record, the
    /// function, and more arguments for lang.lua.
    pub with: Vec<(String, String, String)>,
    /// Functions that check a field, after `check =`: the record, the field and the function.
    pub checks: Vec<(String, String, String)>,
    /// Tables with functions of records, for the emitter to keep at hand.
    pub tables: Vec<Table>,
    /// Calls of methods.
    pub sends: HashMap<ExprId, View>,
    /// Records that become an interface with methods.
    pub views: HashMap<ExprId, View>,
    /// Operators that a record defines: its table, and the function there.
    pub operators: HashMap<ExprId, (usize, &'static str)>,
    /// Each `provide` that several values are returned from, by its start.
    pub many: HashSet<u32>,
    /// Each `expect` that gives several values.
    pub many_expected: HashSet<ExprId>,
    /// Methods of lists and iterators: "list" or "iterator".
    pub lists: HashMap<ExprId, &'static str>,
    /// Methods of strings.
    pub texts: HashSet<ExprId>,
    /// Lists that a `for` loop goes over by themselves.
    pub over_lists: HashSet<ExprId>,
    pub consts: Vec<Const>,
    /// Statements and imports that only constants need, so the program leaves
    /// them out.
    pub dropped: BTreeSet<usize>,
    pub dropped_imports: HashSet<String>,
    /// The Lua for each constant, by its statement. Filled in by `project.rs`.
    pub values: HashMap<usize, String>,
    pub has_main: bool,
    pub has_tests: bool,
    /// Calls of `assert`, which say what the values were.
    pub asserts: HashSet<ExprId>,
    pub datastar: crate::datastar::Notes,
    /// The functions for the browser by name, and what this module's signals and those in them start as.
    pub browser: BTreeMap<String, String>,
    pub starts: BTreeMap<String, String>,
}

/// How to compare a value with a case that has no fields.
#[derive(Clone, Debug)]
pub struct UnitTest {
    /// The case comes first.
    pub on_left: bool,
    /// The other side is a variable or field that surely has the tag.
    pub direct: bool,
    pub tag: String,
    pub text: String,
}

#[derive(Clone, Debug)]
pub enum CastTo {
    /// Such as `"string"`, with quotes.
    Word(String),
    /// Counted from 1, as in Lua.
    Kind(usize),
}

/// Where the running program finds the functions of a record.
#[derive(Clone, Debug, PartialEq)]
pub enum Table {
    /// The module and name of the record.
    Record(String, String),
    /// The same for each text that tells the records of a union apart.
    Union(Vec<(String, (String, String))>),
}

#[derive(Clone, Debug)]
pub struct View {
    /// Which of `Notes::tables`.
    pub table: usize,
    /// For a union, the field to look at.
    pub tag: Option<String>,
}

/// How to tell the cases of a `match` apart.
#[derive(Debug)]
pub struct MatchNote {
    /// The field to look at, or `None` for the value itself.
    pub field: Option<String>,
    pub may_be_nil: bool,
    /// For a call that can fail, how many values the program names if it doesn't.
    pub attempt: Option<usize>,
    pub tests: Vec<Test>,
    /// What each case asks of the parts of the value, besides.
    pub insides: Vec<Inside>,
}

/// The fields that a case looks at, by their place in the value, such as `.owner.name`.
#[derive(Debug, Default)]
pub struct Inside {
    /// Each is one of these, as Lua writes them, or anything but nil if there are none.
    pub tests: Vec<(String, Vec<String>)>,
    pub names: Vec<(Name, String)>,
    /// A message has said what is wrong.
    mistaken: bool,
}

/// When a case of a `match` applies.
#[derive(Clone, Debug, PartialEq)]
pub enum Test {
    /// The call didn't fail.
    Ok,
    /// It is one of these texts, numbers or booleans, as Lua writes them.
    Texts(Vec<String>),
    Nil,
    /// It is anything but nil.
    Some,
    Rest,
}

/// A `const`, by the position of its statement.
#[derive(Debug)]
pub struct Const {
    pub item: usize,
    /// The functions and earlier constants it uses, however indirectly.
    pub needs: BTreeSet<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum VarKind {
    Local,
    Const,
    Cookie,
    Fn,
    Import,
}

#[derive(Clone, Debug)]
struct Var {
    name: String,
    span: Span,
    ty: Ty,
    kind: VarKind,
    /// A nested function assigns to it, so checks on it don't last.
    no_narrow: bool,
    /// For module-level variables, the statement that defines it.
    order: Option<usize>,
}

/// The place that introduced an effect.
#[derive(Clone, Debug, PartialEq)]
struct Origin {
    span: Span,
    /// The function called, or `None` for `fail`, `as` and so on.
    callee: Option<String>,
    /// Whether a line of a `route` reads a form here.
    form: bool,
    /// A message says already that nothing deals with the errors.
    reported: bool,
}

impl Origin {
    fn new(span: Span, callee: Option<String>) -> Origin {
        Origin { span, callee, form: false, reported: false }
    }
}

/// The effects of the code being checked, with where each came from.
#[derive(Clone, Debug, Default)]
struct Acc {
    errs: BTreeMap<u32, Origin>,
    err_vars: BTreeMap<u32, Origin>,
    svcs: BTreeMap<u32, Origin>,
    svc_vars: BTreeMap<u32, Origin>,
    fiber: Option<Origin>,
}

impl Acc {
    fn eff(&self) -> Eff {
        Eff {
            errs: self.errs.keys().copied().collect(),
            err_vars: self.err_vars.keys().copied().collect(),
            svcs: self.svcs.keys().copied().collect(),
            svc_vars: self.svc_vars.keys().copied().collect(),
            fiber: self.fiber.is_some(),
        }
        .normal()
    }

    fn add(&mut self, e: &Eff, origin: &Origin) {
        let put = |map: &mut BTreeMap<u32, Origin>, ids: &Set| {
            for id in ids {
                map.entry(*id).or_insert_with(|| origin.clone());
            }
        };
        put(&mut self.errs, &e.errs);
        put(&mut self.err_vars, &e.err_vars);
        put(&mut self.svcs, &e.svcs);
        put(&mut self.svc_vars, &e.svc_vars);
        if e.fiber && self.fiber.is_none() {
            self.fiber = Some(origin.clone());
        }
    }

    fn merge(&mut self, other: Acc) {
        for (into, from) in [
            (&mut self.errs, other.errs),
            (&mut self.err_vars, other.err_vars),
            (&mut self.svcs, other.svcs),
            (&mut self.svc_vars, other.svc_vars),
        ] {
            for (id, origin) in from {
                into.entry(id).or_insert(origin);
            }
        }
        if self.fiber.is_none() {
            self.fiber = other.fiber;
        }
    }
}

/// What the function being checked returns.
#[derive(Clone, Debug)]
enum Returns {
    /// Declared: check each `return` against it.
    Known(Vec<Ty>),
    /// Collect the types of every `return`.
    /// `bare` notes one that gives no value.
    Infer { hint: Option<Ty>, found: Option<Vec<Ty>>, bare: bool },
}

struct FnCtx {
    returns: Returns,
    /// Loops that a `break` here could leave.
    loops: u32,
    /// Inside `provide`, `return` works only if nothing follows the block.
    return_blocked: bool,
    /// The starts of the `provide` blocks around this.
    provides: Vec<u32>,
}

pub struct Checker<'a> {
    world: &'a mut World,
    modules: &'a Modules,
    module: String,
    /// The module is written in Lua.
    native: bool,
    types: HashMap<String, TypeDef>,
    pending_aliases: HashMap<String, TypeDecl>,
    /// Aliases being resolved, to notice one that refers to itself.
    resolving: Vec<String>,
    generics: Vec<Vec<Generic>>,
    vars: Vec<Var>,
    signals: HashMap<String, Signal>,
    /// Checking code for the browser, which can use signals.
    in_browser: bool,
    scopes: Vec<HashMap<String, usize>>,
    /// Names after `from` in a `route`, which stand for other websites.
    site_names: BTreeMap<String, Span>,
    /// Names assigned anywhere in the module.
    assigned: HashSet<String>,
    /// The same for each module-level statement.
    assigned_in: Vec<HashSet<String>>,
    /// Variables without a written type that start as an `integer`, and where each is defined.
    counters: HashMap<usize, Span>,
    /// Those that something with a fraction is assigned to, which makes them a `number`.
    fractions: HashSet<Span>,
    /// Variables that something assigns to.
    changed: HashSet<usize>,
    exported_fns: HashSet<Span>,
    state: State,
    /// Fields inside maps, which any key may change.
    map_fields: HashSet<Path>,
    /// Fields that are only set when their record is made, so checks on them last.
    /// False if the same path was also seen with a field that can change.
    fixed_fields: HashMap<Path, bool>,
    /// Where a check on a field no longer counted, for a note if that matters.
    lost_at: HashMap<Span, Lost>,
    acc: Acc,
    ctx: FnCtx,
    fn_depth: u32,
    /// The module-level statement being checked.
    item: usize,
    /// Whether that is a `const`, which can use every function.
    early: bool,
    /// Set while checking an expression whose value is dropped.
    discard: bool,
    /// Calls whose errors the code around them handles.
    handled: HashMap<ExprId, Handling>,
    /// What those can fail with.
    failures: HashMap<ExprId, Failures>,
    infer: Vec<Option<Ty>>,
    /// Parameters whose binding can no longer be widened.
    fixed: HashSet<u32>,
    flex_errs: HashMap<u32, Eff>,
    flex_svcs: HashMap<u32, Eff>,
    /// Effects of function expressions, to explain a rejected callback.
    lambda_effects: HashMap<ExprId, Acc>,
    muted: u32,
    /// The types that an `and` or `or` couldn't combine, for its message.
    unmixed: Option<(Ty, Ty)>,
    /// Interfaces being compared with a record.
    assumed: Vec<(Ty, Ty)>,
    diags: Vec<Diag>,
    notes: Notes,
    /// Which module-level statements each one uses.
    uses: BTreeMap<usize, BTreeSet<usize>>,
    /// The module and place that define each imported name and each type.
    places: HashMap<String, (String, Span)>,
    /// The types behind `Notes::kinds`.
    kinds: Vec<Ty>,
    /// For sent.rs: uses of functions with type parameters, and those of this module by
    /// their starts.
    sites: HashMap<ExprId, sent::Site>,
    makers: BTreeMap<u32, sent::Maker>,
    /// Calls of `forAll`; see samples.rs.
    trials: Vec<samples::Trial>,
    /// The next call sets signals of a page.
    sends: bool,
    facts: Facts,
    /// A message has said how to see what a new error reaches.
    asked: bool,
}

pub struct Checked {
    pub info: ModuleInfo,
    pub notes: Notes,
    pub facts: Facts,
    pub diags: Vec<Diag>,
}

/// Check one source module. Everything it imports must already be in `modules`.
pub fn check_module(world: &mut World, modules: &Modules, name: &str, ast: &Module, entry: bool) -> Checked {
    let mut c = Checker::new(world, modules, name);
    c.imports(&ast.imports);
    c.declare_types(&ast.types);
    let info = c.module_body(ast, entry);
    Checked { info, notes: c.notes, facts: c.facts, diags: c.diags }
}

/// Read the modules described by a declaration file.
pub fn check_externs(world: &mut World, modules: &Modules, ast: &Module) -> (Vec<(String, ModuleInfo)>, Vec<Diag>) {
    let mut out: Vec<(String, ModuleInfo)> = Vec::new();
    let mut diags = Vec::new();
    for ext in &ast.externs {
        let mut c = Checker::new(world, modules, &ext.module);
        c.native = true;
        c.imports(&ast.imports);
        c.declare_types(&ext.types);
        for d in ext.types.iter().flat_map(|t| &t.derives) {
            c.error(d.span, "only records in LuaJoon code can derive something");
        }
        for d in &ext.types {
            match d.kind {
                TypeDeclKind::Database(_) => c.error(d.name.span, "only LuaJoon code can declare a `database`"),
                TypeDeclKind::Styles(_) => c.error(d.name.span, "only LuaJoon code can declare `styles`"),
                _ => {}
            }
        }
        let mut info = ModuleInfo { types: c.own_types(&ext.types), ..ModuleInfo::default() };
        info.places = names_of(&ext.types).chain(ext.members.iter().map(|(n, _)| (n.s.clone(), n.span))).collect();
        for (name, ty) in &ext.members {
            let t = c.resolve(ty);
            if info.values.insert(name.s.clone(), t).is_some() {
                c.error(name.span, format!("`{}` is declared twice", name.s));
            }
            let pure = ext.pure.contains(&name.span);
            c.note_declared(name, pure);
        }
        if out.iter().any(|(m, _)| *m == ext.module) {
            c.error(ext.span, format!("module `{}` is declared twice", ext.module));
        }
        diags.append(&mut c.diags);
        out.push((ext.module.clone(), info));
    }
    (out, diags)
}

impl<'a> Checker<'a> {
    fn new(world: &'a mut World, modules: &'a Modules, module: &str) -> Checker<'a> {
        Checker {
            world,
            modules,
            module: module.to_string(),
            native: false,
            types: HashMap::new(),
            pending_aliases: HashMap::new(),
            resolving: Vec::new(),
            generics: Vec::new(),
            vars: Vec::new(),
            signals: HashMap::new(),
            in_browser: false,
            scopes: vec![HashMap::new()],
            site_names: BTreeMap::new(),
            assigned: HashSet::new(),
            assigned_in: Vec::new(),
            counters: HashMap::new(),
            fractions: HashSet::new(),
            changed: HashSet::new(),
            exported_fns: HashSet::new(),
            state: State::start(),
            map_fields: HashSet::new(),
            fixed_fields: HashMap::new(),
            lost_at: HashMap::new(),
            acc: Acc::default(),
            ctx: FnCtx { returns: Returns::Known(Vec::new()), loops: 0, return_blocked: false, provides: Vec::new() },
            fn_depth: 0,
            item: 0,
            early: false,
            discard: false,
            handled: HashMap::new(),
            failures: HashMap::new(),
            infer: Vec::new(),
            fixed: HashSet::new(),
            flex_errs: HashMap::new(),
            flex_svcs: HashMap::new(),
            lambda_effects: HashMap::new(),
            muted: 0,
            unmixed: None,
            assumed: Vec::new(),
            diags: Vec::new(),
            notes: Notes::default(),
            uses: BTreeMap::new(),
            places: HashMap::new(),
            kinds: Vec::new(),
            sites: HashMap::new(),
            makers: BTreeMap::new(),
            trials: Vec::new(),
            sends: false,
            asked: false,
            facts: Facts::default(),
        }
    }

    fn error(&mut self, span: Span, msg: impl Into<String>) {
        self.report(Diag::new(span, msg));
    }

    fn report(&mut self, mut d: Diag) {
        let about_nil = d.msg.contains("nil") || d.msg.contains("?`") || d.notes.iter().any(|(_, n)| n.contains("nil"));
        match self.lost_at.get(&d.span).filter(|_| about_nil) {
            Some(Lost::Changed(at)) => {
                d = d.note_at(
                    *at,
                    "this may have changed it since it was checked; copy it to a local, and check that instead",
                );
            }
            Some(Lost::Later(at)) => {
                let why = "this function may run after it has changed; copy it to a local, and check that instead";
                d = d.note_at(*at, why);
            }
            None => {}
        }
        if self.muted == 0 && !self.diags.contains(&d) {
            self.diags.push(d);
        }
    }

    // Variables -----------------------------------------------------------------

    fn add_var(&mut self, name: &Name, ty: Ty, kind: VarKind, order: Option<usize>) -> usize {
        let id = self.vars.len();
        self.vars.push(Var { name: name.s.clone(), span: name.span, ty, kind, no_narrow: false, order });
        self.scopes.last_mut().expect("a scope").insert(name.s.clone(), id);
        if order.is_none() {
            self.mark_var(name, id);
        }
        id
    }

    fn find_var(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).copied()
    }

    // Module level ----------------------------------------------------------------

    fn imports(&mut self, imports: &[Import]) {
        for imp in imports {
            let Some(info) = self.modules.get(&imp.from) else {
                self.error(imp.from_span, format!("module `{}` can't be found", imp.from));
                continue;
            };
            for n in &imp.names {
                if is_signal(&n.s) {
                    self.import_signal(n, &imp.from, info);
                    continue;
                }
                let (value, ty) = (info.values.get(&n.s), info.types.get(&n.s));
                if n.s == PLACEHOLDER {
                    self.complete_import(info);
                }
                if let Some(at) = info.places.get(&n.s) {
                    self.places.insert(n.s.clone(), (imp.from.clone(), *at));
                }
                if value.is_none() && ty.is_none() {
                    let (msg, hint) = if info.private.contains(&n.s) {
                        (format!("`{}` isn't exported from `{}`; add `export` to it there", n.s, imp.from), None)
                    } else {
                        let hint = self.hint_in_module(&n.s, &imp.from);
                        (format!("module `{}` has no `{}`", imp.from, n.s), hint)
                    };
                    self.error_hint(n.span, msg, hint);
                    // Avoid a second error for every use.
                    self.add_var(n, Ty::Bad, VarKind::Import, None);
                    self.types.insert(n.s.clone(), TypeDef::Alias(Vec::new(), Ty::Bad));
                    continue;
                }
                if self.find_var(&n.s).is_some() || self.types.contains_key(&n.s) {
                    self.error(n.span, format!("`{}` is imported twice", n.s));
                    continue;
                }
                if let Some(t) = value {
                    self.add_var(n, t.clone(), VarKind::Import, None);
                    self.notes.value_imports.insert(n.s.clone());
                }
                let made = match ty {
                    Some(TypeDef::Record(id)) => self.world.records[*id as usize].is_value(),
                    Some(TypeDef::Enum(id)) => {
                        let decl = &self.world.enums[*id as usize].decl;
                        !decl.native && !(decl.methods.is_empty() && decl.statics.is_empty())
                    }
                    Some(TypeDef::Service(id)) => self.world.services[*id as usize].schema.is_some(),
                    Some(TypeDef::Alias(..)) => {
                        self.world.unions.contains_key(&(self.places[&n.s].0.clone(), n.s.clone()))
                    }
                    // Loading that module is what adds the CSS to the page's.
                    Some(TypeDef::Styles(sheet)) => sheet.is_some(),
                    _ => false,
                };
                if made {
                    self.notes.value_imports.insert(n.s.clone());
                }
                if let Some(t) = ty {
                    self.types.insert(n.s.clone(), t.clone());
                    if value.is_none() {
                        self.find_type_at(n);
                    }
                }
            }
        }
    }

    fn module_body(&mut self, ast: &Module, entry: bool) -> ModuleInfo {
        self.declare_signals(&ast.signals);
        let stats = &ast.stats;
        for top in stats {
            let scan = Scan::stat(&top.stat);
            self.assigned.extend(scan.assigned.iter().cloned());
            self.assigned_in.push(scan.assigned);
        }
        self.define_top_level(stats);
        self.find_fractions(stats);

        for (i, top) in stats.iter().enumerate() {
            self.item = i;
            self.early = top.early;
            if let StatKind::Fn(def) = &top.stat.kind {
                let id = self.find_var(&def.name.as_ref().expect("a named function").s).expect("defined");
                self.function_item(def, id);
            } else {
                self.acc = Acc::default();
                self.stat(&top.stat, false);
                let acc = std::mem::take(&mut self.acc);
                if top.early {
                    self.check_const(&top.stat, &acc);
                } else if let Some(origin) = first_origin(&acc) {
                    let d = Diag::new(origin.span, "code outside functions can't fail, use services or suspend")
                        .note("it runs when the module is loaded, before there is a fiber; move it into a function");
                    self.report(d);
                }
            }
        }
        self.early = false;
        if entry {
            self.check_starts(stats);
        }
        self.check_named_sites(ast);
        self.check_rules(ast);
        self.check_texts(ast);
        self.finish_shapes();
        self.finish_trials();
        self.note_natures(ast);
        self.check_cached(stats);
        self.plan_consts(ast);

        let mut info = ModuleInfo { types: self.own_types(&ast.types), ..ModuleInfo::default() };
        info.places = names_of(&ast.types).collect();
        self.offer_signals(&ast.signals, &mut info);
        info.texts = route::exported_texts(stats);
        for top in stats {
            for name in top_names(&top.stat) {
                if owned(&top.stat) {
                    continue; // the record has it
                }
                if let Some(id) = self.find_var(&name.s) {
                    self.mark_var(name, id);
                }
                if top.exported {
                    info.places.insert(name.s.clone(), name.span);
                    if let Some(id) = self.find_var(&name.s) {
                        info.values.insert(name.s.clone(), self.vars[id].ty.clone());
                    }
                } else {
                    info.private.insert(name.s.clone());
                }
            }
        }
        info
    }

    /// Create every module-level variable, so functions can refer to later ones.
    fn define_top_level(&mut self, stats: &[TopStat]) {
        for (i, top) in stats.iter().enumerate() {
            for name in top_names(&top.stat) {
                if let Some(old) = self.find_var(&name.s).filter(|_| !owned(&top.stat)) {
                    let d = Diag::new(name.span, format!("`{}` is already defined", name.s))
                        .note_at(self.vars[old].span, "it was first defined here");
                    self.report(d);
                }
                if let Some(
                    TypeDef::Record(_)
                    | TypeDef::Enum(_)
                    | TypeDef::Error(_)
                    | TypeDef::Service(_)
                    | TypeDef::New(_)
                    | TypeDef::Styles(_),
                ) = self.types.get(&name.s)
                {
                    self.error(name.span, format!("`{}` is already the name of a type", name.s));
                }
                let kind = match &top.stat.kind {
                    StatKind::Fn(_) => VarKind::Fn,
                    _ if top.early => VarKind::Const,
                    _ if top.cookie().is_some() => VarKind::Cookie,
                    _ => VarKind::Local,
                };
                let id = self.add_var(name, Ty::Never, kind, Some(i));
                self.vars[id].no_narrow = self.assigned.contains(&name.s)
                    && stats.iter().any(|t| Scan::stat(&t.stat).assigned_in_fn.contains(&name.s));
            }
            if let StatKind::Fn(def) = &top.stat.kind {
                if top.exported {
                    self.exported_fns.insert(def.span);
                }
                if def.owner.is_some() {
                    self.exported_fns.insert(def.span);
                }
                let mut sig = self.signature_of(def);
                let name = &def.name.as_ref().expect("a named function").s;
                if let Some(more) = self.probed(name) {
                    sig.eff = sig.eff.union(&more);
                }
                if let Some(owner) = &def.owner {
                    self.declare_member(owner, &sig);
                }
                let id = self.find_var(name).expect("defined");
                self.vars[id].ty = Ty::Fn(Rc::new(sig));
            }
        }
        for top in stats {
            if let StatKind::Local(names, _) = &top.stat.kind {
                for (name, ty) in names {
                    if let (Some(ty), Some(id)) = (ty, self.find_var(&name.s)) {
                        self.vars[id].ty = self.resolve(ty);
                    }
                }
            }
        }
    }

    /// Take each variable that starts as an `integer`, such as `0`, for one, until one gets something with
    /// a fraction. Then others may too, so this begins again.
    fn find_fractions(&mut self, stats: &[TopStat]) {
        let reported = self.diags.len();
        loop {
            let found = self.fractions.len();
            self.infer_top_level(stats);
            self.muted += 1;
            for (i, top) in stats.iter().enumerate() {
                if self.assigned_in[i].is_empty() {
                    continue;
                }
                self.item = i;
                self.early = top.early;
                match &top.stat.kind {
                    StatKind::Fn(def) => {
                        let id = self.find_var(&def.name.as_ref().expect("a named function").s).expect("defined");
                        self.function_item(def, id);
                    }
                    _ => self.stat(&top.stat, false),
                }
            }
            self.muted -= 1;
            self.state = State::start();
            self.acc = Acc::default();
            if self.fractions.len() == found {
                return;
            }
            self.diags.truncate(reported);
        }
    }

    /// Work out the types that aren't written, repeating within each group of
    /// definitions that refer to each other until nothing changes.
    fn infer_top_level(&mut self, stats: &[TopStat]) {
        for group in graph::groups(stats) {
            let open: Vec<usize> = group.into_iter().filter(|i| needs_inference(&stats[*i])).collect();
            if open.is_empty() {
                continue;
            }
            self.muted += 1;
            let mut stable = false;
            for _ in 0..MAX_ROUNDS {
                stable = true;
                for &i in &open {
                    self.item = i;
                    self.early = stats[i].early;
                    let ids: Vec<usize> =
                        top_names(&stats[i].stat).iter().filter_map(|n| self.find_var(&n.s)).collect();
                    let before: Vec<Ty> = ids.iter().map(|id| self.vars[*id].ty.clone()).collect();
                    match &stats[i].stat.kind {
                        StatKind::Fn(def) => self.function_item(def, ids[0]),
                        _ => self.stat(&stats[i].stat, false),
                    }
                    stable &= ids.iter().zip(&before).all(|(id, old)| self.vars[*id].ty == *old);
                }
                if stable {
                    break;
                }
            }
            self.muted -= 1;
            self.state = State::start();
            if !stable {
                for &i in &open {
                    let name = top_names(&stats[i].stat)[0];
                    self.error(name.span, format!("can't work out the type of `{}`; write it out", name.s));
                }
            }
        }
        self.acc = Acc::default();
    }

    /// Check a named function whose signature is already in its variable, and
    /// complete the signature if it is inferred.
    fn function_item(&mut self, def: &FnDef, id: usize) {
        let Ty::Fn(sig) = self.vars[id].ty.clone() else { return };
        // Exported functions are always checked, even with nothing written.
        let inferred = def.sig.is_empty() && !self.exported_fns.contains(&def.span);
        let (rets, acc) = self.function_body(def, &sig, inferred.then_some(None));
        let place = if self.vars[id].order.is_some() { self.vars[id].name.clone() } else { probe::nested(def) };
        if inferred {
            let more = self.probed(&place).unwrap_or_default();
            let done = FnTy { rets, eff: acc.eff().union(&more), ..(*sig).clone() };
            self.vars[id].ty = Ty::Fn(Rc::new(done));
        } else if let Some(eff) = self.grow(&place, &acc, &sig.eff) {
            self.vars[id].ty = Ty::Fn(Rc::new(FnTy { eff, ..(*sig).clone() }));
        } else {
            let name = def.name.as_ref().map_or("this function".to_string(), |n| format!("`{}`", n.s));
            self.check_declared(&name, &acc, &sig.eff);
        }
    }

    /// Report every effect of `acc` that `declared` leaves out.
    fn check_declared(&mut self, name: &str, acc: &Acc, declared: &Eff) {
        let missing = "but its signature doesn't say so";
        let mut out = Vec::new();
        for (id, o) in acc.errs.iter().filter(|(id, _)| !declared.errs.contains(id)) {
            let e = self.world.errors[*id as usize].name.clone();
            if o.reported {
                self.needs_signature(o, name, &e);
                continue;
            }
            let mut d = Diag::new(o.span, format!("{name} can fail with `{e}`, {missing}"));
            if let Some(c) = &o.callee {
                d = d.note(format!(
                    "the call to `{c}` can fail with `{e}`; handle it with `match`, or add `fails {e}` to the signature"
                ));
            } else if o.form {
                d = d.note(format!(
                    "a form that is filled in wrongly fails with `{e}`; add `fails {e}` to the signature, and answer it with `match` where {name} is called"
                ));
            } else if self.is_cast_error(*id) {
                d = d.note("`as` fails if the value doesn't fit; handle it with `match`, or add `fails CastError` to the signature");
            }
            out.push(d);
        }
        for (id, o) in acc.err_vars.iter().filter(|(id, _)| !declared.err_vars.contains(id)) {
            let e = self.world.param_names[*id as usize].clone();
            if o.reported {
                self.needs_signature(o, name, &e);
                continue;
            }
            out.push(Diag::new(o.span, format!("{name} can fail with the errors in `{e}`, {missing}")));
        }
        for (id, o) in acc.svcs.iter().filter(|(id, _)| !declared.svcs.contains(id)) {
            let service = &self.world.services[*id as usize];
            let s = &service.name;
            let mut d = Diag::new(o.span, format!("{name} needs the service `{s}`, {missing}"));
            if let Some(c) = &o.callee {
                // Programs can't provide these two.
                let how = match service.tag().as_str() {
                    "luajoon.std/Scope" => "call it inside `scoped`",
                    "luajoon.test_clock/TestClock" => "call it inside `withTestClock`, in a test",
                    _ => "provide it",
                };
                d = d.note(format!("the call to `{c}` needs `{s}`; {how}, or add `needs {s}` to the signature"));
            }
            out.push(d);
        }
        for (id, o) in acc.svc_vars.iter().filter(|(id, _)| !declared.svc_vars.contains(id)) {
            let s = &self.world.param_names[*id as usize];
            out.push(Diag::new(o.span, format!("{name} needs the services in `{s}`, {missing}")));
        }
        if let (Some(o), false, true) = (&acc.fiber, declared.fiber, out.is_empty()) {
            let d = Diag::new(o.span, format!("{name} must run inside a fiber, {missing}"));
            out.push(d.note("add `needs Fiber` to the signature"));
        }
        // The next errors would come one signature at a time.
        if let (Some(d), false, Some(name)) = (out.first_mut(), self.asked, name.strip_prefix('`')) {
            let name = name.trim_end_matches('`');
            if self.find_var(name).is_some_and(|id| self.vars[id].order.is_some()) {
                self.asked = self.muted == 0;
                let note = format!("`luajoon impact {name}` lists every signature that a new error or service reaches");
                d.notes.push((None, note));
            }
        }
        out.into_iter().for_each(|d| self.report(d));
    }

    /// Check that nothing is left to handle where the program starts: in `main`, or in its tests.
    fn check_starts(&mut self, stats: &[TopStat]) {
        let starts: Vec<&FnDef> = stats
            .iter()
            .filter_map(|t| match &t.stat.kind {
                StatKind::Fn(def) if def.is_start() => Some(&**def),
                _ => None,
            })
            .collect();
        let main = starts.iter().find(|d| d.test().is_none());
        self.notes.has_main = main.is_some();
        self.notes.has_tests = starts.iter().any(|d| d.test().is_some());
        if let (Some(name), true) = (main.and_then(|d| d.name.as_ref()), self.notes.has_tests) {
            let d = Diag::new(name.span, "a file has either a `main` or tests, since only one of them can run");
            self.report(d.note("put the tests in a file of their own, such as `prices_test.joon`"));
        }
        starts.into_iter().for_each(|def| self.check_start(def));
    }

    fn check_start(&mut self, def: &FnDef) {
        let name = def.name.as_ref().expect("a named function");
        if !def.params.is_empty() || !def.generics.is_empty() {
            self.error(name.span, "`main` can't take parameters");
            return;
        }
        // Check the body once more, muted, to find where each effect came from.
        let id = self.find_var(&name.s).expect("defined");
        let Ty::Fn(sig) = self.vars[id].ty.clone() else { return };
        self.muted += 1;
        let (_, acc) = self.function_body(def, &sig, Some(None));
        self.muted -= 1;
        for (id, o) in acc.errs.iter().filter(|(_, o)| !o.reported) {
            let e = self.world.errors[*id as usize].name.clone();
            let mut d = Diag::new(o.span, format!("`{}` can fail with `{e}`, which nothing handles", name.s));
            if let Some(c) = &o.callee {
                d = d.note(format!("handle what `{c}` can fail with, using `match` or `expect`"));
            } else if self.is_cast_error(*id) {
                d = d.note(
                    "`as` fails if the value doesn't fit; write `match x as T { Ok v => ..., CastError e => ... }`",
                );
            }
            self.report(d);
        }
        for (id, o) in &acc.svcs {
            let s = self.world.services[*id as usize].name.clone();
            let mut d = Diag::new(o.span, format!("`{}` needs the service `{s}`, which nothing provides", name.s));
            if let Some(c) = &o.callee {
                d = d.note(format!("the call to `{c}` needs `{s}`"));
            }
            self.report(d);
        }
    }
}

fn first_origin(acc: &Acc) -> Option<Origin> {
    let maps = [&acc.errs, &acc.err_vars, &acc.svcs, &acc.svc_vars];
    maps.iter().find_map(|m| m.values().next()).or(acc.fiber.as_ref()).cloned()
}

fn names_of(types: &[TypeDecl]) -> impl Iterator<Item = (String, Span)> + '_ {
    types.iter().map(|d| (d.name.s.clone(), d.name.span))
}

/// The variables a module-level statement defines.
fn top_names(stat: &Stat) -> Vec<&Name> {
    match &stat.kind {
        StatKind::Fn(def) => def.name.iter().collect(),
        StatKind::Local(names, _) => names.iter().map(|(n, _)| n).collect(),
        _ => Vec::new(),
    }
}

/// Whether this is a function of a record.
fn owned(stat: &Stat) -> bool {
    matches!(&stat.kind, StatKind::Fn(def) if def.owner.is_some())
}

fn needs_inference(top: &TopStat) -> bool {
    match &top.stat.kind {
        StatKind::Fn(def) => def.owner.is_none() && !top.exported && def.sig.is_empty(),
        StatKind::Local(names, _) => names.iter().any(|(_, ty)| ty.is_none()),
        _ => false,
    }
}
