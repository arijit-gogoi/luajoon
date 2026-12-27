//! Chains such as `posts:iter():filter(f):map(g):toList()`, written as one loop.
//!
//! LuaJIT is fast on plain loops, but can't compile code that makes functions, and a chain
//! makes one for each callback and each step. So where the whole chain is in one place, its
//! steps become the body of one loop, with short functions written out where they are called:
//!
//! ```lua
//! local out, n = {}, 0
//! for _, p in ipairs(list) do if p.published then n = n + 1 out[n] = p.title end end
//! ```
//!
//! This must not change what the program does. An iterator takes one item through all steps
//! anyway. A list finishes one step before the next, so several steps on a list are only
//! joined if their callbacks are harmless: nobody can tell when those ran.
//!
//! A callback that can't be written out, such as a function's name, goes in a variable before
//! the loop. That is also what happens to one whose parameter would hide a variable that a
//! later step uses, and to one that would end up below its own line in the source.

use super::{Emitter, Use};
use crate::ast::*;
use crate::scan::Scan;

/// Steps that give another iterator or list.
const LAZY: &[&str] = &["map", "filter", "flatMap", "take", "drop"];
/// Steps that end a chain.
const LAST: &[&str] = &["find", "any", "all", "fold"];

/// Lua's functions that change nothing and always return.
const HARMLESS_MATH: &[&str] =
    &["abs", "ceil", "cos", "exp", "floor", "fmod", "log", "max", "min", "sin", "sqrt", "tan"];
const HARMLESS_TEXT: &[&str] = &["byte", "find", "len", "lower", "match", "reverse", "sub", "upper"];

struct Step<'e> {
    name: &'e str,
    args: &'e [Expr],
    /// The callback, if it is written out in the loop.
    inline: Option<(&'e FnDef, &'e Expr)>,
    /// The variable for a callback that isn't, or for the count of `take` and `drop`.
    held: String,
}

pub(super) struct Chain<'e> {
    source: &'e Expr,
    iterator: bool,
    /// The source is a list, which may be behind an `iter()`.
    over_list: bool,
    steps: Vec<Step<'e>>,
}

/// What becomes of the values.
pub(super) enum End<'e> {
    Use(Use<'e>),
    Loop(&'e Name, &'e Block),
}

/// The value that goes from one step to the next.
enum Value<'e> {
    /// In this variable.
    Name(String),
    /// Lua that can be worked out later, or never.
    Text(String),
    /// A call that must happen once.
    Call(String),
    Expr(&'e Expr),
}

/// The callback, if the step has one.
fn callback<'e>(name: &str, args: &'e [Expr]) -> Option<&'e Expr> {
    match name {
        "take" | "drop" | "toList" => None,
        _ => args.last(),
    }
}

/// A short function that a loop can contain.
fn short<'e>(name: &str, e: &'e Expr) -> Option<(&'e FnDef, &'e Expr)> {
    let ExprKind::Fn(def) = &e.bare().kind else { return None };
    let FnBody::Expr(body) = &def.body else { return None };
    let takes = if name == "fold" { 2 } else { 1 };
    let plain = def.rest.is_none() && def.params.len() <= takes && def.params.iter().all(|p| p.default.is_none());
    plain.then_some((&**def, body))
}

impl<'e> Step<'e> {
    fn new(name: &'e str, args: &'e [Expr]) -> Step<'e> {
        let inline = callback(name, args).and_then(|f| short(name, f));
        Step { name, args, inline, held: String::new() }
    }

    fn params(&self) -> impl Iterator<Item = &'e str> {
        self.inline.into_iter().flat_map(|(def, _)| def.params.iter().map(|p| p.name.s.as_str()))
    }

    /// What is worked out before the loop, unless it is as simple as a name.
    fn held_lines(&self) -> impl Iterator<Item = u32> + use<'_, 'e> {
        let inline = self.inline.is_some();
        let last = self.args.len().saturating_sub(1);
        let kept = self.args.iter().enumerate().filter(move |(i, _)| !(inline && *i == last));
        kept.filter(|(_, e)| !is_simple(e)).map(|(_, e)| e.span.line)
    }
}

/// Whether nothing can go wrong in it, so that it may be on any line.
fn is_simple(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Num(_) | ExprKind::Name(_) => true,
        ExprKind::Str(raw) => !raw.contains('\n'),
        ExprKind::Table(items) => items.is_empty(),
        _ => false,
    }
}

impl<'e> Chain<'e> {
    /// Decide which callbacks can stay in the loop. `body` is that of a `for` loop.
    fn settle(&mut self, body: Option<(&Name, &Block)>) {
        let names: Vec<_> = self.steps.iter().map(|s| s.inline.map(|(_, b)| Scan::expr(b).names)).collect();
        let body = body.map(|(name, b)| (name, Scan::block(b).names));
        let mut changed = true;
        while std::mem::take(&mut changed) {
            let last_held = self.steps.iter().flat_map(Step::held_lines).max().unwrap_or(0);
            for i in 0..self.steps.len() {
                let Some((_, own)) = self.steps[i].inline else { continue };
                let hides = self.steps[i].params().any(|p| {
                    let later = self.steps.iter().zip(&names).skip(i + 1);
                    let mut used = later.filter(|(s, _)| s.inline.is_some() && s.params().all(|q| q != p));
                    let in_step = used.any(|(_, n)| n.as_ref().is_some_and(|n| n.contains(p)));
                    in_step || body.as_ref().is_some_and(|(name, n)| name.s != p && n.contains(p))
                });
                if hides || own.span.line < last_held {
                    self.steps[i].inline = None;
                    changed = true;
                }
            }
        }
    }

    fn joins_lists(&self) -> bool {
        self.steps.iter().any(|s| s.name == "flatMap")
    }
}

impl Emitter<'_> {
    /// The chain that `e` is, if it can be a loop.
    fn chain<'e>(&self, e: &'e Expr, looped: bool) -> Option<Chain<'e>> {
        let method = |e: &'e Expr| match &e.kind {
            ExprKind::Method(base, name, args) => {
                self.notes.lists.get(&e.id).map(|of| (*of, &**base, name.s.as_str(), args.as_slice()))
            }
            _ => None,
        };
        let (of, mut source, name, args) = method(e)?;
        let iterator = of == "iterator";
        let fits = match (iterator, looped) {
            (true, true) => LAZY.contains(&name),
            (true, false) => LAST.contains(&name) || name == "toList",
            (false, looped) => !looped && (LAST.contains(&name) || LAZY.contains(&name)),
        };
        if !fits {
            return None;
        }
        let mut steps = vec![Step::new(name, args)];
        let harmless = |s: &Step| self.is_harmless_step(s.name, s.args);
        let mut over_list = !iterator;
        while let Some((of, base, name, args)) = method(self.unwrapped(source)) {
            let step = Step::new(name, args);
            if iterator && of == "list" && name == "iter" {
                over_list = true;
                source = base;
                break;
            }
            let same = (of == "iterator") == iterator && LAZY.contains(&name);
            if !same || !iterator && !(harmless(&step) && steps.iter().all(harmless)) {
                break;
            }
            steps.push(step);
            source = base;
        }
        steps.reverse();
        Some(Chain { source, iterator, over_list, steps })
    }

    /// Without parentheses and `?`, which change nothing in Lua here.
    fn unwrapped<'e>(&self, e: &'e Expr) -> &'e Expr {
        match &e.kind {
            ExprKind::Paren(inner) | ExprKind::Try(inner) if !self.notes.views.contains_key(&e.id) => {
                self.unwrapped(inner)
            }
            _ => e,
        }
    }

    /// Whether nobody can tell when, or how often, this was worked out.
    fn is_harmless(&self, e: &Expr) -> bool {
        if self.notes.operators.contains_key(&e.id) || self.notes.views.contains_key(&e.id) {
            return false;
        }
        let all = |args: &[Expr]| args.iter().all(|a| self.is_harmless(a));
        match &e.kind {
            ExprKind::Nil | ExprKind::Bool(_) | ExprKind::Num(_) | ExprKind::Str(_) => true,
            ExprKind::Name(_) => !self.notes.services.contains_key(&e.id),
            ExprKind::Paren(a) | ExprKind::Unary(_, a) | ExprKind::Field(a, _) => self.is_harmless(a),
            ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => self.is_harmless(a) && self.is_harmless(b),
            ExprKind::Text(parts) => parts.iter().all(|p| match p {
                TextPart::Ready(_) => true,
                TextPart::Value(e) => self.is_harmless(e),
            }),
            ExprKind::Table(items) | ExprKind::Construct(_, items) => items.iter().all(|i| match i {
                Item::Copy(v) | Item::Pos(v) | Item::Named(_, v) => self.is_harmless(v),
                Item::Keyed(k, v) => self.is_harmless(k) && self.is_harmless(v),
            }),
            ExprKind::Call(f, args) => match &f.kind {
                ExprKind::Field(base, name) if HARMLESS_MATH.contains(&name.s.as_str()) => {
                    matches!(&base.kind, ExprKind::Name(n) if n == "math" && !self.is_local(n)) && all(args)
                }
                _ => false,
            },
            ExprKind::Method(base, name, args) => {
                let known = match self.notes.lists.get(&e.id) {
                    Some(of) => *of == "list" && name.s != "iter" && self.is_harmless_step(&name.s, args),
                    None => self.notes.texts.contains(&e.id) && HARMLESS_TEXT.contains(&name.s.as_str()) && all(args),
                };
                known && self.is_harmless(base)
            }
            ExprKind::Fn(def) => {
                matches!(&def.body, FnBody::Expr(body) if self.is_harmless(body))
                    && def.params.iter().all(|p| p.default.is_none())
            }
            _ => false,
        }
    }

    /// The same for a method of a list. What a function does can only be told when it is
    /// written there.
    fn is_harmless_step(&self, name: &str, args: &[Expr]) -> bool {
        let known = |f: &Expr| matches!(f.bare().kind, ExprKind::Fn(_));
        args.iter().all(|a| self.is_harmless(a)) && callback(name, args).is_none_or(known)
    }

    fn is_local(&self, name: &str) -> bool {
        self.frames.iter().any(|f| f.locals.iter().any(|(n, _)| n == name))
    }

    /// Start a call of Lua's `ipairs`, which the program may have hidden.
    pub(super) fn ipairs(&mut self) {
        if self.is_local("ipairs") {
            self.runtime("ipairs");
        } else {
            self.put("ipairs(");
        }
    }

    // Where a chain can stand -----------------------------------------------------------------

    /// A chain where statements can go. It saves something as soon as one callback is written
    /// out, or two steps are joined.
    pub(super) fn chain_stat<'e>(&self, e: &'e Expr) -> Option<Chain<'e>> {
        let e = self.unwrapped(e);
        if self.notes.views.contains_key(&e.id) {
            return None;
        }
        let mut chain = self.chain(e, false)?;
        chain.settle(None);
        let any = chain.steps.len() > 1 || chain.steps[0].inline.is_some();
        any.then_some(chain)
    }

    /// The same for `local name = e`, where the variable must not hide what `e` uses.
    pub(super) fn chain_for<'e>(&self, name: &str, e: &'e Expr) -> Option<Chain<'e>> {
        let chain = self.chain_stat(e)?;
        let uses = |e: &Expr| Scan::expr(e).names.contains(name);
        let hidden = uses(chain.source)
            || chain.steps.iter().any(|s| match s.inline {
                Some((_, body)) => {
                    s.args[..s.args.len() - 1].iter().any(uses) || !s.params().any(|p| p == name) && uses(body)
                }
                None => s.args.iter().any(uses),
            });
        (!hidden).then_some(chain)
    }

    /// A chain in the middle of an expression, where it takes a function around it. So it has to
    /// save more than one.
    pub(super) fn chain_expr<'e>(&self, e: &'e Expr) -> Option<Chain<'e>> {
        let mut chain = self.chain(e, false)?;
        chain.settle(None);
        let lists = chain.iterator && chain.over_list && chain.steps[0].name != "toList";
        (chain.steps.len() > 1 || lists).then_some(chain)
    }

    /// `for name in e do body end`
    pub(super) fn chain_loop<'e>(&self, name: &Name, e: &'e Expr, body: &Block) -> Option<Chain<'e>> {
        let mut chain = self.chain(self.unwrapped(e), true)?;
        if chain.joins_lists() && Scan::block(body).breaks {
            return None;
        }
        chain.settle(Some((name, body)));
        Some(chain)
    }

    // Writing the loop --------------------------------------------------------------------------

    /// A name that nothing in the source has, and no chain around this one.
    fn fresh(&mut self, base: &str) -> String {
        let taken = |n: &str| {
            // A `match` in the chain has variables too.
            n == self.value || n == self.tag || self.fused.iter().any(|f| f == n) || self.words.contains(n)
        };
        let more = (1..).map(|i| format!("{base}{i}"));
        let name = std::iter::once(base.to_string()).chain(more).find(|n| !taken(n)).expect("a free name");
        self.fused.push(name.clone());
        name
    }

    /// `local name = `, to be followed by the value and `;`.
    fn declare(&mut self, base: &str, at: &Expr) -> String {
        let name = self.fresh(base);
        self.put(&format!("local {name} = "));
        self.local(&name, at.span);
        name
    }

    /// Without moving to its line, if it is simple: a later one may come first.
    fn early(&mut self, e: &Expr) {
        if let Some(unit) = self.unit(e) {
            return self.put(&format!("{unit}; "));
        }
        match &e.kind {
            ExprKind::Name(n) if !self.notes.services.contains_key(&e.id) => {
                self.used(n);
                self.put(n);
            }
            ExprKind::Table(_) if is_simple(e) => self.put("{}"),
            ExprKind::Num(s) | ExprKind::Str(s) if is_simple(e) => self.put(s),
            ExprKind::Nil => self.put("nil"),
            ExprKind::Bool(b) => self.put(if *b { "true" } else { "false" }),
            _ => self.expr(e),
        }
        self.put("; ");
    }

    pub(super) fn fused(&mut self, mut chain: Chain, end: End) {
        let (outer, mark) = (self.fused.len(), self.mark());
        let at = chain.source;
        self.put("do ");
        let source = self.declare(if chain.over_list { "list" } else { "step" }, at);
        self.early(at);
        let (mut out, mut count) = (String::new(), String::new());
        let mut guards = Vec::new();
        for step in &mut chain.steps {
            if step.name == "fold" {
                out = self.declare("out", &step.args[0]);
                self.early(&step.args[0]);
            }
            let held = match step.name {
                "take" => Some(("left", &step.args[0])),
                "drop" => Some(("skip", &step.args[0])),
                _ if step.inline.is_none() => callback(step.name, step.args).map(|f| ("f", f)),
                _ => None,
            };
            if let Some((base, e)) = held {
                step.held = self.declare(base, e);
                self.early(e);
            }
            if step.name == "take" {
                guards.push(format!("{} >= 1", step.held));
            }
        }
        let last = chain.steps.last().map_or("", |s| s.name);
        match (last, &end) {
            ("fold", _) | (_, End::Loop(..)) => {}
            ("find", _) => {
                out = self.fresh("out");
                self.put(&format!("local {out}; "));
                self.local(&out, at.span);
            }
            ("any" | "all", _) => {
                out = self.declare("out", at);
                self.put(if last == "any" { "false; " } else { "true; " });
            }
            _ => {
                (out, count) = (self.fresh("out"), self.fresh("n"));
                self.put(&format!("local {out}, {count} = {{}}, 0; "));
                self.local(&out, at.span);
                self.local(&count, at.span);
            }
        }
        if !guards.is_empty() {
            self.put(&format!("if {} then ", guards.join(" and ")));
        }
        let inside = self.mark();
        (0..4).for_each(|_| self.local("(for)", at.span));
        // The loop's own variable is the parameter of the first step, if it has one.
        let first = chain.steps[0].params().last().map(str::to_string);
        let value = if chain.iterator {
            let item = first.unwrap_or_else(|| self.fresh("item"));
            if chain.over_list {
                let position = self.fresh("_");
                self.put(&format!("for {position}, {item} in "));
                self.ipairs();
                self.put(&format!("{source}) do "));
            } else {
                self.put(&format!("for {item} in {source} do "));
            }
            self.local(&item, at.span);
            Value::Name(item)
        } else {
            let i = self.fresh("i");
            self.put(&format!("for {i} = 1, #{source} do "));
            Value::Text(format!("{source}[{i}]"))
        };
        // Only a `goto` leaves two loops at once.
        let label = chain.joins_lists().then(|| self.fresh("done"));
        let exit = label.as_ref().map_or("break".to_string(), |l| format!("goto {l}"));
        let way = Way { iterator: chain.iterator, out: &out, count: &count, exit: &exit, end: &end };
        self.steps(&chain.steps, value, &way);
        self.release(inside);
        self.put("end ");
        if !guards.is_empty() {
            self.put("end ");
        }
        if let Some(l) = label {
            self.put(&format!("::{l}:: "));
        }
        match end {
            End::Use(Use::Drop) | End::Loop(..) => {}
            End::Use(to) => {
                self.give(to);
                self.put(&format!("{out} "));
            }
        }
        self.put("end");
        self.release(mark);
        self.fused.truncate(outer);
    }

    fn value(&mut self, value: &Value) {
        match value {
            Value::Name(s) | Value::Text(s) | Value::Call(s) => self.put(s),
            Value::Expr(e) => self.expr(e),
        }
    }

    /// Give the value this name, unless it has it already.
    fn bind(&mut self, value: Value, name: &str, at: &Expr) -> Value<'static> {
        if !matches!(&value, Value::Name(n) if n == name) {
            self.put(&format!("local {name} = "));
            self.value(&value);
            self.put("; ");
            self.local(name, at.span);
        }
        Value::Name(name.to_string())
    }

    /// Make sure that the value is in a variable, and return its name.
    fn named(&mut self, value: Value, at: &Expr) -> String {
        if let Value::Name(n) = value {
            return n;
        }
        let name = self.fresh("item");
        self.bind(value, &name, at);
        name
    }

    /// What a callback gives for `value`, and the variable that holds `value` itself.
    fn called<'e>(&mut self, step: &Step<'e>, value: Value) -> (Value<'e>, String) {
        let at = step.args.last().expect("a callback");
        let Some((_, body)) = step.inline else {
            let item = self.named(value, at);
            return (Value::Call(format!("{}({item})", step.held)), item);
        };
        let item = match step.params().last() {
            Some(p) => {
                self.bind(value, p, at);
                p.to_string()
            }
            None => self.named(value, at),
        };
        (self.settled(body), item)
    }

    /// The value of a callback's body. A `match` or another chain needs statements.
    fn settled<'e>(&mut self, body: &'e Expr) -> Value<'e> {
        if !matches!(body.kind, ExprKind::Match(..)) && self.chain_stat(body).is_none() {
            return Value::Expr(body);
        }
        let name = self.fresh("value");
        self.put(&format!("local {name}; "));
        self.local(&name, body.span);
        self.set(&name, body);
        Value::Name(name)
    }

    fn set(&mut self, name: &str, body: &Expr) {
        if let Some(chain) = self.chain_stat(body) {
            self.fused(chain, End::Use(Use::Set(name)));
        } else if let ExprKind::Match(..) = body.kind {
            self.match_stat(body, Use::Set(name));
        } else {
            self.put(&format!("{name} = "));
            self.expr(body);
        }
        self.put(" ");
    }

    /// Write what the rest of the steps do with a value.
    fn steps(&mut self, steps: &[Step], value: Value, way: &Way) {
        let Some((step, rest)) = steps.split_first() else { return self.arrived(value, way) };
        let (out, exit) = (way.out, way.exit);
        match step.name {
            "map" => {
                let (given, _) = self.called(step, value);
                self.steps(rest, given, way);
            }
            "filter" => {
                let (test, item) = self.called(step, value);
                self.put("if ");
                self.value(&test);
                self.put(" then ");
                let mark = self.mark();
                self.steps(rest, Value::Name(item), way);
                self.release(mark);
                self.put("end ");
            }
            "flatMap" => {
                let (given, _) = self.called(step, value);
                let more = self.named(given, &step.args[0]);
                let mark = self.mark();
                (0..4).for_each(|_| self.local("(for)", step.args[0].span));
                let value = if way.iterator {
                    let (position, item) = (self.fresh("_"), self.fresh("item"));
                    self.put(&format!("for {position}, {item} in "));
                    self.ipairs();
                    self.put(&format!("{more}) do "));
                    self.local(&item, step.args[0].span);
                    Value::Name(item)
                } else {
                    let k = self.fresh("k");
                    self.put(&format!("for {k} = 1, #{more} do "));
                    Value::Text(format!("{more}[{k}]"))
                };
                self.steps(rest, value, way);
                self.release(mark);
                self.put("end ");
            }
            "take" => {
                let item = Value::Name(self.named(value, &step.args[0]));
                let left = &step.held;
                self.put(&format!("{left} = {left} - 1; do "));
                let mark = self.mark();
                self.steps(rest, item, way);
                self.release(mark);
                self.put(&format!("end if {left} < 1 then {exit} end "));
            }
            "drop" => {
                // What gave the value has to run also for those that are left out.
                let item = Value::Name(self.named(value, &step.args[0]));
                let skip = &step.held;
                self.put(&format!("if {skip} >= 1 then {skip} = {skip} - 1 else "));
                let mark = self.mark();
                self.steps(rest, item, way);
                self.release(mark);
                self.put("end ");
            }
            "fold" => match step.inline {
                Some((def, body)) => {
                    let at = &step.args[1];
                    if let Some(p) = def.params.get(1) {
                        self.bind(value, &p.name.s, at);
                    } else {
                        self.named(value, at);
                    }
                    if let Some(p) = def.params.first() {
                        self.bind(Value::Text(out.to_string()), &p.name.s, at);
                    }
                    self.set(out, body);
                }
                None => {
                    self.put(&format!("{out} = {}({out}, ", step.held));
                    self.value(&value);
                    self.put(") ");
                }
            },
            "find" | "any" | "all" => {
                let (test, item) = self.called(step, value);
                self.put(if step.name == "all" { "if not (" } else { "if " });
                self.value(&test);
                let (close, found) = match step.name {
                    "find" => ("", item.as_str()),
                    "any" => ("", "true"),
                    _ => (")", "false"),
                };
                self.put(&format!("{close} then {out} = {found}; {exit} end "));
            }
            _ => self.arrived(value, way),
        }
    }

    /// A value has passed every step.
    fn arrived(&mut self, value: Value, way: &Way) {
        match way.end {
            End::Loop(name, body) => {
                let named = matches!(&value, Value::Name(n) if *n == name.s);
                if !named {
                    self.put(&format!("local {} = ", name.s));
                    self.value(&value);
                    self.put(";");
                    self.local(&name.s, name.span);
                    self.put(" ");
                }
                // A `return` has to be the last in its block.
                self.put("do");
                self.loop_block(body);
                self.put("end ");
            }
            End::Use(_) => {
                self.put(&format!("{0} = {0} + 1; {1}[{0}] = ", way.count, way.out));
                self.value(&value);
                self.put(" ");
            }
        }
    }
}

/// What all steps of a chain need to know.
struct Way<'w, 'e> {
    iterator: bool,
    out: &'w str,
    count: &'w str,
    /// How to leave the loop.
    exit: &'w str,
    end: &'w End<'e>,
}
