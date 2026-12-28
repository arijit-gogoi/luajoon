//! `Blog.admin(req, { ... })`: pages to look at and change the rows of a `database`. This tells
//! the runtime about the tables, and `runtime/luajoon/admin.lua` makes the pages.

use std::collections::BTreeSet;
use std::rc::Rc;

use super::{Checker, TypeDef};
use crate::emit::lua_string;
use crate::sql::{Column, Dialect, Kind, Schema};
use crate::types::*;

/// What the name of a column says about showing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Secrecy {
    Open,
    /// Hidden, unless the program shows it.
    Hidden,
    /// Never shown.
    Password,
}

/// The words of a name: `apiKey` and `api_key` are `api` and `key`.
fn words(name: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut small = false;
    for c in name.chars() {
        if !c.is_alphanumeric() || (c.is_uppercase() && small) {
            out.push(String::new());
        }
        small = c.is_lowercase() || c.is_numeric();
        if let Some(last) = out.last_mut().filter(|_| c.is_alphanumeric()) {
            last.extend(c.to_lowercase());
        }
    }
    out.retain(|w| !w.is_empty());
    out
}

/// It hides rather too much, since the program can show the rest.
fn secrecy(name: &str, kind: Kind) -> Secrecy {
    // Such as `password_changed_at` and `has_token`.
    if matches!(kind, Kind::Bool | Kind::Date | Kind::Time | Kind::Interval) {
        return Secrecy::Open;
    }
    let words = words(name);
    let has = |all: &[&str]| words.iter().any(|w| all.contains(&w.as_str()));
    let joined = words.concat();
    let password = ["password", "passwd", "passphrase", "passcode"].iter().any(|p| joined.contains(p));
    if password || has(&["pw", "pwd"]) {
        return Secrecy::Password;
    }
    let few = ["pin", "otp", "totp", "cvv", "cvc"];
    let many = ["pass", "hash", "digest", "salt", "secret", "secrets", "token", "tokens", "credential", "credentials"];
    let key = ["apikey", "privatekey", "secretkey", "accesskey", "signingkey"].iter().any(|k| joined.contains(k));
    // A number with such a name mostly counts them.
    if has(&few) || !matches!(kind, Kind::Num | Kind::Int) && (has(&many) || key) {
        return Secrecy::Hidden;
    }
    Secrecy::Open
}

fn kind(c: &Column, dialect: Dialect) -> &'static str {
    match c.value.kind {
        _ if c.value.list => "list",
        Kind::Num => "number",
        Kind::Int => "integer",
        Kind::Bool => "boolean",
        Kind::Date => "date",
        Kind::Time => "time",
        Kind::Uuid => "uuid",
        // SQLite has no such type, so this is text there.
        Kind::Json if dialect == Dialect::Postgres => "json",
        Kind::Bytes => "bytes",
        Kind::Str | Kind::Enum | Kind::Json | Kind::Interval => "text",
        Kind::Other | Kind::Any | Kind::Null => "other",
    }
}

fn list(all: &[String]) -> String {
    let all: Vec<String> = all.iter().map(|t| lua_string(t)).collect();
    format!("{{ {} }}", all.join(", "))
}

/// A Lua function that gives the tables, so that a program without these pages doesn't make them.
pub(super) fn tables(schema: &Schema) -> String {
    let column = |c: &Column| {
        let mut out = format!("{{ name = {}, kind = \"{}\"", lua_string(&c.name), kind(c, schema.dialect));
        let flags = [
            ("key", c.key),
            ("null", c.value.null),
            ("default", c.default),
            ("made", c.generated || c.numbered),
            ("hidden", secrecy(&c.name, c.value.kind) != Secrecy::Open),
        ];
        for (name, _) in flags.iter().filter(|(_, set)| *set) {
            out += &format!(", {name} = true");
        }
        if let Some(texts) = c.value.texts.and_then(|i| schema.choices.get(i as usize)).filter(|_| !c.value.list) {
            out += &format!(", texts = {}", list(texts));
        }
        out + " }"
    };
    let tables = schema.tables.iter().map(|t| {
        let columns: Vec<String> = t.columns.iter().map(column).collect();
        let mut out = format!("{{ name = {}, columns = {{ {} }}", lua_string(&t.name), columns.join(", "));
        if t.view {
            out += ", view = true";
        }
        // One that needs several columns stays as it is: these pages show the columns apart.
        let links = t.links.iter().filter_map(|l| match (l.from.as_slice(), l.to.as_slice()) {
            ([from], [to]) => {
                let (from, table, to) = (lua_string(from), lua_string(&l.table), lua_string(to));
                let delete = l.delete.map(|d| format!(", delete = \"{d}\"")).unwrap_or_default();
                Some(format!("{{ from = {from}, table = {table}, to = {to}{delete} }}"))
            }
            _ => None,
        });
        let links: Vec<String> = links.collect();
        format!("{out}, links = {{ {} }} }}", links.join(", "))
    });
    format!("function() return {{ {} }} end", tables.collect::<Vec<_>>().join(", "))
}

impl Checker<'_> {
    /// The type of `Blog.admin`. Its options name columns, so that a wrong one doesn't compile.
    pub(super) fn admin_type(&mut self, id: u32, schema: &Schema, errs: Set) -> Ty {
        let library = |c: &Self, module: &str, name: &str| match c.modules.get(module).and_then(|m| m.types.get(name)) {
            Some(TypeDef::Record(id)) => Ty::Rec(*id, Vec::new()),
            _ => Ty::Bad,
        };
        let named = |wanted: fn(Secrecy) -> bool| -> BTreeSet<String> {
            let all = schema.tables.iter().flat_map(|t| t.columns.iter().map(move |c| (t, c)));
            let all = all.filter(|(_, c)| wanted(secrecy(&c.name, c.value.kind)));
            all.map(|(t, c)| format!("{}.{}", t.name, c.name)).collect()
        };
        let mut fields = vec![
            ("password".to_string(), library(self, "luajoon.config", "Secret").opt()),
            ("path".into(), Ty::Str.opt()),
        ];
        for (name, columns) in [("hide", named(|s| s == Secrecy::Open)), ("show", named(|s| s == Secrecy::Hidden))] {
            if !columns.is_empty() {
                fields.push((name.to_string(), Ty::Texts(columns).array().opt()));
            }
        }
        let options = self.world.shape(fields);
        Ty::Fn(Rc::new(FnTy {
            generics: Vec::new(),
            params: vec![library(self, "luajoon.server", "Request"), options],
            variadic: None,
            rets: vec![library(self, "luajoon.server", "Response")],
            eff: Eff { errs, svcs: Set::from([id]), ..Eff::default() }.normal(),
        }))
    }
}

#[test]
fn hides_what_sounds_secret() {
    use Secrecy::*;
    for (name, kind, wanted) in [
        ("password", Kind::Str, Password),
        ("passwordHash", Kind::Str, Password),
        ("user_pw", Kind::Str, Password),
        ("password_changed_at", Kind::Time, Open),
        ("hash", Kind::Str, Hidden),
        ("reset_token", Kind::Str, Hidden),
        ("apiKey", Kind::Str, Hidden),
        ("API_KEY", Kind::Str, Hidden),
        ("tokens", Kind::Num, Open),
        ("pin", Kind::Num, Hidden),
        ("spinner", Kind::Str, Open),
        ("hashtag", Kind::Str, Open),
        ("key", Kind::Str, Open),
        ("title", Kind::Str, Open),
    ] {
        assert_eq!(secrecy(name, kind), wanted, "{name}");
    }
}

#[test]
fn describes_tables() {
    let sql = "CREATE TABLE people (id INTEGER PRIMARY KEY, name TEXT NOT NULL, password TEXT NOT NULL);
        CREATE TABLE posts (id INTEGER PRIMARY KEY, author INTEGER REFERENCES People ON DELETE CASCADE,
          state TEXT NOT NULL DEFAULT 'a' CHECK (state IN ('a', 'b')));
        ALTER TABLE people RENAME TO writers; ALTER TABLE posts RENAME COLUMN author TO writer;";
    let schema = crate::sql::read_schema(sql, Dialect::Sqlite).expect("a schema");
    let writers = r#"{ name = "writers", columns = { { name = "id", kind = "integer", key = true, default = true }, { name = "name", kind = "text" }, { name = "password", kind = "text", hidden = true } }, links = {  } }"#;
    let posts = r#"{ name = "posts", columns = { { name = "id", kind = "integer", key = true, default = true }, { name = "writer", kind = "integer", null = true }, { name = "state", kind = "text", default = true, texts = { "a", "b" } } }, links = { { from = "writer", table = "writers", to = "id", delete = "CASCADE" } } }"#;
    assert_eq!(tables(&schema), format!("function() return {{ {writers}, {posts} }} end"));
}
