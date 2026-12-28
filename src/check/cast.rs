//! `x as User`: takes an `unknown`, and gives a `User` or fails with `CastError`. This
//! describes the type to `derive.cast` in `runtime/luajoon/derive.lua`, and refuses
//! types that a running program can't check.

use super::derive::text_list;
use super::{CastTo, Checker, Origin};
use crate::ast::*;
use crate::diag::Diag;
use crate::emit::lua_string;
use crate::types::*;

/// One record has more type parameters than this only if it contains itself with others
/// each time.
const MAX_SAME: usize = 50;

/// What was described so far. Records can contain each other.
struct Kinds {
    types: Vec<Ty>,
    lua: Vec<String>,
    texts: Set,
}

impl Kinds {
    fn add(&mut self, t: &Ty, lua: String) -> usize {
        self.types.push(t.clone());
        self.lua.push(lua);
        self.types.len()
    }
}

impl Checker<'_> {
    pub(super) fn is_cast_error(&self, id: u32) -> bool {
        self.library_error("luajoon.std", "CastError") == Some(id)
    }

    pub(super) fn cast(&mut self, e: &Expr, inner: &Expr, ty: &Type) -> Ty {
        let from = self.check(inner, None);
        let to = self.resolve(ty);
        if to == Ty::Bad {
            return to;
        }
        match self.shallow(&from) {
            Ty::Unknown | Ty::Bad => {}
            from if from.non_nil() == Ty::Num && to.non_nil() == Ty::Int => {}
            from => {
                let msg =
                    format!("`as` only works on `unknown`, and this is `{}`", self.world.show(&self.apply(&from)));
                self.error(inner.span, msg);
                return to;
            }
        }
        if to == Ty::Unknown {
            self.error(ty.span, "this is `unknown` already");
            return to;
        }
        if let Some(id) = self.finds_sealed(&to, &mut Set::new()) {
            self.sealed(ty.span, id);
            return to;
        }
        if self.muted == 0 {
            self.facts.made.push((e.span, to.clone()));
        }
        let before = self.kinds.len();
        let mut kinds = Kinds {
            types: std::mem::take(&mut self.kinds),
            lua: std::mem::take(&mut self.notes.kinds),
            texts: Set::new(),
        };
        let kind = self.cast_kind(&to, &mut kinds);
        let kind = kind.map(|lua| {
            if lua.starts_with('"') {
                CastTo::Word(lua)
            } else if let Ok(n) = lua.parse() {
                CastTo::Kind(n)
            } else {
                let known = kinds.lua.iter().position(|k| *k == lua).map(|i| i + 1);
                CastTo::Kind(known.unwrap_or_else(|| kinds.add(&to, lua)))
            }
        });
        if kind.is_err() {
            // These may only be half described.
            kinds.types.truncate(before);
            kinds.lua.truncate(before);
        }
        (self.kinds, self.notes.kinds) = (kinds.types, kinds.lua);
        match kind {
            Ok(kind) => self.notes.casts.insert(e.id, kind),
            Err(why) => {
                let d = Diag::new(ty.span, format!("`as` can't check whether this is `{}`", self.world.show(&to)));
                self.report(d.note(why));
                return to;
            }
        };
        if let Some(id) = self.library_error("luajoon.std", "CastError") {
            let eff = Eff { errs: Set::from([id]), ..Eff::default() }.normal();
            self.ran(e.id, &eff, Origin::new(e.span, None));
        }
        to
    }

    /// An opaque record of another module in this type. Whether a table is one can't be seen,
    /// so `as` would make one of any that has its fields.
    fn finds_sealed(&self, t: &Ty, seen: &mut Set) -> Option<u32> {
        match t {
            Ty::Opt(t) | Ty::Array(t) | Ty::Read(t) => self.finds_sealed(t, seen),
            Ty::Map(k, v) => self.finds_sealed(k, seen).or_else(|| self.finds_sealed(v, seen)),
            Ty::Rec(..) | Ty::Union(_) => t.members().iter().find_map(|(id, args)| {
                if self.is_sealed(*id) {
                    return Some(*id);
                }
                // The arguments change when a record contains itself, but its own fields don't.
                if let Some(found) = args.iter().find_map(|t| self.finds_sealed(t, seen)) {
                    return Some(found);
                }
                if !seen.insert(*id) {
                    return None;
                }
                self.world.records[*id as usize].fields.iter().find_map(|(_, t)| self.finds_sealed(t, seen))
            }),
            _ => None,
        }
    }

    /// A type as `derive.cast` reads it: what `describe_type` writes, or the number of a
    /// record that derives nothing. Otherwise why it can't be checked.
    fn cast_kind(&self, t: &Ty, kinds: &mut Kinds) -> Result<String, String> {
        let shown = || self.world.show(t);
        match t {
            Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Texts(_) | Ty::New(..) | Ty::Unknown | Ty::Bad => {
                Ok(self.describe_type(t))
            }
            Ty::Read(t) => self.cast_kind(t, kinds),
            Ty::Opt(t) => Ok(format!("{{ optional = {} }}", self.cast_kind(t, kinds)?)),
            Ty::Array(t) => Ok(format!("{{ list = {} }}", self.cast_kind(t, kinds)?)),
            Ty::Map(k, v) => {
                let v = self.cast_kind(v, kinds)?;
                match &k.bare() {
                    Ty::Str => Ok(format!("{{ map = {v} }}")),
                    Ty::Num | Ty::Int | Ty::Bool => Ok(format!("{{ map = {v}, names = {} }}", self.describe_type(k))),
                    Ty::Texts(all) => Ok(format!("{{ map = {v}, keys = {} }}", text_list(all))),
                    _ => Err(format!("the names in a map are text, numbers or booleans, but this is `{}`", shown())),
                }
            }
            Ty::Rec(id, _) if self.is_secret(*id) || self.time_kind(t).is_some() => Ok(self.describe_type(t)),
            Ty::Rec(id, _) => self.cast_record(*id, t, kinds),
            Ty::Union(all) => {
                let Some(tag) = self.world.tag_field(all) else {
                    return Err(format!("nothing tells the records in `{}` apart", shown()));
                };
                let mut cases = Vec::new();
                for (id, args) in all {
                    let record = Ty::Rec(*id, args.clone());
                    let kind = self.cast_record(*id, &record, kinds)?;
                    let text = self.world.case_text(*id);
                    cases.push(format!("{{ {}, {kind} }}", lua_string(text)));
                }
                Ok(format!("{{ union = {{ {} }}, tag = {} }}", cases.join(", "), lua_string(&tag)))
            }
            Ty::Fn(_) => Err("nothing tells what a function takes and gives until it is called; if it comes from Lua \
                code, describe it in a `.d.joon` file"
                .into()),
            Ty::Var(_) => Err(format!("`{}` can be any type, and types are gone when the program runs", shown())),
            Ty::Errs(..) => Err("an error comes from `fail`, and `match` says which one it is".into()),
            Ty::Nil => Err("compare it with `nil` instead".into()),
            _ => Err(format!("a running program can't recognize `{}`", shown())),
        }
    }

    fn cast_record(&self, id: u32, t: &Ty, kinds: &mut Kinds) -> Result<String, String> {
        let decl = &self.world.records[id as usize];
        let name = &decl.name;
        if decl.interface {
            return Err(format!("many records can be the interface `{name}`; name one of them"));
        }
        if decl.native && (!decl.methods.is_empty() || decl.fields.is_empty()) {
            return Err(format!("`{name}` comes with a library, and only that can make one"));
        }
        if !decl.derives.is_empty() {
            // The others have been checked where they are declared.
            if decl.derives("Text") && kinds.texts.insert(id) {
                self.cast_fields(t, kinds)?;
            }
            return Ok(self.describe_type(t));
        }
        if let Some(i) = kinds.types.iter().position(|k| k == t && matches!(k, Ty::Rec(..))) {
            return Ok((i + 1).to_string());
        }
        if kinds.types.iter().filter(|k| matches!(k, Ty::Rec(other, _) if *other == id)).count() >= MAX_SAME {
            return Err(format!("`{name}` contains itself with other types each time"));
        }
        let n = kinds.add(t, String::new());
        let fields = self.cast_fields(t, kinds)?;
        kinds.lua[n - 1] = format!("{{ fields = {{ {fields} }} }}");
        Ok(n.to_string())
    }

    fn cast_fields(&self, t: &Ty, kinds: &mut Kinds) -> Result<String, String> {
        let mut out = Vec::new();
        if let Ty::Rec(id, _) = t {
            out.extend(self.describe_tag(*id));
        }
        for (name, field) in self.fields_of(t) {
            let kind = self.cast_kind(&field, kinds).map_err(|why| match field.non_nil() {
                Ty::Fn(_) => format!("`{name}` is `{}`; {why}", self.world.show(&field)),
                _ => why,
            })?;
            out.push(format!("{{ {}, {kind} }}", lua_string(&name)));
        }
        Ok(out.join(", "))
    }
}
