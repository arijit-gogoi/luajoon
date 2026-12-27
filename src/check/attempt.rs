//! Calls that can fail. Each one says what happens then: `load(id)?` passes the errors
//! on, `match load(id) { Ok user => ..., NotFound => ... }` handles them, and
//! `load(id) expect "why"` stops the program. A call without any of these is an error.

use super::{Checker, Origin};
use crate::ast::*;
use crate::diag::Diag;
use crate::types::*;

/// What the code around a call does with its errors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Handling {
    /// They leave the function.
    Pass,
    /// They end here.
    Take,
}

/// What a call can fail with.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Failures {
    pub(super) errs: Set,
    pub(super) err_vars: Set,
}

impl Failures {
    pub(super) fn of(eff: &Eff) -> Failures {
        Failures { errs: eff.errs.clone(), err_vars: eff.err_vars.clone() }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.errs.is_empty() && self.err_vars.is_empty()
    }
}

/// What a message about a call without `?` starts with, after the name.
const UNHANDLED: &str = "and nothing here deals with that";

impl Checker<'_> {
    /// Check `e`, whose errors the code around it handles. `None` instead of the errors
    /// means that they aren't known, because of a mistake.
    pub(super) fn attempt(&mut self, e: &Expr, how: Handling, want: Option<&Ty>) -> (Vec<Ty>, Option<Failures>) {
        let target = e.bare();
        if !target.is_attempt() {
            return (self.check_multi(e, want), Some(Failures::default()));
        }
        self.handled.insert(target.id, how);
        let rets = self.check_multi(e, want);
        self.handled.remove(&target.id);
        (rets, self.failures.remove(&target.id))
    }

    /// Note what the call `id` does.
    pub(super) fn ran(&mut self, id: ExprId, eff: &Eff, mut origin: Origin) {
        let found = Failures::of(eff);
        if self.muted == 0 && !found.errs.is_empty() {
            self.facts.failures.insert(id, found.errs.clone());
        }
        match self.handled.remove(&id) {
            Some(how) => {
                self.failures.insert(id, found);
                if how == Handling::Take {
                    let rest = Eff { errs: Set::new(), err_vars: Set::new(), ..eff.clone() };
                    return self.acc.add(&rest, &origin);
                }
            }
            None if found.is_empty() || self.only_probed(&found) => {}
            // Code outside functions can't fail at all, which has its own message.
            None if self.fn_depth == 0 && !self.early => {}
            None => {
                self.unhandled(&found, &origin);
                origin.reported = true;
            }
        }
        self.acc.add(eff, &origin);
    }

    /// While probing, a call without a `?` passes the made-up error on.
    pub(super) fn only_probed(&self, found: &Failures) -> bool {
        let made_up = |id: &u32| self.world.probe.as_ref().is_some_and(|p| p.is_error(*id));
        found.err_vars.is_empty() && found.errs.iter().all(made_up)
    }

    /// `NotFound` or `Busy`, with quotes.
    pub(super) fn show_failures(&self, found: &Failures) -> String {
        let errs = found.errs.iter().map(|id| format!("`{}`", self.world.errors[*id as usize].name));
        let vars = found.err_vars.iter().map(|id| format!("the errors in `{}`", self.world.param_names[*id as usize]));
        errs.chain(vars).collect::<Vec<_>>().join(" or ")
    }

    fn unhandled(&mut self, found: &Failures, origin: &Origin) {
        let errors = self.show_failures(found);
        let d = match &origin.callee {
            Some(name) if name.contains(":__") => {
                Diag::new(origin.span, format!("`{name}` can fail with {errors}, {UNHANDLED}")).note(
                    "write `(a / b)?`, with parentheses, to pass that on, or handle it with `match a / b { ... }`",
                )
            }
            Some(name) => {
                let call = if name.contains(' ') { "the call".to_string() } else { format!("`{name}(...)`") };
                Diag::new(origin.span, format!("`{name}` can fail with {errors}, {UNHANDLED}")).note(format!(
                    "write `?` after {call} to pass that on, handle it with `match`, or stop the program with `expect \"why\"`"
                ))
            }
            None => Diag::new(origin.span, format!("`as` can fail with {errors}, {UNHANDLED}")).note(
                "write `(x as T)?`, with parentheses, to pass that on, handle it with `match x as T { Ok v => ..., \
                 CastError => ... }`, or stop the program with `x as T expect \"why\"`",
            ),
        };
        self.report(d);
    }

    /// Add to the message about a call without `?` what the signature would need.
    pub(super) fn needs_signature(&mut self, origin: &Origin, function: &str, error: &str) {
        let about = |d: &&mut Diag| d.span == origin.span && d.msg.ends_with(UNHANDLED);
        if self.muted == 0 {
            if let Some(d) = self.diags.iter_mut().find(about) {
                d.notes.push((None, format!("to pass it on, {function} also needs `fails {error}` in its signature")));
            }
        }
    }

    /// `load(id)?`
    pub(super) fn pass_on(&mut self, e: &Expr, inner: &Expr, want: Option<&Ty>) -> Vec<Ty> {
        let (rets, found) = self.attempt(inner, Handling::Pass, want);
        if found.is_some_and(|f| f.is_empty()) {
            self.useless(e, inner, "`?`", &rets);
        }
        rets
    }

    /// `load(id) expect "why"`
    pub(super) fn or_stop(&mut self, e: &Expr, inner: &Expr, message: &Expr, want: Option<&Ty>) -> Vec<Ty> {
        let (rets, found) = self.attempt(inner, Handling::Take, want);
        self.check(message, None);
        if found.is_some_and(|f| f.is_empty()) {
            self.useless(e, inner, "`expect`", &rets);
        }
        if rets.len() > 1 {
            self.notes.many_expected.insert(e.id);
        }
        rets
    }

    fn useless(&mut self, e: &Expr, inner: &Expr, word: &str, rets: &[Ty]) {
        if rets == [Ty::Bad] {
            return;
        }
        let d = Diag::new(e.span, format!("nothing can fail here, so {word} does nothing"));
        let may_be_nil = rets.first().is_some_and(|t| self.apply(t).accepts_nil());
        self.report(match &inner.bare().kind {
            ExprKind::Try(_) => d.note("the `?` before it passes every error on already"),
            _ if !inner.bare().is_attempt() => d.note("it goes right after the call that can fail"),
            _ if may_be_nil => d.note("this may be nil, which isn't an error; check it with `or` or `if`"),
            _ => d.note("leave it out"),
        });
    }
}
