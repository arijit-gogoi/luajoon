//! Quick syntactic facts about a piece of code, gathered without types.
//! Names aren't resolved, so shadowed variables are counted together. Every use
//! stays correct when a fact is too broad.

use std::collections::HashSet;

use crate::ast::*;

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
    /// Names that a `match` gives to values.
    pub bound: HashSet<String>,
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
        match &f.body {
            FnBody::Block(b) => s.visit_block(b),
            FnBody::Expr(e) => s.visit_expr(e),
        }
        s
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
        match &f.body {
            FnBody::Block(b) => self.visit_block(b),
            FnBody::Expr(e) => self.visit_expr(e),
        }
        self.fn_depth -= 1;
    }

    fn visit_stat(&mut self, st: &Stat) {
        match &st.kind {
            StatKind::Local(_, values) => values.iter().for_each(|e| self.visit_expr(e)),
            StatKind::Assign(targets, values) => {
                for t in targets {
                    if let ExprKind::Name(n) = &t.kind {
                        self.assigned.insert(n.clone());
                        if self.fn_depth > 0 {
                            self.assigned_in_fn.insert(n.clone());
                        }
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
            StatKind::NumFor(_, bounds, b) => {
                bounds.iter().for_each(|e| self.visit_expr(e));
                self.visit_loop(b);
            }
            StatKind::GenFor(_, iter, b) => {
                self.visit_expr(iter);
                self.visit_loop(b);
            }
            StatKind::Fn(f) => self.visit_fn(f),
            StatKind::Provide(given, b) => {
                given.iter().for_each(|g| self.visit_expr(g.expr()));
                self.visit_block(b);
            }
            StatKind::Return(v) => {
                self.returns |= self.fn_depth == 0;
                v.iter().for_each(|e| self.visit_expr(e));
            }
            StatKind::Break => self.breaks |= self.fn_depth == 0 && self.loop_depth == 0,
        }
    }

    fn visit_expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Name(n) => {
                self.names.insert(n.clone());
            }
            ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Num(_) | ExprKind::Str(_) => {}
            ExprKind::Paren(a)
            | ExprKind::Field(a, _)
            | ExprKind::Unary(_, a)
            | ExprKind::Fail(a)
            | ExprKind::Cast(a, _) => {
                self.visit_expr(a);
            }
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
                self.visit_expr(a);
                self.visit_expr(b);
            }
            ExprKind::Call(f, args) | ExprKind::Method(f, _, args) => {
                self.visit_expr(f);
                args.iter().for_each(|a| self.visit_expr(a));
            }
            ExprKind::Table(items) | ExprKind::Construct(_, items) => {
                for item in items {
                    match item {
                        Item::Pos(e) | Item::Named(_, e) => self.visit_expr(e),
                        Item::Keyed(k, v) => {
                            self.visit_expr(k);
                            self.visit_expr(v);
                        }
                    }
                }
            }
            ExprKind::Match(subject, cases) => {
                self.visit_expr(subject);
                for c in cases {
                    self.bound.extend(c.binding.iter().map(|b| b.s.clone()));
                    match &c.body {
                        CaseBody::Expr(e) => self.visit_expr(e),
                        CaseBody::Block(b) => self.visit_block(b),
                    }
                }
            }
            ExprKind::Route(req, arms) => {
                self.visit_expr(req);
                arms.iter().for_each(|a| self.visit_expr(&a.body));
            }
            ExprKind::Html(parts) => {
                for part in parts {
                    if let Part::Hole(_, e) = part {
                        self.visit_expr(e);
                    }
                }
            }
            ExprKind::Catch(body, arms) => {
                self.visit_expr(body);
                arms.iter().for_each(|a| self.visit_expr(&a.body));
            }
            ExprKind::Fn(f) | ExprKind::Layer(_, f) => self.visit_fn(f),
            ExprKind::Layers(all) => all.iter().for_each(|e| self.visit_expr(e)),
        }
    }
}
