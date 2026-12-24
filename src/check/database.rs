//! `database Notes from "schema.sql"`: a service whose SQL is checked against
//! the tables in that file. `src/sql/` understands the SQL; this gives it types.

use std::rc::Rc;

use super::decls::plural;
use super::expr::{describe, unwrap_parens, Value as Known};
use super::{Checker, Origin, TypeDef};
use crate::ast::*;
use crate::diag::{Diag, Span};
use crate::sql::{check, Checked, Kind, Schema, Value};
use crate::types::*;

/// Members that take SQL. They are part of the language, not functions.
const CHECKED: [&str; 3] = ["query", "first", "execute"];

fn lua_type(v: Value) -> Ty {
    let t = match v.kind {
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

/// The text of a string literal, and for each of its bytes where it is in the
/// source, counted from the start of the literal. The end is included.
fn unquote(raw: &str) -> (String, Vec<usize>) {
    let bytes = raw.as_bytes();
    let (mut out, mut places) = (Vec::new(), Vec::new());
    if bytes[0] == b'[' {
        let fence = raw[1..].find('[').unwrap_or(0) + 2;
        let first = &raw[fence..];
        // Lua drops a line break right after the brackets.
        let skip = if first.starts_with("\r\n") { 2 } else { usize::from(first.starts_with('\n')) };
        let end = raw.len() - fence;
        return (raw[fence + skip..end].to_string(), (fence + skip..=end).collect());
    }
    let end = raw.len() - 1;
    let mut at = 1;
    while at < end {
        let start = at;
        let mut put = |all: &[u8]| {
            out.extend_from_slice(all);
            places.extend(all.iter().map(|_| start));
        };
        at += 1;
        if bytes[start] != b'\\' {
            put(&bytes[start..at]);
            continue;
        }
        at += 1;
        match bytes[start + 1] {
            b'n' | b'\n' => put(b"\n"),
            b'\r' => {
                at += 1;
                put(b"\n");
            }
            b't' => put(b"\t"),
            b'r' => put(b"\r"),
            b'a' => put(b"\x07"),
            b'b' => put(b"\x08"),
            b'f' => put(b"\x0c"),
            b'v' => put(b"\x0b"),
            b'z' => at += raw[at..end].len() - raw[at..end].trim_start().len(),
            b'x' => {
                at += 2;
                put(&[u8::from_str_radix(&raw[start + 2..at], 16).unwrap_or(b'?')]);
            }
            b'u' => {
                at = start + raw[start..].find('}').unwrap_or(1) + 1;
                let c = u32::from_str_radix(&raw[start + 3..at - 1], 16).ok().and_then(char::from_u32);
                put(c.unwrap_or('?').to_string().as_bytes());
            }
            c if c.is_ascii_digit() => {
                at = start + 1 + bytes[start + 1..end].iter().take(3).take_while(|c| c.is_ascii_digit()).count();
                put(&[raw[start + 1..at].parse().unwrap_or(b'?')]);
            }
            c => put(&[c]),
        }
    }
    places.push(end);
    // Escapes can make bytes that aren't text. Only their place matters then.
    let text = String::from_utf8(out)
        .unwrap_or_else(|e| e.as_bytes().iter().map(|b| if b.is_ascii() { char::from(*b) } else { '?' }).collect());
    (text, places)
}

fn lua_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => out.extend(['\\', c]),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\000"),
            c => out.push(c),
        }
    }
    out + "\""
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

        let checked = self.query(e, member, args, &schema);
        let params = checked.as_ref().map(|c| c.params.clone()).unwrap_or_default();
        for (i, arg) in args.iter().enumerate().skip(1) {
            match params.get(i - 1) {
                Some(p) => self.expect(arg, &lua_type(*p)),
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
        let booleans = rows.iter().filter(|(_, v)| v.kind == Kind::Bool).map(|(n, _)| n.clone()).collect();
        self.notes.queries.insert(e.id, booleans);
        if member.s == "execute" {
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
            Some(t @ Ty::Rec(..)) => self.row_as(&t, &rows, args[0].span),
            _ => self.world.shape(rows.into_iter().map(|(n, v)| (n, lua_type(v))).collect()),
        };
        Some(vec![if first { row.opt() } else { row.array() }])
    }

    /// Check the SQL of a call. `None` after an error.
    fn query(&mut self, e: &Expr, member: &Name, args: &[Expr], schema: &Schema) -> Option<Checked> {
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
                _ => return Some(c),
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

    /// Check that rows can be used as a record.
    fn row_as(&mut self, t: &Ty, rows: &[(String, Value)], at: Span) -> Ty {
        let Ty::Rec(id, args) = t else { return Ty::Bad };
        let decl = self.world.records[*id as usize].clone();
        let types = Subst::for_generics(&decl.generics, args);
        for (name, field) in &decl.fields {
            let field = self.apply(&types.ty(field));
            let msg = match rows.iter().find(|(n, _)| n == name) {
                None if field.accepts_nil() => continue,
                None => format!("`{}` needs the field `{name}`, and the rows have no such column", decl.name),
                Some((_, v)) => {
                    let got = lua_type(*v);
                    if self.sub(&got, &field).is_ok() {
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
