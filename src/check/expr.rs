//! Checking expressions.

use std::rc::Rc;

use super::decls::plural;
use super::members::Operation;
use super::narrow::{Lost, Path, State};
use super::relate::Mismatch;
use super::rules::NO_FN;
use super::{Acc, Checker, FnCtx, GiveFact, Origin, Returns, TypeDef, UnitTest, VarKind, What, AMBIENT, PLACEHOLDER};
use crate::ast::*;
use crate::browser::is_signal;
use crate::diag::{with_article, Diag, Span};
use crate::lexer::unquote;
use crate::scan::Scan;
use crate::types::*;

/// The outcome of a condition. The types are `None` when the language can't
/// express them, such as "a boolean or a string"; that only matters if the
/// value is used.
pub(super) struct Logic {
    pub(super) full: Option<Ty>,
    pub(super) truthy: Option<Ty>,
    pub(super) on_true: State,
    pub(super) on_false: State,
}

/// What a name refers to.
pub(super) enum Value {
    Var(usize),
    /// A Lua global such as `print`.
    Global(Ty),
    /// A standard module such as `table`.
    Namespace(String),
}

fn truthy(t: &Ty) -> Ty {
    t.non_nil()
}

/// Where the field that each item sets is declared.
fn places(decl: &Decl, items: &[Item]) -> Vec<Option<(String, Span)>> {
    let place = |name: &Name| decl.places.get(&name.s).map(|at| (decl.module.clone(), *at));
    items.iter().map(|i| if let Item::Named(name, _) = i { place(name) } else { None }).collect()
}

/// How a call's target is named in messages.
pub(super) fn describe(e: &Expr) -> String {
    match &e.kind {
        ExprKind::Name(n) => n.clone(),
        ExprKind::Field(b, n) => format!("{}.{}", describe(b), n.s),
        ExprKind::Paren(e) => describe(e),
        _ => "this function".into(),
    }
}

/// Whether this is a whole number that is written out, such as `1`, `-1` or `60 * 60`.
pub(super) fn is_whole(e: &Expr) -> bool {
    fn value(e: &Expr) -> Option<f64> {
        let n = match &unwrap_parens(e).kind {
            ExprKind::Num(n) => super::rules::number(n)?,
            ExprKind::Unary("-", a) => -value(a)?,
            ExprKind::Binary(op, a, b) => {
                // The right one first, which ends sooner in a long sum.
                let (b, a) = (value(b)?, value(a)?);
                match *op {
                    "+" => a + b,
                    "-" => a - b,
                    "*" => a * b,
                    _ => return None,
                }
            }
            _ => return None,
        };
        (n.fract() == 0.0 && n.abs() <= MAX_INTEGER as f64).then_some(n)
    }
    value(e).is_some()
}

pub(super) fn unwrap_parens(e: &Expr) -> &Expr {
    e.bare()
}

/// Whether a type mentions the errors of a parameter such as `fails e` as values.
fn takes_errors(t: &Ty) -> bool {
    let mut found = false;
    let mut leaf = |t: &Ty| {
        found |= matches!(t, Ty::Errs(_, vars) if !vars.is_empty());
        None
    };
    map_ty(t, &mut leaf, &Eff::clone);
    found
}

impl Checker<'_> {
    // Entry points --------------------------------------------------------------

    /// Check an expression used as one value. `want` guides literals and short
    /// functions, but isn't enforced; see [`Checker::expect`].
    pub(super) fn check(&mut self, e: &Expr, want: Option<&Ty>) -> Ty {
        let t = match &e.kind {
            ExprKind::Nil => Ty::Nil,
            ExprKind::Bool(_) => Ty::Bool,
            // `1` and `60 * 60` are whole where that is asked for, and otherwise a `number`.
            _ if is_whole(e) => match want.map(|w| self.apply(w).non_nil().plain()) {
                Some(Ty::Int) => Ty::Int,
                _ => Ty::Num,
            },
            ExprKind::Num(_) => Ty::Num,
            ExprKind::Str(raw) => self.text(raw, want),
            ExprKind::Name(n) if is_signal(n) => self.signal(e.span, n),
            ExprKind::Name(n) => self.name(e, n),
            ExprKind::Paren(inner) => self.check(inner, want),
            ExprKind::Field(base, name) => self.field(e, base, name),
            ExprKind::Index(base, index) => self.index(e, base, index),
            ExprKind::Table(items) => self.table(e, items, want),
            ExprKind::Construct(name, items) => self.construct(e, name, items, want),
            ExprKind::Unary("not", _) | ExprKind::Binary("and" | "or", ..) => {
                let l = self.logic(e, want);
                self.state = self.merge_states(l.on_true, l.on_false);
                match l.full {
                    Some(t) => t,
                    None => {
                        self.mixed_logic(e);
                        Ty::Bad
                    }
                }
            }
            ExprKind::Unary(op, inner) => self.unary(e, op, inner),
            ExprKind::Binary(op, a, b) => self.binary(e, op, a, b),
            ExprKind::Text(parts) => {
                for part in parts {
                    if let TextPart::Value(e) = part {
                        let t = self.check(e, None);
                        let t = self.apply(&t);
                        self.need(e, &t, &[Ty::Str, Ty::Num], "a text can hold strings and numbers");
                    }
                }
                Ty::Str
            }
            ExprKind::Spread(list) => {
                self.check(list, None);
                self.error(e.span, "a list with `...` only works where a function takes any number of arguments");
                Ty::Bad
            }
            ExprKind::Fail(value) => self.fail(e, value),
            ExprKind::Cast(inner, ty) => self.cast(e, inner, ty),
            ExprKind::Fn(def) => self.lambda(e.id, def, want),
            ExprKind::Layer(name, def) => self.layer(e.id, name, def),
            ExprKind::Layers(all) => self.layers(e.id, all),
            ExprKind::Cookie(decl) => self.cookie(e, decl),
            ExprKind::Html(parts) => self.html(parts),
            ExprKind::Route(req, arms) => self.route(e, req, arms, want),
            ExprKind::Call(..)
            | ExprKind::Method(..)
            | ExprKind::Try(_)
            | ExprKind::Expect(..)
            | ExprKind::Match(..) => {
                let mut all = self.check_multi(e, want);
                if all.is_empty() {
                    self.error(e.span, "this returns nothing, so it can't be used as a value");
                    return Ty::Bad;
                }
                if all.len() > 1 {
                    self.notes.truncate.insert(e.id);
                }
                all.swap_remove(0)
            }
        };
        if t == Ty::Never {
            self.state.reachable = false;
        }
        t
    }

    /// A literal is a `string` unless a choice of texts is expected.
    fn text(&self, raw: &str, want: Option<&Ty>) -> Ty {
        let want = want.map(|w| self.shallow(&self.shallow(w).non_nil()));
        match want {
            Some(Ty::Texts(_)) => Ty::text(&unquote(raw).0),
            _ => Ty::Str,
        }
    }

    /// Check an expression that may give no value or several.
    pub(super) fn check_multi(&mut self, e: &Expr, want: Option<&Ty>) -> Vec<Ty> {
        let rets = match &e.kind {
            ExprKind::Call(f, args) => self.call_expr(e, f, args, want),
            ExprKind::Method(base, name, args) => self.method(e, base, name, args, want),
            ExprKind::Try(inner) => self.pass_on(e, inner, want),
            ExprKind::Expect(inner, message) => self.or_stop(e, inner, message, want),
            ExprKind::Match(subject, cases) => self.match_expr(e, subject, cases, want),
            _ => return vec![self.check(e, want)],
        };
        if rets == [Ty::Never] {
            self.state.reachable = false;
        }
        rets
    }

    /// Check an expression against a type it must fit.
    pub(super) fn expect(&mut self, e: &Expr, want: &Ty) {
        let got = self.check(e, Some(want));
        self.fit(e, &got, want);
    }

    /// Report an error unless `got`, the type of `e`, fits `want`.
    /// Returns whether it does.
    pub(super) fn fit(&mut self, e: &Expr, got: &Ty, want: &Ty) -> bool {
        let fits = self.sub(got, want);
        if fits.is_ok() {
            self.note_view(e, got, want);
            self.note_passed(e, got, want);
        }
        if let Err(m) = &fits {
            let (got, want) = (self.apply(got), self.apply(want));
            let mut d = self.mismatch(e.span, &got, &want, m);
            if let (Mismatch::Effects(missing), Some(acc)) = (m, self.lambda_effects.get(&unwrap_parens(e).id)) {
                let origin = [(&acc.errs, &missing.errs), (&acc.svcs, &missing.svcs)]
                    .iter()
                    .find_map(|(have, miss)| miss.iter().find_map(|id| have.get(id)))
                    .or(acc.fiber.as_ref());
                if origin.is_some_and(|o| o.reported) {
                    return false;
                }
                if let Some(o) = origin {
                    d = d.note_at(o.span, "this is what needs it");
                }
            }
            self.report(d);
        }
        fits.is_ok()
    }

    pub(super) fn mismatch(&self, span: Span, got: &Ty, want: &Ty, m: &Mismatch) -> Diag {
        let (g, w) = (self.world.show(got), self.world.show(want));
        if let Mismatch::Effects(e) = m {
            let only_fiber = Eff { fiber: true, ..Eff::default() };
            let what = if matches!(got, Ty::Layer(_)) { "layer" } else { "function" };
            let why = if *e == only_fiber {
                "this function needs `Fiber`, which isn't allowed here".to_string()
            } else if !e.errs.is_empty() || !e.err_vars.is_empty() {
                let e = Eff { errs: e.errs.clone(), err_vars: e.err_vars.clone(), ..Eff::default() };
                let list = self.world.show_eff(&e);
                format!("this {what} can fail with `{}`, which isn't allowed here", list.trim_start_matches(" fails "))
            } else {
                let e = Eff { fiber: false, ..e.clone() };
                let list = self.world.show_eff(&e);
                format!("this {what} needs `{}`, which isn't allowed here", list.trim_start_matches(" requires "))
            };
            return Diag::new(span, why).note(format!("expected `{w}`, found `{g}`"));
        }
        let d = Diag::new(span, format!("expected `{w}`, found `{g}`"));
        if let Mismatch::Why(why) = m {
            return d.note(why.clone());
        }
        let nil_only = match got {
            Ty::Opt(t) if matches!((&**t, want), (Ty::Array(_), Ty::Array(_)) | (Ty::Map(..), Ty::Map(..))) => true,
            Ty::Opt(t) => self.join(t, want).as_ref() == Some(want),
            _ => false,
        };
        match (got, want) {
            _ if nil_only => d.note("this may be nil; check it first"),
            _ if g.starts_with("{ ") => d.note(format!("write `{w}` as the type of the variable that the query sets")),
            (Ty::Array(_), Ty::Array(_)) | (Ty::Map(..), Ty::Map(..)) => {
                d.note("what a table holds must match exactly, because the table can be written to")
            }
            _ if matches!((got.non_nil(), want.non_nil()), (Ty::Str, Ty::Texts(_))) => {
                d.note(format!("a `match` on the text can turn it into a `{}`", self.world.show(&want.non_nil())))
            }
            (Ty::Unknown, _) => d.note(format!("if you are sure, write `as {w}`")),
            _ if got.non_nil().is_number() && want.non_nil().plain() == Ty::Int => d.note(
                "`math.floor(x)` makes a number whole, and `x as integer` fails if it isn't; for a text, use \
                 `parseInteger` of `luajoon.std` instead of `tonumber`",
            ),
            _ if self.same_enum(got, want).is_some() && got.non_nil().members().len() > 1 => {
                d.note("use `match` to see which case it is")
            }
            _ if self.same_enum(got, want).is_some() => {
                let name = self.same_enum(got, want).unwrap_or_default();
                d.note(format!("both are cases of `{name}`; write that as the type of what can be either"))
            }
            _ => match self.hint_text(&got.non_nil(), &want.non_nil()) {
                Some(help) => d.note(help),
                None => d,
            },
        }
    }

    /// The enum that both are different cases of.
    fn same_enum(&self, a: &Ty, b: &Ty) -> Option<String> {
        let (a, b) = (a.non_nil().members(), b.non_nil().members());
        if a.is_empty() || b.is_empty() {
            return None;
        }
        let (of, _) = self.world.enum_of(&a)?;
        let (other, _) = self.world.enum_of(&b)?;
        let e = &self.world.enums[of as usize];
        (of == other && b.len() < e.cases.len()).then(|| e.decl.name.clone())
    }

    /// How to turn a date or a record that derives `Text` into text, or the other way.
    fn hint_text(&self, got: &Ty, want: &Ty) -> Option<String> {
        let own = |t: &Ty| match t {
            Ty::Rec(id, _) => Some(&self.world.records[*id as usize]).filter(|d| d.derives("Text")),
            _ => None,
        };
        match (got, want) {
            (t, Ty::New(_, base)) if !matches!(t, Ty::New(..)) && t.plain() == **base => {
                Some(format!("write `{}(...)` around it, if it is one", self.world.show(want)))
            }
            (Ty::Str, t) if self.time_kind(t) == Some("date") => {
                Some("`date(2026, 12, 24)` makes one, and `parseDate` reads it from a text that may be wrong".into())
            }
            (Ty::Str, t) if self.time_kind(t) == Some("time") => {
                Some("`parseTime` in `luajoon.time` reads one from a text that may be wrong".into())
            }
            (Ty::Str, t) => own(t).map(|d| format!("`{}.fromText` reads one", d.name)),
            (t, Ty::Str) if self.time_kind(t).is_some() => Some("write `:text()` after it".into()),
            (t, Ty::Str) => own(t).map(|_| "write `:toText()` after it".into()),
            _ => None,
        }
    }

    fn mix(&mut self, a: &Ty, b: &Ty, want: Option<&Ty>) -> Option<Ty> {
        let both = self.join_for(a, b, want);
        if both.is_none() {
            self.unmixed = Some((self.apply(a), self.apply(b)));
        }
        both
    }

    fn mixed_logic(&mut self, e: &Expr) {
        let mut d = Diag::new(e.span, "the two sides have types that can't be combined");
        let mut records = true;
        if let Some((a, b)) = self.unmixed.take() {
            records = matches!((a.non_nil(), b.non_nil()), (Ty::Rec(..) | Ty::Union(_), Ty::Rec(..) | Ty::Union(_)));
            d = d.note(format!("this can be `{}` or `{}`", self.world.show(&a), self.world.show(&b)));
        }
        let d = d.note(if records {
            "a value can be one type or `nil`; to hold either, make both cases of one `enum`, or say where the value goes what it can be"
        } else {
            "a value can be one type or `nil`; turn one side into the type of the other, or write an `if`"
        });
        self.report(d);
    }

    // Names -----------------------------------------------------------------------

    pub(super) fn lookup(&self, name: &str) -> Option<Value> {
        if let Some(id) = self.find_var(name) {
            return Some(Value::Var(id));
        }
        if let Some(t) = self.modules.get("_G").and_then(|g| g.values.get(name)) {
            return Some(Value::Global(t.clone()));
        }
        AMBIENT.contains(&name).then(|| Value::Namespace(name.to_string()))
    }

    /// Whether `name` is Lua's own function, not something that hides it.
    pub(super) fn is_builtin(&self, name: &str) -> bool {
        self.find_var(name).is_none()
    }

    fn name(&mut self, e: &Expr, name: &str) -> Ty {
        match self.lookup(name) {
            Some(Value::Var(id)) => self.use_var(e, id),
            Some(Value::Global(t)) => {
                self.mark_member(&Name { s: name.to_string(), span: e.span }, "_G", &t);
                t
            }
            Some(Value::Namespace(n)) => {
                self.error(e.span, format!("`{n}` can only be used as `{n}.name`"));
                Ty::Bad
            }
            None => {
                self.complete_name(name);
                if let Some(id) = self.unit(e) {
                    self.find_type_at(&Name { s: name.to_string(), span: e.span });
                    if let Some(case) = self.world.case(id) {
                        self.notes.units.insert(e.id, (case.tag.clone(), case.text.clone()));
                    }
                    return Ty::Rec(id, Vec::new());
                }
                let d = match self.find_type(name) {
                    Some(TypeDef::Alias(_, Ty::Bad)) => return Ty::Bad,
                    Some(TypeDef::Service(_)) => {
                        Diag::new(e.span, format!("a service isn't a value; use `{name}.member`"))
                            .note("this way it can't outlive its `provide` block")
                    }
                    Some(TypeDef::Record(_) | TypeDef::Error(_)) => {
                        Diag::new(e.span, format!("`{name}` is a type; to make one, write `{name} {{ ... }}`"))
                    }
                    Some(TypeDef::Enum(id)) => {
                        let msg = format!("`{name}` is an enum, so a value of it is one of its cases");
                        let hint = self.sample_case(id);
                        if let Some(hint) = hint {
                            Diag::new(e.span, msg).note(hint)
                        } else {
                            Diag::new(e.span, msg)
                        }
                    }
                    Some(TypeDef::New(Ty::Bad)) => return Ty::Bad,
                    Some(TypeDef::New(_)) => Diag::new(e.span, format!("`{name}` is a type, not a function"))
                        .note(format!("write `{name}(...)`, or `fn(x) => {name}(x)` to pass it on")),
                    Some(TypeDef::Alias(..)) => Diag::new(e.span, format!("`{name}` is a type, not a value")),
                    Some(TypeDef::Styles(_)) => Diag::new(
                        e.span,
                        format!("`{name}` is a CSS file; write one of its classes, as in `{name}.title`"),
                    ),
                    None if matches!(name, "ipairs" | "pairs") => {
                        Diag::new(e.span, format!("`{name}` can only be used in a `for` loop"))
                    }
                    None => {
                        let d = Diag::new(e.span, format!("`{name}` isn't defined"));
                        match self.hint_name(name) {
                            Some(h) => d.note(h),
                            None => d,
                        }
                    }
                };
                self.report(d);
                Ty::Bad
            }
        }
    }

    /// The case that `e` names, if that is a value by itself because it has no fields.
    pub(super) fn unit(&mut self, e: &Expr) -> Option<u32> {
        let ExprKind::Name(name) = &unwrap_parens(e).kind else { return None };
        if self.lookup(name).is_some() {
            return None;
        }
        let Some(TypeDef::Record(id)) = self.find_type(name) else { return None };
        let decl = &self.world.records[id as usize];
        (decl.case.is_some() && decl.fields.is_empty()).then_some(id)
    }

    /// How to write a value of an enum.
    fn sample_case(&self, id: u32) -> Option<String> {
        let (case, _) = self.world.enums[id as usize].cases.first()?;
        let decl = &self.world.records[*case as usize];
        let fields = if decl.fields.is_empty() { "" } else { " { ... }" };
        Some(format!("write a case by its own name, as in `{}{fields}`", decl.name))
    }

    /// The type of a variable, checking that its definition has run by now.
    pub(super) fn use_var(&mut self, e: &Expr, id: usize) -> Ty {
        if !self.reach_var(e.span, id) {
            return Ty::Bad;
        }
        self.mark_var(&Name { s: self.vars[id].name.clone(), span: e.span }, id);
        self.var_ty(id)
    }

    /// Note a use of a variable. Returns false if its definition hasn't run by now.
    pub(super) fn reach_var(&mut self, span: Span, id: usize) -> bool {
        let var = &self.vars[id];
        if let Some(order) = var.order {
            let early = match var.kind {
                VarKind::Fn if self.fn_depth > 0 || self.early => {
                    // The functions of a record are in its table.
                    if order > self.item && !var.name.contains([':', '.']) {
                        self.notes.forward.insert(var.name.clone());
                    }
                    false
                }
                VarKind::Fn => order > self.item,
                _ => order >= self.item,
            };
            if early {
                let d = Diag::new(span, format!("`{}` is used before it is defined", var.name))
                    .note_at(var.span, "it is defined here");
                self.report(d);
                return false;
            }
            self.uses.entry(self.item).or_default().insert(order);
        }
        true
    }

    /// If `base.name` starts with a service or a standard module, its member.
    fn static_member(&mut self, base: &Expr, name: &Name) -> Option<Ty> {
        let ExprKind::Name(n) = &base.kind else { return None };
        match self.lookup(n) {
            Some(Value::Namespace(module)) => {
                let t = self.modules.get(&module).and_then(|m| m.values.get(&name.s)).cloned();
                if t.is_none() {
                    self.complete_module(name, &module);
                    let hint = self.hint_in_module(&name.s, &module);
                    let msg = format!("`{module}` has no `{}` that LuaJoon knows about", name.s);
                    self.error_hint(name.span, msg, hint);
                }
                self.mark_member(name, &module, t.as_ref().unwrap_or(&Ty::Bad));
                Some(t.unwrap_or(Ty::Bad))
            }
            Some(_) => None,
            None => {
                let id = match self.find_type(n) {
                    Some(TypeDef::Service(id)) => id,
                    Some(TypeDef::Record(id)) => return self.derived_member(Holder::Record(id), base, name),
                    Some(TypeDef::Enum(id)) => return self.derived_member(Holder::Enum(id), base, name),
                    Some(TypeDef::Alias(..)) => return self.union_member(base, n, name),
                    Some(TypeDef::Styles(sheet)) => return Some(self.class(sheet, base, n, name)),
                    _ => return None,
                };
                if let Some(t) = self.database_member(id, base, name) {
                    return Some(t);
                }
                self.find_type_at(&Name { s: n.clone(), span: base.span });
                let decl = &self.world.services[id as usize];
                self.notes.services.insert(base.id, decl.tag());
                let t = decl.field(&name.s).cloned();
                self.see_field(name, &Ty::Svc(id));
                if t.is_none() {
                    let hint = self.hint_field(&name.s, &Ty::Svc(id));
                    self.error_hint(name.span, format!("the service `{n}` has no `{}`", name.s), hint);
                }
                let eff = Eff { svcs: Set::from([id]), ..Eff::default() }.normal();
                self.acc.add(&eff, &Origin::new(base.span, None));
                Some(t.unwrap_or(Ty::Bad))
            }
        }
    }

    fn field(&mut self, e: &Expr, base: &Expr, name: &Name) -> Ty {
        if let Some(t) = self.static_member(base, name) {
            return t;
        }
        let t = self.check(base, None);
        let found = self.field_of(&t, base, name);
        if found == Ty::Bad {
            return found;
        }
        let in_map = matches!(self.shallow(&t).readable(), Ty::Map(..));
        let of = self.shallow(&t);
        self.see_fixed(e, base, &of, &name.s);
        self.field_ty(e, in_map, found)
    }

    pub(super) fn field_of(&mut self, base_ty: &Ty, base: &Expr, name: &Name) -> Ty {
        let t = self.shallow(base_ty).readable();
        self.see_field(name, &t);
        let no_field = |c: &mut Self| {
            let msg = format!("`{}` has no field `{}`", c.world.show(&t), name.s);
            let tag = t.members().first().and_then(|(id, _)| c.world.case(*id)).is_some_and(|case| case.tag == name.s);
            let hint = if tag {
                Some("only JSON shows it; here, `match` tells the cases apart".to_string())
            } else {
                c.hint_field(&name.s, &t)
            };
            c.error_hint(name.span, msg, hint);
            Ty::Bad
        };
        match &t {
            Ty::Bad | Ty::Never => Ty::Bad,
            Ty::Rec(id, args) => {
                let decl = &self.world.records[*id as usize];
                match decl.field(&name.s) {
                    Some(f) => {
                        let f = Subst::for_generics(&decl.generics, args).ty(f);
                        if self.is_sealed(*id) {
                            f.read_all()
                        } else {
                            f
                        }
                    }
                    None if decl.method(&name.s).is_some() => {
                        let shown = describe(base).replace("this function", "x");
                        let d = Diag::new(name.span, format!("`{}` is a method of `{}`", name.s, decl.name));
                        self.report(d.note(format!("call it with a colon, as in `{shown}:{}()`", name.s)));
                        Ty::Bad
                    }
                    None => no_field(self),
                }
            }
            Ty::Svc(id) => self.world.services[*id as usize].field(&name.s).cloned().unwrap_or_else(|| no_field(self)),
            Ty::Errs(_, vars) if !vars.is_empty() => {
                let shown = self.world.show(&t);
                self.error(
                    name.span,
                    format!("which errors `{shown}` stands for isn't known here, so it has no fields"),
                );
                Ty::Bad
            }
            Ty::Errs(set, _) => {
                let mut found: Option<Ty> = None;
                for id in set {
                    let f = self.world.errors[*id as usize].field(&name.s).cloned();
                    match (f, &found) {
                        (Some(f), Some(old)) if f == *old => {}
                        (Some(f), None) => found = Some(f),
                        _ => return no_field(self),
                    }
                }
                found.unwrap_or(Ty::Bad)
            }
            Ty::Union(all) => {
                if let Some((_, f)) = self.fields_of(&t).into_iter().find(|(n, _)| *n == name.s) {
                    return f;
                }
                let lacks = |id: &u32| self.world.records[*id as usize].field(&name.s).is_none();
                if all.iter().all(|(id, _)| lacks(id)) {
                    return no_field(self);
                }
                let without = all.iter().map(|(id, _)| id).find(|id| lacks(id));
                let d = match without {
                    Some(id) => {
                        let owner = &self.world.records[*id as usize].name;
                        Diag::new(name.span, format!("this may be a `{owner}`, which has no field `{}`", name.s))
                    }
                    None => Diag::new(
                        name.span,
                        format!("`{}` holds different things in `{}`", name.s, self.world.show(&t)),
                    ),
                };
                self.report(d.note("use `match` to see which it is"));
                Ty::Bad
            }
            Ty::Map(k, v) if matches!(&**k, Ty::Texts(all) if all.contains(&name.s)) => (**v).clone().opt(),
            Ty::Map(k, v) if matches!(**k, Ty::Str) => (**v).clone().opt(),
            Ty::Opt(_) | Ty::Nil => {
                let msg = format!("`{}` may be nil here; check it before using `.{}`", describe(base), name.s);
                let msg = if describe(base) == "this function" { msg.replace("`this function`", "this") } else { msg };
                self.error(base.span, msg);
                Ty::Bad
            }
            Ty::Unknown => {
                let d = Diag::new(base.span, "the type of this is `unknown`; say what it is with `as`");
                self.report(d);
                Ty::Bad
            }
            _ if t.plain() == Ty::Str => {
                let d = Diag::new(name.span, "a string has no fields");
                self.report(d.note(format!("to call a method, write `:{}(...)`", name.s)));
                Ty::Bad
            }
            _ => no_field(self),
        }
    }

    fn index(&mut self, e: &Expr, base: &Expr, index: &Expr) -> Ty {
        let t = self.check(base, None);
        let in_map = matches!(self.shallow(&t).readable(), Ty::Map(..));
        match self.element(&t, base, index) {
            Some(v) => self.field_ty(e, in_map, v.opt()),
            None => Ty::Bad,
        }
    }

    /// Check an index and return the type of what is stored there.
    pub(super) fn element(&mut self, base_ty: &Ty, base: &Expr, index: &Expr) -> Option<Ty> {
        match self.shallow(base_ty).readable() {
            Ty::Array(t) => {
                self.expect(index, &Ty::Num);
                if matches!(&unwrap_parens(index).kind, ExprKind::Num(n) if n == "0") {
                    self.error(index.span, "a list starts at 1, so it has nothing at 0");
                }
                Some((*t).clone())
            }
            Ty::Map(k, v) => {
                self.expect(index, &k);
                Some((*v).clone())
            }
            other => {
                self.check(index, None);
                let shown = self.world.show(&other);
                let msg = match other {
                    Ty::Bad | Ty::Never => return None,
                    Ty::Opt(_) | Ty::Nil => "this may be nil here; check it before indexing it".to_string(),
                    Ty::Rec(..) => format!("`{shown}` is a record; use `.field`"),
                    _ => format!("`{shown}` can't be indexed"),
                };
                self.error(base.span, msg);
                None
            }
        }
    }

    // Tables ------------------------------------------------------------------------

    fn table(&mut self, e: &Expr, items: &[Item], want: Option<&Ty>) -> Ty {
        // `forEach({ 1, 2 }, f)` gives `f` an `integer`: nobody can add a fraction to this list.
        if let Some(Ty::Read(list)) = want.map(|w| self.shallow(w)) {
            let whole = |i: &Item| matches!(i, Item::Pos(v) if is_whole(v));
            if let (Ty::Array(of), true) = (&*list, !items.is_empty() && items.iter().all(whole)) {
                if matches!(self.shallow(of), Ty::Infer(_)) {
                    let _ = self.sub(&Ty::Int, of);
                }
            }
        }
        let want = want.map(|w| self.shallow(w).non_nil()).map(|w| self.shallow(&w).readable());
        if matches!(&want, Some(Ty::Rec(id, _)) if self.is_response(*id)) && self.muted == 0 {
            self.facts.responses.insert(e.id);
        }
        if let Some(Item::Copy(base)) = items.first() {
            return self.copied(e, base, items, want);
        }
        match &want {
            Some(t @ Ty::Array(of)) => {
                for item in items {
                    match item {
                        Item::Copy(v) | Item::Pos(v) => self.expect(v, of),
                        Item::Named(Name { span, .. }, v) | Item::Keyed(Expr { span, .. }, v) => {
                            self.check(v, None);
                            let msg =
                                format!("expected `{}`, which has no named fields", self.world.show(&self.apply(t)));
                            self.error(*span, msg);
                        }
                    }
                }
                t.clone()
            }
            Some(t @ Ty::Map(k, v)) => {
                for item in items {
                    match item {
                        Item::Copy(x) | Item::Pos(x) => {
                            self.check(x, None);
                            let msg = format!(
                                "expected `{}`; write each entry as `[key] = value`",
                                self.world.show(&self.apply(t))
                            );
                            self.error(x.span, msg);
                        }
                        Item::Named(name, x) => {
                            if self.sub(&Ty::text(&name.s), k).is_err() {
                                let k = self.apply(k);
                                let shown = self.world.show(&k);
                                let msg = match k {
                                    Ty::Texts(_) => format!("`{}` isn't one of the keys, `{shown}`", name.s),
                                    _ => format!("the keys here are `{shown}`, not strings"),
                                };
                                self.error(name.span, msg);
                            }
                            self.expect(x, v);
                        }
                        Item::Keyed(key, x) => {
                            self.expect(key, k);
                            self.expect(x, v);
                        }
                    }
                }
                t.clone()
            }
            Some(t @ Ty::Rec(id, _)) if self.is_html(*id) => {
                let d = Diag::new(e.span, "a table can't be `Html`");
                self.report(d.note("write it as in `<p>{text}</p>`"));
                t.clone()
            }
            Some(t @ Ty::Rec(id, _)) if self.is_secret(*id) => {
                let d = Diag::new(e.span, "a table can't be a `Secret`");
                self.report(d.note("`secret(text)` makes one, and `derives Config` reads one from the environment"));
                t.clone()
            }
            Some(t @ Ty::Rec(id, _)) if self.is_sealed(*id) => {
                for item in items {
                    self.check(item.value(), None);
                }
                self.sealed(e.span, *id);
                t.clone()
            }
            Some(t @ Ty::Rec(id, _)) if self.is_closed(*id) => {
                for item in items {
                    self.check(item.value(), None);
                }
                let decl = &self.world.records[*id as usize];
                let d = Diag::new(e.span, format!("a table can't be a `{}`", decl.name));
                self.report(d.note(if decl.interface {
                    "it has methods, so make a record that has them".to_string()
                } else {
                    self.maker(*id).unwrap_or_else(|| format!("only `{}` can make one", decl.module))
                }));
                t.clone()
            }
            Some(t @ Ty::Union(all)) => {
                for item in items {
                    self.check(item.value(), None);
                }
                let name = &self.world.records[all[0].0 as usize].name;
                let hint = format!("name it, as in `{name} {{ ... }}`");
                let d = Diag::new(e.span, format!("this doesn't say which case of `{}` it is", self.world.show(t)));
                self.report(d.note(hint));
                Ty::Bad
            }
            Some(t @ Ty::Rec(id, args)) => {
                let decl = &self.world.records[*id as usize];
                let s = Subst::for_generics(&decl.generics, args);
                let fields = decl.fields.iter().map(|(n, f)| (n.clone(), s.ty(f))).collect::<Vec<_>>();
                let (name, places) = (decl.name.clone(), places(decl, items));
                self.table_fields(e, &name, &fields, items, places);
                self.fill_tag(e, *id);
                self.rules_for(*id, items);
                t.clone()
            }
            Some(t @ Ty::Svc(id)) => {
                let decl = self.world.services[*id as usize].clone();
                if decl.schema.is_some() {
                    let d =
                        Diag::new(e.span, format!("`{}` is a database, so a table can't stand in for it", decl.name));
                    let hint =
                        format!("`{}.open(\":memory:\")` gives an empty one, which is good for tests", decl.name);
                    self.report(d.note(hint));
                    return t.clone();
                }
                let places = places(&decl, items);
                if self.muted == 0 {
                    for (item, place) in items.iter().zip(&places) {
                        if let (Item::Named(name, v), Some(place)) = (item, place) {
                            let give = GiveFact { name: name.span, body: v.span, member: place.clone() };
                            self.facts.gives.push(give);
                        }
                    }
                }
                self.table_fields(e, &decl.name, &decl.fields, items, places);
                t.clone()
            }
            Some(t @ Ty::Errs(set, vars)) if set.len() == 1 && vars.is_empty() => {
                let id = *set.first().expect("one error");
                let decl = self.world.errors[id as usize].clone();
                self.notes.error_tags.insert(e.id, decl.tag());
                self.table_fields(e, &decl.name, &decl.fields, items, places(&decl, items));
                t.clone()
            }
            _ => self.untyped_table(e, items),
        }
    }

    /// `{ ...user, age = 3 }`: a new record like `user`, but for the fields that are written.
    fn copied(&mut self, e: &Expr, base: &Expr, items: &[Item], want: Option<Ty>) -> Ty {
        let one = |t: &Ty| match t {
            Ty::Rec(..) => true,
            Ty::Errs(set, vars) => set.len() == 1 && vars.is_empty(),
            _ => false,
        };
        let rest = |c: &mut Self| items[1..].iter().for_each(|item| drop(c.check(item.value(), None)));
        let want = want.filter(|t| one(t) || matches!(t, Ty::Array(_) | Ty::Map(..)));
        let from = self.check(base, want.as_ref());
        let from = self.shallow(&from);
        // Without a name, it is what it is copied from.
        let to = match want {
            Some(t) => t,
            None if from.accepts_nil() && one(&from.non_nil()) => from.non_nil(),
            None => from.clone(),
        };
        if from == Ty::Bad || !one(&to) {
            rest(self);
            let d = match (&from, &to) {
                (Ty::Bad, _) => return if one(&to) { to } else { Ty::Bad },
                (_, Ty::Array(_) | Ty::Map(..) | Ty::EmptyTable | Ty::Read(_)) => Diag::new(
                    base.span,
                    "`...` in braces copies a record, not a list or a map",
                )
                .note("to add to a list, write `table.insert(list, value)`; `list:map(...)` and others make a new one"),
                (_, Ty::Union(_)) => {
                    let msg =
                        format!("this may be any case of `{}`, so it can't be copied as one", self.world.show(&to));
                    Diag::new(base.span, msg).note("use `match` to see which it is, and copy that")
                }
                _ => {
                    Diag::new(base.span, format!("`...` in braces copies a record, found `{}`", self.world.show(&from)))
                }
            };
            self.report(d);
            return Ty::Bad;
        }
        let special = |id: &u32| self.is_html(*id) || self.is_secret(*id) || self.is_closed(*id);
        if let Ty::Rec(id, _) = &to {
            if self.is_sealed(*id) {
                rest(self);
                self.sealed(e.span, *id);
                return to;
            }
            if special(id) {
                rest(self);
                let msg = format!("a `{}` can't be copied", self.world.show(&to));
                self.report(Diag::new(base.span, msg).note("it has more to it than its fields"));
                return to;
            }
        }
        self.fit(base, &from, &to);
        let (decl, args) = match &to {
            Ty::Rec(id, args) => (self.world.records[*id as usize].clone(), args.as_slice()),
            Ty::Errs(set, _) => {
                let decl = self.world.errors[*set.first().expect("one error") as usize].clone();
                self.notes.error_tags.insert(e.id, decl.tag());
                (decl, &[][..])
            }
            _ => return to,
        };
        let s = Subst::for_generics(&decl.generics, args);
        let fields = decl.fields.iter().map(|(n, f)| (n.clone(), s.ty(f))).collect::<Vec<_>>();
        self.table_fields(e, &decl.name, &fields, items, places(&decl, items));
        if let Ty::Rec(id, _) = &to {
            self.fill_tag(e, *id);
            self.rules_for(*id, items);
        }
        to
    }

    /// The table of a case says which one it is.
    fn fill_tag(&mut self, e: &Expr, id: u32) {
        if let Some(case) = self.world.case(id) {
            let tag = (case.tag.clone(), case.text.clone());
            self.notes.fills.entry(e.id).or_default().push(tag);
        }
    }

    fn untyped_table(&mut self, e: &Expr, items: &[Item]) -> Ty {
        let mut key: Option<Ty> = None;
        let mut value = Ty::Never;
        for item in items {
            let (k, v) = match item {
                Item::Copy(v) | Item::Pos(v) => (None, v),
                Item::Keyed(k, v) => (Some(self.check(k, None)), v),
                Item::Named(_, _) => {
                    for item in items {
                        self.check(item.value(), None);
                    }
                    let d = Diag::new(e.span, "nothing says what type this table is")
                        .note("name its record, as in `User { ... }`, or write the variable's type");
                    self.report(d);
                    return Ty::Bad;
                }
            };
            let t = self.check(v, None);
            let t = self.apply(&t);
            let Some(joined) = self.join(&value, &t) else {
                let msg = format!(
                    "this is `{}`, but the entries before it are `{}`",
                    self.world.show(&t),
                    self.world.show(&value)
                );
                self.error(v.span, msg);
                return Ty::Bad;
            };
            value = joined;
            let first = std::ptr::eq(item, &items[0]);
            let merged = match (&key, &k) {
                (None, None) => None,
                (None, Some(k)) if first => Some(k.clone()),
                (Some(a), Some(b)) if self.join(a, b).is_some() => self.join(a, b),
                _ => {
                    self.error(v.span, "a table is either a list or a map, with keys of one type");
                    return Ty::Bad;
                }
            };
            key = merged;
        }
        if value == Ty::Never {
            return if items.is_empty() { Ty::EmptyTable } else { Ty::Bad };
        }
        match key {
            Some(k) => Ty::Map(Rc::new(k), Rc::new(value.non_nil())),
            None if value.accepts_nil() && value != Ty::Bad && value != Ty::Unknown => {
                self.error(e.span, "a list can't hold nil, because that is where it ends");
                Ty::Bad
            }
            None => value.array(),
        }
    }

    /// Whether this is an opaque record of another module.
    pub(super) fn is_sealed(&self, record: u32) -> bool {
        let decl = &self.world.records[record as usize];
        decl.opaque && decl.module != self.module
    }

    /// Report something that would make an opaque record outside its module.
    pub(super) fn sealed(&mut self, span: Span, record: u32) {
        let decl = &self.world.records[record as usize];
        let msg = format!("only `{}` can make {}, which is opaque", decl.module, with_article(&decl.name));
        let d = Diag::new(span, msg);
        self.report(match self.maker(record) {
            Some(hint) => d.note(hint),
            None => d,
        });
    }

    /// A function that gives this record to other modules, for a hint.
    fn maker(&self, record: u32) -> Option<String> {
        let decl = &self.world.records[record as usize];
        let is = |t: &Ty| matches!(t.non_nil(), Ty::Rec(r, _) if r == record);
        // One that takes a record needs one already.
        let makes = |t: &Ty| matches!(t, Ty::Fn(f) if f.rets.len() == 1 && is(&f.rets[0]) && !f.params.iter().any(is));
        if let Some((name, _)) = decl.statics.iter().find(|(_, t)| makes(t)) {
            return Some(format!("`{}.{name}` gives one", decl.name));
        }
        let values = self.modules.get(&decl.module).map(|m| &m.values);
        let name = values.into_iter().flatten().filter(|(_, t)| makes(t)).map(|(n, _)| n).min()?;
        Some(format!("`{name}` in `{}` gives one", decl.module))
    }

    /// Whether a table that is written out can't be this record, because it lacks
    /// something that only other code can give it.
    fn is_closed(&self, record: u32) -> bool {
        let decl = &self.world.records[record as usize];
        decl.has_own_methods() || decl.native && decl.fields.iter().any(|(_, t)| *t == Ty::Never)
    }

    /// `places` says where the field of each item is declared.
    fn table_fields(
        &mut self,
        e: &Expr,
        owner: &str,
        fields: &[(String, Ty)],
        items: &[Item],
        places: Vec<Option<(String, Span)>>,
    ) {
        let mut seen: Vec<&str> = Vec::new();
        for (item, place) in items.iter().zip(places) {
            match item {
                Item::Named(name, v) => {
                    if seen.contains(&name.s.as_str()) {
                        self.error(name.span, format!("field `{}` is set twice", name.s));
                    }
                    seen.push(&name.s);
                    match fields.iter().find(|(n, _)| *n == name.s) {
                        Some((_, t)) => {
                            self.mark(name, What::Field(t.clone()), place);
                            self.expect(v, t);
                        }
                        None => {
                            self.complete_fields(&name.s, fields);
                            self.check(v, None);
                            let hint = self.hint_member(&name.s, fields.iter().map(|(n, _)| n));
                            self.error_hint(name.span, format!("`{owner}` has no field `{}`", name.s), hint);
                        }
                    }
                }
                // `copied` has checked it.
                Item::Copy(_) => {}
                Item::Pos(v) | Item::Keyed(_, v) => {
                    if matches!(&v.kind, ExprKind::Call(f, _) if describe(f) == PLACEHOLDER) {
                        self.complete_fields(PLACEHOLDER, fields);
                        continue;
                    }
                    self.check(v, None);
                    self.error(v.span, format!("write the fields of `{owner}` as `name = value`"));
                }
            }
        }
        self.notes.fills.remove(&e.id);
        let mut others = fields.iter().filter(|(n, _)| !seen.contains(&n.as_str()));
        if let Some(Item::Copy(base)) = items.first() {
            let copied: Vec<String> = others.by_ref().map(|(n, _)| n.clone()).collect();
            if copied.is_empty() {
                self.error(base.span, "every field is written here, so `...` copies nothing");
            }
            self.notes.copies.insert(e.id, copied);
        }
        for (name, t) in others {
            if let Some(text) = t.only_text() {
                self.notes.fills.entry(e.id).or_default().push((name.clone(), text.to_string()));
            } else if !self.apply(t).accepts_nil() {
                self.error(e.span, format!("`{owner}` needs the field `{name}`"));
            }
        }
    }

    fn construct(&mut self, e: &Expr, name: &Name, items: &[Item], want: Option<&Ty>) -> Ty {
        let t = match self.find_type_at(name) {
            Some(TypeDef::Record(id)) => {
                let n = self.world.records[id as usize].generics.len();
                match want.map(Ty::non_nil) {
                    // Knowing the type parameters gives functions inside their types.
                    Some(w @ Ty::Rec(..)) if matches!(w, Ty::Rec(other, _) if other == id) && !self.is_open(&w) => w,
                    Some(Ty::Union(all)) if n > 0 => {
                        let one = all.into_iter().find(|(other, _)| *other == id).map(|(id, args)| Ty::Rec(id, args));
                        match one {
                            Some(w) if !self.is_open(&w) => w,
                            _ => Ty::Rec(id, (0..n).map(|_| self.fresh_infer()).collect()),
                        }
                    }
                    _ => Ty::Rec(id, (0..n).map(|_| self.fresh_infer()).collect()),
                }
            }
            Some(TypeDef::Error(id)) => Ty::Errs(Set::from([id]), Set::new()),
            Some(TypeDef::Alias(g, t @ (Ty::Rec(..) | Ty::Errs(..)))) if g.is_empty() => t,
            other => {
                for item in items {
                    self.check(item.value(), None);
                }
                if let Some(TypeDef::Enum(id)) = other {
                    let msg = format!("`{}` is an enum, so a value of it is one of its cases", name.s);
                    self.error_hint(name.span, msg, self.sample_case(id));
                    return Ty::Bad;
                }
                let missing = other.is_none() && self.lookup(&name.s).is_none();
                let hint = if missing { self.hint_type(&name.s) } else { None };
                let msg = match other {
                    Some(TypeDef::Alias(_, Ty::Bad)) => return Ty::Bad,
                    Some(TypeDef::Alias(_, Ty::Union(_))) => {
                        format!("`{}` is a union; write the name of one of its cases", name.s)
                    }
                    Some(_) => format!("`{}` isn't a record or an error", name.s),
                    None if self.lookup(&name.s).is_some() => "a call needs parentheses, as in `f(x)`".to_string(),
                    None => format!("there is no record or error `{}`", name.s),
                };
                self.error_hint(name.span, msg, hint);
                return Ty::Bad;
            }
        };
        self.table(e, items, Some(&t));
        if matches!(&t, Ty::Rec(id, _) if self.is_sealed(*id)) && self.is_open(&t) {
            return Ty::Bad;
        }
        if let (true, Some(w)) = (self.is_open(&t), want) {
            let _ = self.sub(&t, w); // the caller reports a mismatch
        }
        self.settle(&t)
    }

    /// Finish working out a type: whatever is still unknown is never used.
    fn settle(&mut self, t: &Ty) -> Ty {
        let mut leaf = |t: &Ty| matches!(t, Ty::Infer(_)).then_some(Ty::Never);
        map_ty(&self.apply(t), &mut leaf, &Eff::clone)
    }

    // Operators -----------------------------------------------------------------------

    fn unary(&mut self, e: &Expr, op: &str, inner: &Expr) -> Ty {
        let t = self.check(inner, None);
        let t = self.shallow(&t).readable();
        if let Some(t) = self.operator(Operation { id: e.id, span: e.span, op, left: (inner, &t), right: None }) {
            return t;
        }
        if op == "-" {
            self.need(inner, &t, &[Ty::Num], "`-` needs a number");
            return if t.plain() == Ty::Int { Ty::Int } else { Ty::Num };
        } else if !matches!(t.plain(), Ty::Str | Ty::Array(_) | Ty::EmptyTable | Ty::Bad) {
            let msg = format!("`#` needs a string or a list, found `{}`", self.world.show(&t));
            self.error(inner.span, msg);
        }
        Ty::Int
    }

    fn need(&mut self, e: &Expr, got: &Ty, allowed: &[Ty], msg: &str) -> bool {
        let fits = |t: &Ty| allowed.contains(&t.plain()) || t.is_number() && allowed.contains(&Ty::Num);
        if matches!(got, Ty::Bad | Ty::Never) || fits(got) {
            return true;
        }
        let mut d = Diag::new(e.span, format!("{msg}, found `{}`", self.world.show(got)));
        if fits(&got.non_nil()) {
            d = d.note("this may be nil; check it first");
        } else if got.non_nil() == Ty::Bool && allowed.contains(&Ty::Str) {
            d = d.note("write `tostring(...)` around it");
        } else if got.plain() == Ty::Str && msg.starts_with("`+`") {
            d = d.note("`..` joins strings, and `tonumber(...)` reads a number");
        } else if let (Ty::Rec(id, _), true) = (got.non_nil(), allowed.contains(&Ty::Num)) {
            let decl = &self.world.records[id as usize];
            if self.time_kind(&got.non_nil()).is_some() {
                d = d.note(if msg.starts_with("`..`") || msg.starts_with("a text") {
                    "write `:text()` after it, or `:format(...)`; `luajoon doc luajoon.time` has the patterns"
                } else {
                    "dates have `addDays` and `daysUntil`, and times `addSeconds` and `secondsUntil`"
                });
            } else if !decl.interface && !decl.native {
                let (word, name) = self.written_as(Holder::Record(id));
                let what = if word == "enum" { "an enum" } else { "a record" };
                d = d.note(format!("{what} can define operators, as in `fn {name}:__add(other: {name}): {name}`"));
            }
        }
        self.report(d);
        false
    }

    fn binary(&mut self, e: &Expr, op: &str, a: &Expr, b: &Expr) -> Ty {
        let (x, y) = (self.check(a, None), self.check(b, None));
        let (mut x, mut y) = (self.apply(&x), self.apply(&y));
        let operation = Operation { id: e.id, span: e.span, op, left: (a, &x), right: Some((b, &y)) };
        if let Some(t) = self.operator(operation) {
            return t;
        }
        if matches!(op, "==" | "~=") {
            let new = |e: &&Expr| matches!(unwrap_parens(e).kind, ExprKind::Construct(..));
            if let Some(new) = [a, b].into_iter().find(new) {
                let d = Diag::new(new.span, "a new record equals only itself, so the answer is always the same");
                self.report(d.note("compare a field, or use `match`; `fn Name:__eq(...)` gives `==` another meaning"));
                return Ty::Bool;
            }
            if let Some((other, id, on_left)) = self.unit_side(a, b) {
                let t = if on_left { &y } else { &x };
                let case = self.world.case(id).cloned().expect("a case");
                let same_tag = |(id, _): &(u32, Vec<Ty>)| self.world.case(*id).is_some_and(|c| c.tag == case.tag);
                let all = t.members();
                let direct = !all.is_empty() && all.iter().all(same_tag) && self.path(other).is_some();
                self.notes.is_unit.insert(e.id, UnitTest { on_left, direct, tag: case.tag, text: case.text });
            }
            // Next to a choice of texts, a literal is one of them or a mistake.
            if let (Ty::Texts(_), ExprKind::Str(raw)) = (x.non_nil(), &unwrap_parens(b).kind) {
                y = Ty::text(&unquote(raw).0);
            } else if let (ExprKind::Str(raw), Ty::Texts(_)) = (&unwrap_parens(a).kind, y.non_nil()) {
                x = Ty::text(&unquote(raw).0);
            }
        }
        if let (Ty::New(i, _), Ty::New(j, _)) = (x.non_nil(), y.non_nil()) {
            // A price times a count makes sense, but not a price plus a count.
            if i != j && matches!(op, "+" | "-" | "%" | "<" | ">" | "<=" | ">=") {
                let msg = format!("`{op}` can't mix `{}` and `{}`", self.world.show(&x), self.world.show(&y));
                let plain = self.world.show(&x.non_nil().plain());
                let d = Diag::new(a.span.to(b.span), msg);
                self.report(d.note(format!(
                    "a `newtype` keeps them apart; for the bare {plain}s, take `{plain}` in a function"
                )));
                return if matches!(op, "+" | "-" | "%") { Ty::Num } else { Ty::Bool };
            }
        }
        match op {
            "==" | "~=" => {
                let odd = |t: &Ty| matches!(t, Ty::Var(_));
                let overlap = odd(&x) || odd(&y) || self.overlap(&x, &y);
                if !overlap {
                    let msg = format!("`{}` and `{}` are never equal", self.world.show(&x), self.world.show(&y));
                    self.error(a.span.to(b.span), msg);
                }
                Ty::Bool
            }
            "<" | ">" | "<=" | ">=" if self.time_kind(&x).is_some() && x == y => Ty::Bool,
            "<" | ">" | "<=" | ">=" => {
                let msg = format!("`{op}` compares two numbers or two strings");
                if self.need(a, &x, &[Ty::Num, Ty::Str], &msg)
                    && self.need(b, &y, &[Ty::Num, Ty::Str], &msg)
                    && x.is_number() != y.is_number()
                    && ![&x, &y].iter().any(|t| matches!(t, Ty::Bad | Ty::Never))
                {
                    self.error(
                        a.span.to(b.span),
                        format!("{msg}, found `{}` and `{}`", self.world.show(&x), self.world.show(&y)),
                    );
                }
                Ty::Bool
            }
            ".." => {
                let msg = "`..` joins strings and numbers";
                self.need(a, &x, &[Ty::Str, Ty::Num], msg);
                self.need(b, &y, &[Ty::Str, Ty::Num], msg);
                Ty::Str
            }
            _ => {
                let msg = format!("`{op}` needs numbers");
                let left = self.need(a, &x, &[Ty::Num], &msg);
                // `"a" + "b"` is one mistake.
                let both = !left && x.plain() == Ty::Str && y.plain() == Ty::Str;
                let right = both || self.need(b, &y, &[Ty::Num], &msg);
                if left && right {
                    let whole = |t: &Ty, e: &Expr| t.plain() == Ty::Int || is_whole(e);
                    if matches!(op, "+" | "-" | "*" | "%") && whole(&x, a) && whole(&y, b) {
                        Ty::Int
                    } else {
                        Ty::Num
                    }
                } else {
                    Ty::Bad
                }
            }
        }
    }

    /// For `order == Unpaid`, the other side, the case, and whether that is on the left.
    fn unit_side<'e>(&mut self, a: &'e Expr, b: &'e Expr) -> Option<(&'e Expr, u32, bool)> {
        match self.unit(b) {
            Some(id) => Some((a, id, false)),
            None => self.unit(a).map(|id| (b, id, true)),
        }
    }

    /// Check a condition, leaving the state to the caller.
    pub(super) fn condition(&mut self, e: &Expr) -> (State, State) {
        let l = self.logic(e, None);
        (l.on_true, l.on_false)
    }

    pub(super) fn logic(&mut self, e: &Expr, want: Option<&Ty>) -> Logic {
        match &e.kind {
            ExprKind::Paren(inner) => self.logic(inner, want),
            ExprKind::Unary("not", inner) => {
                let l = self.logic(inner, None);
                Logic { full: Some(Ty::Bool), truthy: Some(Ty::Bool), on_true: l.on_false, on_false: l.on_true }
            }
            ExprKind::Binary("and", a, b) => {
                let l = self.logic(a, None);
                self.state = l.on_true;
                let mut r = self.logic(b, want);
                self.adapt_logic(b, &mut r, want);
                let full = match (&l.full, &r.full) {
                    (Some(x), Some(y)) => self.mix(&x.falsy(), y, want),
                    _ => None,
                };
                let on_false = self.merge_states(l.on_false, r.on_false);
                Logic { full, truthy: r.truthy, on_true: r.on_true, on_false }
            }
            ExprKind::Binary("or", a, b) => {
                let mut l = self.logic(a, want);
                self.adapt_logic(a, &mut l, want);
                self.state = l.on_false;
                // Without other guidance, a default takes after what it replaces.
                let guide = want.or(l.truthy.as_ref());
                let mut r = self.logic(b, guide);
                self.adapt_logic(b, &mut r, guide);
                let mut either = |x: &Option<Ty>, y: &Option<Ty>| match (x, y) {
                    (Some(x), Some(y)) => self.mix(x, y, want),
                    _ => None,
                };
                let (full, truthy) = (either(&l.truthy, &r.full), either(&l.truthy, &r.truthy));
                let on_true = self.merge_states(l.on_true, r.on_true);
                Logic { full, truthy, on_true, on_false: r.on_false }
            }
            ExprKind::Binary(op @ ("==" | "~="), a, b)
                if matches!(unwrap_parens(a).kind, ExprKind::Nil) || matches!(unwrap_parens(b).kind, ExprKind::Nil) =>
            {
                let x = if matches!(unwrap_parens(b).kind, ExprKind::Nil) { a } else { b };
                let t = self.check(x, None);
                let (mut is_nil, mut not_nil) = (self.state.clone(), self.state.clone());
                if let (Some(path), true) = (self.path(x), t.accepts_nil()) {
                    is_nil = self.with_narrowed(path.clone(), Ty::Nil);
                    not_nil = self.with_narrowed(path, t.non_nil());
                    if t == Ty::Nil {
                        not_nil.reachable = false;
                    }
                }
                let (on_true, on_false) = if *op == "==" { (is_nil, not_nil) } else { (not_nil, is_nil) };
                Logic { full: Some(Ty::Bool), truthy: Some(Ty::Bool), on_true, on_false }
            }
            ExprKind::Binary(op @ ("==" | "~="), a, b)
                if matches!(unwrap_parens(a).kind, ExprKind::Str(_))
                    || matches!(unwrap_parens(b).kind, ExprKind::Str(_)) =>
            {
                self.binary(e, op, a, b);
                let (x, text) = if matches!(unwrap_parens(b).kind, ExprKind::Str(_)) { (a, b) } else { (b, a) };
                let (same, other) = match &unwrap_parens(text).kind {
                    ExprKind::Str(raw) => self.compared(x, &unquote(raw).0),
                    _ => (self.state.clone(), self.state.clone()),
                };
                let (on_true, on_false) = if *op == "==" { (same, other) } else { (other, same) };
                Logic { full: Some(Ty::Bool), truthy: Some(Ty::Bool), on_true, on_false }
            }
            ExprKind::Binary(op @ ("==" | "~="), a, b) if self.unit_side(a, b).is_some() => {
                self.binary(e, op, a, b);
                let (same, other) = match self.unit_side(a, b) {
                    Some((x, id, _)) => self.compared_case(x, id),
                    None => (self.state.clone(), self.state.clone()),
                };
                let (on_true, on_false) = if *op == "==" { (same, other) } else { (other, same) };
                Logic { full: Some(Ty::Bool), truthy: Some(Ty::Bool), on_true, on_false }
            }
            ExprKind::Bool(value) => {
                let (mut on_true, mut on_false) = (self.state.clone(), self.state.clone());
                if *value { &mut on_false } else { &mut on_true }.reachable = false;
                Logic { full: Some(Ty::Bool), truthy: Some(Ty::Bool), on_true, on_false }
            }
            _ => {
                let t = self.check(e, want);
                let t = self.apply(&t);
                let (mut on_true, mut on_false) = (self.state.clone(), self.state.clone());
                if let Some(path) = self.path(e) {
                    on_true = self.with_narrowed(path.clone(), truthy(&t));
                    if t.falsy() != Ty::Never {
                        on_false = self.with_narrowed(path, t.falsy());
                    }
                }
                Logic { truthy: Some(truthy(&t)), full: Some(t), on_true, on_false }
            }
        }
    }

    fn adapt_logic(&mut self, e: &Expr, l: &mut Logic, want: Option<&Ty>) {
        l.truthy = l.truthy.take().map(|t| self.adapt(e, t, want));
        l.full = l.full.take().map(|t| self.adapt(e, t, want));
    }

    /// What is known when `x` is this text, and when it isn't.
    fn compared(&mut self, x: &Expr, text: &str) -> (State, State) {
        let (path, ty) = (self.path(unwrap_parens(x)), self.known_ty(x));
        match (path, ty.non_nil()) {
            (Some(path), Ty::Texts(all)) if all.contains(text) => {
                let rest: std::collections::BTreeSet<String> = all.into_iter().filter(|t| t != text).collect();
                self.split(path, &ty, Ty::text(text), if rest.is_empty() { Ty::Never } else { Ty::Texts(rest) })
            }
            _ => (self.state.clone(), self.state.clone()),
        }
    }

    /// The same for a case without fields.
    fn compared_case(&mut self, x: &Expr, id: u32) -> (State, State) {
        let (path, ty) = (self.path(unwrap_parens(x)), self.known_ty(x));
        let (is, isnt): (Vec<_>, Vec<_>) = ty.non_nil().members().into_iter().partition(|(other, _)| *other == id);
        match path {
            // Its own `==` may mean something else.
            Some(path) if !is.is_empty() && self.defines(&ty, "__eq").is_none() => {
                self.split(path, &ty, Ty::records(is), Ty::records(isnt))
            }
            _ => (self.state.clone(), self.state.clone()),
        }
    }

    /// The states where what is at `path` is one part of its type, or the other.
    fn split(&mut self, path: Path, whole: &Ty, is: Ty, isnt: Ty) -> (State, State) {
        let isnt = if whole.accepts_nil() { isnt.opt() } else { isnt };
        let mut state = |t: Ty| {
            let mut state = self.with_narrowed(path.clone(), t.clone());
            state.reachable &= t != Ty::Never;
            state
        };
        (state(is), state(isnt))
    }

    // Effects ----------------------------------------------------------------------------

    fn fail(&mut self, e: &Expr, value: &Expr) -> Ty {
        let t = self.check(value, None);
        let origin = Origin::new(e.span, None);
        match self.shallow(&t) {
            Ty::Errs(errs, err_vars) => {
                if self.muted == 0 {
                    self.facts.failures.insert(e.id, errs.clone());
                }
                self.acc.add(&Eff { errs, err_vars, fiber: true, ..Eff::default() }, &origin);
            }
            Ty::Bad => {}
            Ty::Never => self.acc.fiber = self.acc.fiber.take().or(Some(origin)),
            other => {
                let d = Diag::new(value.span, format!("`fail` needs an error, found `{}`", self.world.show(&other)));
                self.report(d.note("declare one, as in `error NotFound { id: string }`"));
            }
        }
        Ty::Never
    }

    pub(super) fn adapt_first(&mut self, e: &Expr, rets: &mut [Ty], want: Option<&Ty>) {
        if let Some(first) = rets.first_mut() {
            let t = std::mem::replace(first, Ty::Bad);
            *first = self.adapt(e, t, want);
        }
    }

    /// The type of an expression that gives what one of several parts gives, or
    /// `None` for no value.
    pub(super) fn join_results(&mut self, mut results: Vec<(Span, Vec<Ty>)>, want: Option<&Ty>) -> Option<Ty> {
        // A side that never returns has no say in the result.
        results.retain(|(_, r)| *r != [Ty::Never]);
        if results.is_empty() {
            return Some(Ty::Never);
        }
        if results.iter().all(|(_, r)| r.is_empty()) {
            return None;
        }
        let mut out = Ty::Never;
        for (span, rets) in &results {
            let t = self.apply(rets.first().unwrap_or(&Ty::Nil));
            match self.join_for(&out, &t, want) {
                Some(j) => out = j,
                None => {
                    let msg = format!(
                        "this gives `{}`, but the result so far is `{}`",
                        self.world.show(&t),
                        self.world.show(&out)
                    );
                    self.error(*span, msg);
                    return Some(Ty::Bad);
                }
            }
        }
        Some(out)
    }

    // Functions ----------------------------------------------------------------------------

    fn lambda(&mut self, id: ExprId, def: &FnDef, want: Option<&Ty>) -> Ty {
        let want = want.map(|w| self.shallow(w).non_nil()).map(|w| self.shallow(&w));
        let wanted = match want {
            Some(Ty::Fn(f)) => Some(f),
            _ => None,
        };
        let mut params = Vec::new();
        for (i, Param { name, ty, default }) in def.params.iter().enumerate() {
            let given = wanted.as_ref().and_then(|w| w.params.get(i).or(w.variadic.as_ref())).cloned();
            params.push(match (ty, given) {
                (Some(ty), _) => self.resolve(ty),
                (None, Some(t)) if !self.is_open(&t) => self.apply(&t),
                _ => {
                    self.error(name.span, format!("parameter `{0}` needs a type, as in `{0}: string`", name.s));
                    Ty::Bad
                }
            });
            if default.is_some() {
                let t = params.pop().unwrap_or(Ty::Bad);
                params.push(t.opt());
            }
        }
        let variadic = def.rest.as_ref().map(|p| {
            let given = wanted.as_ref().and_then(|w| w.variadic.clone()).filter(|t| !self.is_open(t));
            let given = given.map(|t| self.apply(&t));
            self.rest_type(p, given)
        });
        let written = !def.sig.is_empty();
        let mut sig = FnTy { generics: Vec::new(), params, variadic, rets: Vec::new(), eff: Eff::default() };
        let mut infer = None;
        if written {
            (sig.rets, sig.eff) = self.signature(&def.sig);
        } else {
            let hint = wanted.as_ref().map(|w| w.rets.clone()).unwrap_or_default();
            if !hint.is_empty() && !hint.iter().any(|r| self.is_open(r)) {
                sig.rets = hint.iter().map(|r| self.apply(r)).collect();
            } else {
                infer = Some(hint.into_iter().next());
            }
        }
        let (rets, acc) = self.function_body(def, &sig, infer);
        if written {
            self.check_declared("this function", &acc, &sig.eff);
        } else {
            sig.eff = acc.eff();
            self.lambda_effects.insert(id, acc);
        }
        sig.rets = rets;
        Ty::Fn(Rc::new(sig))
    }

    /// Check the body of a function. With `infer`, collect the result type,
    /// guided by the hint inside; otherwise check it against `sig`.
    pub(super) fn function_body(&mut self, def: &FnDef, sig: &FnTy, infer: Option<Option<Ty>>) -> (Vec<Ty>, Acc) {
        let returns = match infer {
            Some(hint) => Returns::Infer { hint, found: None, bare: false },
            None => Returns::Known(sig.rets.clone()),
        };
        let ctx = FnCtx { returns, loops: 0, return_blocked: false, provides: Vec::new() };
        self.note_maker(def, sig);
        let outer_ctx = std::mem::replace(&mut self.ctx, ctx);
        let outer_acc = std::mem::take(&mut self.acc);
        let outer_state = self.state.clone();
        let outer_discard = std::mem::replace(&mut self.discard, false);

        // The function may run later, when assigned variables have changed.
        self.forget_assigned();
        self.forget_fields(Lost::Later(def.span));
        self.state.reachable = true;
        self.fn_depth += 1;
        self.generics.push(sig.generics.clone());
        self.scopes.push(Default::default());
        let rest = sig.variadic.clone().map(Ty::array);
        for (p, ty) in def.params.iter().chain(&def.rest).zip(sig.params.iter().chain(&rest)) {
            let name = &p.name;
            if name.s != "_" && self.scopes.last().is_some_and(|s| s.contains_key(&name.s)) {
                self.error(name.span, format!("parameter `{}` appears twice", name.s));
            }
            let mut ty = ty.clone();
            if let Some(value) = &p.default {
                ty = ty.non_nil();
                self.expect(value, &ty);
            }
            self.add_var(name, ty, VarKind::Local, None);
        }

        match &def.body {
            FnBody::Block(b) => self.block(b, true),
            FnBody::Expr(e) => {
                self.return_value(e);
                self.state.reachable = false;
            }
        }
        let falls_through = self.state.reachable;

        self.scopes.pop();
        self.generics.pop();
        self.fn_depth -= 1;
        self.state = outer_state;
        self.discard = outer_discard;
        let acc = std::mem::replace(&mut self.acc, outer_acc);
        let ctx = std::mem::replace(&mut self.ctx, outer_ctx);
        self.captured(&Scan::function(def).assigned);

        let rets = match ctx.returns {
            Returns::Known(rets) => {
                if falls_through && rets.iter().any(|r| !r.accepts_nil()) {
                    let name = def.name.as_ref().map_or("this function".to_string(), |n| format!("`{}`", n.s));
                    let shown = self.show_all(&rets);
                    let end = match &def.body {
                        FnBody::Block(b) => b.close,
                        FnBody::Expr(e) => e.span,
                    };
                    self.error(end, format!("{name} can reach its end without returning a `{shown}`"));
                }
                rets
            }
            Returns::Infer { found, bare, .. } => match found {
                Some(all) if falls_through || bare => all.into_iter().map(Ty::opt).collect(),
                Some(all) => all,
                None if falls_through || bare => Vec::new(),
                None => vec![Ty::Never],
            },
        };
        (rets, acc)
    }

    pub(super) fn show_all(&self, rets: &[Ty]) -> String {
        match rets {
            [one] => self.world.show(one),
            all => format!("({})", all.iter().map(|t| self.world.show(t)).collect::<Vec<_>>().join(", ")),
        }
    }

    /// Check what a `return` gives, and record the types if they are being inferred.
    pub(super) fn return_values(&mut self, span: Span, values: &[Expr]) {
        let want = match &self.ctx.returns {
            Returns::Known(r) => Some(r.clone()),
            Returns::Infer { .. } => None,
        };
        match (values, &want) {
            ([e], None) => return self.return_value(e),
            ([e], Some(rets)) if rets.len() < 2 => return self.return_value(e),
            _ => self.notes.many.extend(self.ctx.provides.iter().copied()),
        }
        let Some(want) = want else {
            let got: Vec<Ty> = values.iter().map(|v| self.check(v, None)).collect();
            let got = got.iter().map(|t| self.apply(t)).collect();
            return self.found_return(span, got, None);
        };
        let mut given = 0;
        for (i, v) in values.iter().enumerate() {
            let Some(w) = want.get(i) else {
                self.check(v, None);
                if i == want.len() {
                    let what = match want.len() {
                        0 => "no value".to_string(),
                        1 => "one value".to_string(),
                        n => format!("{n} values"),
                    };
                    let d = Diag::new(v.span, format!("this function returns {what}, not {}", values.len()));
                    self.report(d.note("write a type for each, as in `: (number, string)`"));
                }
                return;
            };
            if i + 1 < values.len() || i + 1 == want.len() {
                self.expect(v, w);
                given = i + 1;
                continue;
            }
            // The last call can give several.
            let got = self.check_multi(v, Some(w));
            if got == [Ty::Never] || got == [Ty::Bad] {
                return;
            }
            if got.len() > want.len() - i {
                let msg = format!("this gives {} values, but {} are expected", got.len(), want.len() - i);
                self.error(v.span, msg);
            }
            for (t, w) in got.iter().zip(&want[i..]) {
                self.fit_part(v, t, w, got.len());
            }
            given = i + got.len();
        }
        if want.iter().skip(given).any(|t| !t.accepts_nil()) {
            let end = values.last().map_or(span, |v| v.span);
            let msg = format!("this function returns `{}`, and this gives only {given}", self.show_all(&want));
            self.error(end, msg);
        }
    }

    /// Like [`Checker::fit`] for one of the `count` values that `e` gives.
    pub(super) fn fit_part(&mut self, e: &Expr, got: &Ty, want: &Ty, count: usize) -> bool {
        if count < 2 || !self.needs_view(got, want) || self.sub(got, want).is_err() {
            return self.fit(e, got, want);
        }
        let d = Diag::new(e.span, format!("expected `{}`, found `{}`", self.world.show(want), self.world.show(got)));
        self.report(d.note("this gives several values; put them in variables first"));
        false
    }

    fn found_return(&mut self, span: Span, got: Vec<Ty>, hint: Option<&Ty>) {
        let old = match &self.ctx.returns {
            Returns::Infer { found: Some(all), .. } => all.clone(),
            _ => vec![Ty::Never; got.len()],
        };
        let mut all = Vec::new();
        for i in 0..old.len().max(got.len()) {
            let (a, b) = (old.get(i).unwrap_or(&Ty::Nil), got.get(i).unwrap_or(&Ty::Nil));
            let Some(t) = self.join_for(a, b, hint) else {
                let (a, b) = (self.world.show(a), self.world.show(b));
                return self.error(span, format!("this returns `{b}`, but an earlier `return` gives `{a}`"));
            };
            all.push(t);
        }
        if let Returns::Infer { found, .. } = &mut self.ctx.returns {
            *found = Some(all);
        }
    }

    /// Lua forgets the line of a call that is all of a `return`, and `expect` shows it. In
    /// parentheses, the call is no longer that.
    fn keep_line(&mut self, e: &Expr) {
        if let ExprKind::Expect(..) = e.kind {
            self.notes.truncate.insert(e.id);
        }
    }

    /// The same for one value.
    pub(super) fn return_value(&mut self, e: &Expr) {
        let (want, hint) = match &self.ctx.returns {
            Returns::Known(r) => (Some(r.clone()), None),
            Returns::Infer { hint, .. } => (None, hint.clone()),
        };
        if let Some(rets) = want {
            match rets.first() {
                Some(want) => {
                    self.expect(e, want);
                    self.keep_line(e);
                }
                None => {
                    let got = self.check_multi(e, None);
                    if !got.is_empty() && got != [Ty::Never] && got != [Ty::Bad] {
                        self.error(e.span, "this function's signature has no result, so it can't return a value");
                    }
                }
            }
            return;
        }
        let mut got = self.check_multi(e, hint.as_ref());
        self.adapt_first(e, &mut got, hint.as_ref());
        let Some(first) = got.first().map(|t| self.apply(t)) else {
            if let Returns::Infer { bare, .. } = &mut self.ctx.returns {
                *bare = true;
            }
            return;
        };
        if got.len() > 1 {
            self.notes.truncate.insert(e.id);
        }
        self.keep_line(e);
        if first == Ty::EmptyTable && hint.is_none() {
            self.error(e.span, "nothing says what this table holds; write the function's result type");
        }
        if first != Ty::Never {
            self.found_return(e.span, vec![first], hint.as_ref());
        }
    }

    // Calls -------------------------------------------------------------------------------------

    /// Whether this gives an `integer`, also as a number that is written there.
    pub(super) fn is_integer(&mut self, e: &Expr) -> bool {
        is_whole(e) || self.known_ty(e).plain() == Ty::Int
    }

    /// The largest of whole numbers is one too, which no declaration can say.
    fn stays_whole(&mut self, f: &Expr, args: &[Expr], rets: Vec<Ty>) -> Vec<Ty> {
        let ExprKind::Field(base, name) = &f.kind else { return rets };
        let math = matches!(&base.kind, ExprKind::Name(n) if n == "math" && self.is_builtin(n));
        let keeps = math && matches!(name.s.as_str(), "max" | "min" | "abs" | "random") && !args.is_empty();
        if keeps && rets == [Ty::Num] && args.iter().all(|a| self.is_integer(a)) {
            return vec![Ty::Int];
        }
        rets
    }

    /// Whether this is Lua's own `table.insert`.
    fn is_insert(&self, f: &Expr) -> bool {
        let ExprKind::Field(base, name) = &f.kind else { return false };
        matches!(&base.kind, ExprKind::Name(n) if n == "table" && self.is_builtin(n)) && name.s == "insert"
    }

    /// `UserId(text)`, which is only the text when the program runs. `None` for other calls.
    fn wrapped(&mut self, e: &Expr, f: &Expr, args: &[Expr]) -> Option<Vec<Ty>> {
        let ExprKind::Name(n) = &f.kind else { return None };
        if self.lookup(n).is_some() {
            return None;
        }
        let Some(TypeDef::New(t)) = self.find_type(n) else { return None };
        self.find_type_at(&Name { s: n.clone(), span: f.span });
        self.ran(e.id, &Eff::default(), Origin::new(f.span, Some(n.clone())));
        let base = t.plain();
        match args {
            [value] => {
                self.expect(value, &base);
                self.notes.erased.insert(e.id);
            }
            _ => {
                args.iter().for_each(|a| drop(self.check_multi(a, None)));
                let msg = format!("`{n}` takes one `{}`, found {} arguments", self.world.show(&base), args.len());
                self.error(e.span, msg);
            }
        }
        Some(vec![t])
    }

    /// `x |> (fn(n) => n + 1)`, where `n` takes its type from `x`. `None` for other calls.
    fn called_here(&mut self, e: &Expr, f: &Expr, args: &[Expr]) -> Option<Vec<Ty>> {
        let ExprKind::Fn(def) = &unwrap_parens(f).kind else { return None };
        let open = def.rest.is_none() && def.params.iter().any(|p| p.ty.is_none());
        if !open || args.len() != def.params.len() || args.iter().any(|a| matches!(a.kind, ExprKind::Spread(_))) {
            return None;
        }
        let given: Vec<Ty> = args.iter().map(|a| self.check(a, None)).collect();
        let given: Vec<Ty> = given.iter().map(|t| self.settle(t)).collect();
        let want = Ty::Fn(Rc::new(FnTy { params: given.clone(), ..NO_FN }));
        let Ty::Fn(own) = self.check(f, Some(&want)) else { return Some(vec![Ty::Bad]) };
        for ((a, got), p) in args.iter().zip(&given).zip(&own.params) {
            self.fit(a, got, p);
        }
        self.ran(e.id, &own.eff, Origin::new(f.span, Some(describe(f))));
        self.called(f, None, e.span);
        Some(own.rets.clone())
    }

    fn call_expr(&mut self, e: &Expr, f: &Expr, args: &[Expr], want: Option<&Ty>) -> Vec<Ty> {
        if let Some(rets) = self.wrapped(e, f, args) {
            return rets;
        }
        if let Some(rets) = self.called_here(e, f, args) {
            return rets;
        }
        let rets = match self.database_call(e, f, args, want) {
            Some(rets) => rets,
            None => {
                let mut t = self.check(f, None);
                if let (Ty::Fn(insert), 3, true) = (&t, args.len(), self.is_insert(f)) {
                    // Lua puts the position in the middle, which no declaration can say.
                    let mut at = (**insert).clone();
                    at.params.insert(1, Ty::Num);
                    t = Ty::Fn(Rc::new(at));
                }
                self.sends = self.sets_signals(f, &t);
                let rets = self.call(&t, &describe(f), f.span, e, None, args, want);
                self.stays_whole(f, args, rets)
            }
        };
        self.called(f, None, e.span);
        if matches!(&f.kind, ExprKind::Name(n) if n == "assert") && self.is_builtin("assert") {
            if let [condition] | [condition, _] = args {
                self.notes.asserts.insert(e.id);
                self.assumed(condition);
            }
        }
        self.signals_read(f, args, &rets);
        self.redirected(f, args);
        self.note_json(f, args);
        rets
    }

    /// After `assert(e)`: what follows only runs if `e` holds.
    fn assumed(&mut self, e: &Expr) {
        let e = unwrap_parens(e);
        if let ExprKind::Binary("and", a, b) = &e.kind {
            self.assumed(a);
            return self.assumed(b);
        }
        // What a call gives is no variable, and looking at it twice costs time.
        let scan = Scan::expr(e);
        if scan.calls.is_empty() && !matches!(e.kind, ExprKind::Fn(_) | ExprKind::Match(..)) {
            self.muted += 1;
            let (yes, _) = self.condition(e);
            self.muted -= 1;
            self.state = yes;
        }
    }

    fn method(&mut self, e: &Expr, base: &Expr, name: &Name, args: &[Expr], want: Option<&Ty>) -> Vec<Ty> {
        if let ExprKind::Name(n) = &base.kind {
            if !matches!(self.lookup(n), Some(Value::Var(_) | Value::Global(_)))
                && matches!(self.find_type(n), Some(TypeDef::Service(_)))
            {
                self.error(name.span, format!("call a service's functions with a dot: `{n}.{}(...)`", name.s));
                args.iter().for_each(|a| drop(self.check_multi(a, None)));
                return vec![Ty::Bad];
            }
        }
        let recv = self.check(base, None);
        let recv = self.shallow(&recv);
        let label = format!("{}:{}", describe(base).replace("this function", "..."), name.s);
        self.urls(&recv, name, args);
        if let Some(f) = self.find_method(e, &recv, name) {
            let rets = self.call(&f, &label, name.span, e, None, args, want);
            self.forget_fields(Lost::Changed(e.span));
            return rets;
        }
        if let Some(rets) = self.list_method(e, base, &recv, &label, name, args, want) {
            return rets;
        }
        let f = if self.lacks_method(&recv, name) {
            Ty::Bad
        } else if recv.plain() == Ty::Str {
            if let Some(t) = self.modules.get("string").and_then(|m| m.values.get(&name.s)).cloned() {
                self.mark_member(name, "string", &t);
                self.notes.texts.insert(e.id);
            }
            match self.modules.get("string").and_then(|m| m.values.get(&name.s)) {
                Some(t) => t.clone(),
                None => {
                    self.complete_module(name, "string");
                    let msg = format!("strings have no method `{}` that LuaJoon knows about", name.s);
                    self.error_hint(name.span, msg, self.hint_in_module(&name.s, "string"));
                    Ty::Bad
                }
            }
        } else {
            self.field_of(&recv, base, name)
        };
        let rets = self.call(&f, &label, name.span, e, Some((recv.clone(), base.span)), args, want);
        self.called(base, Some((&recv, name)), e.span);
        rets
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn call(
        &mut self,
        callee: &Ty,
        name: &str,
        name_span: Span,
        whole: &Expr,
        recv: Option<(Ty, Span)>,
        args: &[Expr],
        want: Option<&Ty>,
    ) -> Vec<Ty> {
        let (id, span) = (whole.id, whole.span);
        let sends = std::mem::take(&mut self.sends);
        let callee = self.shallow(callee);
        let f = match &callee {
            Ty::Fn(f) => {
                let (f, given) = self.instantiate_with(f);
                if let ExprKind::Call(callee, _) = &whole.kind {
                    self.note_trial(callee, args, &given);
                    self.note_shaped(callee, given);
                }
                f
            }
            other => {
                match other {
                    Ty::Bad | Ty::Never => {}
                    Ty::Opt(_) | Ty::Nil => {
                        self.error(name_span, format!("`{name}` may be nil here; check it before calling it"))
                    }
                    t => {
                        let msg = format!("`{}` can't be called", self.world.show(t));
                        self.error(name_span, msg);
                    }
                }
                args.iter().for_each(|a| drop(self.check_multi(a, None)));
                return vec![Ty::Bad];
            }
        };

        let skip = recv.is_some() as usize;
        if let Some((t, at)) = recv {
            match f.params.first().or(f.variadic.as_ref()) {
                Some(p) => {
                    if let Err(m) = self.sub(&t, p) {
                        let d = self.mismatch(at, &t, &self.apply(p), &m);
                        self.report(d);
                    }
                }
                None => self.error(name_span, format!("`{name}` takes no arguments; call it with a dot")),
            }
        }
        let params: Vec<Ty> = f.params.iter().skip(skip).cloned().collect();
        let param = |i: usize| params.get(i).or(f.variadic.as_ref());

        // Short functions go last, so the other arguments settle their types. The
        // very last take errors, which come from what the others can do.
        let phase = |i: usize, a: &Expr| match (&unwrap_parens(a).kind, param(i)) {
            (ExprKind::Fn(_), Some(p)) if takes_errors(p) => 2,
            (ExprKind::Fn(_), _) => 1,
            _ => 0,
        };
        // The parameters of a short function that none of the other arguments settle.
        let unsettled =
            |c: &Self, i: usize, a: &Expr| match (&unwrap_parens(a).kind, param(i).map(|p| c.apply(p).non_nil())) {
                (ExprKind::Fn(def), Some(Ty::Fn(f))) => {
                    def.params.iter().zip(&f.params).any(|(own, p)| own.ty.is_none() && c.is_open(p))
                }
                _ => false,
            };
        // What a program sends, for its description; see src/describe.
        let answers = matches!(f.rets.as_slice(), [Ty::Rec(id, _)] if self.is_response(*id));
        let noted = self.muted == 0 && (answers || f.params.contains(&Ty::Unknown));
        let mut sent: Vec<(ExprId, Ty)> = Vec::new();
        let mut fitted: Vec<(&Expr, Ty, Ty)> = Vec::new();
        let mut given = args.len();
        let mut lost = false;
        // As in `return posts:fold(0, ...)` where an `integer` is wanted.
        if let (Some(w), [r]) = (want, f.rets.as_slice()) {
            let whole = w.non_nil().plain() == Ty::Int && args.iter().any(is_whole);
            if whole && self.is_open(r) {
                let _ = self.sub(r, &w.non_nil()); // the caller reports a mismatch
            }
        }
        for now in 0..3 {
            // Then what the call is for can, as in `local h: Heap<Step> = new(fn(a, b) => ...)`.
            if let (1, Some(w), [r]) = (now, want, f.rets.as_slice()) {
                if args.iter().enumerate().any(|(i, a)| unsettled(self, i, a)) {
                    let _ = self.sub(r, w); // the caller reports a mismatch
                }
            }
            for (i, arg) in args.iter().enumerate().filter(|(i, a)| phase(*i, a) == now) {
                let Some(p) = param(i) else {
                    match &arg.kind {
                        ExprKind::Spread(list) => {
                            self.check(list, None);
                            let msg = format!("`{name}` doesn't take any number of arguments, so `...` can't be used");
                            self.report(Diag::new(arg.span, msg).note("pass each part, as in `list[1]`"));
                            lost = true;
                        }
                        _ => drop(self.check_multi(arg, None)),
                    }
                    continue;
                };
                if let ExprKind::Spread(list) = &arg.kind {
                    if i < params.len() {
                        self.check(list, None);
                        let msg = format!("`{name}` needs {} arguments before a list with `...`", params.len());
                        self.report(Diag::new(arg.span, msg).note("pass each part, as in `list[1]`"));
                        lost = true;
                    } else {
                        self.expect(list, &p.clone().array().read());
                    }
                    continue;
                }
                let spreads = i + 1 == args.len() && arg.is_call();
                if !spreads {
                    let got = self.check(arg, Some(p));
                    if noted {
                        sent.push((arg.id, got.clone()));
                    }
                    if sends {
                        self.signals_made(&got, arg.span);
                    }
                    if self.fit(arg, &got, p) {
                        fitted.push((arg, got, p.clone()));
                    }
                    continue;
                }
                let got = self.check_multi(arg, Some(p));
                if let (true, Some(t)) = (noted, got.first()) {
                    sent.push((arg.id, t.clone()));
                }
                if let (true, Some(t)) = (sends, got.first()) {
                    self.signals_made(t, arg.span);
                }
                if got.is_empty() {
                    self.error(arg.span, "this returns nothing, so it can't be used as a value");
                }
                // Pass on as many results as there are parameters for.
                let fits = got.len() <= 1 || param(i + got.len() - 1).is_some();
                if !fits {
                    self.notes.truncate.insert(arg.id);
                }
                for (k, t) in got.iter().enumerate().take(if fits { got.len() } else { 1 }) {
                    if let Some(p) = param(i + k) {
                        self.fit_part(arg, t, p, got.len());
                        given = given.max(i + k + 1);
                    }
                }
            }
        }

        for (id, t) in sent {
            let t = self.apply(&t);
            self.facts.given.insert(id, t);
        }

        // Later arguments can add errors that an earlier one doesn't accept.
        for (arg, got, p) in fitted.iter().filter(|(_, _, p)| takes_errors(p)) {
            self.fit(arg, got, p);
        }

        // The declared type, since the parameters of this call are worked out by now.
        let mut shown = format!("its type is `{}`", self.world.show(&callee).trim_end_matches(": never"));
        if skip == 1 {
            shown += ", where the first is what stands before the `:`";
        }
        if lost {
            // The list may hold what is missing.
        } else if args.len() > params.len() && f.variadic.is_none() {
            let extra = args[params.len()].span;
            let msg = format!("`{name}` takes {} argument{}, found {}", params.len(), plural(params.len()), args.len());
            self.report(Diag::new(extra, msg).note(shown));
        } else if let Some(missing) = params.iter().skip(given).position(|p| !self.apply(p).accepts_nil()) {
            let needed = params.iter().rposition(|p| !self.apply(p).accepts_nil()).unwrap_or(missing) + 1;
            let msg = format!("`{name}` needs {needed} argument{}, found {}", plural(needed), args.len());
            self.report(Diag::new(span, msg).note(shown));
        }

        if let (Some(w), [r]) = (want, f.rets.as_slice()) {
            if self.is_open(r) {
                let _ = self.sub(r, w); // the caller reports a mismatch
            }
        }
        let eff = self.apply_eff(&f.eff);
        self.ran(id, &eff, Origin::new(name_span, Some(name.to_string())));
        f.rets.iter().map(|r| self.settle(r)).collect()
    }
}
