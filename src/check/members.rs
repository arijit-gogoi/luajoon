//! Functions that belong to a record or an enum: methods, others such as `User.new`, and
//! operators. Also interfaces, which take every record with the right members.
//!
//! A method of an enum is one of each case, too. A value whose cases all belong to that enum
//! is given to the enum's own function; a mix of enums has to look for the case first.
//!
//! Records stay plain tables. The compiler knows the type, so `user:greet()` becomes
//! `User.greet(user)`. Only where a record is passed on as an interface with methods,
//! which hides its type, does the table get a metatable; see `Notes::views`.

use super::narrow::Lost;
use super::relate::Mismatch;
use super::{Checker, Origin, Table, TypeDef, View};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::types::*;

/// The operators that a record can define, and how many values each one takes.
const OPERATORS: &[(&str, &str, usize)] = &[
    ("+", "__add", 2),
    ("-", "__sub", 2),
    ("*", "__mul", 2),
    ("/", "__div", 2),
    ("%", "__mod", 2),
    ("^", "__pow", 2),
    ("..", "__concat", 2),
    ("==", "__eq", 2),
    ("~=", "__eq", 2),
    ("<", "__lt", 2),
    (">", "__lt", 2),
    ("<=", "__le", 2),
    (">=", "__le", 2),
    ("-", "__unm", 1),
    ("#", "__len", 1),
];

/// Two values and what stands between them.
pub(super) struct Operation<'a> {
    pub(super) id: ExprId,
    pub(super) span: Span,
    pub(super) op: &'a str,
    pub(super) left: (&'a Expr, &'a Ty),
    pub(super) right: Option<(&'a Expr, &'a Ty)>,
}

impl Checker<'_> {
    // Declaring ------------------------------------------------------------------------

    /// Whether `fn Box<T>:get` names as many type parameters as the record has.
    pub(super) fn names_generics(&mut self, owner: &Owner) -> bool {
        let of = match self.find_type_at(&owner.name) {
            Some(TypeDef::Record(id)) => Holder::Record(id),
            Some(TypeDef::Enum(id)) => Holder::Enum(id),
            _ => return true,
        };
        self.world.holder(of).generics.len() == owner.generics
    }

    /// Add a function such as `User:greet` or `User.new` to its record or enum.
    pub(super) fn declare_member(&mut self, owner: &Owner, sig: &FnTy) {
        let (at, name) = (owner.name.span, &owner.name.s);
        let of = match self.find_type_at(&owner.name) {
            Some(TypeDef::Record(id)) => Holder::Record(id),
            Some(TypeDef::Enum(id)) => Holder::Enum(id),
            Some(TypeDef::Alias(_, Ty::Bad)) => return,
            Some(_) => {
                return self.error(at, format!("`{name}` isn't a record or an enum, so it can't have functions"));
            }
            None => {
                let hint = self.hint_type(name);
                return self.error_hint(at, format!("there is no type `{name}`"), hint);
            }
        };
        let decl = self.world.holder(of).clone();
        let member = &owner.member;
        if decl.interface {
            let d = Diag::new(at, format!("`{name}` is an interface, which only says what a record must have"));
            return self.report(d.note("write the method for each record"));
        }
        if decl.module != self.module {
            let d = Diag::new(at, format!("only the module that declares `{name}` can give it functions"));
            return self.report(d.note(format!("write one that takes it, as in `fn {}(it: {name})`", member.s)));
        }
        if owner.method && !self.names_generics(owner) {
            let names: Vec<&str> = decl.generics.iter().map(|g| &*g.name).collect();
            let (msg, rest) = match names.len() {
                0 => (format!("`{name}` has no type parameters"), String::new()),
                _ => (format!("name the type parameters of `{name}` here"), format!("<{}>", names.join(", "))),
            };
            let d = Diag::new(at, msg);
            return self.report(d.note(format!("write `fn {name}{rest}:{}(...)`", member.s)));
        }
        let taken = if decl.field(&member.s).is_some() {
            Some("a field")
        } else if decl.method(&member.s).is_some() {
            Some("a method")
        } else if decl.statics.iter().any(|(n, _)| *n == member.s) {
            Some("a function")
        } else {
            None
        };
        if let Some(what) = taken {
            return self.error(member.span, format!("`{name}` already has {what} called `{}`", member.s));
        }
        let cases = if let Holder::Enum(id) = of { self.world.enums[id as usize].cases.clone() } else { Vec::new() };
        let has = |(id, _): &&(u32, Vec<Ty>)| {
            let case = &self.world.records[*id as usize];
            case.field(&member.s).is_some() || case.method(&member.s).is_some()
        };
        if let Some((id, _)) = cases.iter().find(has).filter(|_| owner.method) {
            let case = &self.world.records[*id as usize];
            let what = if case.field(&member.s).is_some() { "field" } else { "method" };
            let d =
                Diag::new(member.span, format!("the case `{}` already has a {what} called `{}`", case.name, member.s));
            return self.report(d.note(format!("a method of `{name}` belongs to each of its cases")));
        }
        if member.s.starts_with("__") && !self.check_operator(owner, sig) {
            return;
        }
        let decl = self.world.holder_mut(of);
        decl.places.insert(member.s.clone(), member.span);
        if !owner.method {
            decl.statics.push((member.s.clone(), Ty::Fn(std::rc::Rc::new(sig.clone()))));
        } else if let Some(Ty::Rec(..) | Ty::Union(_)) = sig.params.first() {
            // Each method can call the parameters of its record what it likes.
            let own: Vec<Ty> = decl.generics.iter().map(|g| Ty::Var(g.id)).collect();
            let (of_record, rest) = sig.generics.split_at(owner.generics.min(sig.generics.len()));
            let f = FnTy { generics: rest.to_vec(), params: sig.params[1..].to_vec(), ..sig.clone() };
            let f = Subst::for_generics(of_record, &own).function(&f);
            decl.methods.push((member.s.clone(), f));
            for (id, _) in &cases {
                let case = &self.world.records[*id as usize];
                let own = case.generics.iter().map(|g| Ty::Var(g.id)).collect();
                let (_, f) = self.world.enum_method(&[(*id, own)], &member.s).expect("declared above");
                self.world.records[*id as usize].methods.push((member.s.clone(), f));
            }
            let case = |(id, _): &(u32, Vec<Ty>)| self.world.records[*id as usize].name.clone();
            let cases: Vec<String> = cases.iter().map(case).collect();
            cases.iter().for_each(|case| self.make(case));
            if !cases.is_empty() && !self.notes.enums.iter().any(|(n, _)| n == name) {
                self.notes.enums.push((name.clone(), cases));
            }
        }
        self.make(name);
    }

    /// The program needs a table for the functions of this type.
    fn make(&mut self, name: &str) {
        if !self.notes.made.iter().any(|(n, ..)| n == name) {
            self.notes.made.push((name.to_string(), "", String::new()));
        }
    }

    fn check_operator(&mut self, owner: &Owner, sig: &FnTy) -> bool {
        let name = &owner.member;
        let Some((op, _, count)) = OPERATORS.iter().find(|(_, n, _)| *n == name.s) else {
            let d = Diag::new(name.span, format!("a type can't define `{}`", name.s));
            self.report(d.note(match name.s.as_str() {
                "__tostring" => "write a method such as `fn User:text(): string`, and call it".to_string(),
                _ => {
                    let mut all: Vec<&str> = OPERATORS.iter().map(|(_, n, _)| *n).collect();
                    all.dedup();
                    format!("it can define `{}`", all.join("`, `"))
                }
            }));
            return false;
        };
        let result = match name.s.as_str() {
            "__eq" | "__lt" | "__le" => Some(Ty::Bool),
            "__len" => Some(Ty::Num),
            _ => None,
        };
        let wrong = if !owner.method {
            Some(format!("write `fn {}:{}`, with `:`", owner.name.s, name.s))
        } else if sig.params.len() != *count || sig.variadic.is_some() || sig.generics.len() > owner.generics {
            Some(match count {
                2 => format!("`{op}` has two sides, so `{}` takes one parameter besides `self`", name.s),
                _ => format!("`{}` takes no parameters besides `self`", name.s),
            })
        } else if sig.rets.len() != 1
            || result.as_ref().is_some_and(|r| sig.rets[0] != *r && !(*r == Ty::Num && sig.rets[0] == Ty::Int))
        {
            let what = result.map_or("one value".to_string(), |r| format!("a `{}`", self.world.show(&r)));
            Some(format!("`{}` must return {what}", name.s))
        } else {
            None
        };
        if let Some(why) = &wrong {
            self.error(name.span, why.clone());
        }
        wrong.is_none()
    }

    // Using -------------------------------------------------------------------------------

    /// The methods that every value of type `t` has.
    pub(super) fn methods_of(&self, t: &Ty) -> Vec<(String, FnTy)> {
        let of = |(id, args): &(u32, Vec<Ty>)| -> Vec<(String, FnTy)> {
            let decl = &self.world.records[*id as usize];
            let s = Subst::for_generics(&decl.generics, args);
            decl.methods.iter().map(|(n, f)| (n.clone(), s.function(f))).collect()
        };
        let all = t.members();
        let Some(first) = all.first() else { return Vec::new() };
        let shared = |n: &str| all.iter().all(|(id, _)| self.world.records[*id as usize].method(n).is_some());
        of(first).into_iter().filter(|(n, _)| shared(n)).collect()
    }

    fn known_table(&mut self, table: Table) -> usize {
        if let Some(i) = self.notes.tables.iter().position(|t| *t == table) {
            return i;
        }
        self.notes.tables.push(table);
        self.notes.tables.len() - 1
    }

    /// Where the running program finds the functions of a value of type `t`.
    fn view_of(&mut self, t: &Ty) -> Option<View> {
        let all = t.members();
        if let [(id, _)] = all.as_slice() {
            return Some(self.table_of(Holder::Record(*id)));
        }
        let tag = self.world.tag_field(&all)?;
        let case = |(id, _): &(u32, Vec<Ty>)| {
            let decl = &self.world.records[*id as usize];
            (self.world.case_text(*id).to_string(), (decl.module.clone(), decl.name.clone()))
        };
        let cases = all.iter().map(case).collect();
        Some(View { table: self.known_table(Table::Union(cases)), tag: Some(tag) })
    }

    /// The table with the functions of one type.
    fn table_of(&mut self, of: Holder) -> View {
        let decl = self.world.holder(of);
        let table = Table::Record(decl.module.clone(), decl.name.clone());
        View { table: self.known_table(table), tag: None }
    }

    /// Note a use of a function of a type. Returns false if it doesn't exist yet.
    pub(super) fn use_member(&mut self, of: Holder, name: &str, span: Span) -> bool {
        let decl = self.world.holder(of);
        if decl.module != self.module {
            return true;
        }
        let of = decl.name.clone();
        match [":", "."].iter().find_map(|sep| self.find_var(&format!("{of}{sep}{name}"))) {
            Some(id) => self.reach_var(span, id),
            None => true,
        }
    }

    /// The method `name` of a value, ready to be called without it. `None` if there
    /// is no such method.
    pub(super) fn find_method(&mut self, e: &Expr, recv: &Ty, name: &Name) -> Option<Ty> {
        let all = recv.members();
        let (first, _) = all.first()?;
        if let Some((of, f)) = self.world.enum_method(&all, &name.s) {
            let of = Holder::Enum(of);
            let f = Ty::Fn(std::rc::Rc::new(f));
            if !self.use_member(of, &name.s, name.span) {
                return Some(Ty::Bad);
            }
            let def = self.place_in(of, &name.s);
            self.mark(name, super::What::Function(f.clone()), def);
            if self.muted == 0 {
                let view = self.table_of(of);
                self.notes.sends.insert(e.id, view);
            }
            return Some(f);
        }
        let mut found: Option<FnTy> = None;
        for (id, args) in &all {
            let decl = &self.world.records[*id as usize];
            let f = Subst::for_generics(&decl.generics, args).function(decl.method(&name.s)?);
            let Some(before) = &mut found else {
                found = Some(f);
                continue;
            };
            let same = before.params == f.params && before.variadic == f.variadic && before.generics == f.generics;
            let rets: Option<Vec<Ty>> = match before.rets.len() == f.rets.len() {
                true => before.rets.iter().zip(&f.rets).map(|(a, b)| self.join(a, b)).collect(),
                false => None,
            };
            let Some(rets) = rets.filter(|_| same) else {
                let (shown, of) = (self.world.show_fn(&f), &self.world.records[*id as usize].name);
                let msg = format!("`{}` isn't the same in every `{}`", name.s, self.world.show(recv));
                let d = Diag::new(name.span, msg).note(format!("in `{of}` it is `{shown}`; use `match` to pick one"));
                self.report(d);
                return Some(Ty::Bad);
            };
            before.rets = rets;
            before.eff = before.eff.union(&f.eff);
        }
        let f = Ty::Fn(std::rc::Rc::new(found?));
        for (id, _) in &all {
            if !self.use_member(self.world.home(*id, &name.s), &name.s, name.span) {
                return Some(Ty::Bad);
            }
        }
        let own = all.len() == 1 && self.world.records[*first as usize].has_own_methods();
        // An editor goes by the last mark, which is the first record's.
        for (id, _) in all.iter().rev() {
            let def = self.place_in(self.world.home(*id, &name.s), &name.s);
            self.mark(name, super::What::Function(f.clone()), def);
        }
        if self.muted == 0 && !own {
            if let Some(view) = self.view_of(recv) {
                self.notes.sends.insert(e.id, view);
            }
        }
        Some(f)
    }

    /// The module and place that declare a field or method.
    fn place_in(&self, of: Holder, name: &str) -> Option<(String, Span)> {
        let decl = self.world.holder(of);
        decl.places.get(name).map(|at| (decl.module.clone(), *at))
    }

    /// Report that a record has no such method, unless a field of that name may do.
    pub(super) fn lacks_method(&mut self, recv: &Ty, name: &Name) -> bool {
        let all = recv.members();
        let decl = |c: &Self, id: u32| c.world.records[id as usize].clone();
        let lacks = |c: &Self, id: u32| {
            let d = decl(c, id);
            d.field(&name.s).is_none() && d.method(&name.s).is_none()
        };
        let Some((id, args)) = all.iter().find(|(id, _)| lacks(self, *id)) else { return false };
        if name.s == super::PLACEHOLDER {
            return false;
        }
        let of = self.world.show(&Ty::Rec(*id, args.clone()));
        let msg = match all.len() {
            _ if all.len() > 1 && all.iter().all(|(id, _)| lacks(self, *id)) => {
                format!("`{}` has no method `{}`", self.world.show(recv), name.s)
            }
            1 => format!("`{of}` has no method `{}`", name.s),
            _ => format!("this may be a `{of}`, which has no method `{}`", name.s),
        };
        self.error_hint(name.span, msg, self.hint_field(&name.s, recv));
        true
    }

    /// The type of `User.greet`, which takes the record first.
    pub(super) fn unbound(&self, of: Holder, method: &FnTy) -> Ty {
        let decl = self.world.holder(of);
        let own: Vec<Ty> = decl.generics.iter().map(|g| Ty::Var(g.id)).collect();
        let mut f = method.clone();
        f.generics = decl.generics.iter().chain(&method.generics).cloned().collect();
        let it = match of {
            Holder::Record(id) => Ty::Rec(id, own),
            Holder::Enum(id) => self.world.enum_ty(id, &own),
        };
        f.params.insert(0, it);
        Ty::Fn(std::rc::Rc::new(f))
    }

    // Operators ---------------------------------------------------------------------------

    /// What defines an operator or method for values of type `t`, if one type does.
    pub(super) fn defines(&self, t: &Ty, name: &str) -> Option<(Holder, FnTy)> {
        let all = t.non_nil().members();
        if let Some((of, f)) = self.world.enum_method(&all, name) {
            return Some((Holder::Enum(of), f));
        }
        let [(id, args)] = all.as_slice() else { return None };
        let decl = &self.world.records[*id as usize];
        let f = Subst::for_generics(&decl.generics, args).function(decl.method(name)?);
        Some((Holder::Record(*id), f))
    }

    /// The result of an operator that a record defines, or `None` if none does.
    pub(super) fn operator(&mut self, o: Operation) -> Option<Ty> {
        let count = if o.right.is_some() { 2 } else { 1 };
        let (_, name, _) = OPERATORS.iter().find(|(op, _, n)| *op == o.op && *n == count)?;
        let equality = *name == "__eq";
        // `a > b` is `b < a`.
        let (own, other) = match (o.op, o.right) {
            (">" | ">=", Some(right)) => (right, Some(o.left)),
            (_, right) => (o.left, right),
        };
        let Some((id, f)) = self.defines(own.1, name) else {
            let (id, _) = other.and_then(|(_, t)| self.defines(t, name)).filter(|_| !equality)?;
            if *own.1 == Ty::Bad {
                return Some(Ty::Bad);
            }
            let of = &self.world.holder(id).name;
            let msg = format!("`{}` is defined for `{of}` with the `{of}` first", o.op);
            let d = Diag::new(o.span, msg).note(format!("here it comes after a `{}`", self.world.show(own.1)));
            self.report(d);
            return Some(Ty::Bad);
        };
        if equality && other.is_some_and(|(_, t)| *t == Ty::Nil) {
            return None;
        }
        if own.1.accepts_nil() && !equality {
            self.error(own.0.span, format!("this may be nil; check it before using `{}`", o.op));
            return Some(Ty::Bad);
        }
        let f = self.instantiate(&f);
        if let (Some((e, got)), Some(want)) = (other, f.params.first()) {
            let got = if equality { got.non_nil() } else { got.clone() };
            self.fit(e, &got, want);
        }
        if !self.use_member(id, name, o.span) {
            return Some(Ty::Bad);
        }
        let shown = format!("{}:{name}", self.world.holder(id).name);
        // What stands between the two sides, or before the only one.
        let at = match o.right {
            Some((right, _)) => Span { start: o.left.0.span.end, end: right.span.start, ..o.span },
            None => Span { end: o.left.0.span.start, ..o.span },
        };
        let place = self.place_in(id, name);
        let what = super::What::Function(Ty::Fn(std::rc::Rc::new(f.clone())));
        self.mark(&Name { s: name.to_string(), span: at }, what, place);
        self.ran(o.id, &f.eff, Origin::new(o.span, Some(shown)));
        if self.muted == 0 {
            let view = self.table_of(id);
            self.notes.operators.insert(o.id, (view.table, name));
        }
        self.forget_fields(Lost::Changed(o.span));
        f.rets.first().cloned()
    }

    /// Whether any record defines an operator, which makes every operator a call.
    pub(super) fn has_operators(&self) -> bool {
        self.world.records.iter().any(|d| d.methods.iter().any(|(n, _)| n.starts_with("__")))
    }

    // Interfaces --------------------------------------------------------------------------

    fn interface(&self, t: &Ty) -> Option<&Decl> {
        match t {
            Ty::Rec(id, _) => Some(&self.world.records[*id as usize]).filter(|d| d.interface),
            _ => None,
        }
    }

    pub(super) fn is_interface(&self, t: &Ty) -> bool {
        self.interface(t).is_some()
    }

    /// Whether a value of type `from` has to be told its methods to be a `to`.
    pub(super) fn needs_view(&self, from: &Ty, to: &Ty) -> bool {
        let (from, to) = (self.apply(from).non_nil(), self.apply(to).non_nil());
        let own = |(id, _): &(u32, Vec<Ty>)| self.world.records[*id as usize].has_own_methods();
        let all = from.members();
        self.interface(&to).is_some_and(|d| !d.methods.is_empty()) && !all.is_empty() && !all.iter().all(own)
    }

    /// Note that `e`, which is a `got`, becomes a `want` here.
    pub(super) fn note_view(&mut self, e: &Expr, got: &Ty, want: &Ty) {
        if self.muted > 0 {
            return;
        }
        self.see_view(e, got, want);
        if !self.needs_view(got, want) {
            return;
        }
        let got = self.apply(got).non_nil();
        for (id, _) in got.members() {
            let names: Vec<String> = self.world.records[id as usize].methods.iter().map(|(n, _)| n.clone()).collect();
            for n in &names {
                self.use_member(self.world.home(id, n), n, e.span);
            }
        }
        if let Some(view) = self.view_of(&got) {
            self.notes.views.insert(e.id, view);
        }
    }

    /// Note what `impact` has to know: `got` needs all that the interface `want` names.
    fn see_view(&mut self, e: &Expr, got: &Ty, want: &Ty) {
        let (got, want) = (self.apply(got).non_nil(), self.apply(want).non_nil());
        let Some(decl) = self.interface(&want).filter(|_| got != want) else { return };
        let names = decl.fields.iter().map(|(n, _)| n).chain(decl.methods.iter().map(|(n, _)| n));
        let names: Vec<String> = names.cloned().collect();
        for (id, _) in got.members() {
            let places = names.iter().filter_map(|n| self.place_in(self.world.home(id, n), n));
            let views: Vec<_> = places.map(|p| (e.span, p)).collect();
            self.facts.views.extend(views);
        }
    }

    /// One of several values for the same place, such as the result of a case. Where
    /// an interface is expected, each is made one by itself, so that they can differ.
    pub(super) fn adapt(&mut self, e: &Expr, got: Ty, want: Option<&Ty>) -> Ty {
        let Some(want) = want.map(|w| self.apply(w).non_nil()).filter(|w| self.is_interface(w)) else { return got };
        let now = self.apply(&got);
        if now.non_nil() == want || now.non_nil().members().is_empty() || self.sub(&now.non_nil(), &want).is_err() {
            return got;
        }
        self.note_view(e, &now, &want);
        if now.accepts_nil() {
            want.opt()
        } else {
            want
        }
    }

    /// Whether the record `a` has all that the interface `b` asks for.
    pub(super) fn sub_interface(&mut self, a: &Ty, b: &Ty) -> Result<(), Mismatch> {
        let pair = (self.apply(a), self.apply(b));
        // Types can contain themselves; what is being checked can be relied on.
        if self.assumed.contains(&pair) {
            return Ok(());
        }
        self.assumed.push(pair);
        let fits = self.has_members(a, b);
        self.assumed.pop();
        fits
    }

    fn has_members(&mut self, a: &Ty, b: &Ty) -> Result<(), Mismatch> {
        let (Ty::Rec(from, _), Ty::Rec(to, _)) = (a, b) else { return Err(Mismatch::Type) };
        let why = |s: String| Err(Mismatch::Why(s));
        let (from, to) = (self.world.records[*from as usize].clone(), self.world.records[*to as usize].clone());
        let (of, into) = (&from.name, &to.name);
        let mut fields = self.fields_of(a);
        if from.opaque {
            // Behind an interface, nothing would tell other modules what they can't change.
            fields.iter_mut().for_each(|(_, t)| *t = t.read_all());
        }
        for (name, want) in self.fields_of(b) {
            let Some((_, have)) = fields.iter().find(|(n, _)| *n == name) else {
                let method = from.method(&name).is_some();
                let tail = if method { ", only a method" } else { "" };
                return why(format!("`{of}` has no field `{name}`{tail}"));
            };
            if to.reads(&name) {
                if self.sub_inside(have, &want).is_err() {
                    let (have, want) = (self.world.show(have), self.world.show(&self.apply(&want)));
                    return why(format!("`{name}` is `{have}` in `{of}`, and `{into}` needs `{want}`"));
                }
            } else if from.reads(&name) || from.opaque {
                return why(format!("`{name}` can't be changed in `{of}`; write `read {name}` in `{into}`"));
            } else if self.same(have, &want).is_err() {
                let (have, want) = (self.world.show(have), self.world.show(&self.apply(&want)));
                return why(format!("`{name}` is `{have}` in `{of}`, and exactly `{want}` in `{into}`"));
            }
        }
        let methods = self.methods_of(a);
        for (name, want) in self.methods_of(b) {
            let Some((_, have)) = methods.iter().find(|(n, _)| *n == name) else {
                return why(format!("`{of}` has no method `{name}`"));
            };
            if self.sub_fn(have, &want).is_err() {
                let (have, want) = (self.world.show_fn(have), self.world.show_fn(&want));
                return why(format!("`{name}` is `{have}` in `{of}`, and `{into}` needs `{want}`"));
            }
        }
        Ok(())
    }

    /// Like [`Checker::sub`] for a type inside another, where nothing can be done to
    /// the value to make it fit.
    pub(super) fn sub_inside(&mut self, a: &Ty, b: &Ty) -> Result<(), Mismatch> {
        self.sub(a, b)?;
        if self.needs_view(a, b) {
            let (from, to) = (self.world.show(&self.apply(a)), self.world.show(&self.apply(b)));
            return Err(Mismatch::Why(format!("a `{from}` inside another value can't become a `{to}`")));
        }
        Ok(())
    }
}
