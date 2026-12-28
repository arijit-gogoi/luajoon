//! Quick syntactic facts about a piece of code, gathered without types.
//! Names aren't resolved, so shadowed variables are counted together. Every use
//! stays correct when a fact is too broad.

use std::collections::{BTreeMap, HashSet};

use crate::ast::*;
use crate::diag::Span;

#[derive(Default)]
pub struct Scan {
    /// Every variable name that is mentioned.
    pub names: HashSet<String>,
    /// Variables assigned to, at any depth.
    pub assigned: HashSet<String>,
    /// Variables assigned to inside a nested function.
    pub assigned_in_fn: HashSet<String>,
    /// A `return` belonging to this code, not to a nested function.
    pub returns: bool,
    /// A `break` that would leave this code.
    pub breaks: bool,
    /// A `continue` of the loop that this code is the body of.
    pub continues: bool,
    /// An operator that a record can define, which then is a call.
    pub operator: Option<Span>,
    /// Names that a `match` gives to values.
    pub bound: HashSet<String>,
    /// Names that this code gives to values and functions.
    pub declared: HashSet<String>,
    /// Calls, as `print`, `table.insert` or `:upper`, or empty for others.
    pub calls: BTreeMap<String, Span>,
    /// Variables and fields that a `for` loop goes over, as `users` or `.tags`.
    pub iterated: BTreeMap<String, Span>,
    /// Names of fields that are assigned to.
    pub fields_set: BTreeMap<String, Span>,
    /// An assignment such as `t[k] = v`.
    pub entry_set: Option<Span>,
    /// An `x as T`, which may run the functions that check fields.
    pub casts: bool,
    fn_depth: u32,
    loop_depth: u32,
}

impl Scan {
    pub fn block(b: &Block) -> Scan {
        let mut s = Scan::default();
        s.visit_block(b);
        s
    }

    pub fn stat(st: &Stat) -> Scan {
        let mut s = Scan::default();
        s.visit_stat(st);
        s
    }

    pub fn expr(e: &Expr) -> Scan {
        let mut s = Scan::default();
        s.visit_expr(e);
        s
    }

    pub fn function(f: &FnDef) -> Scan {
        let mut s = Scan::default();
        s.visit_body(f);
        s
    }

    /// With the condition of a loop.
    pub fn and(mut self, e: &Expr) -> Scan {
        self.visit_expr(e);
        self
    }

    /// With what a `for` loop goes over, which it may call each time.
    pub fn iterating(mut self, e: &Expr) -> Scan {
        self.visit_iterated(e);
        self.and(e)
    }

    fn declare(&mut self, name: &Name) {
        self.declared.insert(name.s.clone());
    }

    fn visit_block(&mut self, b: &Block) {
        for st in &b.stats {
            self.visit_stat(st);
        }
    }

    fn visit_loop(&mut self, b: &Block) {
        self.loop_depth += 1;
        self.visit_block(b);
        self.loop_depth -= 1;
    }

    fn visit_fn(&mut self, f: &FnDef) {
        self.fn_depth += 1;
        f.name.iter().chain(f.params.iter().chain(&f.rest).map(|p| &p.name)).for_each(|n| self.declare(n));
        self.visit_body(f);
        self.fn_depth -= 1;
    }

    fn visit_body(&mut self, f: &FnDef) {
        f.params.iter().filter_map(|p| p.default.as_ref()).for_each(|e| self.visit_expr(e));
        match &f.body {
            FnBody::Block(b) => self.visit_block(b),
            FnBody::Expr(e) => self.visit_expr(e),
        }
    }

    fn visit_stat(&mut self, st: &Stat) {
        match &st.kind {
            StatKind::Local(names, values) => {
                names.iter().for_each(|(n, _)| self.declare(n));
                values.iter().for_each(|e| self.visit_expr(e));
            }
            StatKind::Assign(targets, values) => {
                for t in targets {
                    if let ExprKind::Name(n) = &t.kind {
                        self.assigned.insert(n.clone());
                        if self.fn_depth > 0 {
                            self.assigned_in_fn.insert(n.clone());
                        }
                    }
                    match &t.kind {
                        ExprKind::Field(_, name) => drop(self.fields_set.insert(name.s.clone(), t.span)),
                        ExprKind::Index(..) => self.entry_set = Some(t.span),
                        _ => {}
                    }
                    self.visit_expr(t);
                }
                values.iter().for_each(|e| self.visit_expr(e));
            }
            StatKind::Expr(e) => self.visit_expr(e),
            StatKind::Do(b) => self.visit_block(b),
            StatKind::While(c, b) => {
                self.visit_expr(c);
                self.visit_loop(b);
            }
            StatKind::Repeat(b, c) => {
                self.visit_loop(b);
                self.visit_expr(c);
            }
            StatKind::If(arms, other) => {
                for (c, b) in arms {
                    self.visit_expr(c);
                    self.visit_block(b);
                }
                other.iter().for_each(|b| self.visit_block(b));
            }
            StatKind::NumFor(name, bounds, b) => {
                self.declare(name);
                bounds.iter().for_each(|e| self.visit_expr(e));
                self.visit_loop(b);
            }
            StatKind::GenFor(names, iter, b) => {
                names.iter().for_each(|n| self.declare(n));
                self.visit_iterated(iter);
                self.visit_expr(iter);
                self.visit_loop(b);
            }
            StatKind::Fn(f) => self.visit_fn(f),
            StatKind::Provide(given, b) => {
                if given.iter().any(|g| matches!(g, Given::Layer(_))) {
                    self.calls.insert(String::new(), st.span);
                }
                given.iter().for_each(|g| self.visit_expr(g.expr()));
                self.visit_block(b);
            }
            StatKind::Return(v) => {
                self.returns |= self.fn_depth == 0;
                v.iter().for_each(|e| self.visit_expr(e));
            }
            StatKind::Break => self.breaks |= self.fn_depth == 0 && self.loop_depth == 0,
            StatKind::Continue => self.continues |= self.fn_depth == 0 && self.loop_depth == 0,
        }
    }

    /// What a loop goes over may be a function, which it calls each time.
    fn visit_iterated(&mut self, e: &Expr) {
        let name = match &e.bare().kind {
            ExprKind::Name(n) => n.clone(),
            ExprKind::Field(_, n) => format!(".{}", n.s),
            _ if e.is_call() => return,
            _ => {
                self.calls.insert(String::new(), e.span);
                return;
            }
        };
        self.iterated.entry(name).or_insert(e.span);
    }

    fn visit_expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Unary("not", _) | ExprKind::Binary("and" | "or", ..) => {}
            ExprKind::Unary(..) | ExprKind::Binary(..) => self.operator = Some(e.span),
            _ => {}
        }
        match &e.kind {
            ExprKind::Name(n) => {
                self.names.insert(n.clone());
            }
            ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Num(_) | ExprKind::Str(_) => {}
            ExprKind::Paren(a)
            | ExprKind::Field(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Fail(a)
            | ExprKind::Try(a)
            | ExprKind::Spread(a) => {
                self.visit_expr(a);
            }
            ExprKind::Cast(a, _) => {
                self.casts = true;
                self.visit_expr(a);
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                self.visit_expr(a);
                self.visit_expr(b);
            }
            ExprKind::Call(f, args) | ExprKind::Method(f, _, args) => {
                let name = match (&e.kind, &f.kind) {
                    (ExprKind::Method(_, name, _), _) => format!(":{}", name.s),
                    (_, ExprKind::Name(n)) => n.clone(),
                    (_, ExprKind::Field(base, name)) => match &base.kind {
                        ExprKind::Name(n) => format!("{n}.{}", name.s),
                        _ => String::new(),
                    },
                    _ => String::new(),
                };
                self.calls.entry(name).or_insert(e.span);
                self.visit_expr(f);
                args.iter().for_each(|a| self.visit_expr(a));
            }
            ExprKind::Table(items) | ExprKind::Construct(_, items) => {
                for item in items {
                    match item {
                        Item::Copy(e) | Item::Pos(e) | Item::Named(_, e) => self.visit_expr(e),
                        Item::Keyed(k, v) => {
                            self.visit_expr(k);
                            self.visit_expr(v);
                        }
                    }
                }
            }
            ExprKind::Match(subject, cases) => {
                self.visit_expr(subject);
                // A variable that only gives its value isn't written at all.
                for c in cases.iter().filter(|c| !c.is_plain()) {
                    let more: &[Name] = if let Pattern::Ok(more) = &c.look.pattern { more } else { &[] };
                    for name in c.look.names().into_iter().chain(more) {
                        self.declare(name);
                        self.bound.insert(name.s.clone());
                    }
                    c.guard.iter().for_each(|e| self.visit_expr(e));
                    match &c.body {
                        CaseBody::Expr(e) => self.visit_expr(e),
                        CaseBody::Block(b) => self.visit_block(b),
                    }
                }
            }
            ExprKind::Route(req, arms) => {
                self.visit_expr(req);
                for a in arms {
                    a.names().for_each(|n| self.declare(n));
                    a.form.iter().for_each(|f| self.visit_expr(&f.read));
                    a.from.iter().for_each(|e| self.visit_expr(e));
                    self.visit_expr(&a.body);
                }
            }
            ExprKind::Html(parts) => {
                for part in parts {
                    match part {
                        Part::Ready(_) => {}
                        Part::Hole(_, e) => self.visit_expr(e),
                        Part::Browser(b) => b.exprs().for_each(|e| self.visit_expr(e)),
                    }
                }
            }
            ExprKind::Text(parts) => {
                for part in parts {
                    if let TextPart::Value(e) = part {
                        self.visit_expr(e);
                    }
                }
            }
            ExprKind::Expect(a, message) => {
                self.visit_expr(a);
                self.visit_expr(message);
            }
            ExprKind::Fn(f) | ExprKind::Layer(_, f) => self.visit_fn(f),
            ExprKind::Cookie(c) => c.start.iter().chain(&c.domain).for_each(|e| self.visit_expr(e)),
            ExprKind::Layers(all) => all.iter().for_each(|e| self.visit_expr(e)),
        }
    }
}
