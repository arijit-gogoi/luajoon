//! A recursive descent parser.
//!
//! Many mistakes are habits from other languages, such as `x != 1`. Where only one
//! thing can be meant, the parser notes the mistake and goes on as if that had been
//! written, so that the types are checked too. After any other mistake it goes on at
//! the next declaration that starts a line.

use crate::ast::*;
use crate::browser;
use crate::datastar::{self, Claims};
use crate::diag::{with_article, Diag, Span};
use crate::html::Hole;
use crate::lexer::{lex, lex_all, unquote, Tok, Token, JOON_ONLY};
use crate::scan::Scan;
use crate::sql::Dialect;

type Res<T> = Result<T, Diag>;

/// Expressions nested deeper than this are rejected, as Lua does.
const MAX_DEPTH: u32 = 190;

/// Whether later versions keep something as it is, said before what a declaration file declares.
pub const STABILITY: [&str; 3] = ["stable", "unstable", "deprecated"];

/// How many answers a cached function keeps unless it says so.
const MAX_ANSWERS: u64 = 1000;

struct Parser<'a> {
    text: &'a str,
    toks: Vec<Token>,
    pos: usize,
    next_id: ExprId,
    /// Between `match` and its `{`, which doesn't start a record there.
    no_record: bool,
    /// Whether a `:` can end this expression, as in `provide printer: Mailer in`.
    service_next: bool,
    /// The next `match` is a statement, so its cases can be blocks.
    match_stat: bool,
    /// Reading a declaration file.
    declarations: bool,
    depth: u32,
    problems: Vec<Diag>,
    datastar: Vec<Claims>,
    /// The first block whose `end` stands further left than its start: the block,
    /// what it is, and the `end`. If the file ends too early, that is where to look.
    crooked: Option<(Span, String, Span)>,
    /// The word before the function that comes next.
    cached: Option<Span>,
    /// The last `else if`, which opens a block of its own.
    else_if: Option<Span>,
}

/// What stands between the braces of a record, an error or an interface.
#[derive(Default)]
struct Body {
    fields: Vec<(Name, Type)>,
    renamed: Vec<(Name, String)>,
    options: Vec<(Name, Vec<(Name, OptionValue)>)>,
    read: Vec<Name>,
    methods: Vec<(Name, FnType)>,
}

/// A module, as far as it can be read.
pub struct Parsed {
    pub module: Module,
    /// The mistakes, in the order of the text.
    pub problems: Vec<Diag>,
    /// Whether every mistake has only one possible meaning, which `module` has.
    pub complete: bool,
}

pub fn parse_all(text: &str, declarations: bool) -> Parsed {
    let lexed = lex_all(text);
    let (mut problems, mut complete) = (lexed.problems, !lexed.guessed);
    let Some(toks) = lexed.toks else {
        return Parsed { module: Module::default(), problems, complete: false };
    };
    let mut p = Parser {
        text,
        toks,
        pos: 0,
        next_id: 0,
        no_record: false,
        service_next: false,
        match_stat: false,
        declarations,
        depth: 0,
        problems: Vec::new(),
        datastar: Vec::new(),
        crooked: None,
        cached: None,
        else_if: None,
    };
    let module = p.module(declarations, &mut complete);
    // A quote that is missing can confuse what follows it.
    if lexed.guessed {
        let near = |d: &Diag| problems.iter().any(|p| (p.span.line..=p.span.line + 1).contains(&d.span.line));
        p.problems.retain(|d| !near(d));
    }
    problems.append(&mut p.problems);
    problems.sort_by_key(|d| d.span);
    problems.dedup_by_key(|d| d.span.start);
    Parsed { module, problems, complete }
}

/// Parse a module without mistakes. `declarations` is true for `.d.joon` files.
pub fn parse(text: &str, declarations: bool) -> Res<Module> {
    let mut all = parse_all(text, declarations);
    if all.problems.is_empty() {
        Ok(all.module)
    } else {
        Err(all.problems.remove(0))
    }
}

fn show(tok: &Tok) -> String {
    match tok {
        Tok::Name(s) | Tok::Num(s) | Tok::Signal(s) => format!("`{s}`"),
        Tok::Kw(s) | Tok::Op(s) => format!("`{s}`"),
        Tok::Str(_) => "a string".into(),
        Tok::HtmlStart | Tok::Datastar(_) | Tok::Html(_) | Tok::HtmlHole(_) | Tok::HtmlEnd => "HTML".into(),
        Tok::TextStart | Tok::Text(_) | Tok::TextHole | Tok::TextEnd => "a text".into(),
        Tok::Eof => "the end of the file".into(),
    }
}

/// Words that start a statement in other languages, and what to write here.
const FOREIGN: &[(&str, &str)] = &[
    ("try", "LuaJoon has no `try`; write `load(x)?` to pass an error on, or `match load(x) { Ok v => ..., NotFound => ... }`"),
    ("switch", "LuaJoon has no `switch`; write `match x { \"a\" => ..., _ => ... }`"),
    (
        "class",
        "LuaJoon has no classes; write `record Name { field: string }`, and methods as `fn Name:method() ... end`",
    ),
    ("struct", "write `record Name { field: string }`"),
    ("trait", "write `interface Name { fn method(): string }`"),
    ("protocol", "write `interface Name { fn method(): string }`"),
    ("impl", "write each method as `fn Name:method() ... end`; a record fits an interface without saying so"),
    ("enum", "write `enum Name { First { field: string }, Second }`"),
    ("elif", "write `elseif`"),
    ("async", "leave `async` out; any function can wait, and calling it waits for its result"),
    ("def", "write `fn name(x: string): string ... end`"),
    ("func", "write `fn name(x: string): string ... end`"),
];

/// What says in JSON that a value is this case: `notPaid` for `NotPaid`, and `url` for `URL`.
pub(crate) fn case_text(name: &str) -> String {
    let upper = name.chars().take_while(char::is_ascii_uppercase).count();
    let lower = if upper > 1 && upper < name.len() { upper - 1 } else { upper };
    name[..lower].to_ascii_lowercase() + &name[lower..]
}

/// For `Order.Paid`.
fn qualified(case: &Name) -> Diag {
    let d = Diag::new(case.span, "a case of an enum goes by its own name");
    d.note(format!("write `{}`, without the enum before it", case.s))
}

/// What a `route` can match. `GET` also answers `HEAD`.
const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS", "QUERY"];
/// Those that are refused when another website sends them; see `sameSite` in web.lua.
const CHANGES: &[&str] = &["POST", "PUT", "PATCH", "DELETE"];

/// The parts of a path such as `/notes/:id(integer)`.
fn segments(path: &str, span: Span) -> Res<Vec<Segment>> {
    let mut out: Vec<Segment> = Vec::new();
    let mut names: Vec<&str> = Vec::new();
    let Some(rest) = path.strip_prefix('/') else { return Err(Diag::new(span, "a path starts with `/`")) };
    // The quote and the first slash come before the first part.
    let mut at = span.start + 2;
    for part in rest.split('/') {
        let here = Span { start: at, end: at + part.len() as u32, line: span.line };
        at = here.end + 1;
        if let Some(Segment::Rest(_)) = out.last() {
            return Err(Diag::new(here, "nothing can follow a part with `*`, which takes the rest of the path"));
        }
        let (kind, name) = match (part.strip_prefix(':'), part.strip_prefix('*')) {
            (Some(name), _) => (':', name),
            (_, Some(name)) => ('*', name),
            _ => {
                if let Some(bad) = part.chars().find(|c| matches!(c, ':' | '*' | '?' | '#' | '%' | '{' | '}' | ' ')) {
                    let d = Diag::new(here, format!("a path can't have `{bad}` here"));
                    return Err(d.note("a value takes a whole part, as in `/notes/:id`"));
                }
                out.push(Segment::Text(part.to_string()));
                continue;
            }
        };
        let (name, of) = match name.split_once('(') {
            Some((name, of @ ("integer)" | "number)"))) if kind == ':' => (name, of),
            Some(_) => {
                let d = Diag::new(here, "a value in a path is text, or a whole number with `:id(integer)`");
                return Err(d.note("`:price(number)` also takes a fraction, as in `1.5`"));
            }
            None => (name, ""),
        };
        let word = matches!(lex(name).as_deref(), Ok([Token { tok: Tok::Name(_), .. }, _]));
        if !word {
            return Err(Diag::new(here, format!("`{kind}` needs a name after it, as in `/notes/:id`")));
        }
        if names.contains(&name) {
            return Err(Diag::new(here, format!("`{name}` is in this path twice")));
        }
        names.push(name);
        let name = Name { s: name.to_string(), span: here };
        out.push(match (kind, of) {
            ('*', _) => Segment::Rest(name),
            (_, "integer)") => Segment::Integer(name),
            (_, "number)") => Segment::Number(name),
            _ => Segment::Any(name),
        });
    }
    Ok(out)
}

impl Parser<'_> {
    // Tokens ------------------------------------------------------------------

    fn tok(&self) -> &Tok {
        &self.toks[self.pos].tok
    }

    fn ahead(&self, n: usize) -> &Tok {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)].tok
    }

    fn span(&self) -> Span {
        self.toks[self.pos].span
    }

    fn prev(&self) -> Span {
        self.toks[self.pos.saturating_sub(1)].span
    }

    fn bump(&mut self) -> Span {
        let span = self.span();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        span
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.tok(), Tok::Op(o) if *o == op)
    }

    fn is_kw(&self, kw: &str) -> bool {
        matches!(self.tok(), Tok::Kw(k) if *k == kw)
    }

    /// A contextual keyword, which is an ordinary name elsewhere.
    fn is_word(&self, word: &str) -> bool {
        matches!(self.tok(), Tok::Name(n) if n == word)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        let yes = self.is_op(op);
        if yes {
            self.bump();
        }
        yes
    }

    fn eat_kw(&mut self, kw: &str) -> bool {
        let yes = self.is_kw(kw);
        if yes {
            self.bump();
        }
        yes
    }

    fn after(&self, n: usize) -> &Token {
        &self.toks[(self.pos + n).min(self.toks.len() - 1)]
    }

    /// Whether the operator `op` follows this token without a space.
    fn joined(&self, op: &str) -> bool {
        matches!(self.ahead(1), Tok::Op(o) if *o == op) && self.span().end == self.after(1).span.start
    }

    /// Note a mistake that has only one possible meaning, and go on.
    fn note(&mut self, span: Span, msg: impl Into<String>) {
        self.problems.push(Diag::new(span, msg));
    }

    fn source(&self, span: Span) -> &str {
        &self.text[span.start as usize..span.end as usize]
    }

    /// How far the line that holds `at` is indented, and whether `at` comes first.
    fn indent(&self, at: Span) -> (usize, bool) {
        let begin = self.text[..at.start as usize].rfind('\n').map_or(0, |i| i + 1);
        let blank = self.text[begin..].bytes().take_while(|c| matches!(c, b' ' | b'\t')).count();
        (blank, begin + blank == at.start as usize)
    }

    /// Say which block probably lacks its `end`.
    fn blame(&self, d: Diag) -> Diag {
        let Some((open, what, end)) = &self.crooked else { return d };
        match self.else_if.filter(|e| e.start > open.start && e.start < end.start) {
            Some(e) => d.note_at(e, "`else if` opens another `if`, which needs an `end` of its own; write `elseif`"),
            None => d
                .note_at(*open, format!("the `end` missing is probably that of this {what}"))
                .note_at(*end, "because this `end`, which closes it, is indented less"),
        }
    }

    /// Whether a declaration starts here, at the beginning of a line.
    fn at_fresh_start(&self) -> bool {
        let starts = match self.tok() {
            Tok::Kw(k) => matches!(*k, "fn" | "export" | "local" | "function"),
            Tok::Name(w) => {
                self.at_type_decl()
                    || self.at_const()
                    || self.at_cached()
                    || self.at_signal()
                    || self.at_cookie()
                    || self.at_test()
                    || matches!(w.as_str(), "import" | "extern")
                    || self.at_stability()
            }
            _ => false,
        };
        starts && self.indent(self.span()) == (0, true)
    }

    fn unexpected<T>(&self, wanted: &str) -> Res<T> {
        Err(Diag::new(self.span(), format!("expected {wanted}, found {}", show(self.tok()))))
    }

    fn op(&mut self, op: &str) -> Res<Span> {
        if self.is_op(op) {
            return Ok(self.bump());
        }
        self.unexpected(&format!("`{op}`"))
    }

    fn kw(&mut self, kw: &str) -> Res<Span> {
        if self.is_kw(kw) {
            return Ok(self.bump());
        }
        self.unexpected(&format!("`{kw}`"))
    }

    /// Close something that was opened at `open`, pointing at it on failure.
    fn close(&mut self, closer: &str, open: Span, what: &str) -> Res<Span> {
        let found = match self.tok() {
            Tok::Op(o) => *o == closer,
            Tok::Kw(k) => *k == closer,
            _ => false,
        };
        if found {
            let end = self.span();
            if closer == "end" && self.crooked.is_none() {
                let (indent, first) = self.indent(end);
                if first && end.line > open.line && indent < self.indent(open).0 {
                    self.crooked = Some((open, what.to_string(), end));
                }
            }
            return Ok(self.bump());
        }
        let ended = closer == "end" && *self.tok() == Tok::Eof;
        let err: Res<Span> = self.unexpected(&format!("`{closer}`"));
        let d =
            err.map_err(
                |d| if open.line == d.span.line { d } else { d.note_at(open, format!("to close this {what}")) },
            );
        d.map_err(|d| if ended { self.blame(d) } else { d })
    }

    fn name(&mut self, what: &str) -> Res<Name> {
        match self.tok().clone() {
            Tok::Name(s) => Ok(Name { s, span: self.bump() }),
            Tok::Kw(k) => Err(Diag::new(self.span(), format!("expected {what}, but `{k}` is a reserved word"))),
            _ => self.unexpected(what),
        }
    }

    /// A field name. LuaJoon's own keywords are allowed, since Lua code uses them.
    fn field_name(&mut self) -> Res<Name> {
        match self.tok() {
            Tok::Kw(k) if JOON_ONLY.contains(k) => Ok(Name { s: k.to_string(), span: self.bump() }),
            _ => self.name("a field name"),
        }
    }

    fn at_field_name(&self) -> bool {
        match self.tok() {
            Tok::Name(_) => true,
            Tok::Kw(k) => JOON_ONLY.contains(k),
            _ => false,
        }
    }

    fn string(&mut self, what: &str) -> Res<(String, Span)> {
        let span = self.span();
        match self.tok().clone() {
            Tok::Str(raw) => {
                self.bump();
                let inner = raw.trim_matches(|c| c == '"' || c == '\'');
                if raw.starts_with('[') || inner.contains('\\') || inner.is_empty() {
                    return Err(Diag::new(span, format!("{what} must be a plain quoted string")));
                }
                Ok((inner.to_string(), span))
            }
            _ => self.unexpected(what),
        }
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_DEPTH {
            return Err(Diag::new(self.span(), "this is nested too deeply"));
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    fn expr_node(&mut self, span: Span, kind: ExprKind) -> Expr {
        self.next_id += 1;
        Expr { id: self.next_id, span, kind }
    }

    // Modules -------------------------------------------------------------------

    fn module(&mut self, declarations: bool, complete: &mut bool) -> Module {
        let mut m = Module::default();
        while *self.tok() != Tok::Eof {
            let start = self.pos;
            if let Err(d) = self.items(&mut m, declarations) {
                self.problems.push(d);
                *complete = false;
                (self.no_record, self.service_next, self.match_stat, self.depth) = (false, false, false, 0);
                (self.crooked, self.cached) = (None, None);
                if self.pos == start {
                    self.bump();
                }
                while *self.tok() != Tok::Eof && !self.at_fresh_start() {
                    self.bump();
                }
            }
        }
        m.end = self.span();
        m.datastar = std::mem::take(&mut self.datastar);
        m
    }

    /// Imports and declarations, up to the end or the first mistake.
    fn items(&mut self, m: &mut Module, declarations: bool) -> Res<()> {
        while *self.tok() != Tok::Eof {
            if self.is_word("import") && matches!(self.ahead(1), Tok::Op("{" | "*") | Tok::Name(_) | Tok::Str(_)) {
                let late = !(m.types.is_empty() && m.stats.is_empty() && m.externs.is_empty());
                if late {
                    return Err(Diag::new(self.span(), "imports must come before everything else"));
                }
                if !matches!(self.ahead(1), Tok::Op("{")) {
                    return Err(Diag::new(self.span(), "write `import { name, other } from \"module\"`"));
                }
                m.imports.push(self.import()?);
                self.eat_op(";");
                continue;
            }
            if self.is_kw("end") {
                return Err(Diag::new(self.span(), "this `end` closes nothing"));
            }
            if self.at_stability() {
                if !declarations {
                    let word = self.source(self.span());
                    let d = format!("`{word}` belongs in a declaration file, named like `lib.d.joon`");
                    return Err(Diag::new(self.span(), d));
                }
                self.bump();
            }
            if self.is_word("extern") && matches!(self.ahead(1), Tok::Name(w) if STABILITY.contains(&w.as_str())) {
                return Err(self.disordered("extern module"));
            }
            if self.is_word("extern") && matches!(self.ahead(1), Tok::Name(n) if n == "module") {
                if !declarations {
                    return Err(Diag::new(
                        self.span(),
                        "`extern module` belongs in a declaration file, named like `lib.d.joon`",
                    ));
                }
                m.externs.push(self.extern_module()?);
                continue;
            }
            if declarations {
                return self.unexpected("`extern module`");
            }
            let exported = self.eat_kw("export");
            if let Some(t) = self.type_decl(&mut m.types)? {
                m.types.push(t);
                self.eat_op(";");
                continue;
            }
            if self.at_signal() {
                m.signals.push(self.signal_decl(exported)?);
                self.eat_op(";");
                continue;
            }
            if self.at_cookie() {
                let stat = self.cookie()?;
                m.stats.push(TopStat { exported, early: false, stat });
                self.eat_op(";");
                continue;
            }
            if self.at_test() && !exported {
                m.stats.push(TopStat { exported, early: false, stat: self.test()? });
                self.eat_op(";");
                continue;
            }
            let early = self.at_const();
            if exported && !self.is_kw("fn") && !self.is_kw("local") && !early && !self.at_cached() {
                return self.unexpected("a declaration after `export`");
            }
            if self.at_cached() {
                self.cached = Some(self.bump());
            } else if self.is_word("cached") && *self.ahead(1) == Tok::Kw("export") {
                return Err(Diag::new(self.span(), "write `export cached fn`, in this order"));
            }
            let stat = if early { self.constant()? } else { self.stat()? };
            if let StatKind::Return(_) = stat.kind {
                return Err(Diag::new(stat.span, "a module can't `return`; mark what it offers with `export`"));
            }
            if let StatKind::Break | StatKind::Continue = stat.kind {
                let word = self.source(stat.span).to_string();
                return Err(Diag::new(stat.span, format!("`{word}` outside a loop")));
            }
            let owned = matches!(&stat.kind, StatKind::Fn(def) if def.owner.is_some());
            if owned && exported {
                self.note(stat.span, "leave out `export`; the functions of a record go wherever the record does");
            }
            m.stats.push(TopStat { exported: exported && !owned, early, stat });
            self.eat_op(";");
        }
        Ok(())
    }

    /// Whether a declaration such as `record` or `service` starts here.
    fn at_type_decl(&self) -> bool {
        let word = |w: &str| {
            matches!(
                w,
                "record" | "enum" | "interface" | "error" | "service" | "type" | "newtype" | "database" | "styles"
            )
        };
        let at =
            |n: usize| matches!(self.ahead(n), Tok::Name(w) if word(w)) && matches!(self.ahead(n + 1), Tok::Name(_));
        at(0) || self.is_word("opaque") && at(1)
    }

    /// `stable`, `unstable` or `deprecated`, before something that is declared. A value can be called so too.
    fn at_stability(&self) -> bool {
        matches!(self.tok(), Tok::Name(w) if STABILITY.contains(&w.as_str()))
            && matches!(self.ahead(1), Tok::Kw("fn" | "function" | "export" | "local") | Tok::Name(_))
    }

    /// For `pure stable fn`, where the second word belongs in front.
    fn disordered(&self, rest: &str) -> Diag {
        let word = self.source(self.after(1).span);
        Diag::new(self.span(), format!("write `{word} {rest}`, in this order"))
    }

    /// `const` starts a statement only when a name follows.
    fn at_const(&self) -> bool {
        self.is_word("const") && matches!(self.ahead(1), Tok::Name(_))
    }

    /// `cached` starts a statement only before a function.
    fn at_cached(&self) -> bool {
        self.is_word("cached") && matches!(self.ahead(1), Tok::Kw("fn" | "function"))
    }

    /// `cookie` starts a declaration only before a name on the same line.
    fn at_cookie(&self) -> bool {
        let next = self.after(1);
        self.is_word("cookie") && matches!(next.tok, Tok::Name(_)) && next.span.line == self.span().line
    }

    /// `test` starts one only before its name on the same line.
    fn at_test(&self) -> bool {
        let next = self.after(1);
        self.is_word("test") && matches!(next.tok, Tok::Str(_)) && next.span.line == self.span().line
    }

    /// `test "a deleted picture is gone" ... end`, which is a function that no code can name.
    fn test(&mut self) -> Res<Stat> {
        let start = self.bump();
        let (what, span) = self.string("the name of a test")?;
        let name = Name { s: test_name(&what), span };
        let body = self.block()?;
        self.close("end", start, "test")?;
        let def = FnDef {
            span: start,
            name: Some(name),
            owner: None,
            generics: Vec::new(),
            params: Vec::new(),
            rest: None,
            sig: Sig::default(),
            cached: None,
            body: FnBody::Block(body),
        };
        Ok(Stat { span: start.to(self.prev()), kind: StatKind::Fn(Box::new(def)) })
    }

    /// `cookie theme: Theme = Dark with { days = 365, domain = site }`, which is a variable with an object for it.
    fn cookie(&mut self) -> Res<Stat> {
        let start = self.bump();
        let name = self.name("the name of the cookie")?;
        if !self.eat_op(":") {
            let d = Diag::new(self.span(), "a cookie needs a type, which says what it can hold");
            return Err(d.note(format!("as in `cookie {}: string = \"\"`, or `: Theme = Dark` with an enum", name.s)));
        }
        let ty = self.ty()?;
        let default = if self.eat_op("=") { Some(self.expr()?) } else { None };
        let (seconds, domain) = if self.is_word("with") { self.cookie_options()? } else { (None, None) };
        let span = start.to(self.prev());
        let decl = CookieDecl { name: name.clone(), ty, start: default, seconds, domain };
        let value = self.expr_node(span, ExprKind::Cookie(Box::new(decl)));
        Ok(Stat { span, kind: StatKind::Local(vec![(name, None)], vec![value]) })
    }

    /// `with { days = 365, domain = site }`, after a cookie: how long it lasts, in seconds, and which
    /// site's subdomains share it.
    fn cookie_options(&mut self) -> Res<(Option<u64>, Option<Expr>)> {
        const DAY: u64 = 24 * 60 * 60;
        self.bump();
        let open = self.op("{")?;
        let (mut seconds, mut domain) = (None, None);
        loop {
            let name = self.field_name()?;
            let twice = match name.s.as_str() {
                "days" | "seconds" => seconds.is_some(),
                "domain" => domain.is_some(),
                _ => {
                    let d = Diag::new(name.span, format!("a cookie has no option `{}`", name.s));
                    return Err(d.note(
                        "it takes how long the browser keeps it, `days` or `seconds`, and `domain`, the site whose subdomains share it",
                    ));
                }
            };
            if twice {
                return Err(Diag::new(
                    name.span,
                    "this is said already; write `days`, `seconds` or `domain` only once",
                ));
            }
            self.op("=")?;
            match name.s.as_str() {
                "domain" => domain = Some(self.expr()?),
                "days" => seconds = Some(self.lifetime(&name, DAY)?),
                _ => seconds = Some(self.lifetime(&name, 1)?),
            }
            if !self.eat_op(",") || self.is_op("}") {
                break;
            }
        }
        self.close("}", open, "list of options")?;
        Ok((seconds, domain))
    }

    /// The number after `days =` or `seconds =`, in seconds.
    fn lifetime(&mut self, name: &Name, unit: u64) -> Res<u64> {
        /// Browsers make anything longer this long.
        const MOST_DAYS: u64 = 400;
        let count = match self.tok() {
            Tok::Num(n) => n.parse::<u64>().ok().filter(|n| *n > 0),
            _ => None,
        };
        let Some(count) = count else {
            let msg = format!("`{0}` is a whole number of at least 1, as in `with {{ {0} = 30 }}`", name.s);
            return Err(Diag::new(self.span(), msg));
        };
        if count > MOST_DAYS * 24 * 60 * 60 / unit {
            return Err(Diag::new(self.span(), format!("browsers keep a cookie for {MOST_DAYS} days at most")));
        }
        self.bump();
        Ok(count * unit)
    }

    /// `with { max = 500 }`, after the signature of a cached function.
    fn most_answers(&mut self) -> Res<u64> {
        self.bump();
        let open = self.op("{")?;
        let name = self.field_name()?;
        if name.s != "max" {
            let d = Diag::new(name.span, format!("a cached function has no option `{}`", name.s));
            return Err(d.note("it only takes how many answers to keep, as in `with { max = 500 }`"));
        }
        self.op("=")?;
        let max = match self.tok() {
            Tok::Num(n) => n.parse::<u64>().ok().filter(|n| (1..1 << 53).contains(n)),
            _ => None,
        };
        let Some(max) = max else {
            return Err(Diag::new(self.span(), "`max` is a whole number of at least 1, as in `with { max = 500 }`"));
        };
        self.bump();
        self.eat_op(",");
        self.close("}", open, "list of options")?;
        Ok(max)
    }

    fn constant(&mut self) -> Res<Stat> {
        let start = self.bump();
        let name = self.name("a name")?;
        let ty = if self.eat_op(":") { Some(self.ty()?) } else { None };
        self.op("=")?;
        let kind = StatKind::Local(vec![(name, ty)], vec![self.expr()?]);
        Ok(Stat { span: start.to(self.prev()), kind })
    }

    fn import(&mut self) -> Res<Import> {
        self.bump();
        self.op("{")?;
        let mut names = Vec::new();
        while names.is_empty() || self.eat_op(",") && !self.is_op("}") {
            names.push(match self.tok() {
                Tok::Signal(_) => self.signal()?,
                _ => self.name("a name to import")?,
            });
        }
        self.op("}")?;
        if !self.is_word("from") {
            return self.unexpected("`from`");
        }
        self.bump();
        let (from, from_span) = self.string("the module name")?;
        Ok(Import { names, from, from_span })
    }

    fn extern_module(&mut self) -> Res<Extern> {
        let open = self.bump();
        self.bump();
        let (module, span) = self.string("the module name")?;
        let mut e = Extern { module, span, types: Vec::new(), members: Vec::new(), pure: Vec::new() };
        while !self.is_kw("end") {
            // Only `luajoon doc` uses this so far, and reads it from the text.
            if self.at_stability() {
                self.bump();
            }
            // A value can be called `pure` too.
            if self.is_word("pure") && matches!(self.ahead(1), Tok::Kw("fn") | Tok::Name(_)) {
                if matches!(self.ahead(1), Tok::Name(w) if STABILITY.contains(&w.as_str()))
                    && !matches!(self.ahead(2), Tok::Op(":"))
                {
                    return Err(self.disordered("pure"));
                }
                self.bump();
                let Some(member) = self.member()? else { return self.unexpected("a function after `pure`") };
                e.pure.push(member.0.span);
                e.members.push(member);
            } else if let Some(t) = self.type_decl(&mut e.types)? {
                e.types.push(t);
            } else if let Some(member) = self.member()? {
                e.members.push(member);
            } else {
                return self.close("end", open, "module").map(|_| e);
            }
            if !self.eat_op(",") {
                self.eat_op(";");
            }
        }
        self.bump();
        Ok(e)
    }

    /// Words such as `record` and `type` start a declaration only when a name follows, so
    /// `error("x")` and `type(x)` are still calls. The cases of an enum are added to `cases`.
    fn type_decl(&mut self, cases: &mut Vec<TypeDecl>) -> Res<Option<TypeDecl>> {
        if !self.at_type_decl() {
            return Ok(None);
        }
        // A type can be called `opaque` too.
        let opaque = self.is_word("opaque");
        let start = self.span();
        if opaque {
            self.bump();
        }
        let Tok::Name(word) = self.tok().clone() else { return Ok(None) };
        if opaque && word != "record" {
            let d =
                Diag::new(start.to(self.span()), format!("only a record can be `opaque`, not {}", with_article(&word)));
            return Err(match word.as_str() {
                "enum" | "type" | "newtype" => {
                    d.note("put it in a field of one, as in `opaque record Name { value: ... }`")
                }
                _ => d,
            });
        }
        self.bump();
        let name = self.name("a name")?;
        let open = matches!(word.as_str(), "record" | "enum" | "interface" | "type");
        let generics = if open { self.generics()? } else { Vec::new() };
        let mut derives = Vec::new();
        if matches!(word.as_str(), "record" | "enum" | "type") && self.is_word("derives") {
            self.bump();
            derives = self.names(",", "what to derive, such as `Json`")?;
        }
        let mut body = Body::default();
        let kind = match word.as_str() {
            "record" | "interface" | "error" => {
                body = self.fields(&word)?;
                if let (Some((name, _)), true) = (body.renamed.first(), word != "record") {
                    return Err(Diag::new(name.span, "only the fields of a record can have another name outside"));
                }
                if let (Some((name, _)), true) = (body.options.first(), word != "record") {
                    return Err(Diag::new(name.span, "only the fields of a record can have options"));
                }
                let fields = std::mem::take(&mut body.fields);
                match word.as_str() {
                    "record" => TypeDeclKind::Record(fields),
                    "interface" => TypeDeclKind::Interface(fields),
                    _ => TypeDeclKind::Error(fields),
                }
            }
            "enum" => TypeDeclKind::Enum(self.cases(&name, &generics, &derives, cases)?),
            "database" => {
                if !self.is_word("from") {
                    return self.unexpected("`from` and what makes the tables, as in `from \"migrations\"`");
                }
                self.bump();
                let postgres = self.is_word("postgres");
                if postgres || self.is_word("sqlite") {
                    self.bump();
                }
                let dialect = if postgres { Dialect::Postgres } else { Dialect::Sqlite };
                let (path, path_span) = self.string("the path of the directory with the migrations")?;
                TypeDeclKind::Database(DatabaseDecl { dialect, path, path_span, schema: None })
            }
            "styles" => {
                if !self.is_word("from") {
                    return self.unexpected("`from` and the file with the CSS, as in `from \"card.css\"`");
                }
                self.bump();
                let (path, path_span) = self.string("the path of the CSS file")?;
                TypeDeclKind::Styles(StylesDecl { path, path_span, sheet: None })
            }
            "newtype" => {
                self.op("=")?;
                TypeDeclKind::Newtype(self.ty()?)
            }
            "type" => {
                self.op("=")?;
                TypeDeclKind::Alias(self.ty()?)
            }
            _ => {
                let mut members = Vec::new();
                while let Some(member) = self.member()? {
                    members.push(member);
                    self.eat_op(",");
                }
                self.close("end", name.span, "service")?;
                TypeDeclKind::Service(members)
            }
        };
        let Body { renamed, options, read, methods, .. } = body;
        Ok(Some(TypeDecl { name, generics, derives, renamed, options, read, methods, case: None, opaque, kind }))
    }

    /// `with { tag = "type" } { Paid as "payment.paid" { total: number }, Unpaid }`. Adds the
    /// cases to `out`, and returns their names.
    fn cases(
        &mut self,
        of: &Name,
        generics: &[GenericName],
        derives: &[Name],
        out: &mut Vec<TypeDecl>,
    ) -> Res<Vec<Name>> {
        let mut tag = "kind".to_string();
        if self.is_word("with") {
            self.bump();
            for (name, value) in self.options()? {
                match value {
                    OptionValue::Literal(s) if name.s == "tag" && s.starts_with(['"', '\'']) => tag = unquote(&s).0,
                    _ => {
                        let d = Diag::new(name.span, "the only option of an enum is `tag`, a text");
                        return Err(
                            d.note("it names the field that says which case it is, as in `with { tag = \"type\" }`")
                        );
                    }
                }
                if tag == "_tag" || tag.is_empty() {
                    return Err(Diag::new(name.span, format!("the tag can't be called \"{tag}\"")));
                }
            }
        }
        let open = self.op("{")?;
        let mut names: Vec<Name> = Vec::new();
        let mut texts: Vec<String> = Vec::new();
        while !self.is_op("}") {
            if self.is_kw("fn") {
                let d = Diag::new(self.span(), "a method goes below the enum it belongs to");
                return Err(d.note(format!("write `fn {}:name() ... end` there", of.s)));
            }
            let name = self.name("the name of a case")?;
            if self.is_op("=") {
                let d = Diag::new(self.span(), "a case has no value of its own");
                return Err(d.note(format!("to choose its text in JSON, write `{} as \"text\"`", name.s)));
            }
            let mut text = case_text(&name.s);
            if self.is_word("as") {
                self.bump();
                text = self.string("the text of this case")?.0;
            }
            if let Some(i) = texts.iter().position(|t| *t == text) {
                let msg = format!("`{}` and `{}` both have the text \"{text}\"", names[i].s, name.s);
                return Err(Diag::new(name.span, msg).note("give one of them another, as in `Name as \"text\"`"));
            }
            if self.is_op("(") {
                let d = Diag::new(self.span(), "the fields of a case have names");
                return Err(d.note(format!("write them in braces, as in `{} {{ value: number }}`", name.s)));
            }
            let body = if self.is_op("{") { self.fields("case")? } else { Body::default() };
            let renamed = body.renamed.iter().filter(|(_, outside)| *outside == tag).map(|(n, _)| n);
            let named = body.fields.iter().map(|(n, _)| n).filter(|n| n.s == tag);
            if let Some(field) = named.chain(renamed).next() {
                let d = Diag::new(field.span, format!("`{tag}` is the field that says which case this is"));
                return Err(d.note(format!(
                    "call this one something else, or the other, as in `enum {} with {{ tag = \"case\" }}`",
                    of.s
                )));
            }
            let used = |g: &&GenericName| {
                g.kind == GenericKind::Type && body.fields.iter().any(|(_, t)| t.mentions(&g.name.s))
            };
            out.push(TypeDecl {
                name: name.clone(),
                generics: generics.iter().filter(used).cloned().collect(),
                derives: derives.to_vec(),
                renamed: body.renamed,
                options: body.options,
                read: body.read,
                methods: Vec::new(),
                case: Some(CaseOf { tag: tag.clone(), text: text.clone() }),
                opaque: false,
                kind: TypeDeclKind::Record(body.fields),
            });
            names.push(name);
            texts.push(text);
            if !self.eat_op(",") {
                if !self.is_op("}") {
                    return self.unexpected("`,` or `}` after a case");
                }
                break;
            }
        }
        self.close("}", open, "list of cases")?;
        if names.is_empty() {
            return Err(Diag::new(of.span, format!("the enum `{}` needs at least one case", of.s)));
        }
        Ok(names)
    }

    /// In a service or an `extern module`: `fn find(id: string): User?` or `path: string`,
    /// if there is another.
    fn member(&mut self) -> Res<Option<(Name, Type)>> {
        if self.is_kw("fn") {
            let start = self.bump();
            let name = self.field_name()?;
            let kind = TypeKind::Fn(Box::new(self.fn_type()?));
            return Ok(Some((name, Type { span: start.to(self.prev()), kind })));
        }
        if !self.at_field_name() {
            return Ok(None);
        }
        let name = self.field_name()?;
        let typed = self.eat_op(":");
        if self.is_kw("fn") || !typed && (self.is_op("(") || self.is_op("<")) {
            return Err(Diag::new(name.span, format!("write a function here as `fn {}(...)`", name.s)));
        }
        if !typed {
            return self.unexpected("`:`");
        }
        Ok(Some((name, self.ty()?)))
    }

    fn fields(&mut self, word: &str) -> Res<Body> {
        let open = self.op("{")?;
        let mut out = Body::default();
        while !self.is_op("}") {
            if self.is_kw("fn") && matches!(self.ahead(1), Tok::Name(_) | Tok::Kw(_)) {
                let at = self.bump();
                let name = self.field_name()?;
                if word != "interface" && !(word == "record" && self.declarations) {
                    let d = Diag::new(at.to(name.span), "a method goes below the record it belongs to");
                    return Err(d.note(format!("write `fn Name:{}() ... end` there", name.s)));
                }
                out.methods.push((name, self.fn_type()?));
                if !self.eat_op(",") {
                    break;
                }
                continue;
            }
            // `read` is also a good name for a field.
            let read = self.is_word("read")
                && match self.ahead(1) {
                    Tok::Name(n) => n != "as" || !matches!(self.ahead(2), Tok::Str(_)),
                    Tok::Kw(k) => JOON_ONLY.contains(k),
                    _ => false,
                };
            if read || self.is_word("readonly") && matches!(self.ahead(1), Tok::Name(_)) {
                if !read {
                    self.note(self.span(), "write `read` instead of `readonly`");
                }
                self.bump();
                out.read.push(Name { s: String::new(), span: self.span() });
            }
            let name = self.field_name()?;
            if let Some(r) = out.read.last_mut().filter(|r| r.span == name.span) {
                r.s = name.s.clone();
            }
            if self.is_word("as") {
                self.bump();
                out.renamed.push((name.clone(), self.string("the name outside")?.0));
            }
            self.op(":")?;
            let ty = self.ty()?;
            if self.is_word("with") {
                self.bump();
                let options = self.options()?;
                out.options.push((name.clone(), options));
            }
            out.fields.push((name, ty));
            if !self.eat_op(",") {
                break;
            }
        }
        self.close("}", open, "list of fields")?;
        Ok(out)
    }

    /// `{ max = 80, label = "Title" }`
    fn options(&mut self) -> Res<Vec<(Name, OptionValue)>> {
        let open = self.op("{")?;
        let mut out: Vec<(Name, OptionValue)> = Vec::new();
        while !self.is_op("}") {
            let name = self.field_name()?;
            if out.iter().any(|(n, _)| n.s == name.s) {
                return Err(Diag::new(name.span, format!("`{}` is given twice", name.s)));
            }
            self.op("=")?;
            let minus = if self.eat_op("-") { "-" } else { "" };
            let value = match self.tok().clone() {
                Tok::Num(n) => OptionValue::Literal(format!("{minus}{n}")),
                Tok::Str(s) if minus.is_empty() => OptionValue::Literal(s),
                Tok::Kw(k @ ("true" | "false")) if minus.is_empty() => OptionValue::Literal(k.to_string()),
                Tok::Name(s) if minus.is_empty() => OptionValue::Name(Name { s, span: self.span() }),
                _ => return self.unexpected("a string, a number, `true`, `false` or the name of a function"),
            };
            self.bump();
            out.push((name, value));
            if !self.eat_op(",") {
                break;
            }
        }
        self.close("}", open, "list of options")?;
        Ok(out)
    }

    fn generics(&mut self) -> Res<Vec<GenericName>> {
        let mut out = Vec::new();
        if !self.eat_op("<") {
            return Ok(out);
        }
        loop {
            self.old_words()?;
            let kind = if self.eat_kw("fails") {
                GenericKind::Errors
            } else if self.eat_needs() {
                GenericKind::Services
            } else {
                GenericKind::Type
            };
            out.push(GenericName { kind, name: self.name("a type parameter")? });
            if !self.eat_op(",") {
                break;
            }
        }
        self.close_angle()?;
        Ok(out)
    }

    /// `>` may have been read as the start of `>=`, as in `local x: Box<T>= y`.
    fn close_angle(&mut self) -> Res<()> {
        if self.is_op(">=") {
            self.toks[self.pos].tok = Tok::Op("=");
            self.toks[self.pos].span.start += 1;
            return Ok(());
        }
        self.op(">").map(|_| ())
    }

    // Types ---------------------------------------------------------------------

    fn ty(&mut self) -> Res<Type> {
        let t = self.return_type()?;
        if let TypeKind::Tuple(_) = t.kind {
            return Err(Diag::new(t.span, "several values are only allowed as the result of a declared function"));
        }
        Ok(t)
    }

    /// A type, or a list of result types such as `(string?, string?)`.
    fn return_type(&mut self) -> Res<Type> {
        self.deeper(|p| {
            let first = p.optional_type()?;
            if !p.is_op("|") || matches!(first.kind, TypeKind::Tuple(_)) {
                return Ok(first);
            }
            let mut all = vec![first];
            while p.eat_op("|") {
                all.push(p.optional_type()?);
            }
            Ok(Type { span: all[0].span.to(p.prev()), kind: TypeKind::Union(all) })
        })
    }

    fn optional_type(&mut self) -> Res<Type> {
        // Before a list or a map on the same line, `read` isn't the name of a type.
        let read = self.is_word("read") || self.is_word("readonly");
        let follows = matches!(self.ahead(1), Tok::Name(_) | Tok::Str(_) | Tok::Op("{" | "(") | Tok::Kw("fn"));
        if read && follows && self.after(1).span.line == self.span().line {
            if self.is_word("readonly") {
                self.note(self.span(), "write `read` instead of `readonly`");
            }
            let start = self.bump();
            let inner = self.deeper(|p| p.optional_type())?;
            return Ok(Type { span: start.to(inner.span), kind: TypeKind::Read(Box::new(inner)) });
        }
        let mut t = self.prim_type()?;
        loop {
            let same_line = self.span().line == self.prev().line;
            if matches!(t.kind, TypeKind::Tuple(_)) || !same_line {
                return Ok(t);
            }
            let kind = if self.is_op("[") {
                self.bump();
                self.op("]")?;
                TypeKind::Array(Box::new(t.clone()))
            } else if self.eat_op("?") {
                TypeKind::Optional(Box::new(t.clone()))
            } else {
                return Ok(t);
            };
            t = Type { span: t.span.to(self.prev()), kind };
        }
    }

    fn prim_type(&mut self) -> Res<Type> {
        let start = self.span();
        let kind = match self.tok().clone() {
            Tok::Kw("nil") => {
                self.bump();
                TypeKind::Nil
            }
            Tok::Str(raw) => {
                self.bump();
                TypeKind::Text(unquote(&raw).0)
            }
            Tok::Name(n) if n == "layer" => {
                self.bump();
                let names = self.names("&", "a service")?;
                TypeKind::Layer(names, Box::new(self.effects(None)?))
            }
            Tok::Name(_) => {
                let name = self.name("a type")?;
                let mut args = Vec::new();
                let basic =
                    matches!(name.s.as_str(), "boolean" | "number" | "integer" | "string" | "unknown" | "never");
                if !basic && self.eat_op("<") {
                    loop {
                        args.push(self.ty()?);
                        if !self.eat_op(",") {
                            break;
                        }
                    }
                    self.close_angle()?;
                }
                TypeKind::Name(name, args)
            }
            Tok::Op("{") => {
                self.bump();
                if !self.is_op("[") {
                    return Err(Diag::new(start, "expected a map type like `{[string]: number}`")
                        .note("for an array, write `T[]`; for named fields, declare a `record`"));
                }
                self.bump();
                let key = self.ty()?;
                self.op("]")?;
                self.op(":")?;
                let value = self.ty()?;
                self.close("}", start, "map type")?;
                TypeKind::Map(Box::new(key), Box::new(value))
            }
            Tok::Op("(") => {
                self.bump();
                if matches!(self.tok(), Tok::Name(_)) && matches!(self.ahead(1), Tok::Op(":")) {
                    return Err(Diag::new(start, "a function's type is written `fn(x: number): number`"));
                }
                let mut all = Vec::new();
                while !self.is_op(")") {
                    all.push(self.ty()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.close(")", start, "type")?;
                if all.len() == 1 {
                    let mut t = all.remove(0);
                    t.span = start.to(self.prev());
                    return Ok(t);
                }
                TypeKind::Tuple(all)
            }
            Tok::Kw("fn") => {
                self.bump();
                TypeKind::Fn(Box::new(self.fn_type()?))
            }
            _ => return self.unexpected("a type"),
        };
        Ok(Type { span: start.to(self.prev()), kind })
    }

    /// The type of a function, after `fn` or a method's name.
    fn fn_type(&mut self) -> Res<FnType> {
        let generics = self.generics()?;
        let open = self.op("(")?;
        let mut params = Vec::new();
        let mut variadic = None;
        while !self.is_op(")") {
            let rest = self.eat_op("...");
            let named = self.at_field_name() && matches!(self.ahead(1), Tok::Op(":"));
            let name = if named {
                let n = self.field_name()?;
                self.bump();
                Some(n)
            } else {
                None
            };
            let ty = self.ty()?;
            if rest {
                variadic = Some(ty);
                break;
            }
            params.push((name, ty));
            if !self.eat_op(",") {
                break;
            }
        }
        self.close(")", open, "parameter list")?;
        Ok(FnType { generics, params, variadic, sig: self.signature()? })
    }

    fn signature(&mut self) -> Res<Sig> {
        let arrow = self.is_op("-") && self.joined(">");
        if arrow {
            self.note(self.span().to(self.after(1).span), "write `:` before the result type, instead of `->`");
            self.bump();
        }
        let ret = if arrow || self.is_op(":") {
            self.bump();
            Some(self.return_type()?)
        } else {
            None
        };
        self.effects(ret)
    }

    /// The part of a signature after the result type.
    fn effects(&mut self, ret: Option<Type>) -> Res<Sig> {
        let mut sig = Sig { ret, ..Sig::default() };
        self.old_words()?;
        if self.eat_kw("fails") {
            sig.errors = Some(self.names("|", "an error")?);
        }
        self.old_words()?;
        if self.eat_needs() {
            sig.services = Some(self.names("&", "a service")?);
        }
        Ok(sig)
    }

    /// `needs` before the name of a service. Anywhere else it is an ordinary name.
    fn eat_needs(&mut self) -> bool {
        // At the end of a line that it didn't begin, the service is still missing.
        let line = self.span().line;
        let unfinished = self.prev().line == line && self.after(1).span.line > line;
        let yes = self.is_word("needs") && (unfinished || matches!(self.ahead(1), Tok::Name(_)));
        if yes {
            self.bump();
        }
        yes
    }

    /// Point out what signatures looked like before.
    fn old_words(&self) -> Res<()> {
        if self.is_op("!") {
            return Err(Diag::new(self.span(), "write `fails` instead of `!`"));
        }
        if self.is_word("uses") && matches!(self.ahead(1), Tok::Name(_)) {
            return Err(Diag::new(self.span(), "write `needs` instead of `uses`"));
        }
        Ok(())
    }

    fn names(&mut self, sep: &str, what: &str) -> Res<Vec<Name>> {
        let mut out = vec![self.name(what)?];
        while self.eat_op(sep) {
            out.push(self.name(what)?);
        }
        Ok(out)
    }

    // Statements ------------------------------------------------------------------

    /// Statements up to a token that ends a block, which isn't consumed.
    fn block(&mut self) -> Res<Block> {
        let outer_record = std::mem::replace(&mut self.no_record, false);
        let outer_service = std::mem::replace(&mut self.service_next, false);
        let r = self.deeper(|p| {
            let mut stats = Vec::new();
            loop {
                let ends = match p.tok() {
                    Tok::Kw(k) => matches!(*k, "end" | "else" | "elseif" | "until"),
                    Tok::Eof => true,
                    _ => false,
                };
                if ends {
                    return Ok(Block { stats, close: p.span() });
                }
                if p.is_kw("export") || p.at_type_decl() {
                    let d = Diag::new(p.span(), "declarations must be at the top level of a module");
                    let lost = p.crooked.is_none() && p.indent(p.span()) == (0, true);
                    return Err(p.blame(if lost { d.note("is an `end` missing above this?") } else { d }));
                }
                if p.at_test() {
                    let d = Diag::new(p.span(), "a test goes at the top level of a file, not inside something else");
                    return Err(p.blame(d));
                }
                let stat = p.stat()?;
                let owner = if let StatKind::Fn(def) = &stat.kind { def.owner.as_ref() } else { None };
                if let Some(o) = owner {
                    return Err(Diag::new(o.name.span, "the functions of a record go at the top level of a module"));
                }
                let last = matches!(stat.kind, StatKind::Return(_) | StatKind::Break | StatKind::Continue);
                stats.push(stat);
                p.eat_op(";");
                if last && !matches!(p.tok(), Tok::Kw("end" | "else" | "elseif" | "until") | Tok::Eof) {
                    return Err(Diag::new(p.span(), "nothing can follow `return`, `break` or `continue` in a block"));
                }
            }
        });
        (self.no_record, self.service_next) = (outer_record, outer_service);
        r
    }

    fn stat(&mut self) -> Res<Stat> {
        let start = self.span();
        let kind = match self.tok().clone() {
            Tok::Kw("local") => self.local()?,
            Tok::Kw(word @ ("fn" | "function")) if matches!(self.ahead(1), Tok::Name(_)) => {
                if word == "function" {
                    self.note(start, "write `fn` instead of `function`");
                }
                self.bump();
                let name = self.name("a function name")?;
                let mut generics = self.generics()?;
                if !self.is_op(":") && !self.is_op(".") {
                    return self.fn_stat(start, name, None, generics);
                }
                let method = self.is_op(":");
                self.bump();
                let member = self.field_name()?;
                let count = generics.len();
                generics.append(&mut self.generics()?);
                let full = format!("{}{}{}", name.s, if method { ":" } else { "." }, member.s);
                let full = Name { s: full, span: member.span };
                let owner = Owner { name, generics: count, member, method };
                return self.fn_stat(start, full, Some(owner), generics);
            }
            Tok::Kw("goto") => return Err(Diag::new(start, "LuaJoon has no `goto`")),
            Tok::Kw("provide") => {
                self.bump();
                let mut given = Vec::new();
                while given.is_empty() || !self.is_kw("in") {
                    let value = self.provided()?;
                    given.push(if self.eat_op(":") {
                        Given::Value(value, self.name("a service")?)
                    } else {
                        Given::Layer(value)
                    });
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.kw("in")?;
                let body = self.block()?;
                self.close("end", start, "`provide`")?;
                StatKind::Provide(given, body)
            }
            Tok::Kw("do") => {
                self.bump();
                let body = self.block()?;
                self.close("end", start, "`do`")?;
                StatKind::Do(body)
            }
            Tok::Kw("while") => {
                self.bump();
                let cond = self.expr()?;
                self.opener("do")?;
                let body = self.block()?;
                self.close("end", start, "`while`")?;
                StatKind::While(cond, body)
            }
            Tok::Kw("repeat") => {
                self.bump();
                let body = self.block()?;
                self.close("until", start, "`repeat`")?;
                StatKind::Repeat(body, self.expr()?)
            }
            Tok::Kw("if") => self.if_stat()?,
            Tok::Kw("for") => self.for_stat()?,
            Tok::Kw("return") => {
                self.bump();
                let done =
                    self.is_op(";") || matches!(self.tok(), Tok::Kw("end" | "else" | "elseif" | "until") | Tok::Eof);
                StatKind::Return(if done { Vec::new() } else { self.expr_list()? })
            }
            Tok::Kw("break") => {
                self.bump();
                StatKind::Break
            }
            _ => match self.foreign_stat()? {
                Some(kind) => kind,
                None => self.expr_stat()?,
            },
        };
        Ok(Stat { span: start.to(self.prev()), kind })
    }

    fn fn_stat(&mut self, start: Span, name: Name, owner: Option<Owner>, generics: Vec<GenericName>) -> Res<Stat> {
        let mut def = self.function(start, Some(name), generics)?;
        if let Some(o) = owner.as_ref().filter(|o| o.method) {
            // What `self` is follows from the name.
            let named = |n: &Name| Type { span: o.name.span, kind: TypeKind::Name(n.clone(), Vec::new()) };
            let args = def.generics[..o.generics].iter().map(|g| named(&g.name)).collect();
            let ty = Type { span: o.name.span, kind: TypeKind::Name(o.name.clone(), args) };
            let name = Name { s: "self".into(), span: o.name.span };
            if let Some(p) = def.params.iter().find(|p| p.name.s == "self") {
                let d = Diag::new(p.name.span, "a method written with `:` has `self` already; leave it out");
                self.problems.push(d);
                def.params.retain(|p| p.name.s != "self");
            }
            def.params.insert(0, Param { name, ty: Some(ty), default: None });
        }
        def.owner = owner;
        Ok(Stat { span: start.to(self.prev()), kind: StatKind::Fn(Box::new(def)) })
    }

    /// `continue`, or a statement as in another language, where nothing else can be meant.
    fn foreign_stat(&mut self) -> Res<Option<StatKind>> {
        let (start, next) = (self.span(), self.after(1).clone());
        let Tok::Name(word) = self.tok() else { return Ok(None) };
        let same_line = next.span.line == start.line;
        let named = same_line && matches!(next.tok, Tok::Name(_));
        match word.as_str() {
            "const" if named => {
                let d = Diag::new(start, "`const` belongs at the top level of a module");
                self.problems.push(d.note("its value is worked out while compiling; use `local` here"));
                return self.local().map(Some);
            }
            "signal" if matches!(next.tok, Tok::Signal(_)) => {
                let d = Diag::new(start, "a signal is declared at the top level of a module");
                return Err(d.note("it belongs to the whole page, however often this function runs"));
            }
            "cookie" if named => {
                let d = Diag::new(start, "a cookie is declared at the top level of a module");
                return Err(d.note("then everything that reads or sets it agrees on what it can hold"));
            }
            "cached" if matches!(next.tok, Tok::Kw("fn" | "function")) => {
                let d = Diag::new(start, "a `cached` function belongs at the top level of a module");
                return Err(d.note("in here it would start without answers each time, and could use what is around it"));
            }
            "let" | "var" if named => {
                let msg = format!("write `local` instead of `{word}`");
                self.note(start, msg);
                return self.local().map(Some);
            }
            "throw" | "raise" if named => {
                let msg = format!("write `fail` instead of `{word}`");
                self.note(start, msg);
                self.bump();
                let value = self.expr()?;
                let span = start.to(value.span);
                return Ok(Some(StatKind::Expr(self.expr_node(span, ExprKind::Fail(Box::new(value))))));
            }
            "continue" if !same_line || matches!(next.tok, Tok::Kw(_) | Tok::Op(";") | Tok::Eof) => {
                self.bump();
                return Ok(Some(StatKind::Continue));
            }
            _ => {}
        }
        let help = FOREIGN.iter().find(|(w, _)| w == word).map(|(_, help)| *help);
        let opens = named
            || same_line && matches!(next.tok, Tok::Kw("fn" | "function"))
            || word == "try" && next.tok == Tok::Op("{");
        match help {
            Some(help) if opens => Err(Diag::new(start, help)),
            _ => Ok(None),
        }
    }

    /// `then` or `do`, where a brace is a habit from other languages.
    fn opener(&mut self, word: &str) -> Res<Span> {
        let brace = self.is_op("{");
        self.kw(word).map_err(|d| if brace { d.note(format!("a block has no braces: `{word} ... end`")) } else { d })
    }

    fn local(&mut self) -> Res<StatKind> {
        self.bump();
        if self.is_kw("fn") || self.is_kw("function") {
            return Err(Diag::new(self.span(), "functions are always local; write `fn name(...)`"));
        }
        let mut names = Vec::new();
        loop {
            let name = self.name("a variable name")?;
            if self.is_op("<") {
                return Err(Diag::new(self.span(), "a `local` can't have attributes such as `<const>`"));
            }
            let ty = if self.eat_op(":") { Some(self.ty()?) } else { None };
            names.push((name, ty));
            if !self.eat_op(",") {
                break;
            }
        }
        let values = if self.eat_op("=") { self.expr_list()? } else { Vec::new() };
        Ok(StatKind::Local(names, values))
    }

    fn if_stat(&mut self) -> Res<StatKind> {
        let start = self.span();
        let mut arms = Vec::new();
        loop {
            self.bump(); // `if` or `elseif`
            let cond = self.expr()?;
            self.opener("then")?;
            arms.push((cond, self.block()?));
            if !self.is_kw("elseif") {
                break;
            }
        }
        let other = if self.is_kw("else") {
            let at = self.bump();
            if self.is_kw("if") && self.span().line == at.line {
                self.else_if = Some(at.to(self.span()));
            }
            Some(self.block()?)
        } else {
            None
        };
        self.close("end", start, "`if`")?;
        Ok(StatKind::If(arms, other))
    }

    fn for_stat(&mut self) -> Res<StatKind> {
        let start = self.bump();
        let mut names = vec![self.name("a variable name")?];
        if self.eat_op("=") {
            let bounds = self.expr_list()?;
            if !(2..=3).contains(&bounds.len()) {
                return Err(Diag::new(start, "a numeric `for` needs a start, a limit and an optional step"));
            }
            self.opener("do")?;
            let body = self.block()?;
            self.close("end", start, "`for`")?;
            return Ok(StatKind::NumFor(names.remove(0), bounds, body));
        }
        while self.eat_op(",") {
            names.push(self.name("a variable name")?);
        }
        self.kw("in")?;
        let iter = self.expr()?;
        if self.is_op(",") {
            return Err(Diag::new(self.span(), "`for` loops over one call, such as `ipairs(xs)`"));
        }
        self.opener("do")?;
        let body = self.block()?;
        self.close("end", start, "`for`")?;
        Ok(StatKind::GenFor(names, iter, body))
    }

    fn expr_stat(&mut self) -> Res<StatKind> {
        self.match_stat = self.at_match();
        let first = self.expr()?;
        let op = match self.tok() {
            Tok::Op(op) if self.joined("=") || self.joined("+") => *op,
            _ => "",
        };
        if matches!(op, "+" | "-" | "*" | "/" | "%" | "^" | "..") {
            let span = self.span().to(self.after(1).span);
            let one = self.source(span) == "++";
            if one {
                self.note(span, format!("LuaJoon has no `++`; write `{} += 1`", self.source(first.span)));
            }
            if !matches!(first.kind, ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..)) {
                return Err(Diag::new(first.span, "this can't be assigned to"));
            }
            if !Scan::expr(&first).calls.is_empty() {
                let d = Diag::new(first.span, format!("`{}` would run this call twice", self.source(span)));
                return Err(d.note("put what the call gives in a `local` first"));
            }
            self.bump();
            self.bump();
            let mut right = if one { self.expr_node(span, ExprKind::Num("1".into())) } else { self.expr()? };
            if let ExprKind::Binary(..) = right.kind {
                right = self.expr_node(right.span, ExprKind::Paren(Box::new(right.clone())));
            }
            let value = ExprKind::Binary(op, Box::new(first.clone()), Box::new(right));
            let value = self.expr_node(first.span.to(self.prev()), value);
            return Ok(StatKind::Assign(vec![first], vec![value]));
        }
        if self.is_op("=") || self.is_op(",") {
            let mut targets = vec![first];
            while self.eat_op(",") {
                targets.push(self.expr()?);
            }
            self.op("=")?;
            for t in &targets {
                if !matches!(t.kind, ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..)) {
                    return Err(Diag::new(t.span, "this can't be assigned to"));
                }
            }
            return Ok(StatKind::Assign(targets, self.expr_list()?));
        }
        // Lua takes only calls as statements, and not in parentheses.
        let stands = match &first.kind {
            ExprKind::Match(..) | ExprKind::Fail(_) | ExprKind::Expect(..) => true,
            _ => first.is_call(),
        };
        if !stands {
            return Err(Diag::new(first.span, "expected a statement, found an expression")
                .note("only a call can stand on its own"));
        }
        Ok(StatKind::Expr(first))
    }

    /// Everything after the name and generics, up to and including `end`.
    fn function(&mut self, start: Span, name: Option<Name>, generics: Vec<GenericName>) -> Res<FnDef> {
        let cached = self.cached.take();
        let open = self.op("(")?;
        let mut params = Vec::new();
        let mut rest = None;
        while !self.is_op(")") {
            if self.is_op("...") {
                let at = self.bump();
                if !matches!(self.tok(), Tok::Name(_)) {
                    let d = Diag::new(at, "a parameter for any number of arguments needs a name");
                    return Err(d.note("write `...parts: string`; `parts` is then a `string[]`"));
                }
                let param = self.name("a parameter name")?;
                let ty = if self.eat_op(":") { Some(self.ty()?) } else { None };
                if ty.is_none() && name.is_some() {
                    let msg = format!("parameter `{0}` needs a type, as in `...{0}: string`", param.s);
                    return Err(Diag::new(param.span, msg));
                }
                rest = Some(Param { name: param, ty, default: None });
                if self.is_op(",") {
                    return Err(Diag::new(self.span(), "a parameter with `...` takes the rest, so it comes last"));
                }
                break;
            }
            let param = self.name("a parameter name")?;
            let optional = self.is_op("?");
            if optional {
                self.note(self.span(), format!("put the `?` after the type, as in `{}: string?`", param.s));
                self.bump();
            }
            let ty = if self.eat_op(":") {
                let t = self.ty()?;
                Some(if optional { Type { span: t.span, kind: TypeKind::Optional(Box::new(t)) } } else { t })
            } else if name.is_some() {
                return Err(Diag::new(
                    param.span,
                    format!("parameter `{0}` needs a type, as in `{0}: string`", param.s),
                ));
            } else {
                None
            };
            let default = if self.eat_op("=") { Some(self.expr()?) } else { None };
            params.push(Param { name: param, ty, default });
            if !self.eat_op(",") {
                break;
            }
        }
        self.close(")", open, "parameter list")?;
        let mut sig = Sig::default();
        if !self.is_op("=>") {
            let from = self.span();
            sig = self.signature()?;
            if self.is_op("=>") && name.is_none() {
                let d =
                    Diag::new(from.to(self.prev()), "a function with `=>` can't say what it returns or how it fails");
                self.problems.push(d.note("leave this out, or write a body with `return` and `end`"));
            }
        }
        let options = self.is_word("with") && *self.ahead(1) == Tok::Op("{");
        if options && cached.is_none() {
            return Err(Diag::new(self.span(), "only a function that starts with `cached fn` takes options"));
        }
        let cached = match cached {
            Some(span) => Some(Cached { span, max: if options { self.most_answers()? } else { MAX_ANSWERS } }),
            None => None,
        };
        if self.is_op("=>") {
            if name.is_some() {
                self.note(self.span(), "`=>` is only for functions without a name; write `return` and `end`");
            }
            self.bump();
            let body = self.deeper(|p| p.operand(0))?;
            let span = start.to(self.prev());
            let (owner, sig) = (None, Sig::default());
            return Ok(FnDef { span, name, owner, generics, params, rest, sig, cached, body: FnBody::Expr(body) });
        }
        if self.is_op("{") {
            return Err(Diag::new(self.span(), "a function's body has no braces; it ends with `end`"));
        }
        let body = self.block()?;
        self.close("end", start, "function")?;
        let (span, body) = (start.to(self.prev()), FnBody::Block(body));
        Ok(FnDef { span, name, owner: None, generics, params, rest, sig, cached, body })
    }

    // Expressions -------------------------------------------------------------------

    fn expr_list(&mut self) -> Res<Vec<Expr>> {
        let mut out = vec![self.expr()?];
        while self.eat_op(",") {
            out.push(self.expr()?);
        }
        Ok(out)
    }

    /// An expression in a fresh context, where a record can start with its name.
    fn expr(&mut self) -> Res<Expr> {
        let outer_record = std::mem::replace(&mut self.no_record, false);
        let outer_service = std::mem::replace(&mut self.service_next, false);
        let r = self.deeper(|p| p.operand(0));
        (self.no_record, self.service_next) = (outer_record, outer_service);
        r
    }

    /// An expression that `: Service` can follow.
    fn provided(&mut self) -> Res<Expr> {
        let outer_record = std::mem::replace(&mut self.no_record, false);
        let outer_service = std::mem::replace(&mut self.service_next, true);
        let r = self.deeper(|p| p.operand(0));
        (self.no_record, self.service_next) = (outer_record, outer_service);
        r
    }

    /// Whether a `:` here comes before a service. A method call has parentheses after the name.
    fn at_service(&self) -> bool {
        self.service_next && self.is_op(":") && *self.ahead(2) != Tok::Op("(")
    }

    /// Lua's binary operators by precedence. `min` is the weakest allowed.
    fn operand(&mut self, min: u8) -> Res<Expr> {
        let start = self.span();
        let unary = match self.tok() {
            Tok::Kw("not") => Some("not"),
            Tok::Op("-") => Some("-"),
            Tok::Op("#") => Some("#"),
            Tok::Op("!") => {
                self.note(start, "write `not` instead of `!`");
                Some("not")
            }
            _ => None,
        };
        let mut left = match unary {
            Some(op) => {
                self.bump();
                let inner = self.deeper(|p| p.operand(12))?;
                let span = start.to(inner.span);
                self.expr_node(span, ExprKind::Unary(op, Box::new(inner)))
            }
            None => self.simple()?,
        };
        loop {
            // `x += 1` and `x++`, which `expr_stat` reads.
            let compound = self.joined("=") || self.is_op("+") && self.joined("+");
            if compound && matches!(self.tok(), Tok::Op("+" | "-" | "*" | "/" | "%" | "^" | "..")) {
                return Ok(left);
            }
            if self.is_op("|>") {
                // Between comparisons and `..`: `a + b |> f` gives the sum to `f`.
                if min > 7 {
                    return Ok(left);
                }
                left = self.deeper(|p| p.pipe(left))?;
                continue;
            }
            let (op, l, r) = match self.tok() {
                Tok::Kw("or") => ("or", 1, 2),
                Tok::Kw("and") => ("and", 3, 4),
                Tok::Op(o) => match *o {
                    "<" | ">" | "<=" | ">=" | "~=" | "==" => (*o, 5, 6),
                    ".." => ("..", 9, 8), // right associative
                    "+" | "-" => (*o, 10, 11),
                    "*" | "/" | "%" => (*o, 11, 12),
                    "^" => ("^", 14, 13), // right associative, binds before unary
                    "?" if self.joined("?") => ("?", 1, 2),
                    "?" if self.joined(".") => {
                        let d = Diag::new(self.span(), "LuaJoon has no `?.`");
                        return Err(d.note("check the value first, as in `user and user.name`"));
                    }
                    "?" => {
                        let d = Diag::new(self.span(), "LuaJoon has no `? :`");
                        let d = d.note("write `check and a or b`, or an `if` when `a` can be nil or false");
                        return Err(d.note("to pass an error on, write `?` right after the call, without a space"));
                    }
                    "&" | "|" => return Err(Diag::new(self.span(), "LuaJoon has no bitwise operators")),
                    _ => return Ok(left),
                },
                _ => return Ok(left),
            };
            if l < min {
                return Ok(left);
            }
            let mut op = op;
            if op == "?" {
                self.note(self.span().to(self.after(1).span), "LuaJoon has no `??`; write `or`");
                self.bump();
                op = "or";
            }
            self.bump();
            let right = self.deeper(|p| p.operand(r))?;
            let span = left.span.to(right.span);
            left = self.expr_node(span, ExprKind::Binary(op, Box::new(left), Box::new(right)));
        }
    }

    /// `x |> f(a)`, which is `f(x, a)`.
    fn pipe(&mut self, value: Expr) -> Res<Expr> {
        self.bump();
        if let Tok::Kw("fn" | "function") = self.tok() {
            let d = Diag::new(self.span(), "a short function after `|>` needs parentheses");
            return Err(d.note("write `x |> (fn(y) => y + 1)`"));
        }
        let into = self.suffixed()?;
        self.first_argument(into, value)
    }

    /// Put `value` before the other arguments of the first call in `e`. Without a call, `e` is
    /// the function.
    fn first_argument(&mut self, mut e: Expr, value: Expr) -> Res<Expr> {
        fn calls(e: &Expr) -> bool {
            match &e.kind {
                ExprKind::Field(base, _) | ExprKind::Index(base, _) => calls(base),
                ExprKind::Call(..) | ExprKind::Method(..) => true,
                ExprKind::Try(_) | ExprKind::Expect(..) | ExprKind::Cast(..) => true,
                _ => false,
            }
        }
        let span = value.span.to(e.span);
        match &mut e.kind {
            ExprKind::Try(inner) | ExprKind::Expect(inner, _) | ExprKind::Cast(inner, _) => {
                **inner = self.first_argument((**inner).clone(), value)?;
            }
            ExprKind::Field(base, _)
            | ExprKind::Index(base, _)
            | ExprKind::Call(base, _)
            | ExprKind::Method(base, ..)
                if calls(base) =>
            {
                **base = self.first_argument((**base).clone(), value)?;
            }
            ExprKind::Call(_, args) | ExprKind::Method(_, _, args) => args.insert(0, value),
            ExprKind::Name(_) | ExprKind::Field(..) | ExprKind::Index(..) | ExprKind::Paren(_) => {
                return Ok(self.expr_node(span, ExprKind::Call(Box::new(e), vec![value])));
            }
            _ => return Err(Diag::new(e.span, "`|>` gives a value to a function, as in `x |> f` or `x |> f(a)`")),
        }
        e.span = span;
        Ok(e)
    }

    fn simple(&mut self) -> Res<Expr> {
        let start = self.span();
        let kind = match self.tok().clone() {
            Tok::Kw("nil") => ExprKind::Nil,
            Tok::Kw("true") => ExprKind::Bool(true),
            Tok::Kw("false") => ExprKind::Bool(false),
            Tok::Num(s) => ExprKind::Num(s),
            Tok::Str(s) => ExprKind::Str(s),
            Tok::Kw("fail") => {
                self.bump();
                let value = self.deeper(|p| p.operand(0))?;
                let span = start.to(value.span);
                return Ok(self.expr_node(span, ExprKind::Fail(Box::new(value))));
            }
            Tok::Kw(word @ ("fn" | "function")) => {
                if word == "function" {
                    self.note(start, "write `fn` instead of `function`");
                }
                self.bump();
                if self.is_op("<") {
                    return Err(Diag::new(self.span(), "a function expression can't have type parameters"));
                }
                let def = self.function(start, None, Vec::new())?;
                return Ok(self.expr_node(def.span, ExprKind::Fn(Box::new(def))));
            }
            Tok::Name(w) if matches!(w.as_str(), "new" | "await") && self.named_next() => {
                let d = Diag::new(start, format!("leave `{w}` out"));
                self.problems.push(d.note(match w.as_str() {
                    "new" => "a record is made with `Name { field = value }`",
                    _ => "calling a function waits for its result",
                }));
                self.bump();
                return self.simple();
            }
            Tok::Op("[") => {
                self.note(start, "a list is written with braces, as in `{ 1, 2 }`");
                self.bump();
                let mut items = Vec::new();
                while !self.is_op("]") {
                    items.push(Item::Pos(self.expr()?));
                    if !self.eat_op(",") {
                        break;
                    }
                }
                let end = self.close("]", start, "list")?;
                return Ok(self.expr_node(start.to(end), ExprKind::Table(items)));
            }
            Tok::Op("|") => return Err(Diag::new(start, "a short function is written `fn(x) => x + 1`")),
            Tok::Op("...") => {
                let d = Diag::new(start, "`...` only works as the last argument of a call, as in `f(...list)`");
                return Err(d.note("a function names its own, as in `...parts: string`; `parts` is then a list"));
            }
            Tok::TextStart => return self.text(),
            Tok::Op("{") => {
                let items = self.table()?;
                let span = start.to(self.prev());
                return Ok(self.expr_node(span, ExprKind::Table(items)));
            }
            Tok::HtmlStart => return self.html(),
            Tok::Name(_) if self.at_layer() => return self.layer(),
            Tok::Name(n) if n == "route" && matches!(self.ahead(1), Tok::Name(n) if n != "as") => return self.route(),
            Tok::Name(_) if self.at_match() => return self.match_expr(),
            _ => return self.suffixed(),
        };
        self.bump();
        let e = self.expr_node(start, kind);
        self.cast(e)
    }

    /// Whether a name follows on the same line.
    fn named_next(&self) -> bool {
        matches!(self.ahead(1), Tok::Name(n) if n != "as") && self.after(1).span.line == self.span().line
    }

    /// `route req { GET "/notes/:id" => show(id), ... }`
    fn route(&mut self) -> Res<Expr> {
        let start = self.bump();
        let first = self.name("the request")?;
        let mut req = self.expr_node(first.span, ExprKind::Name(first.s));
        while self.eat_op(".") {
            let field = self.field_name()?;
            req = self.expr_node(req.span.to(field.span), ExprKind::Field(Box::new(req), field));
        }
        let open = self.op("{")?;
        let mut arms = Vec::new();
        while !self.is_op("}") {
            let method = self.name("a method such as `GET`, or `_`")?;
            let route = if method.s == "_" {
                None
            } else {
                if !METHODS.contains(&method.s.as_str()) {
                    let all = METHODS.join("`, `");
                    return Err(Diag::new(method.span, format!("expected a method: `{all}`, or `_` for the rest")));
                }
                let (path, path_span) = self.string("the path")?;
                Some(Route { method: method.s, segments: segments(&path, path_span)?, path, path_span })
            };
            let form = match &route {
                Some(route) if self.is_op("(") => Some(self.route_form(route)?),
                _ => None,
            };
            let from = self.sites(route.as_ref())?;
            let prefetch = self.prefetch(route.as_ref())?;
            self.op("=>")?;
            arms.push(RouteArm { route, form, from, prefetch, body: self.expr()? });
            if !self.eat_op(",") {
                break;
            }
        }
        self.close("}", open, "list of routes")?;
        if arms.is_empty() {
            return Err(Diag::new(open, "`route` needs at least one path"));
        }
        Ok(self.expr_node(start.to(self.prev()), ExprKind::Route(Box::new(req), arms)))
    }

    /// `from "https://pay.example.com"` before the `=>`, or a list, or the name of one or of a `Site`.
    fn sites(&mut self, route: Option<&Route>) -> Res<Option<Expr>> {
        if !matches!(self.tok(), Tok::Name(n) if n == "from") {
            return Ok(None);
        }
        let from = self.bump();
        let sites = self.expr()?;
        let all = from.to(sites.span);
        let Some(route) = route else {
            let d = Diag::new(all, "`_` can't have `from`");
            return Err(d.note("write a line with the method and the path that the other website sends to"));
        };
        if !CHANGES.contains(&route.method.as_str()) {
            let msg = format!("other websites can always send `{}`, so leave out `from`", route.method);
            return Err(Diag::new(all, msg));
        }
        Ok(Some(sites))
    }

    /// `prefetch` before the `=>`.
    fn prefetch(&mut self, route: Option<&Route>) -> Res<Option<Span>> {
        if !matches!(self.tok(), Tok::Name(n) if n == "prefetch") {
            return Ok(None);
        }
        let word = self.bump();
        let Some(route) = route else {
            let d = Diag::new(word, "`_` can't have `prefetch`");
            return Err(d.note("write a line with the path of the pages that browsers may load early"));
        };
        if route.method != "GET" {
            let d = Diag::new(word, format!("browsers never load `{}` early, so leave out `prefetch`", route.method));
            return Err(d.note("they do that only for links, which ask with `GET`"));
        }
        Ok(Some(word))
    }

    /// `(new: NewPost)` after a path, for a form that is read before the line runs.
    fn route_form(&mut self, route: &Route) -> Res<RouteForm> {
        let open = self.op("(")?;
        let name = self.name("a name for the form, as in `(new: NewPost)`")?;
        if route.segments.iter().filter_map(Segment::name).any(|n| n.s == name.s) {
            return Err(Diag::new(name.span, format!("`{}` is in this path already", name.s)));
        }
        self.op(":")?;
        let ty = self.name("the name of a record that derives `Form`")?;
        if self.is_op(",") {
            let d = Diag::new(self.span(), "a line of a `route` takes one form");
            return Err(d.note("one record can have all the fields"));
        }
        if !self.is_op(")") {
            let d = Diag::new(self.span(), "a form is the name of a record, and nothing more");
            return Err(d.note("for a field that can be left out, write `?` after its type in the record"));
        }
        self.close(")", open, "form")?;
        let record = self.expr_node(ty.span, ExprKind::Name(ty.s));
        let member = Name { s: "fromForm".to_string(), span: ty.span };
        let read = self.expr_node(ty.span, ExprKind::Field(Box::new(record), member));
        Ok(RouteForm { name, read })
    }

    /// Before a name, a text or a number on the same line. Elsewhere, `match` is an ordinary name.
    fn at_match(&self) -> bool {
        let next = &self.toks[(self.pos + 1).min(self.toks.len() - 1)];
        let value = match &next.tok {
            Tok::Name(n) => n != "as",
            tok => matches!(tok, Tok::Str(_) | Tok::TextStart | Tok::Num(_)),
        };
        self.is_word("match") && value && next.span.line == self.span().line
    }

    /// `match link { Page p => p.title, Video | Audio => "media" }`
    fn match_expr(&mut self) -> Res<Expr> {
        let blocks = std::mem::replace(&mut self.match_stat, false);
        let start = self.bump();
        let outer = std::mem::replace(&mut self.no_record, true);
        let subject = self.deeper(|p| p.operand(0));
        self.no_record = outer;
        let subject = subject?;
        let open = self.op("{")?;
        let mut cases = Vec::new();
        while !self.is_op("}") {
            cases.push(self.case(blocks)?);
            if !self.eat_op(",") {
                break;
            }
        }
        self.close("}", open, "list of cases")?;
        if cases.is_empty() {
            return Err(Diag::new(open, "`match` needs at least one case"));
        }
        Ok(self.expr_node(start.to(self.prev()), ExprKind::Match(Box::new(subject), cases)))
    }

    /// A number or a boolean in a pattern, as Lua writes it.
    fn plain(&mut self) -> Option<Name> {
        let start = self.span();
        let minus = self.is_op("-") && matches!(self.ahead(1), Tok::Num(_));
        if minus {
            self.bump();
        }
        let s = match self.tok() {
            Tok::Num(n) if minus => format!("-{n}"),
            Tok::Num(n) => n.clone(),
            Tok::Kw(k @ ("true" | "false")) => k.to_string(),
            _ => return None,
        };
        Some(Name { s, span: start.to(self.bump()) })
    }

    /// `Page p`, `Paid { total }`, `"a" | "b"` and what else a case can look for. `top` is
    /// false for the pattern of a field.
    fn look(&mut self, top: bool) -> Res<Look> {
        let start = self.span();
        let mut pattern = match self.tok() {
            Tok::Kw("nil") => {
                self.bump();
                Pattern::Nil
            }
            Tok::Str(_) => {
                let mut all = Vec::new();
                loop {
                    let Tok::Str(raw) = self.tok().clone() else { return self.unexpected("another text") };
                    all.push(Name { s: unquote(&raw).0, span: self.bump() });
                    if !self.eat_op("|") {
                        break;
                    }
                }
                Pattern::Texts(all)
            }
            Tok::Name(n) if n == "_" => {
                self.bump();
                Pattern::Rest
            }
            Tok::Name(n) if top && n == "Ok" && !matches!(self.ahead(1), Tok::Op("|")) => {
                self.bump();
                Pattern::Ok(Vec::new())
            }
            Tok::Num(_) | Tok::Op("-") | Tok::Kw("true" | "false") => {
                let mut all = Vec::new();
                loop {
                    let Some(one) = self.plain() else { return self.unexpected("a number or a boolean") };
                    all.push(one);
                    if !self.eat_op("|") {
                        break;
                    }
                }
                Pattern::Plain(all)
            }
            _ => Pattern::Names(self.names("|", "a record, a text, a number, `nil` or `_`")?),
        };
        if let Pattern::Names(all) = &pattern {
            let last = &all[all.len() - 1];
            if let (true, Tok::Name(n)) = (self.is_op("."), self.ahead(1)) {
                return Err(qualified(&Name { s: n.clone(), span: last.span }));
            }
            if self.is_op("(") {
                let d = Diag::new(self.span(), "a pattern names fields in braces");
                return Err(d.note(format!("write `{} {{ total }}`, with the name of a field", last.s)));
            }
        }
        let fields = if self.is_op("{") {
            if !matches!(pattern, Pattern::Names(_) | Pattern::Ok(_)) {
                let d = Diag::new(self.span(), "only a record or an error has fields to look at");
                return Err(d.note("name it first, as in `Page { title } => title`"));
            }
            self.field_looks()?
        } else {
            Vec::new()
        };
        let ends = if top { self.is_op("=>") || self.is_kw("if") } else { !matches!(self.tok(), Tok::Name(_)) };
        let binding = if ends { None } else { Some(self.name("a name for the value, `if` or `=>`")?) };
        if let (Pattern::Ok(more), true) = (&mut pattern, binding.is_some()) {
            while self.eat_op(",") {
                more.push(self.name("a name for the next value")?);
            }
        }
        let binding = binding.filter(|b| b.s != "_");
        Ok(Look { span: start.to(self.prev()), pattern, fields, binding })
    }

    /// `{ total, status = "open" }` in a pattern.
    fn field_looks(&mut self) -> Res<Vec<FieldLook>> {
        let open = self.op("{")?;
        let mut out: Vec<FieldLook> = Vec::new();
        while !self.is_op("}") {
            let alone = !matches!(self.ahead(1), Tok::Op("=" | ":"));
            let name = if alone { self.name("the name of a field")? } else { self.field_name()? };
            if out.iter().any(|f| f.name.s == name.s) {
                return Err(Diag::new(name.span, format!("`{}` is here twice", name.s)));
            }
            if self.is_op(":") {
                self.note(self.span(), format!("write `{} = ...`, with `=` instead of `:`", name.s));
            }
            let look = if alone {
                if let Tok::Op("<" | ">" | "<=" | ">=" | "~=" | "==") = self.tok() {
                    let d = Diag::new(self.span(), "a pattern can't compare");
                    let shown =
                        format!("write it after the pattern, as in `Paid {{ {0} }} if {0} > 100 => ...`", name.s);
                    return Err(d.note(shown));
                }
                None
            } else {
                self.bump();
                Some(self.deeper(|p| p.look(false))?)
            };
            out.push(FieldLook { name, look });
            if !self.eat_op(",") {
                break;
            }
        }
        self.close("}", open, "list of fields")?;
        Ok(out)
    }

    fn case(&mut self, blocks: bool) -> Res<Case> {
        let start = self.span();
        let look = self.look(true)?;
        let guard = if self.eat_kw("if") { Some(self.expr()?) } else { None };
        self.op("=>")?;
        let body = if self.is_kw("do") {
            let at = self.bump();
            if !blocks {
                let d = Diag::new(at, "`do` only works where the `match` stands as a statement");
                let d = d.note("this `match` gives a value, so write an expression here");
                return Err(d.note("or leave out what is before `match`, and `return` inside each `do ... end`"));
            }
            let body = self.block()?;
            self.close("end", at, "`do`")?;
            CaseBody::Block(body)
        } else {
            CaseBody::Expr(self.expr()?)
        };
        Ok(Case { span: start.to(self.prev()), look, guard, body })
    }

    /// The lexer has checked everything but the expressions.
    fn html(&mut self) -> Res<Expr> {
        let start = self.bump();
        let mut parts = Vec::new();
        loop {
            let at = self.bump();
            match self.toks[self.pos - 1].tok.clone() {
                Tok::Html(text) => parts.push(Part::Ready(text)),
                Tok::Datastar(claims) => self.datastar.push(claims),
                Tok::HtmlHole(kind) => {
                    parts.push(self.hole(kind)?);
                    self.close("}", at, "place for a value")?;
                }
                _ => return Ok(self.expr_node(start.to(at), ExprKind::Html(parts))),
            }
        }
    }

    /// What is in the braces of a [`Hole`].
    fn hole(&mut self, kind: Hole) -> Res<Part> {
        let (attribute, code) = match kind {
            Hole::Act(attribute) => (attribute, Code::Act(self.act()?)),
            Hole::Bind(attribute, field) => {
                let name = self.signal()?;
                if !self.is_op("}") {
                    return Err(Diag::new(self.span(), "`data-bind` takes the name of a signal, and nothing else"));
                }
                (attribute, Code::Bind(name, field))
            }
            _ => {
                let e = self.expr()?;
                match kind {
                    Hole::Json(name) | Hole::Signals(name) if browser::mentions(&e) => (name, Code::Value(e)),
                    kind => return Ok(Part::Hole(kind, e)),
                }
            }
        };
        Ok(Part::Browser(Browser { attribute, code }))
    }

    /// `$count += 1; post("/votes")`
    fn act(&mut self) -> Res<Vec<Step>> {
        let mut out = Vec::new();
        while !self.is_op("}") {
            let start = self.span();
            let wrong = || {
                let d = Diag::new(start, "only changes of signals and requests can run in the browser yet");
                d.note("write `$count += 1` or `post(\"/votes\")`, with `;` between two")
            };
            if datastar::METHODS.iter().any(|m| self.is_word(m)) && matches!(self.ahead(1), Tok::Op("(")) {
                let StatKind::Expr(e) = self.expr_stat()? else { return Err(wrong()) };
                out.push(request(e).ok_or_else(wrong)??);
                self.eat_op(";");
                continue;
            }
            if !matches!(self.tok(), Tok::Signal(_)) {
                return Err(wrong());
            }
            let StatKind::Assign(mut targets, mut values) = self.expr_stat()? else { return Err(wrong()) };
            let (Some(target), Some(value), true, true) =
                (targets.pop(), values.pop(), targets.is_empty(), values.is_empty())
            else {
                return Err(Diag::new(start, "change one signal at a time, with a `;` between"));
            };
            let ExprKind::Name(s) = target.kind else { return Err(wrong()) };
            out.push(Step::Set(Name { s, span: target.span }, value));
            self.eat_op(";");
        }
        Ok(out)
    }

    /// `$count`
    fn signal(&mut self) -> Res<Name> {
        match self.tok().clone() {
            Tok::Signal(s) => Ok(Name { s, span: self.bump() }),
            _ => self.unexpected("a signal, such as `$count`"),
        }
    }

    /// `signal` starts a declaration only before a `$name`.
    fn at_signal(&self) -> bool {
        self.is_word("signal") && matches!(self.ahead(1), Tok::Signal(_))
    }

    /// `signal $count: integer = 0`
    fn signal_decl(&mut self, exported: bool) -> Res<SignalDecl> {
        self.bump();
        let name = self.signal()?;
        // Datastar takes `__` for the start of a setting.
        if name.s.contains("__") {
            return Err(Diag::new(name.span, "the name of a signal can't have `__` in it"));
        }
        let ty = if self.eat_op(":") { Some(self.ty()?) } else { None };
        self.op("=")?;
        Ok(SignalDecl { name, ty, start: self.expr()?, exported })
    }

    /// `` `Hello {name}` ``
    fn text(&mut self) -> Res<Expr> {
        let start = self.bump();
        let mut parts = Vec::new();
        let mut values = false;
        loop {
            let at = self.bump();
            match self.toks[self.pos - 1].tok.clone() {
                Tok::Text(raw) => parts.push(TextPart::Ready(raw)),
                Tok::TextHole => {
                    values = true;
                    parts.push(TextPart::Value(self.expr()?));
                    self.close("}", at, "place for a value")?;
                }
                _ => {
                    let kind = match parts.first() {
                        _ if values => ExprKind::Text(parts),
                        Some(TextPart::Ready(raw)) => ExprKind::Str(raw.clone()),
                        _ => ExprKind::Str("\"\"".into()),
                    };
                    return Ok(self.expr_node(start.to(at), kind));
                }
            }
        }
    }

    /// `layer` is an ordinary name unless a service or `{` follows it.
    fn at_layer(&self) -> bool {
        self.is_word("layer")
            && self.toks[(self.pos + 1).min(self.toks.len() - 1)].span.line == self.span().line
            && match self.ahead(1) {
                Tok::Name(n) => n != "as",
                t => *t == Tok::Op("{"),
            }
    }

    fn layer(&mut self) -> Res<Expr> {
        let start = self.bump();
        if self.is_op("{") {
            let open = self.bump();
            let mut all = Vec::new();
            while !self.is_op("}") {
                all.push(self.expr()?);
                if !self.eat_op(",") {
                    break;
                }
            }
            self.close("}", open, "list of layers")?;
            if all.is_empty() {
                return Err(Diag::new(open, "`layer { }` needs at least one layer"));
            }
            let e = self.expr_node(start.to(self.prev()), ExprKind::Layers(all));
            if !self.at_try(&e) {
                return Ok(e);
            }
            self.bump();
            return Ok(self.expr_node(start.to(self.prev()), ExprKind::Try(Box::new(e))));
        }
        let name = self.name("a service")?;
        self.op("=>")?;
        let body = self.deeper(|p| p.operand(0))?;
        let span = start.to(self.prev());
        let def = FnDef {
            span,
            name: None,
            owner: None,
            generics: Vec::new(),
            params: Vec::new(),
            rest: None,
            sig: Sig::default(),
            cached: None,
            body: FnBody::Expr(body),
        };
        Ok(self.expr_node(span, ExprKind::Layer(name, Box::new(def))))
    }

    /// `x as T` and `f(x) expect "why"`, which bind more tightly than operators.
    fn cast(&mut self, mut e: Expr) -> Res<Expr> {
        while self.span().line == self.prev().line {
            if self.is_word("as") {
                self.bump();
                let ty = self.ty()?;
                let span = e.span.to(ty.span);
                e = self.expr_node(span, ExprKind::Cast(Box::new(e), ty));
            } else if self.is_word("expect") && matches!(self.ahead(1), Tok::Str(_) | Tok::TextStart) {
                self.bump();
                let message = if let Tok::Str(raw) = self.tok().clone() {
                    let at = self.bump();
                    self.expr_node(at, ExprKind::Str(raw))
                } else {
                    self.text()?
                };
                let span = e.span.to(message.span);
                e = self.expr_node(span, ExprKind::Expect(Box::new(e), Box::new(message)));
            } else if self.is_word("expect") && matches!(self.ahead(1), Tok::Name(_) | Tok::Kw(_)) {
                let d = Diag::new(self.span(), "`expect` needs a text that says what went wrong");
                return Err(d.note("write `expect \"why\"`, or `` expect `why: {value}` ``"));
            } else {
                break;
            }
        }
        Ok(e)
    }

    /// Whether this is a `?` that passes errors on, and not a habit from another language.
    fn at_try(&self, e: &Expr) -> bool {
        self.is_op("?")
            && self.span().start == self.prev().end
            && !self.joined("?")
            && (!self.joined(".") || e.is_attempt() || matches!(e.kind, ExprKind::Paren(_)))
    }

    fn table(&mut self) -> Res<Vec<Item>> {
        let open = self.op("{")?;
        let mut items = Vec::new();
        while !self.is_op("}") {
            if self.is_op("...") {
                let at = self.bump();
                let from = self.expr()?;
                if !items.is_empty() {
                    let d = Diag::new(at.to(from.span), "`...` in braces comes first, and only once");
                    return Err(d.note(
                        "what is written after it takes the place of what it copies, as in `User { ...user, age = 3 }`",
                    ));
                }
                items.push(Item::Copy(from));
                if !self.eat_op(",") && !self.eat_op(";") {
                    break;
                }
                continue;
            }
            // `{ x:len() }` calls a method.
            let method = matches!(self.ahead(2), Tok::Name(_) | Tok::Kw(_)) && *self.ahead(3) == Tok::Op("(");
            let colon = matches!(self.ahead(1), Tok::Op(":")) && !method;
            if colon && (self.at_field_name() || matches!(self.tok(), Tok::Str(_))) {
                let (key, at) = (self.source(self.span()).to_string(), self.after(1).span);
                let name = if let Tok::Str(raw) = self.tok() { unquote(raw).0 } else { key.clone() };
                let key = if matches!(self.tok(), Tok::Str(_)) { format!("[{key}]") } else { key };
                self.note(at, format!("write `{key} = ...`, with `=` instead of `:`"));
                let name = Name { s: name, span: self.bump() };
                self.bump();
                items.push(Item::Named(name, self.expr()?));
            } else if self.at_field_name() && matches!(self.ahead(1), Tok::Op("=")) {
                let name = self.field_name()?;
                self.bump();
                items.push(Item::Named(name, self.expr()?));
            } else if self.eat_op("[") {
                let key = self.expr()?;
                self.op("]")?;
                self.op("=")?;
                items.push(Item::Keyed(key, self.expr()?));
            } else {
                items.push(Item::Pos(self.expr()?));
            }
            if !self.eat_op(",") && !self.eat_op(";") {
                break;
            }
        }
        self.close("}", open, "table")?;
        Ok(items)
    }

    fn suffixed(&mut self) -> Res<Expr> {
        let start = self.span();
        let mut e = match self.tok().clone() {
            Tok::Signal(s) => {
                self.bump();
                self.expr_node(start, ExprKind::Name(s))
            }
            Tok::Name(s) => {
                self.bump();
                if self.is_op("{") && self.span().line == start.line && !self.no_record {
                    let items = self.table()?;
                    let span = start.to(self.prev());
                    if (self.is_op(":") || self.is_op(".")) && self.span().line == span.line && !self.at_service() {
                        let d = Diag::new(self.span(), "a record that is written out needs parentheses before this");
                        return Err(d.note(format!("write `({s} {{ ... }})`, or put it in a `local` first")));
                    }
                    return Ok(self.expr_node(span, ExprKind::Construct(Name { s, span: start }, items)));
                }
                self.expr_node(start, ExprKind::Name(s))
            }
            Tok::Op("(") => {
                self.bump();
                if self.is_op(")") && *self.ahead(1) == Tok::Op("=>") {
                    return Err(Diag::new(start, "a short function is written `fn() => 1`"));
                }
                let inner = self.expr()?;
                self.close(")", start, "parenthesis")?;
                if self.is_op("=>") {
                    return Err(Diag::new(start, "a short function is written `fn(x) => x + 1`"));
                }
                let span = start.to(self.prev());
                self.expr_node(span, ExprKind::Paren(Box::new(inner)))
            }
            Tok::Kw(k) => {
                return Err(Diag::new(start, format!("expected an expression, found the reserved word `{k}`")));
            }
            _ => return self.unexpected("an expression"),
        };
        loop {
            let same_line = self.span().line == self.prev().line;
            let kind = match self.tok() {
                Tok::Op(".") => {
                    self.bump();
                    let name = self.field_name()?;
                    ExprKind::Field(Box::new(e), name)
                }
                Tok::Op("[") => {
                    let open = self.bump();
                    let index = self.expr()?;
                    self.close("]", open, "index")?;
                    ExprKind::Index(Box::new(e), Box::new(index))
                }
                Tok::Op(":") if self.at_service() => return self.cast(e),
                Tok::Op(":") => {
                    self.bump();
                    let name = self.field_name()?;
                    if !self.is_op("(") {
                        return self.unexpected("`(` after a method name");
                    }
                    let args = self.args()?;
                    ExprKind::Method(Box::new(e), name, args)
                }
                Tok::Op("(") if same_line => {
                    let args = self.args()?;
                    ExprKind::Call(Box::new(e), args)
                }
                Tok::Op("{") if self.no_record => return self.cast(e),
                Tok::Op("{") | Tok::Str(_) | Tok::TextStart if same_line => {
                    let upper = |s: &str| s.starts_with(|c: char| c.is_ascii_uppercase());
                    if let ExprKind::Field(of, case) = &e.kind {
                        if matches!(&of.kind, ExprKind::Name(of) if upper(of)) && upper(&case.s) && self.is_op("{") {
                            return Err(qualified(case));
                        }
                    }
                    return Err(Diag::new(self.span(), "a call needs parentheses, as in `f(x)`"));
                }
                _ if self.at_try(&e) => {
                    self.bump();
                    ExprKind::Try(Box::new(e))
                }
                _ => return self.cast(e),
            };
            e = self.expr_node(start.to(self.prev()), kind);
        }
    }

    fn args(&mut self) -> Res<Vec<Expr>> {
        let open = self.op("(")?;
        let mut out = Vec::new();
        while !self.is_op(")") {
            if self.is_op("...") {
                let at = self.bump();
                let list = self.expr()?;
                let span = at.to(list.span);
                out.push(self.expr_node(span, ExprKind::Spread(Box::new(list))));
                if self.is_op(",") {
                    return Err(Diag::new(self.span(), "a list with `...` must be the last argument"));
                }
                break;
            }
            out.push(self.expr()?);
            if !self.eat_op(",") {
                break;
            }
        }
        self.close(")", open, "call")?;
        Ok(out)
    }
}

/// `post("/votes", { retry = "never" })`. `None` if more follows the call.
fn request(e: Expr) -> Option<Res<Step>> {
    let ExprKind::Call(f, args) = e.kind else { return None };
    let ExprKind::Name(s) = f.kind else { return None };
    let wrong = |at| {
        let d = Diag::new(at, format!("`{s}` takes an address, and options if you need them"));
        Err(d.note(format!("write `{s}(\"/votes\")` or `{s}(\"/votes\", {{ retry = \"never\" }})`")))
    };
    let mut args = args.into_iter();
    let (Some(address), table, None) = (args.next(), args.next(), args.next()) else { return Some(wrong(e.span)) };
    let mut options = Vec::new();
    if let Some(table) = table {
        let ExprKind::Table(items) = table.kind else { return Some(wrong(table.span)) };
        for item in items {
            let Item::Named(name, e) = item else { return Some(wrong(table.span)) };
            options.push((name, e));
        }
    }
    Some(Ok(Step::Ask(Name { s, span: f.span }, address, options)))
}
