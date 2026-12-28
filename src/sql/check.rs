//! Typing queries.

use std::collections::BTreeSet;

use super::functions::{self, Arg, Null};
use super::parse::*;
use super::schema::{find_column, Column, Schema, Table};
use super::{problem, unknown, At, Dialect, Kind, Problem, Res, Value};

/// What a query takes and gives.
#[derive(Clone, Debug)]
pub struct Checked {
    /// For each `?`.
    pub params: Vec<Value>,
    /// The columns of its rows. `None` for a change without `RETURNING`.
    pub rows: Option<Vec<(String, Value)>>,
    pub uses: BTreeSet<Use>,
    /// The ends of the `?` that are compared with a column of a smaller type. Postgres would
    /// refuse a larger number as one of that type, and not just find nothing.
    pub wide: Vec<usize>,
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
    let toks = lex(sql, schema.dialect)?;
    let mut p = Parser::new(&toks, schema.dialect);
    let statement = p.whole()?;
    let mut c = Checker::new(schema, p.params);
    let rows = c.statement(&statement)?;
    if schema.dialect == Dialect::Postgres {
        // It has to know the type of each value, and says so only when it runs.
        let places = toks.iter().filter(|t| t.tok == Tok::Param);
        for (place, value) in places.zip(&c.params) {
            if value.is_none_or(|v| matches!(v.kind, Kind::Any | Kind::Null)) {
                let msg = "Postgres can't tell what type this value has; write it, as in `?::text`";
                return problem(place.at, msg);
            }
        }
        for col in rows.iter().flatten() {
            if matches!(col.value.kind, Kind::Interval | Kind::Other) {
                let note = "write `::text` after it, or name the columns that you need instead of `*`";
                let msg = format!("`{}` is {}, which programs can't read", col.name, col.value.kind.name());
                return Err(Problem { at: col.at, msg, note: Some(note.into()), unknown: false });
            }
        }
    }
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
    let params = toks.iter().filter(|t| t.tok == Tok::Param).zip(&c.params);
    let small = |p: &Option<Value>| p.is_some_and(|v| v.small && !v.list);
    let wide = params.filter(|(_, p)| small(p)).map(|(t, _)| t.at.end).collect();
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
        wide,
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

fn same(a: &str, b: &str, exact: bool) -> bool {
    a == b || !exact && a.eq_ignore_ascii_case(b)
}

/// Look at each column that is neither in a group nor inside a function such as `count`.
fn ungrouped<'e>(e: &'e Expr, group: &[&Expr], found: &mut impl FnMut(Option<&'e Id>, &'e Id)) {
    if group.iter().any(|g| alike(g, e)) {
        return;
    }
    let mut all: Vec<&'e Expr> = Vec::new();
    match &e.kind {
        ExprKind::Col(t, c) => found(t.as_ref(), c),
        ExprKind::Unary(_, x) | ExprKind::IsNull(x, _) | ExprKind::Cast(x, _) | ExprKind::InSelect(x, _) => all.push(x),
        ExprKind::Binary(_, x, y) | ExprKind::Any(_, x, y) | ExprKind::Item(x, y) => all.extend([&**x, y]),
        ExprKind::Between(x, y, z) => all.extend([&**x, y, z]),
        ExprKind::InList(x, list, _) => {
            all.push(x);
            all.extend(list);
        }
        ExprKind::List(list) => all.extend(list),
        ExprKind::Case(x, arms, other) => {
            all.extend(x.as_deref());
            all.extend(arms.iter().flat_map(|(when, then)| [when, then]));
            all.extend(other.as_deref());
        }
        ExprKind::Call(c) => {
            let many = functions::aggregates(Dialect::Postgres).iter().any(|n| c.name.is(n));
            if !many || c.over.is_some() {
                all.extend(&c.args);
                all.extend(c.over.iter().flatten());
            }
        }
        // What is in a query of its own may be about that.
        ExprKind::Null | ExprKind::Num(_) | ExprKind::Str(_) | ExprKind::Bool | ExprKind::Param(_) => {}
        ExprKind::Exists(_) | ExprKind::Select(_) => {}
    }
    all.into_iter().for_each(|x| ungrouped(x, group, found));
}

/// Whether two expressions are certainly the same.
fn alike(a: &Expr, b: &Expr) -> bool {
    let all = |x: &[Expr], y: &[Expr]| x.len() == y.len() && x.iter().zip(y).all(|(x, y)| alike(x, y));
    match (&a.kind, &b.kind) {
        (ExprKind::Null, ExprKind::Null) | (ExprKind::Bool, ExprKind::Bool) => true,
        (ExprKind::Num(x), ExprKind::Num(y)) => x == y,
        (ExprKind::Str(Some(x)), ExprKind::Str(Some(y))) => x == y,
        (ExprKind::Col(s, x), ExprKind::Col(t, y)) => {
            x.is(&y.s) && s.as_ref().zip(t.as_ref()).is_none_or(|(s, t)| s.is(&t.s))
        }
        (ExprKind::Unary(o, x), ExprKind::Unary(p, y)) => o == p && alike(x, y),
        (ExprKind::Binary(o, x, v), ExprKind::Binary(p, y, w)) => o == p && alike(x, y) && alike(v, w),
        (ExprKind::Cast(x, s), ExprKind::Cast(y, t)) => s.kind == t.kind && s.list == t.list && alike(x, y),
        (ExprKind::Call(x), ExprKind::Call(y)) => x.name.is(&y.name.s) && all(&x.args, &y.args),
        _ => false,
    }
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
            ExprKind::Binary("=" | "==" | "<>" | "!=" | "<" | "<=" | ">" | ">=" | "LIKE" | "ILIKE" | "GLOB", a, b) => {
                vec![a, b]
            }
            ExprKind::Between(x, ..) => vec![x],
            ExprKind::InList(x, all, _) if !all.is_empty() => vec![x],
            ExprKind::Any("=", x, _) => vec![x],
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

    /// The same, and the names of the columns that it is about.
    pub fn about(mut self, t: &Table, e: &Expr) -> Res<Vec<String>> {
        self.in_table(t, e)?;
        Ok(self.uses.into_iter().filter_map(|u| u.column).collect())
    }

    fn postgres(&self) -> bool {
        self.schema.dialect == Dialect::Postgres
    }

    fn fits(&self, a: Value, b: Value) -> bool {
        let loose = |v: Value| matches!(v.kind, Kind::Any | Kind::Null);
        a.kind.fits(b.kind, self.schema.dialect) && (a.list == b.list || loose(a) || loose(b))
    }

    /// Two values that take the same place.
    fn unite(&self, a: Value, b: Value, at: At) -> Res<Value> {
        if self.postgres() && !self.fits(a, b) {
            return problem(at, format!("this is {}, but the one before it is {}", b.name(), a.name()));
        }
        let both = [a.kind, b.kind];
        if self.postgres() && both.contains(&Kind::Date) && both.contains(&Kind::Time) {
            return Ok(Value::new(Kind::Time, a.null || b.null));
        }
        Ok(a.join(b))
    }

    /// A condition, which in Postgres can't be a number.
    fn condition(&mut self, e: &Expr) -> Res<Value> {
        let v = self.value(e, Some(Value::new(Kind::Bool, false)))?;
        if self.postgres() && !matches!(v.kind, Kind::Bool | Kind::Null) {
            return problem(e.at, format!("a condition is needed here, and this is {}", v.name()));
        }
        Ok(v)
    }

    fn of(&self, t: &Type) -> Res<Value> {
        let mut v = Value { list: t.list, ..Value::new(t.kind, false) };
        if let Some(name) = &t.named {
            v.texts = Some(self.schema.find_enum(name)?);
        }
        Ok(v)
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
        let column = |c: Out| Column {
            name: c.name,
            value: c.value,
            key: false,
            default: true,
            generated: true,
            numbered: false,
            exact: true,
        };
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
                    // A bare name means the row that is already there. Postgres wants to know.
                    if !self.postgres() {
                        let hidden = t.columns.iter().map(|c| c.name.clone()).collect();
                        self.scope().tables[1].merged = hidden;
                    }
                    self.sets(t, &u.sets)?;
                    for f in &u.filters {
                        self.condition(f)?;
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
                    self.condition(f)?;
                }
                self.scopes.pop();
                self.returning(row, returning)
            }
            Statement::Delete { with, table, alias, from, filter, returning } => {
                self.with(with)?;
                let t = self.changeable(table)?;
                let row = visible(t, &alias.as_ref().unwrap_or(table).s);
                self.scopes.push(Scope { tables: vec![row.clone()], ..Scope::default() });
                self.sources(from)?;
                if let Some(f) = filter {
                    self.condition(f)?;
                }
                self.scopes.pop();
                self.returning(row, returning)
            }
            _ => Err(Problem {
                at: At::default(),
                msg: match self.schema.steps.is_empty() {
                    true => "tables can change only in the schema file".into(),
                    false => "tables can change only in a migration".into(),
                },
                note: Some(match self.schema.steps.is_empty() {
                    true => "add the statement at its end".into(),
                    false => "`luajoon migrate add <what it does>` makes a file for the statement".into(),
                }),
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
        let got = self.value(e, Some(c.value.stored()))?;
        self.storable(c, got, e.at)
    }

    fn storable(&self, c: &Column, got: Value, at: At) -> Res<()> {
        if c.generated {
            let how = if c.numbered { "numbered by Postgres" } else { "worked out from other columns" };
            return problem(at, format!("`{}` is {how}, so it can't be set", c.name));
        }
        // SQLite's keys take null for the next number.
        if got.kind == Kind::Null && !c.value.null && (!c.optional() || self.postgres()) {
            return problem(at, format!("`{}` can't be null", c.name));
        }
        let text = got.kind == Kind::Str && c.value.kind == Kind::Date;
        if !self.fits(got, c.value) || text {
            let holds = if c.value.list { "holds lists" } else { c.value.kind.holds() };
            let msg = format!("`{}` {holds}, and this is {}", c.name, got.name());
            return Err(Problem { at, msg, note: self.about_times(c.value.kind, got.kind), unknown: false });
        }
        if (got.kind, c.value.kind) == (Kind::Num, Kind::Int) {
            // SQLite would keep the fraction, and Postgres round it.
            let msg = format!("`{}` {}, and this may have a fraction", c.name, c.value.kind.holds());
            let as_int = if self.postgres() { "BIGINT" } else { "INTEGER" };
            let note = Some(format!("write `CAST(... AS {as_int})` around it, or `round(...)`"));
            return Err(Problem { at, msg, note, unknown: false });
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
            .filter(|c| !c.optional() && !c.generated && !targets.iter().any(|o| o.name == c.name))
            .map(|c| format!("`{}`", c.name))
            .collect();
        if !missing.is_empty() {
            let msg = format!("a row of `{}` needs {}", t.name, missing.join(" and "));
            let numbered = t.columns.iter().find(|c| c.key && c.value.kind == Kind::Int && !c.optional());
            let note = numbered.filter(|c| self.postgres() && !targets.iter().any(|o| o.name == c.name));
            let note = note.map(|c| {
                format!(
                    "Postgres numbers it by itself if it is `{} BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY`",
                    c.name
                )
            });
            return Err(Problem { at: table.at, msg, note, unknown: false });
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
        let wants: Vec<Value> = targets.iter().map(|c| c.value.stored()).collect();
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
                if !self.fits(a.value, b.value) {
                    let (x, y) = (b.value.name(), a.value.name());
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
            let bare = matches!(&e.kind, ExprKind::Col(None, c) if aliases.iter().any(|(n, _)| c.is(n)))
                || matches!(&e.kind, ExprKind::Num(_));
            if !bare {
                // Postgres knows the names of results only by themselves.
                let aliases = if self.postgres() { Vec::new() } else { aliases.clone() };
                self.scopes.push(Scope { aliases, ..last.clone() });
                self.value(e, None)?;
                let scope = self.scopes.pop().expect("a scope");
                if let (true, [Core::Select(b)]) = (self.postgres(), s.cores.as_slice()) {
                    self.grouped(b, &scope, e)?;
                    let shown = |c: &Col| matches!(c, Col::Star(..)) || matches!(c, Col::Expr(x, _) if alike(x, e));
                    if matches!(b.distinct, Distinct::Yes) && !b.cols.iter().any(shown) {
                        return problem(e.at, "with `DISTINCT`, the rows can be ordered only by their columns");
                    }
                }
            }
        }
        for e in &s.limit {
            self.scopes.push(Scope::default());
            let got = self.value(e, Some(Value::new(Kind::Int, false)))?;
            self.scopes.pop();
            self.need(got, Kind::Int, e.at, "a limit")?;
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
                    out[i].value = self.unite(out[i].value, value, e.at)?;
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
        let aliases: Vec<_> = aliases.collect();
        if !self.postgres() {
            self.scope().aliases = aliases.clone();
        }
        if let Some(h) = &b.having {
            self.condition(h)?;
        }
        let used = self.scope().clone();
        if self.postgres() {
            for e in b.cols.iter().filter_map(|c| if let Col::Expr(e, _) = c { Some(e) } else { None }) {
                self.grouped(b, &used, e)?;
            }
            b.having.iter().try_for_each(|h| self.grouped(b, &used, h))?;
        }
        self.scope().aggregates = false;
        if let Some(f) = &b.filter {
            self.condition(f)?;
        }
        self.scope().aliases = aliases;
        for g in &b.group {
            self.value(g, None)?;
        }
        if let Distinct::On(all) = &b.distinct {
            all.iter().try_for_each(|e| self.value(e, None).map(|_| ()))?;
        }
        Ok(out)
    }

    /// Complain about a column that has many values in a group. SQLite picks one of them.
    fn grouped(&self, b: &Body, scope: &Scope, e: &Expr) -> Res<()> {
        if !scope.aggregated && b.group.is_empty() && b.having.is_none() {
            return Ok(());
        }
        // The key of a table stands for its other columns.
        let mut whole: Vec<&str> = Vec::new();
        for t in &scope.tables {
            let Some(table) = t.table.as_ref().and_then(|n| self.schema.table(n)) else { continue };
            let by = |c: &str| {
                b.group.iter().any(
                    |g| matches!(&g.kind, ExprKind::Col(s, x) if x.is(c) && s.as_ref().is_none_or(|s| s.is(&t.name))),
                )
            };
            let mut keys = table.columns.iter().filter(|c| c.key).peekable();
            if keys.peek().is_some() && keys.all(|c| by(&c.name)) {
                whole.push(&t.name);
            }
        }
        // `GROUP BY 1` and `GROUP BY name` can mean results.
        let mut group: Vec<&Expr> = b.group.iter().collect();
        for g in &b.group {
            let shown = match &g.kind {
                ExprKind::Num(n) => n.parse::<usize>().ok().and_then(|n| b.cols.get(n.wrapping_sub(1))),
                ExprKind::Col(None, n) => b.cols.iter().find(|c| matches!(c, Col::Expr(_, Some(a)) if n.is(&a.s))),
                _ => None,
            };
            group.extend(shown.and_then(|c| if let Col::Expr(e, _) = c { Some(e) } else { None }));
        }
        let mut found = None;
        ungrouped(e, &group, &mut |table, name| {
            let owner = scope.tables.iter().find(|t| match table {
                Some(n) => n.is(&t.name),
                None => t.columns.iter().any(|(c, _)| name.is(c)),
            });
            // Others belong to a query around this one.
            if let Some(owner) = owner.filter(|t| !whole.contains(&t.name.as_str())) {
                found.get_or_insert((name.clone(), owner.name.clone()));
            }
        });
        match found {
            Some((name, _)) => {
                let msg = format!("`{}` has many values here; add it to `GROUP BY`, or choose one with `min`", name.s);
                problem(name.at, msg)
            }
            None => Ok(()),
        }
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
                From::Series(args) => {
                    let mut kind = None;
                    for a in args {
                        let v = self.value(a, kind.or(Some(Value::new(Kind::Int, false))))?;
                        kind.get_or_insert(v);
                    }
                    let name = src.alias.as_ref().map_or(String::new(), |a| a.s.clone());
                    let v = kind.unwrap_or(Value::new(Kind::Int, false)).or_null(false);
                    let columns = vec![(name.clone(), v)];
                    Visible { name, table: None, columns, merged: Vec::new(), rowid: false }
                }
                From::Select(s) if src.lateral => {
                    let cols = self.select(s)?;
                    let columns = cols.into_iter().map(|c| (c.name, c.value)).collect();
                    let name = src.alias.as_ref().map_or(String::new(), |a| a.s.clone());
                    Visible { name, table: None, columns, merged: Vec::new(), rowid: false }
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
            let exact = self.postgres();
            if let Some(old) = self.scope().tables.iter().find(|o| !o.name.is_empty() && same(&o.name, &t.name, exact))
            {
                let msg = format!("two tables are called `{}` here; rename one with `AS`", old.name);
                let at = match &src.from {
                    From::Table(n) => src.alias.as_ref().unwrap_or(n).at,
                    From::Select(s) => s.at,
                    From::Series(_) => src.alias.as_ref().map_or(At::default(), |a| a.at),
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
                self.condition(on)?;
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
                        let shown = |n: &str| table.is_some() || !t.merged.iter().any(|m| same(m, n, false));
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
                        found.push((&t.name, Value::new(Kind::Int, false), None));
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
        if self.fits(a, b) {
            return Ok(());
        }
        let msg = format!("this compares {} with {}", a.name(), b.name());
        Err(Problem { at, msg, note: self.about_times(a.kind, b.kind), unknown: false })
    }

    fn need(&self, got: Value, kind: Kind, at: At, what: &str) -> Res<()> {
        // To SQLite, dates and times are text.
        let text = kind == Kind::Str && matches!(got.kind, Kind::Date | Kind::Time) && !self.postgres();
        if self.fits(got, Value::new(kind, false)) || text {
            return Ok(());
        }
        let cast = self.postgres() && kind == Kind::Str && !got.list;
        let note = cast.then(|| "write `::text` after it".to_string());
        let msg = format!("{what} needs {}, and this is {}", kind.name(), got.name());
        Err(Problem { at, msg, note, unknown: false })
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
        let text = self.postgres() && matches!(a.kind, ExprKind::Str(_)) && !matches!(b.kind, ExprKind::Str(_));
        if matches!(a.kind, ExprKind::Str(_) | ExprKind::Call(_)) && matches!(b.kind, ExprKind::Col(..)) || text {
            let y = self.value(b, None)?;
            return Ok((self.value(a, Some(as_want(y)))?, y));
        }
        let x = self.value(a, None)?;
        let want = (!is_param(a)).then(|| as_want(x));
        Ok((x, self.value(b, want)?))
    }

    /// Two numbers to calculate with. A `?` is whole next to one that is, as in Postgres.
    fn operands(&mut self, a: &Expr, b: &Expr) -> Res<(Value, Value)> {
        let num = Value::new(Kind::Num, false);
        let near = |v: Value| if v.kind == Kind::Int { Value::new(Kind::Int, false) } else { num };
        if matches!(a.kind, ExprKind::Param(_)) {
            let y = self.value(b, Some(num))?;
            return Ok((self.value(a, Some(near(y)))?, y));
        }
        let x = self.value(a, Some(num))?;
        Ok((x, self.value(b, Some(near(x)))?))
    }

    /// The type of an expression. `want` is only a hint, for a `?`.
    fn value(&mut self, e: &Expr, want: Option<Value>) -> Res<Value> {
        let num = Some(Value::new(Kind::Num, false));
        Ok(match &e.kind {
            ExprKind::Null => Value::new(Kind::Null, true),
            ExprKind::Num(n) => Value::new(if n.parse::<i64>().is_ok() { Kind::Int } else { Kind::Num }, false),
            ExprKind::Str(text) if self.postgres() => {
                let want = want.unwrap_or(Value::new(Kind::Str, false));
                match text {
                    Some(t) if want.kind == Kind::Enum && !want.list => {
                        let all = want.texts.and_then(|i| self.schema.choices.get(i as usize));
                        if all.is_some_and(|all| !all.contains(t)) {
                            let all = all.into_iter().flatten().map(|t| format!("'{t}'")).collect::<Vec<_>>();
                            return problem(e.at, format!("this can only be {}", all.join(", ")));
                        }
                        want.or_null(false)
                    }
                    Some(t) if want.list || functions::can_be(t, want.kind) => want.or_null(false),
                    _ => Value::new(Kind::Str, false),
                }
            }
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
                let v = self.condition(x)?;
                Value::new(Kind::Bool, v.null)
            }
            ExprKind::Unary(op, x) => {
                let v = self.value(x, num)?;
                self.need(v, Kind::Num, x.at, &format!("`{op}`"))?;
                Value::new(if v.kind == Kind::Int || *op == "~" { Kind::Int } else { Kind::Num }, v.null)
            }
            ExprKind::Binary(op @ ("AND" | "OR"), a, b) => {
                let _ = op;
                let (x, y) = (self.condition(a)?, self.condition(b)?);
                Value::new(Kind::Bool, x.null || y.null)
            }
            ExprKind::Binary("IS", a, b) => {
                let (x, y) = self.pair(a, b, true)?;
                self.comparable(x, y, e.at)?;
                self.dated(x, b, y).and(self.dated(y, a, x))?;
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
                self.dated(x, b, y).and(self.dated(y, a, x))?;
                Value::new(Kind::Bool, x.null || y.null)
            }
            ExprKind::Binary("LIKE" | "ILIKE" | "GLOB" | "~" | "~*" | "!~" | "!~*", a, b) => {
                let text = Some(Value::new(Kind::Str, false));
                let (x, y) = (self.value(a, text)?, self.value(b, text)?);
                self.need(x, Kind::Str, a.at, "a pattern")?;
                self.need(y, Kind::Str, b.at, "a pattern")?;
                Value::new(Kind::Bool, x.null || y.null)
            }
            ExprKind::Binary(op, a, b) if self.postgres() => self.postgres_binary(op, a, b)?,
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
                let (x, y) = self.operands(a, b)?;
                self.need(x, Kind::Num, a.at, &format!("`{op}`"))?;
                self.need(y, Kind::Num, b.at, &format!("`{op}`"))?;
                // Dividing by zero gives null.
                let nonzero = matches!(&b.kind, ExprKind::Num(n) if n.parse::<f64>().is_ok_and(|n| n != 0.0));
                Value::new(calculated(op, x, y), x.null || y.null || matches!(*op, "/" | "%") && !nonzero)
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
                    self.dated(v, side, s)?;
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
                    self.dated(v, item, i)?;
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
                    let w = match v {
                        Some(v) => self.value(when, Some(v.compared()))?,
                        None => self.condition(when)?,
                    };
                    if let Some(v) = v {
                        self.comparable(v, w, when.at)?;
                    }
                    let t = self.value(then, want)?;
                    out = Some(match out {
                        Some(o) => self.unite(o, t, then.at)?,
                        None => t,
                    });
                }
                let rest = match other {
                    Some(o) => self.value(o, want)?,
                    None => Value::new(Kind::Null, true),
                };
                match out {
                    Some(o) => self.unite(o, rest, other.as_ref().map_or(e.at, |o| o.at))?,
                    None => rest,
                }
            }
            ExprKind::Cast(x, of) => {
                let to = self.of(of)?;
                // To Postgres, this says what the value is.
                let v = self.value(x, self.postgres().then_some(to.or_null(true)))?;
                to.or_null(v.null)
            }
            ExprKind::Any(op, x, list) => {
                let (one, v) = if matches!(x.kind, ExprKind::Param(_) | ExprKind::Str(_)) {
                    let v = self.value(list, None)?;
                    (self.value(x, Some(Value { list: false, ..v.compared() }))?, v)
                } else {
                    let one = self.value(x, None)?;
                    (one, self.value(list, Some(Value { list: true, ..one.compared() }))?)
                };
                if !v.list && !matches!(v.kind, Kind::Any | Kind::Null | Kind::Other) {
                    return problem(
                        list.at,
                        format!(
                            "{} needs a list, and this is {}",
                            if *op == "ALL" { "`ALL`".into() } else { format!("`{op} ANY`") },
                            v.name()
                        ),
                    );
                }
                self.comparable(one, Value { list: false, ..v }, x.at)?;
                Value::new(Kind::Bool, one.null || v.null)
            }
            ExprKind::List(all) => {
                let mut out = want.filter(|w| w.list && all.is_empty());
                for x in all {
                    let hint = want.filter(|w| w.list).map(|w| Value { list: false, ..w }).or(out);
                    let v = self.value(x, hint)?;
                    out = Some(out.map_or(Ok(v), |o| self.unite(o, v, x.at))?);
                }
                let Some(one) = out else { return problem(e.at, "write what this holds, as in `ARRAY[]::text[]`") };
                Value { list: true, ..one.or_null(false) }
            }
            ExprKind::Item(x, index) => {
                let v = self.value(x, None)?;
                let i = self.value(index, Some(Value::new(Kind::Int, false)))?;
                self.need(i, Kind::Int, index.at, "the position in a list")?;
                if !v.list {
                    return problem(x.at, format!("only a list has positions, and this is {}", v.name()));
                }
                Value { list: false, ..v.or_null(true) }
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
        let aggregates = functions::aggregates(self.schema.dialect);
        let aggregate = aggregates.contains(&name.as_str()) || matches!(&*name, "min" | "max") && c.args.len() == 1;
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
        if self.postgres() && !WINDOWS.contains(&name.as_str()) {
            return self.postgres_call(c, want, aggregate);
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
        let whole = Value::new(Kind::Int, false);
        let hint = |i: usize| match &*name {
            "ntile" | "char" => Some(whole),
            "round" if i == 1 => Some(whole),
            "sum" | "total" | "avg" | "abs" | "round" | "pow" | "power" | "mod" | "sign" | "ceil" | "ceiling"
            | "floor" | "sqrt" | "exp" | "ln" | "log" | "log10" | "log2" | "trunc" => Some(number),
            "length" | "octet_length" | "lower" | "upper" | "trim" | "ltrim" | "rtrim" | "replace" | "instr"
            | "date" | "time" | "datetime" | "julianday" | "unixepoch" | "strftime" | "like" | "glob" | "unicode" => {
                Some(text)
            }
            "substr" | "substring" => Some(if i == 0 { text } else { whole }),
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
            if let Some(h) = h.filter(|h| *h == number || *h == whole) {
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
            "count" | "random" | "changes" | "total_changes" | "last_insert_rowid" => whole,
            "row_number" | "rank" | "dense_rank" | "ntile" => whole,
            "total" | "pi" | "percent_rank" | "cume_dist" => number,
            "sum" if matches!(first.kind, Kind::Int | Kind::Bool) => Value::new(Kind::Int, null || none),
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
                if args.windows(2).any(|w| !self.fits(w[0], w[1])) {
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
            "length" | "octet_length" | "instr" | "sign" | "ceil" | "ceiling" | "floor" | "trunc" => {
                Value::new(Kind::Int, null)
            }
            "round" if args.len() == 1 => Value::new(Kind::Int, null),
            "abs" if first.kind == Kind::Int => Value::new(Kind::Int, null),
            "abs" | "round" => Value::new(Kind::Num, null),
            // These give null for what they can't work out.
            "unicode" => Value::new(Kind::Int, true),
            "pow" | "power" | "mod" | "sqrt" | "exp" | "ln" | "log" | "log10" | "log2" => Value::new(Kind::Num, true),
            "julianday" => Value::new(Kind::Num, !clock(c)),
            "unixepoch" => Value::new(Kind::Int, !clock(c)),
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

    // Postgres ---------------------------------------------------------------------------

    /// Operators that aren't the same in Postgres.
    fn postgres_binary(&mut self, op: &'static str, a: &Expr, b: &Expr) -> Res<Value> {
        let param = |e: &Expr| matches!(e.kind, ExprKind::Param(_));
        let hint = match op {
            "||" => Some(Value::new(Kind::Str, false)),
            "+" | "-" | "*" | "/" | "%" | "^" | "&" | "|" | "#" | "<<" | ">>" => Some(Value::new(Kind::Num, false)),
            _ => None,
        };
        // The side that says more comes first.
        let (x, y) = if param(a) || matches!(a.kind, ExprKind::Str(_)) {
            let y = self.value(b, hint)?;
            let like = if op == "||" && !y.list && y.kind != Kind::Json { hint } else { Some(y.compared()) };
            (self.value(a, like)?, y)
        } else {
            let x = self.value(a, None)?;
            let like = match op {
                "->" | "->>" => {
                    let place = matches!(b.kind, ExprKind::Num(_));
                    Some(Value::new(if place { Kind::Int } else { Kind::Str }, false))
                }
                "#>" | "#>>" => Some(Value { list: true, ..Value::new(Kind::Str, false) }),
                "||" if !x.list && x.kind != Kind::Json => hint,
                _ => Some(x.compared()),
            };
            (x, self.value(b, like)?)
        };
        let null = x.null || y.null;
        let at = a.at.to(b.at);
        let wrong = || problem(at, format!("`{op}` doesn't work with {} and {}", x.name(), y.name()));
        let is = |v: Value, k: Kind| !v.list && matches!(v.kind, Kind::Any | Kind::Null) || !v.list && v.kind == k;
        let is_number = |v: Value| is(v, Kind::Num) || is(v, Kind::Int);
        if matches!(op, "+" | "-") {
            let date = |v: Value| matches!(v.kind, Kind::Date | Kind::Time | Kind::Interval);
            if param(a) && date(y) || param(b) && date(x) {
                let msg = "Postgres can't tell what type the value has; write it, as in `?::interval`";
                return problem(if param(a) { a.at } else { b.at }, msg);
            }
        }
        for (list, e) in [(x, b), (y, a)] {
            let one = |t: &str| !t.trim_start().starts_with('{');
            if op == "||" && list.list && matches!(&e.kind, ExprKind::Str(Some(t)) if one(t)) {
                return problem(e.at, "Postgres takes this text for a list; write `::text` after it for one item");
            }
        }
        Ok(match op {
            "+" | "-" if !x.list && !y.list => match functions::sum(op, x, y) {
                Some(kind) => Value::new(kind, null),
                None => return wrong(),
            },
            "*" | "/" if x.kind == Kind::Interval && is_number(y) => Value::new(Kind::Interval, null),
            "*" if y.kind == Kind::Interval && is_number(x) => Value::new(Kind::Interval, null),
            "*" | "/" | "%" | "^" | "&" | "|" | "#" | "<<" | ">>" => {
                self.need(x, Kind::Num, a.at, &format!("`{op}`"))?;
                self.need(y, Kind::Num, b.at, &format!("`{op}`"))?;
                Value::new(calculated(op, x, y), null)
            }
            "||" if x.list || y.list => {
                let one = if x.list { x } else { y };
                if !Value::fits_item(x, y) {
                    return wrong();
                }
                Value { list: true, ..one.or_null(null) }
            }
            "||" if x.kind == Kind::Json && y.kind == Kind::Json => Value::new(Kind::Json, null),
            "||" if x.kind == Kind::Other && y.kind == Kind::Other => Value::new(Kind::Other, null),
            // One side has to be a text, and the other then becomes one.
            "||" if is(x, Kind::Str) || is(y, Kind::Str) => Value::new(Kind::Str, null),
            "->" | "->>" | "#>" | "#>>" if is(x, Kind::Json) => {
                Value::new(if op.ends_with(">>") { Kind::Str } else { Kind::Json }, true)
            }
            "@>" | "<@" | "&&" if self.fits(x, y) && (x.list || matches!(x.kind, Kind::Json | Kind::Other)) => {
                Value::new(Kind::Bool, null)
            }
            "@@" if x.kind == Kind::Other && y.kind == Kind::Other => Value::new(Kind::Bool, null),
            _ => return wrong(),
        })
    }

    fn postgres_call(&mut self, c: &Call, want: Option<Value>, aggregate: bool) -> Res<Value> {
        let name = c.name.s.as_str();
        let at = c.name.at;
        let count = |takes: &str| problem(at, format!("`{name}` takes {takes}, found {}", c.args.len()));
        if !aggregate && c.over.is_some() {
            return problem(at, format!("`OVER` doesn't work with `{name}`"));
        }
        if matches!(name, "coalesce" | "greatest" | "least" | "nullif") {
            if c.args.is_empty() || name == "nullif" && c.args.len() != 2 {
                return count(if name == "nullif" { "2 arguments" } else { "at least 1 argument" });
            }
            // Whichever has a type says what the others are.
            let plain = |e: &&Expr| !matches!(e.kind, ExprKind::Param(_) | ExprKind::Str(_) | ExprKind::Null);
            let known = match c.args.iter().find(plain) {
                Some(e) => Some(self.value(e, None)?),
                None => want.or(c
                    .args
                    .iter()
                    .any(|e| matches!(e.kind, ExprKind::Str(_)))
                    .then(|| Value::new(Kind::Str, false))),
            };
            let mut out: Option<Value> = None;
            let mut nulls = Vec::new();
            for e in &c.args {
                let v = self.value(e, known.map(|k| k.or_null(true)))?;
                nulls.push(v.null);
                out = Some(out.map_or(Ok(v), |o| self.unite(o, v, e.at))?);
            }
            let out = out.expect("an argument");
            if name == "nullif" {
                return Ok(self.value(&c.args[0], known)?.or_null(true));
            }
            return Ok(out.or_null(nulls.iter().all(|n| *n)));
        }
        let Some(f) = functions::find(name).filter(|_| !aggregate) else {
            if aggregate {
                return self.postgres_aggregate(c);
            }
            if let Some(help) = functions::instead(name) {
                let msg = format!("Postgres has no `{name}`");
                return Err(Problem { at, msg, note: Some(help.into()), unknown: false });
            }
            return unknown(at, &format!("the function `{name}`"));
        };
        if c.args.len() < f.least || c.args.len() > f.args.len() && !f.many {
            let (least, most) = (f.least, f.args.len());
            let s = if most == 1 { "" } else { "s" };
            return match (f.many, least == most) {
                (true, _) => count(&format!("at least {least}")),
                (_, true) => count(&format!("{least} argument{s}")),
                _ => count(&format!("{least} to {most} arguments")),
            };
        }
        let mut args: Vec<Value> = Vec::new();
        for (i, e) in c.args.iter().enumerate() {
            let kind = f.args.get(i).or(f.args.last()).copied().unwrap_or(Arg::Any);
            let hint = match kind {
                Arg::Is(k) => Some(Value::new(k, false)),
                Arg::Texts => Some(Value { list: true, ..Value::new(Kind::Str, false) }),
                Arg::Item => args.first().map(|v| Value { list: false, ..v.compared() }),
                // A text without a type stays one here.
                Arg::Any => matches!(e.kind, ExprKind::Str(_)).then(|| Value::new(Kind::Str, false)),
            };
            let v = self.value(e, hint)?;
            if let Arg::Is(k) = kind {
                // Dates become times by themselves.
                self.need(v, k, e.at, &format!("`{name}`"))?;
            }
            args.push(v);
        }
        let null = match f.null {
            Null::Strict => args.iter().any(|a| a.null),
            Null::Never => false,
            Null::Maybe => true,
        };
        let mut out = match f.gives {
            Some(kind) => Value::new(kind, null),
            None => args.first().copied().unwrap_or(Value::new(Kind::Any, true)).or_null(null),
        };
        if matches!(name, "round" | "trunc") && args.len() == 1 {
            out.kind = Kind::Int;
        }
        out.small = false;
        out.list |= functions::gives_texts(name);
        Ok(out)
    }

    /// Functions that work on many rows.
    fn postgres_aggregate(&mut self, c: &Call) -> Res<Value> {
        let name = c.name.s.as_str();
        let two = matches!(name, "string_agg" | "json_object_agg" | "jsonb_object_agg");
        let wanted = if c.star { 0 } else { 1 + usize::from(two) };
        if c.args.len() != wanted {
            let s = if wanted == 1 { "" } else { "s" };
            return problem(c.name.at, format!("`{name}` takes {wanted} argument{s}, found {}", c.args.len()));
        }
        // Inside one of these, another makes no sense.
        let outer = self.scope().aggregates;
        if c.over.is_none() {
            self.scope().aggregates = false;
            self.scope().aggregated = true;
        }
        let kind = match name {
            "sum" | "avg" | "stddev" | "variance" => Some(Kind::Num),
            "string_agg" => Some(Kind::Str),
            "bool_and" | "bool_or" | "every" => Some(Kind::Bool),
            _ => None,
        };
        let mut args = Vec::new();
        for e in &c.args {
            let v = self.value(e, kind.map(|k| Value::new(k, false)))?;
            if let Some(k) = kind.filter(|_| !(matches!(name, "sum" | "avg") && v.kind == Kind::Interval)) {
                self.need(v, k, e.at, &format!("`{name}`"))?;
            }
            if matches!(name, "min" | "max") && matches!(v.kind, Kind::Bool | Kind::Json | Kind::Uuid | Kind::Bytes) {
                return problem(e.at, format!("`{name}` can't order {}", v.name()));
            }
            args.push(v);
        }
        if let Some(f) = &c.filter {
            self.condition(f)?;
        }
        self.scope().aggregates = outer;
        for e in c.over.iter().flatten() {
            self.value(e, None)?;
        }
        // Without a group, or with a filter, there may be no rows at all.
        let none = !(self.scope().grouped || c.over.is_some()) || c.filter.is_some();
        let null = none || args.first().is_some_and(|a| a.null);
        Ok(match (name, args.first()) {
            ("count", _) => Value::new(Kind::Int, false),
            ("json_agg" | "jsonb_agg" | "json_object_agg" | "jsonb_object_agg", _) => Value::new(Kind::Json, none),
            ("array_agg", Some(a)) => {
                if a.null {
                    return Err(Problem {
                        at: c.args[0].at,
                        msg: "a list can't hold null, and this can be".into(),
                        note: Some(
                            "leave those out with `WHERE ... IS NOT NULL`, or give another value with `coalesce`"
                                .into(),
                        ),
                        unknown: false,
                    });
                }
                Value { list: true, ..a.or_null(none) }
            }
            ("avg", Some(a)) if a.kind == Kind::Int => Value::new(Kind::Num, null),
            // The sum of a small type can be larger.
            ("sum" | "avg" | "min" | "max", Some(a)) => a.or_null(null).stored(),
            _ => Value::new(kind.unwrap_or(Kind::Num), null),
        })
    }

    // Dates and times ----------------------------------------------------------------------

    /// Complain about a text written next to a date that can't be one.
    fn dated(&self, date: Value, text: &Expr, value: Value) -> Res<()> {
        if date.kind != Kind::Date || value.kind != Kind::Str || !matches!(text.kind, ExprKind::Str(_)) {
            return Ok(());
        }
        let msg = "this text isn't a date".to_string();
        Err(Problem { at: text.at, msg, note: self.about_times(Kind::Date, Kind::Str), unknown: false })
    }

    /// What to write instead of a text next to a date or time.
    fn about_times(&self, a: Kind, b: Kind) -> Option<String> {
        let text = [a, b].contains(&Kind::Str);
        let date = [a, b].contains(&Kind::Date);
        let time = [a, b].contains(&Kind::Time);
        if self.postgres() {
            let help = "write a `?`, `now()`, `current_date`, or a text such as '2026-12-24'";
            return (text && (date || time)).then(|| help.into());
        }
        if time && (text || date) {
            let help = format!("write a `?`, or `strftime('{TIME_FORMAT}', 'now')`, which sorts like the times here");
            let day = "`date(...)` gives the day of a time, in UTC";
            return Some(if date { format!("{day}; or {help}") } else { help });
        }
        (text && date).then(|| "write a `?`, `date('now')`, or a text such as '2026-12-24'".into())
    }
}

/// Whether calculating with these gives whole numbers, as dividing them does in SQL.
fn calculated(op: &str, x: Value, y: Value) -> Kind {
    let whole = x.kind == Kind::Int && y.kind == Kind::Int && op != "^";
    if whole || matches!(op, "&" | "|" | "#" | "<<" | ">>") {
        Kind::Int
    } else {
        Kind::Num
    }
}

/// How SQLite writes a `Time`.
const TIME_FORMAT: &str = "%Y-%m-%dT%H:%M:%fZ";

/// Whether a text has digits where `form` has zeros, and is the same otherwise.
pub fn looks_like(text: &str, form: &str) -> bool {
    text.len() == form.len() && text.bytes().zip(form.bytes()).all(|(t, f)| t == f || f == b'0' && t.is_ascii_digit())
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
            if c.over.is_none() && ["count", "sum", "total", "avg", "min", "max", "group_concat", "string_agg", "json_agg", "jsonb_agg"].iter().any(|n| c.name.is(n))
                && (c.star || c.args.len() == 1))
    };
    s.limit.is_empty() && b.group.is_empty() && b.having.is_none() && b.cols.iter().all(counts)
}
