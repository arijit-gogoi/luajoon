//! The methods of lists and iterators, such as `posts:map(f)`. `lib/lists.d.joon` declares
//! them as functions that take the list or iterator first; what a declaration can't say is
//! here. An iterator is any function that a `for` loop takes, so it has no type of its own,
//! and what it can fail with or needs is in the function's type.

use std::rc::Rc;

use super::expr::describe;
use super::{Checker, PLACEHOLDER};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::types::*;

const LIST: &str = "luajoon.list";
const ITERATOR: &str = "luajoon.iterator";

/// Methods that change nothing, so that calling one for nothing is a mistake.
const NEW: &[&str] = &["filter", "take", "drop", "sortBy", "groupBy", "iter"];
/// Those of iterators that wait until the result is used.
const LAZY: &[&str] = &["map", "filter", "flatMap", "take", "drop"];

/// Whether calling this again and again gives values, as a `for` loop needs.
pub(super) fn gives_values(f: &FnTy) -> bool {
    !f.rets.is_empty() && f.generics.is_empty() && f.params.iter().all(Ty::accepts_nil)
}

/// What a callback of this type gives.
fn result(callback: Option<&Ty>) -> Option<Ty> {
    match callback {
        Some(Ty::Fn(f)) => f.rets.first().cloned(),
        _ => None,
    }
}

impl Checker<'_> {
    /// Check `base:name(args)` where `base` is a list or an iterator. `None` if it is neither.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn list_method(
        &mut self,
        e: &Expr,
        base: &Expr,
        recv: &Ty,
        label: &str,
        name: &Name,
        args: &[Expr],
        want: Option<&Ty>,
    ) -> Option<Vec<Ty>> {
        let (module, recv) = match recv {
            Ty::Fn(f) => (ITERATOR, self.iterator_of(f, base, name)),
            _ if matches!(recv.readable(), Ty::Array(_)) => (LIST, recv.clone()),
            _ => return None,
        };
        let declared = match &recv {
            Ty::Bad => None,
            _ => self.modules.get(module).and_then(|m| m.values.get(&name.s)).cloned(),
        };
        let Some(declared) = declared else {
            if recv != Ty::Bad {
                self.no_list_method(module, name);
            }
            // Nothing says what the parameters of a short function are, which would only distract.
            let short =
                |a: &&Expr| matches!(&a.bare().kind, ExprKind::Fn(f) if f.params.iter().any(|p| p.ty.is_none()));
            args.iter().filter(|a| !short(a)).for_each(|a| drop(self.check_multi(a, None)));
            return Some(vec![Ty::Bad]);
        };
        self.mark_member(name, module, &declared);
        // Kept, to see what the callback gives.
        let f = match &declared {
            Ty::Fn(f) => self.instantiate(f),
            _ => unreachable!("only functions are declared there"),
        };
        let callback = result(f.params.get(1));
        let rets = self.call(&Ty::Fn(Rc::new(f)), label, name.span, e, Some((recv, base.span)), args, want);
        if let (Some(given), [callback]) = (callback, args) {
            if !self.check_given(&name.s, callback.span, &given) {
                return Some(vec![Ty::Bad]);
            }
        }
        if self.muted == 0 {
            self.notes.lists.insert(e.id, if module == LIST { "list" } else { "iterator" });
        }
        if !(module == LIST && matches!(name.s.as_str(), "take" | "drop" | "iter")) {
            self.called(base, Some((&Ty::Unknown, name)), e.span);
        }
        Some(rets)
    }

    /// A function as an iterator of its first result, or `Bad` if it isn't one.
    fn iterator_of(&mut self, f: &FnTy, base: &Expr, name: &Name) -> Ty {
        let first = f.rets.first().map(|t| self.apply(t));
        match first {
            Some(t) if gives_values(f) && t.accepts_nil() => {
                Ty::Fn(Rc::new(FnTy { params: Vec::new(), variadic: None, rets: vec![t], ..f.clone() }))
            }
            _ => {
                let msg = format!("`:{}` works on lists and iterators, and this is a function", name.s);
                let d = Diag::new(base.span, msg);
                let list = first.is_some_and(|t| matches!(t.readable(), Ty::Array(_)));
                self.report(d.note(if list {
                    "call it first, since what it gives is a list"
                } else {
                    "an iterator takes nothing, and gives a `T?` that is nil at the end"
                }));
                Ty::Bad
            }
        }
    }

    fn no_list_method(&mut self, module: &str, name: &Name) {
        self.complete_module(name, module);
        if name.s == PLACEHOLDER {
            return;
        }
        let (what, hint) = match module {
            LIST => ("lists", self.hint_list(&name.s)),
            _ => ("iterators", self.hint_iterator(&name.s)),
        };
        let hint = hint.or_else(|| self.hint_in_module(&name.s, module));
        self.error_hint(name.span, format!("{what} have no method `{}`", name.s), hint);
    }

    /// What a callback gives has to fit where it goes, which a type parameter can't say.
    /// Returns whether it does.
    fn check_given(&mut self, method: &str, at: Span, given: &Ty) -> bool {
        let given = self.apply(given);
        let nil = matches!(given, Ty::Nil | Ty::Opt(_));
        match method {
            "map" if given == Ty::Nil => {
                let d = Diag::new(at, "`map` makes a list of what this gives, and it gives nothing");
                self.report(d.note("to do something with each item, write `for item in list do ... end`"));
            }
            "map" if nil => {
                let d = Diag::new(at, "this may give nil, which is where a list or iterator ends");
                self.report(
                    d.note("give something else instead with `or`, or use `flatMap` with a list of none or one"),
                );
            }
            "groupBy" if nil => self.error(at, "this may give nil, which can't be the key of a group"),
            "groupBy" if self.time_kind(&given).is_some() => {
                let d = Diag::new(at, "two dates or times are never the same key, even if they are equal");
                self.report(d.note("write `:text()` after it"));
            }
            "sortBy" => {
                let sorts = matches!(given.plain(), Ty::Num | Ty::Int | Ty::Str | Ty::Bad | Ty::Never | Ty::Infer(_));
                if sorts || self.time_kind(&given).is_some() {
                    return true;
                }
                let msg = format!("`sortBy` needs a number, string, date or time, found `{}`", self.world.show(&given));
                let d = Diag::new(at, msg);
                self.report(if nil {
                    d.note("say with `or` where those without one go, as in `x.age or 0`")
                } else {
                    d.note("for anything else, use `table.sort` with a function that compares two items")
                });
            }
            _ => return true,
        }
        false
    }

    /// Report a statement such as `posts:filter(f)`, whose result goes nowhere.
    pub(super) fn check_unused(&mut self, e: &Expr) {
        let e = e.called();
        if let (ExprKind::Call(f, _), true) = (&e.kind, self.notes.erased.contains(&e.id)) {
            let msg = format!("`{}(...)` only gives a value, which nothing uses", describe(f));
            return self.error(e.span, msg);
        }
        if let Some(what) = self.sets_cookie(e) {
            let d = Diag::new(e.span, format!("nothing uses the response that `{what}` gives"));
            return self
                .report(d.note("it is a copy with the cookie; the old response stays without, so return this one"));
        }
        let ExprKind::Method(_, name, _) = &e.kind else { return };
        let Some(of) = self.notes.lists.get(&e.id).copied() else { return };
        let lazy = of == "iterator" && LAZY.contains(&name.s.as_str());
        if !lazy && !NEW.contains(&name.s.as_str()) {
            return;
        }
        let d = Diag::new(e.span, format!("nothing uses what `{}` gives", name.s));
        self.report(d.note(if lazy {
            "an iterator does nothing until it is used, as by `for x in it do ... end` or `:toList()`"
        } else if name.s == "sortBy" {
            "it gives a new list; `table.sort(list, ...)` changes the list itself"
        } else {
            "the list stays as it is"
        }));
    }

    /// For `for post in posts do`: what the list holds.
    pub(super) fn over_list(&mut self, iter: &Expr, of: &Ty, count: usize) -> Option<Vec<Ty>> {
        let Ty::Array(item) = of.readable() else { return None };
        if count > 1 {
            let d = Diag::new(iter.span, "a list gives one value at a time here");
            self.report(d.note("for the positions too, write `for i, x in ipairs(list) do`"));
            return Some(vec![Ty::Bad]);
        }
        self.notes.over_lists.insert(iter.id);
        Some(vec![(*item).clone()])
    }
}
