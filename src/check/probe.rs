//! What would happen if a function could fail in a new way, or needed another
//! service? The checker finds out by checking the program as if it did.
//!
//! A function whose signature is written out, and that would have to mention the
//! new effect, gets it. What the checker still reports then are the places that
//! can't pass it on. `src/impact.rs` repeats this until no signature changes.

use std::collections::BTreeMap;

use super::{Acc, Checker};
use crate::ast::FnDef;
use crate::types::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    Error,
    Service,
}

/// A module and a name in it, such as `find` or `Links.find`. A function inside
/// another one has its position instead; see [`nested`].
pub type Place = (String, String);

#[derive(Clone, Debug)]
pub struct Probe {
    pub effect: Effect,
    pub target: Place,
    /// The made-up error or service.
    pub id: u32,
    /// Functions whose signature had to change, and how.
    pub grown: BTreeMap<Place, Eff>,
}

impl Probe {
    /// Whether this is the made-up error.
    pub(super) fn is_error(&self, id: u32) -> bool {
        self.effect == Effect::Error && self.id == id
    }

    fn eff(&self) -> Eff {
        let mut eff = Eff::default();
        match self.effect {
            Effect::Error => eff.errs.insert(self.id),
            Effect::Service => eff.svcs.insert(self.id),
        };
        eff.normal()
    }
}

/// What stands for a function inside another one.
pub fn nested(def: &FnDef) -> String {
    format!("@{}", def.span.start)
}

impl Checker<'_> {
    /// What the signature of `name` lacks while probing.
    pub(super) fn probed(&self, name: &str) -> Option<Eff> {
        let probe = self.world.probe.as_ref()?;
        let place = (self.module.clone(), name.to_string());
        if probe.target == place {
            return Some(probe.eff());
        }
        probe.grown.get(&place).cloned()
    }

    /// Add to a signature what a body does because of the probe.
    pub(super) fn grow(&mut self, name: &str, acc: &Acc, declared: &Eff) -> Option<Eff> {
        let place = (self.module.clone(), name.to_string());
        let probe = self.world.probe.as_mut()?;
        let new = probe.eff();
        let found = acc.eff();
        let mut more = Eff::default();
        more.errs.extend(found.errs.intersection(&new.errs).filter(|id| !declared.errs.contains(id)));
        more.svcs.extend(found.svcs.intersection(&new.svcs).filter(|id| !declared.svcs.contains(id)));
        more.fiber = found.fiber && !declared.fiber;
        if more.is_pure() {
            return None;
        }
        let grown = probe.grown.entry(place).or_default();
        *grown = grown.union(&more);
        Some(declared.union(&more))
    }

    /// Change the member of a service that the probe is about.
    pub(super) fn probe_members(&mut self, service: u32) {
        let decl = &self.world.services[service as usize];
        let names: Vec<String> = decl.fields.iter().map(|(n, _)| format!("{}.{n}", decl.name)).collect();
        for (i, name) in names.iter().enumerate() {
            let Some(more) = self.probed(name) else { continue };
            let (_, t) = &mut self.world.services[service as usize].fields[i];
            if let Ty::Fn(f) = t {
                *t = Ty::Fn(FnTy { eff: f.eff.union(&more), ..(**f).clone() }.into());
            }
        }
    }
}
