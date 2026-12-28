//! `cached fn card(title: string): Picture`: keeps its answers, and gives the same one for the
//! same arguments. That is only right if nothing else decides the answer, so this follows
//! everything that such a function uses, also in other modules.
//!
//! Each module leaves behind what its functions use and which of its variables can change.
//! What Lua or Rust does can't be seen, so there `pure` in the declaration says it.

use std::collections::{HashMap, HashSet, VecDeque};

use super::{top_names, Checker, TypeDef, VarKind};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::types::*;

/// A record that contains itself with other type parameters each time never ends.
const MAX_SAME: usize = 50;

/// A module and where something is defined in it.
type At = (String, Span);

/// What a function or variable at the top level of a module is for a cached function.
#[derive(Clone, Debug)]
pub struct Nature {
    name: String,
    kind: Kind,
}

#[derive(Clone, Debug)]
enum Kind {
    /// It never changes, or its answer follows from what it is given.
    Pure,
    /// LuaJoon code, with what it uses and where.
    Code(Vec<(Span, At)>),
    /// Lua or Rust, without `pure`.
    Unmarked,
    /// The program assigns to it.
    Assigned,
    /// A table that some code could change.
    Table,
    /// Not data, and not a function that was written there.
    Made,
    Database,
}

impl Nature {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether this is Lua or Rust that nobody has called `pure`.
    pub fn is_unmarked(&self) -> bool {
        matches!(self.kind, Kind::Unmarked)
    }
}

impl Checker<'_> {
    /// Note what an `extern module` says about one of its members.
    pub(super) fn note_declared(&mut self, name: &Name, pure: bool) {
        let kind = if pure { Kind::Pure } else { Kind::Unmarked };
        self.note_nature(name, kind);
    }

    fn note_nature(&mut self, name: &Name, kind: Kind) {
        let nature = Nature { name: name.s.replace(':', "."), kind };
        self.world.natures.insert((self.module.clone(), name.span), nature);
    }

    /// Note what this module's functions and variables are.
    pub(super) fn note_natures(&mut self, ast: &Module) {
        for d in &ast.types {
            if let TypeDeclKind::Database(_) = d.kind {
                self.note_nature(&d.name, Kind::Database);
            }
        }
        self.note_converters();

        // Everything that the code uses, in the order of the source.
        let marks = self.facts.marks.iter().filter_map(|m| Some((m.span, m.def.clone()?)));
        let mut uses: Vec<(Span, At)> = marks.chain(self.facts.views.iter().cloned()).collect();
        for (span, t) in self.facts.made.clone() {
            let mut found = Vec::new();
            self.converters(&t, &mut Vec::new(), &mut found);
            uses.extend(found.into_iter().map(|at| (span, at)));
        }
        uses.sort_by_key(|(span, _)| *span);
        for top in &ast.stats {
            let inside = |at: &Span| at.start >= top.stat.span.start && at.end <= top.stat.span.end;
            let from = uses.partition_point(|(at, _)| at.start < top.stat.span.start);
            let code = || {
                let near = uses[from..].iter().take_while(|(at, _)| at.start < top.stat.span.end);
                Kind::Code(near.filter(|(at, _)| inside(at)).cloned().collect())
            };
            for name in top_names(&top.stat) {
                let Some(id) = self.find_var(&name.s) else { continue };
                let kind = match &top.stat.kind {
                    StatKind::Fn(_) => code(),
                    _ if self.changed.contains(&id) => Kind::Assigned,
                    StatKind::Local(_, values) => {
                        let ty = self.var_ty(id);
                        match values.as_slice() {
                            [v] if matches!(v.bare().kind, ExprKind::Fn(_)) => code(),
                            _ if self.not_data(&ty).is_some() => Kind::Made,
                            // A `local` can be another name for a list that does change.
                            _ if self.is_fixed(&ty, top.early, &mut Vec::new()) => Kind::Pure,
                            _ => Kind::Table,
                        }
                    }
                    _ => continue,
                };
                self.note_nature(name, kind);
            }
        }
    }

    /// Note the functions that check the fields of each record, or convert it.
    fn note_converters(&mut self) {
        let checks = self.notes.checks.iter().map(|(record, _, f)| (record, f));
        let derives = self.notes.with.iter().map(|(record, f, _)| (record, f));
        let all: Vec<(String, String)> = checks.chain(derives).map(|(r, f)| (r.clone(), f.clone())).collect();
        for (record, function) in all {
            let (Some(TypeDef::Record(id)), Some(var)) = (self.types.get(&record), self.find_var(&function)) else {
                continue;
            };
            let at = match self.vars[var].kind {
                VarKind::Import => self.places.get(&function).cloned(),
                _ => Some((self.module.clone(), self.vars[var].span)),
            };
            self.world.converters.entry(*id).or_default().extend(at);
        }
    }

    /// The functions that may run when a value of type `t` is made from a table or text.
    fn converters(&self, t: &Ty, seen: &mut Vec<Ty>, out: &mut Vec<At>) {
        match t {
            Ty::Opt(t) | Ty::Array(t) | Ty::Read(t) | Ty::Map(_, t) => self.converters(t, seen, out),
            Ty::Union(all) => all.iter().for_each(|(id, args)| self.converters(&Ty::Rec(*id, args.clone()), seen, out)),
            Ty::Fn(f) => f.rets.iter().for_each(|t| self.converters(t, seen, out)),
            Ty::Rec(id, _) if !seen.contains(t) && seen.len() < MAX_SAME => {
                seen.push(t.clone());
                let decl = &self.world.records[*id as usize];
                if decl.derives("Text") && !decl.native {
                    let places = ["fromText", "toText"].iter().filter_map(|n| decl.places.get(*n));
                    out.extend(places.map(|at| (decl.module.clone(), *at)));
                }
                out.extend(self.world.converters.get(id).into_iter().flatten().cloned());
                self.fields_of(t).iter().for_each(|(_, t)| self.converters(t, seen, out));
            }
            _ => {}
        }
    }

    // Types ---------------------------------------------------------------------------------

    fn is_time(&self, record: u32) -> bool {
        let types = self.modules.get("luajoon.time").map(|m| &m.types);
        ["Date", "Time", "Zone"]
            .iter()
            .any(|n| matches!(types.and_then(|t| t.get(*n)), Some(TypeDef::Record(id)) if *id == record))
    }

    /// Why a value of this type can't be compared and copied, or `None` if it can.
    fn not_data(&self, t: &Ty) -> Option<String> {
        self.not_data_in(&self.apply(t), &mut Vec::new())
    }

    fn not_data_in(&self, t: &Ty, seen: &mut Vec<Ty>) -> Option<String> {
        match t {
            Ty::Nil | Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Texts(_) | Ty::New(..) => None,
            Ty::Never | Ty::Bad | Ty::EmptyTable => None,
            Ty::Opt(t) | Ty::Array(t) | Ty::Read(t) => self.not_data_in(t, seen),
            Ty::Map(k, v) => self.not_data_in(k, seen).or_else(|| self.not_data_in(v, seen)),
            Ty::Union(all) => all.iter().find_map(|(id, args)| self.not_data_in(&Ty::Rec(*id, args.clone()), seen)),
            Ty::Errs(..) => self.fields_of(t).iter().find_map(|(_, t)| self.not_data_in(t, seen)),
            Ty::Rec(id, _) if self.is_time(*id) || self.is_html(*id) => None,
            Ty::Rec(id, _) if self.is_secret(*id) => Some("a `Secret` shouldn't stay in memory like this".into()),
            Ty::Rec(id, _) => {
                if seen.contains(t) || seen.len() > MAX_SAME {
                    return None;
                }
                seen.push(t.clone());
                let decl = &self.world.records[*id as usize];
                let hidden = decl.fields.is_empty() || decl.fields.iter().any(|(_, t)| *t == Ty::Never);
                if decl.interface {
                    Some(format!("any record could be behind the interface `{}`", decl.name))
                } else if decl.native && (hidden || decl.has_own_methods()) {
                    Some(format!("a `{}` holds more than the compiler can see", decl.name))
                } else {
                    self.fields_of(t).iter().find_map(|(_, t)| self.not_data_in(t, seen))
                }
            }
            Ty::Fn(_) => Some("a function can't be compared with another one".into()),
            Ty::Unknown => Some("an `unknown` can be anything, also a function".into()),
            Ty::Svc(_) | Ty::Layer(_) => Some(format!("`{}` isn't data", self.world.show(t))),
            Ty::Var(_) | Ty::Infer(_) => Some("it could be anything, also a function".into()),
        }
    }

    /// Whether nobody can change a value of this type, not even inside. `own`: no other name
    /// has it, so that what `read` says holds.
    fn is_fixed(&self, t: &Ty, own: bool, seen: &mut Vec<Ty>) -> bool {
        match t {
            Ty::Nil | Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Texts(_) | Ty::New(..) | Ty::Never | Ty::Bad => true,
            Ty::Opt(t) => self.is_fixed(t, own, seen),
            Ty::Read(t) => {
                own && match &**t {
                    Ty::Array(t) | Ty::Map(_, t) => self.is_fixed(t, own, seen),
                    t => self.is_fixed(t, own, seen),
                }
            }
            Ty::Union(all) => all.iter().all(|(id, args)| self.is_fixed(&Ty::Rec(*id, args.clone()), own, seen)),
            Ty::Rec(id, _) => {
                if self.is_time(*id) || self.is_html(*id) || seen.contains(t) {
                    return true;
                }
                seen.push(t.clone());
                let decl = &self.world.records[*id as usize];
                seen.len() <= MAX_SAME
                    && !decl.native
                    && decl.fields.iter().all(|(n, _)| decl.reads(n))
                    && self.fields_of(t).iter().all(|(_, t)| self.is_fixed(t, own, seen))
            }
            _ => false,
        }
    }

    // Checks --------------------------------------------------------------------------------

    pub(super) fn check_cached(&mut self, stats: &[TopStat]) {
        for top in stats {
            let StatKind::Fn(def) = &top.stat.kind else { continue };
            let (Some(cached), Some(name)) = (def.cached, &def.name) else { continue };
            let Some(Ty::Fn(f)) = self.find_var(&name.s).map(|id| self.var_ty(id)) else { continue };
            let fixed = f.rets.iter().all(|t| self.is_fixed(t, true, &mut Vec::new()));
            self.notes.cached.insert(def.span.start, (fixed, f.eff.fiber));
            // One message after another would only say more of the same.
            let _ = self.check_shape(def, name, cached.span, &f) && self.check_reach(name);
        }
    }

    /// Look at the signature. Returns false after a message.
    fn check_shape(&mut self, def: &FnDef, name: &Name, word: Span, f: &FnTy) -> bool {
        if name.s == "main" {
            let d = Diag::new(word, "`main` can't be `cached`");
            self.report(d.note("it starts the program and gives no answer to keep"));
            return false;
        }
        if let Some(g) = def.generics.first() {
            let msg = format!("a cached function can't have type parameters, such as `{}`", g.name.s);
            self.report(Diag::new(g.name.span, msg).note("what it is given must be data; write a type for it"));
            return false;
        }
        if f.rets.is_empty() {
            let d = Diag::new(name.span, format!("`{}` can't be `cached`, because it returns nothing", name.s));
            self.report(d.note("there is no answer to keep, and what it does would only happen the first time"));
            return false;
        }
        let params = def.params.iter().zip(&f.params).map(|(p, t)| (p, t.clone()));
        let rest = def.rest.iter().zip(&f.variadic).map(|(p, t)| (p, t.clone()));
        for (p, t) in params.chain(rest).collect::<Vec<_>>() {
            let Some(why) = self.not_data(&t) else { continue };
            // `self` has no type of its own to point at, but its span is that of the record.
            let at = p.ty.as_ref().map_or(p.name.span, |t| t.span);
            let msg = format!("a cached function can't take a `{}`, because {why}", self.world.show(&t));
            self.report(Diag::new(at, msg).note("its answers are found by what it was given, so that must be data"));
            return false;
        }
        for (i, t) in f.rets.iter().enumerate() {
            let Some(why) = self.not_data(t) else { continue };
            let at = def.sig.ret.as_ref().filter(|_| i == 0).map_or(name.span, |t| t.span);
            let msg = format!("the answer `{}` can't be kept, because {why}", self.world.show(t));
            self.report(Diag::new(at, msg).note("a cached function gives data, such as text, a list or a record"));
            return false;
        }
        if let Some(id) = f.eff.svcs.first() {
            let service = &self.world.services[*id as usize].name;
            let msg = format!("`{}` can't be `cached`, because it needs the service `{service}`", name.s);
            let note = "what a service gives can change; use it outside, and pass what this function needs from it";
            let at = def.sig.services.iter().flatten().find(|n| n.s == *service).map_or(name.span, |n| n.span);
            self.report(Diag::new(at, msg).note(note));
            return false;
        }
        true
    }

    /// Follow all that a cached function uses to what can change its answer.
    fn check_reach(&mut self, name: &Name) -> bool {
        let start: At = (self.module.clone(), name.span);
        // Which one led to each, and where in this function that began.
        let mut from: HashMap<At, (At, Span)> = HashMap::new();
        let mut seen: HashSet<At> = HashSet::from([start.clone()]);
        let mut open = VecDeque::from([start.clone()]);
        let mut found = Vec::new();
        while let Some(at) = open.pop_front() {
            let Some(nature) = self.world.natures.get(&at) else { continue };
            let uses = match &nature.kind {
                Kind::Pure => continue,
                Kind::Code(uses) => uses,
                _ => {
                    found.push(at);
                    continue;
                }
            };
            for (span, to) in uses {
                if seen.insert(to.clone()) {
                    let first = if at == start { *span } else { from[&at].1 };
                    from.insert(to.clone(), (at.clone(), first));
                    open.push_back(to.clone());
                }
            }
        }
        for at in &found {
            let mut between = Vec::new();
            let (mut last, first) = from[at].clone();
            while last != start {
                between.push(format!("`{}`", self.world.natures[&last].name));
                last = from[&last].0.clone();
            }
            between.reverse();
            let nature = &self.world.natures[at];
            let (what, note) = explain(&at.0, nature);
            let by = match between.len() {
                0 => "it".to_string(),
                _ => format!("{}, which it uses,", between[between.len() - 1]),
            };
            let msg = format!("`{}` can't be `cached`, because {by} {what}", name.s);
            let mut d = Diag::new(first, msg);
            if between.len() > 1 {
                d = d.note(format!("it gets there through {}", between.join(", ")));
            }
            self.report(d.note(note));
        }
        found.is_empty()
    }
}

/// What a cached function does with something that it can't use, and what to do instead.
fn explain(module: &str, nature: &Nature) -> (String, String) {
    let name = &nature.name;
    let outside = |what: &str| format!("get {what} outside, and pass it as an argument");
    match nature.kind {
        Kind::Assigned => {
            (format!("reads `{name}`, which can change"), "read it outside, and pass its value as an argument".into())
        }
        Kind::Table => (
            format!("reads the table `{name}`, which can change"),
            "pass it as an argument, or make it a `const` with a type that is `read` all the way in, such as \
             `const names: read string[] = { ... }`"
                .into(),
        ),
        Kind::Made => (format!("uses `{name}`, which can hold something that changes"), outside("what it gives")),
        Kind::Database => (format!("uses the database `{name}`, which can change"), outside("the rows")),
        Kind::Pure | Kind::Code(_) => unreachable!("these are fine"),
        Kind::Unmarked => {
            let library = module.starts_with("luajoon.") || ["_G", "math", "os", "io"].contains(&module);
            match (module, name.as_str()) {
                ("os", "clock" | "date" | "time") | ("luajoon.time", _) => {
                    (format!("calls `{name}`, which reads the clock"), outside("the time"))
                }
                ("math", _) | ("luajoon.auth", "randomToken" | "hashPassword") => {
                    (format!("calls `{name}`, which is random"), outside("what is random"))
                }
                ("_G", "print") | ("io", "write") | ("luajoon.log", _) => (
                    format!("calls `{name}`, which would only happen the first time"),
                    "a kept answer comes without running the function; do this where it is called".into(),
                ),
                _ if library => (format!("depends on `{name}`, which isn't `pure`"), outside("what it gives")),
                _ => {
                    let how = match module == "native" || module.starts_with("native.") {
                        true => "write `/// luajoon: pure` above it in Rust".to_string(),
                        false => format!("write `pure fn {name}` where `extern module \"{module}\"` declares it"),
                    };
                    (
                        format!("depends on `{name}`, and the compiler can't see what that does"),
                        format!("if its answer only depends on what it is given, {how}"),
                    )
                }
            }
        }
    }
}
