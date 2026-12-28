//! `forAll(fn(user: User) => ...)` of `luajoon.samples` makes up values for its function. A
//! running program has no types, so this describes them for `runtime/luajoon/samples.lua`,
//! and refuses those that nobody could make up.
//!
//! A record or enum can say how with a function called `sample`. An opaque record needs one,
//! since only its own module knows which values are right.

use super::sent::Shape;
use super::{Checker, VarKind};
use crate::ast::*;
use crate::diag::{with_article, Diag, Span};
use crate::emit::lua_string;
use crate::types::*;

const SAMPLES: &str = "luajoon.samples";
/// The same as for `as`: one record has more type parameters only if it contains itself
/// with others each time.
const MAX_SAME: usize = 50;

/// A call of `forAll`, and what its function takes. Parameters that it doesn't have are
/// never settled.
#[derive(Debug)]
pub(super) struct Trial {
    callee: ExprId,
    span: Span,
    types: Vec<Ty>,
}

/// For one `forAll`: the records and enums described so far, with their places in
/// `Notes::kinds`, and the functions `sample` that it calls.
#[derive(Default)]
struct Known {
    types: Vec<(Ty, usize)>,
    samples: Vec<(String, Span)>,
}

/// Why a type can't be made up, and what to do about it.
type Refused = (String, String);

impl Checker<'_> {
    /// Note a call of `forAll`, by what its type parameters stand for.
    pub(super) fn note_trial(&mut self, callee: &Expr, args: &[Expr], given: &[(u32, Ty)]) {
        let ExprKind::Name(name) = &callee.kind else { return };
        let ours = self.modules.get(SAMPLES).and_then(|m| m.places.get("forAll"));
        let imported = self.find_var(name).is_some_and(|v| matches!(self.vars[v].kind, VarKind::Import))
            && self.places.get(name).is_some_and(|(module, at)| module == SAMPLES && Some(at) == ours);
        if self.muted == 0 && imported {
            let types = given.iter().map(|(_, t)| t.clone()).collect();
            let span = args.first().map_or(callee.span, |a| a.span);
            self.trials.push(Trial { callee: callee.id, span, types });
        }
    }

    /// Once everything is checked: describe what each `forAll` has to make up.
    pub(super) fn finish_trials(&mut self) {
        for trial in std::mem::take(&mut self.trials) {
            let types: Vec<Ty> = trial.types.iter().map(|t| self.apply(t)).collect();
            let count = types.iter().position(|t| matches!(t, Ty::Infer(_))).unwrap_or(types.len());
            if types.contains(&Ty::Bad) {
                continue;
            }
            if count == 0 {
                let d = Diag::new(trial.span, "`forAll` needs a function that takes what to make up");
                self.report(d.note("write its type, as in `forAll(fn(age: number) => ...)`"));
                continue;
            }
            let (mut known, mut shapes) = (Known::default(), Vec::new());
            for t in &types[..count] {
                match self.sample_kind(t, &mut known) {
                    Ok(kind) => {
                        let kind = kind.parse().unwrap_or_else(|_| self.keep_kind(kind));
                        shapes.push(Some(Shape { kind, of: None }));
                    }
                    Err((what, note)) => {
                        self.report(Diag::new(trial.span, format!("`forAll` can't make up {what}")).note(note));
                        break;
                    }
                }
            }
            self.notes.shapes.insert(trial.callee, shapes);
            self.facts.views.extend(known.samples.into_iter().map(|at| (trial.span, at)));
        }
    }

    /// A type as `samples.lua` reads it: Lua code, or the number of a record or enum.
    fn sample_kind(&mut self, t: &Ty, known: &mut Known) -> Result<String, Refused> {
        let refuse = |c: &Self, note: &str| Err((format!("a `{}`", c.world.show(t)), note.to_string()));
        match t {
            Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Unknown | Ty::Texts(_) => Ok(self.describe_type(t)),
            Ty::New(id, base) => {
                let name = lua_string(&self.world.newtypes[*id as usize]);
                Ok(format!("{{ named = {}, name = {name} }}", self.sample_kind(base, known)?))
            }
            Ty::Read(t) => self.sample_kind(t, known),
            Ty::Opt(t) => Ok(format!("{{ optional = {} }}", self.sample_kind(t, known)?)),
            Ty::Array(t) => Ok(format!("{{ list = {} }}", self.sample_kind(t, known)?)),
            Ty::Map(k, v) => {
                let (k, v) = (self.sample_kind(k, known)?, self.sample_kind(v, known)?);
                Ok(format!("{{ map = {v}, key = {k} }}"))
            }
            Ty::Rec(id, _) if self.is_secret(*id) => Ok("\"secret\"".into()),
            Ty::Rec(..) if self.time_kind(t).is_some() => Ok(self.describe_type(t)),
            Ty::Rec(..) | Ty::Union(_) => {
                if let Some((_, n)) = known.types.iter().find(|(k, _)| k == t) {
                    return Ok(n.to_string());
                }
                // First, because it can contain itself.
                let n = self.keep_kind(String::new());
                known.types.push((t.clone(), n));
                let lua = match t {
                    Ty::Rec(id, _) => self.sample_record(*id, t, known)?,
                    _ => self.sample_enum(t, known)?,
                };
                self.notes.kinds[n - 1] = lua;
                Ok(n.to_string())
            }
            Ty::Fn(_) => refuse(self, "take what the function gives instead, and write the function in the test"),
            Ty::Var(_) => refuse(self, "it can be any type here; write one to try, such as `number`"),
            Ty::Errs(..) => refuse(self, "take its fields instead, and make the error in the test"),
            Ty::Svc(_) | Ty::Layer(_) => refuse(self, "take the data it works with, and make it in the test"),
            _ => refuse(self, "write a type that has values, such as `number`"),
        }
    }

    fn sample_enum(&mut self, t: &Ty, known: &mut Known) -> Result<String, Refused> {
        let all = t.members();
        if let Some((of, _)) = self.world.enum_of(&all) {
            // For some of its cases, `sample` could give others.
            if self.world.enums[of as usize].cases.len() == all.len() {
                if let Some(lua) = self.own_sample(Holder::Enum(of), t, known)? {
                    return Ok(lua);
                }
            }
        }
        let mut cases = Vec::new();
        for (id, args) in &all {
            let kind = self.sample_kind(&Ty::Rec(*id, args.clone()), known)?;
            cases.push(format!("{{ {}, {kind} }}", lua_string(self.world.case_text(*id))));
        }
        Ok(format!("{{ union = {{ {} }} }}", cases.join(", ")))
    }

    fn sample_record(&mut self, id: u32, t: &Ty, known: &mut Known) -> Result<String, Refused> {
        if let Some(lua) = self.own_sample(Holder::Record(id), t, known)? {
            return Ok(lua);
        }
        let decl = self.world.records[id as usize].clone();
        let (name, module) = (&decl.name, &decl.module);
        let what = with_article(name);
        if decl.opaque {
            return Err((
                format!("{what}, because it is opaque"),
                format!(
                    "only `{module}` knows which are right: write a function there that makes one from what `forAll` \
                     can make up, such as `fn {name}.sample(text: string): {name}?`, which gives nil for what doesn't fit"
                ),
            ));
        }
        if decl.interface {
            return Err((what, "many records can be this interface; name one of them".into()));
        }
        let hidden = decl.fields.is_empty() || decl.fields.iter().any(|(_, t)| *t == Ty::Never);
        if decl.native && (hidden || decl.has_own_methods()) {
            return Err((what, "take what it is made from, such as a text or a list, and make it in the test".into()));
        }
        if known.types.iter().filter(|(k, _)| matches!(k, Ty::Rec(other, _) if *other == id)).count() >= MAX_SAME {
            return Err((what, "it contains itself with other types each time".into()));
        }
        let mut fields = Vec::new();
        for (field, t) in self.fields_of(t) {
            let kind =
                self.sample_kind(&t, known).map_err(|(what, note)| match what.contains(", for the field `") {
                    true => (what, note),
                    false => (format!("{what}, for the field `{field}` of `{name}`"), note),
                })?;
            fields.push(format!("{{ {}, {kind} }}", lua_string(&field)));
        }
        let mut lua = format!("{{ fields = {{ {} }}", fields.join(", "));
        // A record without a declaration, as from a query, has no name to write.
        if !name.starts_with('{') {
            lua += &format!(", name = {}", lua_string(name));
        }
        if let Some(case) = self.world.case(id) {
            lua += &format!(", tag = {}, text = {}", lua_string(&case.tag), lua_string(&case.text));
        }
        // It has the rules of the fields.
        if !decl.derives.is_empty() {
            lua += &format!(", rules = {}", self.made_record(id));
        }
        Ok(lua + " }")
    }

    /// How to call the function `sample` of a record or enum, if it has one.
    fn own_sample(&mut self, of: Holder, t: &Ty, known: &mut Known) -> Result<Option<String>, Refused> {
        let decl = self.world.holder(of).clone();
        let Some((_, Ty::Fn(f))) = decl.statics.iter().find(|(n, _)| n == "sample") else { return Ok(None) };
        let name = &decl.name;
        let gives = matches!(f.rets.as_slice(), [r] if r.non_nil() == *t);
        let quiet = f.eff.errs.is_empty() && f.eff.err_vars.is_empty() && f.eff.svcs.is_empty();
        let plain = decl.generics.is_empty() && f.generics.is_empty() && f.variadic.is_none();
        if !(gives && quiet && plain) {
            return Err((
                format!(
                    "{} with `{name}.sample`, which is `{}`",
                    with_article(name),
                    self.world.show(&Ty::Fn(f.clone()))
                ),
                format!(
                    "`sample` takes what `forAll` can make up, and gives `{name}`, or `{name}?` with nil for what \
                     doesn't fit; it can't fail, use services or have type parameters"
                ),
            ));
        }
        let mut params = Vec::new();
        for (i, t) in f.params.iter().enumerate() {
            let kind = self
                .sample_kind(t, known)
                .map_err(|(what, note)| (format!("{what}, which `{name}.sample` takes"), note))?;
            params.push(format!("{{ {}, {kind} }}", i + 1));
        }
        known.samples.extend(decl.places.get("sample").map(|at| (decl.module.clone(), *at)));
        let table = self.made_table(&decl);
        Ok(Some(format!("{{ by = {table}, name = {}, params = {{ {} }} }}", lua_string(name), params.join(", "))))
    }
}
