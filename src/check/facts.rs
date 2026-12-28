//! What an editor asks about: what each name in the source means, and what could
//! be written at the cursor.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use super::{Checker, ModuleInfo, TypeDef, VarKind, AMBIENT};
use crate::ast::{ExprId, Name};
use crate::diag::Span;
use crate::sql::Use;
use crate::types::*;

/// Stands for the word being written when an editor asks for completions.
pub const PLACEHOLDER: &str = "__luajoon_cursor";

/// What a name means.
#[derive(Clone, Debug)]
pub enum What {
    Function(Ty),
    Variable(Ty),
    Field(Ty),
    /// A function of a service.
    Member(Ty),
    Type(TypeDef),
}

/// A name in the source.
#[derive(Clone, Debug)]
pub struct Mark {
    pub span: Span,
    pub name: String,
    pub what: What,
    /// The module and place that define it.
    pub def: Option<(String, Span)>,
}

/// Something that could be written at the placeholder.
#[derive(Clone, Debug)]
pub enum Found {
    Known(What),
    /// One of Lua's modules, such as `string`.
    Module,
}

/// A line of a `route`, except `_`, which has no method.
#[derive(Debug)]
pub struct RouteFact {
    /// Where it names the record of its form.
    pub form: Option<Span>,
    /// The word `prefetch`.
    pub prefetch: Option<Span>,
    pub method: Option<String>,
    pub path: String,
    pub at: Span,
    pub body: Span,
}

/// `find = fn(id) => ...`, in a table that stands for a service.
#[derive(Debug)]
pub struct GiveFact {
    pub name: Span,
    pub body: Span,
    pub member: (String, Span),
}

/// SQL that was checked.
#[derive(Debug)]
pub struct QueryFact {
    /// The whole call.
    pub span: Span,
    pub sql: String,
    /// The module and name of the `database`.
    pub database: (String, String),
    pub uses: BTreeSet<Use>,
}

#[derive(Debug, Default)]
pub struct Facts {
    /// If two cover the same place, the later one is right.
    pub marks: Vec<Mark>,
    pub completions: BTreeMap<String, Found>,
    pub routes: Vec<RouteFact>,
    pub queries: Vec<QueryFact>,
    /// Where a table sets a member of a service, the code there, and which member.
    pub gives: Vec<GiveFact>,
    /// SQL whose rows become a record, and each field that it sets.
    pub rows: Vec<(Span, (String, Span))>,
    /// Where a record becomes an interface, and each thing in it that is needed there.
    pub views: Vec<(Span, (String, Span))>,
    /// Where a table or text becomes a value of a type, which may check its fields.
    pub made: Vec<(Span, Ty)>,
    /// The errors of each call, check with `as` and `fail` that has some.
    pub failures: HashMap<ExprId, Set>,
    /// The types of what is passed to functions that give a `Response` or take anything.
    pub given: HashMap<ExprId, Ty>,
    /// Tables that are a `Response`.
    pub responses: HashSet<ExprId>,
}

fn value(ty: Ty) -> What {
    if matches!(ty, Ty::Fn(_)) {
        What::Function(ty)
    } else {
        What::Variable(ty)
    }
}

/// What a field of a value of type `of` is.
fn field(of: &Ty) -> fn(Ty) -> What {
    match of {
        Ty::Svc(_) => |t| if matches!(t, Ty::Fn(_)) { What::Member(t) } else { What::Field(t) },
        _ => What::Field,
    }
}

impl Checker<'_> {
    pub(super) fn mark(&mut self, name: &Name, what: What, def: Option<(String, Span)>) {
        if self.muted > 0 {
            return;
        }
        let what = match what {
            What::Function(t) => What::Function(self.apply(&t)),
            What::Variable(t) => What::Variable(self.apply(&t)),
            What::Field(t) => What::Field(self.apply(&t)),
            What::Member(t) => What::Member(self.apply(&t)),
            What::Type(d) => What::Type(d),
        };
        self.facts.marks.push(Mark { span: name.span, name: name.s.clone(), what, def });
    }

    /// Whether this is `Response` from `luajoon.server`.
    pub(super) fn is_response(&self, record: u32) -> bool {
        let response = self.modules.get("luajoon.server").and_then(|m| m.types.get("Response"));
        matches!(response, Some(TypeDef::Record(id)) if *id == record)
    }

    /// Note a use of a variable, or its definition.
    pub(super) fn mark_var(&mut self, name: &Name, id: usize) {
        let var = &self.vars[id];
        let def = match var.kind {
            VarKind::Import => self.places.get(&var.name).cloned(),
            _ => Some((self.module.clone(), var.span)),
        };
        let ty = self.var_ty(id);
        let what = if self.vars[id].kind == VarKind::Fn { What::Function(ty) } else { value(ty) };
        self.mark(name, what, def);
    }

    /// Note the name of a field where a table sets it.
    pub(super) fn mark_field(&mut self, name: &Name, ty: &Ty) {
        self.mark(name, What::Field(ty.clone()), None);
    }

    /// Note a use of `name` as a field of a value of type `t`.
    pub(super) fn see_field(&mut self, name: &Name, t: &Ty) {
        self.complete_field_of(name, t);
        let fields = self.fields_of(t);
        let Some((_, ty)) = fields.iter().find(|(n, _)| *n == name.s) else { return };
        let decl = match t {
            Ty::Rec(id, _) => &self.world.records[*id as usize],
            Ty::Union(all) => &self.world.records[all[0].0 as usize],
            Ty::Svc(id) => &self.world.services[*id as usize],
            Ty::Errs(set, _) => &self.world.errors[*set.first().expect("an error") as usize],
            _ => return,
        };
        let def = decl.places.get(&name.s).map(|at| (decl.module.clone(), *at));
        self.mark(name, field(t)(ty.clone()), def);
    }

    /// The fields that every value of type `t` has.
    pub(super) fn fields_of(&self, t: &Ty) -> Vec<(String, Ty)> {
        match t {
            Ty::Rec(id, args) => {
                let decl = &self.world.records[*id as usize];
                let s = Subst::for_generics(&decl.generics, args);
                let sealed = self.is_sealed(*id);
                let seen = |t: Ty| if sealed { t.read_all() } else { t };
                decl.fields.iter().map(|(n, f)| (n.clone(), seen(s.ty(f)))).collect()
            }
            Ty::Union(all) => {
                let of = |(id, args): &(u32, Vec<Ty>)| self.fields_of(&Ty::Rec(*id, args.clone()));
                let mut shared = of(&all[0]);
                for other in all[1..].iter().map(of) {
                    shared = shared
                        .into_iter()
                        .filter_map(|(n, t)| {
                            let (_, u) = other.iter().find(|(o, _)| *o == n)?;
                            Some((n, self.join(&t, u)?))
                        })
                        .collect();
                }
                shared
            }
            Ty::Svc(id) => self.world.services[*id as usize].fields.clone(),
            Ty::Errs(set, vars) if vars.is_empty() => {
                let all: Vec<&Decl> = set.iter().map(|id| &self.world.errors[*id as usize]).collect();
                let Some(first) = all.first() else { return Vec::new() };
                let shared = |(n, t): &&(String, Ty)| all.iter().all(|d| d.field(n) == Some(t));
                first.fields.iter().filter(shared).cloned().collect()
            }
            _ => Vec::new(),
        }
    }

    /// Note a member of one of Lua's modules.
    pub(super) fn mark_member(&mut self, name: &Name, module: &str, ty: &Ty) {
        let place = self.modules.get(module).and_then(|m| m.places.get(&name.s));
        self.mark(name, value(ty.clone()), place.map(|p| (module.to_string(), *p)));
    }

    // Completions ----------------------------------------------------------------

    fn offer(&mut self, name: &str, found: Found) {
        if name != PLACEHOLDER && self.muted == 0 {
            self.facts.completions.entry(name.to_string()).or_insert(found);
        }
    }

    fn offer_all(&mut self, all: Vec<(String, Ty)>, what: fn(Ty) -> What) {
        for (name, ty) in all {
            let ty = self.apply(&ty);
            self.offer(&name, Found::Known(what(ty)));
        }
    }

    fn members_of(&self, module: &str) -> Vec<(String, Ty)> {
        let values = self.modules.get(module).map(|m| &m.values);
        values.into_iter().flatten().map(|(n, t)| (n.clone(), t.clone())).collect()
    }

    /// Everything that can start an expression.
    pub(super) fn complete_name(&mut self, name: &str) {
        if name != PLACEHOLDER {
            return;
        }
        let ids: Vec<usize> = self.scopes.iter().rev().flat_map(|s| s.values().copied()).collect();
        // The functions of a record and tests aren't variables.
        for id in ids.into_iter().filter(|id| !self.vars[*id].name.contains([':', '.', ' '])).collect::<Vec<_>>() {
            let (name, ty) = (self.vars[id].name.clone(), self.var_ty(id));
            self.offer_all(vec![(name, ty)], value);
        }
        self.offer_types();
        self.offer_all(self.members_of("_G"), value);
        for name in AMBIENT {
            self.offer(name, Found::Module);
        }
    }

    pub(super) fn complete_type(&mut self, name: &Name) {
        if name.s == PLACEHOLDER {
            self.offer_types();
        }
    }

    fn offer_types(&mut self) {
        for (name, def) in self.types.clone() {
            self.offer(&name, Found::Known(What::Type(def)));
        }
    }

    pub(super) fn complete_import(&mut self, info: &ModuleInfo) {
        for (name, def) in &info.types {
            self.offer(name, Found::Known(What::Type(def.clone())));
        }
        self.offer_all(info.values.iter().map(|(n, t)| (n.clone(), t.clone())).collect(), value);
    }

    pub(super) fn complete_module(&mut self, name: &Name, module: &str) {
        if name.s == PLACEHOLDER {
            self.offer_all(self.members_of(module), value);
        }
    }

    pub(super) fn complete_fields(&mut self, name: &str, fields: &[(String, Ty)]) {
        if name == PLACEHOLDER {
            self.offer_all(fields.to_vec(), What::Field);
        }
    }

    fn complete_field_of(&mut self, name: &Name, t: &Ty) {
        if name.s != PLACEHOLDER {
            return;
        }
        // A value that may be nil has to be checked first, but its fields are
        // still what the writer is looking for.
        let of = self.shallow(&t.non_nil());
        match of.readable() {
            Ty::Array(_) => self.offer_all(self.members_of("luajoon.list"), What::Function),
            Ty::Fn(_) => self.offer_all(self.members_of("luajoon.iterator"), What::Function),
            _ => {}
        }
        let fields = self.fields_of(&of);
        self.offer_all(fields, field(&of));
        let methods = self.methods_of(&self.shallow(&t.non_nil()));
        self.offer_all(methods.into_iter().map(|(n, f)| (n, Ty::Fn(f.into()))).collect(), What::Function);
    }
}
