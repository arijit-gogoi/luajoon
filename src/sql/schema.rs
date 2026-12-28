//! What a schema file creates, statement by statement, or a directory of migrations.

use std::collections::BTreeSet;

use super::check::{conditions, Checker, Use};
use super::migrations::{checksum, Migration, Way};
use super::parse::{lex, Check, ColumnDef, Expr, ExprKind, ForeignKey, Id, Parser, Statement, TableDef, Tok, Token};
use super::{problem, At, Dialect, Kind, Problem, Res, Value};

/// Before a statement, this says to run it without reading it.
const UNCHECKED: &str = "-- unchecked";

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub value: Value,
    pub key: bool,
    /// Whether the database has a value of its own for it.
    pub default: bool,
    pub generated: bool,
    /// Whether Postgres numbers it, `GENERATED ... AS IDENTITY`.
    pub numbered: bool,
    /// Whether its texts are compared as they are, so not with `COLLATE`.
    pub exact: bool,
}

impl Column {
    /// Whether an `INSERT` can leave it out.
    pub fn optional(&self) -> bool {
        self.value.null || self.default
    }
}

/// A `CHECK`, which can be dropped by its name.
#[derive(Clone, Debug, PartialEq)]
struct Condition {
    name: String,
    /// The columns that it gives a few texts.
    limits: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub rowid: bool,
    pub view: bool,
    /// Which of `Schema::files` creates it, and where its name is there.
    pub file: usize,
    pub at: At,
    /// What a view gets its rows from.
    pub reads: BTreeSet<Use>,
    /// Its foreign keys.
    pub links: Vec<Link>,
    checks: Vec<Condition>,
}

/// A foreign key, once all tables are known.
#[derive(Clone, Debug, PartialEq)]
pub struct Link {
    pub from: Vec<String>,
    pub table: String,
    pub to: Vec<String>,
    /// What happens when the row that it refers to is deleted, such as `CASCADE`.
    pub delete: Option<&'static str>,
}

impl Table {
    pub fn column(&self, name: &Id) -> Option<&Column> {
        self.columns.iter().find(|c| name.is(&c.name))
    }
}

/// One migration, as it runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Step {
    pub version: i64,
    pub description: String,
    pub checksum: String,
    /// Whether it runs outside of a transaction.
    pub alone: bool,
    /// The whole file, which is what Postgres gets.
    pub sql: String,
    /// The same by statement, written like `Schema::statements`.
    pub statements: Vec<String>,
    /// What someone should know before it runs, such as what it throws away.
    pub risks: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schema {
    pub dialect: Dialect,
    pub tables: Vec<Table>,
    /// The texts that a `CHECK` allows in a column, or that a type of Postgres's has.
    pub choices: Vec<Vec<String>>,
    /// Those types, with the position in `choices`.
    pub enums: Vec<(String, u32)>,
    /// The statements, one space between tokens and without comments. This is
    /// what runs, and what tells whether a statement has changed since.
    pub statements: Vec<String>,
    /// The migrations, if it comes from a directory.
    pub steps: Vec<Step>,
    /// The files that it was read from.
    pub files: Vec<String>,
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&Table> {
        let exact = self.dialect == Dialect::Postgres;
        self.tables.iter().find(|t| if exact { t.name == name } else { t.name.eq_ignore_ascii_case(name) })
    }

    /// The table that `name` stands for, or an error.
    pub fn find(&self, name: &Id) -> Res<&Table> {
        match self.table(&name.s) {
            Some(t) => Ok(t),
            None => problem(name.at, format!("there is no table `{}`", name.s)),
        }
    }

    /// The texts of a type, as a position in `choices`.
    pub fn find_enum(&self, name: &Id) -> Res<u32> {
        match self.enums.iter().find(|(n, _)| name.is(n)) {
            Some((_, at)) => Ok(*at),
            None => problem(name.at, format!("there is no type `{}`", name.s)),
        }
    }

    fn position(&self, name: &Id) -> Res<usize> {
        self.find(name)?;
        Ok(self.tables.iter().position(|t| name.is(&t.name)).unwrap_or(0))
    }

    /// Whether nothing was read, because the file has errors.
    pub fn is_empty(&self) -> bool {
        self.statements.is_empty() && self.steps.is_empty()
    }
}

pub fn find_column<'t>(t: &'t Table, name: &Id) -> Res<&'t Column> {
    match t.column(name) {
        Some(c) => Ok(c),
        None => problem(name.at, format!("table `{}` has no column `{}`", t.name, name.s)),
    }
}

/// A foreign key.
#[derive(Clone)]
struct Reference {
    file: usize,
    /// The table that has it.
    owner: String,
    /// What Postgres calls it, to drop it by.
    name: String,
    key: ForeignKey,
}

/// One statement of a file.
struct Part<'a> {
    toks: &'a [Token],
    /// Whether the line before it says not to read it.
    unchecked: bool,
}

impl Part<'_> {
    fn at(&self) -> At {
        self.toks[0].at.to(self.toks[self.toks.len() - 1].at)
    }

    fn starts(&self, word: &str) -> bool {
        matches!(&self.toks[0].tok, Tok::Word(w) if w.eq_ignore_ascii_case(word))
    }

    /// The statement with one space between tokens.
    fn joined(&self, sql: &str) -> String {
        self.toks.iter().map(|t| &sql[t.at.start..t.at.end]).collect::<Vec<_>>().join(" ")
    }
}

/// The statements of a file. A trigger in SQLite has more of them inside.
fn split<'a>(sql: &str, toks: &'a [Token], dialect: Dialect) -> Vec<Part<'a>> {
    let is =
        |t: Option<&Token>, word: &str| matches!(t.map(|t| &t.tok), Some(Tok::Word(w)) if w.eq_ignore_ascii_case(word));
    let mut out = Vec::new();
    let (mut start, mut before) = (0, 0);
    for (i, t) in toks.iter().enumerate() {
        if !matches!(t.tok, Tok::Op(";") | Tok::End) {
            continue;
        }
        let body = &toks[start..i];
        let trigger = dialect == Dialect::Sqlite
            && is(body.first(), "CREATE")
            && body.iter().take(3).any(|t| is(Some(t), "TRIGGER"));
        let inside =
            trigger && !(is(body.last(), "END") && body.iter().rev().nth(1).is_some_and(|t| t.tok == Tok::Op(";")));
        if inside && t.tok != Tok::End {
            continue;
        }
        if let Some(first) = body.first() {
            let unchecked = sql[before..first.at.start].lines().any(|l| l.trim() == UNCHECKED);
            out.push(Part { toks: body, unchecked });
        }
        (start, before) = (i + 1, t.at.end);
    }
    out
}

/// Whether a statement is only about how a migration runs, such as `BEGIN`. It is an error where
/// that does nothing or gets in the way.
fn frames(part: &Part, m: &Migration, dialect: Dialect) -> Res<bool> {
    let wrong = |msg: &str, note: &str| {
        Err(Problem { at: part.at(), msg: msg.into(), note: Some(note.into()), unknown: false })
    };
    let keys = |t: &Token| matches!(&t.tok, Tok::Word(w) if w.eq_ignore_ascii_case("foreign_keys"));
    if ["BEGIN", "COMMIT", "ROLLBACK"].iter().any(|w| part.starts(w)) {
        let note = "leave this out, or make the first line `-- no-transaction`";
        return if m.alone() { Ok(true) } else { wrong("a migration is a transaction already", note) };
    }
    if dialect == Dialect::Sqlite && part.starts("PRAGMA") && part.toks.iter().any(keys) {
        let note = "make the first line `-- no-transaction`, and put `BEGIN` and `COMMIT` around what belongs together";
        return if m.alone() {
            Ok(true)
        } else {
            wrong("SQLite ignores this in a transaction, which a migration is", note)
        };
    }
    Ok(false)
}

fn parse(part: &Part, dialect: Dialect) -> Res<Statement> {
    let end = part.toks[part.toks.len() - 1].at;
    let mut one = part.toks.to_vec();
    one.push(Token { tok: Tok::End, at: At { start: end.end, end: end.end } });
    let mut p = Parser::new(&one, dialect);
    let statement = p.whole().map_err(|mut p| {
        if p.unknown {
            p.note.get_or_insert(format!("the line `{UNCHECKED}` before a statement runs it without checking it"));
        }
        p
    })?;
    if p.params > 0 {
        let at = part.toks.iter().find(|t| t.tok == Tok::Param).map_or(end, |t| t.at);
        return problem(at, "a schema has no values to put in place of `?`");
    }
    Ok(statement)
}

/// Read a file that has all the tables.
pub fn read_schema(sql: &str, dialect: Dialect) -> Res<Schema> {
    let toks = lex(sql, dialect)?;
    let mut b = Builder::new(dialect, false);
    for part in split(sql, &toks, dialect) {
        if !part.unchecked {
            b.apply(parse(&part, dialect)?, part.at())?;
        }
        b.s.statements.push(part.joined(sql));
    }
    if b.s.statements.is_empty() {
        return problem(At::default(), "this file has no statements, so there are no tables");
    }
    b.finish().map_err(|(_, p)| p)
}

/// Read migrations, which are in order. A problem comes with the position of its file. What
/// was read before one is there too.
pub fn read_migrations(all: &[Migration], dialect: Dialect) -> (Schema, Option<(usize, Problem)>) {
    let mut b = Builder::new(dialect, true);
    b.s.files = all.iter().map(|m| m.path.clone()).collect();
    for (i, m) in all.iter().enumerate() {
        b.file = i;
        let read = if m.way == Way::Down {
            // This undoes the file before it, but what follows builds on that.
            let after = b.clone();
            let read = b.migration(m).map(|_| ());
            b = after;
            read
        } else {
            b.migration(m).map(|step| b.s.steps.push(step))
        };
        if let Err(p) = read {
            return (b.s, Some((i, p)));
        }
    }
    let s = b.s.clone();
    match b.finish() {
        Ok(s) => (s, None),
        Err(p) => (s, Some(p)),
    }
}

#[derive(Clone)]
struct Builder {
    s: Schema,
    /// Whether this reads migrations. They may have run already, so they can't be improved.
    steps: bool,
    file: usize,
    /// Foreign keys. SQLite looks for what they need only when rows change.
    references: Vec<Reference>,
    /// Names of tables that were dropped at some time.
    gone: Vec<String>,
    // About the current migration:
    risks: Vec<String>,
    /// Tables that it created.
    fresh: Vec<String>,
    dropped: Vec<Table>,
    /// Whether foreign keys count while it runs.
    attached: bool,
}

impl Builder {
    fn new(dialect: Dialect, steps: bool) -> Builder {
        Builder {
            s: Schema { dialect, ..Schema::default() },
            steps,
            file: 0,
            references: Vec::new(),
            gone: Vec::new(),
            risks: Vec::new(),
            fresh: Vec::new(),
            dropped: Vec::new(),
            attached: true,
        }
    }

    fn postgres(&self) -> bool {
        self.s.dialect == Dialect::Postgres
    }

    fn finish(mut self) -> Result<Schema, (usize, Problem)> {
        for Reference { file, owner, key, .. } in &self.references {
            let (table, cols) = (&key.table, &key.to);
            // One that was dropped or renamed since is SQLite's to complain about.
            let found = self.s.find(table).and_then(|t| cols.iter().try_for_each(|c| find_column(t, c).map(|_| ())));
            found.map_err(|mut p| {
                if self.s.table(&table.s).is_none() && self.gone.iter().any(|t| table.is(t)) {
                    p.note = Some("a later statement drops it, so what refers to it has to go or change too".into());
                }
                (*file, p)
            })?;
            let Ok(target) = self.s.find(table) else { continue };
            let named = |all: &[Id], t: &Table| -> Vec<String> {
                all.iter().filter_map(|c| t.column(c)).map(|c| c.name.clone()).collect()
            };
            let to = match cols.is_empty() {
                true => target.columns.iter().filter(|c| c.key).map(|c| c.name.clone()).collect(),
                false => named(cols, target),
            };
            let target = target.name.clone();
            if let Some(t) = self.s.tables.iter_mut().find(|t| t.name == *owner) {
                t.links.push(Link { from: named(&key.from, t), table: target, to, delete: key.delete });
            }
        }
        Ok(self.s)
    }

    fn migration(&mut self, m: &Migration) -> Res<Step> {
        (self.risks, self.fresh, self.dropped) = Default::default();
        self.attached = !m.alone();
        let dialect = self.s.dialect;
        let toks = lex(&m.sql, dialect)?;
        let parts = split(&m.sql, &toks, dialect);
        for part in &parts {
            let own = |t: &&Token| matches!(&t.tok, Tok::Word(w) if w == "concurrently" || w == "vacuum");
            let lonely = ["create", "drop", "reindex", "vacuum"].iter().any(|w| part.starts(w));
            if let Some(t) = part.toks.iter().find(own).filter(|_| lonely && self.postgres()) {
                if !m.alone() || parts.len() > 1 {
                    let note = "make its first line `-- no-transaction`, and put only this statement in it";
                    return Err(Problem {
                        at: t.at,
                        msg: "Postgres runs this only outside of a transaction, so it needs a file of its own".into(),
                        note: Some(note.into()),
                        unknown: false,
                    });
                }
            }
            if !part.unchecked && !frames(part, m, dialect)? {
                self.apply(parse(part, dialect)?, part.at())?;
            }
        }
        for t in std::mem::take(&mut self.dropped) {
            // SQLite changes a table by making a new one in its place.
            match self.s.table(&t.name) {
                Some(new) => {
                    let gone = t.columns.iter().filter(|c| !new.columns.iter().any(|n| n.name == c.name));
                    self.risks.extend(gone.map(|c| format!("drops the column `{}.{}`", t.name, c.name)));
                }
                None if t.view => {}
                None => self.risks.push(format!("drops the table `{}`", t.name)),
            }
        }
        Ok(Step {
            version: m.version,
            description: m.description.clone(),
            checksum: checksum(&m.sql),
            alone: m.alone(),
            sql: m.sql.clone(),
            statements: parts.iter().map(|p| p.joined(&m.sql)).collect(),
            risks: std::mem::take(&mut self.risks),
        })
    }

    /// Something to know about a table that was there before this migration.
    fn risk(&mut self, table: &str, msg: String) {
        if !self.fresh.iter().any(|t| t == table) {
            self.risks.push(msg);
        }
    }

    fn free(&self, name: &Id) -> Res<()> {
        if self.s.table(&name.s).is_some() {
            return problem(name.at, format!("there is already a table `{}`", name.s));
        }
        Ok(())
    }

    fn column(&self, c: &ColumnDef) -> Res<Column> {
        // SQLite would allow null in most primary keys, but only by mistake.
        let counts = c.of.counts && (c.key || self.postgres());
        let null = !c.not_null && !c.key && !(counts && self.postgres());
        let mut value = Value { list: c.of.list, small: c.of.small, ..Value::new(c.of.kind, null) };
        if let Some(name) = &c.of.named {
            value.texts = Some(self.s.find_enum(name)?);
        }
        Ok(Column {
            name: c.name.s.clone(),
            value,
            key: c.key,
            default: c.default || counts,
            generated: c.generated,
            numbered: c.identity,
            exact: !c.collated && !c.of.loose,
        })
    }

    /// SQLite's defaults are compared only for dates and times, where its own
    /// `CURRENT_TIMESTAMP` is written in another way.
    fn default(&self, c: &Column, start: Option<&Expr>) -> Res<()> {
        match start {
            Some(e) if self.postgres() || matches!(c.value.kind, Kind::Date | Kind::Time) => {
                Checker::new(&self.s, 0).default(c, e)
            }
            _ => Ok(()),
        }
    }

    /// Check conditions of a table, name them, and give columns the texts that they allow.
    fn checks(&mut self, t: &mut Table, checks: &[Check]) -> Res<()> {
        for check in checks {
            let used = Checker::new(&self.s, 0).about(t, &check.e)?;
            let mut all = Vec::new();
            conditions(&check.e, &mut all);
            let mut limits = Vec::new();
            for (name, texts) in all.into_iter().filter_map(allowed).filter(|_| check.exact) {
                let fits = |c: &&mut Column| name.is(&c.name) && c.value.kind == Kind::Str && !c.value.list && c.exact;
                if let Some(c) = t.columns.iter_mut().find(fits) {
                    c.value.texts = Some(self.s.choices.len() as u32);
                    self.s.choices.push(texts);
                    limits.push(c.name.clone());
                }
            }
            // This is how Postgres names them.
            let made = match used.as_slice() {
                [one] => format!("{}_{one}_check", t.name),
                _ => format!("{}_check", t.name),
            };
            let name = check.name.clone().unwrap_or_else(|| {
                let numbered = (1..).map(|n| format!("{made}{n}"));
                let taken = |n: &String| t.checks.iter().any(|c| c.name == *n);
                std::iter::once(made.clone()).chain(numbered).find(|n| !taken(n)).unwrap_or_default()
            });
            t.checks.push(Condition { name, limits });
        }
        Ok(())
    }

    fn refer(&mut self, owner: &str, all: Vec<ForeignKey>) -> Res<()> {
        // SQLite doesn't care about capitals here, and `finish` looks for the table's own name.
        let owner = self.s.table(owner).map_or(owner, |t| &t.name).to_string();
        for key in all {
            if self.postgres() {
                let t = self.s.find(&key.table)?;
                key.to.iter().try_for_each(|c| find_column(t, c).map(|_| ()))?;
            }
            let name = key.name.clone().unwrap_or_else(|| {
                let columns: Vec<&str> = key.from.iter().map(|c| c.s.as_str()).collect();
                format!("{owner}_{}_fkey", columns.join("_"))
            });
            self.references.push(Reference { file: self.file, owner: owner.clone(), name, key });
        }
        Ok(())
    }

    /// Change what views read, which follow new names by themselves.
    fn views(&mut self, change: impl Fn(&mut Use)) {
        for t in self.s.tables.iter_mut().filter(|t| t.view) {
            t.reads = std::mem::take(&mut t.reads)
                .into_iter()
                .map(|mut u| {
                    change(&mut u);
                    u
                })
                .collect();
        }
    }

    /// Forget the views that need a table or a column that is gone. Postgres drops them with `CASCADE`,
    /// and otherwise refuses.
    fn unread(&mut self, table: &str, column: Option<&str>) {
        if !self.postgres() {
            return;
        }
        let needs =
            |t: &Table| t.reads.iter().any(|u| u.table == table && (column.is_none() || u.column.as_deref() == column));
        while let Some(i) = self.s.tables.iter().position(|t| t.view && needs(t)) {
            let gone = self.s.tables.remove(i);
            self.unread(&gone.name, None);
        }
    }

    fn create_table(&mut self, def: TableDef) -> Res<()> {
        if def.maybe && self.s.table(&def.name.s).is_some() {
            if self.steps {
                return Ok(());
            }
            let msg = format!("there is already a table `{}`, which this wouldn't change", def.name.s);
            return problem(def.name.at, msg);
        }
        self.free(&def.name)?;
        let mut columns = def.columns;
        for (i, c) in columns.iter().enumerate() {
            if columns[..i].iter().any(|o| o.name.is(&c.name.s)) {
                return problem(c.name.at, format!("column `{}` is declared twice", c.name.s));
            }
        }
        for key in &def.keys {
            for c in columns.iter_mut().filter(|c| key.iter().any(|k| k.is(&c.name.s))) {
                c.key = true;
                c.of.counts &= key.len() == 1 || self.postgres();
            }
        }
        if !self.postgres() {
            columns.iter_mut().for_each(|c| c.of.counts &= def.rowid);
        }
        let mut t = Table {
            file: self.file,
            at: def.name.at,
            reads: BTreeSet::new(),
            links: Vec::new(),
            name: def.name.s,
            columns: columns.iter().map(|c| self.column(c)).collect::<Res<_>>()?,
            rowid: def.rowid,
            view: false,
            checks: Vec::new(),
        };
        def.mentioned.iter().try_for_each(|c| find_column(&t, c).map(|_| ()))?;
        self.checks(&mut t, &def.checks)?;
        for (c, def) in t.columns.iter().zip(&columns) {
            self.default(c, def.start.as_ref())?;
        }
        let name = t.name.clone();
        self.fresh.push(name.clone());
        self.s.tables.push(t);
        self.refer(&name, def.references)
    }

    fn apply(&mut self, statement: Statement, whole: At) -> Res<()> {
        match statement {
            Statement::CreateTable(def) => self.create_table(def)?,
            Statement::CreateView(name, cols, select, replace) => {
                if let (true, Some(old)) = (replace, self.s.table(&name.s)) {
                    if !old.view {
                        return problem(name.at, format!("`{}` is a table, not a view", name.s));
                    }
                    let at = self.s.position(&name)?;
                    self.s.tables.remove(at);
                }
                self.free(&name)?;
                let (mut columns, reads) = Checker::new(&self.s, 0).view(&select)?;
                if !cols.is_empty() && cols.len() != columns.len() {
                    let msg = format!("the view has {} names for {} columns", cols.len(), columns.len());
                    return problem(name.at, msg);
                }
                for (c, name) in columns.iter_mut().zip(&cols) {
                    c.name = name.s.clone();
                }
                self.s.tables.push(Table {
                    file: self.file,
                    at: name.at,
                    name: name.s,
                    columns,
                    rowid: false,
                    view: true,
                    reads,
                    links: Vec::new(),
                    checks: Vec::new(),
                });
            }
            Statement::CreateIndex(table, exprs) => {
                let t = self.s.find(&table)?;
                exprs.iter().try_for_each(|e| Checker::new(&self.s, 0).in_table(t, e))?;
            }
            Statement::AddColumn(table, c, checks, refs) => {
                let at = self.s.position(&table)?;
                if self.s.tables[at].column(&c.name).is_some() {
                    return problem(c.name.at, format!("table `{}` already has a column `{}`", table.s, c.name.s));
                }
                let new = self.column(&c)?;
                if !new.value.null && !new.default && !new.generated {
                    if !self.postgres() {
                        let msg = "a new column needs a `DEFAULT` for the rows that are already there, or can't be `NOT NULL`";
                        return problem(c.name.at, msg);
                    }
                    self.risk(
                        &table.s,
                        format!("fails if `{}` has rows, since `{}` has no `DEFAULT`", table.s, new.name),
                    );
                }
                if c.key && !self.postgres() {
                    return problem(c.name.at, "a primary key can't be added later");
                }
                self.default(&new, c.start.as_ref())?;
                let mut t = self.s.tables[at].clone();
                t.columns.push(new);
                self.checks(&mut t, &checks)?;
                self.s.tables[at] = t;
                self.refer(&table.s, refs)?;
            }
            Statement::DropColumn(table, name) => {
                let at = self.s.position(&table)?;
                find_column(&self.s.tables[at], &name)?;
                self.s.tables[at].columns.retain(|c| !name.is(&c.name));
                let has = |all: &[Id]| all.iter().any(|c| c.is(&name.s));
                self.references.retain(|r| {
                    !(table.is(&r.owner) && has(&r.key.from) || r.key.table.is(&table.s) && has(&r.key.to))
                });
                self.unread(&table.s, Some(&name.s));
                self.risk(&table.s, format!("drops the column `{}.{}`", table.s, name.s));
            }
            Statement::RenameColumn(table, old, new) => {
                let at = self.s.position(&table)?;
                find_column(&self.s.tables[at], &old)?;
                let t = &mut self.s.tables[at];
                if t.column(&new).is_some() && !new.is(&old.s) {
                    return problem(new.at, format!("table `{}` already has a column `{}`", table.s, new.s));
                }
                let c = t.columns.iter_mut().find(|c| old.is(&c.name));
                c.expect("found above").name = new.s.clone();
                let limits = t.checks.iter_mut().flat_map(|c| &mut c.limits);
                limits.filter(|c| old.is(c)).for_each(|c| *c = new.s.clone());
                let rename =
                    |all: &mut Vec<Id>| all.iter_mut().filter(|c| c.is(&old.s)).for_each(|c| c.s = new.s.clone());
                for r in &mut self.references {
                    if r.key.table.is(&table.s) {
                        rename(&mut r.key.to);
                    }
                    if table.is(&r.owner) {
                        rename(&mut r.key.from);
                    }
                }
                self.views(|u| {
                    if table.is(&u.table) && u.column.as_ref().is_some_and(|c| old.is(c)) {
                        u.column = Some(new.s.clone());
                    }
                });
                self.risk(
                    &table.s,
                    format!("renames the column `{}.{}`, which a running program may use", table.s, old.s),
                );
            }
            Statement::RenameTable(old, new) => {
                self.free(&new)?;
                let at = self.s.position(&old)?;
                self.s.tables[at].name = new.s.clone();
                for r in &mut self.references {
                    if r.key.table.is(&old.s) {
                        r.key.table.s = new.s.clone();
                    }
                    if old.is(&r.owner) {
                        r.owner = new.s.clone();
                    }
                }
                self.views(|u| {
                    if old.is(&u.table) {
                        u.table = new.s.clone();
                    }
                });
                self.risk(&old.s, format!("renames the table `{}`, which a running program may use", old.s));
                self.fresh.iter_mut().filter(|t| old.is(t)).for_each(|t| *t = new.s.clone());
            }
            Statement::DropTable(name, maybe) => {
                if !maybe || self.s.table(&name.s).is_some() {
                    let at = self.s.position(&name)?;
                    let gone = self.s.tables.remove(at);
                    self.unread(&gone.name, None);
                    let postgres = self.postgres();
                    self.references.retain(|r| !name.is(&r.owner) && !(postgres && r.key.table.is(&name.s)));
                    self.gone.push(gone.name.clone());
                    if !self.fresh.contains(&gone.name) {
                        if !self.postgres()
                            && self.attached
                            && self.references.iter().any(|r| r.key.table.is(&gone.name))
                        {
                            self.risks.push(format!(
                                "drops `{}` while other rows refer to it, which are then deleted if they have `ON DELETE CASCADE`; \
                                 `PRAGMA foreign_keys = OFF` after a first line `-- no-transaction` prevents that",
                                gone.name
                            ));
                        }
                        self.dropped.push(gone);
                    }
                }
            }
            Statement::Select(s) => {
                if !self.postgres() {
                    let end = At { start: whole.end, end: whole.end };
                    return problem(end, "a `SELECT` does nothing in a schema");
                }
                Checker::new(&self.s, 0).statement(&Statement::Select(s))?;
            }
            Statement::DropIndex | Statement::Other => {}
            Statement::All(all) => all.into_iter().try_for_each(|s| self.apply(s, whole))?,
            Statement::Maybe(table, column, then) => {
                let Some(t) = self.s.table(&table.s) else {
                    return if column.is_none() { Ok(()) } else { self.s.find(&table).map(|_| ()) };
                };
                let there = column.as_ref().is_none_or(|c| t.column(c).is_some());
                // `ADD COLUMN IF NOT EXISTS` is the only one that wants it to be missing.
                if there != matches!(*then, Statement::AddColumn(..)) {
                    self.apply(*then, whole)?;
                }
            }
            Statement::Nullable(table, name, null) => {
                self.change(&table, &name, |c| c.value.null = null)?;
                if !null {
                    self.risk(&table.s, format!("fails if `{}.{}` is null somewhere", table.s, name.s));
                }
            }
            Statement::Default(table, name, start) => {
                let c = find_column(self.s.find(&table)?, &name)?.clone();
                self.default(&c, start.as_ref())?;
                self.change(&table, &name, |c| c.default = start.is_some())?;
            }
            Statement::Retype(table, name, of, using) => {
                let t = self.s.find(&table)?;
                let old = find_column(t, &name)?.clone();
                using.iter().try_for_each(|e| Checker::new(&self.s, 0).in_table(t, e))?;
                let mut value = Value { list: of.list, small: of.small, ..Value::new(of.kind, old.value.null) };
                value.texts = match &of.named {
                    Some(name) => Some(self.s.find_enum(name)?),
                    None => {
                        old.value.texts.filter(|_| old.value.kind == Kind::Str && of.kind == Kind::Str && !of.loose)
                    }
                };
                self.change(&table, &name, |c| (c.value, c.exact) = (value, !of.loose))?;
                self.risk(
                    &table.s,
                    format!(
                        "changes the type of `{}.{}`, for which Postgres may write the whole table again",
                        table.s, name.s
                    ),
                );
            }
            Statement::AddConstraint(table, checks, mentioned, refs, keys) => {
                let at = self.s.position(&table)?;
                let mut t = self.s.tables[at].clone();
                mentioned.iter().try_for_each(|c| find_column(&t, c).map(|_| ()))?;
                self.checks(&mut t, &checks)?;
                for c in t.columns.iter_mut().filter(|c| keys.iter().flatten().any(|k| k.is(&c.name))) {
                    (c.key, c.value.null) = (true, false);
                }
                self.s.tables[at] = t;
                self.refer(&table.s, refs)?;
            }
            Statement::DropConstraint(table, name) => {
                let at = self.s.position(&table)?;
                self.references.retain(|r| !(table.is(&r.owner) && r.name == name));
                let t = &mut self.s.tables[at];
                if name == format!("{}_pkey", t.name) {
                    t.columns.iter_mut().for_each(|c| c.key = false);
                }
                if let Some(i) = t.checks.iter().position(|c| c.name == name) {
                    let gone = t.checks.remove(i);
                    for c in t.columns.iter_mut().filter(|c| gone.limits.contains(&c.name)) {
                        c.value.texts = None;
                    }
                }
            }
            Statement::RenameConstraint(table, old, new) => {
                let at = self.s.position(&table)?;
                let all = self.references.iter_mut().filter(|r| table.is(&r.owner) && r.name == old);
                all.for_each(|r| r.name = new.clone());
                self.s.tables[at].checks.iter_mut().filter(|c| c.name == old).for_each(|c| c.name = new.clone());
            }
            Statement::CreateEnum(name, texts) => {
                if self.s.enums.iter().any(|(n, _)| name.is(n)) {
                    return problem(name.at, format!("there is already a type `{}`", name.s));
                }
                self.s.enums.push((name.s, self.s.choices.len() as u32));
                self.s.choices.push(texts);
            }
            Statement::ChangeEnum(name, new, old) => {
                let at = self.s.find_enum(&name)?;
                let all = &mut self.s.choices[at as usize];
                match old {
                    Some(old) => match all.iter_mut().find(|t| **t == old) {
                        Some(t) => *t = new,
                        None => return problem(name.at, format!("`{}` has no text '{old}'", name.s)),
                    },
                    None if all.contains(&new) => {}
                    None => all.push(new),
                }
            }
            Statement::RenameEnum(old, new) => {
                self.s.find_enum(&old)?;
                self.s.enums.iter_mut().filter(|(n, _)| old.is(n)).for_each(|(n, _)| *n = new.s.clone());
            }
            Statement::DropEnum(name, maybe) => {
                if !maybe {
                    self.s.find_enum(&name)?;
                }
                self.s.enums.retain(|(n, _)| !name.is(n));
            }
            other => {
                Checker::new(&self.s, 0).statement(&other)?;
                match &other {
                    Statement::Delete { table, filter: None, .. } => {
                        self.risk(&table.s, format!("deletes every row of `{}`", table.s));
                    }
                    Statement::Insert { .. } | Statement::Update { .. } | Statement::Delete { .. } => {}
                    _ => unreachable!("handled above"),
                }
            }
        }
        Ok(())
    }

    fn change(&mut self, table: &Id, name: &Id, f: impl Fn(&mut Column)) -> Res<()> {
        let at = self.s.position(table)?;
        find_column(&self.s.tables[at], name)?;
        self.s.tables[at].columns.iter_mut().filter(|c| name.is(&c.name)).take(1).for_each(f);
        Ok(())
    }
}

/// The column and the texts of a condition such as `status IN ('open', 'done')`.
fn allowed(e: &Expr) -> Option<(&Id, Vec<String>)> {
    let among = |x, all: &[Expr]| {
        let ExprKind::Col(_, name) = &plain(x).kind else { return None };
        let text = |e: &Expr| if let ExprKind::Str(text) = &plain(e).kind { text.clone() } else { None };
        all.iter().map(text).collect::<Option<Vec<String>>>().filter(|all| !all.is_empty()).map(|all| (name, all))
    };
    match &e.kind {
        ExprKind::InList(x, all, true) => among(x, all),
        ExprKind::Any("=", x, list) => match &plain(list).kind {
            ExprKind::List(all) => among(x, all),
            _ => None,
        },
        // A `CHECK` lets null through anyway.
        ExprKind::Binary("OR", a, b) => match (&a.kind, &b.kind) {
            (ExprKind::IsNull(x, false), _) => allowed(b).filter(|(c, _)| is_column(x, c)),
            (_, ExprKind::IsNull(x, false)) => allowed(a).filter(|(c, _)| is_column(x, c)),
            _ => None,
        },
        _ => None,
    }
}

/// An expression without a `::text` after it.
fn plain(e: &Expr) -> &Expr {
    match &e.kind {
        ExprKind::Cast(x, of) if of.kind == Kind::Str && !of.loose => plain(x),
        _ => e,
    }
}

fn is_column(e: &Expr, name: &Id) -> bool {
    matches!(&e.kind, ExprKind::Col(_, c) if c.is(&name.s))
}

impl Kind {
    pub fn holds(self) -> &'static str {
        match self {
            Kind::Num => "holds numbers",
            Kind::Int => "holds whole numbers",
            Kind::Str => "holds text",
            Kind::Bool => "holds booleans",
            Kind::Date => "holds dates",
            Kind::Time => "holds times",
            Kind::Uuid => "holds UUIDs",
            Kind::Json => "holds JSON",
            Kind::Bytes => "holds bytes",
            Kind::Enum => "holds one of a few texts",
            Kind::Interval => "holds intervals",
            Kind::Other | Kind::Any | Kind::Null => "holds something else",
        }
    }
}
