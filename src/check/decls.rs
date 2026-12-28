//! Turning written types, declarations and signatures into [`Ty`]s.

use std::collections::HashSet;
use std::rc::Rc;

use super::facts::What;
use super::{Checker, TypeDef};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::types::*;

const BUILTIN_TYPES: &[&str] = &["boolean", "number", "integer", "string", "unknown", "never", "Fiber", "layer"];

impl Checker<'_> {
    /// Declare every type first, then resolve the fields, so declarations can
    /// refer to each other in any order.
    pub(super) fn declare_types(&mut self, decls: &[TypeDecl]) {
        let mut open = Vec::new();
        for d in decls {
            let name = &d.name;
            let mut taken = true;
            if BUILTIN_TYPES.contains(&name.s.as_str()) {
                self.error(name.span, format!("`{}` is built in and can't be declared", name.s));
            } else if self.types.contains_key(&name.s) || self.pending_aliases.contains_key(&name.s) {
                self.error(name.span, format!("`{}` is already defined", name.s));
            } else {
                taken = false;
            }
            // Its cases still need to know what they belong to.
            if taken && !matches!(d.kind, TypeDeclKind::Enum(_)) {
                continue;
            }
            let decl = Decl {
                module: self.module.clone(),
                name: name.s.clone(),
                generics: self.make_generics(&d.generics),
                fields: Vec::new(),
                derives: self.derives(d),
                renamed: d.renamed.iter().map(|(n, outside)| (n.s.clone(), outside.clone())).collect(),
                statics: Vec::new(),
                places: match &d.kind {
                    TypeDeclKind::Record(f)
                    | TypeDeclKind::Interface(f)
                    | TypeDeclKind::Error(f)
                    | TypeDeclKind::Service(f) => {
                        let methods = d.methods.iter().map(|(n, _)| n);
                        f.iter().map(|(n, _)| n).chain(methods).map(|n| (n.s.clone(), n.span)).collect()
                    }
                    TypeDeclKind::Alias(_)
                    | TypeDeclKind::Enum(_)
                    | TypeDeclKind::Newtype(_)
                    | TypeDeclKind::Database(_)
                    | TypeDeclKind::Styles(_) => Default::default(),
                },
                schema: None,
                read: d.read.iter().map(|n| n.s.clone()).collect(),
                methods: Vec::new(),
                interface: matches!(d.kind, TypeDeclKind::Interface(_)),
                native: self.native,
                opaque: d.opaque,
                // `declare_enum` says which.
                case: d.case.as_ref().map(|c| Variant { of: 0, tag: c.tag.clone(), text: c.text.clone() }),
            };
            for g in &d.generics {
                if g.kind != GenericKind::Type {
                    self.error(g.name.span, "only functions can have error or service parameters");
                }
            }
            let def = match &d.kind {
                TypeDeclKind::Record(_) | TypeDeclKind::Interface(_) => {
                    self.world.records.push(decl);
                    TypeDef::Record(self.world.records.len() as u32 - 1)
                }
                TypeDeclKind::Enum(cases) => {
                    let def = TypeDef::Enum(self.declare_enum(decl, cases));
                    if taken {
                        continue;
                    }
                    def
                }
                TypeDeclKind::Error(_) => {
                    if name.s == "Ok" {
                        let d = Diag::new(name.span, "an error can't be called `Ok`");
                        self.report(d.note("in a `match`, `Ok` is the case for a call that didn't fail"));
                    }
                    self.world.errors.push(decl);
                    TypeDef::Error(self.world.errors.len() as u32 - 1)
                }
                TypeDeclKind::Service(_) | TypeDeclKind::Database(_) => {
                    self.world.services.push(decl);
                    TypeDef::Service(self.world.services.len() as u32 - 1)
                }
                TypeDeclKind::Newtype(base) => {
                    let base = match &base.kind {
                        TypeKind::Name(n, _) if n.s == "string" => Ty::Str,
                        TypeKind::Name(n, _) if n.s == "number" => Ty::Num,
                        TypeKind::Name(n, _) if n.s == "integer" => Ty::Int,
                        _ => {
                            let d = Diag::new(base.span, "a `newtype` stands for `string`, `number` or `integer`");
                            self.report(d.note("a `record` with one field works for anything else"));
                            Ty::Bad
                        }
                    };
                    self.world.newtypes.push(name.s.clone());
                    let id = self.world.newtypes.len() as u32 - 1;
                    TypeDef::New(if base == Ty::Bad { Ty::Bad } else { Ty::New(id, Rc::new(base)) })
                }
                TypeDeclKind::Styles(styles) => TypeDef::Styles(styles.sheet.clone()),
                TypeDeclKind::Alias(_) => {
                    self.pending_aliases.insert(name.s.clone(), d.clone());
                    continue;
                }
            };
            self.types.insert(name.s.clone(), def.clone());
            open.push((d, def));
        }
        for d in decls {
            self.places.insert(d.name.s.clone(), (self.module.clone(), d.name.span));
        }
        for d in decls {
            self.force_alias(&d.name.s);
            self.find_type_at(&d.name);
        }
        for (d, def) in open {
            match (&d.kind, def) {
                (TypeDeclKind::Record(fields) | TypeDeclKind::Interface(fields), TypeDef::Record(id)) => {
                    let generics = self.world.records[id as usize].generics.clone();
                    self.generics.push(generics);
                    let fields = self.fields(fields);
                    let mut methods: Vec<(String, FnTy)> = Vec::new();
                    for (name, f) in &d.methods {
                        let ty = Type { span: name.span, kind: TypeKind::Fn(Box::new(f.clone())) };
                        let Ty::Fn(f) = self.resolve(&ty) else { continue };
                        if fields.iter().map(|(n, _)| n).chain(methods.iter().map(|(n, _)| n)).any(|n| *n == name.s) {
                            self.error(name.span, format!("`{}` is declared twice", name.s));
                        } else {
                            methods.push((name.s.clone(), (*f).clone()));
                        }
                    }
                    self.generics.pop();
                    let decl = &mut self.world.records[id as usize];
                    (decl.fields, decl.methods) = (fields, methods);
                }
                (TypeDeclKind::Error(fields), TypeDef::Error(id)) => {
                    let fields = self.fields(fields);
                    self.world.errors[id as usize].fields = fields;
                }
                (TypeDeclKind::Service(fields), TypeDef::Service(id)) => {
                    let fields = self.fields(fields);
                    self.world.services[id as usize].fields = fields;
                    self.probe_members(id);
                }
                (TypeDeclKind::Database(db), TypeDef::Service(id)) => self.declare_database(id, db),
                (_, TypeDef::Styles(Some(sheet))) => self.declare_styles(&d.name, &sheet),
                _ => {}
            }
        }
        for (name, _) in decls.iter().filter(|d| d.derives.is_empty()).flat_map(|d| &d.renamed) {
            self.error(name.span, "another name only matters for a record that derives `Json` or `Row`");
        }
        for d in decls.iter().filter(|d| !d.derives.is_empty()) {
            self.derive(d);
        }
        // These come last, so that they can look into every record.
        for d in decls.iter().filter(|d| !d.derives.is_empty()) {
            self.derive_with(d);
        }
        for (name, _) in decls.iter().filter(|d| d.derives.is_empty()).flat_map(|d| &d.options) {
            self.error(name.span, "options are for what a record derives, and this derives nothing");
        }
    }

    /// Whether the records of a union can be told apart. Reports it if not.
    fn is_union(&mut self, span: Span, t: &Ty) -> bool {
        let all = t.members();
        if all.len() < 2 || self.world.tag_field(&all).is_some() {
            return true;
        }
        let name = |id: u32| self.world.records[id as usize].name.clone();
        if let Some((id, _)) = all.iter().find(|(id, _)| self.world.case(*id).is_none()) {
            let d = Diag::new(span, format!("`|` joins the cases of enums, and `{}` is a record", name(*id)));
            self.report(d.note(format!(
                "declare an `enum`, with the fields in its cases or a record in each, as in `enum Name {{ First {{ value: {} }}, ... }}`",
                name(*id)
            )));
            return false;
        }
        let cases: Vec<(u32, &Variant)> = all.iter().filter_map(|(id, _)| Some((*id, self.world.case(*id)?))).collect();
        let (first, case) = &cases[0];
        let d = if let Some((other, c)) = cases.iter().find(|(_, c)| c.tag != case.tag) {
            let (a, b) = (name(*first), name(*other));
            let msg = format!("`{}` tells which case `{a}` is, and `{}` which `{b}` is", case.tag, c.tag);
            Diag::new(span, msg).note("give their enums the same `tag`, as in `enum Name with { tag = \"kind\" }`")
        } else {
            let twins = cases.iter().enumerate().find_map(|(i, (b, c))| {
                cases[..i].iter().find(|(_, other)| other.text == c.text).map(|(a, _)| (*a, *b, c))
            });
            let Some((a, b, c)) = twins else { return true };
            let msg = format!("`{}` and `{}` both have the text \"{}\"", name(a), name(b), c.text);
            Diag::new(span, msg).note("give one of them another in its enum, as in `Name as \"text\"`")
        };
        self.report(d);
        false
    }

    /// The cases are records that have been declared just before.
    fn declare_enum(&mut self, decl: Decl, names: &[Name]) -> u32 {
        let of = self.world.enums.len() as u32;
        let mut cases = Vec::new();
        for name in names {
            let Some(TypeDef::Record(id)) = self.types.get(&name.s) else { continue };
            let record = &mut self.world.records[*id as usize];
            // Another type may have the name, which is an error already.
            let own = record.module == self.module && cases.iter().all(|(other, _)| other != id);
            let Some(case) = record.case.as_mut().filter(|c| own && c.of == 0) else { continue };
            case.of = of;
            let param =
                |g: &Generic| decl.generics.iter().find(|p| p.name == g.name).map_or(Ty::Bad, |p| Ty::Var(p.id));
            cases.push((*id, record.generics.iter().map(param).collect()));
        }
        let broken = cases.len() != names.len();
        self.world.enums.push(Enum { decl, cases, broken });
        of
    }

    pub(super) fn own_types(&self, decls: &[TypeDecl]) -> std::collections::HashMap<String, TypeDef> {
        decls.iter().filter_map(|d| Some((d.name.s.clone(), self.types.get(&d.name.s)?.clone()))).collect()
    }

    fn fields(&mut self, fields: &[(Name, Type)]) -> Vec<(String, Ty)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for (name, ty) in fields {
            if name.s == "_tag" {
                self.error(name.span, "`_tag` is reserved for the runtime");
            } else if !seen.insert(name.s.clone()) {
                self.error(name.span, format!("field `{}` is declared twice", name.s));
            } else {
                out.push((name.s.clone(), self.resolve(ty)));
            }
        }
        out
    }

    /// Resolve an alias on first use. While it is being resolved it is absent
    /// from both tables, which is how a cycle is noticed.
    fn force_alias(&mut self, name: &str) {
        let Some(d) = self.pending_aliases.remove(name) else { return };
        let TypeDeclKind::Alias(target) = &d.kind else { return };
        let generics = self.make_generics(&d.generics);
        self.resolving.push(name.to_string());
        let outer = std::mem::replace(&mut self.generics, vec![generics.clone()]);
        let ty = self.resolve(target);
        self.generics = outer;
        self.resolving.pop();
        self.types.insert(name.to_string(), TypeDef::Alias(generics, ty));
    }

    fn make_generics(&mut self, generics: &[GenericName]) -> Vec<Generic> {
        let mut out: Vec<Generic> = Vec::new();
        for g in generics {
            if out.iter().any(|o| o.name == g.name.s) {
                self.error(g.name.span, format!("`{}` is declared twice", g.name.s));
            }
            let id = self.world.fresh_param(&g.name.s);
            out.push(Generic { kind: g.kind, name: g.name.s.clone(), id });
        }
        out
    }

    fn find_generic(&self, name: &str) -> Option<&Generic> {
        self.generics.iter().rev().flatten().find(|g| g.name == name)
    }

    pub(super) fn find_type(&mut self, name: &str) -> Option<TypeDef> {
        self.force_alias(name);
        self.types.get(name).cloned()
    }

    /// Look up a type that the program mentions at `name`.
    pub(super) fn find_type_at(&mut self, name: &Name) -> Option<TypeDef> {
        let def = self.find_type(&name.s);
        match &def {
            Some(def) => self.mark(name, What::Type(def.clone()), self.places.get(&name.s).cloned()),
            None => self.complete_type(name),
        }
        def
    }

    /// The type for a written type.
    pub(super) fn resolve(&mut self, t: &Type) -> Ty {
        match &t.kind {
            TypeKind::Nil => Ty::Nil,
            TypeKind::Array(x) => self.resolve(x).array(),
            TypeKind::Optional(x) => self.resolve(x).opt(),
            TypeKind::Read(x) => {
                let inner = self.resolve(x);
                if !matches!(inner.non_nil(), Ty::Array(_) | Ty::Map(..) | Ty::Read(_) | Ty::Bad) {
                    let d = Diag::new(t.span, "`read` goes before the type of a list or a map");
                    self.report(d.note("for a field that can't change, put it before the field's name"));
                    return Ty::Bad;
                }
                inner.read()
            }
            TypeKind::Map(k, v) => {
                let key = self.resolve(k);
                if key.accepts_nil() && key != Ty::Bad {
                    self.error(k.span, "the keys of a map can't be nil");
                }
                Ty::Map(Rc::new(key), Rc::new(self.resolve(v).non_nil()))
            }
            TypeKind::Text(s) => Ty::text(s),
            TypeKind::Union(all) => {
                let mut out = Ty::Never;
                for part in all {
                    let ty = self.resolve(part);
                    let allowed = matches!(ty.non_nil(), Ty::Never | Ty::Errs(..) | Ty::Bad)
                        || matches!((out.non_nil(), ty.non_nil()), (Ty::Texts(_), Ty::Texts(_)))
                        || !out.non_nil().members().is_empty() && !ty.non_nil().members().is_empty();
                    let first = out == Ty::Never || matches!(out, Ty::Nil);
                    match self.unite(&out, &ty) {
                        Some(j) if allowed || first => out = j,
                        _ => {
                            let (a, b) = (out.non_nil(), ty.non_nil());
                            let d =
                                Diag::new(part.span, "a union joins texts, records or errors, but not a mix of them");
                            let note = match (&a, &b) {
                                (Ty::Texts(_), Ty::Str) | (Ty::Str, Ty::Texts(_)) => {
                                    "`string` already allows every text".to_string()
                                }
                                (Ty::Rec(..) | Ty::Union(_), Ty::Rec(..) | Ty::Union(_)) => {
                                    "the same record can't be in it with different types".to_string()
                                }
                                _ => format!("this is `{}`, after `{}`", self.world.show(&b), self.world.show(&a)),
                            };
                            self.report(d.note(note));
                            return Ty::Bad;
                        }
                    }
                }
                let parts = out.non_nil().members();
                if parts.len() > 1 && parts.iter().any(|(id, _)| self.world.records[*id as usize].interface) {
                    let d = Diag::new(t.span, "`|` can't join interfaces");
                    self.report(d.note("nothing tells what stands behind an interface from the other records"));
                    return Ty::Bad;
                }
                if self.is_union(t.span, &out.non_nil()) {
                    out
                } else {
                    Ty::Bad
                }
            }
            TypeKind::Tuple(_) => {
                self.error(t.span, "several values are only allowed as the result of a declared function");
                Ty::Bad
            }
            TypeKind::Fn(f) => {
                let generics = self.make_generics(&f.generics);
                self.generics.push(generics.clone());
                let params: Vec<Ty> = f.params.iter().map(|(_, p)| self.resolve(p)).collect();
                let variadic = f.variadic.as_ref().map(|v| self.resolve(v));
                let (rets, eff) = self.signature(&f.sig);
                self.generics.pop();
                self.check_effect_params(&f.generics, &generics, &params);
                Ty::Fn(Rc::new(FnTy { generics, params, variadic, rets, eff }))
            }
            TypeKind::Layer(names, sig) => {
                let gives: Set = names.iter().filter_map(|n| self.service(n)).collect();
                if gives.is_empty() {
                    return Ty::Bad;
                }
                let (_, eff) = self.signature(sig);
                Ty::Layer(Rc::new(LayerTy { gives, eff: Eff { fiber: true, ..eff } }))
            }
            TypeKind::Name(name, args) => self.resolve_name(name, args),
        }
    }

    /// The service that `name` provides, or an error.
    pub(super) fn service(&mut self, name: &Name) -> Option<u32> {
        match self.find_type_at(name) {
            Some(TypeDef::Service(id)) => return Some(id),
            Some(TypeDef::Alias(_, Ty::Bad)) => {}
            _ if name.s == "Fiber" => {
                self.error(name.span, "`Fiber` can't be provided; only running the program does that");
            }
            _ => self.error_hint(name.span, format!("there is no service `{}`", name.s), self.hint_type(&name.s)),
        }
        None
    }

    fn resolve_name(&mut self, name: &Name, args: &[Type]) -> Ty {
        let args_ty: Vec<Ty> = args.iter().map(|a| self.resolve(a)).collect();
        let count = |c: &mut Self, want: usize| {
            let ok = want == args.len();
            if !ok {
                c.error(
                    name.span,
                    format!("`{}` takes {want} type parameter{}, found {}", name.s, plural(want), args.len()),
                );
            }
            ok
        };
        if let Some(g) = self.find_generic(&name.s).cloned() {
            // The errors a function can fail with are also values.
            if g.kind == GenericKind::Errors {
                count(self, 0);
                return Ty::Errs(Set::new(), Set::from([g.id]));
            }
            if g.kind != GenericKind::Type {
                self.error(name.span, format!("`{}` stands for {}, not a type", name.s, kind_name(g.kind)));
                return Ty::Bad;
            }
            count(self, 0);
            return Ty::Var(g.id);
        }
        let basic = match name.s.as_str() {
            "boolean" => Some(Ty::Bool),
            "number" => Some(Ty::Num),
            "integer" => Some(Ty::Int),
            "string" => Some(Ty::Str),
            "unknown" => Some(Ty::Unknown),
            "never" => Some(Ty::Never),
            _ => None,
        };
        if let Some(t) = basic {
            return t;
        }
        match self.find_type_at(name) {
            Some(TypeDef::Record(id)) => {
                let want = self.world.records[id as usize].generics.len();
                if count(self, want) {
                    Ty::Rec(id, args_ty)
                } else {
                    Ty::Bad
                }
            }
            Some(TypeDef::Enum(id)) => {
                let want = self.world.enums[id as usize].decl.generics.len();
                if count(self, want) {
                    self.world.enum_ty(id, &args_ty)
                } else {
                    Ty::Bad
                }
            }
            Some(TypeDef::Error(id)) => {
                count(self, 0);
                Ty::Errs(Set::from([id]), Set::new())
            }
            Some(TypeDef::Styles(_)) => {
                self.error(name.span, format!("`{}` is a CSS file, not a type", name.s));
                Ty::Bad
            }
            Some(TypeDef::Service(id)) => {
                count(self, 0);
                Ty::Svc(id)
            }
            Some(TypeDef::New(t)) => {
                count(self, 0);
                t
            }
            Some(TypeDef::Alias(generics, ty)) => {
                if ty != Ty::Bad && !count(self, generics.len()) {
                    return Ty::Bad;
                }
                Subst::for_generics(&generics, &args_ty).ty(&ty)
            }
            None => {
                let (msg, hint) = if self.resolving.contains(&name.s) {
                    (format!("the type `{}` refers to itself; use a `record` for that", name.s), None)
                } else if name.s == "Fiber" {
                    ("`Fiber` can only follow `requires`".to_string(), None)
                } else {
                    (format!("there is no type `{}`", name.s), self.hint_type(&name.s))
                };
                self.error_hint(name.span, msg, hint);
                Ty::Bad
            }
        }
    }

    /// Result types and effects of a written signature.
    pub(super) fn signature(&mut self, sig: &Sig) -> (Vec<Ty>, Eff) {
        let rets = match &sig.ret {
            None => Vec::new(),
            Some(Type { kind: TypeKind::Tuple(all), .. }) => all.iter().map(|t| self.resolve(t)).collect(),
            Some(t) => vec![self.resolve(t)],
        };
        let mut eff = Eff::default();
        for name in sig.errors.iter().flatten() {
            if let Some(g) = self.find_generic(&name.s).cloned() {
                if g.kind == GenericKind::Errors {
                    eff.err_vars.insert(g.id);
                } else {
                    self.error(
                        name.span,
                        format!("`{0}` isn't an error; declare the parameter as `fails {0}`", name.s),
                    );
                }
                continue;
            }
            match self.find_type_at(name) {
                Some(TypeDef::Error(id)) => {
                    eff.errs.insert(id);
                }
                Some(TypeDef::Alias(_, Ty::Errs(set, _))) => eff.errs.extend(set),
                Some(TypeDef::Alias(_, Ty::Bad)) => {}
                Some(_) => self.error(name.span, format!("`{}` isn't an error", name.s)),
                None => self.error_hint(name.span, format!("there is no error `{}`", name.s), self.hint_type(&name.s)),
            }
        }
        for name in sig.services.iter().flatten() {
            if name.s == "Fiber" {
                eff.fiber = true;
                continue;
            }
            if let Some(g) = self.find_generic(&name.s).cloned() {
                if g.kind == GenericKind::Services {
                    eff.svc_vars.insert(g.id);
                } else {
                    self.error(
                        name.span,
                        format!("`{0}` isn't a service; declare the parameter as `requires {0}`", name.s),
                    );
                }
                continue;
            }
            match self.find_type_at(name) {
                Some(TypeDef::Service(id)) => {
                    eff.svcs.insert(id);
                }
                Some(TypeDef::Alias(_, Ty::Bad)) => {}
                Some(_) => self.error(name.span, format!("`{}` isn't a service", name.s)),
                None => {
                    self.error_hint(name.span, format!("there is no service `{}`", name.s), self.hint_type(&name.s))
                }
            }
        }
        (rets, eff.normal())
    }

    /// The type of a named function. What isn't written starts as "never
    /// returns, no effects" and is filled in by inference.
    pub(super) fn signature_of(&mut self, def: &FnDef) -> FnTy {
        let generics = self.make_generics(&def.generics);
        self.generics.push(generics.clone());
        let mut params = Vec::new();
        // `declare_member` reports what is wrong with the record itself.
        let odd = def.owner.as_ref().is_some_and(|o| o.method && !self.names_generics(o));
        for (i, p) in def.params.iter().enumerate() {
            let known = p.ty.as_ref().filter(|_| i > 0 || !odd);
            let t = known.map_or(Ty::Bad, |t| self.resolve(t));
            params.push(if p.default.is_some() { t.opt() } else { t });
        }
        let variadic = def.rest.as_ref().map(|p| self.rest_type(p, None));
        let (mut rets, eff) = self.signature(&def.sig);
        self.generics.pop();
        self.check_effect_params(&def.generics, &generics, &params);
        if def.sig.is_empty() && !self.exported_fns.contains(&def.span) {
            rets = vec![Ty::Never];
        }
        FnTy { generics, params, variadic, rets, eff }
    }

    /// The type of each argument that `...parts` takes.
    pub(super) fn rest_type(&mut self, p: &Param, given: Option<Ty>) -> Ty {
        let (t, span) = match (&p.ty, given) {
            (Some(t), _) => (self.resolve(t), t.span),
            (None, Some(t)) => (t, p.name.span),
            _ => {
                let msg = format!("parameter `{0}` needs a type, as in `...{0}: string`", p.name.s);
                self.error(p.name.span, msg);
                return Ty::Bad;
            }
        };
        if matches!(t, Ty::Nil | Ty::Opt(_)) {
            let d = Diag::new(span, format!("`{}` is a list, which can't hold nil", p.name.s));
            self.report(d.note("leave out the `?`"));
            return Ty::Bad;
        }
        t
    }

    /// An error or service parameter is worked out from a callback or a layer, so
    /// at least one parameter of that kind has to mention it.
    fn check_effect_params(&mut self, written: &[GenericName], generics: &[Generic], params: &[Ty]) {
        for (w, g) in written.iter().zip(generics) {
            let mut found = g.kind == GenericKind::Type;
            for p in params {
                let mut leaf = |t: &Ty| {
                    let eff = match t {
                        Ty::Fn(f) => &f.eff,
                        Ty::Layer(l) => &l.eff,
                        _ => return None,
                    };
                    found |= eff.err_vars.contains(&g.id) || eff.svc_vars.contains(&g.id);
                    None
                };
                map_ty(p, &mut leaf, &Eff::clone);
            }
            if !found {
                self.error(
                    w.name.span,
                    format!(
                        "nothing determines `{}`; it must appear in the type of a callback or layer parameter",
                        g.name
                    ),
                );
            }
        }
    }
}

pub(super) fn plural(n: usize) -> &'static str {
    if n == 1 {
        ""
    } else {
        "s"
    }
}

fn kind_name(k: GenericKind) -> &'static str {
    match k {
        GenericKind::Type => "a type",
        GenericKind::Errors => "errors",
        GenericKind::Services => "services",
    }
}
