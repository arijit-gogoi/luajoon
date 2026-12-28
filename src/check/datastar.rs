//! Signals of a page that come from records, and where `redirect` leads, for `src/datastar.rs`.

use super::{Checker, TypeDef, VarKind};
use crate::ast::*;
use crate::datastar::{ask, Attribute, By, Path, Read, Set, VALUE};
use crate::diag::{Diag, Span};
use crate::html::Hole;
use crate::lexer::unquote;
use crate::types::*;

const MODULE: &str = "luajoon.datastar";
const WEB: &str = "luajoon.web";

/// Whether to call fields what the program calls them, or what JSON does.
#[derive(Clone, Copy, PartialEq)]
enum Names {
    Own,
    Json,
}

impl Checker<'_> {
    /// `data-show={open}`: anything that JSON can hold.
    pub(super) fn data_hole(&mut self, e: &Expr, t: &Ty) {
        if !self.is_data(t, 0) {
            let msg = format!("this becomes a value in JavaScript, which can't be `{}`", self.world.show(t));
            self.error(e.span, msg);
        }
    }

    /// `data-signals={record}`.
    pub(super) fn signals_hole(&mut self, e: &Expr, t: &Ty) {
        match t.plain() {
            Ty::Rec(..) | Ty::Map(..) if self.is_data(t, 0) => self.signals_made(t, e.span),
            Ty::Bad | Ty::Never => {}
            _ => {
                let msg = format!("signals come from the fields of a record, found `{}`", self.world.show(t));
                self.report(Diag::new(e.span, msg).note("for a single one, write `data-signals:name={value}`"));
            }
        }
    }

    pub(super) fn is_data(&self, t: &Ty, depth: u32) -> bool {
        match t {
            Ty::Nil | Ty::Bool | Ty::Num | Ty::Int | Ty::Str | Ty::Texts(_) | Ty::New(..) => true,
            Ty::EmptyTable | Ty::Bad | Ty::Never => true,
            Ty::Opt(t) | Ty::Read(t) | Ty::Array(t) => self.is_data(&self.apply(t), depth),
            Ty::Map(k, v) => k.plain() == Ty::Str && self.is_data(&self.apply(v), depth),
            Ty::Rec(..) if self.time_kind(t).is_some() => true,
            Ty::Rec(..) | Ty::Union(_) => t.members().iter().all(|(id, _)| {
                // One inside itself has been looked at already.
                !self.is_html(*id)
                    && !self.is_secret(*id)
                    && (depth > 8
                        || self.fields_of(&Ty::Rec(*id, Vec::new())).iter().all(|(_, t)| self.is_data(t, depth + 1)))
            }),
            _ => false,
        }
    }

    /// The page gets signals with the fields of this type.
    pub(super) fn signals_made(&mut self, t: &Ty, at: Span) {
        let t = self.apply(t).plain();
        match &t {
            Ty::Rec(..) => {
                let mut out = Vec::new();
                self.paths(&t, Names::Own, false, &mut Vec::new(), &mut out);
                for (path, t) in out {
                    if let [name] = path.as_slice() {
                        self.notes.datastar.sets.push(self.set(name, &t, at));
                    }
                    self.notes.datastar.makes.push(path);
                }
            }
            Ty::EmptyTable | Ty::Bad | Ty::Never | Ty::Nil => {}
            _ => self.notes.datastar.open = true,
        }
    }

    /// The names of a record's fields, and of those inside them.
    fn paths(&self, t: &Ty, names: Names, needed: bool, at: &mut Path, out: &mut Vec<(Path, Ty)>) {
        let plain = t.plain();
        let Ty::Rec(id, _) = &plain else {
            return out.push((at.clone(), t.clone()));
        };
        let fields = self.fields_of(&plain);
        if fields.is_empty() || self.time_kind(t).is_some() || at.len() > 8 {
            return out.push((at.clone(), t.clone()));
        }
        let decl = &self.world.records[*id as usize];
        for (name, t) in &fields {
            if needed && t.accepts_nil() {
                continue;
            }
            let renamed = decl.renamed.iter().find(|(n, _)| n == name && names == Names::Json);
            at.push(renamed.map_or(name, |(_, outside)| outside).clone());
            self.paths(&self.apply(t), names, needed, at, out);
            at.pop();
        }
    }

    /// The type of `$count`, for `data-signals:count={3}`, if this module knows it.
    pub(super) fn signal_wanted(&self, kind: &Hole) -> Option<Ty> {
        let Hole::Json(attribute) = kind else { return None };
        Some(self.signals.get(&format!("${}", signal_named(attribute)?))?.ty.clone())
    }

    /// The same where another module declares it, which the whole program shows.
    pub(super) fn signal_set(&mut self, attribute: &str, t: &Ty, at: Span) {
        if let Some(name) = signal_named(attribute) {
            let set = self.set(&name, t, at);
            self.notes.datastar.sets.push(set);
        }
    }

    /// Which signals this value could go into.
    fn set(&self, name: &str, t: &Ty, at: Span) -> Set {
        let mut fits = vec![self.world.show(t)];
        match t {
            Ty::Texts(_) => fits.push("string".into()),
            Ty::Int => fits.push("number".into()),
            _ => {}
        }
        let unknown = matches!(t, Ty::Bad | Ty::Never | Ty::Unknown);
        Set { name: name.to_string(), fits: if unknown { Vec::new() } else { fits }, span: at }
    }

    /// Whether this is `signals` or `defaults` of a `Page`.
    pub(super) fn sets_signals(&self, f: &Expr, t: &Ty) -> bool {
        let ExprKind::Field(_, name) = &f.kind else { return false };
        let Some(TypeDef::Record(page)) = self.modules.get(MODULE).and_then(|m| m.types.get("Page")) else {
            return false;
        };
        matches!(name.s.as_str(), "signals" | "defaults")
            && self.world.records[*page as usize].field(&name.s) == Some(t)
    }

    /// Note a call such as `Vote.fromJson(signals(req))`.
    pub(super) fn signals_read(&mut self, f: &Expr, args: &[Expr], rets: &[Ty]) {
        let (ExprKind::Field(_, name), [Expr { kind: ExprKind::Call(source, _), .. }]) = (&f.kind, args) else {
            return;
        };
        let ExprKind::Name(source) = &source.kind else { return };
        let imported = self.find_var(source).is_some_and(|v| matches!(self.vars[v].kind, VarKind::Import))
            && self.places.get(source).is_some_and(|(module, _)| module == MODULE);
        let ([t @ Ty::Rec(id, _)], true) = (rets, imported && source == "signals" && name.s == "fromJson") else {
            return;
        };
        let mut found = Vec::new();
        self.paths(t, Names::Json, true, &mut Vec::new(), &mut found);
        for (path, t) in &found {
            if let ([name], Some(kind)) = (path.as_slice(), kind_of(t)) {
                self.notes.datastar.wants.push((name.clone(), kind, f.span));
            }
        }
        let fields = found.into_iter().map(|(path, _)| path).collect();
        let record = self.world.records[*id as usize].name.clone();
        self.notes.datastar.reads.push(Read { record, fields, span: f.span });
    }

    /// Note where `redirect("/notes")` leads.
    pub(super) fn redirected(&mut self, f: &Expr, args: &[Expr]) {
        let (ExprKind::Name(name), [address]) = (&f.kind, args) else { return };
        let ours = self.modules.get(WEB).and_then(|m| m.places.get("redirect"));
        let imported = self.find_var(name).is_some_and(|v| matches!(self.vars[v].kind, VarKind::Import))
            && self.places.get(name).is_some_and(|(module, at)| module == WEB && Some(at) == ours);
        if imported {
            self.leads(By::Redirect, Some("GET"), address);
        }
    }

    /// The same for `site:url("/notes", "ann")`, which can end up in a link, a form or a redirect.
    pub(super) fn urls(&mut self, base: &Ty, name: &Name, args: &[Expr]) {
        if let ("url", Some(path), true) = (name.s.as_str(), args.first(), self.is_site(base)) {
            self.leads(By::Url, None, path);
        }
    }

    fn leads(&mut self, by: By, method: Option<&str>, address: &Expr) {
        if self.muted > 0 {
            return;
        }
        let mut found = Vec::new();
        addresses(address, &mut found);
        self.notes.datastar.asks.extend(found.iter().filter_map(|(text, at)| ask(by, method, text, *at)));
    }
}

/// The signal that `data-signals:count` sets.
fn signal_named(attribute: &str) -> Option<String> {
    let read = Attribute::read(attribute, Span::default()).ok()?;
    match read.filter(|_| attribute.starts_with("data-signals:"))?.signal()?.as_slice() {
        [name] => Some(name.clone()),
        _ => None,
    }
}

/// What JSON makes of a value, if that is one thing.
pub(super) fn kind_of(t: &Ty) -> Option<&'static str> {
    match t.non_nil().plain() {
        Ty::Str => Some("text"),
        Ty::Int | Ty::Num => Some("a number"),
        Ty::Bool => Some("true or false"),
        _ => None,
    }
}

/// The addresses that an argument can be, with `VALUE` for what isn't known here. One that is
/// a value from its start on isn't an address that anyone could check.
fn addresses(e: &Expr, out: &mut Vec<(String, Span)>) {
    match &e.bare().kind {
        ExprKind::Binary("and", _, then) => addresses(then, out),
        ExprKind::Binary("or", first, second) => {
            addresses(first, out);
            addresses(second, out);
        }
        _ => {
            let mut text = String::new();
            written(e, &mut text);
            out.push((text, e.span));
        }
    }
}

/// What is known of a text, with `VALUE` for the rest.
pub(super) fn written(e: &Expr, out: &mut String) {
    match &e.bare().kind {
        ExprKind::Str(raw) => out.push_str(&unquote(raw).0),
        ExprKind::Text(parts) => {
            for part in parts {
                match part {
                    TextPart::Ready(raw) => out.push_str(&unquote(raw).0),
                    TextPart::Value(e) => written(e, out),
                }
            }
        }
        ExprKind::Binary("..", a, b) => {
            written(a, out);
            written(b, out);
        }
        _ => out.push(VALUE),
    }
}
