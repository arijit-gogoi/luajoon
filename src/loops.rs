//! Finds questions to a database that a loop asks one by one, though one question could
//! answer them all: `for post in posts do writer(post.author) end`.
//!
//! The question can be far from the loop, in a function of another module. So this first finds
//! out which functions ask a database, and then looks at what loops call. It needs the whole
//! program, and what it finds are warnings. `prefetch.rs` uses the same walk to find what changes something. docs/DECISIONS.md says which loops it leaves alone.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::ast::*;
use crate::check::{Facts, Mark, TypeDef, What};
use crate::diag::{Diag, Source, Span};
use crate::prefetch::{Act, Early};
use crate::scan::Scan;
use crate::sql::Dialect;
use crate::types::{Ty, World};

/// `for post in oneByOne(posts) do` says that this is meant. It gives back what it gets.
const MEANT: &str = "oneByOne";
const STD: &str = "luajoon.std";
/// These run what they get at the same time, which is what groups questions, or only prepare it.
const TOGETHER: &[&str] = &["forEach", "all", "start", "batched"];
/// Methods of lists and iterators that go over everything. The others may stop early.
const EACH: &[&str] = &["map", "filter", "flatMap", "sortBy", "groupBy", "fold"];

/// One module of the program.
pub struct Part<'a> {
    pub name: &'a str,
    pub source: &'a Source,
    pub ast: &'a Module,
    pub facts: &'a Facts,
    /// Calls of methods of lists and iterators.
    pub lists: &'a HashMap<ExprId, &'static str>,
}

/// The module and place that define something.
pub type Key = (String, u32);

/// How a function asks.
#[derive(Clone, Debug)]
enum Asks {
    /// With SQL, at this file and line.
    Directly(Dialect, String),
    /// Through a function that `batched` made.
    Batched,
}

#[derive(Default)]
pub struct Found {
    asks: BTreeMap<Key, Asks>,
    /// Functions that change something in a database.
    changes: BTreeSet<Key>,
    /// Which functions use each one.
    users: BTreeMap<Key, Vec<Key>>,
    calls: Vec<InLoop>,
    /// What each function uses, and where. The same as `users`, the other way round.
    pub steps: BTreeMap<Key, Vec<(Key, String)>>,
    /// Functions that change something by themselves, or may.
    pub acts: BTreeMap<Key, Act>,
    /// The lines of a `route` with `prefetch`.
    pub early: Vec<Early>,
}

/// Something in a loop that asks, if what it calls does.
struct InLoop {
    part: usize,
    at: Span,
    /// The function as written, or `None` for SQL.
    callee: Option<(String, Key)>,
    dialect: Dialect,
    /// The variable of the loop.
    each: Option<String>,
    /// What to call the loop: `for` or a method such as `map`.
    word: String,
}

/// Look through the whole program.
pub fn look(parts: &[Part], world: &World) -> Found {
    let mut found = Found::default();
    for (i, part) in parts.iter().enumerate() {
        Walk::new(i, part, world, &mut found).module();
    }
    found
}

/// Every question that a loop asks one by one, with the part that it is in.
pub fn questions(mut found: Found) -> Vec<(usize, Diag)> {
    let mut open: Vec<Key> = found.asks.keys().cloned().collect();
    while let Some(key) = open.pop() {
        let how = found.asks[&key].clone();
        for user in found.users.get(&key).into_iter().flatten() {
            if !found.asks.contains_key(user) {
                found.asks.insert(user.clone(), how.clone());
                open.push(user.clone());
            }
        }
    }
    let mut open: Vec<Key> = found.changes.iter().cloned().collect();
    while let Some(key) = open.pop() {
        for user in found.users.get(&key).into_iter().flatten() {
            if found.changes.insert(user.clone()) {
                open.push(user.clone());
            }
        }
    }
    let mut out = Vec::new();
    for call in &found.calls {
        // One question can't stand for what also makes changes.
        if call.callee.as_ref().is_some_and(|(_, key)| found.changes.contains(key)) {
            continue;
        }
        let how = match &call.callee {
            None => None,
            Some((_, key)) => match found.asks.get(key) {
                Some(how) => Some(how),
                None => continue,
            },
        };
        out.push((call.part, message(call, how)));
    }
    out
}

fn message(call: &InLoop, how: Option<&Asks>) -> Diag {
    let each = call.each.as_ref().map_or("item".to_string(), |n| format!("`{n}`"));
    let name = call.callee.as_ref().map_or("", |(n, _)| n);
    let meant = match call.word.as_str() {
        "for" => format!("for ... in {MEANT}(list) do"),
        method => format!("{MEANT}(list){method}(...)"),
    };
    let meant = format!("if one by one is right here, say so with `{MEANT}` of `luajoon.std`: `{meant}`");
    let (d, dialect) = match how {
        Some(Asks::Batched) => {
            let d = Diag::new(call.at, format!("`{name}` asks one question for each {each} here"));
            let why = format!("`{}` waits for each before the next, so `batched` has nothing to group", call.word);
            return d.note(why).note("call it in `forEach` of `luajoon.std`, which asks once for all").note(meant);
        }
        Some(Asks::Directly(dialect, place)) => {
            let d = Diag::new(call.at, format!("`{name}` asks the database again for each {each}"));
            (d.note(format!("it asks at {place}")), *dialect)
        }
        None => (Diag::new(call.at, format!("this asks the database again for each {each}")), call.dialect),
    };
    let list = match dialect {
        Dialect::Postgres => "= ANY(?)",
        Dialect::Sqlite => "IN (SELECT value FROM json_each(?))",
    };
    d.note(format!("ask once for all before the loop, as with `WHERE id {list}` and a list"))
        .note("or let `batched` make one question of many; `luajoon guide` shows it in \"One question for many\"")
        .note(meant)
}

/// A loop around the code being looked at.
struct Loop {
    /// Its variables.
    vars: Vec<String>,
    /// Everything that is different each time, which includes them.
    differs: HashSet<String>,
    word: String,
    meant: bool,
}

struct Walk<'a> {
    part: usize,
    p: &'a Part<'a>,
    world: &'a World,
    /// What each name in the source is, by where it starts. The last mark is right.
    marks: HashMap<u32, &'a Mark>,
    defs: HashMap<u32, Key>,
    /// Checked SQL by where the call starts and ends, and whether it changes something.
    queries: HashMap<(u32, u32), bool>,
    /// The members of services that tables set, by where the code for each starts.
    gives: HashMap<u32, Key>,
    /// The function being looked at.
    within: Option<Key>,
    loops: Vec<Loop>,
    found: &'a mut Found,
}

impl<'a> Walk<'a> {
    fn new(part: usize, p: &'a Part<'a>, world: &'a World, found: &'a mut Found) -> Walk<'a> {
        let facts = p.facts;
        let key = |(module, at): &(String, Span)| (module.clone(), at.start);
        let defs = facts.marks.iter().filter_map(|m| Some((m.span.start, key(m.def.as_ref()?))));
        let changes = |q: &crate::check::QueryFact| q.uses.iter().any(|u| u.changes);
        Walk {
            part,
            p,
            world,
            marks: facts.marks.iter().map(|m| (m.span.start, m)).collect(),
            defs: defs.collect(),
            queries: facts.queries.iter().map(|q| ((q.span.start, q.span.end), changes(q))).collect(),
            gives: facts.gives.iter().map(|g| (g.body.start, key(&g.member))).collect(),
            within: None,
            loops: Vec::new(),
            found,
        }
    }

    fn module(&mut self) {
        let ast = self.p.ast;
        ast.stats.iter().for_each(|top| self.stat(&top.stat));
    }

    // What asks ------------------------------------------------------------------

    /// Look at the code of a function, which runs when something calls it, and not here.
    fn apart(&mut self, key: Option<Key>, body: impl FnOnce(&mut Self)) {
        let loops = std::mem::take(&mut self.loops);
        let within = std::mem::replace(&mut self.within, key);
        body(self);
        self.within = within;
        self.loops = loops;
    }

    fn place(&self, at: Span) -> String {
        format!("{}:{}", self.p.source.path, at.line)
    }

    fn uses(&mut self, key: Key, at: Span) {
        if let Some(user) = self.within.clone() {
            let place = self.place(at);
            self.found.steps.entry(user.clone()).or_default().push((key.clone(), place));
            self.found.users.entry(key).or_default().push(user);
        }
    }

    /// Note that the function being looked at changes something, or may.
    fn acts(&mut self, at: Span, what: impl Into<String>) {
        if let Some(key) = self.within.clone() {
            let act = Act { what: what.into(), place: self.place(at) };
            self.found.acts.entry(key).or_insert(act);
        }
    }

    /// Note what a call may change that its name alone doesn't say.
    fn may_act(&mut self, e: &Expr, f: &Expr, args: &[Expr]) {
        let ExprKind::Field(base, name) = &f.bare().kind else {
            let sends = self.named(f).is_some_and(|key| key.0 == "luajoon.http") && self.shown(f) != "escape";
            if sends && !args.get(1).is_none_or(only_asks) {
                self.acts(e.span, "asks another server, which may change something there");
            }
            return;
        };
        let mark = self.marks.get(&base.bare().span.start);
        let database = matches!(mark.map(|m| &m.what), Some(What::Type(TypeDef::Service(id)))
            if self.world.services[*id as usize].schema.is_some());
        if name.s == "admin" && database {
            return self.acts(e.span, "has the admin pages, which change the database");
        }
        let Some((_, changes)) = self.sql(e, f, args) else { return };
        if changes {
            return self.acts(e.span, "changes a database");
        }
        // Checked SQL is known. The rest can still hide a change.
        if self.queries.contains_key(&(e.span.start, e.span.end)) {
            return;
        }
        let hides = match args.first().map(|a| &a.bare().kind) {
            Some(ExprKind::Str(sql)) => {
                let sql = sql.to_lowercase();
                let mut words = sql.split(|c: char| !c.is_alphanumeric() && c != '_');
                words.any(|w| ["insert", "update", "delete", "merge", "into"].contains(&w))
            }
            _ => true,
        };
        if hides {
            self.acts(e.span, "runs SQL that may change a database");
        }
    }

    /// The function that this names, if it is one.
    fn named(&self, e: &Expr) -> Option<Key> {
        let at = match &e.bare().kind {
            ExprKind::Name(_) => e.bare().span,
            ExprKind::Field(_, name) => name.span,
            _ => return None,
        };
        self.defs.get(&at.start).cloned()
    }

    fn is_std(&self, f: &Expr, names: &[&str]) -> bool {
        let ExprKind::Name(_) = &f.bare().kind else { return false };
        let mark = self.marks.get(&f.bare().span.start);
        mark.is_some_and(|m| names.contains(&m.name.as_str()) && m.def.as_ref().is_some_and(|(m, _)| m == STD))
    }

    /// Whether a call runs SQL itself, in which dialect, and whether that changes something.
    fn sql(&self, e: &Expr, f: &Expr, args: &[Expr]) -> Option<(Dialect, bool)> {
        let ExprKind::Field(base, name) = &f.bare().kind else { return None };
        let of = self.marks.get(&base.bare().span.start).and_then(|m| match &m.what {
            What::Type(TypeDef::Service(id)) | What::Variable(Ty::Svc(id)) => Some(&self.world.services[*id as usize]),
            _ => None,
        });
        let declared = of.and_then(|d| d.schema.as_ref()).map(|s| s.dialect);
        if let Some(changes) = self.queries.get(&(e.span.start, e.span.end)) {
            return Some((declared?, *changes || name.s == "execute"));
        }
        let library = match self.defs.get(&name.span.start).map(|(module, _)| module.as_str()) {
            Some("luajoon.sqlite") => Some(Dialect::Sqlite),
            Some("luajoon.postgres") => Some(Dialect::Postgres),
            _ => None,
        };
        let dialect = match name.s.as_str() {
            "query" => library?,
            "execute" | "script" => return Some((library?, true)),
            "unchecked" => declared?,
            _ => return None,
        };
        let changes = match args.first().map(|a| &a.bare().kind) {
            Some(ExprKind::Str(sql)) => {
                let sql = sql.trim_start_matches(|c: char| !c.is_alphabetic()).to_lowercase();
                !["select", "with", "values"].iter().any(|word| sql.starts_with(word))
            }
            _ => false,
        };
        Some((dialect, changes))
    }

    /// Whether what a loop goes over says that it is meant, also as in `oneByOne(posts):filter(f)`.
    fn is_meant(&self, e: &Expr) -> bool {
        match &e.called().kind {
            // What comes through a channel isn't there at once, so nothing could ask for all of it.
            ExprKind::Method(_, name, ..)
                if self.defs.get(&name.span.start).is_some_and(|(module, _)| module == "luajoon.channels") =>
            {
                true
            }
            ExprKind::Method(base, ..) => self.is_meant(base),
            ExprKind::Call(f, args) => match (&f.kind, args.as_slice()) {
                (ExprKind::Name(n), [list]) if matches!(n.as_str(), "ipairs" | "pairs") => self.is_meant(list),
                _ => self.is_std(f, &[MEANT]),
            },
            _ => false,
        }
    }

    /// Note something in a loop that asks, or may. `mentions` has the names in it.
    fn in_loop(&mut self, at: Span, callee: Option<(String, Key)>, dialect: Dialect, mentions: &HashSet<String>) {
        let differs = |l: &&Loop| l.differs.iter().any(|n| mentions.contains(n));
        let Some(l) = self.loops.iter().rev().find(differs) else { return };
        if l.meant {
            return;
        }
        let each = l.vars.iter().find(|v| mentions.contains(*v)).or(l.vars.last()).cloned();
        self.found.calls.push(InLoop { part: self.part, at, callee, dialect, each, word: l.word.clone() });
    }

    fn shown(&self, f: &Expr) -> String {
        let text = self.p.source.text.get(f.span.start as usize..f.span.end as usize).unwrap_or("");
        match &f.kind {
            ExprKind::Field(_, name) if text.contains('\n') => name.s.clone(),
            _ => text.to_string(),
        }
    }

    fn asks(&mut self, e: &Expr, dialect: Dialect) {
        if let Some(key) = self.within.clone() {
            let place = format!("{}:{}", self.p.source.path, e.span.line);
            self.found.asks.entry(key).or_insert(Asks::Directly(dialect, place));
        }
        self.in_loop(e.span, None, dialect, &Scan::expr(e).names);
    }

    fn call(&mut self, e: &Expr, f: &Expr, args: &[Expr]) {
        self.may_act(e, f, args);
        if let Some((dialect, changes)) = self.sql(e, f, args) {
            if changes {
                self.found.changes.extend(self.within.clone());
            } else {
                self.asks(e, dialect);
            }
        } else if let Some(key) = self.named(f) {
            self.uses(key.clone(), e.span);
            if !self.loops.is_empty() {
                let mentions = Scan::expr(e).names;
                self.in_loop(e.span, Some((self.shown(f), key)), Dialect::Sqlite, &mentions);
            }
        }
        self.expr(f);
        let together = self.is_std(f, TOGETHER);
        self.args(args, !together);
    }

    fn method(&mut self, e: &Expr, base: &Expr, name: &Name, args: &[Expr]) {
        self.expr(base);
        if self.p.lists.contains_key(&e.id) {
            if EACH.contains(&name.s.as_str()) && !is_short(base) {
                return self.each(base, name, args);
            }
            return self.args(args, true);
        }
        let key = self.defs.get(&name.span.start).cloned();
        // A cache asks only for what it doesn't have yet.
        let kept = name.s == "load" && key.as_ref().is_some_and(|(m, _)| m == "luajoon.collections");
        if let Some(key) = key {
            self.uses(key.clone(), e.span);
            if !self.loops.is_empty() {
                let mentions = Scan::expr(e).names;
                self.in_loop(e.span, Some((name.s.clone(), key)), Dialect::Sqlite, &mentions);
            }
        }
        self.args(args, !kept);
    }

    /// `posts:map(f)`, which calls `f` for one after the other.
    fn each(&mut self, base: &Expr, name: &Name, args: &[Expr]) {
        for a in args {
            let word = format!(":{}", name.s);
            let meant = self.is_meant(base);
            if let ExprKind::Fn(def) = &a.bare().kind {
                let vars: Vec<String> = def.params.iter().map(|p| p.name.s.clone()).collect();
                self.bind(&vars, &[base]);
                self.loops.push(Loop { differs: vars.iter().cloned().collect(), vars, word, meant });
                self.body(def);
                self.loops.pop();
            } else if let Some(key) = self.named(a) {
                self.uses(key.clone(), a.span);
                if !meant {
                    let callee = Some((self.shown(a), key));
                    let (part, dialect) = (self.part, Dialect::Sqlite);
                    self.found.calls.push(InLoop { part, at: a.span, callee, dialect, each: None, word });
                }
            } else {
                self.expr(a);
            }
        }
    }

    /// What a call is given. Unless `now`, functions there don't run one after the other.
    fn args(&mut self, args: &[Expr], now: bool) {
        for a in args {
            match &a.bare().kind {
                ExprKind::Fn(def) if now => self.body(def),
                ExprKind::Fn(def) => {
                    let within = self.within.clone();
                    self.apart(within, |w| w.body(def));
                }
                _ => {
                    // It will probably be called.
                    if let Some(key) = self.named(a) {
                        self.uses(key, a.span);
                    }
                    self.expr(a);
                }
            }
        }
    }

    // The code -------------------------------------------------------------------

    /// These names now stand for something made of `from`, so they differ where that does.
    fn bind(&mut self, names: &[String], from: &[&Expr]) {
        if self.loops.is_empty() {
            return;
        }
        let mentions: HashSet<String> = from.iter().flat_map(|e| Scan::expr(e).names).collect();
        for l in &mut self.loops {
            if l.differs.iter().any(|n| mentions.contains(n)) {
                l.differs.extend(names.iter().cloned());
            }
        }
    }

    fn body(&mut self, def: &FnDef) {
        def.params.iter().filter_map(|p| p.default.as_ref()).for_each(|e| self.expr(e));
        match &def.body {
            FnBody::Block(b) => self.block(b),
            FnBody::Expr(e) => self.expr(e),
        }
    }

    fn block(&mut self, b: &Block) {
        b.stats.iter().for_each(|st| self.stat(st));
    }

    fn key(&self, name: &Name) -> Key {
        (self.p.name.to_string(), name.span.start)
    }

    /// A `for` loop, if it may go around often and always to the end.
    fn for_loop(&mut self, vars: Vec<String>, over: &[&Expr], short: bool, body: &Block) {
        self.bind(&vars, over);
        let scan = Scan::block(body);
        if short || scan.returns || scan.breaks {
            return self.block(body);
        }
        let differs = vars.iter().cloned().collect();
        self.loops.push(Loop { vars, differs, word: "for".into(), meant: over.iter().any(|e| self.is_meant(e)) });
        self.block(body);
        self.loops.pop();
    }

    fn stat(&mut self, st: &Stat) {
        match &st.kind {
            StatKind::Local(names, values) => {
                let all: Vec<String> = names.iter().map(|(n, _)| n.s.clone()).collect();
                self.bind(&all, &values.iter().collect::<Vec<_>>());
                if let ([(name, _)], [value]) = (names.as_slice(), values.as_slice()) {
                    let key = self.key(name);
                    match &value.bare().kind {
                        ExprKind::Fn(def) => return self.apart(Some(key), |w| w.body(def)),
                        ExprKind::Call(f, args) if self.is_std(f, &["batched"]) => {
                            self.found.asks.insert(key.clone(), Asks::Batched);
                            return self.apart(Some(key), |w| w.args(args, false));
                        }
                        _ => {}
                    }
                }
                values.iter().for_each(|e| self.expr(e));
            }
            StatKind::Assign(targets, values) => {
                let set = targets.iter().filter_map(|t| match &t.kind {
                    ExprKind::Name(n) => Some(n.clone()),
                    _ => None,
                });
                self.bind(&set.collect::<Vec<_>>(), &values.iter().collect::<Vec<_>>());
                targets.iter().chain(values).for_each(|e| self.expr(e));
            }
            StatKind::Expr(e) => self.expr(e),
            StatKind::Do(b) => self.block(b),
            StatKind::While(cond, b) | StatKind::Repeat(b, cond) => {
                self.expr(cond);
                self.block(b);
            }
            StatKind::If(arms, other) => {
                for (cond, b) in arms {
                    self.expr(cond);
                    self.block(b);
                }
                other.iter().for_each(|b| self.block(b));
            }
            StatKind::NumFor(name, bounds, body) => {
                bounds.iter().for_each(|e| self.expr(e));
                let short = bounds.iter().all(|e| Scan::expr(e).names.is_empty() && !e.is_call());
                self.for_loop(vec![name.s.clone()], &bounds.iter().collect::<Vec<_>>(), short, body);
            }
            StatKind::GenFor(names, iter, body) => {
                self.expr(iter);
                let vars = names.iter().map(|n| n.s.clone()).collect();
                self.for_loop(vars, &[iter], is_short(iter), body);
            }
            StatKind::Fn(def) => {
                let key = def.name.as_ref().map(|n| self.key(n));
                self.apart(key, |w| w.body(def));
            }
            StatKind::Provide(given, b) => {
                given.iter().for_each(|g| self.expr(g.expr()));
                self.block(b);
            }
            StatKind::Return(values) => values.iter().for_each(|e| self.expr(e)),
            StatKind::Break | StatKind::Continue => {}
        }
    }

    fn item(&mut self, value: &Expr) {
        let Some(member) = self.gives.get(&value.span.start).cloned() else { return self.expr(value) };
        self.apart(Some(member), |w| match (&value.bare().kind, w.named(value)) {
            (ExprKind::Fn(def), _) => w.body(def),
            (_, Some(key)) => w.uses(key, value.span),
            _ => w.expr(value),
        });
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Num(_) | ExprKind::Str(_) | ExprKind::Name(_) => {}
            ExprKind::Paren(a)
            | ExprKind::Field(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Fail(a)
            | ExprKind::Try(a)
            | ExprKind::Cast(a, _)
            | ExprKind::Spread(a) => self.expr(a),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) | ExprKind::Expect(a, b) => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Call(f, args) => self.call(e, f, args),
            ExprKind::Method(base, name, args) => self.method(e, base, name, args),
            ExprKind::Table(items) | ExprKind::Construct(_, items) => {
                for item in items {
                    if let Item::Keyed(k, _) = item {
                        self.expr(k);
                    }
                    self.item(item.value());
                }
            }
            ExprKind::Match(subject, cases) => {
                self.expr(subject);
                for c in cases {
                    let more: &[Name] = if let Pattern::Ok(more) = &c.look.pattern { more } else { &[] };
                    let names: Vec<String> = c.look.names().into_iter().chain(more).map(|n| n.s.clone()).collect();
                    self.bind(&names, &[subject]);
                    c.guard.iter().for_each(|e| self.expr(e));
                    match &c.body {
                        CaseBody::Expr(e) => self.expr(e),
                        CaseBody::Block(b) => self.block(b),
                    }
                }
            }
            ExprKind::Route(req, arms) => {
                self.expr(req);
                for a in arms {
                    let Some(route) = &a.route else {
                        self.expr(&a.body);
                        continue;
                    };
                    // Each line is like a function, so that `prefetch` counts only for its own.
                    let key = (self.p.name.to_string(), route.path_span.start);
                    self.uses(key.clone(), route.path_span);
                    if let Some(word) = a.prefetch {
                        self.found.early.push(Early { part: self.part, word, key: key.clone() });
                    }
                    self.apart(Some(key), |w| w.expr(&a.body));
                }
            }
            ExprKind::Html(parts) => {
                for part in parts {
                    if let crate::ast::Part::Hole(_, e) = part {
                        self.expr(e);
                    }
                }
            }
            ExprKind::Text(parts) => {
                for part in parts {
                    if let TextPart::Value(e) = part {
                        self.expr(e);
                    }
                }
            }
            // It may be called anywhere, but most likely by whoever gets it from here.
            ExprKind::Fn(def) | ExprKind::Layer(_, def) => {
                let within = self.within.clone();
                self.apart(within, |w| w.body(def));
            }
            ExprKind::Cookie(c) => c.start.iter().chain(&c.domain).for_each(|e| self.expr(e)),
            ExprKind::Layers(all) => all.iter().for_each(|e| self.expr(e)),
        }
    }
}

/// Whether these options of `fetch` are written out, and only ask for something.
fn only_asks(options: &Expr) -> bool {
    let (ExprKind::Table(items) | ExprKind::Construct(_, items)) = &options.bare().kind else { return false };
    items.iter().all(|item| match item {
        Item::Named(name, value) if name.s == "method" => {
            matches!(&value.bare().kind, ExprKind::Str(m) if ["GET", "HEAD", "QUERY"].iter().any(|safe| m[1..].starts_with(safe)))
        }
        Item::Named(..) => true,
        _ => false,
    })
}

/// Whether this is a list that is written out, so that it never gets long.
fn is_short(e: &Expr) -> bool {
    match &e.bare().kind {
        ExprKind::Table(items) => {
            !items.iter().any(|i| matches!(i, Item::Copy(_) | Item::Pos(Expr { kind: ExprKind::Spread(_), .. })))
        }
        ExprKind::Call(f, args) => {
            matches!((&f.kind, args.as_slice()), (ExprKind::Name(n), [list]) if matches!(n.as_str(), "ipairs" | "pairs") && is_short(list))
        }
        _ => false,
    }
}
