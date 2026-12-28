//! Checking statements.

use std::rc::Rc;

use super::attempt::Failures;
use super::expr::{is_whole, unwrap_parens};
use super::lists::gives_values;
use super::narrow::State;
use super::probe::nested;
use super::{Checker, Origin, Returns, VarKind};
use crate::ast::*;
use crate::browser::is_signal;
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
                self.discard = matches!(e.kind, ExprKind::Match(..));
                self.check_multi(e, None);
                self.discard = false;
                self.check_unused(e);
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
                if Scan::block(body).continues {
                    // Then the rest of the body may not have run.
                    self.state = self.merge_states(self.state.clone(), entry.clone());
                    let inside = self.scopes.last().expect("a scope");
                    let names = Scan::expr(cond).names;
                    if let Some(name) = names.iter().find(|n| inside.contains_key(*n)) {
                        let msg = format!("this can't use `{name}`, because `continue` may skip its definition");
                        let d = Diag::new(cond.span, msg);
                        self.report(d.note(format!("define `{name}` before the loop")));
                    }
                }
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
                // Where it ends doesn't matter.
                let mut steps = bounds.iter().enumerate().filter(|(i, _)| *i != 1);
                let whole = steps.all(|(_, b)| self.is_integer(b));
                self.for_body(&[(name, if whole { Ty::Int } else { Ty::Num })], &Scan::block(body), body);
            }
            StatKind::GenFor(names, iter, body) => {
                let types = self.iterator(iter, names.len());
                let code = Scan::block(body);
                let code = if self.notes.over_lists.contains(&iter.id) { code.and(iter) } else { code.iterating(iter) };
                let vars: Vec<(&Name, Ty)> =
                    names.iter().enumerate().map(|(i, n)| (n, types.get(i).cloned().unwrap_or(Ty::Bad))).collect();
                self.for_body(&vars, &code, body);
            }
            StatKind::Fn(def) => self.nested_function(def),
            StatKind::Provide(given, body) => self.provide(st.span, given, body, tail),
            StatKind::Return(values) => self.return_stat(st.span, values),
            StatKind::Break | StatKind::Continue => {
                let word = if let StatKind::Break = st.kind { "break" } else { "continue" };
                if self.ctx.loops == 0 {
                    let msg = if self.ctx.provides.is_empty() {
                        format!("`{word}` outside a loop")
                    } else {
                        format!("`{word}` can't leave a `provide` block")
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
        let types = types.unwrap_or_else(|| self.custom_iterator(iter, count));
        if count > types.len() && !types.contains(&Ty::Bad) {
            self.error(iter.span, format!("this gives {} values at a time, not {count}", types.len()));
        }
        types
    }

    fn pairs(&mut self, name: &str, arg: &Expr) -> Vec<Ty> {
        let t = self.check(arg, None);
        match (name, self.shallow(&t).readable()) {
            (_, Ty::Array(t)) => vec![Ty::Int, (*t).clone()],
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
    fn custom_iterator(&mut self, iter: &Expr, count: usize) -> Vec<Ty> {
        let t = self.check(iter, None);
        let t = self.shallow(&t);
        if let Some(types) = self.over_list(iter, &t, count) {
            return types;
        }
        match &t {
            Ty::Bad | Ty::Never => vec![Ty::Bad],
            Ty::Fn(f) if gives_values(f) => {
                let found = Failures::of(&f.eff);
                let mut origin = Origin::new(iter.span, Some("the iterator".into()));
                if !found.is_empty() && !self.only_probed(&found) {
                    let errors = self.show_failures(&found);
                    let msg =
                        format!("each step of this loop can fail with {errors}, and a `for` can't deal with that");
                    self.report(Diag::new(iter.span, msg).note(
                        "go over a list of all of them with `:toList()?`, or leave the call that can fail to the loop's body",
                    ));
                    origin.reported = true;
                }
                self.acc.add(&f.eff, &origin);
                let mut rets = f.rets.clone();
                rets[0] = rets[0].non_nil();
                rets
            }
            _ => {
                let d = Diag::new(iter.span, format!("a `for` loop can't go over `{}`", self.world.show(&t)));
                self.report(match t.readable() {
                    Ty::Map(..) => d.note("wrap it in `pairs(...)`, which gives the key and the value"),
                    Ty::Opt(_) => d.note("this may be nil; check it first"),
                    _ => d,
                });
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
                    self.fit_part(v, t, w, all.len());
                }
                got.push(Some(if is_whole(v) { Ty::Int } else { self.apply(t) }));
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
                (None, Some(t)) if unsettled(t) => {
                    let d = Diag::new(name.span, format!("nothing says what `{}` holds", name.s));
                    let shown = self.world.show(t).replace("never", "string");
                    self.report(d.note(format!("write its type, as in `local {}: {shown} = ...`", name.s)));
                    Ty::Bad
                }
                (None, Some(t)) if self.fractions.contains(&name.span) => match t {
                    Ty::Opt(_) => Ty::Num.opt(),
                    _ => Ty::Num,
                },
                (None, Some(t)) => t.clone(),
            };
            let starts_whole = declared.non_nil() == Ty::Int && written.is_none();
            let id = self.bind_local(name, declared);
            if starts_whole {
                self.counters.insert(id, name.span);
            }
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
                self.fit_part(v, t, &types[i + k], all.len());
                got.push(if is_whole(v) { Ty::Int } else { self.apply(t) });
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
                        if let (Some(at), Ty::Num) = (self.counters.get(&id), v.non_nil().plain()) {
                            self.fractions.insert(*at);
                        }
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
            ExprKind::Name(n) if is_signal(n) => self.signal(e.span, n),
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
                if self.vars[id].kind == VarKind::Cookie {
                    let d = Diag::new(e.span, format!("`{n}` can't be assigned to, because it is a cookie"));
                    self.report(d.note(format!("a response sets it: `return {n}:set(page, value)`")));
                    return Ty::Bad;
                }
                if self.vars[id].kind != VarKind::Local {
                    self.error(e.span, format!("`{n}` can't be assigned to, because it is a function or an import"));
                    return Ty::Bad;
                }
                self.changed.insert(id);
                self.vars[id].ty.clone()
            }
            ExprKind::Field(base, name) => {
                let t = self.check(base, None);
                let t = self.shallow(&t);
                self.see_fixed(e, base, &t, &name.s);
                if let Some((id, _)) = t.members().iter().find(|(id, _)| self.is_sealed(*id)) {
                    self.see_field(name, &t);
                    if self.field_of(&t, base, name) != Ty::Bad {
                        let of = &self.world.records[*id as usize];
                        let msg = format!("`{}` can't be changed here, because `{}` is opaque", name.s, of.name);
                        self.report(Diag::new(name.span, msg).note(format!("only `{}` can change it", of.module)));
                    }
                    return Ty::Bad;
                }
                let reads = |(id, _): &&(u32, Vec<Ty>)| self.world.records[*id as usize].reads(&name.s);
                if let Some((id, _)) = t.members().iter().find(reads) {
                    let decl = &self.world.records[*id as usize];
                    let (of, native) = (decl.name.clone(), decl.native);
                    self.see_field(name, &t);
                    let msg = format!("`{}` can't be changed, because `{of}` declares it with `read`", name.s);
                    let d = Diag::new(name.span, msg);
                    self.report(if native {
                        d
                    } else {
                        d.note(format!("make a new one, as in `{of} {{ {} = ... }}`", name.s))
                    });
                    return Ty::Bad;
                }
                match t {
                    Ty::Read(_) => self.only_read(e.span, base),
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
                if let Ty::Read(_) = self.shallow(&t) {
                    self.check(index, None);
                    return self.only_read(e.span, base);
                }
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

    fn only_read(&mut self, span: Span, of: &Expr) -> Ty {
        if let ExprKind::Field(record, name) = &unwrap_parens(of).kind {
            let record = self.known_ty(record);
            let all = self.shallow(&record).members();
            if let Some((id, _)) = all.iter().find(|(id, _)| self.is_sealed(*id)) {
                let of = &self.world.records[*id as usize];
                let msg =
                    format!("this can't be changed here, because `{}` belongs to an opaque `{}`", name.s, of.name);
                self.report(Diag::new(span, msg).note(format!("only `{}` can change it", of.module)));
                return Ty::Bad;
            }
        }
        let d = Diag::new(span, "this can't be changed, because its type says `read`");
        self.report(d.note("make a new list or map, or leave `read` out of the type"));
        Ty::Bad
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

    fn return_stat(&mut self, span: Span, values: &[Expr]) {
        if self.ctx.return_blocked {
            let d = Diag::new(span, "`return` can't leave this `provide` block");
            self.report(d.note("it works only when `provide` is the last statement of its function"));
        }
        if !values.is_empty() {
            self.return_values(span, values);
        } else {
            match &mut self.ctx.returns {
                Returns::Known(rets) => {
                    let rets = rets.clone();
                    if rets.iter().any(|t| !t.accepts_nil()) {
                        let msg = format!("this must return a `{}`", self.show_all(&rets));
                        self.error(span, msg);
                    }
                }
                Returns::Infer { bare, .. } => *bare = true,
            }
        }
        self.state.reachable = false;
    }
}

/// Whether nothing said what some part of this holds, as after `local s = newSet()`.
fn unsettled(t: &Ty) -> bool {
    match t {
        Ty::Rec(_, args) => args.iter().any(|a| *a == Ty::Never || unsettled(a)),
        Ty::Array(t) => **t == Ty::Never || unsettled(t),
        Ty::Opt(t) | Ty::Read(t) => unsettled(t),
        _ => false,
    }
}
