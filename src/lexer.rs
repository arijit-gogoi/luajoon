//! Turns source text into tokens. Comments are dropped; literals keep their
//! source text, because Lua reads them the same way.

use crate::datastar::{Claims, METHODS};
use crate::diag::{Diag, Span};
use crate::html::Hole;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tok {
    Name(String),
    /// A variable of the page, in the browser: `$count`, with the `$`.
    Signal(String),
    /// A reserved word, from Lua or LuaJoon.
    Kw(&'static str),
    /// An operator or punctuation.
    Op(&'static str),
    Num(String),
    /// A string literal, exactly as written.
    Str(String),
    /// HTML in code: the start, then ready HTML and holes, then the end. The tokens
    /// of the expression in a hole follow it, up to a `}`.
    HtmlStart,
    Html(String),
    HtmlHole(Hole),
    /// What one of Datastar's attributes says, or where a form or link leads; it adds nothing to the HTML.
    Datastar(Claims),
    HtmlEnd,
    /// Text with values in it, in the same way. The text is a literal as Lua writes it.
    TextStart,
    Text(String),
    TextHole,
    TextEnd,
    Eof,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub span: Span,
}

pub const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "export", "fail", "fails", "false", "fn", "for", "function", "goto",
    "if", "in", "local", "nil", "not", "or", "provide", "repeat", "requires", "return", "then", "true", "until",
    "while",
];

/// Keywords that Lua doesn't reserve, so they still work as field names.
pub const JOON_ONLY: &[&str] = &["export", "fail", "fails", "fn", "provide", "requires"];

/// Longest first, so that `...` isn't read as three dots.
const OPS: &[&str] = &[
    "...", "..", "==", "~=", "<=", ">=", "=>", "|>", "+", "-", "*", "/", "%", "^", "#", "<", ">", "=", "(", ")", "{",
    "}", "[", "]", ";", ":", ",", ".", "!", "?", "|", "&",
];

/// Stands for characters that were skipped after a mistake.
const NOTHING: Tok = Tok::Op("");

pub struct Lexer<'a> {
    pub text: &'a str,
    pub bytes: &'a [u8],
    pub pos: usize,
    pub line: u32,
    problems: Vec<Diag>,
    guessed: bool,
}

/// Everything in a file, also when there are mistakes in it.
pub struct Lexed {
    /// `None` if the rest of the file couldn't be read after a mistake.
    pub toks: Option<Vec<Token>>,
    pub problems: Vec<Diag>,
    /// Whether some tokens are missing or stand for something unknown. Otherwise
    /// every mistake has only one possible meaning, such as `!=` for `~=`.
    pub guessed: bool,
}

pub fn lex(text: &str) -> Result<Vec<Token>, Diag> {
    let mut all = lex_all(text);
    match all.toks {
        Some(toks) if all.problems.is_empty() => Ok(toks),
        _ => Err(all.problems.remove(0)),
    }
}

pub fn lex_all(text: &str) -> Lexed {
    let mut lx = Lexer { text, bytes: text.as_bytes(), pos: 0, line: 1, problems: Vec::new(), guessed: false };
    if text.starts_with("#!") {
        lx.skip_line();
    }
    let mut out = Vec::new();
    let toks = match lx.tokens(&mut out, None) {
        Ok(()) => Some(out),
        Err(d) => {
            lx.problems.push(d);
            None
        }
    };
    Lexed { toks, problems: lx.problems, guessed: lx.guessed }
}

/// Whether a value can follow, so that `<` starts HTML instead of comparing.
fn before_operand(last: Option<&Token>) -> bool {
    match last.map(|t| &t.tok) {
        Some(Tok::Op(op)) => !matches!(*op, ")" | "]" | "}" | "..." | "?"),
        Some(Tok::Kw(word)) => !matches!(*word, "end" | "nil" | "true" | "false" | "fn"),
        Some(Tok::HtmlHole(_) | Tok::TextHole) => true,
        _ => false,
    }
}

impl Lexer<'_> {
    /// Read tokens up to the end of the file, or of the `{` at `open`.
    pub fn tokens(&mut self, out: &mut Vec<Token>, open: Option<Span>) -> Result<(), Diag> {
        let mut depth = 0;
        loop {
            self.skip_blank()?;
            if self.foreign_comment(out.last())? {
                continue;
            }
            if self.at_markup() && before_operand(out.last()) {
                out.append(&mut self.markup()?);
                continue;
            }
            if self.peek(0) == b'`' {
                self.text_with_values(out)?;
                continue;
            }
            let (start, line) = (self.pos, self.line);
            let tok = self.next()?;
            if tok == NOTHING {
                continue;
            }
            let done = match (&tok, open) {
                (Tok::Eof, None) => true,
                (Tok::Eof, Some(open)) => return Err(Diag::new(open, "this `{` is never closed")),
                (Tok::Op("}"), Some(_)) => depth == 0,
                _ => false,
            };
            match tok {
                Tok::Op("{") => depth += 1,
                Tok::Op("}") => depth -= 1,
                _ => {}
            }
            out.push(Token { tok, span: Span { start: start as u32, end: self.pos as u32, line } });
            if done {
                return Ok(());
            }
        }
    }

    /// Skip a comment written as in another language, where it can't be anything else.
    fn foreign_comment(&mut self, last: Option<&Token>) -> Result<bool, Diag> {
        let rest = &self.text[self.pos..];
        let first_on_line = last.is_none_or(|t| t.span.line < self.line);
        let block = rest.starts_with("/*");
        let line = first_on_line && (rest.starts_with("//") || rest.starts_with("# ") && !before_operand(last));
        if !block && !line {
            return Ok(false);
        }
        let help = if block { "a comment is written `--[[ ... ]]`" } else { "a comment starts with `--`" };
        let open = self.here(if rest.starts_with('#') { 1 } else { 2 });
        self.problems.push(Diag::new(open, help));
        if block {
            let Some(len) = rest.find("*/") else { return Err(Diag::new(open, "this comment is never closed")) };
            self.line += rest[..len].matches('\n').count() as u32;
            self.pos += len + 2;
        } else {
            self.skip_line();
        }
        Ok(true)
    }

    pub fn peek(&self, ahead: usize) -> u8 {
        self.bytes.get(self.pos + ahead).copied().unwrap_or(0)
    }

    pub fn here(&self, len: usize) -> Span {
        Span { start: self.pos as u32, end: (self.pos + len) as u32, line: self.line }
    }

    fn skip_line(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
            self.pos += 1;
        }
    }

    pub fn skip_blank(&mut self) -> Result<(), Diag> {
        loop {
            match self.peek(0) {
                b'\n' => {
                    self.line += 1;
                    self.pos += 1;
                }
                b' ' | b'\t' | b'\r' => self.pos += 1,
                b'-' if self.peek(1) == b'-' => {
                    let open = self.here(2);
                    self.pos += 2;
                    match self.long_bracket_level() {
                        Some(level) => self.long_bracket(level, open, "comment")?,
                        None => self.skip_line(),
                    }
                }
                _ => return Ok(()),
            }
        }
    }

    /// The level of a long bracket (`[[` is 0, `[=[` is 1) if one starts here.
    fn long_bracket_level(&self) -> Option<usize> {
        if self.peek(0) != b'[' {
            return None;
        }
        let mut n = 0;
        while self.peek(1 + n) == b'=' {
            n += 1;
        }
        (self.peek(1 + n) == b'[').then_some(n)
    }

    fn long_bracket(&mut self, level: usize, open: Span, what: &str) -> Result<(), Diag> {
        let close = format!("]{}]", "=".repeat(level));
        match self.text[self.pos..].find(&close) {
            Some(i) => {
                let body = &self.text[self.pos..self.pos + i];
                self.line += body.matches('\n').count() as u32;
                self.pos += i + close.len();
                Ok(())
            }
            None => Err(Diag::new(open, format!("this {what} is never closed with `{close}`"))),
        }
    }

    fn next(&mut self) -> Result<Tok, Diag> {
        let start = self.pos;
        if start >= self.bytes.len() {
            return Ok(Tok::Eof);
        }
        let c = self.peek(0);
        let second = self.peek(1);
        if c == b'$' && (second.is_ascii_alphabetic() || second == b'_') {
            self.pos += 1;
            while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' {
                self.pos += 1;
            }
            return Ok(Tok::Signal(self.text[start..self.pos].to_string()));
        }
        if c.is_ascii_alphabetic() || c == b'_' {
            while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' {
                self.pos += 1;
            }
            let word = &self.text[start..self.pos];
            return Ok(match KEYWORDS.iter().find(|k| **k == word) {
                Some(k) => Tok::Kw(k),
                None => Tok::Name(word.to_string()),
            });
        }
        if c.is_ascii_digit() || c == b'.' && self.peek(1).is_ascii_digit() {
            return self.number();
        }
        if c == b'"' || c == b'\'' {
            return self.string(c);
        }
        if let Some(level) = self.long_bracket_level() {
            let open = self.here(level + 2);
            self.long_bracket(level, open, "string")?;
            return Ok(Tok::Str(self.text[start..self.pos].to_string()));
        }
        let rest = &self.text[self.pos..];
        for (bad, help, meant) in [
            ("!=", "write `~=`", Tok::Op("~=")),
            ("&&", "write `and`", Tok::Kw("and")),
            ("||", "write `or`", Tok::Kw("or")),
            ("//", "write `math.floor(a / b)`, or `--` for a comment", Tok::Op("/")),
        ] {
            if rest.starts_with(bad) {
                self.problems.push(Diag::new(self.here(2), format!("LuaJoon has no `{bad}`; {help}")));
                self.pos += 2;
                return Ok(meant);
            }
        }
        if rest.starts_with("::") {
            let d = Diag::new(self.here(2), "LuaJoon has no `::`; there is no `goto`");
            return Err(d.note("a case of an enum goes by its own name: write `Paid`, not `Order::Paid`"));
        }
        if let Some(op) = OPS.iter().find(|op| rest.starts_with(**op)) {
            self.pos += op.len();
            return Ok(Tok::Op(op));
        }
        let ch = rest.chars().next().unwrap_or(' ');
        let mut d = Diag::new(self.here(ch.len_utf8()), format!("unexpected character `{ch}`"));
        if let Some(m) = METHODS.iter().find(|m| rest.starts_with(&format!("@{m}("))) {
            d = d.note(format!("in braces, write `{m}(\"/path\")` without the `@`"));
        }
        self.problems.push(d);
        self.guessed = true;
        // A run of them is one mistake.
        let known = |c: char| c.is_ascii() && !matches!(c, '@' | '$' | '`' | '\\' | '~' | '\0');
        self.pos += rest.char_indices().skip(1).find(|(_, c)| known(*c)).map_or(rest.len(), |(i, _)| i);
        Ok(NOTHING)
    }

    fn number(&mut self) -> Result<Tok, Diag> {
        let start = self.pos;
        let hex = self.peek(0) == b'0' && matches!(self.peek(1), b'x' | b'X');
        if hex {
            self.pos += 2;
        }
        let (mut digits, mut dots, mut bad) = (0, 0, false);
        loop {
            match self.peek(0) {
                b'.' if self.peek(1) != b'.' => dots += 1,
                b'e' | b'E' if !hex => {
                    self.pos += 1;
                    if matches!(self.peek(0), b'+' | b'-') {
                        self.pos += 1;
                    }
                    bad |= !self.peek(0).is_ascii_digit();
                    while self.peek(0).is_ascii_digit() {
                        self.pos += 1;
                    }
                    break;
                }
                c if c.is_ascii_digit() || hex && c.is_ascii_hexdigit() => digits += 1,
                _ => break,
            }
            self.pos += 1;
        }
        while self.peek(0).is_ascii_alphanumeric() || self.peek(0) == b'_' {
            bad = true;
            self.pos += 1;
        }
        // Hexadecimal fractions are read differently by the two targets.
        if bad || digits == 0 || dots > 1 || hex && dots > 0 {
            let span = Span { start: start as u32, end: self.pos as u32, line: self.line };
            return Err(Diag::new(span, "malformed number"));
        }
        Ok(Tok::Num(self.text[start..self.pos].to_string()))
    }

    fn string(&mut self, quote: u8) -> Result<Tok, Diag> {
        let (start, open) = (self.pos, self.here(1));
        self.pos += 1;
        loop {
            match self.peek(0) {
                c if c == quote => {
                    self.pos += 1;
                    return Ok(Tok::Str(self.text[start..self.pos].to_string()));
                }
                b'\\' => self.escape()?,
                c if c == b'\n' || self.pos >= self.bytes.len() => {
                    self.problems.push(Diag::new(open, "this string is never closed"));
                    self.guessed = true;
                    return Ok(Tok::Str("\"\"".into()));
                }
                _ => self.pos += 1,
            }
        }
    }

    /// Read `` `Hello {name}` ``. The tokens in the braces are LuaJoon.
    fn text_with_values(&mut self, out: &mut Vec<Token>) -> Result<(), Diag> {
        let open = self.here(1);
        out.push(Token { tok: Tok::TextStart, span: open });
        self.pos += 1;
        let mut ready = String::new();
        let mut began = open;
        loop {
            let c = self.text[self.pos..].chars().next();
            if matches!(c, Some('`' | '{')) && !ready.is_empty() {
                let span = Span { end: self.pos as u32, ..began };
                out.push(Token { tok: Tok::Text(format!("\"{}\"", std::mem::take(&mut ready))), span });
            }
            let Some(c) = c else {
                return Err(Diag::new(open, "this text is never closed with a second backtick"));
            };
            match c {
                '`' => {
                    out.push(Token { tok: Tok::TextEnd, span: self.here(1) });
                    self.pos += 1;
                    return Ok(());
                }
                '{' => {
                    let hole = self.here(1);
                    self.pos += 1;
                    self.skip_blank()?;
                    if self.peek(0) == b'}' {
                        return Err(Diag::new(hole, "this needs a value").note("write `\\{` for the character"));
                    }
                    out.push(Token { tok: Tok::TextHole, span: hole });
                    self.tokens(out, Some(hole))?;
                    began = self.here(1);
                    continue;
                }
                '$' if self.peek(1) == b'{' => {
                    let d = Diag::new(self.here(1), "leave out the `$`; a value is written `{name}`");
                    self.problems.push(d.note("write `\\$` for the character"));
                }
                '\\' if matches!(self.peek(1), b'`' | b'{' | b'}' | b'$') => {
                    ready.push(char::from(self.peek(1)));
                    self.pos += 1;
                }
                '\\' => {
                    let start = self.pos;
                    self.escape()?;
                    ready.push_str(&self.text[start..self.pos]);
                    continue;
                }
                '"' => ready.push_str("\\\""),
                '\n' => {
                    self.line += 1;
                    ready.push_str("\\n");
                }
                '\r' => {}
                '\0' => ready.push_str("\\000"),
                c => ready.push(c),
            }
            self.pos += c.len_utf8();
        }
    }

    fn escape(&mut self) -> Result<(), Diag> {
        let len = match self.peek(1) {
            b'\n' => {
                self.line += 1;
                2
            }
            b'\r' if self.peek(2) == b'\n' => {
                self.line += 1;
                3
            }
            b'a' | b'b' | b'f' | b'n' | b'r' | b't' | b'v' | b'\\' | b'"' | b'\'' | b'z' => 2,
            b'x' if self.peek(2).is_ascii_hexdigit() && self.peek(3).is_ascii_hexdigit() => 4,
            b'u' if self.peek(2) == b'{' => {
                let digits = self.bytes[self.pos + 3..].iter().take_while(|c| c.is_ascii_hexdigit()).count();
                let text = &self.text[self.pos + 3..self.pos + 3 + digits];
                let valid = u32::from_str_radix(text, 16).is_ok_and(|n| n <= 0x10FFFF);
                if !valid || self.peek(3 + digits) != b'}' {
                    return Err(Diag::new(self.here(3), "malformed `\\u{...}` escape"));
                }
                4 + digits
            }
            c if c.is_ascii_digit() => {
                let digits = (1..=3).take_while(|i| self.peek(*i).is_ascii_digit()).count();
                let text = &self.text[self.pos + 1..self.pos + 1 + digits];
                if text.parse::<u32>().map_or(true, |n| n > 255) {
                    return Err(Diag::new(self.here(1 + digits), "a decimal escape can't be larger than 255"));
                }
                1 + digits
            }
            _ => {
                let len = 1 + self.text[self.pos + 1..].chars().next().map_or(0, char::len_utf8);
                return Err(Diag::new(self.here(len), "unknown escape in a string"));
            }
        };
        self.pos += len;
        Ok(())
    }
}

/// The text of a string literal, and for each of its bytes where it is in the
/// source, counted from the start of the literal. The end is included.
pub fn unquote(raw: &str) -> (String, Vec<usize>) {
    let bytes = raw.as_bytes();
    let (mut out, mut places) = (Vec::new(), Vec::new());
    if bytes[0] == b'[' {
        let fence = raw[1..].find('[').unwrap_or(0) + 2;
        let first = &raw[fence..];
        // Lua drops a line break right after the brackets.
        let skip = if first.starts_with("\r\n") { 2 } else { usize::from(first.starts_with('\n')) };
        let end = raw.len() - fence;
        return (raw[fence + skip..end].to_string(), (fence + skip..=end).collect());
    }
    let end = raw.len() - 1;
    let mut at = 1;
    while at < end {
        let start = at;
        let mut put = |all: &[u8]| {
            out.extend_from_slice(all);
            places.extend(all.iter().map(|_| start));
        };
        at += 1;
        if bytes[start] != b'\\' {
            put(&bytes[start..at]);
            continue;
        }
        at += 1;
        match bytes[start + 1] {
            b'n' | b'\n' => put(b"\n"),
            b'\r' => {
                at += 1;
                put(b"\n");
            }
            b't' => put(b"\t"),
            b'r' => put(b"\r"),
            b'a' => put(b"\x07"),
            b'b' => put(b"\x08"),
            b'f' => put(b"\x0c"),
            b'v' => put(b"\x0b"),
            b'z' => at += raw[at..end].len() - raw[at..end].trim_start().len(),
            b'x' => {
                at += 2;
                put(&[u8::from_str_radix(&raw[start + 2..at], 16).unwrap_or(b'?')]);
            }
            b'u' => {
                at = start + raw[start..].find('}').unwrap_or(1) + 1;
                let c = u32::from_str_radix(&raw[start + 3..at - 1], 16).ok().and_then(char::from_u32);
                put(c.unwrap_or('?').to_string().as_bytes());
            }
            c if c.is_ascii_digit() => {
                at = start + 1 + bytes[start + 1..end].iter().take(3).take_while(|c| c.is_ascii_digit()).count();
                put(&[raw[start + 1..at].parse().unwrap_or(b'?')]);
            }
            c => put(&[c]),
        }
    }
    places.push(end);
    // Escapes can make bytes that aren't text. Only their place matters then.
    let text = String::from_utf8(out)
        .unwrap_or_else(|e| e.as_bytes().iter().map(|b| if b.is_ascii() { char::from(*b) } else { '?' }).collect());
    (text, places)
}
