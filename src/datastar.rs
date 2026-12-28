//! Attributes for Datastar, such as `data-on:click="@post('/votes/{id}')"`.
//!
//! They hold JavaScript, in which `$name` is a signal of the page and `@get(...)` asks
//! the server. The lexer reads them here: it makes places for values safe, and notes
//! which signals and addresses each attribute names. Once the whole program is
//! checked, [`Program`] compares those with its routes and signals. The addresses of
//! plain forms and links, which src/html.rs finds, are compared here too, and so are
//! those of `redirect`, from src/check/datastar.rs.
//!
//! What Datastar takes is in library/src/engine/engine.ts and
//! library/src/plugins/attributes of its repository.

use std::collections::BTreeMap;

use crate::check::closest;
use crate::diag::{Diag, Span};
use crate::html::{Field, Hole, Markup};
use crate::lexer::{Lexer, Tok, Token};

/// The parts of a signal's name: `$form.name` is `form` and `name`.
pub type Path = Vec<String>;

/// What one attribute says about the page's signals and the server's addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Claims {
    pub makes: Vec<Path>,
    /// It makes signals whose names can't be known here.
    pub open: bool,
    pub reads: Vec<(Path, Span)>,
    pub asks: Vec<Ask>,
}

/// What in a page asks the server for something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum By {
    Datastar,
    Browser,
    Form,
    Link,
    Redirect,
    /// `site:url("/votes")`, which can go into any of the others but the first two.
    Url,
}

/// `@post('/votes/{id}')`, `post("/votes")`, `<form method="post" action="/votes/{id}">`, `<a href="/votes">`
/// or `redirect("/votes")`
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ask {
    /// `None` if a form's method can't be known here.
    pub method: Option<String>,
    pub by: By,
    /// The parts between slashes. `None` for one that has a value in it.
    pub path: Vec<Option<String>>,
    /// As written, with `{}` for values.
    pub shown: String,
    pub span: Span,
}

/// Stands for a value inside a text.
pub const VALUE: char = '\0';

/// Attributes that hold JavaScript.
const SCRIPTS: &[&str] = &[
    "attr",
    "class",
    "computed",
    "effect",
    "init",
    "json-signals",
    "on",
    "on-intersect",
    "on-interval",
    "on-raf",
    "on-resize",
    "on-signal-patch",
    "on-signal-patch-filter",
    "show",
    "signals",
    "style",
    "text",
];

/// Attributes that name a signal and make it if it is missing.
const NAMING: &[&str] = &["bind", "indicator", "ref"];

const ACTIONS: &[&str] =
    &["clipboard", "delete", "fit", "get", "intl", "patch", "peek", "post", "put", "query", "setAll", "toggleAll"];

pub const METHODS: &[&str] = &["delete", "get", "patch", "post", "put", "query"];

/// A name such as `data-on:click__once`, taken apart.
pub struct Attribute {
    plugin: String,
    key: Option<String>,
    /// How to write the key's letters, from `__case.kebab`.
    case: Option<String>,
}

impl Attribute {
    /// `None` if it isn't one of Datastar's that need checks.
    pub fn read(name: &str, at: Span) -> Result<Option<Attribute>, Diag> {
        let Some(rest) = name.strip_prefix("data-") else { return Ok(None) };
        let mut parts = rest.split("__");
        let main = parts.next().unwrap_or_default();
        let (plugin, key) = main.split_once(':').map_or((main, None), |(p, k)| (p, Some(k)));
        if !SCRIPTS.contains(&plugin) && !NAMING.contains(&plugin) {
            // Datastar wrote a dash here before its first version.
            for old in ["on", "bind", "signals", "computed", "indicator"] {
                let Some(key) = main.strip_prefix(old).and_then(|r| r.strip_prefix('-')) else { continue };
                let new = if main == "on-load" { "data-init".into() } else { format!("data-{old}:{key}") };
                return Err(Diag::new(at, format!("Datastar has no `data-{main}`; write `{new}`")));
            }
            return Ok(None);
        }
        if let Some(key) = key.filter(|k| k.chars().any(|c| c.is_ascii_uppercase())) {
            let mut dashed = String::new();
            for c in key.chars() {
                if c.is_ascii_uppercase() {
                    dashed.push('-');
                }
                dashed.push(c.to_ascii_lowercase());
            }
            let d = Diag::new(at, "browsers read the names of attributes in lower case");
            let becomes = match plugin {
                "bind" | "signals" | "computed" | "indicator" | "ref" => format!(", which makes `${key}`"),
                _ => String::new(),
            };
            return Err(d.note(format!("write `data-{plugin}:{}`{becomes}", dashed.trim_start_matches('-'))));
        }
        let case = parts.find_map(|m| m.strip_prefix("case.")).map(str::to_string);
        Ok(Some(Attribute { plugin: plugin.into(), key: key.map(str::to_string), case }))
    }

    /// The signal that the key names.
    pub fn signal(&self) -> Option<Path> {
        let makes = NAMING.contains(&self.plugin.as_str()) || ["signals", "computed"].contains(&self.plugin.as_str());
        let key = self.key.as_ref().filter(|_| makes)?;
        let case = self.case.as_deref().unwrap_or("camel");
        let mut out = String::new();
        let mut chars = key.chars().peekable();
        while let Some(c) = chars.next() {
            match (c, chars.peek()) {
                ('-', _) if case == "snake" => out.push('_'),
                ('-', Some(next)) if next.is_ascii_lowercase() && matches!(case, "camel" | "pascal") => {
                    out.push(next.to_ascii_uppercase());
                    chars.next();
                }
                _ if out.is_empty() && case == "pascal" => out.push(c.to_ascii_uppercase()),
                _ => out.push(c),
            }
        }
        Some(path(&out))
    }

    /// Whether the value runs when something happens, instead of giving something.
    fn acts(&self) -> bool {
        self.plugin.starts_with("on") || matches!(self.plugin.as_str(), "init" | "effect")
    }
}

fn path(name: &str) -> Path {
    name.split('.').map(str::to_string).collect()
}

/// A piece of JavaScript, read only as far as the checks need.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Js {
    Word(String),
    Text(String),
    Signal(String),
    /// `@get(`, with the bracket.
    Action(String),
    Sign(char),
}

type Script = Vec<(Js, Span)>;

fn is_word(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80
}

/// Whether a `/` here starts a regular expression rather than divides.
fn before_regex(script: &Script) -> bool {
    match script.last() {
        None | Some((Js::Action(_), _)) => true,
        Some((Js::Sign(c), _)) => !matches!(c, ')' | ']' | '}'),
        Some((Js::Word(w), _)) => w == "return",
        _ => false,
    }
}

impl Lexer<'_> {
    /// Read the value of one of Datastar's attributes. The position is after its name.
    pub fn datastar(&mut self, m: &mut Markup, name: &str, at: Span, attribute: &Attribute) -> Result<(), Diag> {
        let mut claims = Claims { makes: attribute.signal().into_iter().collect(), ..Claims::default() };
        let naming = NAMING.contains(&attribute.plugin.as_str());
        if self.peek(0) != b'=' {
            m.ready.push_str(&format!(" {name}"));
        } else if self.peek(1) == b'{' {
            self.pos += 1;
            let here = self.here(1);
            // A `$` there is a signal, and the rest is LuaJoon for the browser.
            let signal = self.text[self.pos + 1..].trim_start().starts_with('$');
            if attribute.acts() && !attribute.plugin.starts_with("on-signal-patch") {
                m.flush(here);
                return self.hole(Hole::Act(name.into()), m);
            }
            if name == "data-bind" && signal {
                m.flush(here);
                return self.hole(Hole::Bind(name.into(), Field::Text), m);
            }
            if attribute.acts() || attribute.plugin == "computed" {
                let d = Diag::new(here, format!("`{name}` holds code, so a value can't be all of it"));
                return Err(d.note(
                    "write the code in quotes; a value can be inside a text there, as in `\"@get('/notes/{id}')\"`",
                ));
            }
            m.flush(here);
            claims.open = naming;
            let kind = match (naming, attribute.plugin.as_str(), &attribute.key) {
                (true, ..) => Hole::Attribute(name.into()),
                (_, "signals", None) => Hole::Signals(name.into()),
                _ => Hole::Json(name.into()),
            };
            self.hole(kind, m)?;
        } else {
            self.pos += 1;
            let quote = self.peek(0);
            if quote != b'"' && quote != b'\'' {
                return Err(Diag::new(self.here(1), "put the value in quotes, or in braces if it is an expression"));
            }
            m.ready.push_str(&format!(" {name}=\""));
            if naming {
                self.signal_name(m, quote, &mut claims)?;
            } else {
                let script = self.script(m, quote)?;
                claims.read(attribute, name, &script)?;
            }
            m.ready.push('"');
        }
        if claims != Claims::default() {
            let tok = Tok::Datastar(claims);
            m.flush(at);
            m.out.push(Token { tok, span: at });
        }
        Ok(())
    }

    /// The value of `data-bind="name"`.
    fn signal_name(&mut self, m: &mut Markup, quote: u8, claims: &mut Claims) -> Result<(), Diag> {
        let open = self.here(1);
        self.pos += 1;
        let mut name = String::new();
        loop {
            let c = self.peek(0);
            match c {
                b'$' => {
                    return Err(Diag::new(self.here(1), "this is a signal's name, so write it without `$`"));
                }
                b'{' => {
                    m.flush(self.here(1));
                    claims.open = true;
                    self.hole(Hole::Part, m)?;
                }
                _ if c == quote => break,
                _ if is_word(c) && c < 0x80 || matches!(c, b'.' | b'-') => {
                    m.ready.push(char::from(c));
                    name.push(char::from(c));
                    self.pos += 1;
                }
                0 | b'\n' => return Err(Diag::new(open, "this value is never closed")),
                _ => return Err(Diag::new(self.here(1), "only the name of a signal can be here")),
            }
        }
        self.pos += 1;
        if !claims.open && !name.is_empty() {
            claims.makes.push(path(&name));
        }
        Ok(())
    }

    /// Read JavaScript up to the quote that ends the attribute, and copy it. Braces
    /// are its own, except inside texts, where they hold a value.
    fn script(&mut self, m: &mut Markup, quote: u8) -> Result<Script, Diag> {
        let open = self.here(1);
        self.pos += 1;
        let mut out = Script::new();
        let mut copied = self.pos;
        loop {
            let c = self.peek(0);
            let start = self.here(1);
            if self.pos >= self.bytes.len() {
                return Err(Diag::new(open, "this value is never closed"));
            }
            if c == quote {
                self.ready_text(m, &self.text[copied..self.pos]);
                self.pos += 1;
                return Ok(out);
            }
            let from = self.pos;
            let js = match c {
                b'\n' => {
                    self.line += 1;
                    self.pos += 1;
                    continue;
                }
                b' ' | b'\t' | b'\r' => {
                    self.pos += 1;
                    continue;
                }
                b'"' | b'\'' | b'`' => {
                    let asks = matches!(out.last(), Some((Js::Action(a), _)) if METHODS.contains(&a.as_str()));
                    let mut inner = Script::new();
                    let text = self.script_text(m, quote, asks, &mut copied, &mut inner)?;
                    out.push((Js::Text(text), start.to(self.here(0))));
                    out.append(&mut inner);
                    continue;
                }
                b'/' if before_regex(&out) => {
                    self.pos += 1;
                    let mut class = false;
                    while self.peek(0) != quote && self.pos < self.bytes.len() {
                        match self.peek(0) {
                            b'\\' => self.pos += 1,
                            b'[' => class = true,
                            b']' => class = false,
                            b'/' if !class => break,
                            b'\n' => break,
                            _ => {}
                        }
                        self.pos += 1;
                    }
                    if self.peek(0) != b'/' {
                        return Err(Diag::new(start, "this regular expression is never closed with `/`"));
                    }
                    self.pos += 1;
                    Js::Word("/".into())
                }
                b'$' if is_word(self.peek(1)) => {
                    self.pos += 1;
                    self.signal_word();
                    Js::Signal(self.text[from + 1..self.pos].to_string())
                }
                b'@' => {
                    self.pos += 1;
                    while is_word(self.peek(0)) {
                        self.pos += 1;
                    }
                    let name = self.text[from + 1..self.pos].to_string();
                    let span = Span { end: self.pos as u32, ..start };
                    if !ACTIONS.contains(&name.as_str()) {
                        let all: Vec<String> = ACTIONS.iter().map(|a| a.to_string()).collect();
                        let d = Diag::new(span, format!("Datastar has no action `@{name}`"));
                        return Err(match closest(&name, &all) {
                            Some(near) => d.note(format!("did you mean `@{near}`?")),
                            None => d.note("it has `@get`, `@post`, `@put`, `@patch`, `@delete`, `@query`, `@peek`, `@setAll` and `@toggleAll`"),
                        });
                    }
                    if self.peek(0) != b'(' {
                        return Err(Diag::new(span, format!("an action is called, as in `@{name}('/path')`")));
                    }
                    self.pos += 1;
                    Js::Action(name)
                }
                _ if is_word(c) => {
                    while is_word(self.peek(0)) || self.peek(0) == b'$' {
                        self.pos += 1;
                    }
                    Js::Word(self.text[from..self.pos].to_string())
                }
                _ => {
                    self.pos += 1;
                    Js::Sign(char::from(c))
                }
            };
            out.push((js, Span { end: self.pos as u32, ..start }));
        }
    }

    /// `foo.bar-baz`, as Datastar reads it after a `$`.
    fn signal_word(&mut self) {
        while is_word(self.peek(0)) || matches!(self.peek(0), b'.' | b'-') && is_word(self.peek(1)) {
            self.pos += 1;
        }
    }

    /// Read a text in JavaScript. A value in it becomes [`VALUE`]. `inner` gets what is
    /// in the `${...}` of a text between backquotes.
    fn script_text(
        &mut self,
        m: &mut Markup,
        quote: u8,
        asks: bool,
        copied: &mut usize,
        inner: &mut Script,
    ) -> Result<String, Diag> {
        let open = self.here(1);
        let end = self.peek(0);
        self.pos += 1;
        let mut text = String::new();
        loop {
            let c = self.peek(0);
            if c == end {
                self.pos += 1;
                return Ok(text);
            }
            if c == quote || self.pos >= self.bytes.len() || c == b'\n' && end != b'`' {
                return Err(Diag::new(open, "this text is never closed"));
            }
            match c {
                b'\\' => {
                    self.pos += 1;
                    if self.peek(0) != quote && self.pos < self.bytes.len() {
                        text.extend(self.text[self.pos..].chars().next());
                    }
                }
                b'$' if end == b'`' && self.peek(1) == b'{' => {
                    let start = self.pos;
                    while self.peek(0) != b'}' {
                        if self.peek(0) == quote || self.pos >= self.bytes.len() {
                            return Err(Diag::new(open, "this text is never closed"));
                        }
                        let here = self.here(1);
                        if self.peek(0) == b'$' && self.pos > start && is_word(self.peek(1)) {
                            self.pos += 1;
                            let from = self.pos;
                            self.signal_word();
                            let name = self.text[from..self.pos].to_string();
                            inner.push((Js::Signal(name), Span { end: self.pos as u32, ..here }));
                            continue;
                        }
                        self.line += u32::from(self.peek(0) == b'\n');
                        self.pos += 1;
                    }
                    self.pos += 1;
                    text.push(VALUE);
                    continue;
                }
                b'{' => {
                    let here = self.here(1);
                    if asks && text.is_empty() {
                        let d = Diag::new(here, "which server to ask can't come from a value");
                        return Err(d.note("start the address with text, as in `'/notes/{id}'`"));
                    }
                    self.ready_text(m, &self.text[*copied..self.pos]);
                    m.flush(here);
                    self.hole(if asks { Hole::AddressPart } else { Hole::ScriptText }, m)?;
                    *copied = self.pos;
                    text.push(VALUE);
                    continue;
                }
                b'\n' => self.line += 1,
                _ => {}
            }
            let len = self.text[self.pos..].chars().next().map_or(0, char::len_utf8);
            if c != b'\\' {
                text.push_str(&self.text[self.pos..self.pos + len]);
            }
            self.pos += len;
        }
    }
}

impl Claims {
    fn read(&mut self, attribute: &Attribute, name: &str, script: &Script) -> Result<(), Diag> {
        let plugin = attribute.plugin.as_str();
        let holds_object = match plugin {
            "attr" | "class" | "computed" | "style" => attribute.key.is_none(),
            "signals" | "json-signals" | "on-signal-patch-filter" => true,
            _ => false,
        };
        // `$id = {id}` means something in JavaScript too, but never what was meant.
        let mistaken = script.windows(3).find(|w| {
            matches!(w, [(Js::Sign('{'), _), (Js::Word(name), _), (Js::Sign('}' | '.'), _)]
                if !name.starts_with(|c: char| c.is_ascii_digit()))
        });
        let first = script.first().filter(|(js, _)| *js == Js::Sign('{') && !holds_object);
        if let Some((_, at)) = first.or(mistaken.map(|w| &w[0])) {
            let d = Diag::new(*at, "these braces are JavaScript's, not a place for a value");
            return Err(if attribute.acts() {
                d.note("a value can be inside a text, as in `@get('/notes/{id}')` or `$name = '{name}'`")
            } else {
                d.note(format!(
                    "for a value, write `{name}={{value}}` without quotes, or put it in a text: `'{{value}}'`"
                ))
            });
        }
        if attribute.key.is_none() && matches!(plugin, "signals" | "computed") {
            self.object(script);
        }
        for (i, (js, span)) in script.iter().enumerate() {
            match js {
                Js::Signal(name) => self.reads.push((path(name), *span)),
                Js::Action(method) if METHODS.contains(&method.as_str()) => {
                    // What is inside `${...}` follows its text.
                    let mut after = script[i + 1..].iter().skip(1).skip_while(|(js, _)| matches!(js, Js::Signal(_)));
                    let whole = matches!(after.next(), Some((Js::Sign(')' | ','), _)));
                    if let (Some((Js::Text(text), at)), true) = (script.get(i + 1), whole) {
                        self.asks.extend(ask(By::Datastar, Some(method), text, *at));
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The names in `{a: 1, b: {c: 2}}`.
    fn object(&mut self, script: &Script) {
        if !matches!(script.first(), Some((Js::Sign('{'), _))) {
            self.open = true;
            return;
        }
        let mut within: Path = Vec::new();
        let mut i = 1;
        while let Some((js, _)) = script.get(i) {
            i += 1;
            let name = match js {
                Js::Sign(',') => continue,
                Js::Sign('}') => {
                    if within.pop().is_none() {
                        return;
                    }
                    continue;
                }
                Js::Word(w) | Js::Text(w) if !w.contains(VALUE) => w.clone(),
                _ => {
                    self.open = true;
                    return;
                }
            };
            if !matches!(script.get(i), Some((Js::Sign(':'), _))) {
                self.open = true;
                return;
            }
            i += 1;
            let mut full = within.clone();
            full.push(name);
            if matches!(script.get(i), Some((Js::Sign('{'), _))) {
                let empty = matches!(script.get(i + 1), Some((Js::Sign('}'), _)));
                if !empty {
                    within = full;
                    i += 1;
                    continue;
                }
            }
            self.makes.push(full);
            let mut depth = 0;
            while let Some((js, _)) = script.get(i) {
                match js {
                    Js::Sign('{' | '[' | '(') | Js::Action(_) => depth += 1,
                    Js::Sign('}' | ',') if depth == 0 => break,
                    Js::Sign('}' | ']' | ')') => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
        }
    }
}

/// `None` for an address of another server, or one that depends on the page's own.
pub fn ask(by: By, method: Option<&str>, text: &str, span: Span) -> Option<Ask> {
    let plain = text.split(['?', '#']).next().unwrap_or_default();
    let rest = plain.strip_prefix('/').filter(|r| !r.starts_with('/'))?;
    let part = |p: &str| (!p.contains(VALUE)).then(|| decode(p));
    let shown = plain.replace(VALUE, "{}");
    let method = method.map(str::to_uppercase);
    Some(Ask { method, by, path: rest.split('/').map(part).collect(), shown, span })
}

/// `%20` is a space, as in route.lua.
fn decode(part: &str) -> String {
    let mut out = Vec::new();
    let mut rest = part.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        let digit = |i: usize| after.get(i).and_then(|&d| char::from(d).to_digit(16));
        let (c, next) = match (first, digit(0), digit(1)) {
            (b'%', Some(a), Some(b)) => ((a * 16 + b) as u8, &after[2..]),
            _ => (first, after),
        };
        out.push(c);
        rest = next;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The signals of a page, as a tree. One without fields can hold anything.
#[derive(Default)]
struct Signals(BTreeMap<String, Signals>);

impl Signals {
    fn add(&mut self, path: &[String]) {
        if let Some((first, rest)) = path.split_first() {
            self.0.entry(first.clone()).or_default().add(rest);
        }
    }

    /// The place in `path` where it leaves the tree, and the names that are there.
    fn missing(&self, path: &[String]) -> Option<(usize, Vec<String>)> {
        let mut here = self;
        for (i, part) in path.iter().enumerate() {
            if i > 0 && here.0.is_empty() {
                return None;
            }
            match here.0.get(part) {
                Some(next) => here = next,
                None => return Some((i, here.0.keys().cloned().collect())),
            }
        }
        None
    }
}

/// `Vote.fromJson(signals(req))`: a record that reads what a page sends.
#[derive(Clone, Debug)]
pub struct Read {
    pub record: String,
    pub fields: Vec<Path>,
    pub span: Span,
}

/// What a module says about Datastar outside of JavaScript, and where it redirects to.
#[derive(Debug, Default)]
pub struct Notes {
    /// Signals that the server sets, or that `data-signals={record}` makes.
    pub makes: Vec<Path>,
    /// It sets signals whose names aren't known.
    pub open: bool,
    pub reads: Vec<Read>,
    pub asks: Vec<Ask>,
    /// Those with a `signal` in this module.
    pub declared: Vec<Declared>,
    /// What the server sets to something whose type is known.
    pub sets: Vec<Set>,
    /// What `Vote.fromJson(signals(req))` needs a signal to be, in words.
    pub wants: Vec<(String, &'static str, Span)>,
}

/// `signal $count: integer = 0`
#[derive(Clone, Debug)]
pub struct Declared {
    /// Without `$`.
    pub name: String,
    /// The type as text, since all that matters is whether two are the same.
    pub shown: String,
    pub kind: Option<&'static str>,
    pub span: Span,
}

/// `data-signals:count={3}` or `page.signals(Progress { count = 3 })`
#[derive(Clone, Debug)]
pub struct Set {
    pub name: String,
    /// The types of signals that can take it, the value's own first. Empty if it isn't known.
    pub fits: Vec<String>,
    pub span: Span,
}

/// Whether a line of a `route` takes what an attribute asks for.
pub fn takes(method: &str, path: &str, ask: &Ask) -> bool {
    ask.with(method) && Pattern { method: method.into(), path: path.into() }.takes(ask)
}

impl Ask {
    /// Whether it can ask with this method.
    fn with(&self, method: &str) -> bool {
        self.method.as_deref().map_or(matches!(method, "GET" | "POST"), |m| m == method)
    }
}

struct Pattern {
    method: String,
    path: String,
}

impl Pattern {
    fn takes(&self, ask: &Ask) -> bool {
        let parts: Vec<&str> = self.path.trim_start_matches('/').split('/').collect();
        let rest = parts.iter().position(|p| p.starts_with('*'));
        let enough = rest.map_or(parts.len() == ask.path.len(), |at| ask.path.len() > at);
        enough
            && parts.iter().zip(&ask.path).all(|(part, asked)| match asked {
                _ if part.starts_with('*') => true,
                // A value can turn out to be anything but nothing.
                None => !part.is_empty(),
                Some(text) if part.ends_with("(integer)") => crate::check::is_integer(text),
                Some(text) if part.ends_with("(number)") => text.parse::<f64>().is_ok(),
                Some(text) if part.starts_with(':') => !text.is_empty(),
                Some(text) => text == part,
            })
    }
}

/// Everything a program says about its pages and its routes.
#[derive(Default)]
pub struct Program {
    routes: Vec<Pattern>,
    signals: Signals,
    open: bool,
    declared: BTreeMap<String, (Declared, String)>,
}

impl Program {
    /// Add what a module's `route`s take; see route.lua for the lines.
    pub fn routes<'l>(&mut self, lists: impl Iterator<Item = &'l String>) {
        for line in lists.flat_map(|l| l.lines()) {
            let mut parts = line.splitn(3, ' ').skip(1);
            if let (Some(method), Some(path)) = (parts.next(), parts.next()) {
                if method != "_" {
                    self.routes.push(Pattern { method: method.into(), path: path.into() });
                }
            }
        }
    }

    pub fn signals(&mut self, claims: &[Claims], notes: &Notes) {
        self.open |= notes.open || claims.iter().any(|c| c.open);
        self.signals.0.extend(notes.declared.iter().map(|d| (d.name.clone(), Signals::default())));
        for path in claims.iter().flat_map(|c| &c.makes).chain(&notes.makes) {
            self.signals.add(path);
        }
    }

    /// Add the `signal`s of a module. All pages share their names.
    pub fn declare(&mut self, module: &str, notes: &Notes) -> Vec<Diag> {
        let mut out = Vec::new();
        for d in &notes.declared {
            if let Some((_, other)) = self.declared.get(&d.name).filter(|(_, other)| other != module) {
                let msg = format!("`{other}` has a signal `${}` too, and a page has only one of each name", d.name);
                let how =
                    format!("import it, as in `import {{ ${} }} from \"{other}\"`, or choose another name", d.name);
                out.push(Diag::new(d.span, msg).note(how));
                continue;
            }
            self.declared.insert(d.name.clone(), (d.clone(), module.to_string()));
        }
        out
    }

    /// Compare what the server sets and reads with the types of the signals.
    fn check_types(&self, notes: &Notes) -> Vec<Diag> {
        let mut out = Vec::new();
        for set in &notes.sets {
            let Some((d, module)) = self.declared.get(&set.name) else { continue };
            if let (Some(own), false) = (set.fits.first(), set.fits.contains(&d.shown)) {
                let msg = format!("the signal `${}` is declared as `{}`, and this sets it to `{own}`", d.name, d.shown);
                out.push(Diag::new(set.span, msg).note(format!("it is declared in `{module}`")));
            }
        }
        for (name, kind, span) in &notes.wants {
            let Some((d, module)) = self.declared.get(name) else { continue };
            if let Some(own) = d.kind.filter(|k| k != kind) {
                let msg = format!("the signal `${name}` is {own}, and this needs {kind}");
                out.push(Diag::new(*span, msg).note(format!("it is declared in `{module}`")));
            }
        }
        out
    }

    /// What is wrong in one module, given the whole program.
    pub fn check(&self, claims: &[Claims], notes: &Notes) -> Vec<Diag> {
        let mut out: Vec<Diag> = Vec::new();
        if !self.routes.is_empty() {
            out.extend(claims.iter().flat_map(|c| &c.asks).chain(&notes.asks).filter_map(|a| self.check_ask(a)));
        }
        if !self.open {
            for (path, span) in claims.iter().flat_map(|c| &c.reads) {
                out.extend(self.check_signal(path, *span));
            }
            if !self.signals.0.is_empty() {
                out.extend(notes.reads.iter().flat_map(|r| self.check_read(r)));
            }
        }
        out.extend(self.check_types(notes));
        for read in &notes.reads {
            for field in read.fields.iter().filter(|f| f.iter().any(|p| p.starts_with('_'))) {
                let msg = format!("Datastar doesn't send `${}`, which `{}` needs", field.join("."), read.record);
                out.push(Diag::new(read.span, msg).note("a signal stays in the browser if its name starts with `_`"));
            }
        }
        out.dedup();
        out
    }

    fn check_ask(&self, ask: &Ask) -> Option<Diag> {
        let fits: Vec<&Pattern> = self.routes.iter().filter(|r| r.takes(ask)).collect();
        if fits.iter().any(|r| ask.with(&r.method)) {
            return None;
        }
        // Without a script, a page can only send these two, so one of them helps most.
        let simple = fits
            .iter()
            .find(|r| !matches!(ask.by, By::Datastar | By::Browser) && matches!(r.method.as_str(), "GET" | "POST"));
        if let Some(other) = simple.or(fits.first()) {
            let asked = ask.method.as_deref().unwrap_or("GET or POST");
            let d = Diag::new(ask.span, format!("no route takes {asked} for `{}`", ask.shown));
            let there = format!("there is `{} \"{}\"`", other.method, other.path);
            let action = other.method.to_lowercase();
            return Some(d.note(match (ask.by, simple) {
                (By::Datastar, _) => format!("{there}, so write `@{action}(...)`"),
                (By::Browser, _) => format!("{there}, so write `{action}(...)`"),
                (By::Form, Some(_)) => format!("{there}, so write `method=\"{action}\"`"),
                (By::Form, None) => format!("{there}, but a form can only send GET and POST"),
                (By::Link, Some(_)) => format!("{there}, which takes a `<form method=\"{action}\">`, not a link"),
                (By::Redirect, _) => format!("{there}, but after a redirect, a browser sends GET"),
                (By::Url, _) => format!("{there}, but links and forms can only send GET and POST"),
                (By::Link, None) => format!("{there}, but a link can only send GET"),
            }));
        }
        let d = Diag::new(ask.span, format!("no route takes `{}`", ask.shown));
        let mut paths: Vec<String> = Vec::new();
        for r in self.routes.iter().filter(|r| ask.with(&r.method)) {
            if !paths.contains(&r.path) {
                paths.push(r.path.clone());
            }
        }
        Some(match closest(&ask.shown, &paths) {
            Some(near) => d.note(format!("did you mean `{near}`?")),
            None if (1..=8).contains(&paths.len()) => {
                let all: Vec<String> = paths.iter().map(|p| format!("`{p}`")).collect();
                let asked = ask.method.as_deref().unwrap_or("GET and POST");
                d.note(format!("the program's routes for {asked} are {}", all.join(", ")))
            }
            None => d.note("only addresses in a `route` are known"),
        })
    }

    fn check_signal(&self, path: &Path, span: Span) -> Option<Diag> {
        let (at, known) = self.signals.missing(path)?;
        let name = path[..=at].join(".");
        let d = Diag::new(span, format!("no page has a signal `${name}`"));
        let near =
            |part: &str| closest(part, &known).map(|n| [&path[..at], std::slice::from_ref(n)].concat().join("."));
        if let Some((before, _)) = path[at].split_once('-').filter(|(b, _)| known.iter().any(|k| k == b)) {
            return Some(d.note(format!("a name can have a `-`; to subtract, write `${before} - ...` with spaces")));
        }
        Some(match near(&path[at]) {
            Some(n) => d.note(format!("did you mean `${n}`?")),
            None => d.note(format!("`data-signals:{}=\"...\"` or `data-bind` makes one", dashed(&name))),
        })
    }

    fn check_read(&self, read: &Read) -> Vec<Diag> {
        let mut out = Vec::new();
        for field in &read.fields {
            let Some((at, known)) = self.signals.missing(field) else { continue };
            let name = field[..=at].join(".");
            let d = Diag::new(read.span, format!("no page has a signal `${name}`, which `{}` needs", read.record));
            out.push(match closest(&field[at], &known) {
                Some(near) => {
                    d.note(format!("there is `${}`", [&field[..at], std::slice::from_ref(near)].concat().join(".")))
                }
                None => d.note("if it can be missing, make the field optional with `?`"),
            });
        }
        out
    }
}

/// How an attribute's name writes a signal's.
fn dashed(name: &str) -> String {
    let mut out = String::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() {
            out.push('-');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}
