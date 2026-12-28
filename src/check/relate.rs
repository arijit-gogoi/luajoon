//! How types relate: whether one fits another, what two have in common, and
//! which types a generic call stands for.

use std::rc::Rc;

use super::Checker;
use crate::ast::GenericKind;
use crate::types::*;

/// Why a type doesn't fit.
#[derive(Clone, Debug, PartialEq)]
pub enum Mismatch {
    Type,
    /// A function whose effects aren't allowed.
    Effects(Eff),
    /// Something else, in a sentence.
    Why(String),
}

type Fits = Result<(), Mismatch>;

impl Checker<'_> {
    // Unknowns ---------------------------------------------------------------------

    pub(super) fn fresh_infer(&mut self) -> Ty {
        self.infer.push(None);
        Ty::Infer(self.infer.len() as u32 - 1)
    }

    /// Follow a chain of solved unknowns.
    pub(super) fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t;
        while let Ty::Infer(i) = t {
            match &self.infer[*i as usize] {
                Some(next) => t = next,
                None => break,
            }
        }
        t.clone()
    }

    /// Replace every solved unknown inside a type.
    pub(super) fn apply(&self, t: &Ty) -> Ty {
        let mut leaf = |t: &Ty| match t {
            Ty::Infer(i) => self.infer[*i as usize].as_ref().map(|b| self.apply(b)),
            _ => None,
        };
        map_ty(t, &mut leaf, &|e| self.apply_eff(e))
    }

    pub(super) fn apply_eff(&self, e: &Eff) -> Eff {
        if e.err_vars.is_empty() && e.svc_vars.is_empty() {
            return e.clone().normal();
        }
        let mut out = Eff { errs: e.errs.clone(), svcs: e.svcs.clone(), fiber: e.fiber, ..Eff::default() };
        for v in &e.err_vars {
            match self.flex_errs.get(v) {
                Some(b) => {
                    out.errs.extend(&b.errs);
                    out.err_vars.extend(&b.err_vars);
                }
                None => {
                    out.err_vars.insert(*v);
                }
            }
        }
        for v in &e.svc_vars {
            match self.flex_svcs.get(v) {
                Some(b) => {
                    out.svcs.extend(&b.svcs);
                    out.svc_vars.extend(&b.svc_vars);
                    out.fiber |= b.fiber;
                }
                None => {
                    out.svc_vars.insert(*v);
                }
            }
        }
        out.normal()
    }

    /// Whether anything in the type is still unknown.
    pub(super) fn is_open(&self, t: &Ty) -> bool {
        let mut open = false;
        let mut leaf = |t: &Ty| {
            open |= matches!(t, Ty::Infer(_));
            None
        };
        map_ty(&self.apply(t), &mut leaf, &Eff::clone);
        open
    }

    /// Replace a generic function's parameters with fresh unknowns.
    pub(super) fn instantiate(&mut self, f: &FnTy) -> FnTy {
        self.instantiate_with(f).0
    }

    /// The same, with the unknown that stands for each type parameter.
    pub(super) fn instantiate_with(&mut self, f: &FnTy) -> (FnTy, Vec<(u32, Ty)>) {
        if f.generics.is_empty() {
            return (f.clone(), Vec::new());
        }
        let mut given = Vec::new();
        let mut s = Subst::default();
        for g in &f.generics {
            match g.kind {
                GenericKind::Type => {
                    let t = self.fresh_infer();
                    given.push((g.id, t.clone()));
                    s.types.insert(g.id, t);
                }
                GenericKind::Errors => {
                    let v = self.world.fresh_param(&g.name);
                    self.flex_errs.insert(v, Eff::default());
                    s.errs.insert(g.id, Eff { err_vars: Set::from([v]), ..Eff::default() });
                }
                GenericKind::Services => {
                    let v = self.world.fresh_param(&g.name);
                    self.flex_svcs.insert(v, Eff::default());
                    s.svcs.insert(g.id, Eff { svc_vars: Set::from([v]), ..Eff::default() });
                }
            }
        }
        let bare = Ty::Fn(Rc::new(FnTy { generics: Vec::new(), ..f.clone() }));
        match s.ty(&bare) {
            Ty::Fn(f) => ((*f).clone(), given),
            _ => unreachable!("a function stays a function"),
        }
    }

    // Fitting ------------------------------------------------------------------------

    /// Whether an `a` can be used where a `b` is expected. Solves unknowns.
    pub(super) fn sub(&mut self, a: &Ty, b: &Ty) -> Fits {
        if let Ty::Infer(j) = b {
            if a == b {
                return Ok(());
            }
            let Some(bound) = self.infer[*j as usize].clone() else {
                let a = self.shallow(a);
                // `{}` says nothing about its contents, so wait for better.
                if a != Ty::EmptyTable && a != *b {
                    self.infer[*j as usize] = Some(a);
                }
                return Ok(());
            };
            let fits = self.sub(a, &bound);
            if fits.is_ok() || self.fixed.contains(j) {
                return fits;
            }
            // Several arguments can share a parameter: take a type for all.
            let (x, y) = (self.apply(&bound), self.apply(a));
            return match self.join(&x, &y) {
                Some(t) => {
                    self.infer[*j as usize] = Some(t);
                    Ok(())
                }
                None => fits,
            };
        }
        if let Ty::Infer(i) = a {
            self.fixed.insert(*i);
            let Some(bound) = self.infer[*i as usize].clone() else {
                self.infer[*i as usize] = Some(self.shallow(b));
                return Ok(());
            };
            return self.sub(&bound, b);
        }
        match (a, b) {
            (Ty::Bad, _) | (_, Ty::Bad) | (Ty::Never, _) | (_, Ty::Unknown) => Ok(()),
            (Ty::Nil, Ty::Opt(_)) => Ok(()),
            (Ty::Opt(x), Ty::Opt(y)) => self.sub(x, y),
            (Ty::Opt(_), _) => Err(Mismatch::Type),
            (_, Ty::Opt(y)) => self.sub(a, y),
            (Ty::EmptyTable, Ty::Array(_) | Ty::Map(..)) => Ok(()),
            (Ty::EmptyTable, Ty::Read(_)) => Ok(()),
            // Nothing is written through a `read`, so what it holds can be of a narrower type.
            (Ty::Read(x), Ty::Read(_)) => self.sub(x, b),
            (Ty::Array(x), Ty::Read(r)) if matches!(**r, Ty::Array(_)) => match &**r {
                Ty::Array(y) => self.sub_inside(x, y),
                _ => Err(Mismatch::Type),
            },
            (Ty::Map(k, v), Ty::Read(r)) if matches!(**r, Ty::Map(..)) => match &**r {
                Ty::Map(l, w) => {
                    self.same(k, l)?;
                    self.sub_inside(v, w)
                }
                _ => Err(Mismatch::Type),
            },
            (Ty::Read(x), Ty::Array(_) | Ty::Map(..)) if self.sub(x, b).is_ok() => {
                let (from, to) = (self.world.show(&self.apply(a)), self.world.show(&self.apply(b)));
                Err(Mismatch::Why(format!("this could change the list or map; take a `{from}` instead of a `{to}`")))
            }
            (Ty::Array(x), Ty::Array(y)) => self.same(x, y),
            (Ty::Map(k, v), Ty::Map(l, w)) => {
                self.same(k, l)?;
                self.same(v, w)
            }
            (Ty::Texts(x), Ty::Texts(y)) if x.is_subset(y) => Ok(()),
            (Ty::Texts(_), Ty::Str) => Ok(()),
            (Ty::Int, Ty::Num) => Ok(()),
            (Ty::New(_, base), Ty::Str | Ty::Num | Ty::Int) => self.sub(base, b),
            (Ty::Rec(i, xs), Ty::Union(all)) => match all.iter().find(|(j, _)| i == j) {
                Some((_, ys)) => xs.iter().zip(ys).try_for_each(|(x, y)| self.same(x, y)),
                None => Err(Mismatch::Type),
            },
            (Ty::Union(all), Ty::Union(_)) => {
                all.iter().try_for_each(|(id, args)| self.sub(&Ty::Rec(*id, args.clone()), b))
            }
            (Ty::Rec(i, xs), Ty::Rec(j, ys)) if i == j => xs.iter().zip(ys).try_for_each(|(x, y)| self.same(x, y)),
            (Ty::Rec(..), Ty::Rec(j, _)) if self.world.records[*j as usize].interface => self.sub_interface(a, b),
            (Ty::Union(all), Ty::Rec(j, _)) if self.world.records[*j as usize].interface => {
                all.iter().try_for_each(|(id, args)| self.sub(&Ty::Rec(*id, args.clone()), b))
            }
            (Ty::Errs(x, xs), Ty::Errs(y, ys)) => {
                let eff = |errs: &Set, vars: &Set| Eff { errs: errs.clone(), err_vars: vars.clone(), ..Eff::default() };
                self.sub_eff(&eff(x, xs), &eff(y, ys)).map_err(|_| Mismatch::Type)
            }
            (Ty::Fn(f), Ty::Fn(g)) => self.sub_fn(f, g),
            // Services left out of the type stay hidden: see `Notes::gives`.
            (Ty::Layer(l), Ty::Layer(m)) if m.gives.is_subset(&l.gives) => self.sub_eff(&l.eff, &m.eff),
            _ if a == b => Ok(()),
            _ => Err(Mismatch::Type),
        }
    }

    /// Whether two types are equal, as needed inside anything that can be
    /// written to.
    pub(super) fn same(&mut self, a: &Ty, b: &Ty) -> Fits {
        self.sub(a, b).map_err(|_| Mismatch::Type)?;
        self.sub(b, a).map_err(|_| Mismatch::Type)?;
        for t in [a, b] {
            if let Ty::Infer(i) = t {
                self.fixed.insert(*i);
            }
        }
        Ok(())
    }

    pub(super) fn sub_fn(&mut self, f: &FnTy, g: &FnTy) -> Fits {
        let f = self.instantiate(f);
        for (i, want) in f.params.iter().enumerate() {
            match g.params.get(i).or(g.variadic.as_ref()) {
                Some(given) => self.sub_inside(given, want).map_err(|_| Mismatch::Type)?,
                // Lua passes nil for what a caller leaves out.
                None => self.sub(&Ty::Nil, want).map_err(|_| Mismatch::Type)?,
            }
        }
        if let Some(rest) = &f.variadic {
            for given in g.params.iter().skip(f.params.len()).chain(&g.variadic) {
                self.sub_inside(given, rest).map_err(|_| Mismatch::Type)?;
            }
        }
        if f.rets != [Ty::Never] {
            // Where one value is expected, Lua would pass on the others too.
            if f.rets.len() > g.rets.len() && !g.rets.is_empty() {
                let (have, want) = (f.rets.len(), g.rets.len());
                let why = format!("it gives {have} values instead of {want}; `fn(x) => f(x)` keeps only the first");
                return Err(Mismatch::Why(why));
            }
            for (i, want) in g.rets.iter().enumerate() {
                let given = f.rets.get(i).cloned().unwrap_or(Ty::Nil);
                self.sub_inside(&given, want).map_err(|_| Mismatch::Type)?;
            }
        }
        self.sub_eff(&f.eff, &g.eff)
    }

    /// Whether the effects `a` are all allowed by `b`. A parameter of the
    /// function being called grows to the smallest set that fits.
    pub(super) fn sub_eff(&mut self, a: &Eff, b: &Eff) -> Fits {
        let a = self.apply_eff(a);
        let allowed = self.apply_eff(b);
        let mut missing = Eff {
            errs: a.errs.difference(&allowed.errs).copied().collect(),
            err_vars: a.err_vars.difference(&allowed.err_vars).copied().collect(),
            svcs: a.svcs.difference(&allowed.svcs).copied().collect(),
            svc_vars: a.svc_vars.difference(&allowed.svc_vars).copied().collect(),
            fiber: false,
        };
        if !missing.errs.is_empty() || !missing.err_vars.is_empty() {
            let flex = b.err_vars.iter().find(|v| self.flex_errs.contains_key(v)).copied();
            if let Some(bound) = flex.and_then(|v| self.flex_errs.get_mut(&v)) {
                bound.errs.append(&mut missing.errs);
                bound.err_vars.append(&mut missing.err_vars);
            }
        }
        let flex = b.svc_vars.iter().find(|v| self.flex_svcs.contains_key(v)).copied();
        if let Some(bound) = flex.and_then(|v| self.flex_svcs.get_mut(&v)) {
            bound.svcs.append(&mut missing.svcs);
            bound.svc_vars.append(&mut missing.svc_vars);
        }
        if a.fiber && !self.apply_eff(b).fiber {
            match flex.and_then(|v| self.flex_svcs.get_mut(&v)) {
                Some(bound) => bound.fiber = true,
                None => missing.fiber = true,
            }
        }
        if missing.is_pure() {
            Ok(())
        } else {
            Err(Mismatch::Effects(missing))
        }
    }

    /// The smallest type both fit, if the language can express it.
    pub(super) fn join(&self, a: &Ty, b: &Ty) -> Option<Ty> {
        Some(match (a, b) {
            _ if a == b => a.clone(),
            (Ty::Bad, _) | (_, Ty::Bad) => Ty::Bad,
            (Ty::Never, t) | (t, Ty::Never) => t.clone(),
            (Ty::Unknown, _) | (_, Ty::Unknown) => Ty::Unknown,
            (Ty::Nil, t) | (t, Ty::Nil) => t.clone().opt(),
            (Ty::Opt(x), Ty::Opt(y)) => self.join(x, y)?.opt(),
            (Ty::Opt(x), y) | (y, Ty::Opt(x)) => self.join(x, y)?.opt(),
            (Ty::Texts(x), Ty::Texts(y)) => Ty::Texts(x.union(y).cloned().collect()),
            (Ty::Texts(_), Ty::Str) | (Ty::Str, Ty::Texts(_)) => Ty::Str,
            (Ty::Int, Ty::Num) | (Ty::Num, Ty::Int) => Ty::Num,
            // Two different ones stay apart.
            (Ty::New(_, base), t) | (t, Ty::New(_, base)) if !matches!(t, Ty::New(..)) && t.plain() == **base => {
                t.plain()
            }
            (Ty::New(..), t) | (t, Ty::New(..)) if !matches!(t, Ty::New(..)) && a.is_number() && b.is_number() => {
                Ty::Num
            }
            // Two records only become a union where one is written, unless both are cases of
            // the same enum.
            (Ty::Rec(..) | Ty::Union(_), Ty::Rec(..) | Ty::Union(_)) => {
                let all = Ty::records(united(&a.members(), &b.members())?);
                if all != *a && all != *b {
                    let members = all.members();
                    self.world.enum_of(&members)?;
                    self.world.whole_enum(&members).unwrap_or(all)
                } else {
                    all
                }
            }
            (Ty::EmptyTable, t @ (Ty::Array(_) | Ty::Map(..) | Ty::Read(_)))
            | (t @ (Ty::Array(_) | Ty::Map(..) | Ty::Read(_)), Ty::EmptyTable) => t.clone(),
            (Ty::Read(x), y @ (Ty::Array(_) | Ty::Map(..) | Ty::Read(_)))
            | (y @ (Ty::Array(_) | Ty::Map(..)), Ty::Read(x)) => self.join(x, &y.readable())?.read(),
            (Ty::Errs(x, xs), Ty::Errs(y, ys)) => {
                Ty::Errs(x.union(y).copied().collect(), xs.union(ys).copied().collect())
            }
            (Ty::Fn(f), Ty::Fn(g)) if f.generics.is_empty() && g.generics.is_empty() => {
                // Same shape: allow what either one may do.
                if f.params != g.params || f.variadic != g.variadic || f.rets != g.rets {
                    return None;
                }
                Ty::Fn(Rc::new(FnTy { eff: f.eff.union(&g.eff), ..(**f).clone() }))
            }
            (Ty::Layer(l), Ty::Layer(m)) => {
                let gives: Set = l.gives.intersection(&m.gives).copied().collect();
                if gives.is_empty() {
                    return None;
                }
                Ty::Layer(Rc::new(LayerTy { gives, eff: l.eff.union(&m.eff) }))
            }
            _ => return None,
        })
    }

    /// Like [`Checker::join`], but two records give a union of just these. Only for types
    /// that come from one that is written somewhere.
    pub(super) fn unite(&self, a: &Ty, b: &Ty) -> Option<Ty> {
        let Some(all) = united(&a.non_nil().members(), &b.non_nil().members()) else { return self.join(a, b) };
        let all = Ty::records(all);
        Some(if a.accepts_nil() || b.accepts_nil() { all.opt() } else { all })
    }

    /// Join two results where `want` is expected, which can be a union.
    pub(super) fn join_for(&mut self, a: &Ty, b: &Ty, want: Option<&Ty>) -> Option<Ty> {
        let joined = self.join(a, b);
        let Some(want) = want.map(|w| self.apply(w)).filter(|w| matches!(w.non_nil(), Ty::Union(_))) else {
            return joined;
        };
        match self.unite(a, b) {
            Some(all) if matches!(all.non_nil(), Ty::Union(_)) && self.sub(&all, &want.opt()).is_ok() => Some(all),
            _ => joined,
        }
    }

    /// Whether some value could have both types.
    pub(super) fn overlap(&mut self, a: &Ty, b: &Ty) -> bool {
        let (x, y) = (a.non_nil(), b.non_nil());
        if a.accepts_nil() && b.accepts_nil() {
            return true;
        }
        match (&x, &y) {
            (Ty::Texts(p), Ty::Texts(q)) => !p.is_disjoint(q),
            (Ty::New(..), Ty::New(..)) => x == y,
            (Ty::New(_, base), t) | (t, Ty::New(_, base)) => {
                t.plain() == **base || t.is_number() && base.is_number() || matches!(t, Ty::Unknown | Ty::Bad)
            }
            (Ty::Union(p), Ty::Union(q)) => p.iter().any(|(id, _)| q.iter().any(|(other, _)| id == other)),
            _ => self.sub(a, &b.clone().opt()).is_ok() || self.sub(b, &a.clone().opt()).is_ok(),
        }
    }
}

/// All the records of both, or `None` if one appears with different parameters.
fn united(a: &[(u32, Vec<Ty>)], b: &[(u32, Vec<Ty>)]) -> Option<Vec<(u32, Vec<Ty>)>> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let mut out = a.to_vec();
    for (id, args) in b {
        match out.iter().find(|(other, _)| id == other) {
            Some((_, old)) if old != args => return None,
            Some(_) => {}
            None => out.push((*id, args.clone())),
        }
    }
    out.sort_by_key(|(id, _)| *id);
    Some(out)
}
