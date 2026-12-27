//! Just enough JSON for the language server and for errors as JSON.

use std::fmt;

#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

/// An object from `key => value` pairs.
macro_rules! object {
    ($($key:expr => $value:expr),* $(,)?) => {
        $crate::json::Json::Obj(vec![$(($key.to_string(), $crate::json::Json::from($value))),*])
    };
}
pub(crate) use object;

impl Json {
    pub fn parse(text: &str) -> Option<Json> {
        let mut p = Parser { text, pos: 0, depth: 0 };
        let v = p.value()?;
        p.blank();
        (p.pos == text.len()).then_some(v)
    }

    /// The value at a path of keys, or `Null`.
    pub fn at(&self, path: &[&str]) -> &Json {
        let mut v = self;
        for key in path {
            v = match v {
                Json::Obj(all) => all.iter().find(|(k, _)| k == key).map_or(&Json::Null, |(_, v)| v),
                _ => &Json::Null,
            };
        }
        v
    }

    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn num(&self) -> Option<usize> {
        match self {
            Json::Num(n) if *n >= 0.0 => Some(*n as usize),
            _ => None,
        }
    }

    pub fn items(&self) -> &[Json] {
        match self {
            Json::Arr(all) => all,
            _ => &[],
        }
    }
}

impl From<&str> for Json {
    fn from(s: &str) -> Json {
        Json::Str(s.to_string())
    }
}

impl From<String> for Json {
    fn from(s: String) -> Json {
        Json::Str(s)
    }
}

impl From<bool> for Json {
    fn from(b: bool) -> Json {
        Json::Bool(b)
    }
}

impl From<u32> for Json {
    fn from(n: u32) -> Json {
        Json::Num(n.into())
    }
}

impl From<i32> for Json {
    fn from(n: i32) -> Json {
        Json::Num(n.into())
    }
}

impl From<Vec<Json>> for Json {
    fn from(all: Vec<Json>) -> Json {
        Json::Arr(all)
    }
}

impl Json {
    /// Text with a line for each part, for people.
    pub fn pretty(&self) -> String {
        let mut out = String::new();
        self.lines(0, &mut out);
        out
    }

    fn lines(&self, depth: usize, out: &mut String) {
        let start = |out: &mut String, depth: usize| *out += &format!("\n{}", "  ".repeat(depth));
        let simple = |v: &Json| !matches!(v, Json::Arr(_) | Json::Obj(_));
        match self {
            Json::Arr(all) if !all.iter().all(simple) => {
                for (i, v) in all.iter().enumerate() {
                    out.push(if i > 0 { ',' } else { '[' });
                    start(out, depth + 1);
                    v.lines(depth + 1, out);
                }
                start(out, depth);
                out.push(']');
            }
            Json::Arr(all) => {
                let all: Vec<String> = all.iter().map(Json::to_string).collect();
                *out += &format!("[{}]", all.join(", "));
            }
            Json::Obj(all) if all.len() == 1 && simple(&all[0].1) => {
                *out += &format!("{{ {}: {} }}", Json::from(all[0].0.as_str()), all[0].1);
            }
            Json::Obj(all) if !all.is_empty() => {
                for (i, (k, v)) in all.iter().enumerate() {
                    out.push(if i > 0 { ',' } else { '{' });
                    start(out, depth + 1);
                    *out += &format!("{}: ", Json::from(k.as_str()));
                    v.lines(depth + 1, out);
                }
                start(out, depth);
                out.push('}');
            }
            v => *out += &v.to_string(),
        }
    }
}

impl fmt::Display for Json {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Json::Null => f.write_str("null"),
            Json::Bool(b) => write!(f, "{b}"),
            Json::Num(n) => write!(f, "{n}"),
            Json::Str(s) => quote(f, s),
            Json::Arr(all) => {
                f.write_str("[")?;
                for (i, v) in all.iter().enumerate() {
                    f.write_str(if i > 0 { "," } else { "" })?;
                    v.fmt(f)?;
                }
                f.write_str("]")
            }
            Json::Obj(all) => {
                f.write_str("{")?;
                for (i, (k, v)) in all.iter().enumerate() {
                    f.write_str(if i > 0 { "," } else { "" })?;
                    quote(f, k)?;
                    write!(f, ":{v}")?;
                }
                f.write_str("}")
            }
        }
    }
}

fn quote(f: &mut fmt::Formatter, s: &str) -> fmt::Result {
    f.write_str("\"")?;
    for c in s.chars() {
        match c {
            '"' => f.write_str("\\\"")?,
            '\\' => f.write_str("\\\\")?,
            '\n' => f.write_str("\\n")?,
            c if c < ' ' => write!(f, "\\u{:04x}", c as u32)?,
            c => write!(f, "{c}")?,
        }
    }
    f.write_str("\"")
}

/// Values nested deeper than this are rejected.
const MAX_DEPTH: u32 = 500;

struct Parser<'a> {
    text: &'a str,
    pos: usize,
    depth: u32,
}

impl Parser<'_> {
    fn blank(&mut self) {
        let rest = &self.text[self.pos..];
        self.pos += rest.len() - rest.trim_start_matches([' ', '\t', '\r', '\n']).len();
    }

    fn eat(&mut self, s: &str) -> bool {
        let yes = self.text[self.pos..].starts_with(s);
        if yes {
            self.pos += s.len();
        }
        yes
    }

    fn value(&mut self) -> Option<Json> {
        self.blank();
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let v = match self.text[self.pos..].chars().next()? {
            '"' => Json::Str(self.string()?),
            '[' => Json::Arr(self.list('[', "]", |p| p.value())?),
            '{' => Json::Obj(self.list('{', "}", |p| {
                p.blank();
                let key = p.string()?;
                p.blank();
                if !p.eat(":") {
                    return None;
                }
                Some((key, p.value()?))
            })?),
            _ if self.eat("null") => Json::Null,
            _ if self.eat("true") => Json::Bool(true),
            _ if self.eat("false") => Json::Bool(false),
            _ => {
                let rest = &self.text[self.pos..];
                let end = rest.find(|c: char| !matches!(c, '0'..='9' | '-' | '+' | '.' | 'e' | 'E'));
                let word = &rest[..end.unwrap_or(rest.len())];
                self.pos += word.len();
                Json::Num(word.parse().ok()?)
            }
        };
        self.depth -= 1;
        Some(v)
    }

    fn list<T>(&mut self, open: char, close: &str, item: impl Fn(&mut Self) -> Option<T>) -> Option<Vec<T>> {
        self.pos += open.len_utf8();
        let mut out = Vec::new();
        self.blank();
        if self.eat(close) {
            return Some(out);
        }
        loop {
            out.push(item(self)?);
            self.blank();
            if self.eat(close) {
                return Some(out);
            }
            if !self.eat(",") {
                return None;
            }
        }
    }

    fn string(&mut self) -> Option<String> {
        if !self.eat("\"") {
            return None;
        }
        let mut out = String::new();
        loop {
            let c = self.text[self.pos..].chars().next()?;
            self.pos += c.len_utf8();
            match c {
                '"' => return Some(out),
                '\\' => {
                    let c = self.text[self.pos..].chars().next()?;
                    self.pos += c.len_utf8();
                    out.push(match c {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        'b' => '\u{8}',
                        'f' => '\u{c}',
                        'u' => self.unicode()?,
                        c => c,
                    });
                }
                c => out.push(c),
            }
        }
    }

    fn unicode(&mut self) -> Option<char> {
        let first = self.hex()?;
        // Characters outside the basic plane are written as two halves.
        if (0xd800..0xdc00).contains(&first) && self.eat("\\u") {
            let second = self.hex()?;
            let both = 0x10000 + ((first - 0xd800) << 10) + second.checked_sub(0xdc00)?;
            return char::from_u32(both);
        }
        Some(char::from_u32(first).unwrap_or('\u{fffd}'))
    }

    fn hex(&mut self) -> Option<u32> {
        let digits = self.text.get(self.pos..self.pos + 4)?;
        self.pos += 4;
        u32::from_str_radix(digits, 16).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::Json;

    #[test]
    fn round_trips() {
        let text = r#"{"a":[1,-2.5,true,null],"b":{"c":"\"\\\n\u0001é😀"},"d":[],"e":{}}"#;
        assert_eq!(Json::parse(text).expect("valid").to_string(), text);
        assert_eq!(Json::parse(r#" "\ud83d\ude00\u00e9\/" "#), Some(Json::Str("😀é/".into())));
        for bad in ["", "{", "[1,]", "[1 2]", "{\"a\"}", "\"abc", "nul", "1 2", "\"\\ud83d\\u0001\""] {
            assert_eq!(Json::parse(bad), None, "{bad}");
        }
        assert_eq!(Json::parse(&"[".repeat(100_000)), None);
    }
}
