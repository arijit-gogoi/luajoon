//! HTML in code. The lexer has checked its structure; this checks the values in it.

use super::expr::unwrap_parens;
use super::{Checker, TypeDef};
use crate::ast::*;
use crate::diag::Diag;
use crate::html::Hole;
use crate::types::*;

impl Checker<'_> {
    fn html_type(&self) -> Ty {
        match self.modules.get("luajoon.html").and_then(|m| m.types.get("Html")) {
            Some(TypeDef::Record(id)) => Ty::Rec(*id, Vec::new()),
            _ => Ty::Bad,
        }
    }

    pub(super) fn is_html(&self, record: u32) -> bool {
        self.html_type() == Ty::Rec(record, Vec::new())
    }

    /// Whether this is `Secret` from `luajoon.config`.
    pub(super) fn is_secret(&self, record: u32) -> bool {
        let secret = self.modules.get("luajoon.config").and_then(|m| m.types.get("Secret"));
        matches!(secret, Some(TypeDef::Record(id)) if *id == record)
    }

    /// "date" or "time" for those of `luajoon.time`.
    pub(super) fn time_kind(&self, t: &Ty) -> Option<&'static str> {
        let Ty::Rec(record, _) = t else { return None };
        let types = &self.modules.get("luajoon.time")?.types;
        let is = |name: &str| matches!(types.get(name), Some(TypeDef::Record(id)) if id == record);
        [("Date", "date"), ("Time", "time")].into_iter().find(|(name, _)| is(name)).map(|(_, kind)| kind)
    }

    pub(super) fn html(&mut self, parts: &[Part]) -> Ty {
        for part in parts {
            match part {
                Part::Ready(_) => {}
                Part::Hole(kind, e) => self.hole(kind, e),
                Part::Browser(b) => self.browser(b),
            }
        }
        self.html_type()
    }

    fn hole(&mut self, kind: &Hole, e: &Expr) {
        if let Some(want) = self.signal_wanted(kind) {
            return self.expect(e, &want);
        }
        // `done and <b>done</b>` gives false or HTML, and false shows nothing. So
        // only what is there matters, except in the middle of an attribute.
        let l = self.logic(e, None);
        self.state = self.merge_states(l.on_true, l.on_false);
        let whole = matches!(kind, Hole::Text | Hole::Attribute(_) | Hole::Address(_) | Hole::Switch(_));
        let Some(mut t) = (if whole { l.truthy } else { l.full }) else {
            let d = Diag::new(e.span, "the two sides have types that can't be combined");
            return self.report(d);
        };
        t = self.apply(&t);
        let fits = match kind {
            Hole::Text => self.can_show(&t),
            Hole::Switch(_) => matches!(t, Ty::Bool),
            Hole::Number => t.is_number(),
            Hole::Json(name) => {
                self.signal_set(name, &t, e.span);
                return self.data_hole(e, &t);
            }
            Hole::Signals(_) => return self.signals_hole(e, &t),
            _ => t.plain() == Ty::Str || t.is_number() || self.time_kind(&t) == Some("date"),
        };
        if fits || matches!(t, Ty::Bad | Ty::Never | Ty::Nil) && (whole || t != Ty::Nil) {
            return;
        }
        let wanted = match kind {
            _ if matches!(t, Ty::Rec(id, _) if self.is_secret(id)) => "a page can't show a secret",
            Hole::Text => "text, a number, `Html` or a list of these can go here",
            Hole::Switch(_) => "this attribute is there or not, so it needs a boolean",
            Hole::Number => "only a number can go in a style",
            _ => "text or a number can go here",
        };
        let mut d = Diag::new(e.span, format!("{wanted}, found `{}`", self.world.show(&t)));
        if t.accepts_nil() && t != Ty::Unknown {
            d = d.note("this may be nil; check it first");
        } else if t == Ty::Bool && !matches!(unwrap_parens(e).kind, ExprKind::Binary("and" | "or", ..)) {
            d = d.note("to show something only then, write `condition and \"text\"`");
        }
        if self.time_kind(&t.non_nil()) == Some("time") {
            d = d.note("write `format(\"%e %B %Y, %H:%M\", zone)`, because the hour depends on the zone");
        }
        self.report(d);
    }

    pub(super) fn can_show(&self, t: &Ty) -> bool {
        match t {
            Ty::Str | Ty::Texts(_) | Ty::Num | Ty::Int | Ty::New(..) | Ty::EmptyTable => true,
            Ty::Read(t) => self.can_show(t),
            Ty::Array(t) => self.can_show(&self.apply(t)) || **t == Ty::Bad,
            Ty::Rec(id, _) => self.is_html(*id) || self.time_kind(t) == Some("date"),
            _ => false,
        }
    }
}
