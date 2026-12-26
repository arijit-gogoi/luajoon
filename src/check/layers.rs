//! `provide` and layers.

use std::rc::Rc;

use super::attempt::{Failures, Handling};
use super::narrow::Lost;
use super::{Acc, Checker, Origin};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::types::*;

/// Something that provides services, in a `provide` or a `layer { }`.
struct Source {
    span: Span,
    gives: Set,
    /// What building it can do.
    eff: Eff,
    /// A message says already that nothing deals with its errors.
    reported: bool,
}

impl Source {
    /// The services it can take from the other sources. A layer that needs what
    /// it provides itself, such as a `Log` that adds to another `Log`, gets that
    /// from outside.
    fn wants(&self) -> Set {
        self.eff.svcs.difference(&self.gives).copied().collect()
    }

    fn waits_for(&self, other: &Source) -> bool {
        !self.wants().is_disjoint(&other.gives)
    }
}

impl Checker<'_> {
    pub(super) fn provide(&mut self, span: Span, given: &[Given], body: &Block, tail: bool) {
        let mut sources = Vec::new();
        for g in given {
            match g {
                Given::Value(value, name) => match self.service(name) {
                    Some(id) => {
                        self.notes.provides.insert(name.span.start, self.world.services[id as usize].tag());
                        self.stand_in(value, id);
                        sources.push(Source {
                            span: name.span,
                            gives: Set::from([id]),
                            eff: Eff::default(),
                            reported: false,
                        });
                    }
                    None => drop(self.check(value, None)),
                },
                Given::Layer(e) => sources.extend(self.built(e)),
            }
        }
        let (gives, mut building) = self.wire(given[0].expr().id, &sources);
        building.fiber = None;
        // After an error, there is no telling what else would be provided.
        let unknown = sources.len() < given.len();
        if unknown {
            building.svcs.clear();
        }
        self.acc.merge(building);

        // Building a layer runs its code, and so does closing it.
        let layer = given.iter().any(|g| matches!(g, Given::Layer(_)));
        if layer {
            self.forget_fields(Lost::Changed(span));
        }
        let outer = std::mem::take(&mut self.acc);
        let loops = std::mem::replace(&mut self.ctx.loops, 0);
        let blocked = self.ctx.return_blocked;
        self.ctx.provides.push(span.start);
        self.ctx.return_blocked = blocked || !tail;
        self.block(body, tail);
        self.ctx.return_blocked = blocked;
        self.ctx.provides.pop();
        self.ctx.loops = loops;
        if layer {
            self.forget_fields(Lost::Changed(span));
        }

        let mut inner = std::mem::replace(&mut self.acc, outer);
        inner.svcs.retain(|id, _| !unknown && !gives.contains(id));
        inner.fiber = None;
        self.acc.merge(inner);
        let end = match &given[0] {
            Given::Value(_, name) => name.span.end,
            Given::Layer(e) => e.span.end,
        };
        self.acc.fiber.get_or_insert(Origin::new(Span { end, ..span }, None));
    }

    /// The value in `provide value: Db in`.
    fn stand_in(&mut self, value: &Expr, id: u32) {
        let want = Ty::Svc(id);
        let got = self.check(value, Some(&want));
        if let Ty::Layer(l) = self.apply(&got) {
            let d = Diag::new(
                value.span,
                format!("expected `{}`, found `{}`", self.world.show(&want), self.world.show(&got)),
            );
            let name = &self.world.services[id as usize].name;
            self.report(if l.gives.contains(&id) {
                d.note(format!("a layer says itself what it gives; leave out `: {name}`"))
            } else {
                d
            });
            return;
        }
        self.fit(value, &got, &want);
    }

    /// `layer Db => expr`
    pub(super) fn layer(&mut self, id: ExprId, name: &Name, def: &FnDef) -> Ty {
        let service = self.service(name);
        let ret = service.map_or(Ty::Bad, Ty::Svc);
        let sig =
            FnTy { generics: Vec::new(), params: Vec::new(), variadic: None, rets: vec![ret], eff: Eff::default() };
        let (_, mut acc) = self.function_body(def, &sig, None);
        let Some(service) = service else { return Ty::Bad };
        self.notes.provides.insert(name.span.start, self.world.services[service as usize].tag());
        // What it acquires lives as long as the services do.
        let services = &self.world.services;
        acc.svcs.retain(|id, _| services[*id as usize].tag() != "luajoon.std/Scope");
        let eff = Eff { fiber: true, ..acc.eff() };
        self.lambda_effects.insert(id, acc);
        Ty::Layer(Rc::new(LayerTy { gives: Set::from([service]), eff }))
    }

    /// `layer { a, b }`
    pub(super) fn layers(&mut self, id: ExprId, all: &[Expr]) -> Ty {
        let sources: Vec<Source> = all.iter().filter_map(|e| self.source(e)).collect();
        let (gives, acc) = self.wire(all[0].id, &sources);
        if sources.len() < all.len() {
            return Ty::Bad; // already reported
        }
        let eff = Eff { fiber: true, ..acc.eff() };
        self.lambda_effects.insert(id, acc);
        Ty::Layer(Rc::new(LayerTy { gives, eff }))
    }

    /// A layer in a `provide`, which builds it. `database?` passes on the errors of that,
    /// which a layer that is written out there does by itself: its code has the `?`.
    fn built(&mut self, e: &Expr) -> Option<Source> {
        let (inner, mut marked) = match &e.kind {
            ExprKind::Try(inner) => (&**inner, true),
            _ => (e, false),
        };
        let t = if marked {
            let (rets, found) = self.attempt(inner, Handling::Pass, None);
            // Then the `?` belongs to the call that gives the layer.
            marked = found.is_some_and(|f| f.is_empty());
            rets.into_iter().next().unwrap_or(Ty::Bad)
        } else {
            self.check(e, None)
        };
        let mut source = self.source_of(e, &t)?;
        let found = Failures::of(&source.eff);
        let written = matches!(inner.bare().kind, ExprKind::Layer(..));
        if marked && found.is_empty() {
            let d = Diag::new(e.span, "building this layer can't fail, so `?` does nothing");
            self.report(d.note("leave it out"));
        } else if !marked && !written && !found.is_empty() && !self.only_probed(&found) {
            let errors = self.show_failures(&found);
            let msg = format!("building this layer can fail with {errors}, and nothing here deals with that");
            self.report(
                Diag::new(e.span, msg).note("write `?` after it to pass that on, as in `provide database? in`"),
            );
            source.reported = true;
        }
        Some(source)
    }

    fn source(&mut self, e: &Expr) -> Option<Source> {
        let t = self.check(e, None);
        self.source_of(e, &t)
    }

    fn source_of(&mut self, e: &Expr, t: &Ty) -> Option<Source> {
        match self.apply(t) {
            Ty::Layer(l) => {
                let tags = l.gives.iter().map(|id| self.world.services[*id as usize].tag()).collect();
                self.notes.gives.insert(e.id, tags);
                Some(Source { span: e.span, gives: l.gives.clone(), eff: l.eff.clone(), reported: false })
            }
            Ty::Bad | Ty::Never => None,
            t => {
                let d = Diag::new(e.span, format!("expected a layer, found `{}`", self.world.show(&t)));
                let name = if let Ty::Svc(id) = t { &self.world.services[id as usize].name } else { "Db" };
                let note = format!("write `layer {name} => value` to make one, or `provide value: {name}` for a value");
                self.report(d.note(note));
                None
            }
        }
    }

    /// Give each source what it needs from the others. Returns everything they
    /// provide, and what building them still takes from outside.
    fn wire(&mut self, first: ExprId, sources: &[Source]) -> (Set, Acc) {
        let mut gives = Set::new();
        for (i, s) in sources.iter().enumerate() {
            for id in &s.gives {
                if gives.insert(*id) {
                    continue;
                }
                let msg = format!("`{}` is provided twice here", self.world.services[*id as usize].name);
                let mut d = Diag::new(s.span, msg);
                if let Some(other) = sources[..i].iter().find(|o| o.gives.contains(id)) {
                    d = d.note_at(other.span, "this provides it too");
                }
                self.report(d);
            }
        }
        let mut acc = Acc::default();
        for s in sources {
            let inside: Set = s.wants().intersection(&gives).copied().collect();
            let svcs = s.eff.svcs.difference(&inside).copied().collect();
            acc.add(&Eff { svcs, ..s.eff.clone() }, &Origin { reported: s.reported, ..Origin::new(s.span, None) });
        }
        let order = self.build_order(sources);
        self.notes.order.insert(first, order);
        (gives, acc)
    }

    /// Put every source after the ones it takes services from, otherwise keeping
    /// the order as written.
    fn build_order(&mut self, sources: &[Source]) -> Vec<usize> {
        let mut order = Vec::new();
        let mut left: Vec<usize> = (0..sources.len()).collect();
        while !left.is_empty() {
            let ready = left.iter().position(|i| !left.iter().any(|j| i != j && sources[*i].waits_for(&sources[*j])));
            match ready {
                Some(at) => order.push(left.remove(at)),
                None => {
                    self.report_cycle(sources, &left);
                    order.append(&mut left);
                }
            }
        }
        order
    }

    /// Every source in `left` waits for another one in it.
    fn report_cycle(&mut self, sources: &[Source], left: &[usize]) {
        let mut path = vec![left[0]];
        let cycle = loop {
            let last = path[path.len() - 1];
            let next = left.iter().copied().find(|j| *j != last && sources[last].waits_for(&sources[*j]));
            let next = next.expect("something it waits for");
            if let Some(at) = path.iter().position(|i| *i == next) {
                break path.split_off(at);
            }
            path.push(next);
        };
        let mut d =
            Diag::new(sources[cycle[0]].span, "these layers need each other, so none of them can be built first");
        for (k, i) in cycle.iter().enumerate() {
            let next = &sources[cycle[(k + 1) % cycle.len()]];
            let id = *sources[*i].wants().intersection(&next.gives).next().expect("what it waits for");
            let needs = &self.world.services[id as usize].name;
            d = d.note_at(sources[*i].span, format!("this needs `{needs}`"));
        }
        self.report(d);
    }
}
