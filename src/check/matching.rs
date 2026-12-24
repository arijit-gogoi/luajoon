//! `match link { Page p => p.title, Video v => v.title }`: finds which values
//! each case takes, and checks that none is left.

use std::collections::BTreeSet;

use super::{Checker, MatchNote, State, Test, TypeDef, VarKind};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::types::*;

type Members = Vec<(u32, Vec<Ty>)>;

/// The values that no case has taken yet.
struct Left {
    records: Members,
    texts: BTreeSet<String>,
    errs: Set,
    /// Error parameters such as `fails e`, or any text. Only `_` takes these.
    err_vars: Set,
    any_text: bool,
    nil: bool,
}

impl Left {
    fn ty(&self) -> Ty {
        let t = if self.any_text {
            Ty::Str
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

impl Checker<'_> {
    pub(super) fn match_expr(&mut self, e: &Expr, subject: &Expr, cases: &[Case], want: Option<&Ty>) -> Vec<Ty> {
        let discard = std::mem::replace(&mut self.discard, false);
        let t = self.check(subject, None);
        let t = self.apply(&t);
        let inner = t.non_nil();
        let mut left = Left {
            records: inner.members(),
            texts: if let Ty::Texts(all) = &inner { all.clone() } else { BTreeSet::new() },
            errs: if let Ty::Errs(all, _) = &inner { all.clone() } else { Set::new() },
            err_vars: if let Ty::Errs(_, all) = &inner { all.clone() } else { Set::new() },
            any_text: inner == Ty::Str,
            nil: t.accepts_nil() && !matches!(t, Ty::Bad | Ty::Unknown),
        };
        let known = match &inner {
            Ty::Union(_) | Ty::Texts(_) | Ty::Errs(..) | Ty::Str => true,
            // A single record needs no telling apart, only a check for nil.
            Ty::Rec(..) => left.nil || self.narrowed(subject),
            Ty::Bad => false,
            _ => {
                let d =
                    Diag::new(subject.span, format!("`match` can't tell values of `{}` apart", self.world.show(&t)));
                self.report(d.note("it works on unions of records, choices of texts, errors and strings"));
                false
            }
        };
        if let (Ty::Rec(..), false) = (&inner, known) {
            let msg = format!("this is always a `{}`, so there is nothing to match", self.world.show(&inner));
            self.error(subject.span, msg);
        }
        let field = match &inner {
            Ty::Union(all) => self.world.tag_field(all),
            Ty::Errs(..) => Some("_tag".to_string()),
            _ => None,
        };
        let var = self.narrowable(subject);
        let before = self.state.clone();
        let mut after = State { reachable: false, ..before.clone() };
        let (mut tests, mut results) = (Vec::new(), Vec::new());
        let mut used: Vec<String> = Vec::new();
        for (i, case) in cases.iter().enumerate() {
            if matches!(case.pattern, Pattern::Rest) && i + 1 < cases.len() {
                self.error(case.span, "`_` takes everything that is left, so it must come last");
            }
            let (test, ty) = if known {
                self.pattern(case, &inner, field.as_deref(), &mut left, &mut used)
            } else {
                (Test::Rest, Ty::Bad)
            };
            tests.push(test);
            self.state = before.clone();
            if let (Some(id), true) = (var, ty != Ty::Bad) {
                self.narrow(id, ty.clone());
            }
            self.scopes.push(Default::default());
            if let Some(b) = &case.binding {
                self.add_var(b, ty, VarKind::Local, None);
            }
            match &case.body {
                CaseBody::Block(b) => self.block(b, false),
                CaseBody::Expr(body) => {
                    self.discard = discard && matches!(body.kind, ExprKind::Catch(..) | ExprKind::Match(..));
                    let rets = self.check_multi(body, want);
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
        if known && left.ty() != Ty::Never {
            // What is missing gets one error, and none about the code after it.
            after = State { reachable: after.reachable, ..self.merge_states(after, before) };
        }
        self.state = after;
        self.notes.matches.insert(e.id, MatchNote { field, may_be_nil: t.accepts_nil(), tests });
        if known {
            self.check_covered(e, &inner, &left);
        }
        if discard {
            return Vec::new();
        }
        match self.join_results(results, want) {
            Some(t) => vec![t],
            None => Vec::new(),
        }
    }

    /// Whether checks before this one made the type of a variable narrower.
    fn narrowed(&self, e: &Expr) -> bool {
        self.narrowable(e).is_some_and(|id| self.state.narrow.contains_key(&id))
    }

    /// Take what a case matches out of `left`. Returns how to notice such a value,
    /// and its type.
    fn pattern(
        &mut self,
        case: &Case,
        whole: &Ty,
        field: Option<&str>,
        left: &mut Left,
        used: &mut Vec<String>,
    ) -> (Test, Ty) {
        let bad = (Test::Rest, Ty::Bad);
        match &case.pattern {
            Pattern::Rest => {
                let ty = left.ty();
                if ty == Ty::Never {
                    let d = Diag::new(case.span, "the cases before this one take everything, so `_` does nothing");
                    self.report(d);
                    return bad;
                }
                let empty = BTreeSet::new();
                *left = Left {
                    records: Vec::new(),
                    texts: empty,
                    errs: Set::new(),
                    err_vars: Set::new(),
                    any_text: false,
                    nil: false,
                };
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
                let (Ty::Texts(_) | Ty::Str) = whole else {
                    let msg = format!("this is a `{}`, not a text", self.world.show(whole));
                    self.error(texts[0].span, msg);
                    return bad;
                };
                let mut taken = BTreeSet::new();
                for t in texts {
                    let here = left.texts.remove(&t.s) || left.any_text;
                    if used.contains(&t.s) {
                        self.error(t.span, format!("\"{}\" is already matched", t.s));
                    } else if !here {
                        let msg = format!("this can't be \"{}\", only `{}`", t.s, self.world.show(whole));
                        self.error(t.span, msg);
                    }
                    used.push(t.s.clone());
                    taken.insert(t.s.clone());
                }
                (Test::Texts(taken.iter().cloned().collect()), Ty::Texts(taken))
            }
            Pattern::Names(names) => {
                if matches!(whole, Ty::Texts(_) | Ty::Str) {
                    let d = Diag::new(names[0].span, format!("this is a text, so `{}` can't match it", names[0].s));
                    self.report(d.note("write the text in quotes, or `_` for the rest"));
                    return bad;
                }
                let (mut records, mut errs, mut tags): (Members, Set, _) = (Vec::new(), Set::new(), Vec::new());
                for name in names {
                    let found = match self.find_type_at(name) {
                        Some(TypeDef::Record(id)) => Ty::Rec(id, Vec::new()),
                        Some(TypeDef::Error(id)) => Ty::Errs(Set::from([id]), Set::new()),
                        // Several can have a name together, as in `type Media = Video | Audio`.
                        Some(TypeDef::Alias(_, t @ (Ty::Rec(..) | Ty::Union(_) | Ty::Errs(..)))) => t,
                        Some(TypeDef::Alias(_, Ty::Bad)) => return bad,
                        Some(_) => {
                            self.error(name.span, format!("`{}` isn't a record or an error", name.s));
                            return bad;
                        }
                        None => {
                            self.error(name.span, format!("there is no record or error `{}`", name.s));
                            return bad;
                        }
                    };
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
                        tags.extend(field.and_then(|f| self.world.fixed_text(id, f)).map(str::to_string));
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
            tags.push(tag);
        }
    }

    fn check_covered(&mut self, e: &Expr, whole: &Ty, left: &Left) {
        let at = Span { end: e.span.start + "match".len() as u32, ..e.span };
        let rest = left.ty();
        if rest == Ty::Never {
            return;
        }
        let d = if left.any_text {
            Diag::new(at, "this `match` needs a `_`, because a `string` can be any text")
        } else if !left.err_vars.is_empty() {
            let msg = format!("this `match` needs a `_`, because `{}` isn't known here", self.world.show(whole));
            Diag::new(at, msg)
        } else {
            let mut missing: Vec<String> = left.texts.iter().map(|t| crate::emit::lua_string(t)).collect();
            missing.extend(left.records.iter().map(|(id, _)| self.world.records[*id as usize].name.clone()));
            missing.extend(left.errs.iter().map(|id| self.world.errors[*id as usize].name.clone()));
            missing.extend(left.nil.then(|| "nil".to_string()));
            let shown = backquoted(missing.into_iter());
            Diag::new(at, format!("this `match` doesn't cover {shown}")).note("add a case for it, or `_` for the rest")
        };
        self.report(d);
    }
}
