//! `provide` and layers.

use std::rc::Rc;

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
                Given::Value(name, value) => match self.service(name) {
                    Some(id) => {
                        self.notes.provides.insert(name.span.start, self.world.services[id as usize].tag());
                        self.expect(value, &Ty::Svc(id));
                        sources.push(Source { span: name.span, gives: Set::from([id]), eff: Eff::default() });
                    }
                    None => drop(self.check(value, None)),
                },
                Given::Layer(e) => sources.extend(self.source(e)),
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
        let nested = std::mem::replace(&mut self.ctx.in_provide, true);
        self.ctx.return_blocked = blocked || !tail;
        self.block(body, tail);
        self.ctx.return_blocked = blocked;
        self.ctx.in_provide = nested;
        self.ctx.loops = loops;
        if layer {
            self.forget_fields(Lost::Changed(span));
        }

        let mut inner = std::mem::replace(&mut self.acc, outer);
        inner.svcs.retain(|id, _| !unknown && !gives.contains(id));
        inner.fiber = None;
        self.acc.merge(inner);
        let end = match &given[0] {
            Given::Value(name, _) => name.span.end,
            Given::Layer(e) => e.span.end,
        };
        self.acc.fiber.get_or_insert(Origin { span: Span { end, ..span }, callee: None });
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

    fn source(&mut self, e: &Expr) -> Option<Source> {
        let t = self.check(e, None);
        match self.apply(&t) {
            Ty::Layer(l) => {
                let tags = l.gives.iter().map(|id| self.world.services[*id as usize].tag()).collect();
                self.notes.gives.insert(e.id, tags);
                Some(Source { span: e.span, gives: l.gives.clone(), eff: l.eff.clone() })
            }
            Ty::Bad | Ty::Never => None,
            t => {
                let d = Diag::new(e.span, format!("expected a layer, found `{}`", self.world.show(&t)));
                self.report(d.note("write `layer Db => value` to make one, or `provide Db = value` for one service"));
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
            acc.add(&Eff { svcs, ..s.eff.clone() }, &Origin { span: s.span, callee: None });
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
