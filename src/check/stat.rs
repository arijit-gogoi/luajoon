//! Checking statements.

use std::rc::Rc;

use super::narrow::State;
use super::probe::nested;
use super::{Checker, Origin, Returns, VarKind};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::scan::Scan;
use crate::types::*;

impl Checker<'_> {
    /// Check a block. `tail` is true when nothing runs after it in its function.
    pub(super) fn block(&mut self, b: &Block, tail: bool) {
        self.scopes.push(Default::default());
        self.stats(b, tail);
        self.scopes.pop();
    }

    fn stats(&mut self, b: &Block, tail: bool) {
        for (i, st) in b.stats.iter().enumerate() {
            self.stat(st, tail && i + 1 == b.stats.len());
        }
    }

    pub(super) fn stat(&mut self, st: &Stat, tail: bool) {
        match &st.kind {
            StatKind::Local(names, values) => self.local(names, values),
            StatKind::Assign(targets, values) => self.assign(targets, values),
            StatKind::Expr(e) => {
                self.discard = matches!(e.kind, ExprKind::Catch(..) | ExprKind::Match(..));
                self.check_multi(e, None);
                self.discard = false;
            }
            StatKind::Do(b) => self.block(b, false),
            StatKind::While(cond, body) => {
                let entry = self.enter_loop(&Scan::block(body).and(cond));
                let (yes, no) = self.condition(cond);
                self.state = yes;
                self.loop_body(body);
                self.state = if Scan::block(body).breaks { entry } else { no };
            }
            StatKind::Repeat(body, cond) => {
                let entry = self.enter_loop(&Scan::block(body).and(cond));
                self.ctx.loops += 1;
                self.scopes.push(Default::default());
                self.stats(body, false);
                let (yes, _) = self.condition(cond);
                self.scopes.pop();
                self.ctx.loops -= 1;
                self.state = if Scan::block(body).breaks { entry } else { yes };
            }
            StatKind::If(arms, other) => {
                let mut end: Option<State> = None;
                for (cond, body) in arms {
                    let (yes, no) = self.condition(cond);
                    self.state = yes;
                    self.block(body, false);
                    let done = std::mem::replace(&mut self.state, no);
                    end = Some(match end {
                        Some(e) => self.merge_states(e, done),
                        None => done,
                    });
                }
                if let Some(b) = other {
                    self.block(b, false);
                }
                let last = self.state.clone();
                self.state = match end {
                    Some(e) => self.merge_states(e, last),
                    None => last,
                };
            }
            StatKind::NumFor(name, bounds, body) => {
                bounds.iter().for_each(|b| self.expect(b, &Ty::Num));
                self.for_body(&[(name, Ty::Num)], &Scan::block(body), body);
            }
            StatKind::GenFor(names, iter, body) => {
                let types = self.iterator(iter, names.len());
                let vars: Vec<(&Name, Ty)> =
                    names.iter().enumerate().map(|(i, n)| (n, types.get(i).cloned().unwrap_or(Ty::Bad))).collect();
                self.for_body(&vars, &Scan::block(body).iterating(iter), body);
            }
            StatKind::Fn(def) => self.nested_function(def),
            StatKind::Provide(given, body) => self.provide(st.span, given, body, tail),
            StatKind::Return(value) => self.return_stat(st.span, value.as_ref()),
            StatKind::Break => {
                if self.ctx.loops == 0 {
                    let msg = if self.ctx.in_provide {
                        "`break` can't leave a `provide` block"
                    } else {
                        "`break` outside a loop"
                    };
                    self.error(st.span, msg);
                }
                self.state.reachable = false;
            }
        }
    }

    // Loops ------------------------------------------------------------------------

    /// Prepare for code that repeats: anything it changes may have changed
    /// already. Returns the state to use after a `break`.
    fn enter_loop(&mut self, code: &Scan) -> State {
        self.forget_changes(code);
        self.state.clone()
    }

    fn loop_body(&mut self, body: &Block) {
        self.ctx.loops += 1;
        self.block(body, false);
        self.ctx.loops -= 1;
    }

    fn for_body(&mut self, vars: &[(&Name, Ty)], code: &Scan, body: &Block) {
        let entry = self.enter_loop(code);
        self.scopes.push(Default::default());
        for (name, ty) in vars {
            self.add_var(name, ty.clone(), VarKind::Local, None);
        }
        self.loop_body(body);
        self.scopes.pop();
        self.state = entry;
    }

    /// The types a `for` loop gives its variables.
    fn iterator(&mut self, iter: &Expr, count: usize) -> Vec<Ty> {
        let mut types = None;
        if let ExprKind::Call(f, args) = &iter.kind {
            if let (ExprKind::Name(n), [arg]) = (&f.kind, args.as_slice()) {
                if matches!(n.as_str(), "ipairs" | "pairs") && self.is_builtin(n) {
                    types = Some(self.pairs(n, arg));
                }
            }
        }
        let types = types.unwrap_or_else(|| self.custom_iterator(iter));
        if count > types.len() && !types.contains(&Ty::Bad) {
            self.error(iter.span, format!("this gives {} values at a time, not {count}", types.len()));
        }
        types
    }

    fn pairs(&mut self, name: &str, arg: &Expr) -> Vec<Ty> {
        let t = self.check(arg, None);
        match (name, self.shallow(&t)) {
            (_, Ty::Array(t)) => vec![Ty::Num, (*t).clone()],
            ("pairs", Ty::Map(k, v)) => vec![(*k).clone(), (*v).clone()],
            (_, Ty::Bad | Ty::Never | Ty::EmptyTable) => vec![Ty::Bad, Ty::Bad],
            (_, other) => {
                let what = if name == "ipairs" { "a list" } else { "a list or a map" };
                let mut d = Diag::new(arg.span, format!("`{name}` needs {what}, found `{}`", self.world.show(&other)));
                if let Ty::Opt(_) = other {
                    d = d.note("this may be nil; check it first");
                }
                self.report(d);
                vec![Ty::Bad, Ty::Bad]
            }
        }
    }

    /// A function that is called until it gives nil, such as `s:gmatch("%a+")`.
    fn custom_iterator(&mut self, iter: &Expr) -> Vec<Ty> {
        let t = self.check(iter, None);
        let t = self.shallow(&t);
        match &t {
            Ty::Bad | Ty::Never => vec![Ty::Bad],
            Ty::Fn(f) if !f.rets.is_empty() && f.generics.is_empty() && f.params.iter().all(Ty::accepts_nil) => {
                let origin = Origin { span: iter.span, callee: Some("the iterator".into()) };
                self.acc.add(&f.eff, &origin);
                let mut rets = f.rets.clone();
                rets[0] = rets[0].non_nil();
                rets
            }
            _ => {
                let d = Diag::new(iter.span, format!("a `for` loop can't go over `{}`", self.world.show(&t)));
                let list = matches!(t, Ty::Array(_) | Ty::Map(..));
                self.report(if list { d.note("wrap it in `ipairs(...)` or `pairs(...)`") } else { d });
                vec![Ty::Bad]
            }
        }
    }

    // Variables -----------------------------------------------------------------------

    fn local(&mut self, names: &[(Name, Option<Type>)], values: &[Expr]) {
        let written: Vec<Option<Ty>> = names.iter().map(|(_, t)| t.as_ref().map(|t| self.resolve(t))).collect();
        let mut got: Vec<Option<Ty>> = Vec::new();
        for (i, v) in values.iter().enumerate() {
            let want = written.get(i).cloned().flatten();
            if i >= names.len() {
                self.check_multi(v, None);
                self.error(v.span, "there are more values than variables");
                continue;
            }
            // The last call can fill several variables.
            let spreads = i + 1 == values.len() && i + 1 < names.len();
            let all = if spreads { self.check_multi(v, want.as_ref()) } else { vec![self.check(v, want.as_ref())] };
            for (k, t) in all.iter().enumerate().take(names.len() - i) {
                if let Some(w) = &written[i + k] {
                    self.fit(v, t, w);
                }
                got.push(Some(self.apply(t)));
            }
        }
        got.resize(names.len(), None);
        for (((name, _), written), got) in names.iter().zip(written).zip(got) {
            let declared = match (&written, &got) {
                (Some(t), Some(_)) => t.clone(),
                (Some(t), None) => {
                    if !t.accepts_nil() {
                        let msg = format!(
                            "`{}` starts as nil, which isn't a `{}`; give it a value",
                            name.s,
                            self.world.show(t)
                        );
                        self.error(name.span, msg);
                    }
                    t.clone()
                }
                (None, Some(Ty::EmptyTable)) => {
                    let d = Diag::new(name.span, format!("nothing says what `{}` holds", name.s));
                    self.report(d.note(format!("write its type, as in `local {}: string[] = {{}}`", name.s)));
                    Ty::Bad
                }
                (None, Some(Ty::Nil) | None) => {
                    let d = Diag::new(name.span, format!("nothing says what `{}` can be besides nil", name.s));
                    self.report(d.note(format!("write its type, as in `local {}: string?`", name.s)));
                    Ty::Bad
                }
                (None, Some(t)) => t.clone(),
            };
            let id = self.bind_local(name, declared);
            if let Some(t) = got.or(written.map(|_| Ty::Nil)) {
                self.assigned_var(id, &t);
            }
        }
    }

    /// Define a local. At the top level the variable already exists.
    fn bind_local(&mut self, name: &Name, ty: Ty) -> usize {
        if self.fn_depth == 0 && self.scopes.len() == 1 {
            if let Some(id) = self.find_var(&name.s) {
                self.vars[id].ty = ty;
                return id;
            }
        }
        self.add_var(name, ty, VarKind::Local, None)
    }

    fn assign(&mut self, targets: &[Expr], values: &[Expr]) {
        let types: Vec<Ty> = targets.iter().map(|t| self.target(t)).collect();
        let mut got: Vec<Ty> = Vec::new();
        for (i, v) in values.iter().enumerate() {
            if i >= targets.len() {
                self.check_multi(v, None);
                self.error(v.span, "there are more values than variables");
                continue;
            }
            let spreads = i + 1 == values.len() && i + 1 < targets.len();
            let all = if spreads { self.check_multi(v, Some(&types[i])) } else { vec![self.check(v, Some(&types[i]))] };
            for (k, t) in all.iter().enumerate().take(targets.len() - i) {
                self.fit(v, t, &types[i + k]);
                got.push(self.apply(t));
            }
        }
        if got.len() < targets.len() {
            self.error(targets[got.len()].span, "there is no value for this");
        }
        for t in targets {
            match &t.kind {
                ExprKind::Field(base, name) => {
                    let base = self.known_ty(base);
                    match self.shallow(&base) {
                        Ty::Map(..) => self.named_entry_set(&name.s, t.span),
                        _ => self.field_set(&name.s, t.span),
                    }
                }
                ExprKind::Index(..) => self.entry_set(t.span),
                _ => {}
            }
        }
        for ((t, v), declared) in targets.iter().zip(&got).zip(&types) {
            match &t.kind {
                ExprKind::Name(n) => {
                    if let Some(id) = self.find_var(n) {
                        self.assigned_var(id, v);
                    }
                }
                // Two fields that are set together may be the same one.
                ExprKind::Field(..) if targets.len() == 1 => {
                    if let Some(path) = self.path(t) {
                        self.assigned_value(path, declared, v);
                    }
                }
                ExprKind::Index(..) if targets.len() == 1 => {
                    if let Some(path) = self.path(t) {
                        self.assigned_value(path, &declared.clone().opt(), v);
                    }
                }
                _ => {}
            }
        }
    }

    /// The type that can be stored in an assignment's target.
    fn target(&mut self, e: &Expr) -> Ty {
        match &e.kind {
            ExprKind::Name(n) => {
                let Some(id) = self.find_var(n) else {
                    let d = Diag::new(e.span, format!("`{n}` isn't defined"));
                    let d = d.note(format!("to create a variable, write `local {n} = ...`"));
                    self.report(match self.hint_name(n) {
                        Some(h) if h.starts_with("did") => d.note(h),
                        _ => d,
                    });
                    return Ty::Bad;
                };
                if self.use_var(e, id) == Ty::Bad {
                    return Ty::Bad;
                }
                if self.vars[id].kind == VarKind::Const {
                    self.error(e.span, format!("`{n}` can't be assigned to, because it is a `const`"));
                    return Ty::Bad;
                }
                if self.vars[id].kind != VarKind::Local {
                    self.error(e.span, format!("`{n}` can't be assigned to, because it is a function or an import"));
                    return Ty::Bad;
                }
                self.vars[id].ty.clone()
            }
            ExprKind::Field(base, name) => {
                let t = self.check(base, None);
                match self.shallow(&t) {
                    Ty::Map(k, v) if !matches!(&*k, Ty::Texts(all) if !all.contains(&name.s)) => {
                        self.in_map(e);
                        (*v).clone().opt()
                    }
                    Ty::Svc(_) => {
                        self.error(e.span, "a service's functions can't be replaced");
                        Ty::Bad
                    }
                    t @ Ty::Union(_) => {
                        let read = self.field_of(&t, base, name);
                        let same = t.members().into_iter().all(|(id, args)| {
                            let decl = &self.world.records[id as usize];
                            let types = Subst::for_generics(&decl.generics, &args);
                            decl.field(&name.s).is_some_and(|f| types.ty(f) == read)
                        });
                        if !same && read != Ty::Bad {
                            let msg = format!("`{}` holds different things in `{}`", name.s, self.world.show(&t));
                            self.report(Diag::new(name.span, msg).note("check which one this is before setting it"));
                            return Ty::Bad;
                        }
                        read
                    }
                    t => self.field_of(&t, base, name),
                }
            }
            ExprKind::Index(base, index) => {
                let t = self.check(base, None);
                let removable = matches!(self.shallow(&t), Ty::Map(..));
                if removable {
                    self.in_map(e);
                }
                match self.element(&t, base, index) {
                    // Storing nil in a map removes the entry.
                    Some(v) if removable => v.opt(),
                    Some(v) => v,
                    None => Ty::Bad,
                }
            }
            _ => Ty::Bad,
        }
    }

    // Functions and services ---------------------------------------------------------------

    fn nested_function(&mut self, def: &FnDef) {
        let name = def.name.as_ref().expect("a named function");
        let mut sig = self.signature_of(def);
        if let Some(more) = self.probed(&nested(def)) {
            sig.eff = sig.eff.union(&more);
        }
        let id = self.add_var(name, Ty::Fn(Rc::new(sig)), VarKind::Fn, None);
        if def.sig.is_empty() && Scan::function(def).names.contains(&name.s) {
            self.muted += 1;
            let mut stable = false;
            for _ in 0..super::MAX_ROUNDS {
                let before = self.vars[id].ty.clone();
                self.function_item(def, id);
                stable = self.vars[id].ty == before;
                if stable {
                    break;
                }
            }
            self.muted -= 1;
            if !stable {
                self.error(name.span, format!("can't work out the type of `{}`; write it out", name.s));
            }
        }
        self.function_item(def, id);
        self.mark_var(name, id);
    }

    fn return_stat(&mut self, span: Span, value: Option<&Expr>) {
        if self.ctx.return_blocked {
            let d = Diag::new(span, "`return` can't leave this `provide` block");
            self.report(d.note("it works only when `provide` is the last statement of its function"));
        }
        match value {
            Some(e) => self.return_value(e),
            None => match &mut self.ctx.returns {
                Returns::Known(rets) => {
                    if let Some(t) = rets.first().filter(|t| !t.accepts_nil()).cloned() {
                        let msg = format!("this must return a `{}`", self.world.show(&t));
                        self.error(span, msg);
                    }
                }
                Returns::Infer { bare, .. } => *bare = true,
            },
        }
        self.state.reachable = false;
    }
}
