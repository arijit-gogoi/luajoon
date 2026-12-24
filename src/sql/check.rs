//! Typing queries.

use std::collections::BTreeSet;

use super::parse::*;
use super::schema::{find_column, Column, Schema, Table};
use super::{problem, unknown, At, Kind, Problem, Res, Value};

/// What a query takes and gives.
#[derive(Clone, Debug)]
pub struct Checked {
    /// For each `?`.
    pub params: Vec<Value>,
    /// The columns of its rows. `None` for a change without `RETURNING`.
    pub rows: Option<Vec<(String, Value)>>,
    pub uses: BTreeSet<Use>,
}

/// A table that a query reads or changes, and which column, unless it is only the
/// table that matters.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    pub table: String,
    pub column: Option<String>,
    pub changes: bool,
}

pub fn check(schema: &Schema, sql: &str) -> Res<Checked> {
    let toks = lex(sql)?;
    let mut p = Parser::new(&toks);
    let statement = p.whole()?;
    let mut c = Checker::new(schema, p.params);
    let rows = c.statement(&statement)?;
    if let Some(cols) = &rows {
        for (i, col) in cols.iter().enumerate() {
            let twice = cols[..i].iter().any(|o| o.name == col.name);
            if twice {
                return problem(col.at, format!("two columns are called `{}`; rename one with `AS`", col.name));
            }
            if col.name.is_empty() {
                return problem(col.at, "this column needs a name; add one with `AS`");
            }
            let mut chars = col.name.chars();
            let start = chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_');
            if !start || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_') {
                return problem(col.at, format!("`{}` can't be the name of a field; rename it with `AS`", col.name));
            }
        }
    }
    let any = Value::new(Kind::Any, true);
    let mut uses = std::mem::take(&mut c.uses);
    // What a view reads, its queries read too. Views can use other views.
    let mut open: Vec<Use> = uses.iter().cloned().collect();
    while let Some(u) = open.pop() {
        for behind in schema.table(&u.table).iter().flat_map(|t| &t.reads) {
            if uses.insert(behind.clone()) {
                open.push(behind.clone());
            }
        }
    }
    Ok(Checked {
        uses,
        params: c.params.iter().map(|p| p.unwrap_or(any)).collect(),
        rows: rows.map(|all| all.into_iter().map(|c| (c.name, c.value)).collect()),
    })
}

/// A column of a result.
#[derive(Clone)]
pub struct Out {
    name: String,
    value: Value,
    at: At,
}

/// A table that a name can refer to.
#[derive(Clone)]
struct Visible {
    name: String,
    /// The table of the schema that it is, if it is one.
    table: Option<String>,
    columns: Vec<(String, Value)>,
    /// Columns that a `USING` joined to an earlier table.
    merged: Vec<String>,
    rowid: bool,
}

#[derive(Clone, Default)]
struct Scope {
    tables: Vec<Visible>,
    /// The names of results, which come after the tables.
    aliases: Vec<(String, Value)>,
    grouped: bool,
    /// Whether functions such as `count` make sense here.
    aggregates: bool,
    /// Set when one was used.
    aggregated: bool,
}

pub struct Checker<'a> {
    schema: &'a Schema,
    with: Vec<(String, Vec<(String, Value)>)>,
    scopes: Vec<Scope>,
    params: Vec<Option<Value>>,
    uses: BTreeSet<Use>,
}

fn visible(t: &Table, name: &str) -> Visible {
    let columns = t.columns.iter().map(|c| (c.name.clone(), c.value)).collect();
    Visible { name: name.to_string(), table: Some(t.name.clone()), columns, merged: Vec::new(), rowid: t.rowid }
}

fn same(a: &str, b: &str) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The conditions that must all hold.
pub fn conditions<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
    match &e.kind {
        ExprKind::Binary("AND", a, b) => {
            conditions(a, out);
            conditions(b, out);
        }
        _ => out.push(e),
    }
}

/// Columns that can't be null where the condition holds.
fn proven<'e>(e: &'e Expr, out: &mut Vec<(Option<&'e Id>, &'e Id)>) {
    let mut all = Vec::new();
    conditions(e, &mut all);
    for e in all {
        let sides: Vec<&Expr> = match &e.kind {
            ExprKind::IsNull(x, true) => vec![x],
            ExprKind::Binary("=" | "==" | "<>" | "!=" | "<" | "<=" | ">" | ">=" | "LIKE" | "GLOB", a, b) => vec![a, b],
            ExprKind::Between(x, ..) => vec![x],
            ExprKind::InList(x, all, _) if !all.is_empty() => vec![x],
            _ => continue,
        };
        for side in sides {
            if let ExprKind::Col(t, c) = &side.kind {
                out.push((t.as_ref(), c));
            }
        }
    }
}

impl<'a> Checker<'a> {
    pub fn new(schema: &'a Schema, params: usize) -> Checker<'a> {
        Checker { schema, with: Vec::new(), scopes: Vec::new(), params: vec![None; params], uses: BTreeSet::new() }
    }

    fn used(&mut self, table: &str, column: Option<&str>, changes: bool) {
        self.uses.insert(Use { table: table.to_string(), column: column.map(str::to_string), changes });
    }

    fn scope(&mut self) -> &mut Scope {
        self.scopes.last_mut().expect("a scope")
    }

    /// Check an expression about one row of a table, as in an index.
    pub fn in_table(&mut self, t: &Table, e: &Expr) -> Res<()> {
        self.scopes.push(Scope { tables: vec![visible(t, &t.name)], ..Scope::default() });
        self.value(e, None)?;
        self.scopes.pop();
        Ok(())
    }

    pub fn default(&mut self, c: &Column, e: &Expr) -> Res<()> {
        self.scopes.push(Scope::default());
        self.store(c, e)?;
        self.scopes.pop();
        Ok(())
    }

    /// The columns of a view, and what it reads.
    pub fn view(mut self, s: &Select) -> Res<(Vec<Column>, BTreeSet<Use>)> {
        let cols = self.select(s)?;
        let column = |c: Out| Column { name: c.name, value: c.value, optional: true, generated: true };
        Ok((cols.into_iter().map(column).collect(), self.uses))
    }

    /// The columns of the rows it gives, if any.
    pub fn statement(&mut self, s: &Statement) -> Res<Option<Vec<Out>>> {
        match s {
            Statement::Select(s) => self.select(s).map(Some),
            Statement::Insert { with, table, alias, cols, rows, upserts, returning } => {
                self.with(with)?;
                let t = self.changeable(table)?;
                self.insert(t, table, cols.as_deref(), rows)?;
                let name = alias.as_ref().unwrap_or(table).s.clone();
                let row = visible(t, &name);
                for u in upserts {
                    let excluded = visible(t, "excluded");
                    self.scopes.push(Scope { tables: vec![row.clone(), excluded], ..Scope::default() });
                    u.target.iter().try_for_each(|c| find_column(t, c).map(|_| ()))?;
                    // A bare name means the row that is already there.
                    let hidden = t.columns.iter().map(|c| c.name.clone()).collect();
                    self.scope().tables[1].merged = hidden;
                    self.sets(t, &u.sets)?;
                    for f in &u.filters {
                        self.value(f, None)?;
                    }
                    self.scopes.pop();
                }
                self.returning(row, returning)
            }
            Statement::Update { with, table, alias, sets, from, filter, returning } => {
                self.with(with)?;
                let t = self.changeable(table)?;
                let row = visible(t, &alias.as_ref().unwrap_or(table).s);
                self.scopes.push(Scope { tables: vec![row.clone()], ..Scope::default() });
                self.sources(from)?;
                self.sets(t, sets)?;
                if let Some(f) = filter {
                    self.value(f, None)?;
                }
                self.scopes.pop();
                self.returning(row, returning)
            }
            Statement::Delete { with, table, alias, filter, returning } => {
                self.with(with)?;
                let t = self.changeable(table)?;
                let row = visible(t, &alias.as_ref().unwrap_or(table).s);
                self.scopes.push(Scope { tables: vec![row.clone()], ..Scope::default() });
                if let Some(f) = filter {
                    self.value(f, None)?;
                }
                self.scopes.pop();
                self.returning(row, returning)
            }
            _ => Err(Problem {
                at: At::default(),
                msg: "tables can change only in the schema file".into(),
                note: Some("add the statement at its end".into()),
                unknown: false,
            }),
        }
    }

    fn changeable(&mut self, name: &Id) -> Res<&'a Table> {
        let t = self.schema.find(name)?;
        if t.view {
            return problem(name.at, format!("`{}` is a view, so it can't be changed", t.name));
        }
        self.used(&t.name, None, true);
        Ok(t)
    }

    fn returning(&mut self, row: Visible, cols: &[Col]) -> Res<Option<Vec<Out>>> {
        if cols.is_empty() {
            return Ok(None);
        }
        self.scopes.push(Scope { tables: vec![row], ..Scope::default() });
        let out = self.columns(cols)?;
        self.scopes.pop();
        Ok(Some(out))
    }

    // Changes -----------------------------------------------------------------------

    /// Check a value that goes into a column.
    fn store(&mut self, c: &Column, e: &Expr) -> Res<()> {
        let got = self.value(e, Some(c.value))?;
        self.storable(c, got, e.at)
    }

    fn storable(&self, c: &Column, got: Value, at: At) -> Res<()> {
        if c.generated {
            return problem(at, format!("`{}` is worked out from other columns, so it can't be set", c.name));
        }
        if got.kind == Kind::Null && !c.value.null && !c.optional {
            return problem(at, format!("`{}` can't be null", c.name));
        }
        let text = got.kind == Kind::Str && c.value.kind == Kind::Date;
        if !got.kind.fits(c.value.kind) || text {
            let msg = format!("`{}` {}, and this is {}", c.name, c.value.kind.holds(), got.kind.name());
            return Err(Problem { at, msg, note: about_times(c.value.kind, got.kind), unknown: false });
        }
        Ok(())
    }

    fn sets(&mut self, t: &Table, sets: &[(Id, Expr)]) -> Res<()> {
        for (i, (name, e)) in sets.iter().enumerate() {
            let c = find_column(t, name)?;
            self.used(&t.name, Some(&c.name), true);
            if sets[..i].iter().any(|(n, _)| n.is(&name.s)) {
                return problem(name.at, format!("`{}` is set twice", name.s));
            }
            self.store(c, e)?;
        }
        Ok(())
    }

    fn insert(&mut self, t: &Table, table: &Id, cols: Option<&[Id]>, rows: &Rows) -> Res<()> {
        let targets: Vec<&Column> = match cols {
            Some(all) => {
                for (i, c) in all.iter().enumerate() {
                    if all[..i].iter().any(|o| o.is(&c.s)) {
                        return problem(c.at, format!("`{}` is set twice", c.s));
                    }
                }
                all.iter().map(|c| find_column(t, c)).collect::<Res<_>>()?
            }
            None if matches!(rows, Rows::Default) => Vec::new(),
            None => t.columns.iter().filter(|c| !c.generated).collect(),
        };
        for c in &targets {
            self.used(&t.name, Some(&c.name), true);
        }
        let missing: Vec<String> = t
            .columns
            .iter()
            .filter(|c| !c.optional && !c.generated && !targets.iter().any(|o| o.name == c.name))
            .map(|c| format!("`{}`", c.name))
            .collect();
        if !missing.is_empty() {
            return problem(table.at, format!("a row of `{}` needs {}", t.name, missing.join(" and ")));
        }
        let Rows::Select(s) = rows else { return Ok(()) };
        let count = |n: usize, at: At| {
            if n != targets.len() {
                let s = if n == 1 { "" } else { "s" };
                return problem(at, format!("there are {} columns, but {n} value{s}", targets.len()));
            }
            Ok(())
        };
        if let ([Core::Values(rows)], true) = (s.cores.as_slice(), s.with.tables.is_empty()) {
            for row in rows {
                count(row.len(), row[0].at.to(row[row.len() - 1].at))?;
                for (c, e) in targets.iter().zip(row) {
                    self.store(c, e)?;
                }
            }
            return Ok(());
        }
        let wants: Vec<Value> = targets.iter().map(|c| c.value).collect();
        let got = self.select_for(s, &wants)?;
        count(got.len(), s.at)?;
        for (c, g) in targets.iter().zip(got) {
            self.storable(c, g.value, g.at)?;
        }
        Ok(())
    }

    // Queries --------------------------------------------------------------------------

    fn with(&mut self, w: &With) -> Res<()> {
        for (name, names, s) in &w.tables {
            let rename = |cols: Vec<Out>| -> Res<Vec<(String, Value)>> {
                if !names.is_empty() && names.len() != cols.len() {
                    let msg = format!("`{}` has {} names for {} columns", name.s, names.len(), cols.len());
                    return problem(name.at, msg);
                }
                let named = |(i, c): (usize, Out)| (names.get(i).map_or(c.name, |n| n.s.clone()), c.value);
                Ok(cols.into_iter().enumerate().map(named).collect())
            };
            let recursive = w.recursive && s.cores.len() > 1;
            if recursive {
                // The first part doesn't mention the table, and gives its types.
                let first =
                    Select { cores: vec![s.cores[0].clone()], order: Vec::new(), limit: Vec::new(), ..s.clone() };
                let mut cols = rename(self.select(&first)?)?;
                // Later rows may have other texts.
                cols.iter_mut().for_each(|(_, v)| v.texts = None);
                self.with.push((name.s.clone(), cols));
            }
            let cols = rename(self.select(s)?)?;
            if recursive {
                self.with.pop();
            }
            self.with.push((name.s.clone(), cols));
        }
        Ok(())
    }

    fn select(&mut self, s: &Select) -> Res<Vec<Out>> {
        self.select_for(s, &[])
    }

    /// `wants` says what the columns are for, which types a bare `?`.
    fn select_for(&mut self, s: &Select, wants: &[Value]) -> Res<Vec<Out>> {
        let known = self.with.len();
        self.with(&s.with)?;
        let mut out: Vec<Out> = Vec::new();
        let mut last = Scope::default();
        for (i, core) in s.cores.iter().enumerate() {
            self.scopes.push(Scope::default());
            let cols = match core {
                Core::Values(rows) => self.values(rows, wants)?,
                Core::Select(b) => self.body(b, wants)?,
            };
            last = self.scopes.pop().expect("a scope");
            if i == 0 {
                out = cols;
                continue;
            }
            if cols.len() != out.len() {
                let msg = format!("this part gives {} columns, and the first gives {}", cols.len(), out.len());
                return problem(s.at, msg);
            }
            for (a, b) in out.iter_mut().zip(cols) {
                if !a.value.kind.fits(b.value.kind) {
                    let (x, y) = (b.value.kind.name(), a.value.kind.name());
                    return problem(b.at, format!("this is {x}, but in the first part it is {y}"));
                }
                a.value = a.value.join(b.value);
            }
        }
        if s.cores.len() > 1 {
            last = Scope::default();
        }
        // Names of results come first here, unlike in the rest of the query.
        let aliases: Vec<(String, Value)> = out.iter().map(|c| (c.name.clone(), c.value)).collect();
        last.aggregates = true;
        for e in &s.order {
            let bare = matches!(&e.kind, ExprKind::Col(None, c) if aliases.iter().any(|(n, _)| c.is(n)));
            if !bare {
                self.scopes.push(Scope { aliases: aliases.clone(), ..last.clone() });
                self.value(e, None)?;
                self.scopes.pop();
            }
        }
        for e in &s.limit {
            self.scopes.push(Scope::default());
            let got = self.value(e, Some(Value::new(Kind::Num, false)))?;
            self.scopes.pop();
            self.need(got, Kind::Num, e.at, "a limit")?;
        }
        self.with.truncate(known);
        Ok(out)
    }

    fn values(&mut self, rows: &[Vec<Expr>], wants: &[Value]) -> Res<Vec<Out>> {
        let mut out: Vec<Out> = Vec::new();
        for (r, row) in rows.iter().enumerate() {
            if r > 0 && row.len() != out.len() {
                return problem(row[0].at, "every row needs the same number of values");
            }
            for (i, e) in row.iter().enumerate() {
                let value = self.value(e, wants.get(i).copied())?;
                if r == 0 {
                    out.push(Out { name: format!("column{}", i + 1), value, at: e.at });
                } else {
                    out[i].value = out[i].value.join(value);
                }
            }
        }
        Ok(out)
    }

    fn body(&mut self, b: &Body, wants: &[Value]) -> Res<Vec<Out>> {
        self.sources(&b.from)?;
        if let Some(f) = &b.filter {
            // Results can be used by name here, and their types need the narrowing.
            self.narrow(f);
        }
        let named: Vec<(&Id, &Expr)> =
            b.cols.iter().filter_map(|c| if let Col::Expr(e, Some(n)) = c { Some((n, e)) } else { None }).collect();
        self.scope().grouped = !b.group.is_empty();
        self.scope().aggregates = true;
        let out = self.columns_for(&b.cols, wants)?;
        let aliases = named.iter().filter_map(|(n, _)| {
            let c = out.iter().find(|c| n.is(&c.name))?;
            Some((c.name.clone(), c.value))
        });
        self.scope().aliases = aliases.collect();
        if let Some(h) = &b.having {
            self.value(h, None)?;
        }
        self.scope().aggregates = false;
        if let Some(f) = &b.filter {
            self.value(f, None)?;
        }
        for g in &b.group {
            self.value(g, None)?;
        }
        Ok(out)
    }

    fn sources(&mut self, from: &[Source]) -> Res<()> {
        for src in from {
            let mut t = match &src.from {
                From::Table(name) => {
                    let label = src.alias.as_ref().unwrap_or(name).s.clone();
                    match self.with.iter().rev().find(|(n, _)| name.is(n)) {
                        Some((_, cols)) => Visible {
                            name: label,
                            table: None,
                            columns: cols.clone(),
                            merged: Vec::new(),
                            rowid: false,
                        },
                        None => {
                            let t = self.schema.find(name)?;
                            self.used(&t.name, None, false);
                            visible(t, &label)
                        }
                    }
                }
                From::Select(s) => {
                    // It can't see the tables next to it.
                    let own = self.scopes.pop().expect("a scope");
                    let cols = self.select(s)?;
                    self.scopes.push(own);
                    let columns = cols.into_iter().map(|c| (c.name, c.value)).collect();
                    let name = src.alias.as_ref().map_or(String::new(), |a| a.s.clone());
                    Visible { name, table: None, columns, merged: Vec::new(), rowid: false }
                }
            };
            if let Some(old) = self.scope().tables.iter().find(|o| !o.name.is_empty() && same(&o.name, &t.name)) {
                let msg = format!("two tables are called `{}` here; rename one with `AS`", old.name);
                let at = match &src.from {
                    From::Table(n) => src.alias.as_ref().unwrap_or(n).at,
                    From::Select(s) => s.at,
                };
                return problem(at, msg);
            }
            if matches!(src.join, Join::Right | Join::Full) {
                for old in &mut self.scope().tables {
                    old.columns.iter_mut().for_each(|(_, v)| v.null = true);
                }
            }
            for c in &src.using {
                if src.join != Join::Inner && src.join != Join::Left {
                    return unknown(c.at, "`USING` in this kind of join");
                }
                let left = self.column(None, c)?;
                let Some((_, right)) = t.columns.iter().find(|(n, _)| c.is(n)) else {
                    return problem(c.at, format!("`{}` has no column `{}`", t.name, c.s));
                };
                self.comparable(left, *right, c.at)?;
                t.merged.push(c.s.clone());
            }
            if matches!(src.join, Join::Left | Join::Full) {
                t.columns.iter_mut().for_each(|(_, v)| v.null = true);
            }
            self.scope().tables.push(t);
            if let Some(on) = &src.on {
                self.value(on, None)?;
                if src.join == Join::Inner {
                    self.narrow(on);
                }
            }
        }
        Ok(())
    }

    /// Note which columns can't be null, given that a condition holds.
    fn narrow(&mut self, condition: &Expr) {
        let mut all = Vec::new();
        proven(condition, &mut all);
        for (table, col) in all {
            let own = &mut self.scope().tables;
            let mut hits: Vec<&mut Value> = own
                .iter_mut()
                .filter(|t| table.is_none_or(|n| n.is(&t.name)))
                .filter(|t| !(table.is_none() && t.merged.iter().any(|m| col.is(m))))
                .flat_map(|t| t.columns.iter_mut())
                .filter(|(n, _)| col.is(n))
                .map(|(_, v)| v)
                .collect();
            if let [one] = hits.as_mut_slice() {
                one.null = false;
            }
        }
    }

    fn columns(&mut self, cols: &[Col]) -> Res<Vec<Out>> {
        self.columns_for(cols, &[])
    }

    fn columns_for(&mut self, cols: &[Col], wants: &[Value]) -> Res<Vec<Out>> {
        let mut out = Vec::new();
        let mut read = Vec::new();
        for c in cols {
            match c {
                Col::Star(table, at) => {
                    let mut found = false;
                    for t in &self.scope().tables {
                        if table.as_ref().is_some_and(|n| !n.is(&t.name)) {
                            continue;
                        }
                        found = true;
                        let shown = |n: &str| table.is_some() || !t.merged.iter().any(|m| same(m, n));
                        if let Some(source) = &t.table {
                            read.extend(t.columns.iter().map(|(n, _)| (source.clone(), n.clone())));
                        }
                        out.extend(t.columns.iter().filter(|(n, _)| shown(n)).map(|(n, v)| Out {
                            name: n.clone(),
                            value: *v,
                            at: *at,
                        }));
                    }
                    if !found {
                        let msg = table.as_ref().map_or("there is no table for `*`".to_string(), |t| {
                            format!("there is no table `{}` here", t.s)
                        });
                        return problem(*at, msg);
                    }
                }
                Col::Expr(e, alias) => {
                    let value = self.value(e, wants.get(out.len()).copied())?;
                    let name = match (alias, &e.kind) {
                        (Some(a), _) => a.s.clone(),
                        (None, ExprKind::Col(t, c)) => self.declared_name(t.as_ref(), c),
                        // Only the names of the outermost query matter.
                        _ => String::new(),
                    };
                    out.push(Out { name, value, at: e.at });
                }
            }
        }
        for (table, column) in read {
            self.used(&table, Some(&column), false);
        }
        // Without a group there is one row, even when nothing matched.
        let scope = self.scope();
        if scope.aggregated && !scope.grouped {
            for (o, c) in out.iter_mut().zip(cols) {
                if matches!(c, Col::Expr(Expr { kind: ExprKind::Col(..), .. }, _)) {
                    o.value.null = true;
                }
            }
        }
        Ok(out)
    }

    /// A column's name as its table spells it, which is what SQLite calls it. For
    /// `rowid` that depends on the table, so it needs an `AS`.
    fn declared_name(&self, table: Option<&Id>, name: &Id) -> String {
        for scope in self.scopes.iter().rev() {
            for t in scope.tables.iter().filter(|t| table.is_none_or(|n| n.is(&t.name))) {
                if let Some((n, _)) = t.columns.iter().find(|(n, _)| name.is(n)) {
                    return n.clone();
                }
            }
        }
        String::new()
    }

    // Expressions -------------------------------------------------------------------------

    fn column(&mut self, table: Option<&Id>, name: &Id) -> Res<Value> {
        let mut seen_table = false;
        for scope in self.scopes.iter().rev() {
            let mut found: Vec<(&str, Value, Option<Use>)> = Vec::new();
            for t in &scope.tables {
                if table.is_some_and(|n| !n.is(&t.name)) {
                    continue;
                }
                seen_table = true;
                if table.is_none() && t.merged.iter().any(|m| name.is(m)) {
                    continue;
                }
                match t.columns.iter().find(|(n, _)| name.is(n)) {
                    Some((n, v)) => {
                        let used = |t: &String| Use { table: t.clone(), column: Some(n.clone()), changes: false };
                        found.push((&t.name, *v, t.table.as_ref().map(used)));
                    }
                    None if t.rowid && ["rowid", "_rowid_", "oid"].iter().any(|r| name.is(r)) => {
                        found.push((&t.name, Value::new(Kind::Num, false), None));
                    }
                    None => {}
                }
            }
            match found.as_slice() {
                [(_, v, used)] => {
                    let (v, used) = (*v, used.clone());
                    self.uses.extend(used);
                    return Ok(v);
                }
                [] => {}
                [(a, ..), (b, ..), ..] => {
                    let msg = format!("both `{a}` and `{b}` have a column `{}`; write which one", name.s);
                    return problem(name.at, msg);
                }
            }
            if let (None, Some((_, v))) = (table, scope.aliases.iter().find(|(n, _)| name.is(n))) {
                return Ok(*v);
            }
        }
        match table {
            Some(t) if !seen_table => problem(t.at, format!("there is no table `{}` here", t.s)),
            Some(t) => problem(name.at, format!("`{}` has no column `{}`", t.s, name.s)),
            None => problem(name.at, format!("there is no column `{}` here", name.s)),
        }
    }

    fn comparable(&self, a: Value, b: Value, at: At) -> Res<()> {
        if a.kind.fits(b.kind) {
            return Ok(());
        }
        let msg = format!("this compares {} with {}", a.kind.name(), b.kind.name());
        Err(Problem { at, msg, note: about_times(a.kind, b.kind), unknown: false })
    }

    fn need(&self, got: Value, kind: Kind, at: At, what: &str) -> Res<()> {
        // To SQLite, dates and times are text.
        if got.kind.fits(kind) || kind == Kind::Str && matches!(got.kind, Kind::Date | Kind::Time) {
            return Ok(());
        }
        problem(at, format!("{what} needs {}, and this is {}", kind.name(), got.kind.name()))
    }

    /// The types of two sides that are compared. Each says what a `?` on the
    /// other side is.
    fn pair(&mut self, a: &Expr, b: &Expr, null: bool) -> Res<(Value, Value)> {
        let is_param = |e: &Expr| matches!(e.kind, ExprKind::Param(_));
        let as_want = |v: Value| v.compared().or_null(null);
        if is_param(a) && !is_param(b) {
            let y = self.value(b, None)?;
            return Ok((self.value(a, Some(as_want(y)))?, y));
        }
        if matches!(a.kind, ExprKind::Str(_) | ExprKind::Call(_)) && matches!(b.kind, ExprKind::Col(..)) {
            let y = self.value(b, None)?;
            return Ok((self.value(a, Some(as_want(y)))?, y));
        }
        let x = self.value(a, None)?;
        let want = (!is_param(a)).then(|| as_want(x));
        Ok((x, self.value(b, want)?))
    }

    /// The type of an expression. `want` is only a hint, for a `?`.
    fn value(&mut self, e: &Expr, want: Option<Value>) -> Res<Value> {
        let num = Some(Value::new(Kind::Num, false));
        Ok(match &e.kind {
            ExprKind::Null => Value::new(Kind::Null, true),
            ExprKind::Num(_) => Value::new(Kind::Num, false),
            ExprKind::Str(text) => {
                let text = text.as_deref().unwrap_or_default();
                let kind = want.map(|w| w.kind).filter(|k| match k {
                    Kind::Date => looks_like(text, "0000-00-00"),
                    Kind::Time => looks_like(text, "0000-00-00T00:00:00.000Z"),
                    _ => false,
                });
                Value::new(kind.unwrap_or(Kind::Str), false)
            }
            ExprKind::Bool => Value::new(Kind::Bool, false),
            ExprKind::Param(i) => {
                let v = match want {
                    Some(v) if v.kind != Kind::Null => v,
                    _ => Value::new(Kind::Any, true),
                };
                self.params[*i] = Some(v);
                v
            }
            ExprKind::Col(t, c) => self.column(t.as_ref(), c)?,
            ExprKind::Unary("NOT", x) => {
                let v = self.value(x, Some(Value::new(Kind::Bool, false)))?;
                Value::new(Kind::Bool, v.null)
            }
            ExprKind::Unary(op, x) => {
                let v = self.value(x, num)?;
                self.need(v, Kind::Num, x.at, &format!("`{op}`"))?;
                Value::new(Kind::Num, v.null)
            }
            ExprKind::Binary(op @ ("AND" | "OR"), a, b) => {
                let _ = op;
                let hint = Some(Value::new(Kind::Bool, false));
                let (x, y) = (self.value(a, hint)?, self.value(b, hint)?);
                Value::new(Kind::Bool, x.null || y.null)
            }
            ExprKind::Binary("IS", a, b) => {
                let (x, y) = self.pair(a, b, true)?;
                self.comparable(x, y, e.at)?;
                dated(x, b, y).and(dated(y, a, x))?;
                Value::new(Kind::Bool, false)
            }
            ExprKind::Binary("=" | "==" | "<>" | "!=" | "<" | "<=" | ">" | ">=", a, b) => {
                let (x, y) = self.pair(a, b, false)?;
                for (v, side) in [(x, a), (y, b)] {
                    if v.kind == Kind::Null {
                        return problem(side.at, "comparing with null never holds; write `IS NULL` or `IS NOT NULL`");
                    }
                }
                self.comparable(x, y, e.at)?;
                dated(x, b, y).and(dated(y, a, x))?;
                Value::new(Kind::Bool, x.null || y.null)
            }
            ExprKind::Binary("LIKE" | "GLOB", a, b) => {
                let text = Some(Value::new(Kind::Str, false));
                let (x, y) = (self.value(a, text)?, self.value(b, text)?);
                self.need(x, Kind::Str, a.at, "a pattern")?;
                self.need(y, Kind::Str, b.at, "a pattern")?;
                Value::new(Kind::Bool, x.null || y.null)
            }
            ExprKind::Binary("||", a, b) => {
                let text = Some(Value::new(Kind::Str, false));
                let (x, y) = (self.value(a, text)?, self.value(b, text)?);
                Value::new(Kind::Str, x.null || y.null)
            }
            ExprKind::Binary("->" | "->>", a, b) => {
                self.value(a, None)?;
                self.value(b, None)?;
                Value::new(Kind::Any, true)
            }
            ExprKind::Binary(op, a, b) => {
                let (x, y) = (self.value(a, num)?, self.value(b, num)?);
                self.need(x, Kind::Num, a.at, &format!("`{op}`"))?;
                self.need(y, Kind::Num, b.at, &format!("`{op}`"))?;
                // Dividing by zero gives null.
                let nonzero = matches!(&b.kind, ExprKind::Num(n) if n.parse::<f64>().is_ok_and(|n| n != 0.0));
                Value::new(Kind::Num, x.null || y.null || matches!(*op, "/" | "%") && !nonzero)
            }
            ExprKind::IsNull(x, _) => {
                self.value(x, None)?;
                Value::new(Kind::Bool, false)
            }
            ExprKind::Between(x, low, high) => {
                let v = if let ExprKind::Param(_) = x.kind {
                    let v = self.value(low, None)?;
                    self.value(x, Some(v.compared()))?
                } else {
                    self.value(x, None)?
                };
                let mut null = v.null;
                for side in [low, high] {
                    let s = self.value(side, Some(v.compared()))?;
                    self.comparable(v, s, side.at)?;
                    dated(v, side, s)?;
                    null |= s.null;
                }
                Value::new(Kind::Bool, null)
            }
            ExprKind::InList(x, all, _) => {
                let v = self.value(x, None)?;
                let mut null = v.null;
                for item in all {
                    let i = self.value(item, Some(v.compared()))?;
                    self.comparable(v, i, item.at)?;
                    dated(v, item, i)?;
                    null |= i.null;
                }
                Value::new(Kind::Bool, null)
            }
            ExprKind::InSelect(x, s) => {
                let one = self.single(s)?;
                let v = self.value(x, Some(one.compared()))?;
                self.comparable(v, one, x.at)?;
                Value::new(Kind::Bool, v.null || one.null)
            }
            ExprKind::Exists(s) => {
                self.select(s)?;
                Value::new(Kind::Bool, false)
            }
            ExprKind::Select(s) => {
                let one = self.single(s)?;
                one.or_null(one.null || !always_one_row(s))
            }
            ExprKind::Case(subject, arms, other) => {
                let v = subject.as_ref().map(|s| self.value(s, None)).transpose()?;
                let mut out: Option<Value> = None;
                for (when, then) in arms {
                    let w = self.value(when, v.map(Value::compared))?;
                    if let Some(v) = v {
                        self.comparable(v, w, when.at)?;
                    }
                    let t = self.value(then, want)?;
                    out = Some(out.map_or(t, |o| o.join(t)));
                }
                let rest = match other {
                    Some(o) => self.value(o, want)?,
                    None => Value::new(Kind::Null, true),
                };
                out.map_or(rest, |o| o.join(rest))
            }
            ExprKind::Cast(x, kind) => {
                let v = self.value(x, None)?;
                Value::new(*kind, v.null)
            }
            ExprKind::Call(c) => self.call(c, want)?,
        })
    }

    /// The only column of a query inside an expression.
    fn single(&mut self, s: &Select) -> Res<Value> {
        let cols = self.select(s)?;
        match cols.as_slice() {
            [one] => Ok(one.value),
            _ => problem(s.at, format!("a query used as a value needs one column, and this has {}", cols.len())),
        }
    }

    fn call(&mut self, c: &Call, want: Option<Value>) -> Res<Value> {
        let name = c.name.s.to_ascii_lowercase();
        let at = c.name.at;
        let windowed = c.over.is_some();
        const AGGREGATES: &[&str] = &["count", "sum", "total", "avg", "group_concat", "string_agg"];
        let aggregate = AGGREGATES.contains(&name.as_str()) || matches!(&*name, "min" | "max") && c.args.len() == 1;
        const WINDOWS: &[&str] = &[
            "row_number",
            "rank",
            "dense_rank",
            "percent_rank",
            "cume_dist",
            "ntile",
            "lag",
            "lead",
            "first_value",
            "last_value",
            "nth_value",
        ];
        if WINDOWS.contains(&name.as_str()) && !windowed {
            return problem(at, format!("`{name}` needs `OVER (...)`"));
        }
        if aggregate && !self.scope().aggregates {
            return problem(at, format!("`{name}` works on many rows, so it can't be used here"));
        }
        if c.star && name != "count" {
            return problem(at, format!("only `count` takes `*`, not `{name}`"));
        }
        if c.filter.is_some() && !aggregate {
            return problem(at, format!("`FILTER` works only on functions such as `count`, not on `{name}`"));
        }
        let wrong = |takes: &str| problem(at, format!("`{name}` takes {takes}, found {}", c.args.len()));
        let n = c.args.len();
        let (least, most): (usize, usize) = match &*name {
            "count" => (usize::from(!c.star), 1),
            "random" | "changes" | "last_insert_rowid" | "sqlite_version" | "total_changes" => (0, 0),
            "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" | "pi" => (0, 0),
            "sum" | "total" | "avg" | "abs" | "length" | "octet_length" | "lower" | "upper" | "hex" | "typeof"
            | "quote" | "unicode" | "ntile" | "first_value" | "last_value" | "sign" | "ceil" | "ceiling" | "floor"
            | "sqrt" | "exp" | "ln" | "log10" | "log2" | "randomblob" | "zeroblob" | "likely" | "unlikely"
            | "trunc" => (1, 1),
            "group_concat" | "trim" | "ltrim" | "rtrim" | "round" | "log" | "unhex" => (1, 2),
            "string_agg" | "ifnull" | "nullif" | "instr" | "nth_value" | "pow" | "power" | "mod" | "glob" => (2, 2),
            "like" | "substr" | "substring" => (2, 3),
            "lag" | "lead" => (1, 3),
            "replace" | "iif" => (3, 3),
            "coalesce" => (2, 100),
            "min" | "max" | "char" | "printf" | "format" | "concat" => (1, 100),
            "concat_ws" => (2, 100),
            "date" | "time" | "datetime" | "julianday" | "unixepoch" => (0, 100),
            "strftime" => (1, 100),
            _ if name.starts_with("json") => (0, 100),
            _ => return unknown(at, &format!("the function `{}`", c.name.s)),
        };
        if n < least || n > most {
            let s = if most == 1 { "" } else { "s" };
            return if least == most {
                wrong(&format!("{least} argument{s}"))
            } else {
                wrong(&format!("{least} to {most} arguments"))
            };
        }

        // Inside one of these, another makes no sense.
        let outer = self.scope().aggregates;
        if aggregate && !windowed {
            self.scope().aggregates = false;
            self.scope().aggregated = true;
        }
        let text = Value::new(Kind::Str, false);
        let number = Value::new(Kind::Num, false);
        let hint = |i: usize| match &*name {
            "sum" | "total" | "avg" | "abs" | "round" | "pow" | "power" | "mod" | "sign" | "ceil" | "ceiling"
            | "floor" | "sqrt" | "exp" | "ln" | "log" | "log10" | "log2" | "ntile" | "char" | "trunc" => Some(number),
            "length" | "octet_length" | "lower" | "upper" | "trim" | "ltrim" | "rtrim" | "replace" | "instr"
            | "date" | "time" | "datetime" | "julianday" | "unixepoch" | "strftime" | "like" | "glob" | "unicode" => {
                Some(text)
            }
            "substr" | "substring" => Some(if i == 0 { text } else { number }),
            "coalesce" | "ifnull" | "nullif" => want.map(|w| w.or_null(true)),
            "iif" if i > 0 => want,
            _ => None,
        };
        let mut args = Vec::new();
        for (i, a) in c.args.iter().enumerate() {
            // A `?` next to another argument takes its type.
            let near = match &*name {
                "coalesce" | "ifnull" | "min" | "max" => args.first().map(|v: &Value| v.or_null(true)),
                _ => None,
            };
            let h = near.or(hint(i));
            let v = self.value(a, h)?;
            if let Some(h) = h.filter(|h| *h == number) {
                self.need(v, h.kind, a.at, &format!("`{name}`"))?;
            }
            args.push(v);
        }
        if let Some(f) = &c.filter {
            self.value(f, None)?;
        }
        self.scope().aggregates = outer;
        for e in c.over.iter().flatten() {
            self.value(e, None)?;
        }

        let null = args.iter().any(|a| a.null);
        // Without a group, or with a filter, there may be no rows at all.
        let none = !(self.scope().grouped || windowed) || c.filter.is_some();
        let first = args.first().copied().unwrap_or(number);
        let all = || args.iter().copied().reduce(Value::join).unwrap_or(number);
        Ok(match &*name {
            "count" | "total" | "random" | "changes" | "total_changes" | "last_insert_rowid" | "pi" => number,
            "row_number" | "rank" | "dense_rank" | "percent_rank" | "cume_dist" | "ntile" => number,
            "sum" | "avg" => Value::new(Kind::Num, null || none),
            "group_concat" | "string_agg" => Value::new(Kind::Str, null || none),
            "min" | "max" if aggregate => first.or_null(null || none),
            "min" | "max" => all(),
            "lag" | "lead" | "first_value" | "last_value" | "nth_value" => {
                let sure = matches!(&*name, "first_value" | "last_value");
                first.or_null(null || !sure)
            }
            "coalesce" | "ifnull" => {
                let v = all();
                if args.windows(2).any(|w| !w[0].kind.fits(w[1].kind)) {
                    return problem(
                        at,
                        format!("the arguments of `{name}` are {} and {}", args[0].kind.name(), args[1].kind.name()),
                    );
                }
                v.or_null(args.iter().all(|a| a.null))
            }
            "nullif" => first.or_null(true),
            "iif" => args[1].join(args[2]),
            "likely" | "unlikely" => first,
            "length" | "octet_length" | "instr" | "abs" | "round" | "sign" | "ceil" | "ceiling" | "floor" | "trunc" => {
                Value::new(Kind::Num, null)
            }
            // These give null for what they can't work out.
            "unicode" | "pow" | "power" | "mod" | "sqrt" | "exp" | "ln" | "log" | "log10" | "log2" => {
                Value::new(Kind::Num, true)
            }
            "julianday" | "unixepoch" => Value::new(Kind::Num, !clock(c)),
            "date" => Value::new(Kind::Date, !clock(c)),
            "strftime" => {
                let kind = match c.args.first().map(|a| &a.kind) {
                    Some(ExprKind::Str(Some(f))) if f == "%Y-%m-%d" => Kind::Date,
                    Some(ExprKind::Str(Some(f))) if f == TIME_FORMAT && want.is_some_and(|w| w.kind == Kind::Time) => {
                        Kind::Time
                    }
                    _ => Kind::Str,
                };
                Value::new(kind, !clock(c))
            }
            "time" | "datetime" => Value::new(Kind::Str, !clock(c)),
            "like" | "glob" => Value::new(Kind::Bool, null),
            "typeof" | "quote" | "hex" | "char" | "printf" | "format" | "concat" | "sqlite_version" | "randomblob"
            | "zeroblob" => text,
            "lower" | "upper" | "trim" | "ltrim" | "rtrim" | "replace" | "substr" | "substring" => {
                Value::new(Kind::Str, null)
            }
            "concat_ws" => Value::new(Kind::Str, first.null),
            _ if name.starts_with("json") => Value::new(Kind::Any, true),
            _ => Value::new(Kind::Str, true),
        })
    }
}

/// How SQLite writes a `Time`.
const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%fZ";

/// Whether a text has digits where `form` has zeros, and is the same otherwise.
fn looks_like(text: &str, form: &str) -> bool {
    text.len() == form.len() && text.bytes().zip(form.bytes()).all(|(t, f)| t == f || f == b'0' && t.is_ascii_digit())
}

/// Complain about a text written next to a date that can't be one.
fn dated(date: Value, text: &Expr, value: Value) -> Res<()> {
    if date.kind != Kind::Date || value.kind != Kind::Str || !matches!(text.kind, ExprKind::Str(_)) {
        return Ok(());
    }
    let msg = "this text isn't a date".to_string();
    Err(Problem { at: text.at, msg, note: about_times(Kind::Date, Kind::Str), unknown: false })
}

/// What to write instead of a text next to a date or time.
fn about_times(a: Kind, b: Kind) -> Option<String> {
    let text = [a, b].contains(&Kind::Str);
    let date = [a, b].contains(&Kind::Date);
    if [a, b].contains(&Kind::Time) && (text || date) {
        let help = format!("write a `?`, or `strftime('{TIME_FORMAT}', 'now')`, which sorts like the times here");
        return Some(if date { format!("`date(...)` gives the day of a time, in UTC; or {help}") } else { help });
    }
    (text && date).then(|| "write a `?`, `date('now')`, or a text such as '2026-12-24'".into())
}

/// Whether a call such as `datetime('now')` has only fixed arguments. Others may
/// not be dates, which gives null.
fn clock(c: &Call) -> bool {
    c.args.iter().all(|a| matches!(a.kind, ExprKind::Str(_)))
}

/// Whether a query gives one row whatever the tables hold, as `count` does.
fn always_one_row(s: &Select) -> bool {
    let [Core::Select(b)] = s.cores.as_slice() else { return false };
    let counts = |c: &Col| {
        matches!(c, Col::Expr(Expr { kind: ExprKind::Call(c), .. }, _)
            if c.over.is_none() && ["count", "sum", "total", "avg", "min", "max", "group_concat"].iter().any(|n| c.name.is(n))
                && (c.star || c.args.len() == 1))
    };
    s.limit.is_empty() && b.group.is_empty() && b.having.is_none() && b.cols.iter().all(counts)
}
