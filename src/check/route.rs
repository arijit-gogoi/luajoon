//! `route req { GET "/notes/:id" => show(id), ... }`

use std::cmp::Ordering;

use super::attempt::Handling;
use super::{Checker, Origin, RouteFact, TypeDef, VarKind};
use crate::ast::*;
use crate::diag::Diag;
use crate::types::*;

fn rank(s: Option<&Segment>) -> u8 {
    match s {
        Some(Segment::Text(_)) => 0,
        Some(Segment::Integer(_)) => 1,
        Some(Segment::Number(_)) => 2,
        Some(Segment::Any(_)) => 3,
        Some(Segment::Rest(_)) => 4,
        None => 5,
    }
}

/// Whether one path is more specific than the other wherever both match.
/// `None` if no path matches both, and `Err` if neither is more specific.
fn compare(a: &[Segment], b: &[Segment]) -> Option<Result<Ordering, ()>> {
    let mut order = Ordering::Equal;
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i), b.get(i));
        let here = match (x, y) {
            (Some(Segment::Text(x)), Some(Segment::Text(y))) if x != y => return None,
            // A value is never empty.
            (Some(Segment::Text(t)), Some(Segment::Number(_))) | (Some(Segment::Number(_)), Some(Segment::Text(t)))
                if !is_number(t) =>
            {
                return None;
            }
            (Some(Segment::Text(t)), Some(Segment::Integer(_)))
            | (Some(Segment::Integer(_)), Some(Segment::Text(t)))
                if !is_integer(t) =>
            {
                return None;
            }
            (Some(Segment::Text(t)), Some(Segment::Any(_))) | (Some(Segment::Any(_)), Some(Segment::Text(t)))
                if t.is_empty() =>
            {
                return None;
            }
            (None, _) | (_, None) => return None,
            (Some(Segment::Rest(_)), _) | (_, Some(Segment::Rest(_))) => rank(x).cmp(&rank(y)),
            _ => rank(x).cmp(&rank(y)),
        };
        if here != Ordering::Equal {
            if order != Ordering::Equal && order != here {
                return Some(Err(()));
            }
            order = here;
        }
        if matches!(x, Some(Segment::Rest(_))) || matches!(y, Some(Segment::Rest(_))) {
            break;
        }
    }
    Some(Ok(order))
}

/// Whether `:id(integer)` takes this text; see route.lua.
pub fn is_integer(t: &str) -> bool {
    let digits = t.strip_prefix('-').unwrap_or(t);
    let small = |n: i64| n.unsigned_abs() <= MAX_INTEGER;
    !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()) && t.len() <= 17 && t.parse().is_ok_and(small)
}

/// Whether `:price(number)` takes this text.
fn is_number(t: &str) -> bool {
    let digits = t.strip_prefix('-').unwrap_or(t);
    let (whole, part) = digits.split_once('.').unwrap_or((digits, "0"));
    [whole, part].iter().all(|d| !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())) && t.len() <= 16
}

/// Whether this is a function such as `fn(sent: {[string]: string}): NewPost`.
fn reads_form(t: &Ty) -> bool {
    let Ty::Fn(f) = t else { return false };
    let text = |t: &Ty| *t == Ty::Str;
    f.rets.len() == 1 && matches!(f.params.as_slice(), [Ty::Map(k, v)] if text(k) && text(v))
}

impl Checker<'_> {
    pub(super) fn route(&mut self, e: &Expr, req: &Expr, arms: &[RouteArm], want: Option<&Ty>) -> Ty {
        let library = |name: &str| match self.modules.get("luajoon.server").and_then(|m| m.types.get(name)) {
            Some(TypeDef::Record(id)) => Ty::Rec(*id, Vec::new()),
            _ => Ty::Bad,
        };
        let (request, response) = (library("Request"), library("Response"));
        self.expect(req, &request);
        self.check_clashes(arms);

        // The most specific first, so that the first match is the right one.
        let mut order: Vec<usize> = (0..arms.len()).filter(|i| arms[*i].route.is_some()).collect();
        let ranks = |i: &usize| -> Vec<u8> {
            let segments = arms[*i].route.iter().flat_map(|r| &r.segments);
            segments.map(|s| rank(Some(s))).collect()
        };
        order.sort_by_key(ranks);
        let mut lines: Vec<String> = Vec::new();
        for i in order {
            let route = arms[i].route.as_ref().expect("filtered above");
            let mark = if arms[i].anywhere { "*" } else { "" };
            let line = format!("{}{mark} {} {}", i + 1, route.method, route.path);
            if arms[i].anywhere {
                self.notes.anywhere.insert(line.clone());
            }
            lines.push(line);
        }
        let rest = arms.iter().position(|a| a.route.is_none());
        lines.extend(rest.map(|i| format!("{} _ _", i + 1)));
        self.notes.routes.insert(e.id, lines.join("\n"));

        if self.muted == 0 {
            for a in arms {
                let route = a.route.as_ref();
                self.facts.routes.push(RouteFact {
                    form: a.form.as_ref().map(|f| f.read.span),
                    method: route.map(|r| r.method.clone()),
                    path: route.map_or(String::new(), |r| r.path.clone()),
                    at: route.map_or(a.body.span, |r| r.path_span),
                    body: a.body.span,
                });
            }
        }

        let before = self.state.clone();
        let mut after = before.unreached();
        let mut results = Vec::new();
        for (i, arm) in arms.iter().enumerate() {
            if arm.route.is_none() && i + 1 < arms.len() {
                self.error(arm.body.span, "`_` takes everything that is left, so it must come last");
            }
            self.state = before.clone();
            self.scopes.push(Default::default());
            for segment in arm.route.iter().flat_map(|r| &r.segments) {
                if let Some(name) = segment.name() {
                    let ty = match segment {
                        Segment::Integer(_) => Ty::Int,
                        Segment::Number(_) => Ty::Num,
                        _ => Ty::Str,
                    };
                    self.add_var(name, ty, VarKind::Local, None);
                }
            }
            if let Some(form) = &arm.form {
                let ty = self.route_form(form, arm.route.as_ref());
                self.add_var(&form.name, ty, VarKind::Local, None);
            }
            let rets = self.check_multi(&arm.body, want);
            self.scopes.pop();
            after = self.merge_states(after, self.state.clone());
            results.push((arm.body.span, rets));
        }
        self.state = after;
        if rest.is_none() {
            // Without `_`, the runtime answers with 404 or 405.
            self.state.reachable = true;
            results.push((e.span, vec![response]));
        }
        match self.join_results(results, want) {
            Some(t) => t,
            None => {
                self.error(e.span, "none of these routes gives anything");
                Ty::Bad
            }
        }
    }

    /// The record that a line gets its form as. That it can be wrong is an error like that of
    /// a call, which leaves the `route`.
    fn route_form(&mut self, form: &RouteForm, route: Option<&Route>) -> Ty {
        let ExprKind::Field(base, _) = &form.read.kind else { return Ty::Bad };
        let ExprKind::Name(name) = &base.kind else { return Ty::Bad };
        let known = match self.types.get(name) {
            Some(TypeDef::Record(id)) => {
                self.world.records[*id as usize].statics.iter().any(|(n, t)| n == "fromForm" && reads_form(t))
            }
            Some(_) => false,
            None => {
                self.resolve(&Type {
                    kind: TypeKind::Name(Name { s: name.clone(), span: base.span }, Vec::new()),
                    span: base.span,
                });
                return Ty::Bad;
            }
        };
        if !known {
            let d = Diag::new(base.span, format!("`{name}` can't be read from a form"));
            self.report(d.note(format!(
                "that takes `record {name} derives Form {{ ... }}`, with `import {{ Form }} from \"luajoon.web\"`"
            )));
            return Ty::Bad;
        }
        let Ty::Fn(read) = self.check(&form.read, None) else { return Ty::Bad };
        let mut eff = read.eff.clone();
        // The runtime refuses a body that isn't a form, whatever the function is.
        if route.is_some_and(|r| r.method == "QUERY") {
            if let Some(TypeDef::Error(id)) = self.modules.get("luajoon.web").and_then(|m| m.types.get("FormError")) {
                eff.errs.insert(*id);
            }
        }
        self.handled.insert(form.read.id, Handling::Pass);
        self.ran(form.read.id, &eff, Origin { form: true, ..Origin::new(form.read.span, None) });
        self.failures.remove(&form.read.id);
        read.rets.first().cloned().unwrap_or(Ty::Bad)
    }

    fn check_clashes(&mut self, arms: &[RouteArm]) {
        let routes: Vec<&Route> = arms.iter().filter_map(|a| a.route.as_ref()).collect();
        for (i, b) in routes.iter().enumerate() {
            for a in routes[..i].iter().filter(|a| a.method == b.method) {
                let msg = match compare(&a.segments, &b.segments) {
                    Some(Ok(Ordering::Equal)) => format!("`{}` matches the same as `{}`", b.path, a.path),
                    Some(Err(())) => format!("some paths match both `{}` and `{}`, equally well", a.path, b.path),
                    _ => continue,
                };
                let d = Diag::new(b.path_span, msg).note_at(a.path_span, "the other is here");
                self.report(d);
                break;
            }
        }
    }
}
