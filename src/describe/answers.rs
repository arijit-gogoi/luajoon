//! What each line of a `route` reads from its request and answers.
//!
//! This goes through the program as a request does, from `main` into each function that is
//! called, and collects what it finds on the way. An error is followed to the case of the
//! `match` that answers it, so a line has only the answers for errors that it can fail with.
//! It takes every branch, since it can't know which one a request would.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

use super::Part;
use crate::ast::*;
use crate::check::{Mark, TypeDef, What};
use crate::diag::{Diag, Span};
use crate::lexer::unquote;
use crate::types::*;

const SERVER: &str = "luajoon.server";
const FILES: &str = "luajoon.files";
const WEB: &str = "luajoon.web";
const DATASTAR: &str = "luajoon.datastar";

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    /// The type of the value, and whether it is written as `toJson` does it. `encode` of
    /// `luajoon.json` knows no types.
    Json(Ty, bool),
    /// Something else that a program may read, by its content type if that is known.
    Other(Option<String>),
    /// What only a browser wants, such as HTML and CSS.
    Page(String),
    Nothing,
    /// The description itself.
    Description,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Answer {
    /// `None` if the program works it out.
    pub status: Option<u32>,
    pub content: Content,
    /// Whether it leads to another address.
    pub leads: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Found {
    pub answers: Vec<Answer>,
    /// What is read from a body with JSON.
    pub bodies: Vec<Ty>,
    /// The same for a form, and for all that the query has.
    pub forms: Vec<Ty>,
    pub queries: Vec<Ty>,
    /// Whether the body is read in another way.
    pub raw_body: bool,
    /// Whether the body is what a page sends.
    pub sent_by_page: bool,
    /// Each parameter in the address, and whether it is read as a number.
    pub query: BTreeMap<String, bool>,
    pub headers: Vec<String>,
    pub cookies: Vec<String>,
    /// Whether the text `Bearer` is looked for.
    pub bearer: bool,
}

fn put<T: PartialEq + Clone>(to: &mut Vec<T>, from: &[T]) {
    for one in from {
        if !to.contains(one) {
            to.push(one.clone());
        }
    }
}

impl Found {
    fn add(&mut self, other: &Found) {
        put(&mut self.answers, &other.answers);
        put(&mut self.bodies, &other.bodies);
        put(&mut self.forms, &other.forms);
        put(&mut self.queries, &other.queries);
        put(&mut self.headers, &other.headers);
        put(&mut self.cookies, &other.cookies);
        for (name, number) in &other.query {
            *self.query.entry(name.clone()).or_default() |= number;
        }
        self.raw_body |= other.raw_body;
        self.sent_by_page |= other.sent_by_page;
        self.bearer |= other.bearer;
    }

    /// Whether this belongs to a page, and not to an API.
    pub fn is_page(&self, route: &Route) -> bool {
        let page = |a: &Answer| matches!(a.content, Content::Page(_) | Content::Description);
        // The form of a page can't send a QUERY.
        let form = !self.forms.is_empty() && route.method != "QUERY";
        self.sent_by_page || form || self.answers.iter().any(page)
    }

    fn has_json(&self) -> bool {
        self.answers.iter().any(|a| matches!(a.content, Content::Json(..)))
    }
}

/// A line of a `route`, and all that can happen to its requests.
#[derive(Clone)]
pub struct Line<'a> {
    pub part: usize,
    pub route: &'a Route,
    pub body: &'a Expr,
    pub found: Found,
    /// Whether the line itself answers with JSON, and not only the code around it.
    pub json: bool,
    errs: Set,
}

/// What running some code does.
#[derive(Clone, Default)]
struct Outcome<'a> {
    /// What isn't in a line of a `route`.
    found: Found,
    /// The errors that leave the code, other than those of the lines.
    errs: Set,
    lines: Vec<Line<'a>>,
}

impl<'a> Outcome<'a> {
    fn add(&mut self, other: Outcome<'a>) {
        self.found.add(&other.found);
        self.errs.extend(&other.errs);
        self.lines.extend(other.lines);
    }

    /// The same, where no error gets out.
    fn quiet(mut self) -> Outcome<'a> {
        self.errs.clear();
        self.lines.iter_mut().for_each(|l| l.errs.clear());
        self
    }

    fn all_errs(&self) -> Set {
        self.errs.iter().chain(self.lines.iter().flat_map(|l| &l.errs)).copied().collect()
    }

    fn only(&mut self, errs: &Set) {
        self.errs.retain(|e| errs.contains(e));
        self.lines.iter_mut().for_each(|l| l.errs.retain(|e| errs.contains(e)));
    }
}

/// A part of the request that a value is.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Request,
    Body,
    Query,
    Headers,
    Form,
    Signals,
}

/// What is known about a value before the program runs.
#[derive(Clone, Default)]
struct Known<'a> {
    /// The numbers it can be. Empty if they aren't known.
    numbers: Vec<u32>,
    text: Option<String>,
    ty: Option<Ty>,
    source: Option<Source>,
    /// For a function, what calling it does.
    run: Option<Rc<Outcome<'a>>>,
}

#[derive(Clone, Copy)]
enum Def<'a> {
    Fn(usize, &'a FnDef),
    /// The value of a variable at the top of a file.
    Value(usize, &'a Expr),
}

/// Where a name is defined, and what it is called there.
struct Callee {
    module: String,
    at: u32,
    name: String,
}

type Place = (usize, u32);

pub struct Walk<'a> {
    parts: &'a [Part<'a>],
    world: &'a World,
    marks: Vec<HashMap<u32, &'a Mark>>,
    defs: HashMap<Place, Def<'a>>,
    known: HashMap<Place, Vec<Known<'a>>>,
    types: Subst,
    /// Functions being looked at, so that one which calls itself comes to an end.
    open: Vec<Place>,
    done: HashMap<(Place, String), Outcome<'a>>,
    /// What the description can't say, by its place.
    pub doubts: Vec<(usize, Diag)>,
    /// `openapi({ title = "Links" })`: what the program says about its description.
    pub about: BTreeMap<String, String>,
}

/// Whether this is `name` of one of LuaJoon's modules.
fn is(c: &Option<Callee>, module: &str, name: &str) -> bool {
    c.as_ref().is_some_and(|c| c.module == module && c.name == name)
}

/// Match a parameter's type with that of an argument, to learn its type parameters.
fn learn(param: &Ty, arg: &Ty, out: &mut Subst) {
    match (param, arg) {
        (Ty::Var(id), t) => drop(out.types.insert(*id, t.clone())),
        (Ty::Opt(p), Ty::Opt(a)) | (Ty::Array(p), Ty::Array(a)) => learn(p, a, out),
        (Ty::Opt(p), a) => learn(p, a, out),
        (Ty::Read(p), a) => learn(p, &a.readable(), out),
        (Ty::Map(k, v), Ty::Map(a, b)) => {
            learn(k, a, out);
            learn(v, b, out);
        }
        (Ty::Rec(p, ps), Ty::Rec(a, args)) if p == a => ps.iter().zip(args).for_each(|(p, a)| learn(p, a, out)),
        _ => {}
    }
}

impl<'a> Walk<'a> {
    pub fn new(parts: &'a [Part<'a>], world: &'a World) -> Walk<'a> {
        let mut defs = HashMap::new();
        for (i, p) in parts.iter().enumerate() {
            for top in &p.ast.stats {
                match &top.stat.kind {
                    StatKind::Fn(def) => {
                        let name = def.name.as_ref().expect("a named function");
                        defs.insert((i, name.span.start), Def::Fn(i, def));
                    }
                    StatKind::Local(names, values) => {
                        for ((name, _), value) in names.iter().zip(values) {
                            defs.insert((i, name.span.start), Def::Value(i, value));
                        }
                    }
                    _ => {}
                }
            }
        }
        // The last mark at a place has the final type.
        let marks = parts.iter().map(|p| p.facts.marks.iter().map(|m| (m.span.start, m)).collect()).collect();
        Walk {
            parts,
            world,
            marks,
            defs,
            known: HashMap::new(),
            types: Subst::default(),
            open: Vec::new(),
            done: HashMap::new(),
            doubts: Vec::new(),
            about: BTreeMap::new(),
        }
    }

    /// Every line of every `route` that a request can get to, in the order of the program. The
    /// last part is the program's first file. Without a `main`, it starts at what that exports.
    pub fn lines(&mut self) -> Vec<Line<'a>> {
        let Some(last) = self.parts.len().checked_sub(1) else { return Vec::new() };
        let ast = self.parts[last].ast;
        let functions =
            || ast.stats.iter().filter_map(|t| if let StatKind::Fn(f) = &t.stat.kind { Some((t, f)) } else { None });
        let main = functions().find(|(_, f)| f.name.as_ref().is_some_and(|n| n.s == "main"));
        let starts: Vec<&FnDef> = match main {
            Some((_, f)) => vec![f],
            None => functions().filter(|(t, _)| t.exported).map(|(_, f)| &**f).collect(),
        };
        let mut out: Vec<Line> = Vec::new();
        for def in starts {
            let all = self.enter(last, def, Vec::new());
            for mut line in all.lines {
                line.found.add(&all.found);
                let same = |l: &&mut Line| l.part == line.part && l.route.path_span == line.route.path_span;
                match out.iter_mut().find(same) {
                    Some(old) => old.found.add(&line.found),
                    None => out.push(line),
                }
            }
        }
        out.sort_by_key(|l| (l.part, l.route.path_span.start));
        out
    }

    fn doubt(&mut self, m: usize, at: Span, msg: &str) {
        let d = Diag::new(at, msg);
        if !self.doubts.contains(&(m, d.clone())) {
            self.doubts.push((m, d));
        }
    }

    // Names and types -------------------------------------------------------------

    fn mark(&self, m: usize, at: Span) -> Option<&'a Mark> {
        self.marks[m].get(&at.start).copied()
    }

    /// The place that defines what is named here, if that is in the program.
    fn place(&self, m: usize, at: Span) -> Option<Place> {
        let (module, span) = self.mark(m, at)?.def.as_ref()?;
        Some((self.parts.iter().position(|p| p.name == module)?, span.start))
    }

    fn callee(&self, m: usize, f: &Expr) -> Option<Callee> {
        let at = match &f.bare().kind {
            ExprKind::Name(_) => f.bare().span,
            ExprKind::Field(_, name) => name.span,
            _ => return None,
        };
        self.callee_at(m, at)
    }

    fn callee_at(&self, m: usize, at: Span) -> Option<Callee> {
        let mark = self.mark(m, at)?;
        let (module, span) = mark.def.as_ref()?;
        Some(Callee { module: module.clone(), at: span.start, name: mark.name.clone() })
    }

    fn type_at(&self, m: usize, at: Span) -> Option<Ty> {
        match &self.mark(m, at)?.what {
            What::Function(t) | What::Variable(t) | What::Field(t) | What::Member(t) => Some(self.types.ty(t)),
            What::Type(_) => None,
        }
    }

    fn type_of(&self, m: usize, e: &Expr) -> Option<Ty> {
        let e = e.bare();
        let named = match &e.kind {
            ExprKind::Name(_) => self.type_at(m, e.span),
            ExprKind::Field(_, name) => self.type_at(m, name.span),
            ExprKind::Num(_) => Some(Ty::Num),
            ExprKind::Bool(_) => Some(Ty::Bool),
            ExprKind::Str(_) | ExprKind::Text(_) => Some(Ty::Str),
            _ => None,
        };
        // What it was checked as is more exact, for a variable that was compared with something.
        self.parts[m].facts.given.get(&e.id).map(|t| self.types.ty(t)).or(named)
    }

    fn is_request(&self, t: &Ty) -> bool {
        let Ty::Rec(id, _) = t else { return false };
        let decl = &self.world.records[*id as usize];
        decl.module == SERVER && decl.name == "Request"
    }

    /// The errors that a name of a type stands for.
    fn errors_named(&self, m: usize, name: &Name) -> Set {
        match self.mark(m, name.span).map(|k| &k.what) {
            Some(What::Type(TypeDef::Error(id))) => Set::from([*id]),
            Some(What::Type(TypeDef::Alias(_, Ty::Errs(all, _)))) => all.clone(),
            _ => Set::new(),
        }
    }

    /// `Note.fromJson`: what kind of member this is, and the function's type.
    fn member(&self, m: usize, f: &Expr) -> Option<(&'a str, Rc<FnTy>)> {
        let ExprKind::Field(_, name) = &f.bare().kind else { return None };
        let mark = self.mark(m, name.span)?;
        match &mark.what {
            What::Function(Ty::Fn(f)) | What::Field(Ty::Fn(f)) => Some((&mark.name, f.clone())),
            _ => None,
        }
    }

    /// Whether this is `Blog.admin`, which answers with pages for people.
    fn is_admin(&self, m: usize, f: &Expr) -> bool {
        let Some(("admin", f)) = self.member(m, f) else { return false };
        f.eff.svcs.iter().any(|id| self.world.services[*id as usize].schema.is_some())
    }

    fn known(&mut self, m: usize, e: &'a Expr) -> Known<'a> {
        let e = e.bare();
        let mut out = Known::default();
        match &e.kind {
            ExprKind::Num(n) => out.numbers.extend(n.parse::<u32>().ok()),
            ExprKind::Str(raw) => out.text = Some(unquote(raw).0),
            ExprKind::Cookie(c) => out.text = Some(c.name.s.clone()),
            ExprKind::Binary("and", _, b) => out = self.known(m, b),
            ExprKind::Binary("or", a, b) => {
                let (a, b) = (self.known(m, a), self.known(m, b));
                out.source = a.source.or(b.source);
                out.numbers = join_numbers([a.numbers, b.numbers]);
            }
            ExprKind::Match(_, cases) => {
                let bodies = cases.iter().filter_map(|c| if let CaseBody::Expr(e) = &c.body { Some(e) } else { None });
                let bodies: Vec<_> = bodies.filter(|e| !matches!(e.bare().kind, ExprKind::Fail(_))).collect();
                out.numbers = join_numbers(bodies.into_iter().map(|e| self.known(m, e).numbers));
            }
            ExprKind::Name(_) => {
                let place = self.place(m, e.span);
                match place.and_then(|p| self.known.get(&p)).map(Vec::as_slice) {
                    Some([one]) => out = one.clone(),
                    Some(all) => out.numbers = join_numbers(all.iter().map(|k| k.numbers.clone())),
                    None => {
                        if let Some(Def::Value(m, value)) = place.and_then(|p| self.defs.get(&p)).copied() {
                            if matches!(value.bare().kind, ExprKind::Num(_) | ExprKind::Str(_) | ExprKind::Cookie(_)) {
                                out = self.known(m, value);
                            }
                        }
                    }
                }
            }
            ExprKind::Field(base, name) => {
                if self.known(m, base).source == Some(Source::Request) {
                    out.source = match name.s.as_str() {
                        "body" => Some(Source::Body),
                        "query" => Some(Source::Query),
                        "headers" => Some(Source::Headers),
                        _ => None,
                    };
                }
            }
            ExprKind::Call(f, _) => {
                let c = self.callee(m, f);
                if is(&c, WEB, "form") {
                    out.source = Some(Source::Form);
                } else if is(&c, DATASTAR, "signals") {
                    out.source = Some(Source::Signals);
                }
            }
            _ => {}
        }
        let here = self.type_of(m, e);
        if out.source.is_none() && here.as_ref().is_some_and(|t| self.is_request(t)) {
            out.source = Some(Source::Request);
        }
        // An argument says more than a parameter that takes anything.
        out.ty = match (out.ty, here) {
            (Some(t), None | Some(Ty::Unknown | Ty::Var(_) | Ty::Errs(..))) => Some(t),
            (old, here) => here.or(old),
        };
        out
    }

    // Functions ---------------------------------------------------------------------

    /// What a function does with these arguments.
    fn enter(&mut self, m: usize, def: &'a FnDef, args: Vec<Known<'a>>) -> Outcome<'a> {
        let place = (m, def.name.as_ref().map_or(def.span, |n| n.span).start);
        if self.open.contains(&place) {
            return Outcome::default();
        }
        let plain = args.iter().all(|a| a.run.is_none());
        let shown = |k: &Known| {
            let ty = k.ty.as_ref().map(|t| self.world.show(t));
            format!("{:?} {:?} {ty:?} {:?}", k.numbers, k.text, k.source)
        };
        let key = (place, args.iter().map(shown).collect::<Vec<_>>().join(";"));
        if let (true, Some(done)) = (plain, self.done.get(&key)) {
            return done.clone();
        }
        self.open.push(place);
        let before = self.types.clone();
        for (i, p) in def.params.iter().enumerate() {
            let known = match (args.get(i), &p.default) {
                (Some(k), _) => k.clone(),
                (None, Some(e)) => self.known(m, e),
                (None, None) => Known::default(),
            };
            let declared = self.mark(m, p.name.span).map(|k| &k.what);
            if let (Some(What::Variable(t) | What::Function(t)), Some(arg)) = (declared, &known.ty) {
                learn(t, arg, &mut self.types);
            }
            self.known.insert((m, p.name.span.start), vec![known]);
        }
        let out = self.body(m, def);
        self.types = before;
        self.open.pop();
        if plain {
            self.done.insert(key, out.clone());
        }
        out
    }

    fn body(&mut self, m: usize, def: &'a FnDef) -> Outcome<'a> {
        match &def.body {
            FnBody::Expr(e) => self.expr(m, e),
            FnBody::Block(b) => self.block(m, b),
        }
    }

    /// What calling this value would do, if it is a function of the program.
    fn function(&mut self, m: usize, e: &'a Expr) -> Option<Outcome<'a>> {
        let e = e.bare();
        match &e.kind {
            ExprKind::Fn(def) => Some(self.body(m, def)),
            ExprKind::Name(_) | ExprKind::Field(..) => {
                let c = self.callee(m, e)?;
                let place = (self.parts.iter().position(|p| p.name == c.module)?, c.at);
                if let Some(run) = self.known.get(&place).and_then(|all| all.iter().find_map(|k| k.run.clone())) {
                    return Some((*run).clone());
                }
                match self.defs.get(&place).copied()? {
                    Def::Fn(m, def) => Some(self.enter(m, def, Vec::new())),
                    Def::Value(m, value) if matches!(value.bare().kind, ExprKind::Fn(_)) => self.function(m, value),
                    Def::Value(..) => None,
                }
            }
            _ => None,
        }
    }

    /// What happens before a call or another thing that can fail, and what it does itself.
    fn attempt(&mut self, m: usize, e: &'a Expr) -> (Outcome<'a>, Outcome<'a>) {
        let e = e.bare();
        match &e.kind {
            ExprKind::Call(f, args) => {
                let before = if let ExprKind::Name(_) = f.bare().kind { Outcome::default() } else { self.expr(m, f) };
                self.call(m, e, self.callee(m, f), Some(f), Vec::new(), args, before)
            }
            ExprKind::Method(base, name, args) => {
                let before = self.expr(m, base);
                let first = self.known(m, base);
                self.call(m, e, self.callee_at(m, name.span), None, vec![first], args, before)
            }
            ExprKind::Cast(inner, _) | ExprKind::Unary(_, inner) => (self.expr(m, inner), self.failing(m, e)),
            ExprKind::Binary(op, a, b) if !matches!(*op, "and" | "or") => {
                let mut before = self.expr(m, a);
                before.add(self.expr(m, b));
                (before, self.failing(m, e))
            }
            _ => (self.expr(m, e), Outcome::default()),
        }
    }

    /// The errors that the checker noted for something.
    fn failing(&self, m: usize, e: &Expr) -> Outcome<'a> {
        let errs = self.parts[m].facts.failures.get(&e.id).cloned().unwrap_or_default();
        Outcome { errs, ..Outcome::default() }
    }

    #[allow(clippy::too_many_arguments)]
    fn call(
        &mut self,
        m: usize,
        e: &'a Expr,
        callee: Option<Callee>,
        f: Option<&'a Expr>,
        mut values: Vec<Known<'a>>,
        args: &'a [Expr],
        mut before: Outcome<'a>,
    ) -> (Outcome<'a>, Outcome<'a>) {
        let failing = self.failing(m, e);
        let own: Vec<Known> = args.iter().map(|a| self.known(m, a)).collect();
        if let Some(found) = f.and_then(|f| self.reads(m, f, &own)) {
            before.found.add(&found);
            return (before, failing);
        }
        if f.is_some_and(|f| self.is_admin(m, f)) {
            let content = Content::Page("text/html".into());
            before.found.answers.push(Answer { status: Some(200), content, leads: false });
            return (before, failing);
        }
        let asks = own.iter().any(|k| matches!(k.source, Some(Source::Request | Source::Body)));
        let mut runs = Outcome::default();
        for (arg, mut known) in args.iter().zip(own) {
            // `read(req, Note.fromJson)`
            if let (true, Some((name, f))) = (asks, self.member(m, arg)) {
                if matches!(name, "fromJson" | "listFromJson") {
                    put(&mut before.found.bodies, &f.rets);
                }
            }
            match self.function(m, arg) {
                Some(run) => {
                    runs.add(run.clone());
                    known.run = Some(Rc::new(run));
                }
                None => before.add(self.expr(m, arg)),
            }
            values.push(known);
        }
        let place = callee.as_ref().and_then(|c| Some((self.parts.iter().position(|p| p.name == c.module)?, c.at)));
        let bound = place.and_then(|p| self.known.get(&p)).and_then(|all| all.iter().find_map(|k| k.run.clone()));
        let mut out = if let Some(run) = bound {
            (*run).clone()
        } else if let Some(Def::Fn(m, def)) = place.and_then(|p| self.defs.get(&p)).copied() {
            self.enter(m, def, values)
        } else {
            let answers = self.library(m, e, &callee, args, &values);
            before.found.add(&answers);
            // What isn't from a function that was passed is from the library's own.
            let passed = runs.all_errs();
            let mut out = runs;
            out.errs.extend(failing.errs.iter().filter(|e| !passed.contains(e)));
            out
        };
        out.only(&failing.errs);
        (before, out)
    }

    /// `Note.fromJson(req.body)` and the like. `None` for other calls.
    fn reads(&self, m: usize, f: &Expr, args: &[Known]) -> Option<Found> {
        let source = args.first()?.source;
        let mut out = Found::default();
        if is(&self.callee(m, f), "luajoon.json", "decode") && source == Some(Source::Body) {
            out.bodies.push(Ty::Unknown);
            return Some(out);
        }
        let (name, f) = self.member(m, f)?;
        let given = self.types.ty(f.rets.first()?);
        match (name, source?) {
            ("fromJson" | "listFromJson", Source::Body) => out.bodies.push(given),
            ("fromJson", Source::Signals) => out.sent_by_page = true,
            ("fromForm", Source::Form) => out.forms.push(given),
            ("fromForm", Source::Query) => out.queries.push(given),
            _ => return None,
        }
        Some(out)
    }

    /// What a function of LuaJoon's own answers or reads.
    fn library(&mut self, m: usize, e: &Expr, callee: &Option<Callee>, args: &'a [Expr], values: &[Known]) -> Found {
        let mut out = Found::default();
        let Some(c) = callee else { return out };
        let text = |i: usize| values.get(i).and_then(|k| k.text.clone());
        let statuses = |k: Option<&Known>| match k.map(|k| k.numbers.as_slice()) {
            None | Some([]) => vec![None],
            Some(all) => all.iter().copied().map(Some).collect(),
        };
        let mut answer = |status: Vec<Option<u32>>, content: Content| {
            for status in status {
                let leads = matches!(status, Some(300..=399));
                out.answers.push(Answer { status, content: content.clone(), leads });
            }
        };
        match (c.module.as_str(), c.name.as_str()) {
            (SERVER, "json") => {
                let t = values.get(1).and_then(|k| k.ty.clone()).unwrap_or(Ty::Unknown);
                if matches!(t, Ty::Unknown | Ty::Var(_)) {
                    let at = args.get(1).map_or(e.span, |a| a.span);
                    self.doubt(m, at, "the description can't say what this is, because its type is `unknown`");
                }
                answer(statuses(values.first()), Content::Json(t, true));
            }
            (SERVER, "text") => answer(statuses(values.first()), Content::Other(Some("text/plain".into()))),
            (SERVER, "html") => answer(statuses(values.first()), Content::Page("text/html".into())),
            (SERVER, "stylesheet") => answer(vec![Some(200)], Content::Page("text/css".into())),
            (SERVER, "stream") => {
                let kind = text(1);
                answer(statuses(values.first()), Content::Other(kind));
            }
            (SERVER, "openapi") => {
                if let Some(ExprKind::Table(items) | ExprKind::Construct(_, items)) = args.first().map(|a| &a.kind) {
                    for item in items {
                        let Item::Named(name, value) = item else { continue };
                        if let Some(text) = self.known(m, value).text {
                            self.about.insert(name.s.clone(), text);
                        }
                    }
                }
                answer(vec![Some(200)], Content::Description);
            }
            (FILES, "sendFile") => {
                answer(vec![Some(200)], Content::Other(None));
                answer(vec![Some(404)], Content::Other(Some("text/plain".into())));
            }
            (WEB, "redirect") => answer(vec![Some(303)], Content::Nothing),
            (WEB, "cookie") => out.cookies.extend(text(1)),
            // `theme:get(req)` of a `cookie theme: Theme`.
            (WEB, "get") => out.cookies.extend(text(0)),
            (DATASTAR, "live") => answer(vec![Some(200)], Content::Page("text/event-stream".into())),
            (DATASTAR, "script") => answer(vec![Some(200)], Content::Page("text/javascript".into())),
            (DATASTAR, "signals") => out.sent_by_page = true,
            _ => {}
        }
        out
    }

    // Expressions ---------------------------------------------------------------------

    /// What an expression does, with the errors that get out of it.
    fn expr(&mut self, m: usize, e: &'a Expr) -> Outcome<'a> {
        let mut out = Outcome::default();
        if self.parts[m].facts.responses.contains(&e.id) {
            if let ExprKind::Table(items) | ExprKind::Construct(_, items) = &e.kind {
                return self.response(m, items);
            }
        }
        match &e.kind {
            ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Num(_) => {}
            ExprKind::Str(raw) => out.found.bearer = unquote(raw).0.trim_start_matches('^').starts_with("Bearer"),
            ExprKind::Name(_) => {
                if let Some(run) = self.function(m, e) {
                    return run.quiet();
                }
                match self.place(m, e.span).and_then(|p| Some((p, *self.defs.get(&p)?))) {
                    Some((place, Def::Value(m, value))) if !self.open.contains(&place) => {
                        self.open.push(place);
                        out = self.expr(m, value).quiet();
                        self.open.pop();
                    }
                    _ => {}
                }
            }
            ExprKind::Paren(x) | ExprKind::Spread(x) => return self.expr(m, x),
            ExprKind::Field(base, name) => {
                match self.known(m, base).source {
                    Some(Source::Request) => {
                        out.found.raw_body = name.s == "body";
                        return out;
                    }
                    Some(source) => self.parameter(source, &name.s, &mut out.found),
                    None => {}
                }
                out.add(self.expr(m, base));
            }
            ExprKind::Index(base, index) => {
                let source = self.known(m, base).source;
                if let (Some(source), Some(name)) = (source, self.known(m, index).text) {
                    self.parameter(source, &name, &mut out.found);
                }
                out.add(self.expr(m, base));
                out.add(self.expr(m, index));
            }
            ExprKind::Call(..) | ExprKind::Method(..) | ExprKind::Cast(..) | ExprKind::Unary(..) => {
                let (before, call) = self.attempt(m, e);
                out = before;
                out.add(call.quiet());
                if let ExprKind::Call(f, args) = &e.kind {
                    if is(&self.callee(m, f), "_G", "tonumber") && args.len() == 1 {
                        out.found.query.values_mut().for_each(|number| *number = true);
                    }
                }
            }
            ExprKind::Binary(_, a, b) => {
                out = self.expr(m, a);
                out.add(self.expr(m, b));
            }
            ExprKind::Try(inner) => {
                let (before, call) = self.attempt(m, inner);
                out = before;
                out.add(call);
            }
            ExprKind::Expect(inner, why) => {
                let (before, call) = self.attempt(m, inner);
                out = before;
                out.add(call.quiet());
                out.add(self.expr(m, why));
            }
            ExprKind::Fail(value) => {
                out = self.expr(m, value);
                out.errs.extend(match self.known(m, value).ty {
                    Some(Ty::Errs(errs, _)) if matches!(value.bare().kind, ExprKind::Name(_)) => errs,
                    _ => self.failing(m, e).errs,
                });
            }
            ExprKind::Table(items) | ExprKind::Construct(_, items) => {
                for item in items {
                    if let Item::Keyed(key, _) = item {
                        out.add(self.expr(m, key));
                    }
                    out.add(self.expr(m, item.value()));
                }
            }
            ExprKind::Fn(def) | ExprKind::Layer(_, def) => return self.body(m, def).quiet(),
            // It runs before any request.
            ExprKind::Cookie(_) => {}
            ExprKind::Layers(all) => {
                for one in all {
                    out.add(self.expr(m, one));
                }
            }
            ExprKind::Html(parts) => {
                for part in parts {
                    match part {
                        crate::ast::Part::Ready(_) => {}
                        crate::ast::Part::Hole(_, value) => out.add(self.expr(m, value)),
                        crate::ast::Part::Browser(b) => b.exprs().for_each(|e| out.add(self.expr(m, e))),
                    }
                }
            }
            ExprKind::Text(parts) => {
                for part in parts {
                    match part {
                        TextPart::Ready(raw) => out.found.bearer |= unquote(raw).0.starts_with("Bearer"),
                        TextPart::Value(value) => out.add(self.expr(m, value)),
                    }
                }
            }
            ExprKind::Match(subject, cases) => return self.cases(m, subject, cases),
            ExprKind::Route(_, arms) => return self.route(m, arms),
        }
        out
    }

    fn parameter(&self, source: Source, name: &str, out: &mut Found) {
        match source {
            Source::Query => drop(out.query.entry(name.to_string()).or_default()),
            Source::Headers => put(&mut out.headers, &[name.to_string()]),
            _ => {}
        }
    }

    /// `Response { status = 204, headers = {}, body = "" }`
    fn response(&mut self, m: usize, items: &'a [Item]) -> Outcome<'a> {
        let mut out = Outcome::default();
        let mut answers = Vec::new();
        let (mut status, mut kind, mut leads) = (None, None, false);
        let mut content = None;
        for item in items {
            match item {
                Item::Copy(base) => {
                    let (before, call) = self.attempt(m, base);
                    out.add(before);
                    out.add(call);
                    answers = std::mem::take(&mut out.found.answers);
                    continue;
                }
                Item::Named(name, value) => match name.s.as_str() {
                    "status" => status = Some(self.known(m, value).numbers),
                    "headers" => {
                        if let ExprKind::Table(all) = &value.bare().kind {
                            for header in all {
                                let name = match header {
                                    Item::Named(name, _) => Some(name.s.clone()),
                                    Item::Keyed(key, _) => self.known(m, key).text,
                                    _ => None,
                                };
                                match name.map(|n| n.to_ascii_lowercase()).as_deref() {
                                    Some("content-type") => kind = self.known(m, header.value()).text,
                                    Some("location") => leads = true,
                                    _ => {}
                                }
                            }
                        }
                    }
                    "body" => {
                        content = Some(self.written(m, value));
                    }
                    "stream" => content = Some(Content::Other(None)),
                    _ => {}
                },
                _ => {}
            }
            out.add(self.expr(m, item.value()));
        }
        if answers.is_empty() {
            answers.push(Answer { status: None, content: Content::Nothing, leads: false });
        }
        if let Some(content) = content {
            let kind = kind.map(|k| k.split(';').next().unwrap_or_default().trim().to_string());
            let content = match (content, kind.as_deref()) {
                (Content::Other(_), Some(k @ ("text/html" | "text/css" | "text/javascript"))) => {
                    Content::Page(k.into())
                }
                (Content::Other(_), Some("application/json")) => Content::Json(Ty::Unknown, false),
                (Content::Other(_), _) => Content::Other(kind),
                (content, _) => content,
            };
            answers.iter_mut().for_each(|a| a.content = content.clone());
        }
        for mut a in answers {
            a.leads |= leads;
            match &status {
                None => put(&mut out.found.answers, &[a]),
                Some(all) if all.is_empty() => put(&mut out.found.answers, &[Answer { status: None, ..a }]),
                Some(all) => {
                    let each: Vec<_> = all.iter().map(|s| Answer { status: Some(*s), ..a.clone() }).collect();
                    put(&mut out.found.answers, &each);
                }
            }
        }
        out
    }

    /// What the body of a response is made with.
    fn written(&mut self, m: usize, body: &'a Expr) -> Content {
        if let ExprKind::Call(f, args) = &body.bare().kind {
            if is(&self.callee(m, f), "luajoon.json", "encode") {
                let t = args.first().and_then(|a| self.known(m, a).ty);
                return Content::Json(t.unwrap_or(Ty::Unknown), false);
            }
            if let Some(("toJson", f)) = self.member(m, f) {
                return Content::Json(f.params.first().map_or(Ty::Unknown, |t| self.types.ty(t)), true);
            }
        }
        match self.known(m, body).text {
            Some(text) if text.is_empty() => Content::Nothing,
            _ => Content::Other(None),
        }
    }

    /// The lines of a `route`.
    fn route(&mut self, m: usize, arms: &'a [RouteArm]) -> Outcome<'a> {
        let mut out = Outcome::default();
        for arm in arms {
            let mut all = arm.form.as_ref().map_or(Outcome::default(), |f| self.form(m, arm.route.as_ref(), f));
            all.add(self.expr(m, &arm.body));
            // Another `route` in a line knows better.
            if let (Some(route), true) = (&arm.route, all.lines.is_empty()) {
                let json = all.found.has_json();
                out.lines.push(Line { part: m, route, body: &arm.body, found: all.found, json, errs: all.errs });
                continue;
            }
            for line in &mut all.lines {
                line.found.add(&all.found);
                line.errs.extend(&all.errs);
            }
            out.lines.extend(all.lines);
        }
        out
    }

    /// What a line does to read the form that it takes.
    fn form(&mut self, m: usize, route: Option<&Route>, form: &'a RouteForm) -> Outcome<'a> {
        let mut out = self.failing(m, &form.read);
        let given = self.member(m, &form.read).and_then(|(_, f)| f.rets.first().map(|t| self.types.ty(t)));
        let get = route.is_some_and(|r| r.method == "GET");
        if get { &mut out.found.queries } else { &mut out.found.forms }.extend(given);
        out
    }

    /// Whether a case is for this error.
    fn takes(&self, m: usize, case: &Case, err: u32) -> bool {
        match &case.look.pattern {
            Pattern::Rest => true,
            Pattern::Names(all) => all.iter().any(|n| self.errors_named(m, n).contains(&err)),
            _ => false,
        }
    }

    fn case(&mut self, m: usize, case: &'a Case, err: Option<u32>) -> Outcome<'a> {
        if let Some(b) = &case.look.binding {
            let ty = err.map(|err| Ty::Errs(Set::from([err]), Set::new()));
            self.known.insert((m, b.span.start), vec![Known { ty, ..Known::default() }]);
        }
        let mut out = case.guard.as_ref().map_or(Outcome::default(), |g| self.expr(m, g));
        out.add(match &case.body {
            CaseBody::Expr(e) => self.expr(m, e),
            CaseBody::Block(b) => self.block(m, b),
        });
        out
    }

    /// What is done about one error.
    fn answer_to(&mut self, m: usize, cases: &'a [Case], err: u32) -> Outcome<'a> {
        let mut out = Outcome::default();
        for case in cases {
            if self.takes(m, case, err) {
                out.add(self.case(m, case, Some(err)));
                if case.takes_all() {
                    break;
                }
            }
        }
        out
    }

    fn cases(&mut self, m: usize, subject: &'a Expr, cases: &'a [Case]) -> Outcome<'a> {
        let (mut out, done) = self.attempt(m, subject);
        let fails = cases.iter().any(|c| matches!(c.look.pattern, Pattern::Ok(_))) || !done.all_errs().is_empty();
        if !fails {
            out.add(done);
            // `match e { NotFound => ..., Taken => ... }`, where the caller had one of them.
            match self.known(m, subject).ty {
                Some(Ty::Errs(errs, _)) => {
                    for err in errs {
                        out.add(self.answer_to(m, cases, err));
                    }
                }
                _ => {
                    for case in cases {
                        out.add(self.case(m, case, None));
                    }
                }
            }
            return out;
        }
        let answers: BTreeMap<u32, Outcome> =
            done.all_errs().into_iter().map(|err| (err, self.answer_to(m, cases, err))).collect();
        out.found.add(&done.found);
        for err in &done.errs {
            out.add(answers[err].clone());
        }
        for mut line in done.lines {
            for err in std::mem::take(&mut line.errs) {
                line.found.add(&answers[&err].found);
                line.errs.extend(&answers[&err].errs);
            }
            out.lines.push(line);
        }
        for case in cases.iter().filter(|c| matches!(c.look.pattern, Pattern::Ok(_))) {
            out.add(self.case(m, case, None));
        }
        out
    }

    // Statements ------------------------------------------------------------------------

    fn block(&mut self, m: usize, b: &'a Block) -> Outcome<'a> {
        let mut out = Outcome::default();
        for s in &b.stats {
            out.add(self.stat(m, s));
        }
        out
    }

    fn stat(&mut self, m: usize, s: &'a Stat) -> Outcome<'a> {
        let mut out = Outcome::default();
        match &s.kind {
            StatKind::Local(names, values) => {
                for value in values.iter().skip(names.len()) {
                    out.add(self.expr(m, value));
                }
                for (i, (name, _)) in names.iter().enumerate() {
                    let known = match values.get(i) {
                        Some(value) => self.set(m, value, &mut out),
                        None => Known::default(),
                    };
                    self.known.insert((m, name.span.start), vec![known]);
                }
            }
            StatKind::Assign(targets, values) => {
                for (i, value) in values.iter().enumerate() {
                    let known = self.set(m, value, &mut out);
                    let target = targets.get(i).filter(|t| matches!(t.kind, ExprKind::Name(_)));
                    if let Some(place) = target.and_then(|t| self.place(m, t.span)) {
                        self.known.entry(place).or_default().push(known);
                    }
                }
                for target in targets.iter().filter(|t| !matches!(t.kind, ExprKind::Name(_))) {
                    out.add(self.expr(m, target));
                }
            }
            StatKind::Expr(e) => return self.expr(m, e),
            StatKind::Do(b) => return self.block(m, b),
            StatKind::While(e, b) | StatKind::GenFor(_, e, b) => {
                out = self.expr(m, e);
                out.add(self.block(m, b));
            }
            StatKind::Repeat(b, e) => {
                out = self.block(m, b);
                out.add(self.expr(m, e));
            }
            StatKind::If(all, rest) => {
                for (condition, b) in all {
                    out.add(self.expr(m, condition));
                    out.add(self.block(m, b));
                }
                out.add(rest.as_ref().map_or(Outcome::default(), |b| self.block(m, b)));
            }
            StatKind::NumFor(_, all, b) => {
                for e in all {
                    out.add(self.expr(m, e));
                }
                out.add(self.block(m, b));
            }
            StatKind::Fn(def) => {
                if let Some(name) = &def.name {
                    self.defs.insert((m, name.span.start), Def::Fn(m, def));
                }
            }
            StatKind::Provide(all, b) => {
                for given in all {
                    out.add(self.expr(m, given.expr()));
                }
                out.add(self.block(m, b));
            }
            StatKind::Return(all) => {
                for e in all {
                    out.add(self.expr(m, e));
                }
            }
            StatKind::Break | StatKind::Continue => {}
        }
        out
    }

    /// What a variable gets. A function does nothing until it is called.
    fn set(&mut self, m: usize, value: &'a Expr, out: &mut Outcome<'a>) -> Known<'a> {
        let mut known = self.known(m, value);
        // `local body = req.body` reads nothing yet.
        if known.source.is_some() && matches!(value.bare().kind, ExprKind::Field(..) | ExprKind::Name(_)) {
            return known;
        }
        match self.function(m, value) {
            Some(run) => known.run = Some(Rc::new(run)),
            None => out.add(self.expr(m, value)),
        }
        known
    }
}

/// All of these numbers, or none if one of the lists isn't known.
fn join_numbers(all: impl IntoIterator<Item = Vec<u32>>) -> Vec<u32> {
    let mut out = Vec::new();
    for one in all {
        if one.is_empty() {
            return Vec::new();
        }
        put(&mut out, &one);
    }
    out
}
