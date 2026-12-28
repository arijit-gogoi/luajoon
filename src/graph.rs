//! What a program consists of, and what uses what. `src/impact.rs` answers
//! questions with it.
//!
//! It is made from what the checker found out, not from the text, so every use is
//! of exactly the thing it names. Programs that share files become one graph.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};

use crate::ast::{FnBody, FnDef, StatKind, TypeDeclKind};
use crate::check::{Effect, Facts, Probe, TypeDef, What};
use crate::datastar::takes;
use crate::diag::{Source, Span};
use crate::lsp::{comment_above, describe, signature};
use crate::project::{survey, Reader, Survey, Surveyed};
use crate::run::{find, is_test};
use crate::sql::{Dialect, Schema};
use crate::types::{Eff, FnTy, Ty, World};

/// Identifies a node: its file or module, `#`, and its name there.
pub type Key = String;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Function,
    Value,
    Record,
    Enum,
    /// One of an enum.
    Case,
    Interface,
    Error,
    Service,
    Type,
    Database,
    Styles,
    /// A field, or a member of a service.
    Member,
    Route,
    Table,
    Column,
    /// Code outside functions.
    Loose,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Function => "function",
            Kind::Value => "variable",
            Kind::Record => "record",
            Kind::Enum => "enum",
            Kind::Case => "case",
            Kind::Interface => "interface",
            Kind::Error => "error",
            Kind::Service => "service",
            Kind::Type => "type",
            Kind::Database => "database",
            Kind::Styles => "styles",
            Kind::Member => "member",
            Kind::Route => "route",
            Kind::Table => "table",
            Kind::Column => "column",
            Kind::Loose => "code",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Node {
    pub kind: Kind,
    /// `find`, `Links.find` or `GET /notes/:id`.
    pub name: String,
    pub module: String,
    pub file: String,
    pub line: u32,
    /// How it is declared, on one line.
    pub shown: String,
    /// The first sentence above it.
    pub about: String,
    pub exported: bool,
    pub test: bool,
    /// Whether it is from a module without source, such as one of LuaJoon's.
    pub library: bool,
    /// For functions, whether the signature is written out.
    pub written: bool,
    pub fails: BTreeSet<Key>,
    pub needs: BTreeSet<Key>,
}

/// One place where something is used.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Use {
    pub file: String,
    pub line: u32,
    /// The definition that the place is in.
    pub from: Key,
    /// The line, or the SQL.
    pub text: String,
    /// The line of a `route` that it is in.
    pub route: Option<Key>,
    /// The member of a service that the code there stands in for.
    pub gives: Option<Key>,
    /// For SQL, whether it changes the table.
    pub changes: bool,
    /// It sets the member of a service, so nothing else there depends on it.
    pub sets: bool,
}

#[derive(Clone, Debug, Default)]
pub struct File {
    pub module: String,
    pub about: String,
    pub imports: BTreeSet<String>,
    /// Whether a program starts here.
    pub starts: bool,
    pub test: bool,
    pub generated: bool,
}

#[derive(Default)]
pub struct Graph {
    pub nodes: BTreeMap<Key, Node>,
    /// Every use, by what is used.
    pub uses: BTreeMap<Key, BTreeSet<Use>>,
    pub files: BTreeMap<String, File>,
    pub errors: usize,
    pub entries: Vec<Entry>,
}

/// A program to look at.
#[derive(Clone, Debug)]
pub struct Entry {
    root: PathBuf,
    module: String,
    path: PathBuf,
    /// The files it consists of.
    files: Vec<String>,
}

impl Entry {
    pub fn survey(&self, read: Reader, probe: Option<Probe>) -> Option<Survey> {
        let source = Source { path: shown_path(&self.path), text: read(&self.path)? };
        Some(survey(&self.root, &self.module, source, read, probe))
    }
}

/// A path without the `./` at its start.
pub fn shown_path(path: &Path) -> String {
    let path = path.strip_prefix(".").unwrap_or(path);
    path.display().to_string().replace('\\', "/")
}

/// Text on one line, cut to a length that is quick to read.
pub fn short(text: &str, most: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= most {
        return line;
    }
    line.chars().take(most - 3).collect::<String>() + "..."
}

fn is_source(name: &str) -> bool {
    name.ends_with(".joon") && !name.ends_with(".d.joon")
}

/// The first sentence of a comment.
fn sentence(comment: &str) -> String {
    let text = comment.split("\n\n").next().unwrap_or("").replace('\n', " ");
    let end = text.find(". ").map_or(text.len(), |i| i + 1);
    text[..end].trim().to_string()
}

/// What the comment at the start of a file says.
fn about_file(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map_while(|l| l.strip_prefix("--")).map(str::trim).collect();
    // A comment that is right above a declaration is about that.
    let next = text.lines().nth(lines.len()).unwrap_or("");
    if next.trim().is_empty() || next.starts_with("import") {
        sentence(&lines.join("\n"))
    } else {
        String::new()
    }
}

/// Look at every program in a directory.
pub fn read_all(path: &Path, read: Reader) -> Result<Graph, String> {
    let mut g = Graph::default();
    let mut files = Vec::new();
    find(path, is_source, &mut files);
    // Files with a `main` or tests first. What they import needs no look of its own.
    let begins = |l: &str| l.trim_start().starts_with("fn main(") || l.starts_with("test \"");
    let starts = |p: &PathBuf| read(p).is_some_and(|t| t.lines().any(begins));
    let (programs, rest): (Vec<_>, Vec<_>) = files.into_iter().partition(starts);
    for p in programs {
        g.add(entry(p.parent().unwrap_or(path), &p), read);
    }
    for p in rest {
        if !g.files.contains_key(&shown_path(&p)) {
            g.add(entry(path, &p), read);
        }
    }
    if g.files.is_empty() && g.errors == 0 {
        return Err(format!("there are no .joon files in `{}`", path.display()));
    }
    Ok(g)
}

/// Whether a program answers requests: whether its `main` gets to `serve`, also through functions
/// of its own.
#[cfg(feature = "serve")]
pub fn serves(path: &Path, read: Reader) -> bool {
    let mut g = Graph::default();
    g.add(entry(path.parent().unwrap_or(Path::new("")), path), read);
    let main = format!("{}#main", shown_path(path));
    let mut left: Vec<Key> = ["serve", "serveAndRun"].map(|name| format!("luajoon.server#{name}")).into();
    let mut seen = BTreeSet::new();
    while let Some(key) = left.pop() {
        if key == main {
            return true;
        }
        let users = g.uses.get(&key).into_iter().flatten().map(|u| u.from.clone());
        left.extend(users.filter(|k| seen.insert(k.clone())));
    }
    false
}

fn entry(root: &Path, path: &Path) -> Entry {
    let inside = path.strip_prefix(root).unwrap_or(path).with_extension("");
    let parts: Vec<_> = inside.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
    Entry { root: root.to_path_buf(), module: parts.join("."), path: path.to_path_buf(), files: Vec::new() }
}

/// A definition at the top of a file, which reaches to the next one.
struct Scope {
    start: u32,
    keys: Vec<Key>,
    /// Where each field starts.
    members: Vec<(u32, Key)>,
}

impl Graph {
    fn add(&mut self, mut entry: Entry, read: Reader) {
        let Some(s) = entry.survey(read, None) else { return };
        self.errors += s.problems.len();
        // Where each definition is, by module and position.
        let mut places: HashMap<(String, u32), Key> = HashMap::new();
        let mut scopes: Vec<Vec<Scope>> = Vec::new();
        for m in &s.modules {
            scopes.push(self.define(&s, m, &mut places, read));
        }
        for (m, scopes) in s.modules.iter().zip(&scopes) {
            self.connect(&s, m, scopes, &places);
        }
        self.ask(&s, &scopes);
        entry.files = s.modules.iter().map(|m| shown_path(Path::new(&m.source.path))).collect();
        self.entries.push(entry);
    }

    fn put(&mut self, key: Key, node: Node) {
        self.nodes.entry(key).or_insert(node);
    }

    fn define(
        &mut self,
        s: &Survey,
        m: &Surveyed,
        places: &mut HashMap<(String, u32), Key>,
        read: Reader,
    ) -> Vec<Scope> {
        let file = shown_path(Path::new(&m.source.path));
        let text = &m.source.text;
        let test = Path::new(&file).file_name().is_some_and(|n| is_test(&n.to_string_lossy()));
        let node = |kind: Kind, name: &str, at: Span, shown: String| Node {
            kind,
            name: name.to_string(),
            module: m.name.clone(),
            file: file.clone(),
            line: at.line,
            shown,
            about: sentence(&comment_above(text, at)),
            exported: false,
            test,
            library: false,
            written: false,
            fails: BTreeSet::new(),
            needs: BTreeSet::new(),
        };
        // The last mark at a definition has its final type.
        let marks: HashMap<u32, &What> = m.facts.marks.iter().map(|mark| (mark.span.start, &mark.what)).collect();
        // Members end with a line break there, and need something else on one line.
        let one_line = |t: String| match t.strip_prefix("service ").and_then(|t| t.strip_suffix("\nend")) {
            Some(body) => format!("service {} end", body.replacen('\n', " ", 1).replace('\n', ";")),
            None => t.replace(",\n}", " }"),
        };
        let shown = |at: Span, name: &str| {
            marks.get(&at.start).map_or(name.to_string(), |w| one_line(describe(&s.world, name, w)))
        };
        let mut scopes = Vec::new();
        for d in &m.ast.types {
            let key = format!("{file}#{}", d.name.s);
            let (kind, fields) = match &d.kind {
                TypeDeclKind::Record(f) if d.case.is_some() => (Kind::Case, f.as_slice()),
                TypeDeclKind::Enum(_) => (Kind::Enum, &[][..]),
                TypeDeclKind::Record(f) => (Kind::Record, f.as_slice()),
                TypeDeclKind::Interface(f) => (Kind::Interface, f.as_slice()),
                TypeDeclKind::Error(f) => (Kind::Error, f.as_slice()),
                TypeDeclKind::Service(f) => (Kind::Service, f.as_slice()),
                TypeDeclKind::Alias(_) | TypeDeclKind::Newtype(_) => (Kind::Type, &[][..]),
                TypeDeclKind::Styles(_) => (Kind::Styles, &[][..]),
                TypeDeclKind::Database(_) => (Kind::Database, &[][..]),
            };
            let mut all = short(&shown(d.name.span, &d.name.s), 400);
            if let (Kind::Record | Kind::Enum | Kind::Case, Some(i)) = (kind, all.find(", fn ").or(all.find(" fn "))) {
                // Its methods are nodes of their own.
                all.replace_range(i.., " }");
            }
            let mut n = node(kind, &d.name.s, d.name.span, all);
            n.exported = true;
            if let TypeDeclKind::Database(db) = &d.kind {
                let word = if db.dialect == Dialect::Postgres { "postgres " } else { "" };
                n.shown = format!("database {} from {word}\"{}\"", d.name.s, db.path);
                let files = db.schema.iter().flat_map(|s| &s.files);
                let files: Vec<_> = files.map(|f| (Path::new(f), read(Path::new(f)).unwrap_or_default())).collect();
                for t in db.schema.iter().flat_map(|s| &s.tables) {
                    let Some((path, sql)) = files.get(t.file) else { continue };
                    let table = format!("{}#{}", shown_path(path), t.name);
                    let columns: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
                    let at = Span { line: sql[..t.at.start].matches('\n').count() as u32 + 1, ..Span::default() };
                    let word = if t.view { "view" } else { "table" };
                    let mut n = node(Kind::Table, &t.name, at, format!("{word} {}({})", t.name, columns.join(", ")));
                    (n.file, n.about, n.exported) = (shown_path(path), String::new(), true);
                    for c in columns {
                        let name = format!("{}.{c}", t.name);
                        let shown = format!("column {name}");
                        self.put(format!("{table}.{c}"), Node { kind: Kind::Column, name, shown, ..n.clone() });
                    }
                    self.put(table, n);
                }
            }
            let decl = match marks.get(&d.name.span.start) {
                Some(What::Type(TypeDef::Record(id))) => Some(&s.world.records[*id as usize]),
                Some(What::Type(TypeDef::Error(id))) => Some(&s.world.errors[*id as usize]),
                Some(What::Type(TypeDef::Service(id))) => Some(&s.world.services[*id as usize]),
                _ => None,
            };
            let mut members = Vec::new();
            for f in fields.iter().map(|(f, _)| f).chain(d.methods.iter().map(|(f, _)| f)) {
                let name = format!("{}.{}", d.name.s, f.s);
                let key = format!("{file}#{name}");
                let method = decl.and_then(|d| d.method(&f.s)).map(|m| Ty::Fn(m.clone().into()));
                let ty = decl.and_then(|d| d.field(&f.s)).or(method.as_ref());
                let mut n = node(Kind::Member, &name, f.span, name.clone());
                if let Some(t) = ty {
                    n.shown = match t {
                        Ty::Fn(f) if kind == Kind::Service => signature(&s.world, &name, f),
                        _ => format!("{name}: {}", s.world.show(t)),
                    };
                    effects(s, t, &mut n);
                }
                places.insert((m.name.clone(), f.span.start), key.clone());
                members.push((f.span.start, key.clone()));
                self.put(key, n);
            }
            places.insert((m.name.clone(), d.name.span.start), key.clone());
            self.put(key.clone(), n);
            scopes.push(Scope { start: d.name.span.start, keys: vec![key], members });
        }
        for top in &m.ast.stats {
            let mut keys = Vec::new();
            match &top.stat.kind {
                StatKind::Fn(def) => {
                    let name = def.name.as_ref().expect("a named function");
                    let ty = match marks.get(&name.span.start) {
                        Some(What::Function(t)) => t.clone(),
                        _ => Ty::Bad,
                    };
                    // Whoever has a record can call its methods.
                    let exported = top.exported || def.owner.is_some();
                    let written = exported || !def.sig.is_empty();
                    let mut n = node(Kind::Function, &name.s, top.stat.span, header(&s.world, text, def, &ty, written));
                    effects(s, &ty, &mut n);
                    (n.exported, n.written) = (exported, written);
                    let key = format!("{file}#{}", name.s);
                    places.insert((m.name.clone(), name.span.start), key.clone());
                    self.put(key.clone(), n);
                    keys.push(key);
                }
                StatKind::Local(names, _) => {
                    for (name, _) in names {
                        let mut n = node(Kind::Value, &name.s, top.stat.span, short(&shown(name.span, &name.s), 200));
                        n.exported = top.exported;
                        let key = format!("{file}#{}", name.s);
                        places.insert((m.name.clone(), name.span.start), key.clone());
                        self.put(key.clone(), n);
                        keys.push(key);
                    }
                }
                _ => {
                    let key = format!("{file}#(top of the file)");
                    let name = "(top of the file)";
                    self.put(key.clone(), node(Kind::Loose, name, top.stat.span, name.to_string()));
                    keys.push(key);
                }
            }
            scopes.push(Scope { start: top.stat.span.start, keys, members: Vec::new() });
        }
        for r in &m.facts.routes {
            let name = r.method.as_ref().map_or("_".to_string(), |m| format!("{m} {}", r.path));
            let body = text.get(r.body.start as usize..r.body.end as usize).unwrap_or("");
            let shown = format!("{name} => {}", short(body, 100));
            self.put(route_key(&file, r.at), Node { about: String::new(), ..node(Kind::Route, &name, r.at, shown) });
        }
        scopes.sort_by_key(|s| s.start);
        let known = self.files.entry(file).or_default();
        known.starts |=
            m.ast.stats.iter().any(|t| matches!(&t.stat.kind, StatKind::Fn(f) if f.is_start() && f.params.is_empty()));
        known.module.clone_from(&m.name);
        known.about = about_file(text);
        known.imports.extend(m.ast.imports.iter().map(|i| i.from.clone()));
        (known.test, known.generated) = (test, m.generated);
        scopes
    }

    /// Note every use in one module.
    fn connect(&mut self, s: &Survey, m: &Surveyed, scopes: &[Scope], places: &HashMap<(String, u32), Key>) {
        let own = |module: &str| s.modules.iter().any(|m| m.name == module);
        for mark in &m.facts.marks {
            let Some((module, at)) = &mark.def else { continue };
            let key = match places.get(&(module.clone(), at.start)) {
                Some(key) => key.clone(),
                // A variable inside a function.
                None if own(module) => continue,
                None => {
                    if matches!(mark.what, What::Field(_) | What::Member(_)) {
                        continue;
                    }
                    let key = format!("{module}#{}", mark.name);
                    let node = Node {
                        kind: match &mark.what {
                            What::Function(_) => Kind::Function,
                            What::Type(TypeDef::Error(_)) => Kind::Error,
                            What::Type(TypeDef::Service(_)) => Kind::Service,
                            What::Type(_) => Kind::Type,
                            _ => Kind::Value,
                        },
                        name: mark.name.clone(),
                        module: module.clone(),
                        file: s.sources.get(module).map_or(String::new(), |s| shown_path(Path::new(&s.path))),
                        line: at.line,
                        shown: short(&describe(&s.world, &mark.name, &mark.what), 200),
                        about: String::new(),
                        exported: true,
                        test: false,
                        library: true,
                        written: true,
                        fails: BTreeSet::new(),
                        needs: BTreeSet::new(),
                    };
                    self.put(key.clone(), node);
                    key
                }
            };
            let line = m.source.text.lines().nth(mark.span.line as usize - 1).unwrap_or("");
            self.note(&m.source, &m.facts, scopes, places, &key, mark.span, short(line, 110), false);
        }
        for (at, (module, place)) in &m.facts.rows {
            let Some(key) = places.get(&(module.clone(), place.start)) else { continue };
            let sql = m.source.text.get(at.start as usize..at.end as usize).unwrap_or("");
            self.note(&m.source, &m.facts, scopes, places, key, *at, short(sql, 110), false);
        }
        for (at, (module, place)) in &m.facts.views {
            let Some(key) = places.get(&(module.clone(), place.start)) else { continue };
            let line = m.source.text.lines().nth(at.line as usize - 1).unwrap_or("");
            self.note(&m.source, &m.facts, scopes, places, key, *at, short(line, 110), false);
        }
        for q in &m.facts.queries {
            let Some(schema) = schema_of(s, &q.database) else { continue };
            for u in &q.uses {
                let Some(path) = schema.table(&u.table).and_then(|t| schema.files.get(t.file)) else { continue };
                let path = shown_path(Path::new(path));
                let column = u.column.as_ref().map_or(String::new(), |c| format!(".{c}"));
                let key = format!("{path}#{}{column}", u.table);
                self.note(&m.source, &m.facts, scopes, places, &key, q.span, short(&q.sql, 110), u.changes);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn note(
        &mut self,
        source: &Source,
        facts: &Facts,
        scopes: &[Scope],
        places: &HashMap<(String, u32), Key>,
        key: &Key,
        at: Span,
        text: String,
        changes: bool,
    ) {
        // Imports come before every scope. They matter only with what they import.
        let Some(scope) = scopes.iter().rev().find(|s| s.start <= at.start) else { return };
        let file = shown_path(Path::new(&source.path));
        let inside = |span: &Span| span.start <= at.start && at.start < span.end;
        // The innermost ones start last.
        let route = facts
            .routes
            .iter()
            .filter(|r| inside(&r.body) || r.form.as_ref().is_some_and(inside))
            .max_by_key(|r| r.body.start);
        let gives = facts.gives.iter().filter(|g| inside(&g.body)).max_by_key(|g| g.body.start);
        let gives = gives.and_then(|g| places.get(&(g.member.0.clone(), g.member.1.start))).cloned();
        let sets = facts.gives.iter().any(|g| g.name == at);
        let member = scope.members.iter().rev().find(|(start, _)| *start <= at.start).map(|(_, k)| k);
        for from in member.map_or(scope.keys.as_slice(), std::slice::from_ref) {
            if from != key {
                self.uses.entry(key.clone()).or_default().insert(Use {
                    file: file.clone(),
                    line: at.line,
                    from: from.clone(),
                    text: text.clone(),
                    route: route.map(|r| route_key(&file, r.at)),
                    gives: gives.clone(),
                    changes,
                    sets,
                });
            }
        }
    }

    /// Note which links, forms, redirects and attributes for Datastar ask for which routes.
    fn ask(&mut self, s: &Survey, scopes: &[Vec<Scope>]) {
        let mut found = Vec::new();
        for (m, scopes) in s.modules.iter().zip(scopes) {
            for ask in m.ast.datastar.iter().flat_map(|c| &c.asks).chain(&m.asks) {
                for other in &s.modules {
                    let file = shown_path(Path::new(&other.source.path));
                    for r in &other.facts.routes {
                        if r.method.as_ref().is_some_and(|m| takes(m, &r.path, ask)) {
                            found.push((m, scopes, route_key(&file, r.at), ask));
                        }
                    }
                }
            }
        }
        for (m, scopes, key, ask) in found {
            let line = m.source.text.lines().nth(ask.span.line as usize - 1).unwrap_or("");
            self.note(&m.source, &Facts::default(), scopes, &HashMap::new(), &key, ask.span, short(line, 110), false);
        }
    }
}

fn route_key(file: &str, at: Span) -> Key {
    format!("{file}#route:{}", at.start)
}

/// The tables of a database.
fn schema_of<'s>(s: &'s Survey, (module, name): &(String, String)) -> Option<&'s Schema> {
    let m = s.modules.iter().find(|m| m.name == *module)?;
    m.ast.types.iter().find_map(|d| match &d.kind {
        TypeDeclKind::Database(db) if d.name.s == *name => db.schema.as_deref(),
        _ => None,
    })
}

/// Note the errors and services in a function's type.
fn effects(s: &Survey, t: &Ty, n: &mut Node) {
    let Ty::Fn(f) = t else { return };
    let key = |module: &str, name: &str| {
        let own = s.modules.iter().find(|m| m.name == module);
        let file = own.map_or(module.to_string(), |m| shown_path(Path::new(&m.source.path)));
        format!("{file}#{name}")
    };
    let all = |ids: &BTreeSet<u32>, decls: &[crate::types::Decl]| -> BTreeSet<Key> {
        ids.iter().map(|id| &decls[*id as usize]).map(|d| key(&d.module, &d.name)).collect()
    };
    n.fails = all(&f.eff.errs, &s.world.errors);
    n.needs = all(&f.eff.svcs, &s.world.services);
}

/// A function up to its body, with what the compiler worked out filled in.
fn header(world: &World, text: &str, def: &FnDef, ty: &Ty, written: bool) -> String {
    let end = match &def.body {
        FnBody::Expr(e) => e.span.start,
        FnBody::Block(b) => b.stats.first().map_or(b.close.start, |s| s.span.start),
    };
    let lines = text.get(def.span.start as usize..end as usize).unwrap_or("").lines();
    let code: Vec<&str> = lines.map(|l| l.split("--").next().unwrap_or("")).collect();
    let mut out = short(&code.join(" "), 400).trim_end_matches("=>").trim_end().to_string();
    if let (false, Ty::Fn(f)) = (written, ty) {
        let rest = world.show(&Ty::Fn(FnTy { generics: Vec::new(), params: Vec::new(), ..(**f).clone() }.into()));
        out += rest.trim_start_matches("fn()");
    }
    out
}

/// What would have to change if something got a new error or needed a new service.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ripple {
    /// Functions whose signature would have to say so.
    pub signatures: BTreeSet<Key>,
    /// The same for functions inside others: file, line and text.
    pub nested: BTreeSet<(String, u32, String)>,
    /// Functions that would then wait, and only have to say `needs Fiber`.
    pub fibers: BTreeSet<Key>,
    /// Lines that can't pass it on: file, line and text.
    pub stops: BTreeSet<(String, u32, String)>,
}

impl Graph {
    /// Ask the checker what happens if `key` gets a new effect.
    pub fn ripple(&self, key: &Key, effect: Effect, read: Reader) -> Ripple {
        let mut out = Ripple::default();
        let node = &self.nodes[key];
        for entry in self.entries.iter().filter(|e| e.files.contains(&node.file)) {
            // Something else first: what is wrong in the program as it is.
            let nothing = Probe { effect, target: Default::default(), id: 0, grown: BTreeMap::new() };
            let Some((before, wrong)) = settle(entry, nothing, read) else { continue };
            let Some(m) = before.modules.iter().find(|m| shown_path(Path::new(&m.source.path)) == node.file) else {
                continue;
            };
            let target = (m.name.clone(), node.name.clone());
            let probe = Probe { effect, target, id: 0, grown: BTreeMap::new() };
            let Some((after, grown)) = settle(entry, probe, read) else { continue };
            for (place, eff) in grown.iter().filter(|(p, eff)| wrong.get(*p) != Some(eff)) {
                let Some(m) = after.modules.iter().find(|m| m.name == place.0) else { continue };
                if let Some(at) = place.1.strip_prefix('@').and_then(|at| at.parse::<usize>().ok()) {
                    let number = m.source.text[..at].matches('\n').count();
                    let line = m.source.text.lines().nth(number).unwrap_or("");
                    let file = shown_path(Path::new(&m.source.path));
                    out.nested.insert((file, number as u32 + 1, short(line, 110)));
                    continue;
                }
                let key = format!("{}#{}", shown_path(Path::new(&m.source.path)), place.1);
                if key == node.file.clone() + "#" + &node.name {
                    continue;
                }
                let only_waits = eff.errs.is_empty() && eff.svcs.is_empty();
                if only_waits { &mut out.fibers } else { &mut out.signatures }.insert(key);
            }
            for (source, d) in &after.problems {
                let old = before.problems.iter().any(|(s, o)| s.path == source.path && o == d);
                if !old {
                    let line = source.text.lines().nth(d.span.line as usize - 1).unwrap_or("");
                    out.stops.insert((shown_path(Path::new(&source.path)), d.span.line, short(line, 110)));
                }
            }
        }
        out.fibers.retain(|k| !out.signatures.contains(k));
        out
    }
}

type Grown = BTreeMap<(String, String), Eff>;

/// Check a program until no more signatures change.
fn settle(entry: &Entry, mut probe: Probe, read: Reader) -> Option<(Survey, Grown)> {
    loop {
        let s = entry.survey(read, Some(probe.clone()))?;
        let grown = s.world.probe.as_ref()?.grown.clone();
        if grown == probe.grown {
            return Some((s, grown));
        }
        probe.grown = grown;
    }
}
