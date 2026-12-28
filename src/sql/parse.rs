//! Reading SQL.

mod postgres;

use super::{problem, unknown, At, Dialect, Kind, Problem, Res};

#[derive(Clone, Debug, PartialEq)]
pub enum Tok {
    /// Postgres takes all of these for lower case, so there they are.
    Word(String),
    /// A name in quotes, which is never a keyword.
    Quoted(String),
    /// What the text is, or `None` for a blob.
    Str(Option<String>),
    Num(String),
    /// `?`
    Param,
    Op(&'static str),
    End,
}

#[derive(Clone, Debug)]
pub struct Token {
    pub tok: Tok,
    pub at: At,
}

const OPS: &[&str] = &[
    "->>", "->", "||", "<=", ">=", "<>", "!=", "==", "<<", ">>", "+", "-", "*", "/", "%", "=", "<", ">", "&", "|", "~",
    "(", ")", ",", ".", ";",
];

pub fn lex(sql: &str, dialect: Dialect) -> Res<Vec<Token>> {
    let postgres = dialect == Dialect::Postgres;
    let ops = if postgres { postgres::OPS } else { OPS };
    let b = sql.as_bytes();
    let peek = |i: usize| b.get(i).copied().unwrap_or(0);
    let word = |c: u8| c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80;
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while peek(i).is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        let c = peek(i);
        let tok = if i >= b.len() {
            Tok::End
        } else if sql[i..].starts_with("--") {
            i = sql[i..].find('\n').map_or(b.len(), |n| i + n);
            continue;
        } else if sql[i..].starts_with("/*") {
            match if postgres { postgres::comment(&sql[i..]) } else { sql[i..].find("*/").map(|n| n + 2) } {
                Some(n) => i += n,
                None => return problem(At { start, end: start + 2 }, "this comment is never closed"),
            }
            continue;
        } else if c.is_ascii_digit() || c == b'.' && peek(i + 1).is_ascii_digit() {
            while word(peek(i)) || peek(i) == b'.' || matches!(peek(i), b'+' | b'-') && matches!(b[i - 1], b'e' | b'E')
            {
                i += 1;
            }
            Tok::Num(sql[start..i].to_string())
        } else if matches!(c, b'x' | b'X') && peek(i + 1) == b'\'' {
            i = quoted(sql, i + 1, '\'')?;
            Tok::Str(None)
        } else if postgres && matches!(c, b'e' | b'E') && peek(i + 1) == b'\'' {
            i = postgres::escaped(sql, i + 1)?;
            Tok::Str(None)
        } else if postgres && c == b'$' && !peek(i + 1).is_ascii_digit() {
            let (text, end) = postgres::dollars(sql, i)?;
            i = end;
            Tok::Str(Some(text))
        } else if word(c) {
            while word(peek(i)) || postgres && peek(i) == b'$' {
                i += 1;
            }
            let text = &sql[start..i];
            Tok::Word(if postgres { text.to_lowercase() } else { text.to_string() })
        } else if c == b'\'' {
            i = quoted(sql, i, '\'')?;
            Tok::Str(Some(sql[start + 1..i - 1].replace("''", "'")))
        } else if c == b'"' || !postgres && matches!(c, b'`' | b'[') {
            let close = if c == b'[' { ']' } else { c as char };
            i = quoted(sql, i, close)?;
            let twice = close.to_string().repeat(2);
            Tok::Quoted(sql[start + 1..i - 1].replace(&twice, &close.to_string()))
        } else if c == b'?' && !peek(i + 1).is_ascii_digit() {
            i += 1;
            Tok::Param
        } else if matches!(c, b'?' | b'$') || !postgres && matches!(c, b':' | b'@') {
            return problem(At { start, end: start + 1 }, "write each value as `?`");
        } else if let Some(op) = ops.iter().find(|op| sql[i..].starts_with(**op)) {
            i += op.len();
            Tok::Op(op)
        } else {
            let len = sql[i..].chars().next().map_or(1, char::len_utf8);
            return problem(At { start, end: start + len }, "this isn't SQL");
        };
        let done = tok == Tok::End;
        out.push(Token { tok, at: At { start, end: i } });
        if done {
            return Ok(out);
        }
    }
}

/// The end of something quoted. The closing character is written twice inside.
fn quoted(sql: &str, open: usize, close: char) -> Res<usize> {
    let mut chars = sql[open + 1..].char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c == close {
            if close != ']' && chars.peek().is_some_and(|(_, n)| *n == close) {
                chars.next();
            } else {
                return Ok(open + 1 + i + 1);
            }
        }
    }
    problem(At { start: open, end: open + 1 }, "this quote is never closed")
}

// The tree ------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct Id {
    pub s: String,
    pub at: At,
    /// Whether capital letters matter.
    pub exact: bool,
}

impl Id {
    pub fn is(&self, other: &str) -> bool {
        if self.exact {
            self.s == other
        } else {
            self.s.eq_ignore_ascii_case(other)
        }
    }
}

#[derive(Clone, Debug)]
pub struct Expr {
    pub at: At,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Null,
    /// The number as written.
    Num(String),
    /// What the text is, if that is known.
    Str(Option<String>),
    Bool,
    /// The number of the `?`, from 0.
    Param(usize),
    Col(Option<Id>, Id),
    /// `-`, `+`, `~` or `NOT`
    Unary(&'static str, Box<Expr>),
    /// Operators by their usual spelling, such as `=`, `AND` and `LIKE`.
    Binary(&'static str, Box<Expr>, Box<Expr>),
    /// Whether it is `IS NOT NULL`.
    IsNull(Box<Expr>, bool),
    Between(Box<Expr>, Box<Expr>, Box<Expr>),
    /// Whether it is `IN`, and not `NOT IN`.
    InList(Box<Expr>, Vec<Expr>, bool),
    InSelect(Box<Expr>, Box<Select>),
    Exists(Box<Select>),
    Select(Box<Select>),
    Case(Option<Box<Expr>>, Vec<(Expr, Expr)>, Option<Box<Expr>>),
    Cast(Box<Expr>, Type),
    /// `= ANY (list)` and the like, by the operator. SQLite's `IN (SELECT value FROM json_each(?))`
    /// is one too.
    Any(&'static str, Box<Expr>, Box<Expr>),
    /// `ARRAY[...]`
    List(Vec<Expr>),
    /// One of a list.
    Item(Box<Expr>, Box<Expr>),
    Call(Call),
}

/// What a column or a cast says about its values.
#[derive(Clone, Debug)]
pub struct Type {
    pub kind: Kind,
    pub list: bool,
    /// A type that the schema creates, which says which texts there are.
    pub named: Option<Id>,
    /// Whether a column of it numbers itself: exactly `INTEGER` for a key in SQLite, or
    /// `serial` in Postgres.
    pub counts: bool,
    /// Whether it may take one text for another, as `citext` does.
    pub loose: bool,
    /// Whether Postgres has fewer whole numbers in it than an `integer` can be.
    pub small: bool,
}

#[derive(Clone, Debug)]
pub struct Call {
    pub name: Id,
    pub args: Vec<Expr>,
    /// `count(*)`
    pub star: bool,
    pub filter: Option<Box<Expr>>,
    /// The expressions of `OVER (...)`.
    pub over: Option<Vec<Expr>>,
}

#[derive(Clone, Debug)]
pub struct Select {
    pub at: At,
    pub with: With,
    pub cores: Vec<Core>,
    pub order: Vec<Expr>,
    pub limit: Vec<Expr>,
}

#[derive(Clone, Debug, Default)]
pub struct With {
    pub recursive: bool,
    pub tables: Vec<(Id, Vec<Id>, Select)>,
}

#[derive(Clone, Debug)]
pub enum Core {
    Select(Box<Body>),
    Values(Vec<Vec<Expr>>),
}

#[derive(Clone, Debug)]
pub struct Body {
    pub distinct: Distinct,
    pub cols: Vec<Col>,
    pub from: Vec<Source>,
    pub filter: Option<Expr>,
    pub group: Vec<Expr>,
    pub having: Option<Expr>,
}

#[derive(Clone, Debug)]
pub enum Distinct {
    No,
    Yes,
    /// `DISTINCT ON (...)`
    On(Vec<Expr>),
}

#[derive(Clone, Debug)]
pub enum Col {
    /// `*` or `t.*`
    Star(Option<Id>, At),
    Expr(Expr, Option<Id>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Join {
    Inner,
    Left,
    Right,
    Full,
}

#[derive(Clone, Debug)]
pub struct Source {
    /// Whether it can use the tables before it.
    pub lateral: bool,
    pub join: Join,
    pub from: From,
    pub alias: Option<Id>,
    pub on: Option<Expr>,
    pub using: Vec<Id>,
}

#[derive(Clone, Debug)]
pub enum From {
    Table(Id),
    /// `generate_series(...)`, which gives one column.
    Series(Vec<Expr>),
    Select(Box<Select>),
}

#[derive(Clone, Debug)]
pub struct Upsert {
    pub target: Vec<Id>,
    pub sets: Vec<(Id, Expr)>,
    pub filters: Vec<Expr>,
}

#[derive(Clone, Debug)]
pub enum Rows {
    Select(Box<Select>),
    Default,
}

/// An expression about each row of a table.
#[derive(Clone, Debug)]
pub struct Check {
    pub name: Option<String>,
    pub e: Expr,
    /// Whether it is a `CHECK` that compares texts as they are, so that it can say
    /// which ones a column holds.
    pub exact: bool,
}

/// `REFERENCES`, for one column or several.
#[derive(Clone, Debug)]
pub struct ForeignKey {
    pub name: Option<String>,
    /// The table's own columns.
    pub from: Vec<Id>,
    pub table: Id,
    /// Empty for the primary key of `table`.
    pub to: Vec<Id>,
    /// What `ON DELETE` says, such as `CASCADE`.
    pub delete: Option<&'static str>,
}

#[derive(Clone, Debug)]
pub struct ColumnDef {
    pub name: Id,
    pub of: Type,
    pub not_null: bool,
    pub key: bool,
    pub default: bool,
    /// The default itself.
    pub start: Option<Expr>,
    pub generated: bool,
    /// `GENERATED ... AS IDENTITY`, which gives it a number.
    pub identity: bool,
    /// Whether it has a `COLLATE`, which may take "A" for "a".
    pub collated: bool,
}

#[derive(Clone, Debug)]
pub struct TableDef {
    pub name: Id,
    pub maybe: bool,
    pub columns: Vec<ColumnDef>,
    pub keys: Vec<Vec<Id>>,
    /// Columns that constraints mention.
    pub mentioned: Vec<Id>,
    pub checks: Vec<Check>,
    pub references: Vec<ForeignKey>,
    pub rowid: bool,
}

#[derive(Clone, Debug)]
pub enum Statement {
    Select(Box<Select>),
    Insert {
        with: With,
        table: Id,
        alias: Option<Id>,
        cols: Option<Vec<Id>>,
        rows: Rows,
        upserts: Vec<Upsert>,
        returning: Vec<Col>,
    },
    Update {
        with: With,
        table: Id,
        alias: Option<Id>,
        sets: Vec<(Id, Expr)>,
        from: Vec<Source>,
        filter: Option<Expr>,
        returning: Vec<Col>,
    },
    Delete {
        with: With,
        table: Id,
        alias: Option<Id>,
        /// What `USING` adds.
        from: Vec<Source>,
        filter: Option<Expr>,
        returning: Vec<Col>,
    },
    CreateTable(TableDef),
    /// Whether it can replace another one.
    CreateView(Id, Vec<Id>, Box<Select>, bool),
    CreateIndex(Id, Vec<Expr>),
    AddColumn(Id, ColumnDef, Vec<Check>, Vec<ForeignKey>),
    DropColumn(Id, Id),
    RenameColumn(Id, Id, Id),
    RenameTable(Id, Id),
    /// Whether it is `IF EXISTS`.
    DropTable(Id, bool),
    DropIndex,
    /// Several changes in one, as Postgres has them.
    All(Vec<Statement>),
    /// Something only if the table exists, or the column.
    Maybe(Id, Option<Id>, Box<Statement>),
    /// Whether a column can be null from now on.
    Nullable(Id, Id, bool),
    /// Whether it has a default from now on.
    Default(Id, Id, Option<Expr>),
    Retype(Id, Id, Type, Option<Expr>),
    /// Conditions, and foreign keys with the table's own columns first.
    AddConstraint(Id, Vec<Check>, Vec<Id>, Vec<ForeignKey>, Vec<Vec<Id>>),
    DropConstraint(Id, String),
    RenameConstraint(Id, String, String),
    CreateEnum(Id, Vec<String>),
    /// A type gets a new text, maybe in place of another one.
    ChangeEnum(Id, String, Option<String>),
    RenameEnum(Id, Id),
    DropEnum(Id, bool),
    /// Something that changes no table, such as a function.
    Other,
}

// The parser ------------------------------------------------------------------------

/// Words that end an expression or a table, so they can't be a name after it.
const RESERVED: &[&str] = &[
    "ALL",
    "AND",
    "AS",
    "BETWEEN",
    "BY",
    "CASE",
    "CHECK",
    "COLLATE",
    "CONSTRAINT",
    "CREATE",
    "CROSS",
    "DEFAULT",
    "DELETE",
    "DISTINCT",
    "DO",
    "DROP",
    "ELSE",
    "END",
    "ESCAPE",
    "EXCEPT",
    "EXISTS",
    "FILTER",
    "FOREIGN",
    "FROM",
    "FULL",
    "GLOB",
    "GROUP",
    "HAVING",
    "IN",
    "INNER",
    "INSERT",
    "INTERSECT",
    "INTO",
    "IS",
    "ISNULL",
    "JOIN",
    "LEFT",
    "LIKE",
    "LIMIT",
    "MATCH",
    "NATURAL",
    "NOT",
    "NOTNULL",
    "NULL",
    "OFFSET",
    "ON",
    "OR",
    "ORDER",
    "OVER",
    "PRIMARY",
    "REFERENCES",
    "REGEXP",
    "RETURNING",
    "RIGHT",
    "SELECT",
    "SET",
    "TABLE",
    "THEN",
    "UNION",
    "UNIQUE",
    "UPDATE",
    "USING",
    "VALUES",
    "WHEN",
    "WHERE",
    "WINDOW",
    "WITH",
];

const MAX_DEPTH: u32 = 100;

pub struct Parser<'a> {
    dialect: Dialect,
    toks: &'a [Token],
    pos: usize,
    pub params: usize,
    depth: u32,
    /// Whether there was a `COLLATE` in an expression.
    collated: bool,
}

fn show(t: &Tok) -> String {
    match t {
        Tok::Word(s) | Tok::Num(s) => format!("`{s}`"),
        Tok::Quoted(s) => format!("`\"{s}\"`"),
        Tok::Str(_) => "a text".into(),
        Tok::Param => "`?`".into(),
        Tok::Op(s) => format!("`{s}`"),
        Tok::End => "the end of the SQL".into(),
    }
}

/// The kind that a column's type stands for.
fn column_kind(name: &str) -> Option<Kind> {
    let n = name.to_ascii_uppercase();
    let has = |all: &[&str]| all.iter().any(|w| n.contains(w));
    if n.is_empty() || n == "ANY" {
        Some(Kind::Any)
    } else if n == "BOOLEAN" || n == "BOOL" {
        Some(Kind::Bool)
    } else if has(&["CHAR", "CLOB", "TEXT", "BLOB"]) {
        Some(Kind::Str)
    } else if has(&["INT"]) {
        Some(Kind::Int)
    } else if has(&["REAL", "FLOA", "DOUB", "NUMERIC", "DECIMAL"]) {
        Some(Kind::Num)
    } else if n == "DATE" {
        Some(Kind::Date)
    } else if n == "TIMESTAMP" || n == "DATETIME" {
        Some(Kind::Time)
    } else {
        None
    }
}

impl<'a> Parser<'a> {
    pub fn new(toks: &'a [Token], dialect: Dialect) -> Parser<'a> {
        Parser { dialect, toks, pos: 0, params: 0, depth: 0, collated: false }
    }

    fn postgres(&self) -> bool {
        self.dialect == Dialect::Postgres
    }

    fn id(&self, s: impl Into<String>, at: At) -> Id {
        Id { s: s.into(), at, exact: self.postgres() }
    }

    fn tok(&self) -> &'a Tok {
        &self.toks[self.pos].tok
    }

    fn at(&self) -> At {
        self.toks[self.pos].at
    }

    fn prev(&self) -> At {
        self.toks[self.pos.saturating_sub(1)].at
    }

    fn bump(&mut self) -> At {
        let at = self.at();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        at
    }

    fn word_at(&self, ahead: usize, word: &str) -> bool {
        matches!(self.toks.get(self.pos + ahead).map(|t| &t.tok), Some(Tok::Word(w)) if w.eq_ignore_ascii_case(word))
    }

    fn is(&self, word: &str) -> bool {
        self.word_at(0, word)
    }

    /// Skip the words if they all come next.
    fn eat(&mut self, words: &str) -> bool {
        let all: Vec<&str> = words.split(' ').collect();
        let yes = all.iter().enumerate().all(|(i, w)| self.word_at(i, w));
        if yes {
            for _ in all {
                self.bump();
            }
        }
        yes
    }

    fn is_op(&self, op: &str) -> bool {
        matches!(self.tok(), Tok::Op(o) if *o == op)
    }

    fn eat_op(&mut self, op: &str) -> bool {
        let yes = self.is_op(op);
        if yes {
            self.bump();
        }
        yes
    }

    fn unexpected<T>(&self, wanted: &str) -> Res<T> {
        problem(self.at(), format!("expected {wanted}, found {}", show(self.tok())))
    }

    fn word(&mut self, words: &str) -> Res<()> {
        if self.eat(words) {
            return Ok(());
        }
        self.unexpected(&format!("`{words}`"))
    }

    fn op(&mut self, op: &str) -> Res<At> {
        if self.is_op(op) {
            return Ok(self.bump());
        }
        self.unexpected(&format!("`{op}`"))
    }

    fn free_name(&self) -> bool {
        match self.tok() {
            Tok::Quoted(_) => true,
            Tok::Word(w) => {
                let more = if self.postgres() { postgres::RESERVED } else { &[] };
                !RESERVED.iter().chain(more).any(|r| r.eq_ignore_ascii_case(w))
            }
            _ => false,
        }
    }

    fn name(&mut self, what: &str) -> Res<Id> {
        match self.tok() {
            Tok::Word(s) | Tok::Quoted(s) if self.free_name() => {
                let at = self.bump();
                Ok(self.id(s.clone(), at))
            }
            Tok::Word(s) if self.postgres() && postgres::RESERVED.iter().any(|r| r.eq_ignore_ascii_case(s)) => {
                let msg = format!("`{s}` is one of Postgres's own words; as a name, write it in quotes: `\"{s}\"`");
                problem(self.at(), msg)
            }
            _ => self.unexpected(what),
        }
    }

    fn table_name(&mut self) -> Res<Id> {
        if self.postgres() && self.eat("PUBLIC") {
            self.op(".")?;
        }
        let name = self.name("a table")?;
        if self.is_op(".") {
            let what = if self.postgres() { "schemas other than `public`" } else { "tables of an attached database" };
            return unknown(name.at, what);
        }
        Ok(name)
    }

    fn list<T>(&mut self, mut one: impl FnMut(&mut Self) -> Res<T>) -> Res<Vec<T>> {
        let mut out = vec![one(self)?];
        while self.eat_op(",") {
            out.push(one(self)?);
        }
        Ok(out)
    }

    fn names(&mut self) -> Res<Vec<Id>> {
        self.op("(")?;
        let out = self.list(|p| p.name("a column"))?;
        self.op(")")?;
        Ok(out)
    }

    fn deeper<T>(&mut self, f: impl FnOnce(&mut Self) -> Res<T>) -> Res<T> {
        if self.depth >= MAX_DEPTH {
            return problem(self.at(), "this is nested too deeply");
        }
        self.depth += 1;
        let r = f(self);
        self.depth -= 1;
        r
    }

    /// One whole statement, with nothing after it.
    pub fn whole(&mut self) -> Res<Statement> {
        let s = self.statement()?;
        self.eat_op(";");
        if *self.tok() != Tok::End {
            return self.unexpected("the end of the SQL");
        }
        Ok(s)
    }

    fn statement(&mut self) -> Res<Statement> {
        if self.postgres() {
            if let Some(s) = self.postgres_statement()? {
                return Ok(s);
            }
        }
        let with = self.with()?;
        if self.is("SELECT") || self.is("VALUES") {
            return Ok(Statement::Select(Box::new(self.select(with)?)));
        }
        if self.is("INSERT") || self.is("REPLACE") && !self.postgres() {
            return self.insert(with);
        }
        if self.eat("UPDATE") {
            self.conflict_word()?;
            let table = self.table_name()?;
            let alias = self.alias()?;
            self.word("SET")?;
            let sets = self.sets()?;
            let from = if self.eat("FROM") { self.sources()? } else { Vec::new() };
            let filter = self.optional("WHERE")?;
            return Ok(Statement::Update { with, table, alias, sets, from, filter, returning: self.returning()? });
        }
        if self.eat("DELETE") {
            self.word("FROM")?;
            let table = self.table_name()?;
            let alias = self.alias()?;
            let from = if self.postgres() && self.eat("USING") { self.sources()? } else { Vec::new() };
            let filter = self.optional("WHERE")?;
            return Ok(Statement::Delete { with, table, alias, from, filter, returning: self.returning()? });
        }
        if with.tables.is_empty() {
            if self.eat("CREATE") {
                return self.create();
            }
            if self.eat("ALTER TABLE") {
                return self.alter();
            }
            if self.eat("DROP") {
                return self.drop();
            }
            for w in ["PRAGMA", "BEGIN", "COMMIT", "ROLLBACK", "SAVEPOINT", "RELEASE", "ATTACH", "VACUUM", "EXPLAIN"] {
                if self.is(w) {
                    return unknown(self.at(), &format!("`{w}`"));
                }
            }
        }
        self.unexpected("a statement such as `SELECT`")
    }

    fn optional(&mut self, word: &str) -> Res<Option<Expr>> {
        if self.eat(word) {
            return self.expr().map(Some);
        }
        Ok(None)
    }

    // Queries ---------------------------------------------------------------------

    fn with(&mut self) -> Res<With> {
        let mut out = With::default();
        if self.eat("WITH") {
            out.recursive = self.eat("RECURSIVE");
            out.tables = self.list(|p| {
                let name = p.name("a name")?;
                let cols = if p.is_op("(") { p.names()? } else { Vec::new() };
                p.word("AS")?;
                if !p.eat("NOT MATERIALIZED") {
                    p.eat("MATERIALIZED");
                }
                p.op("(")?;
                let s = p.query()?;
                p.op(")")?;
                Ok((name, cols, s))
            })?;
        }
        Ok(out)
    }

    fn query(&mut self) -> Res<Select> {
        self.deeper(|p| {
            let with = p.with()?;
            p.select(with)
        })
    }

    fn select(&mut self, with: With) -> Res<Select> {
        let start = self.at();
        let mut cores = vec![self.core()?];
        while self.eat("UNION ALL") || self.eat("UNION") || self.eat("INTERSECT") || self.eat("EXCEPT") {
            cores.push(self.core()?);
        }
        let order = if self.eat("ORDER BY") { self.order()? } else { Vec::new() };
        let mut limit = Vec::new();
        if self.postgres() {
            self.locks()?;
        }
        if self.eat("LIMIT") {
            limit.push(self.expr()?);
            if self.eat("OFFSET") || !self.postgres() && self.eat_op(",") {
                limit.push(self.expr()?);
            }
        } else if self.postgres() && self.eat("OFFSET") {
            limit.push(self.expr()?);
        }
        if self.postgres() {
            self.locks()?;
        }
        Ok(Select { at: start.to(self.prev()), with, cores, order, limit })
    }

    fn order(&mut self) -> Res<Vec<Expr>> {
        self.list(|p| {
            let e = p.expr()?;
            if !p.eat("ASC") {
                p.eat("DESC");
            }
            if !p.eat("NULLS FIRST") {
                p.eat("NULLS LAST");
            }
            Ok(e)
        })
    }

    fn core(&mut self) -> Res<Core> {
        if self.eat("VALUES") {
            let rows = self.list(|p| {
                p.op("(")?;
                let row = p.list(Self::expr)?;
                p.op(")")?;
                Ok(row)
            })?;
            return Ok(Core::Values(rows));
        }
        self.word("SELECT")?;
        let distinct = if self.eat("DISTINCT") {
            if self.postgres() && self.eat("ON") {
                self.op("(")?;
                let on = self.list(Self::expr)?;
                self.op(")")?;
                Distinct::On(on)
            } else {
                Distinct::Yes
            }
        } else {
            self.eat("ALL");
            Distinct::No
        };
        let cols = self.columns()?;
        let from = if self.eat("FROM") { self.sources()? } else { Vec::new() };
        let filter = self.optional("WHERE")?;
        let group = if self.eat("GROUP BY") { self.list(Self::expr)? } else { Vec::new() };
        let having = self.optional("HAVING")?;
        if self.is("WINDOW") {
            return unknown(self.at(), "`WINDOW`");
        }
        Ok(Core::Select(Box::new(Body { distinct, cols, from, filter, group, having })))
    }

    fn columns(&mut self) -> Res<Vec<Col>> {
        self.list(|p| {
            if p.is_op("*") {
                return Ok(Col::Star(None, p.bump()));
            }
            let all =
                |i: usize, op: &str| matches!(p.toks.get(p.pos + i).map(|t| &t.tok), Some(Tok::Op(o)) if *o == op);
            if p.free_name() && all(1, ".") && all(2, "*") {
                let table = p.name("a table")?;
                p.bump();
                let at = table.at.to(p.bump());
                return Ok(Col::Star(Some(table), at));
            }
            let e = p.expr()?;
            if let (true, true, Some(Tok::Word(w))) = (p.postgres(), p.is("AS"), p.toks.get(p.pos + 1).map(|t| &t.tok))
            {
                // Here any word can be a name.
                p.bump();
                let at = p.bump();
                return Ok(Col::Expr(e, Some(p.id(w.clone(), at))));
            }
            Ok(Col::Expr(e, p.alias()?))
        })
    }

    fn alias(&mut self) -> Res<Option<Id>> {
        if self.eat("AS") {
            return self.name("a name").map(Some);
        }
        if self.free_name() {
            return self.name("a name").map(Some);
        }
        Ok(None)
    }

    fn sources(&mut self) -> Res<Vec<Source>> {
        let mut out = vec![self.source(Join::Inner)?];
        loop {
            if self.is("NATURAL") {
                return unknown(self.at(), "`NATURAL JOIN`");
            }
            let join = if self.eat_op(",") || self.eat("JOIN") || self.eat("INNER JOIN") || self.eat("CROSS JOIN") {
                Join::Inner
            } else if self.eat("LEFT JOIN") || self.eat("LEFT OUTER JOIN") {
                Join::Left
            } else if self.eat("RIGHT JOIN") || self.eat("RIGHT OUTER JOIN") {
                Join::Right
            } else if self.eat("FULL JOIN") || self.eat("FULL OUTER JOIN") {
                Join::Full
            } else {
                return Ok(out);
            };
            out.push(self.source(join)?);
        }
    }

    fn source(&mut self, join: Join) -> Res<Source> {
        let lateral = self.postgres() && self.eat("LATERAL");
        let from = if self.postgres() && self.is("GENERATE_SERIES") {
            self.bump();
            self.op("(")?;
            let args = self.list(Self::expr)?;
            self.op(")")?;
            From::Series(args)
        } else if self.eat_op("(") {
            if !self.is("SELECT") && !self.is("WITH") && !self.is("VALUES") {
                return unknown(self.at(), "joins in parentheses");
            }
            let s = self.query()?;
            self.op(")")?;
            From::Select(Box::new(s))
        } else {
            let name = self.table_name()?;
            if self.is_op("(") {
                return unknown(name.at, "functions that give a table");
            }
            From::Table(name)
        };
        let alias = self.alias()?;
        if self.postgres() && alias.is_some() && self.is_op("(") {
            return unknown(self.at(), "names for the columns here");
        }
        if self.is("INDEXED") || self.is("NOT") {
            return unknown(self.at(), "`INDEXED BY`");
        }
        let on = self.optional("ON")?;
        let using = if self.eat("USING") { self.names()? } else { Vec::new() };
        if self.postgres() && alias.is_none() && !matches!(from, From::Table(_)) {
            return problem(self.prev(), "this needs a name; add one with `AS`");
        }
        Ok(Source { lateral, join, from, alias, on, using })
    }

    // Changes ------------------------------------------------------------------------

    /// `OR REPLACE` and the like.
    fn conflict_word(&mut self) -> Res<()> {
        if !self.postgres()
            && self.eat("OR")
            && !["REPLACE", "IGNORE", "ABORT", "FAIL", "ROLLBACK"].iter().any(|w| self.eat(w))
        {
            return self.unexpected("`REPLACE` or `IGNORE`");
        }
        Ok(())
    }

    fn sets(&mut self) -> Res<Vec<(Id, Expr)>> {
        self.list(|p| {
            if p.is_op("(") {
                return unknown(p.at(), "setting several columns at once");
            }
            let name = p.name("a column")?;
            p.op("=")?;
            Ok((name, p.expr()?))
        })
    }

    fn returning(&mut self) -> Res<Vec<Col>> {
        if self.eat("RETURNING") {
            return self.columns();
        }
        Ok(Vec::new())
    }

    fn insert(&mut self, with: With) -> Res<Statement> {
        if !self.eat("REPLACE") {
            self.word("INSERT")?;
            self.conflict_word()?;
        }
        self.word("INTO")?;
        let table = self.table_name()?;
        let alias = if self.eat("AS") { Some(self.name("a name")?) } else { None };
        let cols = if self.is_op("(") { Some(self.names()?) } else { None };
        if self.postgres() && (self.eat("OVERRIDING SYSTEM VALUE") || self.eat("OVERRIDING USER VALUE")) {
            return unknown(self.prev(), "`OVERRIDING`");
        }
        let rows = if self.eat("DEFAULT VALUES") {
            Rows::Default
        } else if self.is("SELECT") || self.is("VALUES") || self.is("WITH") {
            Rows::Select(Box::new(self.query()?))
        } else {
            return self.unexpected("`VALUES` or `SELECT`");
        };
        let mut upserts = Vec::new();
        while self.eat("ON CONFLICT") {
            let mut u = Upsert { target: Vec::new(), sets: Vec::new(), filters: Vec::new() };
            if self.is_op("(") {
                u.target = self.names()?;
                u.filters.extend(self.optional("WHERE")?);
            } else if self.postgres() && self.eat("ON CONSTRAINT") {
                self.name("a constraint")?;
            } else if self.postgres() && self.is("DO") && self.word_at(1, "UPDATE") {
                return problem(self.at(), "Postgres needs the columns that are in conflict, as in `ON CONFLICT (id)`");
            }
            self.word("DO")?;
            if !self.eat("NOTHING") {
                self.word("UPDATE SET")?;
                u.sets = self.sets()?;
                u.filters.extend(self.optional("WHERE")?);
            }
            upserts.push(u);
        }
        Ok(Statement::Insert { with, table, alias, cols, rows, upserts, returning: self.returning()? })
    }

    // Expressions --------------------------------------------------------------------

    fn expr(&mut self) -> Res<Expr> {
        self.deeper(|p| p.binary(0))
    }

    /// The operator that comes next and its strength, if it is a plain one.
    fn operator(&self) -> Option<(&'static str, u8)> {
        if self.postgres() {
            return postgres::operator(self.tok());
        }
        let op = match self.tok() {
            Tok::Op(o) => *o,
            Tok::Word(w) => {
                ["OR", "AND", "LIKE", "GLOB", "MATCH", "REGEXP"].into_iter().find(|k| k.eq_ignore_ascii_case(w))?
            }
            _ => return None,
        };
        let strength = match op {
            "OR" => 1,
            "AND" => 2,
            "=" | "==" | "<>" | "!=" | "LIKE" | "GLOB" | "MATCH" | "REGEXP" => 4,
            "<" | "<=" | ">" | ">=" => 5,
            "&" | "|" | "<<" | ">>" => 6,
            "+" | "-" => 7,
            "*" | "/" | "%" => 8,
            "||" | "->" | "->>" => 9,
            _ => return None,
        };
        Some((op, strength))
    }

    fn binary(&mut self, min: u8) -> Res<Expr> {
        let start = self.at();
        let mut left = if min <= 3 && self.is("NOT") && !self.word_at(1, "EXISTS") {
            self.bump();
            let inner = self.deeper(|p| p.binary(3))?;
            Expr { at: start.to(self.prev()), kind: ExprKind::Unary("NOT", Box::new(inner)) }
        } else {
            self.unary()?
        };
        loop {
            if min <= 4 {
                if let Some(kind) = self.special(&left)? {
                    left = Expr { at: start.to(self.prev()), kind };
                    continue;
                }
            }
            let Some((op, strength)) = self.operator().filter(|(_, s)| *s >= min) else { return Ok(left) };
            if matches!(op, "MATCH" | "REGEXP") {
                return unknown(self.at(), &format!("`{op}`"));
            }
            self.bump();
            if self.postgres() && ["ANY", "SOME", "ALL"].iter().any(|w| self.is(w)) {
                left = self.any(op, left, start)?;
                continue;
            }
            let right = self.deeper(|p| p.binary(strength + 1))?;
            if matches!(op, "LIKE" | "ILIKE") && self.eat("ESCAPE") {
                self.unary()?;
            }
            left = Expr { at: start.to(self.prev()), kind: ExprKind::Binary(op, Box::new(left), Box::new(right)) };
        }
    }

    /// The rest of `IN (SELECT value FROM json_each(?))`, which is how SQLite takes a list.
    fn json_list(&mut self) -> Res<Expr> {
        self.op("(")?;
        let list = self.expr()?;
        if !matches!(list.kind, ExprKind::Param(_)) {
            return unknown(list.at, "`json_each` with anything but a `?`");
        }
        self.op(")")?;
        self.op(")")?;
        Ok(list)
    }

    /// `IS`, `IN`, `BETWEEN` and others that aren't plain operators.
    fn special(&mut self, left: &Expr) -> Res<Option<ExprKind>> {
        let subject = || Box::new(left.clone());
        if self.eat("ISNULL") {
            return Ok(Some(ExprKind::IsNull(subject(), false)));
        }
        if self.eat("NOTNULL") || self.eat("NOT NULL") {
            return Ok(Some(ExprKind::IsNull(subject(), true)));
        }
        if self.eat("IS") {
            let not = self.eat("NOT");
            if self.eat("NULL") {
                return Ok(Some(ExprKind::IsNull(subject(), not)));
            }
            let distinct = self.eat("DISTINCT FROM");
            if self.postgres() && !distinct {
                if self.eat("TRUE") || self.eat("FALSE") || self.eat("UNKNOWN") {
                    let yes = Expr { at: self.prev(), kind: ExprKind::Bool };
                    return Ok(Some(ExprKind::Binary("IS", subject(), Box::new(yes))));
                }
                return self.unexpected("`NULL`, `TRUE`, `FALSE` or `DISTINCT FROM`");
            }
            let right = self.deeper(|p| p.binary(5))?;
            return Ok(Some(ExprKind::Binary("IS", subject(), Box::new(right))));
        }
        let not = self.is("NOT")
            && ["IN", "BETWEEN", "LIKE", if self.postgres() { "ILIKE" } else { "GLOB" }]
                .iter()
                .any(|w| self.word_at(1, w));
        if not {
            self.bump();
        }
        if self.eat("BETWEEN") {
            let low = self.deeper(|p| p.binary(5))?;
            self.word("AND")?;
            let high = self.deeper(|p| p.binary(5))?;
            return Ok(Some(ExprKind::Between(subject(), Box::new(low), Box::new(high))));
        }
        if self.eat("IN") {
            if !self.is_op("(") {
                return self.unexpected("`(`");
            }
            self.bump();
            if !self.postgres() && self.eat("SELECT VALUE FROM JSON_EACH") {
                let list = self.json_list()?;
                let op = if not { "NOT IN" } else { "=" };
                return Ok(Some(ExprKind::Any(op, subject(), Box::new(list))));
            }
            if self.is("SELECT") || self.is("WITH") || self.is("VALUES") {
                let s = self.query()?;
                self.op(")")?;
                return Ok(Some(ExprKind::InSelect(subject(), Box::new(s))));
            }
            let all = if self.is_op(")") { Vec::new() } else { self.list(Self::expr)? };
            self.op(")")?;
            return Ok(Some(ExprKind::InList(subject(), all, !not)));
        }
        if not {
            // `NOT LIKE` gives the same type as `LIKE`.
            let op = if self.eat("GLOB") { "GLOB" } else { "LIKE" };
            if !self.eat("ILIKE") {
                self.eat("LIKE");
            }
            let right = self.deeper(|p| p.binary(5))?;
            if self.eat("ESCAPE") {
                self.unary()?;
            }
            return Ok(Some(ExprKind::Binary(op, subject(), Box::new(right))));
        }
        Ok(None)
    }

    fn unary(&mut self) -> Res<Expr> {
        let start = self.at();
        for op in ["-", "+", "~"] {
            if self.eat_op(op) {
                let inner = self.deeper(Self::unary)?;
                return Ok(Expr { at: start.to(self.prev()), kind: ExprKind::Unary(op, Box::new(inner)) });
            }
        }
        let mut e = self.primary()?;
        if self.postgres() {
            e = self.after(e, start)?;
        }
        if self.eat("COLLATE") {
            self.name("a collation")?;
            self.collated = true;
        }
        Ok(e)
    }

    fn primary(&mut self) -> Res<Expr> {
        let start = self.at();
        if self.postgres() {
            if let Some(kind) = self.postgres_value()? {
                return Ok(Expr { at: start.to(self.prev()), kind });
            }
        }
        let kind = match self.tok().clone() {
            Tok::Num(n) => {
                self.bump();
                let hex = n.strip_prefix("0x").or(n.strip_prefix("0X"));
                if !hex.map_or(n.parse::<f64>().is_ok(), |h| u64::from_str_radix(h, 16).is_ok()) {
                    return problem(start, "malformed number");
                }
                ExprKind::Num(n)
            }
            Tok::Str(text) => {
                self.bump();
                ExprKind::Str(text)
            }
            Tok::Param => {
                self.bump();
                self.params += 1;
                ExprKind::Param(self.params - 1)
            }
            Tok::Op("(") => {
                self.bump();
                if self.is("SELECT") || self.is("WITH") || self.is("VALUES") {
                    let s = self.query()?;
                    self.op(")")?;
                    ExprKind::Select(Box::new(s))
                } else {
                    let e = self.expr()?;
                    if self.is_op(",") {
                        return unknown(start, "lists of values here");
                    }
                    self.op(")")?;
                    return Ok(Expr { at: start.to(self.prev()), ..e });
                }
            }
            Tok::Word(_) if self.eat("NULL") => ExprKind::Null,
            Tok::Word(_) if self.eat("TRUE") || self.eat("FALSE") => ExprKind::Bool,
            Tok::Word(_) if self.is("CURRENT_DATE") => {
                self.bump();
                let today = Expr { at: start, kind: ExprKind::Str(Some("now".into())) };
                let name = self.id("date", start);
                ExprKind::Call(Call { name, args: vec![today], star: false, filter: None, over: None })
            }
            Tok::Word(_) if self.eat("CURRENT_TIMESTAMP") || self.eat("CURRENT_TIME") => ExprKind::Str(None),
            Tok::Word(_) if self.eat("EXISTS") || self.eat("NOT EXISTS") => {
                self.op("(")?;
                let s = self.query()?;
                self.op(")")?;
                ExprKind::Exists(Box::new(s))
            }
            Tok::Word(_) if self.eat("CASE") => {
                let subject = if self.is("WHEN") { None } else { Some(Box::new(self.expr()?)) };
                let mut arms = Vec::new();
                while self.eat("WHEN") {
                    let when = self.expr()?;
                    self.word("THEN")?;
                    arms.push((when, self.expr()?));
                }
                if arms.is_empty() {
                    return self.unexpected("`WHEN`");
                }
                let other = self.optional("ELSE")?.map(Box::new);
                self.word("END")?;
                ExprKind::Case(subject, arms, other)
            }
            Tok::Word(_) if self.eat("CAST") => {
                self.op("(")?;
                let e = self.expr()?;
                self.word("AS")?;
                let at = self.at();
                let of = self.column_type()?;
                if matches!(of.kind, Kind::Date | Kind::Time) && !self.postgres() {
                    return problem(at, "SQLite would make this a number; write `date(...)` for a date");
                }
                self.op(")")?;
                ExprKind::Cast(Box::new(e), of)
            }
            // Functions that are also keywords.
            Tok::Word(w) if self.word_call(&["REPLACE", "GLOB", "LIKE", "LEFT", "RIGHT"]) => {
                self.bump();
                self.call(self.id(w, start))?
            }
            Tok::Word(_) | Tok::Quoted(_) if self.free_name() => {
                let name = self.name("a column")?;
                if self.is_op("(") {
                    self.call(name)?
                } else if self.eat_op(".") {
                    let col = self.name("a column")?;
                    if self.is_op(".") {
                        return unknown(name.at, "names with three parts");
                    }
                    ExprKind::Col(Some(name), col)
                } else {
                    ExprKind::Col(None, name)
                }
            }
            _ => return self.unexpected("a value"),
        };
        Ok(Expr { at: start.to(self.prev()), kind })
    }

    fn word_call(&self, words: &[&str]) -> bool {
        let open = matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Op("(")));
        open && words.iter().any(|w| self.is(w))
    }

    fn call(&mut self, name: Id) -> Res<ExprKind> {
        self.op("(")?;
        let mut call = Call { name, args: Vec::new(), star: false, filter: None, over: None };
        if self.eat_op("*") {
            call.star = true;
        } else if !self.is_op(")") {
            self.eat("DISTINCT");
            call.args = self.list(Self::expr)?;
            if self.eat("ORDER BY") {
                self.order()?;
            }
        }
        self.op(")")?;
        if self.eat("FILTER") {
            self.op("(")?;
            self.word("WHERE")?;
            call.filter = Some(Box::new(self.expr()?));
            self.op(")")?;
        }
        if self.eat("OVER") {
            self.op("(")?;
            let mut all = Vec::new();
            if self.eat("PARTITION BY") {
                all = self.list(Self::expr)?;
            }
            if self.eat("ORDER BY") {
                all.extend(self.order()?);
            }
            if !self.is_op(")") {
                return unknown(self.at(), "the frame of a window");
            }
            self.op(")")?;
            call.over = Some(all);
        }
        Ok(ExprKind::Call(call))
    }

    // Tables ----------------------------------------------------------------------------

    /// The rest of a statement that changes no table.
    fn other(&mut self) -> Statement {
        while *self.tok() != Tok::End {
            self.bump();
        }
        Statement::Other
    }

    fn create(&mut self) -> Res<Statement> {
        if self.eat("TRIGGER") {
            return Ok(self.other());
        }
        let unique = self.eat("UNIQUE");
        if self.eat("INDEX") {
            self.eat("IF NOT EXISTS");
            self.name("a name for the index")?;
            self.word("ON")?;
            let table = self.table_name()?;
            self.op("(")?;
            let mut cols = self.order()?;
            self.op(")")?;
            cols.extend(self.optional("WHERE")?);
            return Ok(Statement::CreateIndex(table, cols));
        }
        if unique {
            return self.unexpected("`INDEX`");
        }
        if self.eat("VIEW") {
            self.eat("IF NOT EXISTS");
            let name = self.table_name()?;
            let cols = if self.is_op("(") { self.names()? } else { Vec::new() };
            self.word("AS")?;
            return Ok(Statement::CreateView(name, cols, Box::new(self.query()?), false));
        }
        if !self.eat("TABLE") {
            let what = if self.is("VIRTUAL") { "virtual tables" } else { "this kind of `CREATE`" };
            return unknown(self.at(), what);
        }
        let maybe = self.eat("IF NOT EXISTS");
        let name = self.table_name()?;
        if self.is("AS") {
            return unknown(self.at(), "`CREATE TABLE ... AS`");
        }
        self.op("(")?;
        let mut t = TableDef {
            name,
            maybe,
            columns: Vec::new(),
            keys: Vec::new(),
            mentioned: Vec::new(),
            checks: Vec::new(),
            references: Vec::new(),
            rowid: true,
        };
        loop {
            if !self.table_constraint(&mut t)? {
                let c = self.column(&mut t.checks, &mut t.references)?;
                t.columns.push(c);
            }
            if !self.eat_op(",") {
                break;
            }
        }
        self.op(")")?;
        if self.postgres() {
            t.rowid = false;
            self.table_options()?;
            return Ok(Statement::CreateTable(t));
        }
        loop {
            if self.eat("WITHOUT ROWID") {
                t.rowid = false;
            } else if !self.eat("STRICT") {
                break;
            }
            self.eat_op(",");
        }
        Ok(Statement::CreateTable(t))
    }

    fn table_constraint(&mut self, t: &mut TableDef) -> Res<bool> {
        let name = if self.eat("CONSTRAINT") { Some(self.name("a name")?.s) } else { None };
        if self.eat("PRIMARY KEY") {
            let cols = self.names()?;
            t.mentioned.extend(cols.clone());
            t.keys.push(cols);
            self.conflict_clause()?;
        } else if self.eat("UNIQUE") {
            if self.postgres() && !self.eat("NULLS NOT DISTINCT") {
                self.eat("NULLS DISTINCT");
            }
            let cols = self.names()?;
            t.mentioned.extend(cols);
            self.conflict_clause()?;
        } else if self.eat("CHECK") {
            let check = self.check()?;
            t.checks.push(Check { name, ..check });
        } else if self.eat("FOREIGN KEY") {
            let cols = self.names()?;
            t.mentioned.extend(cols.clone());
            self.word("REFERENCES")?;
            t.references.push(self.reference(name, cols)?);
        } else {
            return Ok(false);
        }
        Ok(true)
    }

    fn conflict_clause(&mut self) -> Res<()> {
        if self.eat("ON CONFLICT") {
            self.bump();
        }
        Ok(())
    }

    /// What a column's type stands for.
    fn column_type(&mut self) -> Res<Type> {
        if self.postgres() {
            return self.postgres_type();
        }
        let start = self.at();
        let mut words: Vec<String> = Vec::new();
        while let (Tok::Word(w), true) =
            (self.tok(), self.free_name() && !self.is("GENERATED") && !self.is("DEFERRABLE"))
        {
            words.push(w.clone());
            self.bump();
        }
        if !words.is_empty() && self.eat_op("(") {
            self.list(Self::unary)?;
            self.op(")")?;
        }
        let name = words.join(" ");
        match column_kind(&name) {
            Some(kind) => {
                let counts = name.eq_ignore_ascii_case("INTEGER");
                Ok(Type { kind, list: false, named: None, counts, loose: false, small: false })
            }
            None => Err(Problem {
                at: start.to(self.prev()),
                msg: format!("what `{name}` holds isn't known"),
                note: Some("use INTEGER, REAL, TEXT, BLOB, BOOLEAN, DATE or TIMESTAMP".into()),
                unknown: false,
            }),
        }
    }

    fn check(&mut self) -> Res<Check> {
        self.op("(")?;
        self.collated = false;
        let e = self.expr()?;
        self.op(")")?;
        Ok(Check { name: None, e, exact: !self.collated })
    }

    fn column(&mut self, checks: &mut Vec<Check>, references: &mut Vec<ForeignKey>) -> Res<ColumnDef> {
        let name = self.name("a column")?;
        let of = self.column_type()?;
        let mut constraint = None;
        let mut c = ColumnDef {
            name,
            of,
            not_null: false,
            key: false,
            default: false,
            start: None,
            generated: false,
            identity: false,
            collated: false,
        };
        loop {
            if self.eat("CONSTRAINT") {
                constraint = Some(self.name("a name")?.s);
            } else if self.eat("PRIMARY KEY") {
                c.key = true;
                if self.eat("DESC") {
                    c.of.counts = false; // SQLite doesn't number these itself
                }
                self.eat("ASC");
                self.conflict_clause()?;
                self.eat("AUTOINCREMENT");
            } else if self.eat("NOT NULL") {
                c.not_null = true;
                self.conflict_clause()?;
            } else if self.eat("UNIQUE") {
                self.conflict_clause()?;
            } else if self.eat("NULL") {
            } else if self.eat("CHECK") {
                let check = self.check()?;
                checks.push(Check { name: constraint.take(), ..check });
            } else if self.postgres() && self.identity(&mut c)? {
            } else if self.eat("DEFAULT") {
                c.default = !self.is("NULL");
                let start = if self.postgres() { self.deeper(|p| p.binary(5))? } else { self.unary()? };
                c.start = c.default.then_some(start);
            } else if self.eat("COLLATE") {
                self.name("a collation")?;
                c.collated = true;
            } else if self.eat("REFERENCES") {
                references.push(self.reference(constraint.take(), vec![c.name.clone()])?);
            } else if self.eat("GENERATED ALWAYS AS") || self.eat("AS") {
                c.generated = true;
                let made = self.check()?;
                checks.push(Check { exact: false, ..made });
                if !self.eat("STORED") {
                    self.eat("VIRTUAL");
                }
            } else {
                return Ok(c);
            }
        }
    }

    fn reference(&mut self, name: Option<String>, from: Vec<Id>) -> Res<ForeignKey> {
        let table = self.table_name()?;
        let to = if self.is_op("(") { self.names()? } else { Vec::new() };
        let mut delete = None;
        loop {
            let deletes = self.eat("ON DELETE");
            if deletes || self.eat("ON UPDATE") {
                let known = ["CASCADE", "RESTRICT", "SET NULL", "SET DEFAULT", "NO ACTION"];
                let Some(action) = known.into_iter().find(|a| self.eat(a)) else {
                    return self.unexpected("`CASCADE` or `SET NULL`");
                };
                if deletes {
                    delete = Some(action);
                }
            } else if self.eat("DEFERRABLE") || self.eat("NOT DEFERRABLE") {
                if !self.eat("INITIALLY DEFERRED") {
                    self.eat("INITIALLY IMMEDIATE");
                }
            } else {
                return Ok(ForeignKey { name, from, table, to, delete });
            }
        }
    }

    fn alter(&mut self) -> Res<Statement> {
        if self.postgres() {
            return self.postgres_alter();
        }
        let table = self.table_name()?;
        if self.eat("ADD") {
            self.eat("COLUMN");
            let (mut checks, mut references) = (Vec::new(), Vec::new());
            let c = self.column(&mut checks, &mut references)?;
            return Ok(Statement::AddColumn(table, c, checks, references));
        }
        if self.eat("DROP") {
            self.eat("COLUMN");
            return Ok(Statement::DropColumn(table, self.name("a column")?));
        }
        self.word("RENAME")?;
        if self.eat("TO") {
            return Ok(Statement::RenameTable(table, self.name("a name")?));
        }
        self.eat("COLUMN");
        let old = self.name("a column")?;
        self.word("TO")?;
        Ok(Statement::RenameColumn(table, old, self.name("a name")?))
    }

    fn drop(&mut self) -> Res<Statement> {
        if self.eat("TRIGGER") {
            return Ok(self.other());
        }
        if self.eat("INDEX") {
            self.eat("IF EXISTS");
            self.name("an index")?;
            return Ok(Statement::DropIndex);
        }
        if !self.eat("TABLE") && !self.eat("VIEW") {
            return self.unexpected("`TABLE`, `VIEW` or `INDEX`");
        }
        let maybe = self.eat("IF EXISTS");
        Ok(Statement::DropTable(self.table_name()?, maybe))
    }
}
