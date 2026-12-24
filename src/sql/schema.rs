//! What a schema file creates, statement by statement.

use std::collections::BTreeSet;

use super::check::{conditions, Checker, Use};
use super::parse::{lex, Check, ColumnDef, Expr, ExprKind, Id, Parser, Statement, Tok};
use super::{problem, At, Kind, Res, Value};

#[derive(Clone, Debug, PartialEq)]
pub struct Column {
    pub name: String,
    pub value: Value,
    /// Whether an `INSERT` can leave it out.
    pub optional: bool,
    pub generated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub name: String,
    pub columns: Vec<Column>,
    pub rowid: bool,
    pub view: bool,
    /// Where its name is in the file.
    pub at: At,
    /// What a view gets its rows from.
    pub reads: BTreeSet<Use>,
}

impl Table {
    pub fn column(&self, name: &str) -> Option<&Column> {
        self.columns.iter().find(|c| c.name.eq_ignore_ascii_case(name))
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Schema {
    pub tables: Vec<Table>,
    /// The texts that a `CHECK` allows in a column.
    pub choices: Vec<Vec<String>>,
    /// The statements, one space between tokens and without comments. This is
    /// what runs, and what tells whether a statement has changed since.
    pub statements: Vec<String>,
}

impl Schema {
    pub fn table(&self, name: &str) -> Option<&Table> {
        self.tables.iter().find(|t| t.name.eq_ignore_ascii_case(name))
    }

    /// The table that `name` stands for, or an error.
    pub fn find(&self, name: &Id) -> Res<&Table> {
        match self.table(&name.s) {
            Some(t) => Ok(t),
            None => problem(name.at, format!("there is no table `{}`", name.s)),
        }
    }

    fn position(&self, name: &Id) -> Res<usize> {
        self.find(name)?;
        Ok(self.tables.iter().position(|t| name.is(&t.name)).unwrap_or(0))
    }
}

fn column(c: &ColumnDef) -> Column {
    // SQLite would allow null in most primary keys, but only by mistake.
    let null = !c.not_null && !c.key;
    Column {
        name: c.name.s.clone(),
        value: Value::new(c.kind, null),
        optional: null || c.default || c.key && c.integer,
        generated: c.generated,
    }
}

pub fn find_column<'t>(t: &'t Table, name: &Id) -> Res<&'t Column> {
    match t.column(&name.s) {
        Some(c) => Ok(c),
        None => problem(name.at, format!("table `{}` has no column `{}`", t.name, name.s)),
    }
}

/// A default is compared only for dates and times, where SQLite's own
/// `CURRENT_TIMESTAMP` is written in another way.
fn default(s: &Schema, c: &ColumnDef) -> Res<()> {
    match &c.start {
        Some(e) if matches!(c.kind, Kind::Date | Kind::Time) => Checker::new(s, 0).default(&column(c), e),
        _ => Ok(()),
    }
}

type References = Vec<(Id, Vec<Id>)>;

pub fn read_schema(sql: &str) -> Res<Schema> {
    let toks = lex(sql)?;
    let mut out = Schema::default();
    let mut references: References = Vec::new();
    for part in toks.split_inclusive(|t| matches!(t.tok, Tok::Op(";") | Tok::End)) {
        let (last, body) = part.split_last().expect("not empty");
        if body.is_empty() {
            continue;
        }
        let mut one = body.to_vec();
        one.push(super::parse::Token { tok: Tok::End, at: last.at });
        let mut p = Parser::new(&one);
        let statement = p.whole()?;
        if p.params > 0 {
            let at = body.iter().find(|t| t.tok == Tok::Param).map_or(last.at, |t| t.at);
            return problem(at, "a schema has no values to put in place of `?`");
        }
        apply(&mut out, statement, last.at, &mut references)?;
        let words: Vec<&str> = body.iter().map(|t| &sql[t.at.start..t.at.end]).collect();
        out.statements.push(words.join(" "));
    }
    if out.statements.is_empty() {
        return problem(At::default(), "this file has no statements, so there are no tables");
    }
    for (table, cols) in &references {
        // One that was dropped or renamed since is SQLite's to complain about.
        let t = out.find(table)?;
        cols.iter().try_for_each(|c| find_column(t, c).map(|_| ()))?;
    }
    Ok(out)
}

fn free(s: &Schema, name: &Id) -> Res<()> {
    if s.table(&name.s).is_some() {
        return problem(name.at, format!("there is already a table `{}`", name.s));
    }
    Ok(())
}

fn check_all<'e>(s: &Schema, t: &Table, mut all: impl Iterator<Item = &'e Expr>) -> Res<()> {
    all.try_for_each(|e| Checker::new(s, 0).in_table(t, e))
}

/// The column and the texts of a condition such as `status IN ('open', 'done')`.
fn allowed(e: &Expr) -> Option<(&Id, Vec<String>)> {
    match &e.kind {
        ExprKind::InList(x, all, true) => {
            let ExprKind::Col(_, name) = &x.kind else { return None };
            let text = |e: &Expr| if let ExprKind::Str(text) = &e.kind { text.clone() } else { None };
            all.iter().map(text).collect::<Option<Vec<String>>>().filter(|all| !all.is_empty()).map(|all| (name, all))
        }
        // A `CHECK` lets null through anyway.
        ExprKind::Binary("OR", a, b) => match (&a.kind, &b.kind) {
            (ExprKind::IsNull(x, false), _) => allowed(b).filter(|(c, _)| is_column(x, c)),
            (_, ExprKind::IsNull(x, false)) => allowed(a).filter(|(c, _)| is_column(x, c)),
            _ => None,
        },
        _ => None,
    }
}

fn is_column(e: &Expr, name: &Id) -> bool {
    matches!(&e.kind, ExprKind::Col(_, c) if c.is(&name.s))
}

/// Give columns the texts that a `CHECK` allows in them.
fn choices(s: &mut Schema, t: &mut Table, columns: &[ColumnDef], checks: &[Check]) {
    for check in checks.iter().filter(|c| c.exact) {
        let mut all = Vec::new();
        conditions(&check.e, &mut all);
        for (name, texts) in all.into_iter().filter_map(allowed) {
            let known = columns.iter().any(|c| c.name.is(&name.s) && c.kind == Kind::Str && !c.collated);
            if let (true, Some(c)) = (known, t.columns.iter_mut().find(|c| name.is(&c.name))) {
                c.value.texts = Some(s.choices.len() as u32);
                s.choices.push(texts);
            }
        }
    }
}

fn apply(s: &mut Schema, statement: Statement, end: At, references: &mut References) -> Res<()> {
    match statement {
        Statement::CreateTable(def) => {
            if def.maybe && s.table(&def.name.s).is_some() {
                return problem(
                    def.name.at,
                    format!("there is already a table `{}`, which this wouldn't change", def.name.s),
                );
            }
            free(s, &def.name)?;
            let mut columns = def.columns.clone();
            for (i, c) in columns.iter().enumerate() {
                if columns[..i].iter().any(|o| o.name.is(&c.name.s)) {
                    return problem(c.name.at, format!("column `{}` is declared twice", c.name.s));
                }
            }
            for key in &def.keys {
                for c in columns.iter_mut().filter(|c| key.iter().any(|k| k.is(&c.name.s))) {
                    c.key = true;
                    c.integer &= key.len() == 1;
                }
            }
            columns.iter_mut().for_each(|c| c.integer &= def.rowid);
            let mut t = Table {
                at: def.name.at,
                reads: BTreeSet::new(),
                name: def.name.s,
                columns: columns.iter().map(column).collect(),
                rowid: def.rowid,
                view: false,
            };
            def.mentioned.iter().try_for_each(|c| find_column(&t, c).map(|_| ()))?;
            check_all(s, &t, def.checks.iter().map(|c| &c.e))?;
            choices(s, &mut t, &columns, &def.checks);
            columns.iter().try_for_each(|c| default(s, c))?;
            references.extend(def.references);
            s.tables.push(t);
        }
        Statement::CreateView(name, cols, select) => {
            free(s, &name)?;
            let (mut columns, reads) = Checker::new(s, 0).view(&select)?;
            if !cols.is_empty() && cols.len() != columns.len() {
                let msg = format!("the view has {} names for {} columns", cols.len(), columns.len());
                return problem(name.at, msg);
            }
            for (c, name) in columns.iter_mut().zip(&cols) {
                c.name = name.s.clone();
            }
            s.tables.push(Table { at: name.at, name: name.s, columns, rowid: false, view: true, reads });
        }
        Statement::CreateIndex(table, exprs) => check_all(s, s.find(&table)?, exprs.iter())?,
        Statement::AddColumn(table, c, checks, refs) => {
            let at = s.position(&table)?;
            if s.tables[at].column(&c.name.s).is_some() {
                return problem(c.name.at, format!("table `{}` already has a column `{}`", table.s, c.name.s));
            }
            if c.not_null && !c.default && !c.generated {
                return problem(
                    c.name.at,
                    "a new column needs a `DEFAULT` for the rows that are already there, or can't be `NOT NULL`",
                );
            }
            if c.key {
                return problem(c.name.at, "a primary key can't be added later");
            }
            default(s, &c)?;
            let mut t = s.tables[at].clone();
            t.columns.push(column(&c));
            check_all(s, &t, checks.iter().map(|c| &c.e))?;
            choices(s, &mut t, &[c], &checks);
            references.extend(refs);
            s.tables[at] = t;
        }
        Statement::DropColumn(table, name) => {
            let at = s.position(&table)?;
            find_column(&s.tables[at], &name)?;
            s.tables[at].columns.retain(|c| !name.is(&c.name));
        }
        Statement::RenameColumn(table, old, new) => {
            let at = s.position(&table)?;
            find_column(&s.tables[at], &old)?;
            let c = s.tables[at].columns.iter_mut().find(|c| old.is(&c.name));
            c.expect("found above").name = new.s.clone();
            for (t, cols) in references.iter_mut().filter(|(t, _)| t.is(&table.s)) {
                let _ = t;
                cols.iter_mut().filter(|c| c.is(&old.s)).for_each(|c| c.s = new.s.clone());
            }
        }
        Statement::RenameTable(old, new) => {
            free(s, &new)?;
            let at = s.position(&old)?;
            s.tables[at].name = new.s.clone();
            references.iter_mut().filter(|(t, _)| t.is(&old.s)).for_each(|(t, _)| t.s = new.s.clone());
        }
        Statement::DropTable(name, maybe) => {
            if !maybe || s.table(&name.s).is_some() {
                let at = s.position(&name)?;
                s.tables.remove(at);
            }
        }
        Statement::DropIndex => {}
        Statement::Select(_) => return problem(end, "a `SELECT` does nothing in a schema"),
        other => {
            Checker::new(s, 0).statement(&other)?;
        }
    }
    Ok(())
}

impl Kind {
    pub fn holds(self) -> &'static str {
        match self {
            Kind::Num => "holds numbers",
            Kind::Str => "holds text",
            Kind::Bool => "holds booleans",
            Kind::Date => "holds dates",
            Kind::Time => "holds times",
            Kind::Any | Kind::Null => "holds anything",
        }
    }
}
