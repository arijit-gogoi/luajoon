//! `record Note derives Json, Row { ... }`: checks that every field can be
//! converted, types the members this gives, and describes the fields to
//! `runtime/luajoon/derive.lua`.

use std::rc::Rc;

use super::{Checker, TypeDef};
use crate::ast::*;
use crate::diag::Diag;
use crate::emit::lua_string;
use crate::types::*;

const KINDS: [&str; 2] = ["Json", "Row"];

/// Members by what derives them, for a hint when it is missing.
const MEMBERS: [(&str, &str); 4] =
    [("fromJson", "Json"), ("listFromJson", "Json"), ("toJson", "Json"), ("fromRow", "Row")];

fn function(param: Ty, ret: Ty, error: Option<u32>) -> Ty {
    let eff = Eff { errs: error.into_iter().collect(), ..Eff::default() }.normal();
    Ty::Fn(Rc::new(FnTy { generics: Vec::new(), params: vec![param], variadic: None, rets: vec![ret], eff }))
}

impl Checker<'_> {
    /// The kinds a declaration names, reporting unknown ones.
    pub(super) fn derives(&mut self, d: &TypeDecl) -> Vec<&'static str> {
        let mut out = Vec::new();
        for name in &d.derives {
            match KINDS.iter().find(|k| **k == name.s) {
                Some(k) if out.contains(k) => self.error(name.span, format!("`{k}` is derived twice")),
                Some(k) => out.push(*k),
                None => self.error(name.span, format!("`{}` can't be derived, only `Json` and `Row`", name.s)),
            }
        }
        out
    }

    pub(super) fn library_error(&self, module: &str, name: &str) -> Option<u32> {
        match self.modules.get(module)?.types.get(name)? {
            TypeDef::Error(id) => Some(*id),
            _ => None,
        }
    }

    pub(super) fn derive(&mut self, d: &TypeDecl) {
        let (Some(TypeDef::Record(id)), TypeDeclKind::Record(written)) = (self.types.get(&d.name.s).cloned(), &d.kind)
        else {
            return;
        };
        let decl = self.world.records[id as usize].clone();
        if !decl.generics.is_empty() {
            self.error(d.derives[0].span, "a record with type parameters can't derive anything yet");
            return;
        }
        for kind in &decl.derives {
            for (name, ty) in &decl.fields {
                let Err(why) = self.convertible(ty, kind) else { continue };
                let Some((at, _)) = written.iter().find(|(n, _)| n.s == *name) else { continue };
                let msg = format!("`{}` can't derive `{kind}` because of `{name}`", decl.name);
                self.report(Diag::new(at.span, msg).note(why));
            }
        }
        let rec = Ty::Rec(id, Vec::new());
        let mut statics = Vec::new();
        if decl.derives.contains(&"Json") {
            let error = self.library_error("luajoon.json", "JsonError");
            statics.push(("fromJson".to_string(), function(Ty::Str, rec.clone(), error)));
            statics.push(("listFromJson".to_string(), function(Ty::Str, rec.clone().array(), error)));
            statics.push(("toJson".to_string(), function(rec.clone(), Ty::Str, None)));
        }
        if decl.derives.contains(&"Row") {
            let error = self.library_error("luajoon.sqlite", "SqliteError");
            let row = Ty::Map(Rc::new(Ty::Str), Rc::new(Ty::Unknown));
            statics.push(("fromRow".to_string(), function(row, rec, error)));
        }
        self.world.records[id as usize].statics = statics;
        if !decl.derives.is_empty() {
            let fields: Vec<String> = decl.fields.iter().map(|(n, t)| self.describe_field(d, n, t)).collect();
            self.notes.made.push((decl.name, "derive", format!("{{ {} }}", fields.join(", "))));
        }
    }

    /// Whether `kind` can convert a value of this type, or why not.
    fn convertible(&self, t: &Ty, kind: &str) -> Result<(), String> {
        let shown = || self.world.show(t);
        match t {
            Ty::Bool | Ty::Num | Ty::Str | Ty::Unknown | Ty::Bad => Ok(()),
            Ty::Opt(t) => self.convertible(t, kind),
            _ if kind == "Row" => Err(format!("a column holds text, a number or a boolean, not `{}`", shown())),
            Ty::Array(t) => self.convertible(t, kind),
            Ty::Map(k, _) if **k != Ty::Str => Err(format!("in JSON, names are text, but this is `{}`", shown())),
            Ty::Map(_, v) => self.convertible(v, kind),
            Ty::Rec(id, _) => {
                let decl = &self.world.records[*id as usize];
                if decl.derives.contains(&"Json") {
                    return Ok(());
                }
                Err(format!("`{0}` must derive it too: `record {0} derives Json {{ ... }}`", decl.name))
            }
            _ => Err(format!("JSON has nothing like `{}`", shown())),
        }
    }

    fn describe_field(&self, d: &TypeDecl, name: &str, t: &Ty) -> String {
        let renamed = d.renamed.iter().find(|(n, _)| n.s == name);
        let outside = renamed.map_or(String::new(), |(_, s)| format!(", {}", lua_string(s)));
        format!("{{ \"{name}\", {}{outside} }}", self.describe_type(t))
    }

    /// A type as `runtime/luajoon/derive.lua` reads it.
    fn describe_type(&self, t: &Ty) -> String {
        match t {
            Ty::Bool => "\"boolean\"".into(),
            Ty::Num => "\"number\"".into(),
            Ty::Str => "\"string\"".into(),
            Ty::Opt(t) => format!("{{ optional = {} }}", self.describe_type(t)),
            Ty::Array(t) => format!("{{ list = {} }}", self.describe_type(t)),
            Ty::Map(_, v) => format!("{{ map = {} }}", self.describe_type(v)),
            Ty::Rec(id, _) => {
                let decl = &self.world.records[*id as usize];
                if decl.module == self.module {
                    format!("{{ record = {} }}", decl.name)
                } else {
                    format!("{{ record = require(\"{}\").{} }}", decl.module, decl.name)
                }
            }
            _ => "\"unknown\"".into(),
        }
    }

    /// The type of `Note.fromJson` and the like. `None` for anything that needs
    /// the usual message about types that aren't values.
    pub(super) fn derived_member(&mut self, id: u32, base: &Expr, name: &Name) -> Option<Ty> {
        let decl = self.world.records[id as usize].clone();
        if let Some((_, t)) = decl.statics.iter().find(|(n, _)| *n == name.s) {
            self.find_type_at(&Name { s: decl.name.clone(), span: base.span });
            self.mark_field(name, t);
            return Some(t.clone());
        }
        self.complete_fields(&name.s, &decl.statics);
        if let Some((_, kind)) = MEMBERS.iter().find(|(n, _)| *n == name.s) {
            let d = Diag::new(name.span, format!("`{}` has no `{}`", decl.name, name.s));
            self.report(d.note(format!("it gets one from `record {} derives {kind} {{ ... }}`", decl.name)));
            return Some(Ty::Bad);
        }
        if decl.statics.is_empty() {
            return None;
        }
        self.error(name.span, format!("the type `{}` has no `{}`", decl.name, name.s));
        Some(Ty::Bad)
    }
}
