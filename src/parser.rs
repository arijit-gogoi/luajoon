//! A recursive descent parser. It stops at the first syntax error in a file.

use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::lexer::{lex, unquote, Tok, Token, JOON_ONLY};

type Res<T> = Result<T, Diag>;

/// Expressions nested deeper than this are rejected, as Lua does.
const MAX_DEPTH: u32 = 190;

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    next_id: ExprId,
    /// Inside a handler, where `catch` belongs to the enclosing expression.
    no_catch: bool,
    /// Between `match` and its `{`, which doesn't start a record there.
    no_record: bool,
    /// The next `match` is a statement, so its cases can be blocks.
    match_stat: bool,
    depth: u32,
}

/// Parse a module. `declarations` is true for `.d.joon` files.
pub fn parse(text: &str, declarations: bool) -> Res<Module> {
    let mut p =
        Parser { toks: lex(text)?, pos: 0, next_id: 0, no_catch: false, no_record: false, match_stat: false, depth: 0 };
    p.module(declarations)
}

fn show(tok: &Tok) -> String {
    match tok {
        Tok::Name(s) | Tok::Num(s) => format!("`{s}`"),
        Tok::Kw(s) | Tok::Op(s) => format!("`{s}`"),
        Tok::Str(_) => "a string".into(),
        Tok::HtmlStart | Tok::Html(_) | Tok::HtmlHole(_) | Tok::HtmlEnd => "HTML".into(),
        Tok::Eof => "the end of the file".into(),
    }
}

/// What a `route` can match. `GET` also answers `HEAD`.
const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// The parts of a path such as `/notes/:id(number)`.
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
        let (name, number) = match name.split_once('(') {
            Some((name, "number)")) if kind == ':' => (name, true),
            Some(_) => return Err(Diag::new(here, "a value in a path is text, or a number with `:id(number)`")),
            None => (name, false),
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
        out.push(match (kind, number) {
            ('*', _) => Segment::Rest(name),
            (_, true) => Segment::Number(name),
            _ => Segment::Any(name),
        });
    }
    Ok(out)
}

impl Parser {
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
            return Ok(self.bump());
        }
        let err: Res<Span> = self.unexpected(&format!("`{closer}`"));
        err.map_err(|d| if open.line == d.span.line { d } else { d.note_at(open, format!("to close this {what}")) })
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

    fn module(&mut self, declarations: bool) -> Res<Module> {
        let mut m = Module::default();
        while self.is_word("import") && matches!(self.ahead(1), Tok::Op("{")) {
            m.imports.push(self.import()?);
            self.eat_op(";");
        }
        while *self.tok() != Tok::Eof {
            if self.is_word("import") && matches!(self.ahead(1), Tok::Op("{")) {
                return Err(Diag::new(self.span(), "imports must come before everything else"));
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
            if let Some(t) = self.type_decl()? {
                m.types.push(t);
                self.eat_op(";");
                continue;
            }
            let early = self.at_const();
            if exported && !self.is_kw("fn") && !self.is_kw("local") && !early {
                return self.unexpected("a declaration after `export`");
            }
            let stat = if early { self.constant()? } else { self.stat()? };
            if let StatKind::Return(_) = stat.kind {
                return Err(Diag::new(stat.span, "a module can't `return`; mark what it offers with `export`"));
            }
            if let StatKind::Break = stat.kind {
                return Err(Diag::new(stat.span, "`break` outside a loop"));
            }
            m.stats.push(TopStat { exported, early, stat });
            self.eat_op(";");
        }
        m.end = self.span();
        Ok(m)
    }

    /// `const` starts a statement only when a name follows.
    fn at_const(&self) -> bool {
        self.is_word("const") && matches!(self.ahead(1), Tok::Name(_))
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
        let mut names = vec![self.name("a name to import")?];
        while self.eat_op(",") && !self.is_op("}") {
            names.push(self.name("a name to import")?);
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
        let mut e = Extern { module, span, types: Vec::new(), members: Vec::new() };
        while !self.is_kw("end") {
            if let Some(t) = self.type_decl()? {
                e.types.push(t);
            } else if self.at_field_name() {
                let name = self.field_name()?;
                self.op(":")?;
                e.members.push((name, self.ty()?));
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

    /// `record`, `error`, `service`, `type`, `database` and `styles` start a declaration only when a
    /// name follows, so `error("x")` and `type(x)` are still calls.
    fn type_decl(&mut self) -> Res<Option<TypeDecl>> {
        let word = match (self.tok(), self.ahead(1)) {
            (Tok::Name(w), Tok::Name(_)) => w.clone(),
            _ => return Ok(None),
        };
        if !matches!(word.as_str(), "record" | "error" | "service" | "type" | "database" | "styles") {
            return Ok(None);
        }
        self.bump();
        let name = self.name("a name")?;
        let generics = if word == "record" || word == "type" { self.generics()? } else { Vec::new() };
        let mut derives = Vec::new();
        if matches!(word.as_str(), "record" | "type") && self.is_word("derives") {
            self.bump();
            derives = self.names(",", "what to derive, such as `Json`")?;
        }
        let (mut renamed, mut options) = (Vec::new(), Vec::new());
        let kind = match word.as_str() {
            "record" => TypeDeclKind::Record(self.fields(&mut renamed, &mut options)?),
            "error" => {
                let fields = self.fields(&mut renamed, &mut options)?;
                if let Some((name, _)) = renamed.first() {
                    return Err(Diag::new(name.span, "only the fields of a record can have another name outside"));
                }
                if let Some((name, _)) = options.first() {
                    return Err(Diag::new(name.span, "only the fields of a record can have options"));
                }
                TypeDeclKind::Error(fields)
            }
            "database" => {
                if !self.is_word("from") {
                    return self.unexpected("`from` and the file with the tables, as in `from \"schema.sql\"`");
                }
                self.bump();
                let (path, path_span) = self.string("the path of the file with the tables")?;
                TypeDeclKind::Database(DatabaseDecl { path, path_span, schema: None })
            }
            "styles" => {
                if !self.is_word("from") {
                    return self.unexpected("`from` and the file with the CSS, as in `from \"card.css\"`");
                }
                self.bump();
                let (path, path_span) = self.string("the path of the CSS file")?;
                TypeDeclKind::Styles(StylesDecl { path, path_span, sheet: None })
            }
            "type" => {
                self.op("=")?;
                TypeDeclKind::Alias(self.ty()?)
            }
            _ => {
                let mut members = Vec::new();
                while self.at_field_name() {
                    let member = self.field_name()?;
                    self.op(":")?;
                    members.push((member, self.ty()?));
                    self.eat_op(",");
                }
                self.close("end", name.span, "service")?;
                TypeDeclKind::Service(members)
            }
        };
        Ok(Some(TypeDecl { name, generics, derives, renamed, options, kind }))
    }

    #[allow(clippy::type_complexity)]
    fn fields(
        &mut self,
        renamed: &mut Vec<(Name, String)>,
        options: &mut Vec<(Name, Vec<(Name, String)>)>,
    ) -> Res<Vec<(Name, Type)>> {
        let open = self.op("{")?;
        let mut out = Vec::new();
        while !self.is_op("}") {
            let name = self.field_name()?;
            if self.is_word("as") {
                self.bump();
                renamed.push((name.clone(), self.string("the name outside")?.0));
            }
            self.op(":")?;
            let ty = self.ty()?;
            if self.is_word("with") {
                self.bump();
                options.push((name.clone(), self.options()?));
            }
            out.push((name, ty));
            if !self.eat_op(",") {
                break;
            }
        }
        self.close("}", open, "list of fields")?;
        Ok(out)
    }

    /// `{ max = 80, label = "Title" }`
    fn options(&mut self) -> Res<Vec<(Name, String)>> {
        let open = self.op("{")?;
        let mut out: Vec<(Name, String)> = Vec::new();
        while !self.is_op("}") {
            let name = self.field_name()?;
            if out.iter().any(|(n, _)| n.s == name.s) {
                return Err(Diag::new(name.span, format!("`{}` is given twice", name.s)));
            }
            self.op("=")?;
            let minus = if self.eat_op("-") { "-" } else { "" };
            let value = match self.tok().clone() {
                Tok::Num(n) => format!("{minus}{n}"),
                Tok::Str(s) if minus.is_empty() => s,
                Tok::Kw(k @ ("true" | "false")) if minus.is_empty() => k.to_string(),
                _ => return self.unexpected("a string, a number, `true` or `false`"),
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
            } else if self.eat_kw("requires") {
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
                let basic = matches!(name.s.as_str(), "boolean" | "number" | "string" | "unknown" | "never");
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
                let generics = self.generics()?;
                let open = self.op("(")?;
                let mut params = Vec::new();
                let mut variadic = None;
                while !self.is_op(")") {
                    if self.eat_op("...") {
                        variadic = Some(self.ty()?);
                        break;
                    }
                    let named = self.at_field_name() && matches!(self.ahead(1), Tok::Op(":"));
                    let name = if named {
                        let n = self.field_name()?;
                        self.bump();
                        Some(n)
                    } else {
                        None
                    };
                    params.push((name, self.ty()?));
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.close(")", open, "parameter list")?;
                let sig = self.signature()?;
                TypeKind::Fn(Box::new(FnType { generics, params, variadic, sig }))
            }
            _ => return self.unexpected("a type"),
        };
        Ok(Type { span: start.to(self.prev()), kind })
    }

    fn signature(&mut self) -> Res<Sig> {
        let ret = if self.eat_op(":") { Some(self.return_type()?) } else { None };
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
        if self.eat_kw("requires") {
            sig.services = Some(self.names("&", "a service")?);
        }
        Ok(sig)
    }

    /// Point out what signatures looked like before.
    fn old_words(&self) -> Res<()> {
        if self.is_op("!") {
            return Err(Diag::new(self.span(), "write `fails` instead of `!`"));
        }
        if self.is_word("uses") && matches!(self.ahead(1), Tok::Name(_)) {
            return Err(Diag::new(self.span(), "write `requires` instead of `uses`"));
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
        let outer = std::mem::replace(&mut self.no_catch, false);
        let outer_record = std::mem::replace(&mut self.no_record, false);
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
                if p.at_const() {
                    return Err(Diag::new(p.span(), "`const` belongs at the top level of a module")
                        .note("its value is worked out while compiling; use `local` here"));
                }
                if p.is_kw("export") || p.type_decl()?.is_some() {
                    return Err(Diag::new(p.prev(), "declarations must be at the top level of a module"));
                }
                let stat = p.stat()?;
                let last = matches!(stat.kind, StatKind::Return(_) | StatKind::Break);
                stats.push(stat);
                p.eat_op(";");
                if last && !matches!(p.tok(), Tok::Kw("end" | "else" | "elseif" | "until") | Tok::Eof) {
                    return Err(Diag::new(p.span(), "nothing can follow `return` or `break` in a block"));
                }
            }
        });
        self.no_catch = outer;
        self.no_record = outer_record;
        r
    }

    fn stat(&mut self) -> Res<Stat> {
        let start = self.span();
        let kind = match self.tok().clone() {
            Tok::Kw("local") => self.local()?,
            Tok::Kw("fn") if matches!(self.ahead(1), Tok::Name(_)) => {
                self.bump();
                let name = self.name("a function name")?;
                let generics = self.generics()?;
                StatKind::Fn(self.function(start, Some(name), generics)?)
            }
            Tok::Kw("function") => {
                return Err(Diag::new(start, "write `fn` instead of `function`"));
            }
            Tok::Kw("goto") => return Err(Diag::new(start, "LuaJoon has no `goto`")),
            Tok::Kw("provide") => {
                self.bump();
                let mut given = Vec::new();
                while given.is_empty() || !self.is_kw("in") {
                    given.push(if matches!((self.tok(), self.ahead(1)), (Tok::Name(_), Tok::Op("="))) {
                        let name = self.name("a service")?;
                        self.bump();
                        Given::Value(name, self.expr()?)
                    } else {
                        Given::Layer(self.expr()?)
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
                self.kw("do")?;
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
                let value = if done { None } else { Some(self.expr()?) };
                if self.is_op(",") {
                    return Err(Diag::new(self.span(), "a function returns one value")
                        .note("return a record to give back several"));
                }
                StatKind::Return(value)
            }
            Tok::Kw("break") => {
                self.bump();
                StatKind::Break
            }
            _ => self.expr_stat()?,
        };
        Ok(Stat { span: start.to(self.prev()), kind })
    }

    fn local(&mut self) -> Res<StatKind> {
        self.bump();
        if self.is_kw("fn") || self.is_kw("function") {
            return Err(Diag::new(self.span(), "functions are always local; write `fn name(...)`"));
        }
        let mut names = Vec::new();
        loop {
            let name = self.name("a variable name")?;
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
            self.kw("then")?;
            arms.push((cond, self.block()?));
            if !self.is_kw("elseif") {
                break;
            }
        }
        let other = if self.eat_kw("else") { Some(self.block()?) } else { None };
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
            self.kw("do")?;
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
        self.kw("do")?;
        let body = self.block()?;
        self.close("end", start, "`for`")?;
        Ok(StatKind::GenFor(names, iter, body))
    }

    fn expr_stat(&mut self) -> Res<StatKind> {
        self.match_stat = self.at_match();
        let first = self.expr()?;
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
        let mut inner = &first;
        while let ExprKind::Catch(body, _) = &inner.kind {
            inner = body;
        }
        if let (ExprKind::Match(_, cases), true) = (&inner.kind, !std::ptr::eq(inner, &first)) {
            if let Some(c) = cases.iter().find(|c| matches!(c.body, CaseBody::Block(_))) {
                return Err(Diag::new(c.span, "`do` can't be used in a `match` with a `catch` around it"));
            }
        }
        if !matches!(inner.kind, ExprKind::Match(..) | ExprKind::Call(..) | ExprKind::Method(..) | ExprKind::Fail(_)) {
            return Err(Diag::new(first.span, "expected a statement, found an expression")
                .note("only a call can stand on its own"));
        }
        Ok(StatKind::Expr(first))
    }

    /// Everything after the name and generics, up to and including `end`.
    fn function(&mut self, start: Span, name: Option<Name>, generics: Vec<GenericName>) -> Res<FnDef> {
        let open = self.op("(")?;
        let mut params = Vec::new();
        while !self.is_op(")") {
            if self.is_op("...") {
                return Err(Diag::new(self.span(), "functions can't take a variable number of arguments yet"));
            }
            let param = self.name("a parameter name")?;
            let ty = if self.eat_op(":") {
                Some(self.ty()?)
            } else if name.is_some() {
                return Err(Diag::new(
                    param.span,
                    format!("parameter `{0}` needs a type, as in `{0}: string`", param.s),
                ));
            } else {
                None
            };
            params.push((param, ty));
            if !self.eat_op(",") {
                break;
            }
        }
        self.close(")", open, "parameter list")?;
        if name.is_none() && self.eat_op("=>") {
            let body = self.deeper(|p| p.expr_inheriting())?;
            let span = start.to(self.prev());
            return Ok(FnDef { span, name, generics, params, sig: Sig::default(), body: FnBody::Expr(body) });
        }
        if self.is_op("=>") {
            return Err(Diag::new(self.span(), "`=>` is only for functions without a name; write `return` and `end`"));
        }
        let sig = self.signature()?;
        let body = self.block()?;
        self.close("end", start, "function")?;
        Ok(FnDef { span: start.to(self.prev()), name, generics, params, sig, body: FnBody::Block(body) })
    }

    // Expressions -------------------------------------------------------------------

    fn expr_list(&mut self) -> Res<Vec<Expr>> {
        let mut out = vec![self.expr()?];
        while self.eat_op(",") {
            out.push(self.expr()?);
        }
        Ok(out)
    }

    /// An expression in a fresh context, where `catch` is allowed again.
    fn expr(&mut self) -> Res<Expr> {
        let outer = std::mem::replace(&mut self.no_catch, false);
        let outer_record = std::mem::replace(&mut self.no_record, false);
        let r = self.deeper(|p| p.expr_inheriting());
        self.no_catch = outer;
        self.no_record = outer_record;
        r
    }

    fn expr_inheriting(&mut self) -> Res<Expr> {
        let mut e = self.operand(0)?;
        while !self.no_catch && self.is_kw("catch") {
            self.bump();
            let mut arms = Vec::new();
            if self.is_op("{") {
                let open = self.bump();
                while !self.is_op("}") {
                    arms.push(self.arm()?);
                    if !self.eat_op(",") {
                        break;
                    }
                }
                self.close("}", open, "list of handlers")?;
                if arms.is_empty() {
                    return Err(Diag::new(open, "`catch` needs at least one handler"));
                }
            } else {
                arms.push(self.arm()?);
            }
            let span = e.span.to(self.prev());
            e = self.expr_node(span, ExprKind::Catch(Box::new(e), arms));
        }
        Ok(e)
    }

    fn arm(&mut self) -> Res<Arm> {
        let start = self.span();
        let error = self.name("an error name or `_`")?;
        let binding = if self.is_op("=>") { None } else { Some(self.name("a name for the error, or `=>`")?) };
        self.op("=>")?;
        let first = self.pos;
        let outer = std::mem::replace(&mut self.no_catch, true);
        let body = self.deeper(|p| p.operand(0));
        self.no_catch = outer;
        let body = body?;
        let mentions_e = self.toks[first..self.pos].iter().any(|t| matches!(&t.tok, Tok::Name(n) if n == "e"));
        Ok(Arm {
            span: start.to(self.prev()),
            error: (error.s != "_").then_some(error),
            binding: binding.filter(|b| b.s != "_"),
            body,
            mentions_e,
        })
    }

    /// Lua's binary operators by precedence. `min` is the weakest allowed.
    fn operand(&mut self, min: u8) -> Res<Expr> {
        let start = self.span();
        let unary = match self.tok() {
            Tok::Kw("not") => Some("not"),
            Tok::Op("-") => Some("-"),
            Tok::Op("#") => Some("#"),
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
            let (op, l, r) = match self.tok() {
                Tok::Kw("or") => ("or", 1, 2),
                Tok::Kw("and") => ("and", 3, 4),
                Tok::Op(o) => match *o {
                    "<" | ">" | "<=" | ">=" | "~=" | "==" => (*o, 5, 6),
                    ".." => ("..", 9, 8), // right associative
                    "+" | "-" => (*o, 10, 11),
                    "*" | "/" | "%" => (*o, 11, 12),
                    "^" => ("^", 14, 13), // right associative, binds before unary
                    _ => return Ok(left),
                },
                _ => return Ok(left),
            };
            if l < min {
                return Ok(left);
            }
            self.bump();
            let right = self.deeper(|p| p.operand(r))?;
            let span = left.span.to(right.span);
            left = self.expr_node(span, ExprKind::Binary(op, Box::new(left), Box::new(right)));
        }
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
            Tok::Kw("fn") => {
                self.bump();
                if self.is_op("<") {
                    return Err(Diag::new(self.span(), "a function expression can't have type parameters"));
                }
                let def = self.function(start, None, Vec::new())?;
                return Ok(self.expr_node(def.span, ExprKind::Fn(Box::new(def))));
            }
            Tok::Kw("function") => return Err(Diag::new(start, "write `fn` instead of `function`")),
            Tok::Op("...") => return Err(Diag::new(start, "functions can't take a variable number of arguments yet")),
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
            self.op("=>")?;
            arms.push(RouteArm { route, body: self.expr()? });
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

    /// Before a name on the same line. Elsewhere, `match` is an ordinary name.
    fn at_match(&self) -> bool {
        let next = &self.toks[(self.pos + 1).min(self.toks.len() - 1)];
        self.is_word("match") && matches!(&next.tok, Tok::Name(n) if n != "as") && next.span.line == self.span().line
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

    fn case(&mut self, blocks: bool) -> Res<Case> {
        let start = self.span();
        let pattern = match self.tok() {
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
            _ => Pattern::Names(self.names("|", "a record, a text, `nil` or `_`")?),
        };
        if self.is_op("{") {
            return Err(Diag::new(
                self.span(),
                "a pattern can't look at fields; name the value, as in `Page p => p.title`",
            ));
        }
        let binding = if self.is_op("=>") { None } else { Some(self.name("a name for the value, or `=>`")?) };
        self.op("=>")?;
        let body = if self.is_kw("do") {
            let at = self.bump();
            if !blocks {
                let d = Diag::new(at, "`do` only works where the `match` stands as a statement");
                return Err(d.note("this `match` gives a value, so write an expression here"));
            }
            let body = self.block()?;
            self.close("end", at, "`do`")?;
            CaseBody::Block(body)
        } else {
            CaseBody::Expr(self.expr()?)
        };
        let binding = binding.filter(|b| b.s != "_");
        Ok(Case { span: start.to(self.prev()), pattern, binding, body })
    }

    /// The lexer has checked everything but the expressions.
    fn html(&mut self) -> Res<Expr> {
        let start = self.bump();
        let mut parts = Vec::new();
        loop {
            let at = self.bump();
            match self.toks[self.pos - 1].tok.clone() {
                Tok::Html(text) => parts.push(Part::Ready(text)),
                Tok::HtmlHole(kind) => {
                    parts.push(Part::Hole(kind, self.expr()?));
                    self.close("}", at, "place for a value")?;
                }
                _ => return Ok(self.expr_node(start.to(at), ExprKind::Html(parts))),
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
            return Ok(self.expr_node(start.to(self.prev()), ExprKind::Layers(all)));
        }
        let name = self.name("a service")?;
        self.op("=>")?;
        let body = self.deeper(|p| p.expr_inheriting())?;
        let span = start.to(self.prev());
        let def = FnDef {
            span,
            name: None,
            generics: Vec::new(),
            params: Vec::new(),
            sig: Sig::default(),
            body: FnBody::Expr(body),
        };
        Ok(self.expr_node(span, ExprKind::Layer(name, Box::new(def))))
    }

    fn cast(&mut self, mut e: Expr) -> Res<Expr> {
        while self.is_word("as") && self.span().line == self.prev().line {
            self.bump();
            let ty = self.ty()?;
            let span = e.span.to(ty.span);
            e = self.expr_node(span, ExprKind::Cast(Box::new(e), ty));
        }
        Ok(e)
    }

    fn table(&mut self) -> Res<Vec<Item>> {
        let open = self.op("{")?;
        let mut items = Vec::new();
        while !self.is_op("}") {
            if self.at_field_name() && matches!(self.ahead(1), Tok::Op("=")) {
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
            Tok::Name(s) => {
                self.bump();
                if self.is_op("{") && self.span().line == start.line && !self.no_record {
                    let items = self.table()?;
                    let span = start.to(self.prev());
                    return Ok(self.expr_node(span, ExprKind::Construct(Name { s, span: start }, items)));
                }
                self.expr_node(start, ExprKind::Name(s))
            }
            Tok::Op("(") => {
                self.bump();
                let inner = self.expr()?;
                self.close(")", start, "parenthesis")?;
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
                Tok::Op("{") | Tok::Str(_) if same_line => {
                    return Err(Diag::new(self.span(), "a call needs parentheses, as in `f(x)`"));
                }
                _ => return self.cast(e),
            };
            e = self.expr_node(start.to(self.prev()), kind);
        }
    }

    fn args(&mut self) -> Res<Vec<Expr>> {
        let open = self.op("(")?;
        let mut out = Vec::new();
        if !self.is_op(")") {
            out = self.expr_list()?;
        }
        self.close(")", open, "call")?;
        Ok(out)
    }
}
