//! Checks SQL for SQLite and Postgres while compiling, for `database` declarations.
//!
//! [`parse`] reads statements into a tree. [`schema`] follows the statements of a
//! schema file, or of a directory of [`migrations`], to know the tables. [`check`] types a
//! query against them, and [`functions`] knows what Postgres's functions take and give. What
//! this doesn't know is an error, never a guess; programs have `unchecked` for it.

mod check;
mod functions;
pub mod migrations;
mod parse;
mod schema;

pub use check::{check, Checked, Use};
pub use schema::{read_migrations, read_schema, Column, Schema};

/// Whose SQL it is.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dialect {
    #[default]
    Sqlite,
    Postgres,
}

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
    /// A number without a fraction.
    Int,
    Str,
    Bool,
    /// Text such as `2026-12-24`.
    Date,
    /// Text such as `2026-12-24T21:31:52.000Z`.
    Time,
    /// These and the next ones are only in Postgres. Programs have them as text.
    Uuid,
    Json,
    Bytes,
    /// One of the texts of a type that the schema creates.
    Enum,
    Interval,
    /// What programs can't read, such as `tsvector`.
    Other,
    /// Anything that a column can hold.
    Any,
    /// Only `NULL`.
    Null,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Num => "a number",
            Kind::Int => "a whole number",
            Kind::Str => "text",
            Kind::Bool => "a boolean",
            Kind::Date => "a date",
            Kind::Time => "a time",
            Kind::Uuid => "a UUID",
            Kind::Json => "JSON",
            Kind::Bytes => "bytes",
            Kind::Enum => "one of a few texts",
            Kind::Interval => "an interval",
            Kind::Other => "of a type that LuaJoon doesn't know",
            Kind::Any => "anything",
            Kind::Null => "null",
        }
    }

    /// Whether values of both kinds can be compared. SQLite has no booleans of
    /// its own, only 1 and 0.
    fn fits(self, other: Kind, dialect: Dialect) -> bool {
        let loose = |k| matches!(k, Kind::Any | Kind::Null);
        let both = |a, b| (self, other) == (a, b) || (self, other) == (b, a);
        self == other
            || loose(self)
            || loose(other)
            || both(Kind::Num, Kind::Int)
            || match dialect {
                // `date(...)` can be compared with any column that has such texts.
                Dialect::Sqlite => {
                    both(Kind::Date, Kind::Str) || both(Kind::Num, Kind::Bool) || both(Kind::Int, Kind::Bool)
                }
                Dialect::Postgres => both(Kind::Date, Kind::Time),
            }
    }

    fn join(self, other: Kind) -> Kind {
        match (self, other) {
            (a, b) if a == b => a,
            (Kind::Null, k) | (k, Kind::Null) => k,
            (Kind::Int, Kind::Bool) | (Kind::Bool, Kind::Int) => Kind::Int,
            (Kind::Num, Kind::Bool | Kind::Int) | (Kind::Bool | Kind::Int, Kind::Num) => Kind::Num,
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
    /// Whether it is a list of these. In SQLite, only a `?` can be one.
    pub list: bool,
    /// Whether it is a column of Postgres that holds fewer whole numbers than an `integer`.
    pub small: bool,
}

impl Value {
    fn new(kind: Kind, null: bool) -> Value {
        Value { kind, null: null || kind == Kind::Null, texts: None, list: false, small: false }
    }

    fn join(self, other: Value) -> Value {
        let texts = match (self.kind, other.kind) {
            (Kind::Null, _) => other.texts,
            (_, Kind::Null) => self.texts,
            _ => self.texts.filter(|_| self.texts == other.texts),
        };
        let list = self.list || other.list;
        Value { texts, list, ..Value::new(self.kind.join(other.kind), self.null || other.null) }
    }

    /// The same, but whether it can be null.
    fn or_null(self, null: bool) -> Value {
        Value { null: null || self.kind == Kind::Null, ..self }
    }

    /// What a `?` that is compared with this is. That can be any text, but Postgres
    /// refuses other ones for a type of its own.
    fn compared(self) -> Value {
        Value { null: false, texts: self.texts.filter(|_| self.kind == Kind::Enum), ..self }
    }

    /// What a `?` that is stored there is.
    fn stored(self) -> Value {
        Value { small: false, ..self }
    }

    /// Whether something can be added to a list, or two lists to each other.
    fn fits_item(a: Value, b: Value) -> bool {
        a.kind == b.kind && (a.list || b.list) && a.texts == b.texts
    }

    fn name(self) -> String {
        if self.list {
            format!("a list, each {}", self.kind.name())
        } else {
            self.kind.name().to_string()
        }
    }
}

/// `queries.txt` has SQL, each followed by ` = parameters | columns`, or ` ! ` and
/// the error. All of it was compared with what SQLite does, and `postgres.txt` with Postgres.
#[cfg(test)]
fn compare(schema: &Schema, cases: &str) {
    let show = |v: &Value| {
        let kind = match v.texts {
            Some(i) => schema.choices[i as usize].join("/"),
            None => format!("{:?}", v.kind).to_lowercase(),
        };
        format!("{kind}{}{}", if v.list { "[]" } else { "" }, if v.null { "?" } else { "" })
    };
    let mut lines = cases.lines();
    let mut wrong = String::new();
    while let (Some(sql), Some(expected)) = (lines.next(), lines.next()) {
        let got = match check(schema, sql) {
            Ok(c) => {
                let params: Vec<String> = c.params.iter().map(show).collect();
                let rows = c.rows.iter().flatten().map(|(n, v)| format!("{n} {}", show(v)));
                format!(" = {} | {}", params.join(", "), rows.collect::<Vec<_>>().join(", "))
            }
            Err(p) => format!(" ! {} [{}]", p.msg, &sql[p.at.start..p.at.end]),
        };
        if got.trim_end() != expected {
            wrong += &format!("{sql}\n{}\n", got.trim_end());
        }
    }
    assert!(wrong.is_empty(), "these are different:\n{wrong}");
}

#[test]
fn types_queries() {
    let schema = read_schema(include_str!("test.sql"), Dialect::Sqlite).expect("a schema");
    compare(&schema, include_str!("queries.txt"));
}

#[test]
fn types_queries_for_postgres() {
    let schema = read_schema(include_str!("postgres.sql"), Dialect::Postgres).expect("a schema");
    compare(&schema, include_str!("postgres.txt"));
}
