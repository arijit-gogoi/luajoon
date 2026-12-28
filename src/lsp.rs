//! A language server: errors, hover, definitions, completions and outlines for
//! any editor that speaks the Language Server Protocol.
//!
//! Every change checks the open files again from scratch, which takes
//! milliseconds. Changes that arrive together are checked once.

use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, Read, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use crate::ast::{Module, StatKind, TypeDeclKind};
use crate::check::{Found, Mark, TypeDef, What, PLACEHOLDER};
use crate::diag::{Diag, Source, Span};
use crate::json::{object, Json};
use crate::parser::parse;
use crate::project::{analyze, Analysis, STACK};
use crate::types::{Decl, FnTy, Generic, Ty, World};

const KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "expect", "export", "fail", "fails", "false", "fn", "for", "if",
    "in", "layer", "local", "match", "nil", "not", "or", "provide", "repeat", "requires", "return", "then", "true",
    "until", "while",
];

/// Serve an editor until it says to stop. Returns the exit status.
pub fn run() -> u8 {
    let (send, messages) = channel();
    std::thread::spawn(move || {
        let mut input = std::io::stdin().lock();
        while let Some(m) = read_message(&mut input) {
            if send.send(m).is_err() {
                break;
            }
        }
    });
    let server = std::thread::Builder::new().stack_size(STACK).spawn(move || Server::default().serve(messages));
    server.map_or(1, |s| s.join().unwrap_or(1))
}

fn read_message(input: &mut impl BufRead) -> Option<Json> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().ok()?;
            }
        }
    }
    let mut body = Vec::new();
    input.take(length).read_to_end(&mut body).ok()?;
    // What can't be read is ignored, as `Null` has no method.
    Some(std::str::from_utf8(&body).ok().and_then(Json::parse).unwrap_or(Json::Null))
}

fn send(message: Json) {
    let text = message.to_string();
    let mut out = std::io::stdout().lock();
    // A closed pipe means the editor is gone, and then reading ends too.
    let _ = write!(out, "Content-Length: {}\r\n\r\n{text}", text.len()).and_then(|()| out.flush());
}

struct Doc {
    path: PathBuf,
    text: String,
}

#[derive(Default)]
struct Server {
    /// Open files by URI.
    docs: BTreeMap<String, Doc>,
    analyses: HashMap<String, Rc<Analysis>>,
    /// Files with errors on display, to clear them later.
    published: Vec<String>,
    /// Whether the editor's errors are out of date.
    dirty: bool,
    stopping: bool,
}

impl Server {
    fn serve(mut self, messages: Receiver<Json>) -> u8 {
        loop {
            let m = if self.dirty {
                match messages.try_recv() {
                    Ok(m) => m,
                    Err(TryRecvError::Empty) => {
                        self.dirty = false;
                        self.publish();
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => return 1,
                }
            } else {
                match messages.recv() {
                    Ok(m) => m,
                    Err(_) => return 1,
                }
            };
            let method = m.at(&["method"]).str().unwrap_or("").to_string();
            if method == "exit" {
                return !self.stopping as u8;
            }
            let params = m.at(&["params"]);
            match m.at(&["id"]) {
                Json::Null => self.notification(&method, params),
                _ if method.is_empty() => {} // an answer, and nothing was asked
                id => {
                    let answer = match self.request(&method, params) {
                        Some(result) => object! { "jsonrpc" => "2.0", "id" => id.clone(), "result" => result },
                        None => {
                            let error = object! { "code" => -32601, "message" => format!("no method `{method}`") };
                            object! { "jsonrpc" => "2.0", "id" => id.clone(), "error" => error }
                        }
                    };
                    send(answer);
                }
            }
        }
    }

    fn notification(&mut self, method: &str, params: &Json) {
        let uri = params.at(&["textDocument", "uri"]).str().unwrap_or("").to_string();
        match method {
            "textDocument/didOpen" => {
                let text = params.at(&["textDocument", "text"]).str().unwrap_or("").to_string();
                self.docs.insert(uri.clone(), Doc { path: path_of(&uri), text });
            }
            "textDocument/didChange" => {
                // The server asks for whole files, so the last change has it all.
                let text = params.at(&["contentChanges"]).items().last().and_then(|c| c.at(&["text"]).str());
                if let (Some(doc), Some(text)) = (self.docs.get_mut(&uri), text) {
                    doc.text = text.to_string();
                }
            }
            "textDocument/didClose" => drop(self.docs.remove(&uri)),
            // Other files may have changed on disk.
            "textDocument/didSave" | "workspace/didChangeWatchedFiles" => {}
            _ => return,
        }
        self.analyses.clear();
        self.dirty = true;
    }

    fn request(&mut self, method: &str, params: &Json) -> Option<Json> {
        let uri = params.at(&["textDocument", "uri"]).str().unwrap_or("");
        let position = params.at(&["position"]);
        let at = |text: &str| {
            let (line, character) = (position.at(&["line"]).num(), position.at(&["character"]).num());
            offset(text, line.unwrap_or(0), character.unwrap_or(0))
        };
        let known = self.docs.contains_key(uri);
        Some(match method {
            "initialize" => object! {
                "capabilities" => object! {
                    "textDocumentSync" => object! { "openClose" => true, "change" => 1, "save" => true },
                    "hoverProvider" => true,
                    "definitionProvider" => true,
                    "documentSymbolProvider" => true,
                    "completionProvider" => object! {
                        "triggerCharacters" => vec![Json::from("."), Json::from(":")],
                    },
                },
                "serverInfo" => object! { "name" => "luajoon", "version" => env!("CARGO_PKG_VERSION") },
            },
            "shutdown" => {
                self.stopping = true;
                Json::Null
            }
            "textDocument/hover" if known => {
                let at = at(&self.docs[uri].text);
                self.hover(uri, at).unwrap_or(Json::Null)
            }
            "textDocument/definition" if known => {
                let at = at(&self.docs[uri].text);
                self.definition(uri, at).unwrap_or(Json::Null)
            }
            "textDocument/completion" if known => {
                let at = at(&self.docs[uri].text);
                self.completion(uri, at)
            }
            "textDocument/documentSymbol" if known => symbols(&self.docs[uri].text),
            "textDocument/hover"
            | "textDocument/definition"
            | "textDocument/completion"
            | "textDocument/documentSymbol" => Json::Null,
            _ => return None,
        })
    }

    // Checking ---------------------------------------------------------------------

    fn read(&self, path: &Path) -> Option<String> {
        match self.docs.values().find(|d| d.path == path) {
            Some(doc) => Some(doc.text.clone()),
            None => std::fs::read_to_string(path).ok(),
        }
    }

    /// Check a file as if it held `text`.
    fn check(&self, path: &Path, text: &str) -> Option<Analysis> {
        // Only the open files are shared with the reader, which must be `Sync`.
        let open: HashMap<&Path, &str> = self.docs.values().map(|d| (d.path.as_path(), d.text.as_str())).collect();
        let read = move |p: &Path| match open.get(p) {
            Some(text) => Some(text.to_string()),
            None => std::fs::read_to_string(p).ok(),
        };
        let root = self.root(path, text);
        let inside = path.strip_prefix(&root).unwrap_or(path).with_extension("");
        let name: Vec<String> = inside.iter().map(|p| p.to_string_lossy().to_string()).collect();
        let source = Source { path: path.display().to_string(), text: text.to_string() };
        // A bug in the checker must not take the editor's server down.
        catch_unwind(AssertUnwindSafe(|| analyze(&root, &name.join("."), source, &read))).ok()
    }

    /// The directory that a file's imports are relative to: the nearest one
    /// where all of them exist.
    fn root(&self, path: &Path, text: &str) -> PathBuf {
        let near = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let Ok(ast) = parse(text, path.to_string_lossy().ends_with(".d.joon")) else { return near };
        let wanted: Vec<String> =
            ast.imports.iter().filter(|i| !i.from.starts_with("luajoon.")).map(|i| i.from.replace('.', "/")).collect();
        let found = near.ancestors().find(|dir| {
            let exists = |m: &String, ext| self.read(&dir.join(format!("{m}{ext}"))).is_some();
            wanted.iter().all(|m| exists(m, ".joon") || exists(m, ".d.joon"))
        });
        found.map_or(near.clone(), Path::to_path_buf)
    }

    fn analysis(&mut self, uri: &str) -> Option<Rc<Analysis>> {
        if let Some(a) = self.analyses.get(uri) {
            return Some(a.clone());
        }
        let doc = self.docs.get(uri)?;
        let a = Rc::new(self.check(&doc.path, &doc.text)?);
        self.analyses.insert(uri.to_string(), a.clone());
        Some(a)
    }

    fn uri_of(&self, path: &Path) -> String {
        match self.docs.iter().find(|(_, d)| d.path == path) {
            Some((uri, _)) => uri.clone(),
            None => to_uri(path),
        }
    }

    /// Send the errors of the open files, and of closed files they import.
    fn publish(&mut self) {
        let mut all: BTreeMap<String, Vec<Json>> = BTreeMap::new();
        for uri in self.docs.keys().cloned().collect::<Vec<_>>() {
            all.entry(uri.clone()).or_default();
            let Some(a) = self.analysis(&uri) else { continue };
            for (source, d) in &a.problems {
                let of = self.uri_of(Path::new(&source.path));
                // An open file is judged by its own check.
                if of == uri || !self.docs.contains_key(&of) {
                    let list = all.entry(of.clone()).or_default();
                    let problem = diagnostic(&of, &source.text, d);
                    if !list.contains(&problem) {
                        list.push(problem);
                    }
                }
            }
        }
        for uri in std::mem::take(&mut self.published) {
            all.entry(uri).or_default();
        }
        for (uri, list) in all {
            if !list.is_empty() {
                self.published.push(uri.clone());
            }
            let params = object! { "uri" => uri, "diagnostics" => list };
            send(object! {
                "jsonrpc" => "2.0", "method" => "textDocument/publishDiagnostics", "params" => params,
            });
        }
    }

    // Answers ------------------------------------------------------------------------

    fn mark_at(&mut self, uri: &str, at: usize) -> Option<(Rc<Analysis>, Mark)> {
        let a = self.analysis(uri)?;
        let (_, facts) = a.module.as_ref()?;
        let covers = |m: &&Mark| (m.span.start as usize..=m.span.end as usize).contains(&at);
        let mark = facts.marks.iter().rev().find(covers)?.clone();
        Some((a, mark))
    }

    fn hover(&mut self, uri: &str, at: usize) -> Option<Json> {
        let (a, mark) = self.mark_at(uri, at)?;
        let mut text = format!("```luajoon\n{}\n```", describe(&a.world, &mark.name, &mark.what));
        if let Some((module, span)) = &mark.def {
            let comment = a.sources.get(module).map(|s| comment_above(&s.text, *span)).unwrap_or_default();
            if !comment.is_empty() {
                text += &format!("\n\n{comment}");
            }
        }
        Some(object! {
            "contents" => object! { "kind" => "markdown", "value" => text },
            "range" => range(&self.docs[uri].text, mark.span),
        })
    }

    fn definition(&mut self, uri: &str, at: usize) -> Option<Json> {
        let (a, mark) = self.mark_at(uri, at)?;
        let (module, span) = mark.def?;
        let source = a.sources.get(&module)?;
        let path = Path::new(&source.path);
        // The declarations that come with the compiler aren't files.
        let uri = self.uri_of(path);
        if !path.is_absolute() && !self.docs.contains_key(&uri) {
            return None;
        }
        Some(object! { "uri" => uri, "range" => range(&source.text, span) })
    }

    fn completion(&self, uri: &str, at: usize) -> Json {
        let doc = &self.docs[uri];
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let before = doc.text[..at].trim_end_matches(word);
        let after = doc.text[at..].trim_start_matches(word);
        let Some(text) = repaired(before, after) else { return Json::Null };
        let Some(a) = self.check(&doc.path, &text) else { return Json::Null };
        let Some((_, facts)) = &a.module else { return Json::Null };
        let mut out: Vec<Json> = Vec::new();
        for (name, found) in &facts.completions {
            out.push(match found {
                Found::Module => object! { "label" => name.as_str(), "kind" => 9 },
                Found::Known(what) => object! {
                    "label" => name.as_str(),
                    "kind" => match what {
                        What::Function(_) => 3,
                        What::Field(Ty::Fn(_)) | What::Member(_) => 2,
                        What::Field(_) => 5,
                        What::Variable(_) => 6,
                        What::Type(TypeDef::Service(_)) => 8,
                        What::Type(_) => 7,
                    },
                    "detail" => describe(&a.world, name, what),
                },
            });
        }
        // Lua's modules are offered only where any expression can start.
        if facts.completions.values().any(|f| matches!(f, Found::Module)) {
            out.extend(KEYWORDS.iter().map(|k| object! { "label" => *k, "kind" => 14 }));
        }
        out.into()
    }
}

/// The text with a placeholder at the cursor, and whatever else it takes to
/// parse. Code that is being written is rarely complete.
fn repaired(before: &str, after: &str) -> Option<String> {
    let endings = ["()", "", " => nil", " => nil }", "() then end", "() do end", "() end", "())"];
    let (_, below) = after.split_at(after.find('\n').unwrap_or(after.len()));
    for tail in ["", "\nend", "\nend end", "\nend end end"] {
        for rest in [after, below] {
            for ending in endings {
                let text = format!("{before}{PLACEHOLDER}{ending}{rest}{tail}");
                if parse(&text, false).is_ok() {
                    return Some(text);
                }
            }
        }
    }
    None
}

// Showing things ------------------------------------------------------------------------

pub(crate) fn describe(world: &World, name: &str, what: &What) -> String {
    match what {
        What::Function(Ty::Fn(f)) | What::Member(Ty::Fn(f)) => signature(world, name, f),
        What::Function(t) | What::Variable(t) | What::Field(t) | What::Member(t) => {
            format!("{name}: {}", world.show(t))
        }
        What::Type(TypeDef::Record(id)) => {
            let decl = &world.records[*id as usize];
            let Some(case) = &decl.case else {
                let word = match decl {
                    Decl { interface: true, .. } => "interface",
                    Decl { opaque: true, .. } => "opaque record",
                    _ => "record",
                };
                return declaration(world, word, decl);
            };
            let of = &world.enums[case.of as usize].decl;
            let own = |(n, _): &(String, FnTy)| of.method(n).is_none();
            let methods = decl.methods.iter().filter(|m| own(m)).cloned().collect();
            format!("{} of {}", declaration(world, "case", &Decl { methods, ..decl.clone() }), of.name)
        }
        What::Type(TypeDef::Enum(id)) => {
            let e = &world.enums[*id as usize];
            let mut lines = Vec::new();
            for (id, _) in &e.cases {
                let d = &world.records[*id as usize];
                let fields: Vec<String> = d.fields.iter().map(|(n, t)| format!("{n}: {}", world.show(t))).collect();
                let fields = if fields.is_empty() { String::new() } else { format!(" {{ {} }}", fields.join(", ")) };
                lines.push(format!("  {}{fields},\n", d.name));
            }
            for (n, f) in &e.decl.methods {
                lines.push(format!("  {},\n", signature(world, n, f)));
            }
            format!("enum {name}{} {{\n{}}}", generics(&e.decl.generics), lines.concat())
        }
        What::Type(TypeDef::Error(id)) => declaration(world, "error", &world.errors[*id as usize]),
        What::Type(TypeDef::Service(id)) => {
            let d = &world.services[*id as usize];
            let member = |(n, t): &(String, Ty)| match t {
                Ty::Fn(f) => format!("  {}\n", signature(world, n, f)),
                _ => format!("  {n}: {}\n", world.show(t)),
            };
            let members: String = d.fields.iter().map(member).collect();
            format!("service {}\n{members}end", d.name)
        }
        What::Type(TypeDef::Styles(sheet)) => match sheet {
            Some(sheet) => format!("styles {name} from \"{}\"", sheet.path),
            None => format!("styles {name}"),
        },
        What::Type(TypeDef::New(t)) => format!("newtype {name} = {}", world.show(&t.plain())),
        What::Type(TypeDef::Alias(g, t)) => format!("type {name}{} = {}", generics(g), world.show(t)),
    }
}

/// `fn name(string): number`
pub(crate) fn signature(world: &World, name: &str, f: &FnTy) -> String {
    format!("fn {name}{}{}", generics(&f.generics), world.show_fn(f).trim_start_matches("fn"))
}

fn generics(all: &[Generic]) -> String {
    use crate::ast::GenericKind::*;
    if all.is_empty() {
        return String::new();
    }
    let show = |g: &Generic| match g.kind {
        Type => g.name.clone(),
        Errors => format!("fails {}", g.name),
        Services => format!("requires {}", g.name),
    };
    format!("<{}>", all.iter().map(show).collect::<Vec<_>>().join(", "))
}

fn declaration(world: &World, word: &str, d: &Decl) -> String {
    let head = format!("{word} {}{}", d.name, generics(&d.generics));
    let field = |(n, t): &(String, Ty)| format!("{}{n}: {}", if d.reads(n) { "read " } else { "" }, world.show(t));
    let method = |(n, f): &(String, FnTy)| signature(world, n, f);
    let fields: Vec<String> = d.fields.iter().map(field).chain(d.methods.iter().map(method)).collect();
    match fields.as_slice() {
        [] if d.case.is_some() => head,
        [] => format!("{head} {{}}"),
        [one] => format!("{head} {{ {one} }}"),
        many => format!("{head} {{\n  {},\n}}", many.join(",\n  ")),
    }
}

/// The comment in the lines right above a definition.
pub(crate) fn comment_above(text: &str, at: Span) -> String {
    let lines: Vec<&str> = text.lines().take((at.line as usize).saturating_sub(1)).collect();
    let mut out: Vec<&str> = lines.iter().rev().map_while(|l| l.trim_start().strip_prefix("--")).collect();
    out.reverse();
    out.iter().map(|l| l.strip_prefix(' ').unwrap_or(l)).collect::<Vec<_>>().join("\n")
}

fn diagnostic(uri: &str, text: &str, d: &Diag) -> Json {
    let mut message = d.msg.clone();
    let mut related = Vec::new();
    for (span, note) in &d.notes {
        match span {
            Some(s) => related.push(object! {
                "location" => object! { "uri" => uri, "range" => range(text, *s) },
                "message" => note.as_str(),
            }),
            None => message += &format!("\n{note}"),
        }
    }
    object! {
        "range" => range(text, d.span),
        "severity" => 1,
        "source" => "luajoon",
        "message" => message,
        "relatedInformation" => related,
    }
}

fn symbols(text: &str) -> Json {
    let Ok(ast) = parse(text, false) else { return Json::Null };
    let Module { types, stats, .. } = ast;
    let symbol = |name: &str, kind: i32, whole: Span, at: Span| {
        object! {
            "name" => name, "kind" => kind, "range" => range(text, whole), "selectionRange" => range(text, at),
        }
    };
    let mut out: Vec<(Span, Json)> = Vec::new();
    for t in &types {
        let kind = match &t.kind {
            TypeDeclKind::Interface(_)
            | TypeDeclKind::Service(_)
            | TypeDeclKind::Database(_)
            | TypeDeclKind::Styles(_) => 11,
            TypeDeclKind::Enum(_) => 10,
            TypeDeclKind::Record(_) if t.case.is_some() => 22,
            TypeDeclKind::Record(_) | TypeDeclKind::Error(_) | TypeDeclKind::Alias(_) | TypeDeclKind::Newtype(_) => 23,
        };
        out.push((t.name.span, symbol(&t.name.s, kind, t.name.span, t.name.span)));
    }
    for top in &stats {
        match &top.stat.kind {
            StatKind::Fn(def) => {
                let n = def.name.as_ref().expect("a named function");
                out.push((n.span, symbol(&n.s, 12, top.stat.span, n.span)));
            }
            StatKind::Local(names, _) => {
                out.extend(names.iter().map(|(n, _)| (n.span, symbol(&n.s, 13, top.stat.span, n.span))));
            }
            _ => {}
        }
    }
    out.sort_by_key(|(at, _)| *at);
    out.into_iter().map(|(_, s)| s).collect::<Vec<_>>().into()
}

// Positions and paths ---------------------------------------------------------------------

/// The protocol counts characters in UTF-16 units.
fn offset(text: &str, line: usize, character: usize) -> usize {
    let start = match line {
        0 => 0,
        n => text.match_indices('\n').nth(n - 1).map_or(text.len(), |(i, _)| i + 1),
    };
    let mut units = 0;
    for (i, c) in text[start..].char_indices() {
        if units >= character || c == '\n' {
            return start + i;
        }
        units += c.len_utf16();
    }
    text.len()
}

fn position(text: &str, at: u32) -> Json {
    let at = (at as usize).min(text.len());
    let start = text[..at].rfind('\n').map_or(0, |i| i + 1);
    let line = text[..start].matches('\n').count();
    let character = text[start..at].encode_utf16().count();
    object! { "line" => line as u32, "character" => character as u32 }
}

fn range(text: &str, span: Span) -> Json {
    object! { "start" => position(text, span.start), "end" => position(text, span.end) }
}

fn path_of(uri: &str) -> PathBuf {
    let raw = uri.strip_prefix("file://").unwrap_or(uri).as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < raw.len() {
        let hex = raw.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()).filter(|_| raw[i] == b'%') {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(raw[i]);
                i += 1;
            }
        }
    }
    let path = String::from_utf8_lossy(&out).to_string();
    // On Windows, `/c:/x` is `c:/x`.
    let drive = path.as_bytes().get(2) == Some(&b':');
    PathBuf::from(if drive { &path[1..] } else { &path })
}

fn to_uri(path: &Path) -> String {
    let path = path.display().to_string().replace('\\', "/");
    let mut out = String::from(if path.starts_with('/') { "file://" } else { "file:///" });
    for b in path.bytes() {
        match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b => out += &format!("%{b:02X}"),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_count_utf16_units() {
        let text = "ab\n😀é = x\n";
        let x = text.find('x').expect("x");
        assert_eq!(offset(text, 1, 6), x);
        assert_eq!(position(text, x as u32).to_string(), r#"{"line":1,"character":6}"#);
        assert_eq!(offset(text, 0, 99), 2);
        assert_eq!(offset(text, 99, 0), text.len());
    }

    #[test]
    fn uris_and_paths() {
        assert_eq!(path_of("file:///a%20b/%C3%A9.joon"), PathBuf::from("/a b/é.joon"));
        assert_eq!(to_uri(Path::new("/a b/é.joon")), "file:///a%20b/%C3%A9.joon");
        assert_eq!(path_of("file:///c%3A/x.joon"), PathBuf::from("c:/x.joon"));
        assert_eq!(path_of("file:///100%"), PathBuf::from("/100%"));
    }
}
