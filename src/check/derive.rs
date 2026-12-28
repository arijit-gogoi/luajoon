//! `record Note derives Json, Row { ... }`: checks that every field can be
//! converted, types the members this gives, and describes the fields to
//! `runtime/luajoon/derive.lua`.

use std::rc::Rc;

use super::rules::NO_FN;
use super::{Checker, TypeDef};
use crate::ast::*;
use crate::diag::{with_article, Diag};
use crate::emit::lua_string;
use crate::types::*;

pub(super) const KINDS: [&str; 3] = ["Json", "Row", "Text"];

/// Members by what derives them, for a hint when it is missing.
const MEMBERS: [(&str, &str); 6] = [
    ("fromJson", "Json"),
    ("listFromJson", "Json"),
    ("toJson", "Json"),
    ("jsonSchema", "Json"),
    ("problems", "Json"),
    ("fromRow", "Row"),
];

fn function(param: Ty, ret: Ty, error: Option<u32>) -> Ty {
    let eff = Eff { errs: error.into_iter().collect(), ..Eff::default() }.normal();
    Ty::Fn(Rc::new(FnTy { generics: Vec::new(), params: vec![param], variadic: None, rets: vec![ret], eff }))
}

pub(super) fn text_list(all: &std::collections::BTreeSet<String>) -> String {
    format!("{{ {} }}", all.iter().map(|t| lua_string(t)).collect::<Vec<_>>().join(", "))
}

impl Checker<'_> {
    /// The kinds a declaration names, reporting unknown ones.
    pub(super) fn derives(&mut self, d: &TypeDecl) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for name in &d.derives {
            if out.contains(&name.s) {
                self.error(name.span, format!("`{}` is derived twice", name.s));
            } else if d.opaque && name.s != "Text" {
                let msg = format!("an opaque record can't derive `{}`", name.s);
                self.report(Diag::new(name.span, msg).note(format!(
                    "that could make one from outside; `derives Text` can't, because it calls `{}.fromText`",
                    d.name.s
                )));
            } else if name.s == "Text" && (d.case.is_some() || matches!(d.kind, TypeDeclKind::Enum(_))) {
                let d = Diag::new(name.span, "an enum can't derive `Text`");
                self.report(d.note("it is for a record that is one text in JSON; an enum can derive `Json`"));
            } else if KINDS.contains(&name.s.as_str()) || self.find_var(&name.s).is_some() {
                out.push(name.s.clone());
            } else {
                let d = Diag::new(name.span, format!("`{}` can't be derived", name.s));
                self.report(d.note(
                    "a record can derive `Json`, `Row`, `Text` and what a function imported from another module gives",
                ));
            }
        }
        out
    }

    /// What a function such as `Form<T>(shape: Shape<T>): Forms<T>` gives a
    /// record. `None` if it isn't one that records can derive.
    fn given_by(&self, function: &FnTy, record: &Ty) -> Option<Vec<(String, Ty)>> {
        let Some(TypeDef::Record(shape)) = self.modules.get("luajoon.derive")?.types.get("Shape") else { return None };
        let [g] = function.generics.as_slice() else { return None };
        let ([Ty::Rec(id, args)], [Ty::Rec(out, out_args)]) = (function.params.as_slice(), function.rets.as_slice())
        else {
            return None;
        };
        let error = self.library_error("luajoon.derive", "DeriveError")?;
        let pure = Eff { errs: Set::new(), fiber: false, ..function.eff.clone() }.is_pure();
        if id != shape || *args != [Ty::Var(g.id)] || !pure || function.eff.errs.iter().any(|e| *e != error) {
            return None;
        }
        let subst = Subst::for_generics(&function.generics, std::slice::from_ref(record));
        let out = &self.world.records[*out as usize];
        let args: Vec<Ty> = out_args.iter().map(|a| subst.ty(a)).collect();
        let inner = Subst::for_generics(&out.generics, &args);
        Some(out.fields.iter().map(|(n, t)| (n.clone(), inner.ty(t))).collect())
    }

    /// Add what the program's own functions give a record.
    pub(super) fn derive_with(&mut self, d: &TypeDecl) {
        let Some(TypeDef::Record(id)) = self.types.get(&d.name.s).cloned() else { return };
        let decl = self.world.records[id as usize].clone();
        for name in d.derives.iter().filter(|n| !KINDS.contains(&n.s.as_str()) && decl.derives(&n.s)) {
            let var = self.find_var(&name.s).expect("found before");
            self.mark_var(name, var);
            let given = match self.vars[var].ty.clone() {
                Ty::Bad => continue,
                Ty::Fn(f) => self.given_by(&f, &Ty::Rec(id, Vec::new())),
                _ => None,
            };
            let Some(given) = given else {
                let d = Diag::new(name.span, format!("`{}` isn't a function that records can derive", name.s));
                self.report(d.note(format!(
                    "such a function starts like `fn {}<T>(shape: Shape<T>): Some<T> fails DeriveError`, where `Some` is a record",
                    name.s
                )));
                continue;
            };
            for (member, ty) in given {
                let statics = &mut self.world.records[id as usize].statics;
                if statics.iter().any(|(n, _)| *n == member) {
                    let msg = format!("`{}` gets `{member}` from `{}` and from something before it", decl.name, name.s);
                    self.error(name.span, msg);
                } else {
                    statics.push((member, ty));
                }
            }
            let options: Vec<String> = d
                .options
                .iter()
                .map(|(field, all)| {
                    let all: Vec<String> = all
                        .iter()
                        .filter_map(|(n, v)| match v {
                            OptionValue::Literal(v) => Some(format!("[\"{}\"] = {v}", n.s)),
                            OptionValue::Name(_) => None,
                        })
                        .collect();
                    format!("[\"{}\"] = {{ {} }}", field.s, all.join(", "))
                })
                .collect();
            let args = format!("\"{}\", \"{}\", {{ {} }}", decl.tag(), name.s, options.join(", "));
            self.notes.with.push((decl.name.clone(), name.s.clone(), args));
        }
    }

    pub(super) fn library_error(&self, module: &str, name: &str) -> Option<u32> {
        match self.modules.get(module)?.types.get(name)? {
            TypeDef::Error(id) => Some(*id),
            _ => None,
        }
    }

    pub(super) fn derive(&mut self, d: &TypeDecl) {
        match &d.kind {
            TypeDeclKind::Alias(_) => return self.derive_union(d),
            TypeDeclKind::Enum(_) => return self.derive_enum(d),
            _ => {}
        }
        let (Some(TypeDef::Record(id)), TypeDeclKind::Record(written)) = (self.types.get(&d.name.s).cloned(), &d.kind)
        else {
            return;
        };
        let decl = self.world.records[id as usize].clone();
        if !decl.generics.is_empty() {
            let what = if decl.case.is_some() { "an enum" } else { "a record" };
            self.error(d.derives[0].span, format!("{what} with type parameters can't derive anything yet"));
            return;
        }
        if let (true, Some(other)) =
            (decl.derives("Text") && !decl.opaque, d.derives.iter().find(|n| matches!(n.s.as_str(), "Json" | "Row")))
        {
            let d = Diag::new(other.span, format!("a record that derives `Text` can't derive `{}` too", other.s));
            self.report(d.note("it is one text in the JSON and rows of other records"));
        }
        for kind in decl.derives.iter().filter(|k| *k != "Text") {
            for (name, ty) in &decl.fields {
                let Err(why) = self.convertible(ty, kind) else { continue };
                let Some((at, _)) = written.iter().find(|(n, _)| n.s == *name) else { continue };
                let msg = format!("`{}` can't derive `{kind}` because of `{name}`", decl.name);
                self.report(Diag::new(at.span, msg).note(why));
            }
        }
        self.rules(d, id);
        let rec = Ty::Rec(id, Vec::new());
        let mut statics = Vec::new();
        if decl.derives("Json") {
            statics = self.json_members(&rec);
        }
        if decl.derives("Row") {
            statics.push(self.row_member(&rec));
        }
        if decl.derives("Json") || decl.derives("Row") {
            statics.extend(self.problems_member(&rec));
        }
        self.world.records[id as usize].statics = statics;
        if !decl.derives.is_empty() {
            let fields = decl.fields.iter().map(|(n, t)| self.describe_field(d, id, n, t));
            let fields: Vec<String> = self.describe_tag(id).into_iter().chain(fields).collect();
            let args = format!("{{ {} }}, {}", fields.join(", "), lua_string(&decl.tag()));
            self.notes.made.push((decl.name, "derive", args));
        }
    }

    fn json_members(&self, t: &Ty) -> Vec<(String, Ty)> {
        let error = self.library_error("luajoon.json", "JsonError");
        vec![
            ("fromJson".to_string(), function(Ty::Str, t.clone(), error)),
            ("listFromJson".to_string(), function(Ty::Str, t.clone().array(), error)),
            ("toJson".to_string(), function(t.clone(), Ty::Str, None)),
            ("jsonSchema".to_string(), Ty::Fn(Rc::new(FnTy { rets: vec![Ty::Str], ..NO_FN }))),
        ]
    }

    /// `Note.problems(note)` lists what a record made by the program gets wrong.
    fn problems_member(&self, t: &Ty) -> Option<(String, Ty)> {
        let Some(TypeDef::Record(id)) = self.modules.get("luajoon.json")?.types.get("Problem") else { return None };
        Some(("problems".to_string(), function(t.clone(), Ty::Rec(*id, Vec::new()).array(), None)))
    }

    /// `enum Order derives Json { ... }`. Each case has derived it already.
    fn derive_enum(&mut self, d: &TypeDecl) {
        let Some(TypeDef::Enum(id)) = self.types.get(&d.name.s).cloned() else { return };
        let decl = self.world.enums[id as usize].decl.clone();
        if !decl.generics.is_empty() {
            self.error(d.derives[0].span, "an enum with type parameters can't derive anything yet");
            return;
        }
        let t = self.world.enum_ty(id, &[]);
        if t == Ty::Bad || !decl.derives("Json") && !decl.derives("Row") {
            return;
        }
        let mut statics = if decl.derives("Json") { self.json_members(&t) } else { Vec::new() };
        if decl.derives("Row") {
            statics.push(self.row_member(&t));
        }
        statics.extend(self.problems_member(&t));
        self.world.enums[id as usize].decl.statics = statics;
        let args = format!("{}, {}", self.describe_type(&t), lua_string(&decl.tag()));
        self.notes.made.push((decl.name, "deriveUnion", args));
    }

    fn row_member(&self, t: &Ty) -> (String, Ty) {
        let error = self.library_error("luajoon.sqlite", "SqliteError");
        let row = Ty::Map(Rc::new(Ty::Str), Rc::new(Ty::Unknown));
        ("fromRow".to_string(), function(row, t.clone(), error))
    }

    /// The field that says which case a record is.
    pub(super) fn describe_tag(&self, record: u32) -> Option<String> {
        let case = self.world.case(record)?;
        Some(format!("{{ {}, {{ choice = {{ {} }} }}, tag = true }}", lua_string(&case.tag), lua_string(&case.text)))
    }

    /// `type Link derives Json = Page | Video`.
    fn derive_union(&mut self, d: &TypeDecl) {
        let name = &d.name.s;
        let Some(TypeDef::Alias(generics, t)) = self.types.get(name).cloned() else { return };
        if t == Ty::Bad {
            return;
        }
        if let Some(other) = d.derives.iter().find(|n| n.s != "Json") {
            if KINDS.contains(&other.s.as_str()) || self.find_var(&other.s).is_some() {
                self.error(other.span, format!("only a record or an enum can derive `{}`", other.s));
            }
            return;
        }
        if !matches!(t, Ty::Union(_)) || !generics.is_empty() {
            self.error(d.derives[0].span, "only records, enums and unions of cases can derive `Json`");
            return;
        }
        if let Err(why) = self.convertible(&t, "Json") {
            self.report(Diag::new(d.derives[0].span, format!("`{name}` can't derive `Json`")).note(why));
        }
        let mut members = self.json_members(&t);
        members.extend(self.problems_member(&t));
        self.world.unions.insert((self.module.clone(), name.clone()), members);
        let args = format!("{}, {}", self.describe_type(&t), lua_string(&format!("{}/{name}", self.module)));
        self.notes.made.push((name.clone(), "deriveUnion", args));
    }

    /// The type of `Link.fromJson` and the like, where `Link` names a union.
    pub(super) fn union_member(&mut self, base: &Expr, union: &str, name: &Name) -> Option<Ty> {
        let module = self.places.get(union)?.0.clone();
        let members = self.world.unions.get(&(module, union.to_string())).cloned().unwrap_or_default();
        if let Some((_, t)) = members.iter().find(|(n, _)| *n == name.s) {
            self.find_type_at(&Name { s: union.to_string(), span: base.span });
            self.mark_field(name, t);
            if self.muted == 0 {
                self.facts.made.push((name.span, t.clone()));
            }
            return Some(t.clone());
        }
        self.complete_fields(&name.s, &members);
        let json = MEMBERS.iter().any(|(n, kind)| *n == name.s && *kind == "Json");
        if members.is_empty() && !json {
            return None;
        }
        let d = Diag::new(name.span, format!("`{union}` has no `{}`", name.s));
        let hint = format!("it gets one from `type {union} derives Json = ...`");
        self.report(if json { d.note(hint) } else { d });
        Some(Ty::Bad)
    }

    /// Whether `kind` can convert a value of this type, or why not.
    fn convertible(&self, t: &Ty, kind: &str) -> Result<(), String> {
        let shown = || self.world.show(t);
        match t {
            Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Texts(_) | Ty::New(..) | Ty::Unknown | Ty::Bad => Ok(()),
            Ty::Opt(t) => self.convertible(t, kind),
            Ty::Rec(id, _) if self.is_secret(*id) => match KINDS.contains(&kind) {
                true => Err("a `Secret` never leaves the program like this; use a string here, and `reveal`".into()),
                false => Ok(()),
            },
            Ty::Rec(id, _) if self.time_kind(t).is_some() || self.world.records[*id as usize].derives("Text") => Ok(()),
            _ if kind == "Row" => Err(format!("a column holds text, a number, a boolean or a date, not `{}`", shown())),
            Ty::Read(t) | Ty::Array(t) => self.convertible(t, kind),
            Ty::Map(k, _) if k.plain() != Ty::Str => Err(format!("in JSON, names are text, but this is `{}`", shown())),
            Ty::Map(_, v) => self.convertible(v, kind),
            Ty::Rec(id, _) => {
                let decl = &self.world.records[*id as usize];
                if decl.derives("Json") || !KINDS.contains(&kind) && !decl.derives.is_empty() {
                    return Ok(());
                }
                if decl.opaque {
                    return Err(format!(
                        "only `{}` can make {}, which is opaque; one that derives `Text` can be here",
                        decl.module,
                        with_article(&decl.name)
                    ));
                }
                if decl.interface || decl.native {
                    let other = "keep plain data here, and convert it";
                    let what = if decl.interface { "is an interface, so it" } else { "comes with a library and" };
                    return Err(format!("`{}` {what} can't be converted; {other}", decl.name));
                }
                let it = if KINDS.contains(&kind) { "it" } else { "something" };
                let (word, name) = self.written_as(Holder::Record(*id));
                Err(format!("`{name}` must derive {it} too: `{word} {name} derives Json {{ ... }}`"))
            }
            Ty::Union(all) => all.iter().try_for_each(|(id, args)| self.convertible(&Ty::Rec(*id, args.clone()), kind)),
            _ if !KINDS.contains(&kind) => Err(format!("records that derive something hold data, not `{}`", shown())),
            _ => Err(format!("JSON has nothing like `{}`", shown())),
        }
    }

    /// The word and name of the declaration that this comes from, which for a case is the enum.
    pub(super) fn written_as(&self, of: Holder) -> (&'static str, &str) {
        match of {
            Holder::Record(id) => match self.world.case(id) {
                Some(case) => self.written_as(Holder::Enum(case.of)),
                None => ("record", &self.world.records[id as usize].name),
            },
            Holder::Enum(id) => ("enum", &self.world.enums[id as usize].decl.name),
        }
    }

    fn describe_field(&self, d: &TypeDecl, record: u32, name: &str, t: &Ty) -> String {
        let renamed = d.renamed.iter().find(|(n, _)| n.s == name);
        let outside = renamed.map_or(String::new(), |(_, s)| format!(", {}", lua_string(s)));
        let rules = self.world.rules.get(&(record, name.to_string())).filter(|r| !r.lua.is_empty());
        let rules = rules.map_or(String::new(), |r| format!(", rules = {{ {} }}", r.lua));
        let mut kind = self.describe_type(t);
        if let Some(unit) = self.world.rules.get(&(record, name.to_string())).and_then(|r| r.unit.as_ref()) {
            kind = kind.replace("\"time\"", &lua_string(unit));
        }
        format!("{{ \"{name}\", {kind}{outside}{rules} }}")
    }

    /// A type as `runtime/luajoon/derive.lua` reads it.
    pub(super) fn describe_type(&self, t: &Ty) -> String {
        match t {
            Ty::Bool => "\"boolean\"".into(),
            Ty::Num => "\"number\"".into(),
            Ty::Int => "\"integer\"".into(),
            Ty::Str => "\"string\"".into(),
            Ty::New(_, base) => self.describe_type(base),
            Ty::Opt(t) => format!("{{ optional = {} }}", self.describe_type(t)),
            Ty::Read(t) => self.describe_type(t),
            Ty::Array(t) => format!("{{ list = {} }}", self.describe_type(t)),
            Ty::Map(k, v) => match &**k {
                Ty::Texts(all) => format!("{{ map = {}, keys = {} }}", self.describe_type(v), text_list(all)),
                _ => format!("{{ map = {} }}", self.describe_type(v)),
            },
            Ty::Rec(id, _) if self.is_secret(*id) => "\"secret\"".into(),
            Ty::Rec(id, _) if self.world.records[*id as usize].derives("Text") => {
                format!("{{ text = {}, name = \"{}\" }}", self.made_record(*id), self.world.records[*id as usize].name)
            }
            Ty::Rec(..) if self.time_kind(t).is_some() => lua_string(self.time_kind(t).unwrap_or_default()),
            Ty::Rec(id, _) => format!("{{ record = {} }}", self.made_record(*id)),
            Ty::Texts(all) => format!("{{ choice = {} }}", text_list(all)),
            Ty::Union(all) => {
                let Some(tag) = self.world.tag_field(all) else { return "\"unknown\"".into() };
                let text = |id| lua_string(self.world.case_text(id));
                let all: Vec<String> =
                    all.iter().map(|(id, _)| format!("{{ {}, {} }}", text(*id), self.made_record(*id))).collect();
                format!("{{ union = {{ {} }}, tag = {} }}", all.join(", "), lua_string(&tag))
            }
            _ => "\"unknown\"".into(),
        }
    }

    /// Check that records which derive `Text` have the two functions for it, once their
    /// types are known.
    pub(super) fn check_texts(&mut self, ast: &Module) {
        for d in &ast.types {
            let Some(at) = d.derives.iter().find(|n| n.s == "Text").map(|n| n.span) else { continue };
            let Some(TypeDef::Record(id)) = self.types.get(&d.name.s).cloned() else { continue };
            let (decl, rec) = (self.world.records[id as usize].clone(), Ty::Rec(id, Vec::new()));
            if !decl.derives("Text") || !decl.generics.is_empty() {
                continue;
            }
            let name = &decl.name;
            let from = decl.statics.iter().find(|(n, _)| n == "fromText").map(|(_, t)| t.clone());
            let to = decl.method("toText").cloned().map(|f| Ty::Fn(Rc::new(f)));
            let write = Ty::Fn(Rc::new(FnTy { rets: vec![Ty::Str], ..NO_FN }));
            for (member, have, want, sample) in [
                (
                    "fromText",
                    from,
                    function(Ty::Str, rec.opt(), None),
                    format!("fn {name}.fromText(text: string): {name}?"),
                ),
                ("toText", to, write, format!("fn {name}:toText(): string")),
            ] {
                let Some(have) = have else {
                    let msg = format!("`{name}` derives `Text`, so it needs `{sample}`");
                    self.error(at, msg);
                    continue;
                };
                if self.sub(&have, &want).is_err() {
                    let place = decl.places.get(member).copied().unwrap_or(at);
                    let d = Diag::new(place, format!("`{member}` has another type than `Text` needs"));
                    let d = d.note(format!("write `{sample}`"));
                    self.report(
                        d.note("it can't fail, wait or use services; `fromText` gives nil for a text that doesn't fit"),
                    );
                }
            }
        }
    }

    /// The table with the members of a record that derives something.
    pub(super) fn made_record(&self, id: u32) -> String {
        self.made_table(&self.world.records[id as usize])
    }

    /// The same for a record or enum that has any functions.
    pub(super) fn made_table(&self, decl: &Decl) -> String {
        if decl.module == self.module {
            decl.name.clone()
        } else {
            format!("require(\"{}\").{}", decl.module, decl.name)
        }
    }

    /// The type of `Note.fromJson` and the like. `None` for anything that needs
    /// the usual message about types that aren't values.
    pub(super) fn derived_member(&mut self, id: Holder, base: &Expr, name: &Name) -> Option<Ty> {
        let decl = self.world.holder(id).clone();
        if let Holder::Enum(of) = id {
            let case = |(id, _): &(u32, Vec<Ty>)| self.world.records[*id as usize].name == name.s;
            if self.world.enums[of as usize].cases.iter().any(case) {
                let d = Diag::new(name.span, format!("`{}` is a type of its own", name.s));
                self.report(d.note(format!("write `{}`, without `{}.`", name.s, decl.name)));
                return Some(Ty::Bad);
            }
        }
        if let Some((_, t)) = decl.statics.iter().find(|(n, _)| *n == name.s) {
            self.find_type_at(&Name { s: decl.name.clone(), span: base.span });
            match decl.places.get(&name.s) {
                Some(at) => self.mark(name, super::What::Function(t.clone()), Some((decl.module.clone(), *at))),
                None => {
                    self.mark_field(name, t);
                    if let (0, Holder::Record(id)) = (self.muted, id) {
                        self.facts.made.push((name.span, Ty::Rec(id, Vec::new())));
                    }
                }
            }
            return Some(if self.use_member(id, &name.s, name.span) { t.clone() } else { Ty::Bad });
        }
        if let Some(f) = decl.method(&name.s).filter(|_| decl.is_value()) {
            self.find_type_at(&Name { s: decl.name.clone(), span: base.span });
            let t = self.unbound(id, f);
            let home = if let Holder::Record(id) = id { self.world.home(id, &name.s) } else { id };
            let of = self.world.holder(home);
            let place = of.places.get(&name.s).map(|at| (of.module.clone(), *at));
            self.mark(name, super::What::Function(t.clone()), place);
            return Some(if self.use_member(home, &name.s, name.span) { t } else { Ty::Bad });
        }
        self.complete_fields(&name.s, &decl.statics);
        if let Some((_, kind)) = MEMBERS.iter().find(|(n, _)| *n == name.s) {
            let d = Diag::new(name.span, format!("`{}` has no `{}`", decl.name, name.s));
            let (word, of) = self.written_as(id);
            let note = if decl.opaque {
                "an opaque record can't derive it; use a plain record for that, and give its fields to a function"
                    .into()
            } else {
                format!("it gets one from `{word} {of} derives {kind} {{ ... }}`")
            };
            self.report(d.note(note));
            return Some(Ty::Bad);
        }
        if decl.statics.is_empty() && decl.methods.is_empty() {
            return None;
        }
        let all = decl.statics.iter().map(|(n, _)| n).chain(decl.methods.iter().map(|(n, _)| n));
        let hint = if name.s == "new" {
            Some(format!("write `{0} {{ ... }}`, or a function `fn {0}.new(): {0} ... end`", decl.name))
        } else {
            self.hint_member(&name.s, all)
        };
        self.error_hint(name.span, format!("the type `{}` has no `{}`", decl.name, name.s), hint);
        Some(Ty::Bad)
    }
}
