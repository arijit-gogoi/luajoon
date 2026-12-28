//! What checks such as `if p.x ~= nil` tell about variables and their fields.
//!
//! A check on a variable lasts until something assigns to it. A field can also be
//! changed through another name for the same table, so a check on one ends with an
//! assignment to any field of that name, and with a call, unless it is of one of
//! Lua's own functions, which don't run the program's code.
//!
//! Entries such as `groups[name]` count like fields. Two keys can be equal, so any
//! entry that is set ends the checks on all of them, and so does `table.insert` for
//! those of lists.
//!
//! A field declared with `read` can't change, so a check on it lasts as long as one on
//! the variable.

use std::collections::{BTreeMap, HashSet};

use super::expr::{describe, unwrap_parens, Value};
use super::{Checker, TypeDef, AMBIENT};
use crate::ast::*;
use crate::diag::Span;
use crate::lexer::unquote;
use crate::scan::Scan;
use crate::types::*;

/// A variable, or a field or entry inside one, such as `p.owner.name` or `all[id]`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(super) struct Path {
    var: usize,
    fields: Vec<Step>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Step {
    Field(String),
    /// `[1]`
    Num(String),
    /// `[id]`, with a variable or field as the key.
    Key(Path),
}

impl Path {
    fn starts_with(&self, other: &Path) -> bool {
        self.var == other.var && self.fields.starts_with(&other.fields)
    }

    /// Whether the variable is in this path, also as a key.
    fn mentions(&self, var: usize) -> bool {
        self.var == var || self.fields.iter().any(|s| matches!(s, Step::Key(k) if k.mentions(var)))
    }

    /// Whether this path or a key in it goes through a field of that name.
    fn has_field(&self, name: &str) -> bool {
        self.fields.iter().any(|s| match s {
            Step::Field(f) => f == name,
            Step::Num(_) => false,
            Step::Key(k) => k.has_field(name),
        })
    }

    /// Whether this path or a key in it goes through an entry that `which` picks, by
    /// the path up to and including it.
    fn has_entry(&self, which: &impl Fn(&Path) -> bool) -> bool {
        self.fields.iter().enumerate().any(|(i, s)| {
            let here = || which(&Path { var: self.var, fields: self.fields[..=i].to_vec() });
            match s {
                Step::Field(_) => false,
                Step::Num(_) => here(),
                Step::Key(k) => here() || k.has_entry(which),
            }
        })
    }
}

/// Why a check on a field no longer counts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Lost {
    /// By this call or assignment.
    Changed(Span),
    /// In this function, which may run later.
    Later(Span),
}

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    /// What has a narrower type than declared for now.
    narrow: BTreeMap<Path, Ty>,
    /// Fields that had one, for messages.
    lost: BTreeMap<Path, Lost>,
    pub(super) reachable: bool,
}

impl State {
    pub(super) fn start() -> State {
        State { reachable: true, ..State::default() }
    }

    /// Where nothing gets to, until it is merged with another.
    pub(super) fn unreached(&self) -> State {
        State { reachable: false, ..self.clone() }
    }

    /// Forget the fields that `which` picks.
    fn lose(&mut self, why: Lost, which: impl Fn(&Path) -> bool) {
        let gone: Vec<Path> = self.narrow.keys().filter(|p| !p.fields.is_empty() && which(p)).cloned().collect();
        for path in gone {
            self.narrow.remove(&path);
            self.lost.insert(path, why);
        }
    }

    /// Forget a variable that gets a new value, and its fields.
    fn forget(&mut self, var: usize) {
        self.narrow.retain(|p, _| !p.mentions(var));
        self.lost.retain(|p, _| !p.mentions(var));
    }
}

/// Whether a path, or a key in it, goes through one of these entries of maps.
fn goes_through(path: &Path, maps: &HashSet<Path>) -> bool {
    let key = |s: &Step| matches!(s, Step::Key(k) if goes_through(k, maps));
    maps.iter().any(|m| path.starts_with(m)) || path.fields.iter().any(key)
}

/// Lua's own functions that change a list and call nothing.
fn moves_entries(name: &str) -> bool {
    matches!(name, "table.insert" | "table.remove" | "table.sort")
}

impl Checker<'_> {
    /// The variable, field or entry an expression names, if checks on it can be remembered.
    pub(super) fn path(&self, e: &Expr) -> Option<Path> {
        match &unwrap_parens(e).kind {
            ExprKind::Name(n) => self.find_var(n).map(|var| Path { var, fields: Vec::new() }),
            ExprKind::Field(base, name) => {
                let mut path = self.path(base)?;
                path.fields.push(Step::Field(name.s.clone()));
                Some(path)
            }
            ExprKind::Index(base, index) => {
                let mut path = self.path(base)?;
                path.fields.push(match &unwrap_parens(index).kind {
                    // `t["a"]` is `t.a`.
                    ExprKind::Str(raw) => Step::Field(unquote(raw).0),
                    ExprKind::Num(n) => Step::Num(n.clone()),
                    _ => {
                        let key = self.path(index)?;
                        if self.vars[key.var].no_narrow {
                            return None;
                        }
                        Step::Key(key)
                    }
                });
                Some(path)
            }
            _ => None,
        }
    }

    /// The variable's type here, taking earlier checks into account.
    pub(super) fn var_ty(&self, id: usize) -> Ty {
        let path = Path { var: id, fields: Vec::new() };
        self.state.narrow.get(&path).unwrap_or(&self.vars[id].ty).clone()
    }

    /// The same for a field, whose declared type is `ty`.
    pub(super) fn field_ty(&mut self, e: &Expr, in_map: bool, ty: Ty) -> Ty {
        let Some(path) = self.path(e) else { return ty };
        if let Some(t) = self.state.narrow.get(&path) {
            return t.clone();
        }
        if let (true, Some(why)) = (ty.accepts_nil(), self.state.lost.get(&path)) {
            self.lost_at.insert(e.span, *why);
        }
        if in_map {
            self.map_fields.insert(path);
        }
        ty
    }

    /// Note whether a field can change after its record is made.
    pub(super) fn see_fixed(&mut self, e: &Expr, base: &Expr, of: &Ty, name: &str) {
        let (Some(path), Some(inner)) = (self.path(e), self.path(base)) else { return };
        let all = of.members();
        // Through an interface, the record behind it may still allow it.
        let fixed = |(id, _): &(u32, Vec<Ty>)| {
            let decl = &self.world.records[*id as usize];
            decl.reads(name) && !decl.interface
        };
        let inner = inner.fields.is_empty() || self.fixed_fields.get(&inner) == Some(&true);
        let now = inner && !all.is_empty() && all.iter().all(fixed);
        self.fixed_fields.entry(path).and_modify(|f| *f &= now).or_insert(now);
    }

    /// Forget the fields that `which` picks, but for those that can't have changed.
    fn lose(&mut self, why: Lost, which: impl Fn(&Path) -> bool) {
        let fixed = &self.fixed_fields;
        self.state.lose(why, |p| fixed.get(p) != Some(&true) && which(p));
    }

    /// Note that this field is an entry of a map.
    pub(super) fn in_map(&mut self, e: &Expr) {
        self.map_fields.extend(self.path(e));
    }

    pub(super) fn var_path(&self, var: usize) -> Path {
        Path { var, fields: Vec::new() }
    }

    /// Note what a field of the value at `base` is for now.
    pub(super) fn narrow_field(&mut self, base: &Path, name: &str, ty: &Ty) {
        let mut path = base.clone();
        path.fields.push(Step::Field(name.to_string()));
        self.narrow(path, ty.clone());
    }

    /// The type of a variable or field that was just checked.
    pub(super) fn known_ty(&mut self, e: &Expr) -> Ty {
        self.muted += 1;
        let t = self.check(e, None);
        self.muted -= 1;
        self.apply(&t)
    }

    pub(super) fn narrow(&mut self, path: Path, ty: Ty) {
        let var = &self.vars[path.var];
        self.state.lost.remove(&path);
        if var.no_narrow || path.fields.is_empty() && var.ty == ty {
            self.state.narrow.remove(&path);
        } else {
            self.state.narrow.insert(path, ty);
        }
    }

    pub(super) fn with_narrowed(&mut self, path: Path, ty: Ty) -> State {
        let before = self.state.clone();
        self.narrow(path, ty);
        std::mem::replace(&mut self.state, before)
    }

    /// Whether checks before this one made the type of this narrower.
    pub(super) fn is_narrowed(&self, e: &Expr) -> bool {
        self.path(e).is_some_and(|path| self.state.narrow.contains_key(&path))
    }

    pub(super) fn merge_states(&self, a: State, b: State) -> State {
        if !a.reachable {
            return b;
        }
        if !b.reachable {
            return a;
        }
        let mut out = State::start();
        for (path, t) in &a.narrow {
            let joined = b.narrow.get(path).and_then(|u| self.unite(t, u));
            if let Some(j) = joined.filter(|j| !path.fields.is_empty() || *j != self.vars[path.var].ty) {
                out.narrow.insert(path.clone(), j);
            }
        }
        // The check counted on both sides, or on the one that didn't lose it.
        for (path, why) in a.lost.iter().chain(&b.lost) {
            let had = |s: &State| s.lost.contains_key(path) || s.narrow.contains_key(path);
            if had(&a) && had(&b) {
                out.lost.entry(path.clone()).or_insert(*why);
            }
        }
        out
    }

    /// Note what a variable or field holds after an assignment, if its type allows more.
    pub(super) fn assigned_value(&mut self, path: Path, declared: &Ty, value: &Ty) {
        let now = match (declared, value) {
            (Ty::Opt(_), Ty::Nil) => Ty::Nil,
            (Ty::Opt(t), Ty::Int) if **t == Ty::Num && path.fields.is_empty() => Ty::Int,
            (Ty::Opt(t), v) if !v.accepts_nil() => (**t).clone(),
            // `local n = 0` is a `number`, and whole until it gets something else.
            (Ty::Num, Ty::Int) if path.fields.is_empty() => Ty::Int,
            _ if path.fields.is_empty() => declared.clone(),
            _ => return,
        };
        self.narrow(path, now);
    }

    pub(super) fn assigned_var(&mut self, id: usize, value: &Ty) {
        self.state.forget(id);
        let declared = self.vars[id].ty.clone();
        self.assigned_value(Path { var: id, fields: Vec::new() }, &declared, value);
    }

    // What ends a check -----------------------------------------------------------------

    pub(super) fn forget_vars(&mut self, names: &HashSet<String>) {
        for n in names {
            if let Some(id) = self.find_var(n) {
                self.state.forget(id);
            }
        }
    }

    /// Forget what may have changed when a function runs. Other functions can assign
    /// to the module's variables, but not to the locals of this one.
    pub(super) fn forget_assigned(&mut self) {
        let here = self.assigned_in.get(self.item);
        let changes = |id: &usize| {
            let var = &self.vars[*id];
            if var.order.is_some() {
                self.assigned.contains(&var.name)
            } else {
                here.is_some_and(|h| h.contains(&var.name))
            }
        };
        let ids: Vec<usize> = self.scopes.iter().flat_map(|s| s.values()).filter(|id| changes(id)).copied().collect();
        for id in ids {
            self.state.forget(id);
        }
    }

    /// Variables that a nested function assigns to are never narrowed again.
    pub(super) fn captured(&mut self, names: &HashSet<String>) {
        for n in names {
            if let Some(id) = self.find_var(n) {
                self.vars[id].no_narrow = true;
                self.state.forget(id);
            }
        }
    }

    /// Any field may have changed.
    pub(super) fn forget_fields(&mut self, why: Lost) {
        self.lose(why, |_| true);
    }

    /// A field of this name was set in some table.
    pub(super) fn field_set(&mut self, name: &str, at: Span) {
        self.lose(Lost::Changed(at), |p| p.has_field(name));
    }

    /// The same where the table is a map, or may be: an entry can have that name.
    pub(super) fn named_entry_set(&mut self, name: &str, at: Span) {
        self.lose(Lost::Changed(at), |p| p.has_field(name) || p.has_entry(&|_| true));
    }

    /// An entry of a map was set, by a key that isn't known here.
    pub(super) fn entry_set(&mut self, at: Span) {
        let maps = std::mem::take(&mut self.map_fields);
        self.lose(Lost::Changed(at), |p| p.has_entry(&|_| true) || goes_through(p, &maps));
        self.map_fields = maps;
    }

    /// A list was made longer or shorter, which moves its entries.
    fn list_changed(&mut self, at: Span) {
        let maps = std::mem::take(&mut self.map_fields);
        self.lose(Lost::Changed(at), |p| p.has_entry(&|entry| !maps.contains(entry)));
        self.map_fields = maps;
    }

    /// Forget what this code, which may already have run, can change.
    pub(super) fn forget_changes(&mut self, code: &Scan) {
        self.captured(&code.assigned_in_fn);
        self.forget_vars(&code.assigned);
        if let Some(at) = code.calls.iter().find(|(name, _)| !self.is_harmless(name, &code.declared)).map(|c| *c.1) {
            return self.forget_fields(Lost::Changed(at));
        }
        if let Some(at) = code.iterated.iter().find(|(name, _)| !self.is_list(name, &code.declared)).map(|c| *c.1) {
            return self.forget_fields(Lost::Changed(at));
        }
        if let Some(at) = code.operator.filter(|_| self.has_operators()) {
            return self.forget_fields(Lost::Changed(at));
        }
        for (name, at) in &code.fields_set {
            self.named_entry_set(name, *at);
        }
        if let Some((_, at)) = code.calls.iter().find(|(name, _)| moves_entries(name)) {
            self.list_changed(*at);
        }
        if let Some(at) = code.entry_set {
            self.entry_set(at);
        }
    }

    /// Whether a call can't change the fields of the program's tables, by how it is
    /// written: `print`, `table.insert` or `:upper`. The code may declare names of its
    /// own that hide Lua's.
    fn is_harmless(&self, name: &str, declared: &HashSet<String>) -> bool {
        let (module, member) = match name.split_once([':', '.']) {
            // The type of the table isn't known, so no table may have such a field.
            Some(("", method)) => {
                let world = &self.world;
                let own = [&world.records, &world.errors, &world.services];
                if own.iter().any(|all| all.iter().any(|d| d.field(method).is_some() || d.method(method).is_some())) {
                    return false;
                }
                ("string", method)
            }
            Some((module, member)) => (module, member),
            None => ("_G", name),
        };
        let hidden = |n: &str| declared.contains(n) || self.find_var(n).is_some();
        if module == "_G" && !hidden(member) && matches!(self.types.get(member), Some(TypeDef::New(_))) {
            return true;
        }
        if module == "_G" && matches!(member, "ipairs" | "pairs") {
            return !hidden(member);
        }
        if module == "_G" && hidden(member) || name.contains('.') && hidden(module) {
            return false;
        }
        (module == "_G" || AMBIENT.contains(&module)) && self.runs_nothing(module, member)
    }

    /// Whether what a loop goes over can't be a function, by its name in `Scan::iterated`.
    fn is_list(&self, name: &str, declared: &HashSet<String>) -> bool {
        let function = |t: &Ty| matches!(self.apply(t).non_nil(), Ty::Fn(_) | Ty::Var(_) | Ty::Infer(_));
        match name.strip_prefix('.') {
            // The type of what has the field isn't known, so no field of that name may be one.
            Some(field) => {
                let world = &self.world;
                let all = [&world.records, &world.errors, &world.services];
                !all.iter().any(|all| all.iter().any(|d| d.field(field).is_some_and(function)))
            }
            None => !declared.contains(name) && self.find_var(name).is_some_and(|id| !function(&self.vars[id].ty)),
        }
    }

    /// Whether a function of Lua's takes no function that it could call.
    fn runs_nothing(&self, module: &str, member: &str) -> bool {
        let Some(Ty::Fn(f)) = self.modules.get(module).and_then(|m| m.values.get(member)) else { return false };
        f.params.iter().chain(&f.variadic).all(|p| !matches!(p.non_nil(), Ty::Fn(_)))
    }

    /// After a call: forget the fields that it may have changed.
    pub(super) fn called(&mut self, f: &Expr, method: Option<(&Ty, &Name)>, span: Span) {
        let harmless = match (method, &unwrap_parens(f).kind) {
            (Some((t, name)), _) if t.plain() == Ty::Str => self.runs_nothing("string", &name.s),
            // Such as `file:write(...)`.
            (Some((Ty::Rec(id, _), _)), _) => AMBIENT.contains(&self.world.records[*id as usize].module.as_str()),
            (Some(_), _) => false,
            (None, ExprKind::Name(n)) => matches!(self.lookup(n), Some(Value::Global(_))) && self.runs_nothing("_G", n),
            (None, ExprKind::Field(base, name)) => match &base.kind {
                ExprKind::Name(n) => {
                    matches!(self.lookup(n), Some(Value::Namespace(_))) && self.runs_nothing(n, &name.s)
                }
                _ => false,
            },
            _ => false,
        };
        if !harmless {
            self.forget_fields(Lost::Changed(span));
        } else if moves_entries(&describe(f)) {
            self.list_changed(span);
        }
    }
}
