//! Checks SQL for SQLite while compiling, for `database` declarations.
//!
//! [`parse`] reads statements into a tree. [`schema`] follows the statements of a
//! schema file to know the tables. [`check`] types a query against them. What
//! this doesn't know is an error, never a guess; programs have `unchecked` for it.

mod check;
mod parse;
mod schema;

pub use check::{check, Checked, Use};
pub use schema::{read_schema, Schema};

/// A range of bytes in the SQL.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct At {
    pub start: usize,
    pub end: usize,
}

impl At {
    fn to(self, end: At) -> At {
        At { start: self.start, end: end.end }
    }
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub at: At,
    pub msg: String,
    pub note: Option<String>,
    /// The SQL may be fine, but this can't tell.
    pub unknown: bool,
}

type Res<T> = Result<T, Problem>;

fn problem<T>(at: At, msg: impl Into<String>) -> Res<T> {
    Err(Problem { at, msg: msg.into(), note: None, unknown: false })
}

/// For SQL that is probably fine, but not known here.
fn unknown<T>(at: At, what: &str) -> Res<T> {
    Err(Problem { at, msg: format!("LuaJoon can't check {what} yet"), note: None, unknown: true })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Num,
    Str,
    Bool,
    /// Text such as `2026-12-24`.
    Date,
    /// Text such as `2026-12-24T21:31:52.000Z`.
    Time,
    /// Anything that a column can hold.
    Any,
    /// Only `NULL`.
    Null,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Num => "a number",
            Kind::Str => "text",
            Kind::Bool => "a boolean",
            Kind::Date => "a date",
            Kind::Time => "a time",
            Kind::Any => "anything",
            Kind::Null => "null",
        }
    }

    /// Whether values of both kinds can be compared. SQLite has no booleans of
    /// its own, only 1 and 0.
    fn fits(self, other: Kind) -> bool {
        let loose = |k| matches!(k, Kind::Any | Kind::Null);
        let number = |k| matches!(k, Kind::Num | Kind::Bool);
        // `date(...)` can be compared with any column that has such texts.
        let dates = |a, b| (a, b) == (Kind::Date, Kind::Str);
        self == other
            || dates(self, other)
            || dates(other, self)
            || loose(self)
            || loose(other)
            || number(self) && number(other)
    }

    fn join(self, other: Kind) -> Kind {
        match (self, other) {
            (a, b) if a == b => a,
            (Kind::Null, k) | (k, Kind::Null) => k,
            (Kind::Num, Kind::Bool) | (Kind::Bool, Kind::Num) => Kind::Num,
            _ => Kind::Any,
        }
    }
}

/// The type of a value in SQL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Value {
    pub kind: Kind,
    pub null: bool,
    /// The only texts it can be, as a position in `Schema::choices`.
    pub texts: Option<u32>,
}

impl Value {
    fn new(kind: Kind, null: bool) -> Value {
        Value { kind, null: null || kind == Kind::Null, texts: None }
    }

    fn join(self, other: Value) -> Value {
        let texts = match (self.kind, other.kind) {
            (Kind::Null, _) => other.texts,
            (_, Kind::Null) => self.texts,
            _ => self.texts.filter(|_| self.texts == other.texts),
        };
        Value { texts, ..Value::new(self.kind.join(other.kind), self.null || other.null) }
    }

    /// The same, but whether it can be null.
    fn or_null(self, null: bool) -> Value {
        Value { null: null || self.kind == Kind::Null, ..self }
    }

    /// What a `?` that is compared with this is. That can be any text.
    fn compared(self) -> Value {
        Value { null: false, texts: None, ..self }
    }
}

/// `queries.txt` has SQL, each followed by ` = parameters | columns`, or ` ! ` and
/// the error. All of it was compared with what SQLite does.
#[test]
fn types_queries() {
    let schema = read_schema(include_str!("test.sql")).expect("a schema");
    let show = |v: &Value| {
        let kind = match v.texts {
            Some(i) => schema.choices[i as usize].join("/"),
            None => format!("{:?}", v.kind).to_lowercase(),
        };
        format!("{kind}{}", if v.null { "?" } else { "" })
    };
    let mut lines = include_str!("queries.txt").lines();
    while let (Some(sql), Some(expected)) = (lines.next(), lines.next()) {
        let got = match check(&schema, sql) {
            Ok(c) => {
                let params: Vec<String> = c.params.iter().map(show).collect();
                let rows = c.rows.iter().flatten().map(|(n, v)| format!("{n} {}", show(v)));
                format!(" = {} | {}", params.join(", "), rows.collect::<Vec<_>>().join(", "))
            }
            Err(p) => format!(" ! {} [{}]", p.msg, &sql[p.at.start..p.at.end]),
        };
        assert_eq!(got.trim_end(), expected, "{sql}");
    }
}
