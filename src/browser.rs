//! LuaJoon that runs in the browser: `data-on:click={$count += 1; post("/votes")}`.
//!
//! In braces, an attribute of Datastar holds LuaJoon. If that names a signal, a variable of
//! the page declared with `signal $count = 0`, this turns it into JavaScript. The page only
//! has a name for it, `lj:` and a hash, and `script()` serves the function itself, so that
//! the browser never makes code out of text. runtime/luajoon/browser.lua has the other half:
//! what the functions call, and how Datastar finds them.
//!
//! Parts that name no signal are worked out on the server, and go with the name.

use std::collections::BTreeSet;

use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::unquote;
use crate::scan::Scan;

/// Attributes that can hold LuaJoon for the browser, and what it has to give.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gives {
    /// `data-text`: what could also be in braces between tags.
    Text,
    /// `data-show`, `data-class:name`
    Boolean,
    /// `data-attr:name`: a boolean, text, a number, or nothing.
    Attribute,
    /// `data-style:name`
    Style,
}

pub fn gives(attribute: &str) -> Option<Gives> {
    let main = attribute.strip_prefix("data-")?.split("__").next()?;
    Some(match main.split_once(':') {
        None if main == "text" => Gives::Text,
        None if main == "show" => Gives::Boolean,
        Some(("class", _)) => Gives::Boolean,
        Some(("attr", _)) => Gives::Attribute,
        Some(("style", _)) => Gives::Style,
        _ => return None,
    })
}

/// Whether `name` is that of a signal, which starts with `$` in the tree.
pub fn is_signal(name: &str) -> bool {
    name.starts_with('$')
}

/// Whether an expression names a signal, and so runs in the browser.
pub fn mentions(e: &Expr) -> bool {
    Scan::expr(e).names.iter().any(|n| is_signal(n))
}

/// One attribute as JavaScript.
#[derive(Default)]
pub struct Compiled<'e> {
    pub js: String,
    /// The signals it names, without `$`.
    pub signals: BTreeSet<String>,
    /// What the server works out for it: `v[0]`, `v[1]` and so on.
    pub given: Vec<&'e Expr>,
}

impl Compiled<'_> {
    /// The function's name. It follows from the code, so a page that was open while the
    /// program changed never calls another function by mistake.
    pub fn name(&self) -> String {
        let hash = self
            .entry()
            .bytes()
            .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
        format!("{hash:016x}")
    }

    /// The signals and the function, as browser.lua keeps them.
    pub fn entry(&self) -> String {
        let signals: Vec<String> = self.signals.iter().map(|s| js_string(s)).collect();
        format!("[[{}],($,v,ask)=>{}]", signals.join(","), self.js)
    }
}

/// `data-text={$count + 1}`
pub fn value(e: &Expr, gives: Gives) -> Result<Compiled<'_>, Diag> {
    let mut out = Compiled::default();
    let js = out.expr(e, false)?;
    out.js = match gives {
        Gives::Text | Gives::Style => format!("$lj.show({js})"),
        Gives::Boolean => js,
        Gives::Attribute => format!("$lj.attribute({js})"),
    };
    Ok(out)
}

/// `data-on:click={$count += 1; post("/votes")}`
pub fn act(steps: &[Step]) -> Result<Compiled<'_>, Diag> {
    let mut out = Compiled::default();
    let mut all = Vec::new();
    for step in steps {
        all.push(match step {
            Step::Set(name, e) => {
                let js = out.expr(e, false)?;
                format!("{}={js}", out.signal(&name.s))
            }
            Step::Ask(method, address, options) => {
                let address = out.address(address)?;
                let mut given = Vec::new();
                for (name, e) in options {
                    given.push(format!("{}:{}", name.s, out.expr(e, false)?));
                }
                format!("ask({},{address},{{{}}})", js_string(&method.s), given.join(","))
            }
        });
    }
    out.js = format!("{{{}}}", all.join(";"));
    Ok(out)
}

/// Text in JavaScript.
pub fn js_string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            c if c.is_control() || matches!(c, '\u{2028}' | '\u{2029}') => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A literal in JavaScript, also one with a `-`. `None` for anything else.
pub fn literal(e: &Expr) -> Option<String> {
    Some(match &e.kind {
        ExprKind::Paren(e) => literal(e)?,
        ExprKind::Nil => "null".into(),
        ExprKind::Bool(b) => b.to_string(),
        ExprKind::Num(raw) => number(raw),
        ExprKind::Str(raw) => js_string(&unquote(raw).0),
        ExprKind::Unary("-", inner) if matches!(inner.kind, ExprKind::Num(_)) => format!("-{}", literal(inner)?),
        _ => return None,
    })
}

/// JavaScript refuses `010`, and reads long hexadecimal numbers in its own way.
fn number(raw: &str) -> String {
    let hex = raw.strip_prefix("0x").or(raw.strip_prefix("0X"));
    let n = hex.map_or_else(|| raw.parse::<f64>().ok(), |h| u64::from_str_radix(h, 16).ok().map(|n| n as f64));
    match n {
        Some(n) if n.is_finite() => format!("{n:?}").trim_end_matches(".0").to_string(),
        _ => "Infinity".into(),
    }
}

/// Whether this is surely true or false, so that JavaScript's own `&&` and `!` do the same as
/// Lua's `and` and `not`. For the others, `0` and `""` count as true in Lua only.
fn is_boolean(e: &Expr) -> bool {
    match &e.bare().kind {
        ExprKind::Bool(_) | ExprKind::Unary("not", _) => true,
        ExprKind::Binary("==" | "~=" | "<" | ">" | "<=" | ">=", ..) => true,
        ExprKind::Binary("and" | "or", a, b) => is_boolean(a) && is_boolean(b),
        _ => false,
    }
}

/// Whether every name in it is a signal.
fn only_signals(e: &Expr) -> bool {
    Scan::expr(e).names.iter().all(|n| is_signal(n))
}

/// Whether the server can work it out whatever its names hold.
fn is_safe(e: &Expr) -> bool {
    match &e.bare().kind {
        ExprKind::Name(_) => true,
        ExprKind::Unary("not", a) => is_safe(a),
        ExprKind::Binary("and" | "or" | "==" | "~=", a, b) => is_safe(a) && is_safe(b),
        _ => literal(e).is_some(),
    }
}

impl<'e> Compiled<'e> {
    fn signal(&mut self, name: &str) -> String {
        let name = name.trim_start_matches('$');
        self.signals.insert(name.to_string());
        format!("$.{name}")
    }

    /// The address of a request. What is written out stays, and values can't add a `/` or `?`.
    fn address(&mut self, e: &'e Expr) -> Result<String, Diag> {
        Ok(match &e.bare().kind {
            ExprKind::Str(raw) => js_string(&unquote(raw).0),
            ExprKind::Text(parts) => {
                let mut all = Vec::new();
                for part in parts {
                    all.push(match part {
                        TextPart::Ready(raw) => js_string(&unquote(raw).0),
                        TextPart::Value(e) => self.address(e)?,
                    });
                }
                all.join("+")
            }
            ExprKind::Binary("..", a, b) => format!("{}+{}", self.address(a)?, self.address(b)?),
            _ => format!("$lj.part({})", self.expr(e, false)?),
        })
    }

    /// `later` is true on the right side of an `and` or `or` whose left side checks something of
    /// the server's, which this may count on.
    fn expr(&mut self, e: &'e Expr, later: bool) -> Result<String, Diag> {
        if let Some(js) = literal(e) {
            return Ok(if js.starts_with('-') { format!("({js})") } else { js });
        }
        if !mentions(e) {
            // The server works this out in any case, so `user and $open and user.name` would
            // fail there without a user.
            if later && !is_safe(e) {
                let d = Diag::new(e.span, "the server would work this out even when what comes before it is false");
                return Err(d.note("put it in a `local` above the HTML, and name that here"));
            }
            self.given.push(e);
            return Ok(format!("v[{}]", self.given.len() - 1));
        }
        Ok(match &e.kind {
            ExprKind::Name(n) => self.signal(n),
            ExprKind::Paren(inner) => self.expr(inner, later)?,
            ExprKind::Text(parts) => {
                let mut all = vec!["\"\"".to_string()];
                for part in parts {
                    all.push(match part {
                        TextPart::Ready(raw) => js_string(&unquote(raw).0),
                        TextPart::Value(e) => format!("$lj.text({})", self.expr(e, later)?),
                    });
                }
                format!("({})", all.join("+"))
            }
            ExprKind::Unary(op, inner) => {
                let js = self.expr(inner, later)?;
                match *op {
                    "not" if is_boolean(inner) => format!("!{js}"),
                    "not" => format!("$lj.not({js})"),
                    "#" => format!("$lj.size({js})"),
                    _ => format!("(-{js})"),
                }
            }
            ExprKind::Binary(op @ ("and" | "or"), a, b) => {
                let (left, right) = (self.expr(a, later)?, self.expr(b, later || !only_signals(a))?);
                match (*op, is_boolean(a)) {
                    ("and", true) => format!("({left}&&{right})"),
                    ("or", true) => format!("({left}||{right})"),
                    (op, _) => format!("$lj.{op}({left},()=>{right})"),
                }
            }
            ExprKind::Binary(op, a, b) => {
                let (a, b) = (self.expr(a, later)?, self.expr(b, later)?);
                match *op {
                    "==" => format!("({a}==={b})"),
                    "~=" => format!("({a}!=={b})"),
                    "<" => format!("$lj.less({a},{b})"),
                    ">" => format!("$lj.less({b},{a})"),
                    "<=" => format!("$lj.most({a},{b})"),
                    ">=" => format!("$lj.most({b},{a})"),
                    ".." => format!("($lj.text({a})+$lj.text({b}))"),
                    "%" => format!("$lj.mod({a},{b})"),
                    "+" | "-" | "*" | "/" => format!("({a}{op}{b})"),
                    _ => return Err(refused(e.span, &format!("`{op}`"))),
                }
            }
            ExprKind::Call(..) | ExprKind::Method(..) | ExprKind::Try(_) | ExprKind::Expect(..) => {
                return Err(refused(e.span, "a call that takes a signal"))
            }
            ExprKind::Field(..) | ExprKind::Index(..) => {
                return Err(refused(e.span, "a field or an entry of a signal"))
            }
            ExprKind::Fn(_) => return Err(refused(e.span, "a function")),
            _ => return Err(refused(e.span, "this")),
        })
    }
}

fn refused(span: Span, what: &str) -> Diag {
    let d = Diag::new(span, format!("{what} can't run in the browser yet"));
    d.note("there are signals, literals, texts with values, `and`, `or`, `not`, `#`, `..`, comparisons and `+ - * / %`")
}
