//! `const table = build()`: values that are worked out while compiling. This
//! finds what each one needs; `src/sandbox.rs` runs it.

use std::collections::{BTreeMap, BTreeSet};

use super::{owned, top_names, Acc, Checker, Const, TypeDef};
use crate::ast::*;
use crate::diag::Diag;
use crate::scan::Scan;
use crate::types::*;

type Uses = BTreeMap<usize, BTreeSet<usize>>;

/// What `from` leads to, going on only through the statements that `through` allows.
fn reach(uses: &Uses, from: impl IntoIterator<Item = usize>, through: impl Fn(usize) -> bool) -> BTreeSet<usize> {
    let mut open: Vec<usize> = from.into_iter().collect();
    let mut out = BTreeSet::new();
    while let Some(i) = open.pop() {
        for &to in uses.get(&i).into_iter().flatten() {
            if out.insert(to) && through(to) {
                open.push(to);
            }
        }
    }
    out
}

impl Checker<'_> {
    /// A constant may fail, which is then an error in the program, but it has no
    /// services, and holds only what can be written as Lua.
    pub(super) fn check_const(&mut self, stat: &Stat, acc: &Acc) {
        let StatKind::Local(names, _) = &stat.kind else { return };
        let name = &names[0].0;
        if let Some((id, origin)) = acc.svcs.iter().next() {
            let service = &self.world.services[*id as usize].name;
            let d = Diag::new(origin.span, format!("a `const` can't use services, and this needs `{service}`"));
            self.report(d.note("it is worked out while compiling; provide what it needs inside a function"));
        }
        let ty = self.find_var(&name.s).map(|id| self.vars[id].ty.clone());
        let ty = ty.map(|t| t.non_nil());
        if let Some(t @ (Ty::Fn(_) | Ty::Svc(_) | Ty::Layer(_))) = ty {
            let d = Diag::new(name.span, format!("a `const` holds data, not `{}`", self.world.show(&t)));
            self.report(d.note("use `local`"));
        }
    }

    /// Find what each constant needs, and what only constants need.
    pub(super) fn plan_consts(&mut self, ast: &Module) {
        let stats = &ast.stats;
        let is_fn = |i: usize| matches!(stats[i].stat.kind, StatKind::Fn(_));
        let consts: Vec<usize> = (0..stats.len()).filter(|i| stats[*i].early).collect();
        if consts.is_empty() {
            return;
        }
        self.use_checks(stats);
        for &i in &consts {
            let needs = reach(&self.uses, [i], is_fn);
            let name = top_names(&stats[i].stat)[0];
            let wrong = needs.iter().find(|n| !is_fn(**n) && (!stats[**n].early || **n >= i));
            if let Some(&n) = wrong {
                let other = top_names(&stats[n].stat)[0];
                let why = if stats[n].early { "isn't worked out by then" } else { "only exists when the program runs" };
                let msg = format!("`{}` can't be worked out, because it uses `{}`, which {why}", name.s, other.s);
                self.report(Diag::new(name.span, msg).note_at(other.span, "it is defined here"));
            }
            self.notes.consts.push(Const { item: i, needs });
        }
        // The program itself starts from its other statements and its exports.
        let is_main = |i: usize| self.notes.has_main && top_names(&stats[i].stat).iter().any(|n| n.s == "main");
        // A record may be read in another module.
        let is_check =
            |i: usize| top_names(&stats[i].stat).iter().any(|n| self.notes.checks.iter().any(|(.., f)| *f == n.s));
        let roots = (0..stats.len()).filter(|i| {
            !stats[*i].early
                && (!is_fn(*i) || stats[*i].exported || is_main(*i) || owned(&stats[*i].stat) || is_check(*i))
        });
        let roots: Vec<usize> = roots.collect();
        let mut kept = reach(&self.uses, roots.iter().copied(), is_fn);
        kept.extend(roots);
        let early: BTreeSet<usize> = self.notes.consts.iter().flat_map(|c| c.needs.iter().copied()).collect();
        self.notes.dropped = early.into_iter().filter(|i| is_fn(*i) && !kept.contains(i)).collect();

        let (mut before, mut after) = (BTreeSet::new(), BTreeSet::new());
        for (i, top) in stats.iter().enumerate() {
            let early = top.early || self.notes.dropped.contains(&i);
            (if early { &mut before } else { &mut after }).extend(Scan::stat(&top.stat).names);
        }
        after.extend(self.notes.with.iter().map(|(_, function, _)| function.clone()));
        after.extend(self.notes.checks.iter().map(|(.., function)| function.clone()));
        // A module with CSS has to be loaded, even if only a constant names a class.
        after.extend(self.types.iter().filter(|(_, t)| matches!(t, TypeDef::Styles(_))).map(|(n, _)| n.clone()));
        self.notes.dropped_imports =
            self.notes.value_imports.iter().filter(|n| before.contains(*n) && !after.contains(*n)).cloned().collect();
    }
}
