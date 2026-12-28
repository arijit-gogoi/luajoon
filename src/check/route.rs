//! `route req { GET "/notes/:id" => show(id), ... }`

use std::cmp::Ordering;
use std::collections::HashMap;
use std::rc::Rc;

use super::attempt::Handling;
use super::{Checker, Origin, RouteFact, TypeDef, VarKind};
use crate::ast::*;
use crate::diag::Diag;
use crate::lexer::unquote;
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

/// The paths that take some of what line `i` fits away from it, unless they can be loaded early too.
/// Links to those must be left out of what a page says about line `i`.
pub fn besides(arms: &[RouteArm], i: usize) -> Vec<&str> {
    let Some(own) = &arms[i].route else { return Vec::new() };
    let others = arms.iter().filter(|a| a.prefetch.is_none()).filter_map(|a| a.route.as_ref());
    let nearer = |r: &&Route| r.method == own.method && compare(&r.segments, &own.segments) == Some(Ok(Ordering::Less));
    others.filter(nearer).map(|r| r.path.as_str()).collect()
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

/// Why this can't be a website after `from`. It has to be just as browsers write it in `Origin`.
/// See `isSite` in route.lua.
fn site_problem(site: &str) -> Option<String> {
    if site.contains('*') {
        return Some("each website has to be named, so `*` can't stand here".into());
    }
    let (scheme, rest) = site.split_once("://").unwrap_or(("", site));
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let place = rest[..end].to_ascii_lowercase();
    let (host, port) = place.split_once(':').map_or((place.as_str(), None), |(h, p)| (h, Some(p)));
    let local = host == "localhost" || host == "127.0.0.1";
    let good = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let named = local || host.contains('.') && host.split('.').all(|part| !part.is_empty() && part.chars().all(good));
    let counted = port.is_none_or(|p| !p.starts_with('0') && p.parse::<u16>().is_ok());
    if !host.is_ascii() {
        return Some("browsers send such a name in another form, which starts with `xn--`, so write that".into());
    }
    if !named || !counted {
        return Some(format!("`{site}` isn't the address of a website, such as `https://pay.example.com`"));
    }
    let scheme = if local && scheme == "http" { "http" } else { "https" };
    // Browsers leave out the usual port.
    let port = port.filter(|p| *p != if scheme == "http" { "80" } else { "443" });
    let right = format!("{scheme}://{host}{}", port.map_or(String::new(), |p| format!(":{p}")));
    (site != right).then(|| format!("browsers name only the website, as `{right}`, so write that"))
}

/// The variables that a statement defines, with their values.
fn written(top: &TopStat) -> impl Iterator<Item = (&String, &Expr)> {
    let (names, values) = match &top.stat.kind {
        StatKind::Local(names, values) => (names.as_slice(), values.as_slice()),
        _ => (&[][..], &[][..]),
    };
    names.iter().map(|(n, _)| &n.s).zip(values)
}

/// A text, or those in a list, where they are written out.
fn texts(value: &Expr) -> impl Iterator<Item = &Expr> {
    let items = if let ExprKind::Table(items) = &value.kind { items.as_slice() } else { &[] };
    let items = items.iter().filter_map(|i| if let Item::Pos(one) = i { Some(one) } else { None });
    std::iter::once(value).chain(items).filter(|e| matches!(e.kind, ExprKind::Str(_)))
}

pub(super) fn exported_texts(stats: &[TopStat]) -> HashMap<String, Vec<String>> {
    let text = |e: &Expr| if let ExprKind::Str(raw) = &e.kind { unquote(raw).0 } else { String::new() };
    let exported = stats.iter().filter(|t| t.exported).flat_map(written);
    exported.map(|(name, value)| (name.clone(), texts(value).map(text).collect())).collect()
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
            lines.push(format!("{} {} {}", i + 1, route.method, route.path));
        }
        let rest = arms.iter().position(|a| a.route.is_none());
        lines.extend(rest.map(|i| format!("{} _ _", i + 1)));
        self.notes.routes.insert(e.id, lines.join("\n"));

        if self.muted == 0 {
            for a in arms {
                let route = a.route.as_ref();
                self.facts.routes.push(RouteFact {
                    form: a.form.as_ref().map(|f| f.read.span),
                    prefetch: a.prefetch,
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
            arm.from.iter().for_each(|sites| self.sites(sites));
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

    /// `from "https://pay.example.com"`, `from { "https://...", bank }`, `from paySites`, or `from site` for the subdomains of a `Site`.
    fn sites(&mut self, sites: &Expr) {
        let list = Ty::Read(Rc::new(Ty::Array(Rc::new(Ty::Str))));
        match &sites.kind {
            ExprKind::Table(items) => {
                // A list of texts and sites has no type of its own.
                let mut mixed = false;
                for item in items {
                    if let Item::Pos(one) = item {
                        if matches!(one.kind, ExprKind::Name(_)) {
                            self.muted += 1;
                            let got = self.check(one, None);
                            self.muted -= 1;
                            mixed |= self.is_site(&got);
                        }
                    }
                }
                if mixed {
                    for item in items {
                        let Item::Pos(one) = item else { continue };
                        let got = self.check(one, None);
                        if !self.is_site(&got) {
                            self.fit(one, &got, &Ty::Str);
                        }
                    }
                } else {
                    self.expect(sites, &list);
                }
                if items.is_empty() {
                    self.error(sites.span, "this names no website; leave out `from` to refuse them all");
                }
                for item in items {
                    match item {
                        Item::Pos(one) if matches!(one.kind, ExprKind::Str(_)) => self.site(one),
                        Item::Pos(one) if matches!(one.kind, ExprKind::Name(_)) => self.site_name(one),
                        Item::Pos(one) | Item::Copy(one) | Item::Named(_, one) | Item::Keyed(_, one) => {
                            self.error(one.span, "a list after `from` has only addresses such as `\"https://pay.example.com\"`, or names of them");
                        }
                    }
                }
            }
            ExprKind::Str(_) => {
                self.expect(sites, &Ty::Str);
                self.site(sites);
            }
            ExprKind::Name(_) => {
                let got = self.check(sites, None);
                if !self.is_site(&got) && self.sub(&got, &Ty::Str).is_err() {
                    self.fit(sites, &got, &list);
                }
                self.site_name(sites);
            }
            _ => self.error(
                sites.span,
                "after `from` comes a website such as `\"https://pay.example.com\"`, a list of them, or the name of one",
            ),
        }
    }

    /// `serve` has to know the websites before there is a request, so only a name of the module will do.
    fn site_name(&mut self, e: &Expr) {
        let ExprKind::Name(name) = &e.kind else { return };
        let Some(id) = self.find_var(name) else { return };
        if self.scopes[0].get(name) != Some(&id) {
            let msg = format!("`{name}` belongs to a function, but `from` is read when the program starts");
            self.report(Diag::new(e.span, msg).note("define it at the top level of a module"));
            return;
        }
        self.site_names.entry(name.clone()).or_insert(e.span);
    }

    /// Look at what the names after `from` stand for, as far as it is written out.
    pub(super) fn check_named_sites(&mut self, ast: &Module) {
        for (name, value) in ast.stats.iter().flat_map(written) {
            if self.site_names.contains_key(name) {
                texts(value).for_each(|one| self.site(one));
            }
        }
        for import in &ast.imports {
            let Some(info) = self.modules.get(&import.from) else { continue };
            let mut problems = Vec::new();
            for name in &import.names {
                let (Some(at), Some(all)) = (self.site_names.get(&name.s), info.texts.get(&name.s)) else { continue };
                problems.extend(all.iter().filter_map(|t| site_problem(t)).map(|p| (*at, p)));
            }
            for (at, problem) in problems {
                self.report(Diag::new(at, problem).note(format!("it is written in the module `{}`", import.from)));
            }
        }
    }

    /// An address that is written out. route.lua looks at the others when the program starts.
    fn site(&mut self, e: &Expr) {
        let ExprKind::Str(raw) = &e.kind else { return };
        if let Some(problem) = site_problem(&unquote(raw).0) {
            self.error(e.span, problem);
        }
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
