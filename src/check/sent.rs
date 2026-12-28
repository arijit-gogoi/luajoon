//! What `json(200, value)` has to know about the type of `value`. A running program has no
//! types, so it couldn't tell an empty map from an empty list, or call fields what `as` says.
//!
//! The call gets a description of the type, which `derive.write` reads. In a function such as
//! `fn created<T>(value: T)`, only its callers know what `T` is, so each of them passes that
//! on: `rt.shaped(created, { kinds[1] })(note)`. This finds the functions that need it, also
//! those that only call such a function, and in other modules.

use std::collections::BTreeSet;

use super::{Checker, TypeDef, VarKind};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::emit::lua_string;
use crate::types::*;

const SERVER: &str = "luajoon.server";
/// The same as for `as`: one record has more type parameters only if it contains itself
/// with others each time.
const MAX_SAME: usize = 50;

/// A function where it is called or passed on.
#[derive(Debug)]
pub(super) struct Site {
    span: Span,
    /// The type parameters of the function, and what each is here. `None` is what `json` takes.
    given: Vec<(Option<u32>, Ty)>,
}

/// A function with type parameters.
#[derive(Debug)]
pub(super) struct Maker {
    /// It is a method, or its record has type parameters, which come first. Nothing tells it
    /// what they are.
    owned: bool,
    types: Vec<u32>,
}

/// A type to describe to a function.
#[derive(Clone, Debug)]
pub struct Shape {
    /// One of `Notes::kinds`, counted from 1.
    pub kind: usize,
    /// The function whose callers know the rest, by the start of its definition.
    pub of: Option<u32>,
}

fn type_ids(generics: &[Generic]) -> impl Iterator<Item = u32> + '_ {
    generics.iter().filter(|g| g.kind == GenericKind::Type).map(|g| g.id)
}

fn params(t: &Ty) -> BTreeSet<u32> {
    let mut out = BTreeSet::new();
    let mut leaf = |t: &Ty| {
        if let Ty::Var(id) = t {
            out.insert(*id);
        }
        None
    };
    map_ty(t, &mut leaf, &Eff::clone);
    out
}

impl Checker<'_> {
    /// Remember which parameters a function has.
    pub(super) fn note_maker(&mut self, def: &FnDef, sig: &FnTy) {
        let types: Vec<u32> = type_ids(&sig.generics).collect();
        if self.muted == 0 && !types.is_empty() {
            let owned = def.owner.as_ref().is_some_and(|o| o.method || o.generics > 0);
            self.makers.insert(def.span.start, Maker { owned, types });
        }
    }

    /// Note a call of `f`, whose parameters stand for these types.
    pub(super) fn note_shaped(&mut self, f: &Expr, given: Vec<(u32, Ty)>) {
        if self.muted == 0 && !given.is_empty() {
            let given = given.into_iter().map(|(id, t)| (Some(id), t)).collect();
            self.sites.insert(f.id, Site { span: f.span, given });
        }
    }

    /// Note a call of `json`, by the type that its second argument turned out to have.
    pub(super) fn note_json(&mut self, f: &Expr, args: &[Expr]) {
        let (ExprKind::Name(name), Some(value)) = (&f.kind, args.get(1)) else { return };
        let ours = self.modules.get(SERVER).and_then(|m| m.places.get("json"));
        let imported = self.find_var(name).is_some_and(|v| matches!(self.vars[v].kind, VarKind::Import))
            && self.places.get(name).is_some_and(|(module, at)| module == SERVER && Some(at) == ours);
        if self.muted > 0 || !imported {
            return;
        }
        if let Some(t) = self.facts.given.get(&value.id).cloned() {
            self.sites.insert(f.id, Site { span: value.span, given: vec![(None, t)] });
        }
    }

    /// Note a function that is passed on, as in `users:map(created)`.
    pub(super) fn note_passed(&mut self, e: &Expr, got: &Ty, want: &Ty) {
        let (Ty::Fn(f), ExprKind::Name(_) | ExprKind::Field(..)) = (got, &e.kind) else { return };
        if self.muted > 0 || type_ids(&f.generics).next().is_none() {
            return;
        }
        let want = self.apply(want).non_nil();
        if !matches!(want, Ty::Fn(_)) {
            return;
        }
        let (known, given) = self.instantiate_with(f);
        if self.sub(&Ty::Fn(known.into()), &want).is_ok() {
            self.note_shaped(e, given);
        }
    }

    /// Once everything is checked: which functions need to know their types, and what to
    /// tell them where they are used.
    pub(super) fn finish_shapes(&mut self) {
        let mut sites: Vec<(ExprId, Site)> = std::mem::take(&mut self.sites).into_iter().collect();
        sites.sort_by_key(|(id, s)| (s.span.start, *id));
        for (_, site) in &mut sites {
            for (_, t) in &mut site.given {
                *t = self.apply(t);
            }
        }
        loop {
            let before = self.world.shaped.len();
            for (_, site) in &sites {
                for (id, t) in &site.given {
                    if id.is_none_or(|id| self.world.shaped.contains(&id)) {
                        self.world.shaped.extend(params(t));
                    }
                }
            }
            if self.world.shaped.len() == before {
                break;
            }
        }
        let mut known = Vec::new();
        for (id, site) in &sites {
            let mut shapes = Vec::new();
            for (of, t) in &site.given {
                if of.is_none_or(|of| self.world.shaped.contains(&of)) {
                    shapes.push(self.shape(site.span, t, &mut known));
                }
            }
            if shapes.iter().any(Option::is_some) {
                self.notes.shapes.insert(*id, shapes);
            }
        }
        let needs = |m: &Maker| !m.owned && m.types.iter().any(|id| self.world.shaped.contains(id));
        self.notes.makers = self.makers.iter().filter(|(_, m)| needs(m)).map(|(at, _)| *at).collect();
    }

    /// How to describe a type, or `None` if it needs no description.
    fn shape(&mut self, span: Span, t: &Ty, known: &mut Vec<(Ty, usize)>) -> Option<Shape> {
        if !self.is_special(t, &mut Vec::new()) {
            return None;
        }
        let vars = params(t);
        let mut of = None;
        if let Some(first) = vars.first() {
            let maker = self.makers.iter().find(|(_, m)| m.types.contains(first) && !m.owned);
            match maker.filter(|(_, m)| vars.iter().all(|v| m.types.contains(v))) {
                Some((at, _)) => of = Some(*at),
                None => {
                    let name = self.world.param_names[*first as usize].clone();
                    let msg = format!("`json` can't know what `{name}` is here, so it can't write this");
                    self.report(Diag::new(span, msg).note(format!(
                        "it can in a function that has all its type parameters itself and isn't a method, as in \
                         `fn answer<{name}>(value: {name}): Response`"
                    )));
                    return None;
                }
            }
        }
        let kind = self.sent_kind(t, known);
        let kind = kind.parse().unwrap_or_else(|_| {
            let at = self.notes.kinds.iter().position(|k| *k == kind);
            at.map_or_else(|| self.keep_kind(kind), |i| i + 1)
        });
        Some(Shape { kind, of })
    }

    pub(super) fn keep_kind(&mut self, lua: String) -> usize {
        self.notes.kinds.push(lua);
        self.notes.kinds.len()
    }

    /// Whether a value of this type looks different in JSON than what the program has.
    fn is_special(&self, t: &Ty, seen: &mut Vec<Ty>) -> bool {
        match t {
            Ty::Var(_) | Ty::Map(..) => true,
            Ty::Opt(t) | Ty::Array(t) | Ty::Read(t) => self.is_special(t, seen),
            Ty::Union(all) => all.iter().any(|(id, args)| self.is_special(&Ty::Rec(*id, args.clone()), seen)),
            Ty::Errs(..) => self.fields_of(t).iter().any(|(_, t)| self.is_special(t, seen)),
            Ty::Rec(id, args) => {
                if self.time_kind(t).is_some() || self.is_secret(*id) || seen.contains(t) || seen.len() > MAX_SAME {
                    return false;
                }
                seen.push(t.clone());
                let decl = &self.world.records[*id as usize];
                let has_unit = |(n, _): &(String, Ty)| {
                    self.world.rules.get(&(*id, n.clone())).is_some_and(|rules| rules.unit.is_some())
                };
                !decl.renamed.is_empty()
                    || decl.derives("Text")
                    || decl.fields.iter().any(has_unit)
                    || args.iter().any(|t| self.is_special(t, seen))
                    || self.fields_of(t).iter().any(|(_, t)| self.is_special(t, seen))
            }
            _ => false,
        }
    }

    /// A type as `derive.write` reads it: Lua code, or the number of a record that derives
    /// nothing. What can't be known, such as a function, is "unknown" and written as it is.
    fn sent_kind(&mut self, t: &Ty, known: &mut Vec<(Ty, usize)>) -> String {
        match t {
            Ty::Read(t) => self.sent_kind(t, known),
            Ty::Opt(t) => format!("{{ optional = {} }}", self.sent_kind(t, known)),
            Ty::Array(t) => format!("{{ list = {} }}", self.sent_kind(t, known)),
            Ty::Map(_, t) => format!("{{ map = {} }}", self.sent_kind(t, known)),
            Ty::Var(id) => {
                let maker = self.makers.values().find(|m| m.types.contains(id));
                let mut needed = maker.iter().flat_map(|m| &m.types).filter(|id| self.world.shaped.contains(id));
                needed
                    .position(|other| other == id)
                    .map_or("\"unknown\"".into(), |i| format!("{{ shape = {} }}", i + 1))
            }
            Ty::Union(all) => match self.world.tag_field(all) {
                Some(tag) => {
                    let mut cases = Vec::new();
                    for (id, args) in all {
                        let kind = self.sent_kind(&Ty::Rec(*id, args.clone()), known);
                        cases.push(format!("{{ {}, {kind} }}", lua_string(self.world.case_text(*id))));
                    }
                    format!("{{ union = {{ {} }}, tag = {} }}", cases.join(", "), lua_string(&tag))
                }
                None => "\"unknown\"".into(),
            },
            Ty::Errs(all, _) if all.len() == 1 => {
                let mut fields = vec!["{ \"_tag\", \"string\" }".to_string()];
                for (name, t) in self.fields_of(t) {
                    fields.push(format!("{{ {}, {} }}", lua_string(&name), self.sent_kind(&t, known)));
                }
                format!("{{ fields = {{ {} }} }}", fields.join(", "))
            }
            Ty::Rec(id, args) if !self.is_secret(*id) && self.time_kind(t).is_none() => {
                self.sent_record(*id, args, t, known)
            }
            _ => self.describe_type(t),
        }
    }

    fn sent_record(&mut self, id: u32, args: &[Ty], t: &Ty, known: &mut Vec<(Ty, usize)>) -> String {
        let is = |c: &Self, name: &str| {
            let types = c.modules.get("luajoon.collections").map(|m| &m.types);
            matches!(types.and_then(|t| t.get(name)), Some(TypeDef::Record(other)) if *other == id)
        };
        if ["Set", "Queue", "PriorityQueue"].iter().any(|n| is(self, n)) {
            return format!("{{ list = {} }}", self.sent_kind(&args[0], known));
        }
        if is(self, "OrderedMap") {
            return format!("{{ map = {} }}", self.sent_kind(&args[1], known));
        }
        let decl = self.world.records[id as usize].clone();
        // Another record may stand behind an interface.
        if decl.interface || decl.native && (decl.has_own_methods() || decl.fields.iter().any(|(_, t)| *t == Ty::Never))
        {
            return "\"unknown\"".into();
        }
        if !decl.derives.is_empty() {
            return self.describe_type(t);
        }
        if let Some((_, n)) = known.iter().find(|(k, _)| k == t) {
            return n.to_string();
        }
        if known.iter().filter(|(k, _)| matches!(k, Ty::Rec(other, _) if *other == id)).count() >= MAX_SAME {
            return "\"unknown\"".into();
        }
        // First, because it can contain itself.
        let n = self.keep_kind(String::new());
        known.push((t.clone(), n));
        let mut fields: Vec<String> = self.describe_tag(id).into_iter().collect();
        for (name, t) in self.fields_of(t) {
            let kind = self.sent_kind(&t, known);
            fields.push(format!("{{ {}, {kind} }}", lua_string(&name)));
        }
        self.notes.kinds[n - 1] = format!("{{ fields = {{ {} }} }}", fields.join(", "));
        n.to_string()
    }
}
