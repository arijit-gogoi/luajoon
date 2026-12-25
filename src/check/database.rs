//! `database Notes from "schema.sql"`: a service whose SQL is checked against
//! the tables in that file. `src/sql/` understands the SQL; this gives it types.

use std::rc::Rc;

use super::decls::plural;
use super::expr::{describe, unwrap_parens, Value as Known};
use super::{Checker, Origin, QueryFact, TypeDef};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::emit::lua_string;
use crate::lexer::unquote;
use crate::sql::{check, Checked, Kind, Schema, Value};
use crate::types::*;

/// Members that take SQL. They are part of the language, not functions.
const CHECKED: [&str; 3] = ["query", "first", "execute"];

fn lua_type(world: &Checker, v: Value, schema: &Schema) -> Ty {
    let of_time = |name: &str| match world.modules.get("luajoon.time").and_then(|m| m.types.get(name)) {
        Some(TypeDef::Record(id)) => Ty::Rec(*id, Vec::new()),
        _ => Ty::Bad,
    };
    let t = match v.kind {
        Kind::Date => of_time("Date"),
        Kind::Time => of_time("Time"),
        Kind::Str if v.texts.is_some() => {
            let texts = v.texts.and_then(|i| schema.choices.get(i as usize));
            Ty::Texts(texts.into_iter().flatten().cloned().collect())
        }
        Kind::Num => Ty::Num,
        Kind::Str => Ty::Str,
        Kind::Bool => Ty::Bool,
        Kind::Any | Kind::Null => Ty::Unknown,
    };
    if v.null {
        t.opt()
    } else {
        t
    }
}

impl Checker<'_> {
    pub(super) fn declare_database(&mut self, id: u32, db: &DatabaseDecl) {
        let name = self.world.services[id as usize].name.clone();
        let library = |c: &Self, name: &str| c.modules.get("luajoon.sqlite")?.values.get(name).cloned();
        let service = self.modules.get("luajoon.sqlite").and_then(|m| m.types.get("Sqlite"));
        let member = |c: &Self, name: &str| match service {
            Some(TypeDef::Service(id)) => c.world.services[*id as usize].field(name).cloned(),
            _ => None,
        };
        let mut fields = Vec::new();
        for (name, like) in [("transaction", "transaction"), ("unchecked", "query")] {
            fields.push((name.to_string(), member(self, like).unwrap_or(Ty::Bad)));
        }
        if let Some(TypeDef::Service(id)) = service {
            let same = FnTy {
                generics: Vec::new(),
                params: Vec::new(),
                variadic: None,
                rets: vec![Ty::Svc(*id)],
                eff: Eff::default(),
            };
            fields.push(("sqlite".to_string(), Ty::Fn(Rc::new(same))));
        }
        let mut statics = Vec::new();
        if let Some(Ty::Fn(f)) = library(self, "open") {
            statics.push(("open".to_string(), Ty::Fn(Rc::new(FnTy { rets: vec![Ty::Svc(id)], ..(*f).clone() }))));
        }
        let decl = &mut self.world.services[id as usize];
        decl.fields = fields;
        decl.statics = statics;
        // With errors in the file, an empty schema marks the service, and nothing
        // about its SQL is reported.
        decl.schema = Some(db.schema.clone().unwrap_or_default());
        let statements = decl.schema.iter().flat_map(|s| &s.statements).map(|s| lua_string(s));
        let args = format!("\"{}\", {{ {} }}", decl.tag(), statements.collect::<Vec<_>>().join(", "));
        self.notes.made.push((name, "database", args));
    }

    /// Members of a database that aren't ordinary members of a service.
    pub(super) fn database_member(&mut self, id: u32, base: &Expr, name: &Name) -> Option<Ty> {
        let decl = &self.world.services[id as usize];
        decl.schema.as_ref()?;
        if let Some((_, t)) = decl.statics.iter().find(|(n, _)| *n == name.s) {
            let t = t.clone();
            self.find_type_at(&Name { s: describe(base), span: base.span });
            self.mark_field(name, &t);
            return Some(t);
        }
        if CHECKED.contains(&name.s.as_str()) {
            let d = Diag::new(name.span, format!("`{}` can only be called, with the SQL written there", name.s));
            self.report(d.note("the SQL gives it its type; wrap the call in a function to pass it on"));
            return Some(Ty::Bad);
        }
        None
    }

    /// Check a call such as `Notes.query("SELECT ...", id)`. `None` for others.
    pub(super) fn database_call(&mut self, e: &Expr, f: &Expr, args: &[Expr], want: Option<&Ty>) -> Option<Vec<Ty>> {
        let ExprKind::Field(base, member) = &f.kind else { return None };
        let ExprKind::Name(n) = &base.kind else { return None };
        if matches!(self.lookup(n), Some(Known::Var(_))) || !CHECKED.contains(&member.s.as_str()) {
            return None;
        }
        let Some(TypeDef::Service(id)) = self.find_type(n) else { return None };
        let decl = self.world.services[id as usize].clone();
        let schema = decl.schema.clone()?;

        self.find_type_at(&Name { s: n.clone(), span: base.span });
        self.notes.services.insert(base.id, decl.tag());
        let errs = self.library_error("luajoon.sqlite", "SqliteError").into_iter().collect();
        let eff = Eff { errs, svcs: Set::from([id]), ..Eff::default() }.normal();
        self.acc.add(&eff, &Origin { span: f.span, callee: Some(describe(f)) });

        let checked = self.query(e, member, args, &schema, (decl.module, decl.name));
        let params = checked.as_ref().map(|c| c.params.clone()).unwrap_or_default();
        for (i, arg) in args.iter().enumerate().skip(1) {
            match params.get(i - 1) {
                Some(p) => self.expect(arg, &lua_type(self, *p, &schema)),
                None => drop(self.check(arg, None)),
            }
        }
        let Some(checked) = checked else { return Some(vec![Ty::Bad]) };
        if args.len() - 1 != params.len() {
            let (n, given) = (params.len(), args.len() - 1);
            let msg = format!(
                "the SQL has {n} `?`, but {given} value{} follow{} it",
                plural(given),
                if given == 1 { "s" } else { "" }
            );
            self.error(args[0].span, msg);
        }
        let rows = checked.rows.unwrap_or_default();
        let mut columns: Vec<String> = rows
            .iter()
            .filter_map(|(n, v)| match v.kind {
                Kind::Bool => Some(format!("\"{n}\"")),
                Kind::Date => Some(format!("[\"{n}\"] = \"date\"")),
                Kind::Time => Some(format!("[\"{n}\"] = \"time\"")),
                _ => None,
            })
            .collect();
        if member.s == "execute" {
            self.notes.queries.insert(e.id, columns);
            return Some(vec![Ty::Num]);
        }
        let first = member.s == "first";
        let wanted = want.map(|w| self.shallow(w).non_nil()).map(|w| self.shallow(&w));
        let wanted = match wanted {
            Some(Ty::Array(t)) if !first => Some(self.shallow(&t)),
            t if first => t,
            _ => None,
        };
        let row = match wanted {
            Some(t @ Ty::Rec(..)) => self.row_as(&t, &rows, &schema, args[0].span, &mut columns),
            _ => {
                let fields = rows.into_iter().map(|(n, v)| (n, lua_type(self, v, &schema))).collect();
                self.world.shape(fields)
            }
        };
        self.notes.queries.insert(e.id, columns);
        Some(vec![if first { row.opt() } else { row.array() }])
    }

    /// Check the SQL of a call. `None` after an error.
    fn query(
        &mut self,
        e: &Expr,
        member: &Name,
        args: &[Expr],
        schema: &Schema,
        database: (String, String),
    ) -> Option<Checked> {
        let Some(first) = args.first() else {
            self.error(e.span, format!("`{}` needs the SQL to run", member.s));
            return None;
        };
        let literal = unwrap_parens(first);
        let ExprKind::Str(raw) = &literal.kind else {
            self.check(first, None);
            let d = Diag::new(first.span, "the SQL must be written here, as one string, so that it can be checked");
            self.report(d.note("put `?` where a value goes; `unchecked` runs any SQL, and gives rows without types"));
            return None;
        };
        if schema.statements.is_empty() {
            return None;
        }
        let (sql, places) = unquote(raw);
        let (at, msg, note) = match check(schema, &sql) {
            Ok(c) => match (member.s.as_str(), &c.rows) {
                ("execute", Some(_)) => {
                    let note = "use `query` for all rows, or `first` for one".to_string();
                    (Default::default(), "`execute` is for changes, and this gives rows".to_string(), Some(note))
                }
                ("query" | "first", None) => {
                    let note = "use `execute`, or add `RETURNING` for the changed rows".to_string();
                    (Default::default(), "this gives no rows".to_string(), Some(note))
                }
                _ => {
                    if self.muted == 0 {
                        let uses = c.uses.clone();
                        self.facts.queries.push(QueryFact { span: e.span, sql, database, uses });
                    }
                    return Some(c);
                }
            },
            Err(p) if p.unknown => {
                (p.at, p.msg, Some("`unchecked` runs any SQL, and gives rows without types".to_string()))
            }
            Err(p) => (p.at, p.msg, p.note),
        };
        let mut span = literal.span;
        if at != Default::default() {
            let (start, end) = (places[at.start.min(sql.len())], places[at.end.min(sql.len())]);
            let line = span.line + raw[..start].matches('\n').count() as u32;
            span = Span { start: span.start + start as u32, end: span.start + end.max(start + 1) as u32, line };
        }
        let mut d = Diag::new(span, msg);
        d.notes.extend(note.map(|n| (None, n)));
        self.report(d);
        None
    }

    /// Check that rows can be used as a record. Adds what to convert to `columns`.
    fn row_as(&mut self, t: &Ty, rows: &[(String, Value)], schema: &Schema, at: Span, columns: &mut Vec<String>) -> Ty {
        let Ty::Rec(id, args) = t else { return Ty::Bad };
        let decl = self.world.records[*id as usize].clone();
        let types = Subst::for_generics(&decl.generics, args);
        for (name, field) in &decl.fields {
            if let (0, Some(place)) = (self.muted, decl.places.get(name)) {
                self.facts.rows.push((at, (decl.module.clone(), *place)));
            }
            let field = self.apply(&types.ty(field));
            let msg = match rows.iter().find(|(n, _)| n == name) {
                None if field.accepts_nil() => continue,
                None => format!("`{}` needs the field `{name}`, and the rows have no such column", decl.name),
                Some((_, v)) => {
                    let got = lua_type(self, *v, schema);
                    if self.sub(&got, &field).is_ok() {
                        continue;
                    }
                    // A text that the field's type can read.
                    let inner = field.non_nil();
                    let texts = matches!(&inner, Ty::Rec(id, _) if self.world.records[*id as usize].derives("Text"));
                    if v.kind == Kind::Str
                        && (texts || self.time_kind(&inner).is_some())
                        && (!v.null || field.accepts_nil())
                    {
                        columns.push(format!("[\"{name}\"] = {}", self.describe_type(&inner)));
                        continue;
                    }
                    let (got, want) = (self.world.show(&got), self.world.show(&field));
                    format!("`{name}` of `{}` is `{want}`, but in these rows it is `{got}`", decl.name)
                }
            };
            self.error(at, msg);
        }
        t.clone()
    }
}
