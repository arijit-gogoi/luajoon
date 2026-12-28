//! What only Postgres's SQL has.

use super::*;

pub const OPS: &[&str] = &[
    "->>", "#>>", "!~*", "->", "#>", "||", "<=", ">=", "<>", "!=", "::", "@>", "<@", "@@", "&&", "~*", "!~", "<<",
    ">>", "+", "-", "*", "/", "%", "^", "=", "<", ">", "&", "|", "#", "~", "(", ")", "[", "]", ",", ".", ";", ":",
];

/// Words that can't be names, besides those that can't be in SQLite either.
pub const RESERVED: &[&str] = &[
    "ANALYSE",
    "ANALYZE",
    "ANY",
    "ARRAY",
    "ASC",
    "ASYMMETRIC",
    "BOTH",
    "CAST",
    "COLUMN",
    "CURRENT_DATE",
    "CURRENT_ROLE",
    "CURRENT_TIME",
    "CURRENT_TIMESTAMP",
    "CURRENT_USER",
    "DEFERRABLE",
    "DESC",
    "FALSE",
    "FETCH",
    "FOR",
    "GRANT",
    "ILIKE",
    "INITIALLY",
    "LATERAL",
    "LEADING",
    "LOCALTIME",
    "LOCALTIMESTAMP",
    "ONLY",
    "PLACING",
    "SESSION_USER",
    "SIMILAR",
    "SOME",
    "SYMMETRIC",
    "TRAILING",
    "TRUE",
    "USER",
    "VARIADIC",
];

/// What a function, a trigger and other things that aren't tables are called.
const OTHERS: &[&str] = &[
    "AGGREGATE",
    "COLLATION",
    "CONSTRAINT TRIGGER",
    "EVENT TRIGGER",
    "EXTENSION",
    "FUNCTION",
    "OPERATOR",
    "POLICY",
    "PROCEDURE",
    "PUBLICATION",
    "ROLE",
    "ROUTINE",
    "SEQUENCE",
    "STATISTICS",
    "SUBSCRIPTION",
    "TEXT SEARCH",
    "TRIGGER",
    "USER",
];

/// How long a comment is. They can be inside each other.
pub fn comment(text: &str) -> Option<usize> {
    let (mut depth, mut i) = (0, 0);
    let b = text.as_bytes();
    while i + 1 < b.len() {
        match &b[i..i + 2] {
            b"/*" => depth += 1,
            b"*/" => depth -= 1,
            _ => {
                i += 1;
                continue;
            }
        }
        i += 2;
        if depth == 0 {
            return Some(i);
        }
    }
    None
}

/// The end of a text such as `E'it\'s'`.
pub fn escaped(sql: &str, open: usize) -> Res<usize> {
    let b = sql.as_bytes();
    let mut i = open + 1;
    while i < b.len() {
        match b[i] {
            b'\\' => i += 2,
            b'\'' if b.get(i + 1) == Some(&b'\'') => i += 2,
            b'\'' => return Ok(i + 1),
            _ => i += 1,
        }
    }
    problem(At { start: open, end: open + 1 }, "this quote is never closed")
}

/// A text such as `$$it's$$` or `$body$...$body$`, and its end.
pub fn dollars(sql: &str, start: usize) -> Res<(String, usize)> {
    let name = |c: char| c.is_alphanumeric() || c == '_';
    let rest = &sql[start + 1..];
    let tag = &rest[..rest.find(|c| !name(c)).unwrap_or(rest.len())];
    let at = At { start, end: start + 1 };
    let Some(body) = rest[tag.len()..].strip_prefix('$') else {
        return problem(at, "write each value as `?`");
    };
    let fence = format!("${tag}$");
    match body.find(&fence) {
        Some(n) => Ok((body[..n].to_string(), start + n + 2 * fence.len())),
        None => problem(At { start, end: start + fence.len() }, "this text is never closed"),
    }
}

pub fn operator(tok: &Tok) -> Option<(&'static str, u8)> {
    let op = match tok {
        Tok::Op(o) => *o,
        Tok::Word(w) => ["OR", "AND", "LIKE", "ILIKE"].into_iter().find(|k| k.eq_ignore_ascii_case(w))?,
        _ => return None,
    };
    let strength = match op {
        "OR" => 1,
        "AND" => 2,
        "=" | "<>" | "!=" | "<" | "<=" | ">" | ">=" => 4,
        "LIKE" | "ILIKE" => 5,
        "+" | "-" => 7,
        "*" | "/" | "%" => 8,
        "^" => 9,
        "(" | ")" | "[" | "]" | "," | "." | ";" | "::" | ":" => return None,
        _ => 6,
    };
    Some((op, strength))
}

/// The kind that a type's name stands for, and whether its columns number themselves.
fn known(name: &str) -> Option<(Kind, bool)> {
    Some(match name {
        "smallint" | "integer" | "int" | "bigint" | "int2" | "int4" | "int8" => (Kind::Int, false),
        "real" | "float4" | "float8" | "float" | "double precision" | "numeric" | "decimal" | "dec" => {
            (Kind::Num, false)
        }
        "smallserial" | "serial" | "bigserial" | "serial2" | "serial4" | "serial8" => (Kind::Int, true),
        "text" | "varchar" | "character varying" | "char" | "character" | "bpchar" | "citext" | "name" => {
            (Kind::Str, false)
        }
        "boolean" | "bool" => (Kind::Bool, false),
        "date" => (Kind::Date, false),
        "timestamp" | "timestamptz" => (Kind::Time, false),
        "uuid" => (Kind::Uuid, false),
        "json" | "jsonb" => (Kind::Json, false),
        "bytea" => (Kind::Bytes, false),
        "interval" => (Kind::Interval, false),
        "time" | "timetz" | "inet" | "cidr" | "macaddr" | "xml" | "tsvector" | "tsquery" | "point" | "bit"
        | "money" | "int4range" | "int8range" | "numrange" | "daterange" | "tsrange" | "tstzrange" | "ltree"
        | "hstore" | "vector" | "geometry" | "geography" => (Kind::Other, false),
        _ => return None,
    })
}

impl Parser<'_> {
    /// Skip what is in parentheses.
    pub(super) fn skip_parens(&mut self) -> Res<()> {
        self.op("(")?;
        let mut depth = 1;
        while depth > 0 {
            match self.tok() {
                Tok::Op("(") => depth += 1,
                Tok::Op(")") => depth -= 1,
                Tok::End => return self.unexpected("`)`"),
                _ => {}
            }
            self.bump();
        }
        Ok(())
    }

    /// `FOR UPDATE SKIP LOCKED` and the like.
    pub(super) fn locks(&mut self) -> Res<()> {
        while self.eat("FOR") {
            let how = ["NO KEY UPDATE", "KEY SHARE", "UPDATE", "SHARE"];
            if !how.iter().any(|w| self.eat(w)) {
                return self.unexpected("`UPDATE` or `SHARE`");
            }
            if self.eat("OF") {
                self.list(|p| p.name("a table"))?;
            }
            if !self.eat("SKIP LOCKED") {
                self.eat("NOWAIT");
            }
        }
        Ok(())
    }

    // Values ----------------------------------------------------------------------------

    /// A value that is written in a way of Postgres's own.
    pub(super) fn postgres_value(&mut self) -> Res<Option<ExprKind>> {
        let start = self.at();
        if self.eat("CURRENT_TIMESTAMP") {
            return Ok(Some(self.now(start)));
        }
        if self.eat("CURRENT_DATE") {
            let now = Expr { at: start, kind: self.now(start) };
            let of = Type { kind: Kind::Date, list: false, named: None, counts: false, loose: false, small: false };
            return Ok(Some(ExprKind::Cast(Box::new(now), of)));
        }
        if self.is("CURRENT_TIME") {
            return unknown(start, "`CURRENT_TIME`");
        }
        let next = self.toks.get(self.pos + 1).map(|t| &t.tok);
        if self.is("ARRAY") && next == Some(&Tok::Op("[")) {
            self.bump();
            self.bump();
            let all = if self.is_op("]") { Vec::new() } else { self.list(Self::expr)? };
            self.op("]")?;
            return Ok(Some(ExprKind::List(all)));
        }
        if self.is("EXTRACT") && next == Some(&Tok::Op("(")) {
            self.bump();
            self.bump();
            if !matches!(self.tok(), Tok::Word(_) | Tok::Str(Some(_))) {
                return self.unexpected("what to extract, such as `year`");
            }
            self.bump();
            self.word("FROM")?;
            let from = self.expr()?;
            self.op(")")?;
            let name = self.id("extract", start);
            return Ok(Some(ExprKind::Call(Call { name, args: vec![from], star: false, filter: None, over: None })));
        }
        // `interval '1 day'`
        if let (Tok::Word(w), Some(Tok::Str(_))) = (self.tok(), next) {
            if known(w).is_some() {
                let of = self.postgres_type()?;
                let text = self.primary()?;
                return Ok(Some(ExprKind::Cast(Box::new(text), of)));
            }
        }
        Ok(None)
    }

    fn now(&self, at: At) -> ExprKind {
        ExprKind::Call(Call { name: self.id("now", at), args: Vec::new(), star: false, filter: None, over: None })
    }

    /// What can follow a value: `::text`, `[1]` and `AT TIME ZONE`.
    pub(super) fn after(&mut self, mut e: Expr, start: At) -> Res<Expr> {
        loop {
            let kind = if self.eat_op("::") {
                let of = self.postgres_type()?;
                ExprKind::Cast(Box::new(e), of)
            } else if self.eat_op("[") {
                let index = self.expr()?;
                self.op("]")?;
                ExprKind::Item(Box::new(e), Box::new(index))
            } else if self.eat("AT TIME ZONE") {
                let zone = self.deeper(Self::unary)?;
                let name = self.id("timezone", start);
                ExprKind::Call(Call { name, args: vec![zone, e], star: false, filter: None, over: None })
            } else {
                return Ok(e);
            };
            e = Expr { at: start.to(self.prev()), kind };
        }
    }

    /// `= ANY (...)`, after the operator.
    pub(super) fn any(&mut self, op: &'static str, left: Expr, start: At) -> Res<Expr> {
        // Unlike the others, it is also true for null, if the list is empty.
        let op = if self.is("ALL") { "ALL" } else { op };
        self.bump();
        self.op("(")?;
        let kind = if self.is("SELECT") || self.is("WITH") || self.is("VALUES") {
            ExprKind::InSelect(Box::new(left), Box::new(self.query()?))
        } else {
            ExprKind::Any(op, Box::new(left), Box::new(self.expr()?))
        };
        self.op(")")?;
        Ok(Expr { at: start.to(self.prev()), kind })
    }

    pub(super) fn postgres_type(&mut self) -> Res<Type> {
        let start = self.at();
        let (first, quoted) = match self.tok() {
            Tok::Word(w) => (w.clone(), false),
            Tok::Quoted(w) => (w.clone(), true),
            _ => return self.unexpected("a type"),
        };
        self.bump();
        let mut name = first;
        for (word, more) in [("double", "PRECISION"), ("character", "VARYING"), ("char", "VARYING"), ("bit", "VARYING")]
        {
            if name == word && self.eat(more) && word != "bit" {
                name = if word == "double" { "double precision".into() } else { "varchar".into() };
            }
        }
        if self.is_op("(") {
            self.skip_parens()?;
        }
        if name == "time" || name == "timestamp" {
            if self.eat("WITH TIME ZONE") {
                name += "tz";
            } else {
                self.eat("WITHOUT TIME ZONE");
            }
        }
        let found = if quoted { None } else { known(&name) };
        let loose = matches!(&*name, "citext" | "char" | "character" | "bpchar");
        let small = found.is_some_and(|(kind, _)| kind == Kind::Int)
            && !matches!(&*name, "bigint" | "int8" | "bigserial" | "serial8");
        let named = found.is_none().then(|| self.id(name, start));
        let (kind, counts) = found.unwrap_or((Kind::Enum, false));
        let mut of = Type { kind, list: false, named, counts, loose, small };
        while self.is_op("[") || self.is("ARRAY") {
            if !self.eat("ARRAY") || self.is_op("[") {
                self.op("[")?;
                if !self.is_op("]") {
                    self.bump();
                }
                self.op("]")?;
            }
            // Of these, programs can't have lists.
            let simple = matches!(of.kind, Kind::Num | Kind::Int | Kind::Str | Kind::Bool | Kind::Uuid | Kind::Enum);
            if !simple || of.list {
                of.kind = Kind::Other;
            }
            of.list = simple && !of.list;
        }
        Ok(of)
    }

    // Tables ----------------------------------------------------------------------------

    /// `GENERATED ... AS IDENTITY`
    pub(super) fn identity(&mut self, c: &mut ColumnDef) -> Res<bool> {
        let always = self.eat("GENERATED ALWAYS AS IDENTITY");
        if !always && !self.eat("GENERATED BY DEFAULT AS IDENTITY") {
            return Ok(false);
        }
        (c.identity, c.default, c.not_null, c.generated) = (true, true, true, always);
        if self.is_op("(") {
            self.skip_parens()?;
        }
        Ok(true)
    }

    /// What follows the columns of a new table.
    pub(super) fn table_options(&mut self) -> Res<()> {
        if self.is("INHERITS") {
            return unknown(self.at(), "`INHERITS`");
        }
        if self.eat("PARTITION BY") {
            self.name("a way such as `RANGE`")?;
            self.skip_parens()?;
        }
        if self.eat("WITH") {
            self.skip_parens()?;
        }
        Ok(())
    }

    /// `CASCADE` or `RESTRICT`
    fn reach(&mut self) {
        if !self.eat("CASCADE") {
            self.eat("RESTRICT");
        }
    }

    /// Statements that SQLite doesn't have, or not in this way.
    pub(super) fn postgres_statement(&mut self) -> Res<Option<Statement>> {
        let start = self.pos;
        for w in ["BEGIN", "START", "COMMIT", "ROLLBACK", "SAVEPOINT", "RELEASE"] {
            if self.is(w) {
                let note = "a migration already runs in one; in a program, use `transaction`";
                let msg = "transactions can't be written by hand".to_string();
                return Err(Problem { at: self.at(), msg, note: Some(note.into()), unknown: false });
            }
        }
        if self.is("DO") && matches!(self.toks.get(self.pos + 1).map(|t| &t.tok), Some(Tok::Str(_))) {
            return unknown(self.at(), "`DO`");
        }
        let simple = ["COMMENT", "GRANT", "REVOKE", "SET", "RESET", "ANALYZE", "VACUUM", "REINDEX", "REFRESH", "LOCK"];
        let mut other = simple.iter().any(|w| self.is(w));
        let create = self.eat("CREATE");
        let replace = create && self.eat("OR REPLACE");
        if create {
            other = OTHERS.iter().any(|w| self.eat(w));
        } else if self.eat("ALTER") {
            other = OTHERS.iter().any(|w| self.eat(w)) || self.eat("INDEX") || self.eat("DEFAULT PRIVILEGES");
        } else if self.eat("DROP") {
            other = OTHERS.iter().any(|w| self.eat(w));
        }
        if other {
            while !matches!(self.tok(), Tok::End | Tok::Op(";")) {
                self.bump();
            }
            return Ok(Some(Statement::Other));
        }
        if create {
            if self.eat("UNLOGGED") && !self.is("TABLE") {
                return self.unexpected("`TABLE`");
            }
            if self.is("INDEX") || self.is("UNIQUE") {
                return self.postgres_index().map(Some);
            }
            if self.eat("TYPE") {
                return self.create_enum().map(Some);
            }
            if self.eat("MATERIALIZED VIEW") || self.eat("VIEW") {
                self.eat("IF NOT EXISTS");
                let name = self.table_name()?;
                let cols = if self.is_op("(") { self.names()? } else { Vec::new() };
                self.word("AS")?;
                let query = Box::new(self.query()?);
                if !self.eat("WITH NO DATA") {
                    self.eat("WITH DATA");
                }
                return Ok(Some(Statement::CreateView(name, cols, query, replace)));
            }
            return self.create().map(Some);
        }
        let word = self.toks[start].tok.clone();
        if self.pos == start {
            return Ok(None);
        }
        if matches!(&word, Tok::Word(w) if w == "alter") {
            if self.eat("TYPE") {
                return self.alter_enum().map(Some);
            }
            if self.eat("TABLE") || self.eat("VIEW") || self.eat("MATERIALIZED VIEW") {
                return self.alter().map(Some);
            }
            return self.unexpected("`TABLE`");
        }
        // Dropping.
        if self.eat("INDEX") {
            self.eat("CONCURRENTLY");
            self.eat("IF EXISTS");
            self.list(|p| p.name("an index"))?;
            self.reach();
            return Ok(Some(Statement::DropIndex));
        }
        let of_enum = self.eat("TYPE");
        if !of_enum && !self.eat("TABLE") && !self.eat("VIEW") && !self.eat("MATERIALIZED VIEW") {
            return self.unexpected("`TABLE`, `VIEW`, `TYPE` or `INDEX`");
        }
        let maybe = self.eat("IF EXISTS");
        let names = self.list(Self::table_name)?;
        self.reach();
        let one = |n| if of_enum { Statement::DropEnum(n, maybe) } else { Statement::DropTable(n, maybe) };
        Ok(Some(Statement::All(names.into_iter().map(one).collect())))
    }

    fn postgres_index(&mut self) -> Res<Statement> {
        self.eat("UNIQUE");
        self.word("INDEX")?;
        self.eat("CONCURRENTLY");
        self.eat("IF NOT EXISTS");
        if !self.is("ON") {
            self.name("a name for the index")?;
        }
        self.word("ON")?;
        self.eat("ONLY");
        let table = self.table_name()?;
        if self.eat("USING") {
            self.name("a way such as `gin`")?;
        }
        self.op("(")?;
        let mut all = self.list(|p| {
            let e = p.expr()?;
            // How to compare, such as `text_pattern_ops`.
            if p.free_name() && !p.is("NULLS") {
                p.name("a class")?;
                if p.is_op("(") {
                    p.skip_parens()?;
                }
            }
            if !p.eat("ASC") {
                p.eat("DESC");
            }
            if !p.eat("NULLS FIRST") {
                p.eat("NULLS LAST");
            }
            Ok(e)
        })?;
        self.op(")")?;
        if self.eat("INCLUDE") {
            let more = self.names()?;
            all.extend(more.into_iter().map(|c| Expr { at: c.at, kind: ExprKind::Col(None, c) }));
        }
        if !self.eat("NULLS NOT DISTINCT") {
            self.eat("NULLS DISTINCT");
        }
        if self.eat("WITH") {
            self.skip_parens()?;
        }
        all.extend(self.optional("WHERE")?);
        Ok(Statement::CreateIndex(table, all))
    }

    fn text(&mut self) -> Res<String> {
        match self.tok() {
            Tok::Str(Some(t)) => {
                self.bump();
                Ok(t.clone())
            }
            _ => self.unexpected("a text"),
        }
    }

    fn create_enum(&mut self) -> Res<Statement> {
        let name = self.table_name()?;
        self.word("AS")?;
        if !self.eat("ENUM") {
            return unknown(name.at, "types other than `ENUM`");
        }
        self.op("(")?;
        let texts = self.list(Self::text)?;
        self.op(")")?;
        Ok(Statement::CreateEnum(name, texts))
    }

    fn alter_enum(&mut self) -> Res<Statement> {
        let name = self.table_name()?;
        if self.eat("ADD VALUE") {
            self.eat("IF NOT EXISTS");
            let new = self.text()?;
            if self.eat("BEFORE") || self.eat("AFTER") {
                self.text()?;
            }
            return Ok(Statement::ChangeEnum(name, new, None));
        }
        if self.eat("RENAME VALUE") {
            let old = self.text()?;
            self.word("TO")?;
            return Ok(Statement::ChangeEnum(name, self.text()?, Some(old)));
        }
        if self.eat("RENAME TO") {
            return Ok(Statement::RenameEnum(name, self.name("a name")?));
        }
        unknown(self.at(), "this change to a type")
    }

    /// `ALTER TABLE`, from the table's name.
    pub(super) fn postgres_alter(&mut self) -> Res<Statement> {
        let maybe = self.eat("IF EXISTS");
        self.eat("ONLY");
        let table = self.table_name()?;
        let whole = if self.eat("RENAME TO") {
            Statement::RenameTable(table.clone(), self.name("a name")?)
        } else if self.eat("RENAME CONSTRAINT") {
            let old = self.name("a constraint")?.s;
            self.word("TO")?;
            Statement::RenameConstraint(table.clone(), old, self.name("a name")?.s)
        } else if self.eat("RENAME") {
            self.eat("COLUMN");
            let old = self.name("a column")?;
            self.word("TO")?;
            Statement::RenameColumn(table.clone(), old, self.name("a name")?)
        } else {
            Statement::All(self.list(|p| p.change(&table))?)
        };
        Ok(if maybe { Statement::Maybe(table, None, Box::new(whole)) } else { whole })
    }

    /// One change to a table.
    fn change(&mut self, table: &Id) -> Res<Statement> {
        let table = table.clone();
        if self.eat("ADD") {
            let mut t = TableDef {
                name: table.clone(),
                maybe: false,
                columns: Vec::new(),
                keys: Vec::new(),
                mentioned: Vec::new(),
                checks: Vec::new(),
                references: Vec::new(),
                rowid: false,
            };
            if !self.is("COLUMN") && self.table_constraint(&mut t)? {
                self.eat("NOT VALID");
                return Ok(Statement::AddConstraint(table, t.checks, t.mentioned, t.references, t.keys));
            }
            self.eat("COLUMN");
            let maybe = self.eat("IF NOT EXISTS");
            let c = self.column(&mut t.checks, &mut t.references)?;
            let name = c.name.clone();
            let add = Statement::AddColumn(table.clone(), c, t.checks, t.references);
            return Ok(if maybe { Statement::Maybe(table, Some(name), Box::new(add)) } else { add });
        }
        if self.eat("DROP CONSTRAINT") {
            self.eat("IF EXISTS");
            let name = self.name("a constraint")?.s;
            self.reach();
            return Ok(Statement::DropConstraint(table, name));
        }
        if self.eat("DROP") {
            self.eat("COLUMN");
            let maybe = self.eat("IF EXISTS");
            let name = self.name("a column")?;
            self.reach();
            let drop = Statement::DropColumn(table.clone(), name.clone());
            return Ok(if maybe { Statement::Maybe(table, Some(name), Box::new(drop)) } else { drop });
        }
        if self.eat("ALTER") {
            self.eat("COLUMN");
            let name = self.name("a column")?;
            if self.eat("SET NOT NULL") {
                return Ok(Statement::Nullable(table, name, false));
            }
            if self.eat("DROP NOT NULL") {
                return Ok(Statement::Nullable(table, name, true));
            }
            if self.eat("DROP DEFAULT") {
                return Ok(Statement::Default(table, name, None));
            }
            if self.eat("SET DEFAULT") {
                let start = self.deeper(|p| p.binary(5))?;
                return Ok(Statement::Default(table, name, Some(start)));
            }
            if self.eat("SET DATA TYPE") || self.eat("TYPE") {
                let of = self.postgres_type()?;
                if self.eat("COLLATE") {
                    self.name("a collation")?;
                }
                let using = self.optional("USING")?;
                return Ok(Statement::Retype(table, name, of, using));
            }
            if self.eat("SET STATISTICS") || self.eat("SET STORAGE") || self.eat("SET COMPRESSION") {
                self.bump();
                return Ok(Statement::Other);
            }
            return unknown(self.at(), "this change to a column");
        }
        for w in ["OWNER TO", "VALIDATE CONSTRAINT", "CLUSTER ON", "ENABLE TRIGGER", "DISABLE TRIGGER"] {
            if self.eat(w) {
                self.bump();
                return Ok(Statement::Other);
            }
        }
        for w in ["ENABLE", "DISABLE", "FORCE", "NO FORCE"] {
            if self.eat(&format!("{w} ROW LEVEL SECURITY")) {
                return Ok(Statement::Other);
            }
        }
        if self.eat("SET") && self.is_op("(") {
            self.skip_parens()?;
            return Ok(Statement::Other);
        }
        unknown(self.at(), "this change to a table")
    }
}
