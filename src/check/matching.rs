//! `match link { Page p => p.title, Video v => v.title }`: finds which values
//! each case takes, and checks that none is left. With a call that can fail, as in
//! `match load(id) { Ok user => ..., NotFound e => ... }`, the cases are what it gives
//! and each of its errors. A case can also look into fields and have a condition:
//! `Paid { total } if total > 100 => ...`. What such cases leave is worked out in cover.rs.

use std::collections::BTreeSet;

use super::attempt::Handling;
use super::cover::{Head, Shape};
use super::rules::number;
use super::{Checker, Inside, MatchNote, Test, TypeDef, VarKind};
use crate::ast::*;
use crate::diag::{with_article, Diag, Span};
use crate::emit::{access, lua_string};
use crate::types::*;

type Members = Vec<(u32, Vec<Ty>)>;

/// The values that no case has taken yet.
#[derive(Clone)]
struct Left {
    records: Members,
    texts: BTreeSet<String>,
    errs: Set,
    /// Error parameters such as `fails e`, or any text. Only `_` takes these.
    err_vars: Set,
    /// The type, if it can be any text or number.
    any: Option<Ty>,
    bools: BTreeSet<bool>,
    nil: bool,
}

impl Left {
    fn new(t: &Ty) -> Left {
        let inner = t.non_nil();
        Left {
            records: inner.members(),
            texts: if let Ty::Texts(all) = &inner { all.clone() } else { BTreeSet::new() },
            errs: if let Ty::Errs(all, _) = &inner { all.clone() } else { Set::new() },
            err_vars: if let Ty::Errs(_, all) = &inner { all.clone() } else { Set::new() },
            any: Some(inner.clone()).filter(|t| matches!(t, Ty::Str | Ty::Num | Ty::Int | Ty::New(..))),
            bools: if inner == Ty::Bool { BTreeSet::from([true, false]) } else { BTreeSet::new() },
            nil: t.accepts_nil() && !matches!(t, Ty::Bad | Ty::Unknown),
        }
    }

    fn ty(&self) -> Ty {
        let t = if let Some(t) = &self.any {
            t.clone()
        } else if !self.bools.is_empty() {
            Ty::Bool
        } else if !self.texts.is_empty() {
            Ty::Texts(self.texts.clone())
        } else if !self.errs.is_empty() || !self.err_vars.is_empty() {
            Ty::Errs(self.errs.clone(), self.err_vars.clone())
        } else {
            Ty::records(self.records.clone())
        };
        if self.nil {
            t.opt()
        } else {
            t
        }
    }
}

fn backquoted(all: impl Iterator<Item = String>) -> String {
    all.map(|s| format!("`{s}`")).collect::<Vec<_>>().join(", ")
}

/// How a number is told from others: `1.0` is `1`.
fn num_key(s: &str) -> String {
    number(s).map_or(s.to_string(), |n| format!("{}", n + 0.0))
}

fn heads_of(names: &[Name]) -> Vec<Head> {
    let head = |n: &Name| match n.s.as_str() {
        "true" => Head::Bool(true),
        "false" => Head::Bool(false),
        s => Head::Num(num_key(s)),
    };
    names.iter().map(head).collect()
}

impl Checker<'_> {
    pub(super) fn match_expr(&mut self, e: &Expr, subject: &Expr, cases: &[Case], want: Option<&Ty>) -> Vec<Ty> {
        let discard = std::mem::replace(&mut self.discard, false);
        let reachable = self.state.reachable;
        // In `Ok v => v`, the call itself gives what is wanted here.
        let same = |c: &Case| matches!(c.look.pattern, Pattern::Ok(_)) && c.is_plain();
        // Unless `Ok` may be a record here.
        let own = self.types.contains_key("Ok");
        let given = want.filter(|_| !own && cases.iter().any(same));
        let (rets, found) = self.attempt(subject, Handling::Take, given);
        let has_ok = cases.iter().any(|c| matches!(c.look.pattern, Pattern::Ok(_)));
        // What the call gives if it doesn't fail, or `None` for an ordinary value.
        let gives = match &found {
            Some(f) if f.is_empty() => None,
            // Its type is wrong, and the cases may still be right.
            None if !has_ok => None,
            _ => Some(rets.clone()),
        };
        // Of a value, `Ok` is an ordinary record, if there is one.
        let renamed;
        let (cases, has_ok) = if has_ok && gives.is_none() && own {
            renamed = cases.iter().map(Case::with_record).collect::<Vec<_>>();
            (&renamed[..], false)
        } else {
            (cases, has_ok)
        };
        let t = match (&gives, &found) {
            (Some(_), Some(f)) => Ty::Errs(f.errs.clone(), f.err_vars.clone()),
            (Some(_), None) => Ty::Bad,
            (None, _) if rets.is_empty() => {
                self.error(subject.span, "this returns nothing, so there is nothing to match");
                Ty::Bad
            }
            _ => self.apply(&rets[0]),
        };
        if gives.is_some() {
            // The errors come from a call that gives nothing else, too.
            self.state.reachable = reachable;
        } else if rets.len() > 1 {
            self.notes.truncate.insert(subject.id);
        }
        let inner = t.non_nil();
        let mut left = Left::new(&t);
        let known = match &inner {
            _ if gives.is_some() && self.matches_value(subject, &t, cases, has_ok) => false,
            _ if gives.is_none() && has_ok && t != Ty::Bad => {
                let d = Diag::new(subject.span, "nothing can fail here, so `Ok` has no meaning");
                self.report(if subject.bare().is_attempt() {
                    d.note("use the value itself, without the `match`")
                } else {
                    d.note("`Ok` is for a call that can fail, written right after `match`")
                });
                false
            }
            Ty::Union(_) | Ty::Texts(_) | Ty::Errs(..) | Ty::Str | Ty::Num | Ty::Int | Ty::New(..) | Ty::Bool => true,
            // A single record needs no telling apart, only a check for nil.
            Ty::Rec(..) => {
                let looks = |c: &Case| c.guard.is_some() || !c.look.fields.is_empty();
                left.nil || self.is_narrowed(subject) || cases.iter().any(looks)
            }
            Ty::Bad => false,
            _ => {
                let d =
                    Diag::new(subject.span, format!("`match` can't tell values of `{}` apart", self.world.show(&t)));
                self.report(d.note("it works on records, texts, numbers, booleans and errors"));
                false
            }
        };
        if let (Ty::Rec(..), false) = (&inner, known) {
            let msg = format!("this is always a `{}`, so there is nothing to match", self.world.show(&inner));
            self.error(subject.span, msg);
        }
        let field = match &inner {
            Ty::Union(all) => self.world.tag_field(all),
            // `try` gives the tag beside the error.
            Ty::Errs(..) if gives.is_none() => Some("_tag".to_string()),
            _ => None,
        };
        let path = self.path(subject);
        let mut before = self.state.clone();
        let mut after = before.unreached();
        let (mut tests, mut results, mut insides) = (Vec::new(), Vec::new(), Vec::new());
        // What the cases without an `if` take, and what those with `Ok` do.
        let (mut rows, mut ok_rows): (Vec<Shape>, Vec<Shape>) = (Vec::new(), Vec::new());
        let mut used: Vec<String> = Vec::new();
        let mut mistaken = false;
        let mut names = 0;
        let mut left_ok = gives.as_ref().is_some_and(|g| *g != [Ty::Never]);
        for (i, case) in cases.iter().enumerate() {
            let (look, always) = (&case.look, case.guard.is_none());
            if matches!(look.pattern, Pattern::Rest) && always && i + 1 < cases.len() {
                self.error(look.span, "`_` takes everything that is left, so it must come last");
            }
            let mut more = Vec::new();
            let mut inside = Inside::default();
            // The names of fields, and their types.
            let mut named: Vec<(Name, Ty)> = Vec::new();
            let mut fields: Vec<(String, Ty)> = Vec::new();
            let (test, ty) = if let (Pattern::Ok(others), Some(gives)) = (&look.pattern, &gives) {
                if !left_ok && *gives != [Ty::Never] {
                    self.error(look.span, "`Ok` is already matched");
                }
                let used = look.binding.is_some() || !look.fields.is_empty();
                let count = usize::from(used).max(others.len() + 1).min(gives.len().max(1));
                names = names.max(count);
                more = others.iter().enumerate().map(|(i, n)| (n, gives.get(i + 1))).collect();
                let first = if used { gives.first() } else { Some(&Ty::Bad) };
                let ty = self.given(look.span, first);
                let shape = self.ok_shape(subject, look, &ty, &mut inside, &mut named);
                let whole = gives.first().cloned().unwrap_or(Ty::Nil);
                if !look.fields.is_empty() && ty != Ty::Bad {
                    self.taken_already(look, &whole, &ok_rows, &shape);
                }
                fields = self.fields_left(&whole, &ok_rows, &shape);
                if always {
                    ok_rows.push(shape);
                    left_ok = left_ok && self.missing(&whole, &ok_rows, &Shape::Any).is_some();
                }
                (Test::Ok, ty)
            } else if known {
                let (mut rest, mut seen) = (left.clone(), used.clone());
                let (test, ty) = self.pattern(look, &inner, field.as_deref(), &mut rest, &mut seen);
                mistaken |= ty == Ty::Bad;
                let shape = match &look.pattern {
                    Pattern::Texts(all) => Shape::Is(all.iter().map(|n| Head::Text(n.s.clone())).collect(), Vec::new()),
                    Pattern::Plain(all) => Shape::Is(heads_of(all), Vec::new()),
                    Pattern::Nil => Shape::Is(vec![Head::Nil], Vec::new()),
                    Pattern::Names(_) => {
                        let inner = self.field_shapes(subject, look, &ty, "", &mut inside, &mut named);
                        Shape::Is(self.heads(&ty).0, inner)
                    }
                    Pattern::Rest | Pattern::Ok(_) => Shape::Any,
                };
                mistaken |= inside.mistaken;
                if ty != Ty::Bad {
                    let new = look.fields.is_empty() || self.taken_already(look, &t, &rows, &shape);
                    fields = self.fields_left(&ty, &rows, &shape);
                    if case.takes_all() {
                        (left, used) = (rest, seen);
                    }
                    if always && new {
                        rows.push(shape.clone());
                    }
                    if let (Shape::Is(heads, _), true, false) = (&shape, always, case.takes_all()) {
                        for head in heads {
                            if self.missing(&t, &rows, &Shape::Is(vec![head.clone()], Vec::new())).is_none() {
                                self.took(head, &mut left, &mut used);
                            }
                        }
                    }
                }
                (test, ty)
            } else {
                look.names()
                    .into_iter()
                    .skip(look.binding.iter().count())
                    .for_each(|n| named.push((n.clone(), Ty::Bad)));
                (Test::Rest, Ty::Bad)
            };
            tests.push(test);
            insides.push(inside);
            self.state = before.clone();
            let is_ok = matches!((&look.pattern, &gives), (Pattern::Ok(_), Some(_)));
            let mut holders = Vec::new();
            if let (Some(path), true) = (&path, ty != Ty::Bad && !is_ok) {
                self.narrow(path.clone(), ty.clone());
                holders.push(path.clone());
            }
            self.scopes.push(Default::default());
            if let Some(b) = &look.binding {
                let var = self.add_var(b, ty, VarKind::Local, None);
                holders.push(self.var_path(var));
            }
            for (name, ty) in more {
                let ty = self.given(name.span, ty);
                self.add_var(name, ty, VarKind::Local, None);
            }
            for (name, ty) in named {
                if self.scopes.last().is_some_and(|s| s.contains_key(&name.s)) {
                    self.error(name.span, format!("this case names two things `{}`", name.s));
                }
                // An earlier case may have taken nil.
                let own = look.fields.iter().any(|f| f.look.is_none() && f.name.span == name.span);
                let left = fields.iter().find(|(n, _)| own && *n == name.s).map(|(_, t)| t.clone());
                self.add_var(&name, left.unwrap_or(ty), VarKind::Local, None);
            }
            for (name, ty) in &fields {
                holders.iter().for_each(|h| self.narrow_field(h, name, ty));
            }
            if let Some(guard) = &case.guard {
                let (yes, no) = self.condition(guard);
                self.state = yes;
                // It may have changed what was checked before.
                before = self.merge_states(before, no);
            }
            match &case.body {
                CaseBody::Block(b) => self.block(b, false),
                CaseBody::Expr(body) => {
                    self.discard = discard && matches!(body.kind, ExprKind::Match(..));
                    let mut rets = self.check_multi(body, want);
                    self.adapt_first(body, &mut rets, want);
                    self.discard = false;
                    if rets.len() > 1 && !discard {
                        self.notes.truncate.insert(body.id);
                    }
                    results.push((body.span, rets));
                }
            }
            self.scopes.pop();
            after = self.merge_states(after, self.state.clone());
        }
        if known && (left_ok || left.ty() != Ty::Never) {
            // What is missing gets one error, and none about the code after it.
            let reachable = after.reachable;
            after = self.merge_states(after, before);
            after.reachable = reachable;
        }
        self.state = after;
        let note =
            MatchNote { field, may_be_nil: t.accepts_nil(), attempt: gives.map(|_| names.max(1)), tests, insides };
        self.notes.matches.insert(e.id, note);
        // A case with a mistake has a message, and may be the one that is missing.
        if known && !mistaken {
            let guarded = cases.iter().any(|c| c.guard.is_some());
            self.check_covered(e, &t, &left, &rows, left_ok, guarded);
        }
        if discard {
            return Vec::new();
        }
        match self.join_results(results, want) {
            Some(t) => vec![t],
            None => Vec::new(),
        }
    }

    /// The type of a value that `Ok` names.
    fn given(&mut self, at: Span, ty: Option<&Ty>) -> Ty {
        match ty {
            Some(t) => self.apply(t),
            None => {
                self.error(at, "the call doesn't give this, so there is nothing to name");
                Ty::Bad
            }
        }
    }

    /// Whether the cases are for what a call gives, though it can fail.
    fn matches_value(&mut self, subject: &Expr, errors: &Ty, cases: &[Case], has_ok: bool) -> bool {
        let of_value = |c: &Case| match &c.look.pattern {
            Pattern::Texts(_) | Pattern::Plain(_) | Pattern::Nil => true,
            Pattern::Names(all) => all.iter().any(|n| match self.types.get(&n.s) {
                Some(TypeDef::Record(_) | TypeDef::Enum(_)) => true,
                Some(TypeDef::Alias(_, t)) => matches!(t, Ty::Rec(..) | Ty::Union(_)),
                _ => false,
            }),
            Pattern::Ok(_) | Pattern::Rest => false,
        };
        let Some(case) = cases.iter().find(|c| of_value(c)) else { return false };
        let shown = self.world.show(errors);
        if has_ok {
            let d = Diag::new(case.span, format!("the cases here are `Ok` and the errors, `{shown}`"));
            self.report(d.note("to look at the value too, write another `match` after `Ok value =>`"));
        } else {
            let d = Diag::new(subject.span, format!("this can fail with `{shown}`, and no case deals with that"));
            let d = d.note("write `?` after the call to pass that on, and match what the call gives");
            self.report(d.note("or make the cases `Ok value => ...` and one for each error"));
        }
        true
    }

    /// What `Ok { name }` asks of the value that a call gives.
    fn ok_shape(
        &mut self,
        subject: &Expr,
        look: &Look,
        ty: &Ty,
        inside: &mut Inside,
        named: &mut Vec<(Name, Ty)>,
    ) -> Shape {
        if look.fields.is_empty() {
            return Shape::Any;
        }
        let known = !matches!(ty, Ty::Bad | Ty::Never);
        let why = match ty.non_nil() {
            _ if !known => None,
            Ty::Rec(..) | Ty::Union(_) if !ty.accepts_nil() => None,
            Ty::Rec(..) | Ty::Union(_) => Some("this may be nil, so it has no fields for sure".to_string()),
            _ => Some(format!("this is {}, which has no fields to look at", with_article(&self.world.show(ty)))),
        };
        let usable = known && why.is_none();
        if let Some(why) = why {
            let d = Diag::new(look.fields[0].name.span, why);
            self.report(d.note("name the value, as in `Ok value => ...`, and look at that"));
        }
        let of = if usable { ty.clone() } else { Ty::Bad };
        let fields = self.field_shapes(subject, look, &of, "", inside, named);
        if usable {
            Shape::Is(self.heads(ty).0, fields)
        } else {
            Shape::Any
        }
    }

    /// The fields that a case or an earlier one looked at, with what they can still be. Only
    /// if it is known which record or error this is.
    fn fields_left(&mut self, ty: &Ty, rows: &[Shape], own: &Shape) -> Vec<(String, Ty)> {
        let (heads, open) = self.heads(ty);
        let ([head @ (Head::Record(_) | Head::Error(_))], false) = (heads.as_slice(), open) else { return Vec::new() };
        let mut names: Vec<&String> = rows.iter().chain([own]).flat_map(Shape::fields).map(|(n, _)| n).collect();
        names.sort();
        names.dedup();
        let has = self.fields_of(ty);
        names.retain(|n| has.iter().any(|(other, _)| other == *n));
        names.into_iter().map(|n| (n.clone(), self.field_left(ty, head, rows, own, n))).collect()
    }

    /// Report a case that never applies. Returns whether it does.
    fn taken_already(&mut self, look: &Look, whole: &Ty, rows: &[Shape], shape: &Shape) -> bool {
        let new = rows.is_empty() || self.missing(whole, rows, shape).is_some();
        if !new {
            self.error(look.span, "the cases before this one take all of these already");
        }
        new
    }

    /// The cases so far take everything with this head.
    fn took(&self, head: &Head, left: &mut Left, used: &mut Vec<String>) {
        match head {
            Head::Record(id) => {
                left.records.retain(|(other, _)| other != id);
                used.push(self.world.records[*id as usize].tag());
            }
            Head::Error(id) => {
                left.errs.remove(id);
                used.push(self.world.errors[*id as usize].tag());
            }
            _ => {}
        }
    }

    /// What the fields in a pattern ask for, where `ty` is what the pattern names. Their place
    /// is `path` inside the value.
    fn field_shapes(
        &mut self,
        subject: &Expr,
        look: &Look,
        ty: &Ty,
        path: &str,
        inside: &mut Inside,
        named: &mut Vec<(Name, Ty)>,
    ) -> Vec<(String, Shape)> {
        let mut out = Vec::new();
        for FieldLook { name, look } in &look.fields {
            let t = if *ty == Ty::Bad { Ty::Bad } else { self.field_of(ty, subject, name) };
            let t = self.apply(&t);
            inside.mistaken |= t == Ty::Bad;
            let path = format!("{path}.{}", name.s);
            let shape = match look {
                Some(look) => self.look_inside(subject, look, &t, path, inside, named),
                None => {
                    inside.names.push((name.clone(), path));
                    named.push((name.clone(), t));
                    Shape::Any
                }
            };
            out.push((name.s.clone(), shape));
        }
        out
    }

    /// What the pattern of a field asks for.
    fn look_inside(
        &mut self,
        subject: &Expr,
        look: &Look,
        t: &Ty,
        path: String,
        inside: &mut Inside,
        named: &mut Vec<(Name, Ty)>,
    ) -> Shape {
        let some = t.non_nil();
        let known = *t != Ty::Bad;
        let shown = self.world.show(t);
        let mut wrong = None;
        let (shape, ty) = match &look.pattern {
            Pattern::Rest | Pattern::Ok(_) => (Shape::Any, t.clone()),
            Pattern::Nil => {
                if known && !t.accepts_nil() {
                    wrong = Some((look.span, format!("this is `{shown}`, which can't be nil")));
                }
                inside.tests.push((path.clone(), vec!["nil".into()]));
                (Shape::Is(vec![Head::Nil], Vec::new()), Ty::Nil)
            }
            Pattern::Texts(all) => {
                match &some {
                    Ty::Texts(can) => {
                        if let Some(n) = all.iter().find(|n| !can.contains(&n.s)) {
                            wrong = Some((n.span, format!("this can't be \"{}\", only `{shown}`", n.s)));
                        }
                    }
                    Ty::Str | Ty::Bad => {}
                    Ty::New(_, base) if **base == Ty::Str => {}
                    _ => wrong = Some((look.span, format!("this is `{shown}`, not a text"))),
                }
                inside.tests.push((path.clone(), all.iter().map(|n| lua_string(&n.s)).collect()));
                let heads = all.iter().map(|n| Head::Text(n.s.clone())).collect();
                let ty = if let Ty::New(..) = some {
                    some.clone()
                } else {
                    Ty::Texts(all.iter().map(|n| n.s.clone()).collect())
                };
                (Shape::Is(heads, Vec::new()), ty)
            }
            Pattern::Plain(all) => {
                if let Some(n) = all.iter().find(|n| known && !fits_plain(n, &some)) {
                    let what = pattern_name(n, &some);
                    wrong = Some((n.span, format!("this is `{shown}`, not {what}")));
                }
                inside.tests.push((path.clone(), all.iter().map(|n| n.s.clone()).collect()));
                (Shape::Is(heads_of(all), Vec::new()), some.clone())
            }
            Pattern::Names(names) => {
                let mut ids: Vec<Head> = Vec::new();
                for name in names {
                    let Some(ty) = self.named(name) else {
                        inside.mistaken = true;
                        // As in JavaScript, where `{ title: t }` gives another name.
                        self.hint_rename(name, &path);
                        named.push((name.clone(), Ty::Bad));
                        continue;
                    };
                    let (heads, can) = (self.heads(&ty).0, self.heads(&some).0);
                    if known && heads.iter().any(|h| !can.contains(h)) {
                        wrong = Some((name.span, format!("this can't be a `{}`, only `{shown}`", name.s)));
                    }
                    ids.extend(heads);
                }
                let members = some.members().into_iter().filter(|(id, _)| ids.contains(&Head::Record(*id)));
                let records = Ty::records(members.collect());
                let errs: Set =
                    ids.iter().filter_map(|h| if let Head::Error(id) = h { Some(*id) } else { None }).collect();
                let ty = match records {
                    _ if wrong.is_some() || ids.is_empty() => Ty::Bad,
                    Ty::Never => Ty::Errs(errs, Set::new()),
                    t => t,
                };
                if t.accepts_nil() {
                    inside.tests.push((path.clone(), Vec::new()));
                }
                let field = match &some {
                    Ty::Union(all) => self.world.tag_field(all),
                    Ty::Errs(..) => Some("_tag".to_string()),
                    _ => None,
                };
                if let Some(field) = field {
                    let tag = |h: &Head| match h {
                        Head::Record(id) => Some(lua_string(self.world.case_text(*id))),
                        Head::Error(id) => Some(lua_string(&self.world.errors[*id as usize].tag())),
                        _ => None,
                    };
                    inside.tests.push((format!("{path}{}", access(&field)), ids.iter().filter_map(tag).collect()));
                }
                let fields = self.field_shapes(subject, look, &ty, &path, inside, named);
                (Shape::Is(ids, fields), ty)
            }
        };
        let ty = if wrong.is_some() || !known { Ty::Bad } else { ty };
        if let Some((at, msg)) = wrong {
            self.error(at, msg);
            inside.mistaken = true;
        }
        if let Some(b) = &look.binding {
            inside.names.push((b.clone(), path));
            named.push((b.clone(), ty));
        }
        shape
    }

    /// The records or errors that a pattern names. `None` after an error.
    fn named(&mut self, name: &Name) -> Option<Ty> {
        match self.find_type_at(name) {
            Some(TypeDef::Record(id)) => Some(Ty::Rec(id, Vec::new())),
            Some(TypeDef::Enum(id)) => Some(self.world.enum_ty(id, &[])).filter(|t| *t != Ty::Bad),
            Some(TypeDef::Error(id)) => Some(Ty::Errs(Set::from([id]), Set::new())),
            // Several can have a name together, as in `type Media = Video | Audio`.
            Some(TypeDef::Alias(_, t @ (Ty::Rec(..) | Ty::Union(_) | Ty::Errs(..)))) => Some(t),
            Some(TypeDef::Alias(_, Ty::Bad)) => None,
            Some(_) => {
                self.error(name.span, format!("`{}` isn't a record or an error", name.s));
                None
            }
            None => {
                let hint = self.hint_type(&name.s);
                self.error_hint(name.span, format!("there is no record or error `{}`", name.s), hint);
                None
            }
        }
    }

    /// Say how to give a field another name, after the message that a name is no record.
    fn hint_rename(&mut self, name: &Name, path: &str) {
        let field = path.rsplit('.').next().unwrap_or(path);
        if self.muted > 0 || !name.s.starts_with(|c: char| c.is_ascii_lowercase()) {
            return;
        }
        if let Some(d) = self.diags.iter_mut().rev().find(|d| d.span == name.span) {
            let how =
                format!("`{{ {field} }}` names the field, and `{{ {field} = _ {} }}` gives it another name", name.s);
            d.notes.push((None, how));
        }
    }

    /// Take what a case matches out of `left`. Returns how to notice such a value,
    /// and its type.
    fn pattern(
        &mut self,
        case: &Look,
        whole: &Ty,
        field: Option<&str>,
        left: &mut Left,
        used: &mut Vec<String>,
    ) -> (Test, Ty) {
        let bad = (Test::Rest, Ty::Bad);
        match &case.pattern {
            // Handled by the caller, or already an error.
            Pattern::Ok(_) => bad,
            Pattern::Rest => {
                let ty = left.ty();
                if ty == Ty::Never {
                    let d = Diag::new(case.span, "the cases before this one take everything, so `_` does nothing");
                    self.report(d);
                    return bad;
                }
                *left = Left::new(&Ty::Never);
                (Test::Rest, ty)
            }
            Pattern::Nil => {
                if !std::mem::replace(&mut left.nil, false) {
                    self.error(case.span, "this can't be nil here, or an earlier case takes nil");
                    return bad;
                }
                (Test::Nil, Ty::Nil)
            }
            Pattern::Texts(texts) => {
                if whole.plain() != Ty::Str {
                    let msg = format!("this is {}, not a text", with_article(&self.world.show(whole)));
                    self.error(texts[0].span, msg);
                    return bad;
                }
                let mut taken = BTreeSet::new();
                for t in texts {
                    let here = left.texts.remove(&t.s) || left.any.is_some();
                    if used.contains(&t.s) {
                        self.error(t.span, format!("\"{}\" is already matched", t.s));
                    } else if !here {
                        let msg = format!("this can't be \"{}\", only `{}`", t.s, self.world.show(whole));
                        self.error(t.span, msg);
                    }
                    used.push(t.s.clone());
                    taken.insert(t.s.clone());
                }
                let ty = if let Ty::New(..) = whole { whole.clone() } else { Ty::Texts(taken.clone()) };
                (Test::Texts(taken.iter().map(|t| lua_string(t)).collect()), ty)
            }
            Pattern::Plain(all) => {
                if let Some(n) = all.iter().find(|n| !fits_plain(n, whole)) {
                    let what = pattern_name(n, whole);
                    self.error(n.span, format!("this is {}, not {what}", with_article(&self.world.show(whole))));
                    return bad;
                }
                for (n, head) in all.iter().zip(heads_of(all)) {
                    let key = match &head {
                        Head::Bool(b) => {
                            left.bools.remove(b);
                            b.to_string()
                        }
                        Head::Num(s) => s.clone(),
                        _ => continue,
                    };
                    if used.contains(&key) {
                        self.error(n.span, format!("{} is already matched", n.s));
                    }
                    used.push(key);
                }
                (Test::Texts(all.iter().map(|n| n.s.clone()).collect()), whole.clone())
            }
            Pattern::Names(names) => {
                if whole.is_number() || whole.plain() == Ty::Bool {
                    let msg = format!(
                        "this is {}, so `{}` can't match it",
                        with_article(&self.world.show(whole)),
                        names[0].s
                    );
                    let d = Diag::new(names[0].span, msg);
                    self.report(d.note("to name the value, write `_` before the name, as in `_ n if n > 10 => ...`"));
                    return bad;
                }
                if whole.plain() == Ty::Str {
                    let d = Diag::new(names[0].span, format!("this is a text, so `{}` can't match it", names[0].s));
                    self.report(d.note("write the text in quotes, or `_` for the rest"));
                    return bad;
                }
                let (mut records, mut errs, mut tags): (Members, Set, _) = (Vec::new(), Set::new(), Vec::new());
                for name in names {
                    let Some(found) = self.named(name) else { return bad };
                    if let Ty::Errs(set, _) = &found {
                        self.take_errors(name, set, whole, left, used, &mut tags);
                        errs.extend(set);
                        continue;
                    }
                    for (id, _) in found.members() {
                        let key = self.world.records[id as usize].tag();
                        let at = left.records.iter().position(|(other, _)| *other == id);
                        if used.contains(&key) {
                            self.error(name.span, format!("`{}` is already matched", name.s));
                        } else if at.is_none() {
                            let msg = format!("this can't be a `{}`, only `{}`", name.s, self.world.show(whole));
                            self.error(name.span, msg);
                            return bad;
                        }
                        used.push(key);
                        records.extend(at.map(|at| left.records.remove(at)));
                        tags.extend(field.map(|_| lua_string(self.world.case_text(id))));
                    }
                }
                if !errs.is_empty() && records.is_empty() {
                    return (Test::Texts(tags), Ty::Errs(errs, Set::new()));
                }
                records.sort_by_key(|(id, _)| *id);
                if records.is_empty() {
                    return bad;
                }
                // Without a union there is no field to look at: it is the record, or nil.
                (if field.is_some() { Test::Texts(tags) } else { Test::Some }, Ty::records(records))
            }
        }
    }

    fn take_errors(
        &mut self,
        name: &Name,
        set: &Set,
        whole: &Ty,
        left: &mut Left,
        used: &mut Vec<String>,
        tags: &mut Vec<String>,
    ) {
        for id in set {
            let tag = self.world.errors[*id as usize].tag();
            let here = left.errs.remove(id);
            if used.contains(&tag) {
                self.error(name.span, format!("`{}` is already matched", name.s));
            } else if !here && left.err_vars.is_empty() {
                let msg = format!("this can't be a `{}`, only `{}`", name.s, self.world.show(whole));
                self.error(name.span, msg);
            }
            used.push(tag.clone());
            tags.push(lua_string(&tag));
        }
    }

    fn check_covered(&mut self, e: &Expr, whole: &Ty, left: &Left, rows: &[Shape], left_ok: bool, guarded: bool) {
        let at = Span { end: e.span.start + "match".len() as u32, ..e.span };
        let rest = left.ty();
        if rest == Ty::Never && !left_ok {
            return;
        }
        let d = if let Some(t) = &left.any {
            let what = if t.is_number() { "number" } else { "text" };
            Diag::new(at, format!("this `match` needs a `_`, because a `{}` can be any {what}", self.world.show(t)))
        } else if !left.err_vars.is_empty() {
            let msg = format!("this `match` needs a `_`, because `{}` isn't known here", self.world.show(whole));
            Diag::new(at, msg)
        } else {
            let part = |head: Head| {
                let name = Shape::Is(vec![head], Vec::new());
                self.missing(whole, rows, &name).unwrap_or_default()
            };
            let mut missing: Vec<String> = left_ok.then(|| "Ok".to_string()).into_iter().collect();
            missing.extend(left.texts.iter().map(|t| lua_string(t)));
            missing.extend(left.bools.iter().rev().map(bool::to_string));
            missing.extend(left.records.iter().map(|(id, _)| part(Head::Record(*id))));
            missing.extend(left.errs.iter().map(|id| part(Head::Error(*id))));
            missing.extend(left.nil.then(|| "nil".to_string()));
            let shown = backquoted(missing.into_iter());
            let d = Diag::new(at, format!("this `match` doesn't cover {shown}"));
            if guarded {
                d
            } else if left_ok {
                d.note(
                    "`Ok value => ...` is for a call that didn't fail; write `Ok => nil` if nothing is to be done then",
                )
            } else {
                d.note("add a case for it, or `_` for the rest")
            }
        };
        self.report(if guarded {
            d.note("a case with an `if` doesn't count, since its condition may be false; add one without")
        } else {
            d
        });
    }
}

fn pattern_name(n: &Name, of: &Ty) -> &'static str {
    match n.s.as_str() {
        "true" | "false" => "a boolean",
        _ if of.is_number() => "a number with a fraction",
        _ => "a number",
    }
}

/// Whether a number, `true` or `false` in a pattern can be a value of this type.
fn fits_plain(n: &Name, whole: &Ty) -> bool {
    match (n.s.as_str(), whole.plain()) {
        ("true" | "false", t) => t == Ty::Bool,
        (n, Ty::Int) => super::rules::number(n).is_some_and(|n| n.fract() == 0.0),
        (_, t) => t == Ty::Num,
    }
}
