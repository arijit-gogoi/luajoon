//! Types, effects, and the declarations they refer to.

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write;
use std::rc::Rc;

use crate::ast::GenericKind;
use crate::check::Probe;
use crate::diag::Span;
use crate::sql::Schema;

pub type Set = BTreeSet<u32>;

#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Nil,
    Bool,
    Num,
    Str,
    Unknown,
    Never,
    /// The type of something that already has an error. Fits everywhere.
    Bad,
    /// `{}` before anything says what it holds.
    EmptyTable,
    Array(Rc<Ty>),
    Map(Rc<Ty>, Rc<Ty>),
    /// A list or map that can't be changed from here; build with [`Ty::read`].
    Read(Rc<Ty>),
    /// Never nested, and never around `Nil`, `Unknown` or `Never`; build with [`Ty::opt`].
    Opt(Rc<Ty>),
    Rec(u32, Vec<Ty>),
    /// `newtype UserId = string`: a `Str` or `Num` with a name, which only the compiler sees.
    New(u32, Rc<Ty>),
    /// One of these texts, such as `"unread" | "done"`.
    Texts(BTreeSet<String>),
    /// One of two or more different records, sorted; build with [`Ty::records`].
    Union(Vec<(u32, Vec<Ty>)>),
    /// A union of one or more errors, then of error parameters such as `fails e`.
    Errs(Set, Set),
    /// An implementation of a service.
    Svc(u32),
    Fn(Rc<FnTy>),
    /// A recipe for building services.
    Layer(Rc<LayerTy>),
    /// A type parameter.
    Var(u32),
    /// A type parameter of the function being called, still being worked out.
    Infer(u32),
}

impl Ty {
    pub fn opt(self) -> Ty {
        match self {
            Ty::Nil | Ty::Never => Ty::Nil,
            Ty::Opt(_) | Ty::Unknown | Ty::Bad => self,
            t => Ty::Opt(Rc::new(t)),
        }
    }

    pub fn text(s: &str) -> Ty {
        Ty::Texts(BTreeSet::from([s.to_string()]))
    }

    /// One of these records, which must be sorted and different.
    pub fn records(mut all: Vec<(u32, Vec<Ty>)>) -> Ty {
        match all.len() {
            0 => Ty::Never,
            1 => {
                let (id, args) = all.remove(0);
                Ty::Rec(id, args)
            }
            _ => Ty::Union(all),
        }
    }

    /// The records that a value of this type can be, or none for other types.
    pub fn members(&self) -> Vec<(u32, Vec<Ty>)> {
        match self {
            Ty::Rec(id, args) => vec![(*id, args.clone())],
            Ty::Union(all) => all.clone(),
            _ => Vec::new(),
        }
    }

    /// What the running program has for a `newtype`, also inside a list or map.
    pub fn bare(&self) -> Ty {
        let mut leaf = |t: &Ty| if let Ty::New(_, base) = t { Some((**base).clone()) } else { None };
        map_ty(self, &mut leaf, &Eff::clone)
    }

    /// `string` for a choice of texts, which can do all that a string can, and the same
    /// for a `newtype`.
    pub fn plain(&self) -> Ty {
        match self {
            Ty::Texts(_) => Ty::Str,
            Ty::New(_, base) => (**base).clone(),
            Ty::Opt(t) => t.plain().opt(),
            t => t.clone(),
        }
    }

    /// The text, if there is only one that this can be.
    pub fn only_text(&self) -> Option<&str> {
        match self {
            Ty::Texts(all) if all.len() == 1 => all.first().map(String::as_str),
            _ => None,
        }
    }

    pub fn array(self) -> Ty {
        Ty::Array(Rc::new(self))
    }

    /// A list or map of this type that can't be changed from here.
    pub fn read(self) -> Ty {
        match self {
            Ty::Array(_) | Ty::Map(..) => Ty::Read(Rc::new(self)),
            Ty::Opt(t) => (*t).clone().read().opt(),
            t => t,
        }
    }

    /// The list or map behind a `read`, for code that only looks at it.
    pub fn readable(&self) -> Ty {
        match self {
            Ty::Read(t) => (**t).clone(),
            t => t.clone(),
        }
    }

    pub fn accepts_nil(&self) -> bool {
        matches!(self, Ty::Nil | Ty::Opt(_) | Ty::Unknown | Ty::Bad)
    }

    /// The type without `nil`.
    pub fn non_nil(&self) -> Ty {
        match self {
            Ty::Opt(t) => (**t).clone(),
            Ty::Nil => Ty::Never,
            t => t.clone(),
        }
    }

    /// The part of the type that counts as false in a condition.
    pub fn falsy(&self) -> Ty {
        match self {
            Ty::Opt(t) => t.falsy().opt(),
            Ty::Nil | Ty::Bool | Ty::Unknown | Ty::Bad | Ty::Var(_) => self.clone(),
            _ => Ty::Never,
        }
    }
}

/// What a function may do besides returning.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Eff {
    pub errs: Set,
    /// Error parameters such as `fails e`.
    pub err_vars: Set,
    pub svcs: Set,
    /// Service parameters such as `requires r`.
    pub svc_vars: Set,
    /// Must run inside a fiber. Implied by any error or service.
    pub fiber: bool,
}

impl Eff {
    pub fn normal(mut self) -> Eff {
        self.fiber |= !self.errs.is_empty() || !self.svcs.is_empty();
        self
    }

    pub fn union(&self, other: &Eff) -> Eff {
        let join = |a: &Set, b: &Set| a.union(b).copied().collect();
        Eff {
            errs: join(&self.errs, &other.errs),
            err_vars: join(&self.err_vars, &other.err_vars),
            svcs: join(&self.svcs, &other.svcs),
            svc_vars: join(&self.svc_vars, &other.svc_vars),
            fiber: self.fiber || other.fiber,
        }
    }

    pub fn is_pure(&self) -> bool {
        *self == Eff::default()
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Generic {
    pub kind: GenericKind,
    pub name: String,
    pub id: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FnTy {
    pub generics: Vec<Generic>,
    pub params: Vec<Ty>,
    pub variadic: Option<Ty>,
    /// Result types; empty when nothing is returned.
    pub rets: Vec<Ty>,
    pub eff: Eff,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LayerTy {
    /// The services it provides.
    pub gives: Set,
    /// What building it can do. Always includes `fiber`.
    pub eff: Eff,
}

/// A record, interface, error or service. An interface is among the records, and only
/// these have generics.
#[derive(Clone, Debug, Default)]
pub struct Decl {
    pub module: String,
    pub name: String,
    pub generics: Vec<Generic>,
    pub fields: Vec<(String, Ty)>,
    /// What the compiler writes for it, such as `Json`.
    pub derives: Vec<String>,
    /// What JSON calls fields that are written with `as`.
    pub renamed: Vec<(String, String)>,
    /// Members of the name itself, such as `Note.fromJson`. If there are any, the
    /// name is also a value when the program runs.
    pub statics: Vec<(String, Ty)>,
    /// Fields that are only set when the record is made.
    pub read: Vec<String>,
    /// Without `self`. They can use the generics of the record.
    pub methods: Vec<(String, FnTy)>,
    /// Takes any record with its fields and methods.
    pub interface: bool,
    /// Lua code provides it, so its methods are found by the running program.
    pub native: bool,
    /// The tables behind a `database`, which is a service.
    pub schema: Option<Rc<Schema>>,
    /// Where each field is.
    pub places: HashMap<String, Span>,
}

impl Decl {
    pub fn derives(&self, kind: &str) -> bool {
        self.derives.iter().any(|k| k == kind)
    }

    pub fn reads(&self, name: &str) -> bool {
        self.read.iter().any(|n| n == name)
    }

    pub fn method(&self, name: &str) -> Option<&FnTy> {
        self.methods.iter().find(|(n, _)| n == name).map(|(_, f)| f)
    }

    /// Whether the name is also a table when the program runs.
    pub fn is_value(&self) -> bool {
        !self.interface
            && !self.native
            && !(self.derives.is_empty() && self.methods.is_empty() && self.statics.is_empty())
    }

    /// Whether a value finds its methods by itself.
    pub fn has_own_methods(&self) -> bool {
        (self.interface || self.native) && !self.methods.is_empty()
    }

    pub fn field(&self, name: &str) -> Option<&Ty> {
        self.fields.iter().find(|(n, _)| n == name).map(|(_, t)| t)
    }

    /// The runtime name, such as `users/NotFound`.
    pub fn tag(&self) -> String {
        format!("{}/{}", self.module, self.name)
    }
}

/// Every declaration in the program, shared by all modules.
#[derive(Default)]
pub struct World {
    pub records: Vec<Decl>,
    pub errors: Vec<Decl>,
    pub services: Vec<Decl>,
    /// The names of `newtype`s.
    pub newtypes: Vec<String>,
    /// Records without a declaration, for rows of queries, by their fields.
    pub shapes: HashMap<String, u32>,
    /// Names of type, error and service parameters, for messages.
    pub param_names: Vec<String>,
    /// Members of the name of a union, such as `Link.fromJson`, by its module and name.
    pub unions: HashMap<(String, String), Vec<(String, Ty)>>,
    /// What `with { ... }` asks of a field, by its record.
    pub rules: HashMap<(u32, String), Rules>,
    /// Set while the compiler finds out what a change would do.
    pub probe: Option<Probe>,
}

/// The rules that the compiler knows by their values. A pattern, a format and a
/// function are only tried when the program runs.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub whole: bool,
    /// "seconds" or "milliseconds" for a `Time` that is a number outside.
    pub unit: Option<String>,
    /// All that were written, as a Lua table for `derive.lua`.
    pub lua: String,
}

impl World {
    pub fn fresh_param(&mut self, name: &str) -> u32 {
        self.param_names.push(name.to_string());
        self.param_names.len() as u32 - 1
    }

    /// A record with these fields and no declaration.
    pub fn shape(&mut self, fields: Vec<(String, Ty)>) -> Ty {
        let shown: Vec<String> = fields.iter().map(|(n, t)| format!("{n}: {}", self.show(t))).collect();
        let name = format!("{{ {} }}", shown.join(", "));
        if let Some(id) = self.shapes.get(&name) {
            return Ty::Rec(*id, Vec::new());
        }
        let id = self.records.len() as u32;
        self.records.push(Decl { name: name.clone(), fields, ..Decl::default() });
        self.shapes.insert(name, id);
        Ty::Rec(id, Vec::new())
    }

    fn list(&self, ids: &Set, decls: &[Decl], vars: &Set, sep: &str) -> String {
        let mut names: Vec<&str> = ids.iter().map(|i| decls[*i as usize].name.as_str()).collect();
        names.extend(vars.iter().map(|v| self.param_names[*v as usize].as_str()));
        names.join(sep)
    }

    /// The field that tells these records apart: its type is one text, and a
    /// different one in each.
    pub fn tag_field(&self, members: &[(u32, Vec<Ty>)]) -> Option<String> {
        let first = &self.records[members.first()?.0 as usize];
        let tells = |name: &str| {
            let mut seen = BTreeSet::new();
            members.iter().all(|(id, _)| self.fixed_text(*id, name).is_some_and(|t| seen.insert(t.to_string())))
        };
        first.fields.iter().map(|(n, _)| n).find(|n| tells(n)).cloned()
    }

    /// The text that a field of a record always holds.
    pub fn fixed_text(&self, record: u32, field: &str) -> Option<&str> {
        self.records[record as usize].field(field)?.only_text()
    }

    /// The effects as written in a signature, with a leading space, or nothing.
    pub fn show_eff(&self, e: &Eff) -> String {
        let mut out = String::new();
        if !e.errs.is_empty() || !e.err_vars.is_empty() {
            let _ = write!(out, " fails {}", self.list(&e.errs, &self.errors, &e.err_vars, " | "));
        }
        if !e.svcs.is_empty() || !e.svc_vars.is_empty() {
            let _ = write!(out, " requires {}", self.list(&e.svcs, &self.services, &e.svc_vars, " & "));
        }
        if e.fiber && e.errs.is_empty() && e.svcs.is_empty() {
            out.push_str(if e.svc_vars.is_empty() { " requires Fiber" } else { " & Fiber" });
        }
        out
    }

    pub fn show(&self, t: &Ty) -> String {
        match t {
            Ty::Nil => "nil".into(),
            Ty::Bool => "boolean".into(),
            Ty::Num => "number".into(),
            Ty::Str => "string".into(),
            Ty::Unknown => "unknown".into(),
            Ty::Never => "never".into(),
            Ty::Bad | Ty::Infer(_) => "_".into(),
            Ty::EmptyTable => "{}".into(),
            Ty::Array(t) => format!("{}[]", self.show_atom(t)),
            Ty::Read(t) => format!("read {}", self.show(t)),
            Ty::Opt(t) => format!("{}?", self.show_atom(t)),
            Ty::Map(k, v) => format!("{{[{}]: {}}}", self.show(k), self.show(v)),
            Ty::Texts(all) => {
                let all: Vec<String> = all.iter().map(|s| crate::emit::lua_string(s)).collect();
                all.join(" | ")
            }
            Ty::Union(all) => {
                let all: Vec<String> = all.iter().map(|(id, args)| self.show(&Ty::Rec(*id, args.clone()))).collect();
                all.join(" | ")
            }
            Ty::Rec(id, args) => {
                let name = &self.records[*id as usize].name;
                if args.is_empty() {
                    return name.clone();
                }
                let args: Vec<String> = args.iter().map(|a| self.show(a)).collect();
                format!("{name}<{}>", args.join(", "))
            }
            Ty::Errs(set, vars) => self.list(set, &self.errors, vars, " | "),
            Ty::Svc(id) => self.services[*id as usize].name.clone(),
            Ty::New(id, _) => self.newtypes[*id as usize].clone(),
            Ty::Var(id) => self.param_names[*id as usize].clone(),
            Ty::Fn(f) => self.show_fn(f),
            Ty::Layer(l) => {
                let eff = self.show_eff(&Eff { fiber: false, ..l.eff.clone() });
                format!("layer {}{eff}", self.list(&l.gives, &self.services, &Set::new(), " & "))
            }
        }
    }

    fn show_atom(&self, t: &Ty) -> String {
        let s = self.show(t);
        match t {
            Ty::Fn(_) | Ty::Layer(_) | Ty::Union(_) | Ty::Read(_) => format!("({s})"),
            Ty::Texts(all) if all.len() > 1 => format!("({s})"),
            Ty::Errs(set, vars) if set.len() + vars.len() > 1 => format!("({s})"),
            _ => s,
        }
    }

    pub fn show_fn(&self, f: &FnTy) -> String {
        let mut params: Vec<String> = f.params.iter().map(|p| self.show(p)).collect();
        if let Some(v) = &f.variadic {
            params.push(format!("...{}", self.show(v)));
        }
        let mut out = format!("fn({})", params.join(", "));
        match f.rets.as_slice() {
            [] => {}
            [one] => {
                let _ = write!(out, ": {}", self.show(one));
            }
            many => {
                let all: Vec<String> = many.iter().map(|r| self.show(r)).collect();
                let _ = write!(out, ": ({})", all.join(", "));
            }
        }
        out + &self.show_eff(&f.eff)
    }
}

/// Replaces type, error and service parameters.
#[derive(Clone, Debug, Default)]
pub struct Subst {
    pub types: HashMap<u32, Ty>,
    pub errs: HashMap<u32, Eff>,
    pub svcs: HashMap<u32, Eff>,
}

impl Subst {
    pub fn for_generics(generics: &[Generic], args: &[Ty]) -> Subst {
        let types = generics.iter().zip(args).map(|(g, a)| (g.id, a.clone())).collect();
        Subst { types, ..Subst::default() }
    }

    pub fn eff(&self, e: &Eff) -> Eff {
        let mut out = Eff { errs: e.errs.clone(), svcs: e.svcs.clone(), fiber: e.fiber, ..Eff::default() };
        for v in &e.err_vars {
            match self.errs.get(v) {
                Some(to) => {
                    out.errs.extend(&to.errs);
                    out.err_vars.extend(&to.err_vars);
                }
                None => {
                    out.err_vars.insert(*v);
                }
            }
        }
        for v in &e.svc_vars {
            match self.svcs.get(v) {
                Some(to) => {
                    out.svcs.extend(&to.svcs);
                    out.svc_vars.extend(&to.svc_vars);
                    out.fiber |= to.fiber;
                }
                None => {
                    out.svc_vars.insert(*v);
                }
            }
        }
        out.normal()
    }

    pub fn ty(&self, t: &Ty) -> Ty {
        map_ty(t, &mut |t| self.var(t), &|e| self.eff(e))
    }

    pub fn function(&self, f: &FnTy) -> FnTy {
        map_fn(f, &mut |t| self.var(t), &|e| self.eff(e))
    }

    fn var(&self, t: &Ty) -> Option<Ty> {
        match t {
            Ty::Var(id) => self.types.get(id).cloned(),
            _ => None,
        }
    }
}

/// The same for the parts of a function's type.
pub fn map_fn(f: &FnTy, leaf: &mut dyn FnMut(&Ty) -> Option<Ty>, eff: &dyn Fn(&Eff) -> Eff) -> FnTy {
    FnTy {
        generics: f.generics.clone(),
        params: f.params.iter().map(|p| map_ty(p, leaf, eff)).collect(),
        variadic: f.variadic.as_ref().map(|v| map_ty(v, leaf, eff)),
        rets: f.rets.iter().map(|r| map_ty(r, leaf, eff)).collect(),
        eff: eff(&f.eff),
    }
}

/// Rebuild a type, replacing the parts for which `leaf` returns something.
pub fn map_ty(t: &Ty, leaf: &mut dyn FnMut(&Ty) -> Option<Ty>, eff: &dyn Fn(&Eff) -> Eff) -> Ty {
    if let Some(new) = leaf(t) {
        return new;
    }
    match t {
        Ty::Array(x) => map_ty(x, leaf, eff).array(),
        Ty::Read(x) => map_ty(x, leaf, eff).read(),
        Ty::Opt(x) => map_ty(x, leaf, eff).opt(),
        Ty::Map(k, v) => Ty::Map(Rc::new(map_ty(k, leaf, eff)), Rc::new(map_ty(v, leaf, eff))),
        Ty::Rec(id, args) => Ty::Rec(*id, args.iter().map(|a| map_ty(a, leaf, eff)).collect()),
        Ty::Union(all) => {
            let each = |(id, args): &(u32, Vec<Ty>)| (*id, args.iter().map(|a| map_ty(a, leaf, eff)).collect());
            Ty::Union(all.iter().map(each).collect())
        }
        Ty::Fn(f) => Ty::Fn(Rc::new(map_fn(f, leaf, eff))),
        Ty::Errs(errs, vars) if !vars.is_empty() => {
            let e = eff(&Eff { errs: errs.clone(), err_vars: vars.clone(), ..Eff::default() });
            if e.errs.is_empty() && e.err_vars.is_empty() {
                Ty::Never
            } else {
                Ty::Errs(e.errs, e.err_vars)
            }
        }
        Ty::Layer(l) => Ty::Layer(Rc::new(LayerTy { gives: l.gives.clone(), eff: eff(&l.eff) })),
        other => other.clone(),
    }
}
