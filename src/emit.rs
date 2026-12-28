//! Writing Lua. Every statement stays on its source line, so Lua's own error
//! messages point to the right place.

use std::collections::{BTreeMap, BTreeSet, HashSet};

use crate::ast::*;
use crate::browser::{self, gives};
use crate::check::{besides, CastTo, Const, Inside, MatchNote, Notes, Shape, Table, Test, UnitTest, View};
use crate::diag::{Diag, Span};
use crate::html::Hole;
use crate::lexer::KEYWORDS;
use crate::scan::Scan;

mod fuse;

use fuse::End;

/// LuaJIT's limits. Lua 5.4 allows the same locals and more captures.
const MAX_LOCALS: usize = 200;
const MAX_CAPTURES: usize = 60;
/// The most parts of HTML that are joined at once. A list of texts takes 50 registers at most, and
/// this takes fewer.
const MAX_JOINED: usize = 20;

/// The locals of one Lua function being written, to notice Lua's limits.
struct Frame {
    locals: Vec<(String, usize)>,
    captures: BTreeSet<usize>,
    span: Span,
}

struct Emitter<'a> {
    module: &'a str,
    notes: &'a Notes,
    lines: Vec<&'a str>,
    text: &'a str,
    out: String,
    line: u32,
    /// Writing the function of `x |> f`, which stays on the line of `x`.
    piped: bool,
    /// What the runtime module is called, avoiding the program's names.
    rt: String,
    /// The same for what a `match` looks at.
    value: String,
    tag: String,
    /// What each of `Notes::tables` is called.
    tables: Vec<String>,
    /// What the list of `Notes::kinds` is called.
    kinds: String,
    /// What a function is told about its types, with the start of its definition behind it.
    shapes: String,
    frames: Vec<Frame>,
    next_local: usize,
    diags: Vec<Diag>,
    /// Every word in the source.
    words: HashSet<String>,
    /// Names in use by the chains around this place; see fuse.rs.
    fused: Vec<String>,
    /// The lines of a `route` that other websites may send to, and which ones.
    sites: Vec<(String, String, Expr)>,
    /// The lines that browsers may load early, and those that links have to leave out.
    early: Vec<(String, Vec<String>)>,
}

/// What to do with the value of a `match` that is written as statements.
#[derive(Clone, Copy)]
enum Use<'a> {
    Drop,
    Return,
    /// Assign it to this variable.
    Set(&'a str),
}

/// Whether a `match` can set a variable called `name` case by case, which must not
/// hide that name.
fn can_set(name: &str, value: &Expr) -> bool {
    matches!(value.kind, ExprKind::Match(..)) && !Scan::expr(value).bound.contains(name)
}

/// When a case applies, but for its own `if`. `None` for always.
fn condition(note: &MatchNote, case: usize, key: &str, value: &str) -> Option<String> {
    let one_of = |place: &str, all: &[String]| {
        let all: Vec<String> = all.iter().map(|t| format!("{place} == {t}")).collect();
        all.join(" or ")
    };
    let first = match &note.tests[case] {
        Test::Rest => None,
        Test::Ok => Some(format!("{key} == true")),
        Test::Nil => Some(format!("{key} == nil")),
        Test::Some => note.may_be_nil.then(|| format!("{key} ~= nil")),
        Test::Texts(all) => Some(one_of(key, all)),
    };
    let inside = note.insides[case].tests.iter().map(|(path, all)| match all.as_slice() {
        [] => format!("{value}{path} ~= nil"),
        all => one_of(&format!("{value}{path}"), all),
    });
    let all: Vec<String> = first.into_iter().chain(inside).collect();
    match all.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        _ => {
            let all = all.into_iter().map(|c| if c.contains(" or ") { format!("({c})") } else { c });
            Some(all.collect::<Vec<_>>().join(" and "))
        }
    }
}

/// Whether Lua takes this as the name of a field without quotes.
fn is_name(s: &str) -> bool {
    let word = s.chars().all(|c| c == '_' || c.is_ascii_alphanumeric());
    word && !s.starts_with(|c: char| c.is_ascii_digit()) && !s.is_empty() && !KEYWORDS.contains(&s)
}

/// `.kind` or `["@type"]`, to go after a value.
pub(crate) fn access(field: &str) -> String {
    if is_name(field) {
        format!(".{field}")
    } else {
        format!("[{}]", lua_string(field))
    }
}

/// `kind = "paid"`, inside a table.
fn entry(field: &str, text: &str) -> String {
    let key = if is_name(field) { field.to_string() } else { format!("[{}]", lua_string(field)) };
    format!("{key} = {}", lua_string(text))
}

/// Which part of a module to write.
#[derive(Clone, Copy)]
pub enum Want<'a> {
    Module,
    /// The module that the program starts with, which also runs `main`.
    Entry,
    /// What the compiler runs to check what records derive.
    Derives,
    /// What the compiler runs to work out a constant: Lua that gives a function.
    Const(&'a Const),
}

/// Write a checked module as Lua.
pub fn emit(module: &str, ast: &Module, notes: &Notes, text: &str, want: Want) -> Result<String, Vec<Diag>> {
    let mut e = Emitter {
        module,
        notes,
        lines: text.lines().collect(),
        text,
        out: String::new(),
        line: 1,
        piped: false,
        rt: runtime_name(text),
        value: unused_name(text, "value"),
        tag: unused_name(text, "tag"),
        kinds: unused_name(text, "kinds"),
        shapes: unused_name(text, "shapes"),
        tables: Vec::new(),
        frames: Vec::new(),
        next_local: 0,
        diags: Vec::new(),
        words: words(text).map(str::to_string).collect(),
        fused: Vec::new(),
        sites: Vec::new(),
        early: Vec::new(),
    };
    e.name_tables(ast, text);
    e.module(ast, want);
    if e.diags.is_empty() {
        Ok(e.out)
    } else {
        Err(e.diags)
    }
}

/// A string literal on one line.
pub fn lua_string(s: &str) -> String {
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

/// `rt`, or the first of `rt1`, `rt2` and so on that the source doesn't contain.
pub fn runtime_name(text: &str) -> String {
    unused_name(text, "rt")
}

fn words(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
}

fn unused_name(text: &str, base: &str) -> String {
    let words: HashSet<&str> = words(text).collect();
    let mut name = base.to_string();
    let mut n = 0;
    while words.contains(name.as_str()) {
        n += 1;
        name = format!("{base}{n}");
    }
    name
}

fn is_test(top: &TopStat) -> bool {
    matches!(&top.stat.kind, StatKind::Fn(def) if def.test().is_some())
}

/// The parts of `a and b and c`, which all have to hold.
fn conjuncts<'e>(e: &'e Expr, out: &mut Vec<&'e Expr>) {
    match &e.bare().kind {
        ExprKind::Binary("and", a, b) => {
            conjuncts(a, out);
            conjuncts(b, out);
        }
        _ => out.push(e),
    }
}

impl Emitter<'_> {
    // Text -----------------------------------------------------------------------

    fn put(&mut self, s: &str) {
        self.line += s.matches('\n').count() as u32;
        self.out.push_str(s);
    }

    /// Move down to a source line, copying its indentation.
    fn sync(&mut self, at: Span) {
        if at.line <= self.line || self.piped {
            return;
        }
        while self.out.ends_with(' ') {
            self.out.pop();
        }
        while self.line < at.line {
            self.put("\n");
        }
        let line = self.lines.get(at.line as usize - 1).copied().unwrap_or("");
        let indent = &line[..line.len() - line.trim_start().len()];
        self.out.push_str(indent);
    }

    /// Go to a source line, or add a space if already there.
    fn space(&mut self, at: Span) {
        if at.line > self.line {
            self.sync(at);
        } else if !self.out.is_empty() && !self.out.ends_with([' ', '\n']) {
            self.put(" ");
        }
    }

    // Scopes ------------------------------------------------------------------------

    fn open_frame(&mut self, span: Span) {
        self.frames.push(Frame { locals: Vec::new(), captures: BTreeSet::new(), span });
    }

    fn close_frame(&mut self) {
        let f = self.frames.pop().expect("a frame");
        if f.captures.len() > MAX_CAPTURES {
            let msg =
                format!("this uses {} variables from outside it, and LuaJIT allows {MAX_CAPTURES}", f.captures.len());
            self.diags.push(Diag::new(f.span, msg).note("put related variables in one record"));
        }
    }

    fn local(&mut self, name: &str, span: Span) {
        let id = self.next_local;
        self.next_local += 1;
        let locals = &mut self.frames.last_mut().expect("a frame").locals;
        locals.push((name.to_string(), id));
        if locals.len() == MAX_LOCALS + 1 {
            let d = Diag::new(
                span,
                format!("Lua allows {MAX_LOCALS} local variables in one function, and this is one more"),
            );
            self.diags.push(d.note("functions and imports at the top of a module count too"));
        }
    }

    fn mark(&self) -> usize {
        self.frames.last().expect("a frame").locals.len()
    }

    fn release(&mut self, mark: usize) {
        self.frames.last_mut().expect("a frame").locals.truncate(mark);
    }

    /// Note a use of a variable, which may capture it from an outer function.
    fn used(&mut self, name: &str) {
        for depth in (0..self.frames.len()).rev() {
            let found = self.frames[depth].locals.iter().rev().find(|(n, _)| n == name).map(|(_, id)| *id);
            if let Some(id) = found {
                for f in &mut self.frames[depth + 1..] {
                    f.captures.insert(id);
                }
                return;
            }
        }
    }

    fn runtime(&mut self, member: &str) {
        let rt = self.rt.clone();
        self.used(&rt);
        self.put(&format!("{rt}.{member}("));
    }

    /// The first of `name`, `name1` and so on that the source doesn't contain.
    fn unused(&self, name: &str) -> String {
        unused_name(&self.lines.join("\n"), name)
    }

    /// Decide what the tables with functions of records are called. A record of this
    /// module has one already, which another variable may hide.
    fn name_tables(&mut self, ast: &Module, text: &str) {
        let own = |name: &String| ast.types.iter().any(|t| t.name.s == *name);
        for (i, table) in self.notes.tables.iter().enumerate() {
            let hidden = |name: &String| ast.stats.iter().any(|t| Scan::stat(&t.stat).declared.contains(name));
            self.tables.push(match table {
                Table::Record(module, name) if *module == self.module && own(name) && !hidden(name) => name.clone(),
                Table::Record(_, name) => unused_name(text, &format!("{name}_{i}")),
                Table::Union(_) => unused_name(text, &format!("records_{i}")),
            });
        }
    }

    fn table_source(&self, (module, name): &(String, String)) -> String {
        if *module == self.module {
            name.clone()
        } else {
            format!("require(\"{module}\").{name}")
        }
    }

    fn put_tables(&mut self, start: Span) {
        for (table, name) in self.notes.tables.iter().zip(self.tables.clone()) {
            let source = match table {
                Table::Record(_, of) if *of == name => continue,
                Table::Record(module, of) => self.table_source(&(module.clone(), of.clone())),
                Table::Union(cases) => {
                    let all: Vec<String> = cases
                        .iter()
                        .map(|(text, place)| format!("[{}] = {}", lua_string(text), self.table_source(place)))
                        .collect();
                    format!("{{ {} }}", all.join(", "))
                }
            };
            self.put(&format!("; local {name} = {source}"));
            self.local(&name, start);
        }
    }

    /// Write a value that finds its methods by itself.
    fn view(&mut self, view: &View, value: impl FnOnce(&mut Self)) {
        let table = self.tables[view.table].clone();
        self.used(&table);
        self.runtime(if view.tag.is_some() { "viewUnion" } else { "view" });
        value(self);
        self.put(&match &view.tag {
            Some(tag) => format!(", {}, {table})", lua_string(tag)),
            None => format!(", {table})"),
        });
    }

    // Modules --------------------------------------------------------------------------

    fn module(&mut self, ast: &Module, want: Want) {
        let kept = |i: usize| match want {
            // Only the tests of the file that `luajoon test` was given run.
            Want::Module if is_test(&ast.stats[i]) => false,
            Want::Module | Want::Entry => !self.notes.dropped.contains(&i),
            Want::Derives => false,
            Want::Const(c) => c.needs.contains(&i) || c.item == i,
        };
        let stats: Vec<(usize, &TopStat)> = ast.stats.iter().enumerate().filter(|(i, _)| kept(*i)).collect();
        let imports: HashSet<String> = match want {
            Want::Module | Want::Entry => {
                self.notes.value_imports.difference(&self.notes.dropped_imports).cloned().collect()
            }
            Want::Derives | Want::Const(_) => {
                let scans: Vec<Scan> = stats.iter().map(|(_, t)| Scan::stat(&t.stat)).collect();
                let casts = scans.iter().any(|s| s.casts);
                let used: HashSet<String> = scans.into_iter().flat_map(|s| s.names).collect();
                let reads = casts || self.notes.made.iter().any(|(n, ..)| used.contains(n));
                let checks = self.notes.checks.iter().filter(|_| reads).map(|(.., f)| f.clone()).collect::<Vec<_>>();
                used.into_iter()
                    .chain(checks)
                    .chain(self.notes.with.iter().map(|(_, f, _)| f.clone()))
                    .filter(|n| self.notes.value_imports.contains(n))
                    .collect()
            }
        };
        let start = Span { line: 1, ..Span::default() };
        self.open_frame(start);
        let rt = self.rt.clone();
        self.put(&format!("local {rt} = require(\"luajoon.lang\")"));
        self.local(&rt, start);
        for imp in &ast.imports {
            let names: Vec<&str> = imp.names.iter().map(|n| n.s.as_str()).filter(|n| imports.contains(*n)).collect();
            if names.is_empty() {
                continue;
            }
            let values: Vec<String> = names.iter().map(|n| format!("require(\"{}\").{n}", imp.from)).collect();
            self.put("; ");
            self.sync(imp.names[0].span);
            self.put(&format!("local {} = {}", names.join(", "), values.join(", ")));
            names.iter().for_each(|n| self.local(n, imp.from_span));
        }
        if !self.notes.made.is_empty() {
            let names: Vec<&str> = self.notes.made.iter().map(|(n, ..)| n.as_str()).collect();
            let tables = vec!["{}"; names.len()];
            self.put(&format!("; local {} = {}", names.join(", "), tables.join(", ")));
            names.iter().for_each(|n| self.local(n, start));
            for (name, function, args) in self.notes.made.iter().filter(|(_, f, _)| !f.is_empty()) {
                self.put("; ");
                self.runtime(function);
                self.put(&format!("{name}, {args})"));
            }
        }
        let runs = !self.notes.browser.is_empty() || !self.notes.starts.is_empty();
        if runs && matches!(want, Want::Module | Want::Entry) {
            let table = |all: &BTreeMap<String, String>| {
                let all: Vec<String> = all.iter().map(|(n, js)| format!("[\"{n}\"] = {}", lua_string(js))).collect();
                format!("{{ {} }}", all.join(", "))
            };
            self.put("; ");
            self.runtime("browser");
            self.put(&format!("{}, {})", table(&self.notes.browser), table(&self.notes.starts)));
        }
        for (name, cases) in &self.notes.enums {
            self.put("; ");
            self.runtime("cases");
            self.put(&format!("{name}, {{ {} }})", cases.join(", ")));
        }
        for (record, function, args) in &self.notes.with {
            self.put("; ");
            self.runtime("deriveWith");
            self.put(&format!("{record}, {args}, {function})"));
        }
        self.put_tables(start);
        if !self.notes.kinds.is_empty() {
            let name = self.kinds.clone();
            self.put(&format!("; local {name} = "));
            self.runtime("kinds");
            self.put(&format!("{{ {} }})", self.notes.kinds.join(", ")));
            self.local(&name, start);
        }
        let is_kept = |n: &&str| {
            stats
                .iter()
                .any(|(_, t)| matches!(&t.stat.kind, StatKind::Fn(d) if d.name.as_ref().is_some_and(|d| d.s == *n)))
        };
        let forward: Vec<&str> = self.notes.forward.iter().map(String::as_str).filter(is_kept).collect();
        if !forward.is_empty() {
            let names = forward;
            self.put(&format!("; local {}", names.join(", ")));
            names.iter().for_each(|n| self.local(n, start));
        }
        for (record, field, function) in &self.notes.checks {
            // While compiling, only what is needed is there.
            if imports.contains(function) || is_kept(&function.as_str()) {
                self.put("; ");
                self.runtime("check");
                self.put(&format!("{record}, \"{field}\", \"{function}\", function(v) return {function}(v) end)"));
            }
        }
        for (i, top) in stats {
            match (&top.stat.kind, want) {
                (_, Want::Const(c)) if c.item == i => {}
                (StatKind::Local(names, _), _) if top.early => {
                    if top.stat.span.line <= self.line {
                        self.put("; ");
                    } else {
                        self.sync(top.stat.span);
                    }
                    let (name, value) = (&names[0].0, self.notes.values.get(&i).map_or("nil", String::as_str));
                    self.put(&format!("local {} = {value}", name.s));
                    self.local(&name.s, name.span);
                }
                _ => self.separated(&top.stat),
            }
        }
        if let Want::Const(c) = want {
            if let StatKind::Local(_, values) = &ast.stats[c.item].stat.kind {
                // Functions below it may already have used its line.
                self.put("; return function() return ");
                self.open_frame(ast.stats[c.item].stat.span);
                self.expr(&values[0]);
                self.close_frame();
                self.put(" end");
            }
            self.put("\n");
            return self.close_frame();
        }
        // After the variables that these can name.
        for (i, (method, path, sites)) in std::mem::take(&mut self.sites).into_iter().enumerate() {
            self.put("; ");
            self.runtime("from");
            let key = format!("{}#{i}", self.module);
            self.put(&format!("{}, \"{method}\", {}, ", lua_string(&key), lua_string(&path)));
            self.expr(&sites);
            self.put(")");
        }
        for (i, (path, besides)) in std::mem::take(&mut self.early).into_iter().enumerate() {
            self.put("; ");
            self.runtime("prefetch");
            let key = format!("{}#{i}", self.module);
            let besides: Vec<String> = besides.iter().map(|p| lua_string(p)).collect();
            self.put(&format!("{}, {}, {{ {} }})", lua_string(&key), lua_string(&path), besides.join(", ")));
        }
        if let (Want::Entry, true) = (want, self.notes.has_main || self.notes.has_tests) {
            self.put("\n");
            self.runtime(if self.notes.has_main { "main" } else { "runTests" });
            self.put(if self.notes.has_main { "main)" } else { ")" });
        }
        let mut exports: Vec<String> = self.notes.made.iter().map(|(n, ..)| n.clone()).collect();
        for top in ast.stats.iter().filter(|t| t.exported) {
            match &top.stat.kind {
                StatKind::Fn(def) => exports.extend(def.name.iter().map(|n| n.s.clone())),
                StatKind::Local(names, _) => exports.extend(names.iter().map(|(n, _)| n.s.clone())),
                _ => {}
            }
        }
        if !exports.is_empty() {
            let fields: Vec<String> = exports.iter().map(|n| format!("{n} = {n}")).collect();
            self.put(&format!("\nreturn {{ {} }}", fields.join(", ")));
        }
        self.put("\n");
        self.close_frame();
    }

    // Statements --------------------------------------------------------------------------

    /// Write a statement after another one.
    fn separated(&mut self, st: &Stat) {
        let before = self.out.len();
        if st.span.line <= self.line {
            self.put("; ");
        } else {
            self.sync(st.span);
        }
        let at = self.out.len();
        self.stat(st);
        // Lua would read `f` and `(g)()` on the next line as one call.
        if self.out[at..].starts_with('(') && !self.out[before..].starts_with(';') {
            self.out.insert(before, ';');
        }
    }

    /// Write a block, up to but not including its closing word.
    fn block(&mut self, b: &Block) {
        let mark = self.mark();
        self.stats(b);
        self.release(mark);
        self.space(b.close);
    }

    fn stats(&mut self, b: &Block) {
        for (i, st) in b.stats.iter().enumerate() {
            if i == 0 {
                self.space(st.span);
                self.stat(st);
            } else {
                self.separated(st);
            }
        }
    }

    fn stat(&mut self, st: &Stat) {
        match &st.kind {
            StatKind::Local(names, values)
                if matches!((names.as_slice(), values.as_slice()), ([(n, _)], [v])
                if can_set(&n.s, v) && !Scan::expr(v).names.contains(&n.s)) =>
            {
                let name = &names[0].0;
                self.put(&format!("local {}", name.s));
                self.local(&name.s, name.span);
                self.put("; ");
                self.match_stat(&values[0], Use::Set(&name.s));
            }
            StatKind::Local(names, values) if matches!((names.as_slice(), values.as_slice()), ([(n, _)], [v]) if self.chain_for(&n.s, v).is_some()) =>
            {
                let name = &names[0].0;
                if let Some(chain) = self.chain_for(&name.s, &values[0]) {
                    self.put(&format!("local {}; ", name.s));
                    self.local(&name.s, name.span);
                    self.fused(chain, End::Use(Use::Set(&name.s)));
                }
            }
            StatKind::Local(names, values) => {
                let list: Vec<&str> = names.iter().map(|(n, _)| n.s.as_str()).collect();
                self.put(&format!("local {}", list.join(", ")));
                if !values.is_empty() {
                    self.put(" = ");
                    self.list(values);
                }
                names.iter().for_each(|(n, _)| self.local(&n.s, n.span));
            }
            StatKind::Assign(targets, values)
                if matches!((targets.as_slice(), values.as_slice()),
                ([Expr { kind: ExprKind::Name(n), .. }], [v]) if can_set(n, v)) =>
            {
                if let ExprKind::Name(n) = &targets[0].kind {
                    self.used(n);
                    self.match_stat(&values[0], Use::Set(n));
                }
            }
            StatKind::Assign(targets, values)
                if matches!((targets.as_slice(), values.as_slice()),
                ([Expr { kind: ExprKind::Name(_), .. }], [v]) if self.chain_stat(v).is_some()) =>
            {
                if let (ExprKind::Name(n), Some(chain)) = (&targets[0].kind, self.chain_stat(&values[0])) {
                    self.used(n);
                    self.fused(chain, End::Use(Use::Set(n)));
                }
            }
            StatKind::Assign(targets, values) => {
                self.list(targets);
                self.put(" = ");
                self.list(values);
            }
            StatKind::Expr(e) if matches!(e.kind, ExprKind::Match(..)) => self.match_stat(e, Use::Drop),
            StatKind::Expr(Expr { id, kind: ExprKind::Call(_, args), .. }) if self.notes.asserts.contains(id) => {
                self.assertion(args);
            }
            StatKind::Expr(e) => match self.chain_stat(e) {
                Some(chain) => self.fused(chain, End::Use(Use::Drop)),
                None => self.expr(e),
            },
            StatKind::Do(b) => {
                self.put("do");
                self.block(b);
                self.put("end");
            }
            StatKind::While(cond, body) => {
                self.put("while ");
                self.expr(cond);
                self.put(" do");
                self.loop_block(body);
                self.put("end");
            }
            StatKind::Repeat(body, cond) => {
                self.put("repeat");
                if Scan::block(body).continues {
                    self.loop_block(body);
                    self.put("until ");
                    return self.expr(cond);
                }
                let mark = self.mark();
                self.stats(body);
                self.space(body.close);
                self.put("until ");
                self.expr(cond);
                self.release(mark);
            }
            StatKind::If(arms, other) => {
                for (i, (cond, body)) in arms.iter().enumerate() {
                    self.put(if i == 0 { "if " } else { "elseif " });
                    self.expr(cond);
                    self.put(" then");
                    self.block(body);
                }
                if let Some(b) = other {
                    self.put("else");
                    self.block(b);
                }
                self.put("end");
            }
            StatKind::NumFor(name, bounds, body) => {
                self.put(&format!("for {} = ", name.s));
                self.list(bounds);
                self.for_body(&[name], 3, body);
            }
            StatKind::GenFor(names, iter, body) => {
                if let Some(chain) = names.first().and_then(|n| self.chain_loop(n, iter, body)) {
                    return self.fused(chain, End::Loop(&names[0], body));
                }
                let list: Vec<&str> = names.iter().map(|n| n.s.as_str()).collect();
                if self.notes.over_lists.contains(&iter.id) {
                    let position = self.unused("_");
                    self.put(&format!("for {position}, {} in ", list.join(", ")));
                    self.ipairs();
                    self.expr(iter);
                    self.put(")");
                } else {
                    self.put(&format!("for {} in ", list.join(", ")));
                    self.expr(iter);
                }
                self.for_body(&names.iter().collect::<Vec<_>>(), 4, body);
            }
            StatKind::Fn(def) if def.test().is_some() => {
                self.runtime("test");
                self.put(&format!("{}, function", lua_string(def.test().unwrap_or_default())));
                self.function(def);
                self.put(")");
            }
            StatKind::Fn(def) => {
                let name = def.name.as_ref().expect("a named function");
                let forward = self.frames.len() == 1 && self.notes.forward.contains(&name.s);
                if !forward && def.owner.is_none() {
                    self.put("local ");
                    self.local(&name.s, name.span);
                }
                let lua = name.s.replace(':', ".");
                self.put(&format!("function {lua}"));
                self.function(def);
                if let Some(cached) = &def.cached {
                    self.put(&format!("; {lua} = "));
                    self.runtime("cached");
                    let (shared, waits) = self.notes.cached.get(&def.span.start).copied().unwrap_or_default();
                    self.put(&format!("{lua}, {}, {shared}, {waits})", cached.max));
                }
            }
            StatKind::Provide(given, body) => {
                if Scan::block(body).returns {
                    self.put("return ");
                }
                let many = self.notes.many.contains(&st.span.start);
                if let [Given::Value(value, name)] = given.as_slice() {
                    self.runtime(if many { "provideMany" } else { "provide" });
                    self.put(&format!("\"{}\", ", self.notes.provides[&name.span.start]));
                    self.expr(value);
                } else {
                    self.runtime(if many { "provideAllMany" } else { "provideAll" });
                    self.sources(given[0].expr().id, given);
                }
                self.put(", function()");
                self.open_frame(st.span);
                self.block(body);
                self.close_frame();
                self.put("end)");
            }
            StatKind::Return(values) if matches!(values.as_slice(), [e] if matches!(e.kind, ExprKind::Match(..))) => {
                self.match_stat(&values[0], Use::Return);
            }
            StatKind::Return(values) if matches!(values.as_slice(), [v] if self.chain_stat(v).is_some()) => {
                if let Some(chain) = self.chain_stat(&values[0]) {
                    self.fused(chain, End::Use(Use::Return));
                }
            }
            StatKind::Return(values) => {
                self.put("return");
                if !values.is_empty() {
                    self.put(" ");
                    self.list(values);
                }
            }
            StatKind::Break => self.put("break"),
            StatKind::Continue => self.put("goto continue"),
        }
    }

    /// The body of a loop. `continue` jumps behind a block of its own, because Lua
    /// doesn't jump over the definition of a local.
    fn loop_block(&mut self, body: &Block) {
        let inner = Scan::block(body).continues;
        if inner {
            self.put(" do");
        }
        self.block(body);
        if inner {
            self.put("end ::continue:: ");
        }
    }

    /// `hidden` is how many locals Lua itself uses to run the loop.
    fn for_body(&mut self, names: &[&Name], hidden: usize, body: &Block) {
        self.put(" do");
        let mark = self.mark();
        for _ in 0..hidden {
            self.local("(for)", names[0].span);
        }
        names.iter().for_each(|n| self.local(&n.s, n.span));
        self.loop_block(body);
        self.put("end");
        self.release(mark);
    }

    /// Parameters, body and `end`.
    fn function(&mut self, def: &FnDef) {
        self.open_frame(def.span);
        let mut names: Vec<&str> = def.params.iter().map(|p| p.name.s.as_str()).collect();
        names.extend(def.rest.iter().map(|_| "..."));
        self.put(&format!("({})", names.join(", ")));
        def.params.iter().for_each(|p| self.local(&p.name.s, p.name.span));
        if self.notes.makers.contains(&def.span.start) {
            let name = format!("{}_{}", self.shapes, def.span.start);
            self.put(&format!(" local {name} = "));
            self.runtime("shapes");
            self.put(");");
            self.local(&name, def.span);
        }
        for p in &def.params {
            if let Some(value) = &p.default {
                self.put(&format!(" if {0} == nil then {0} = ", p.name.s));
                self.expr(value);
                self.put(" end;");
            }
        }
        if let Some(p) = &def.rest {
            self.put(&format!(" local {} = {{ ... }};", p.name.s));
            self.local(&p.name.s, p.name.span);
        }
        match &def.body {
            FnBody::Block(b) => self.block(b),
            FnBody::Expr(e) if matches!(e.kind, ExprKind::Match(..)) => {
                self.space(e.span);
                self.match_stat(e, Use::Return);
                self.put(" ");
            }
            FnBody::Expr(e) if self.chain_stat(e).is_some() => {
                self.space(e.span);
                if let Some(chain) = self.chain_stat(e) {
                    self.fused(chain, End::Use(Use::Return));
                }
                self.put(" ");
            }
            FnBody::Expr(e) => {
                self.space(e.span);
                self.put("return ");
                self.expr(e);
                self.put(" ");
            }
        }
        self.put("end");
        self.close_frame();
    }

    // Expressions -------------------------------------------------------------------------------

    fn list(&mut self, all: &[Expr]) {
        for (i, e) in all.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            self.expr(e);
        }
    }

    fn expr(&mut self, e: &Expr) {
        if let Some(view) = self.notes.views.get(&e.id) {
            return self.view(view, |s| s.plain_expr(e));
        }
        self.plain_expr(e);
    }

    fn plain_expr(&mut self, e: &Expr) {
        let truncate = self.notes.truncate.contains(&e.id);
        if truncate {
            self.put("(");
        }
        if let Some(shapes) = self.notes.shapes.get(&e.id) {
            self.shaped(e, shapes);
        } else {
            self.expr_inner(e);
        }
        if truncate {
            self.put(")");
        }
    }

    /// A function with a description of the types that it can't know itself.
    fn shaped(&mut self, e: &Expr, shapes: &[Option<Shape>]) {
        self.sync(e.span);
        self.runtime("shaped");
        self.expr_inner(e);
        self.put(", { ");
        let kinds = self.kinds.clone();
        for (i, shape) in shapes.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            let Some(shape) = shape else {
                self.put("nil");
                continue;
            };
            self.used(&kinds);
            let kind = format!("{kinds}[{}]", shape.kind);
            let Some(of) = shape.of else {
                self.put(&kind);
                continue;
            };
            let known = format!("{}_{of}", self.shapes);
            self.used(&known);
            self.put(&format!("{{ within = {kind}, shapes = {known} }}"));
        }
        self.put(" })");
    }

    fn expr_inner(&mut self, e: &Expr) {
        self.sync(e.span);
        if let Some((table, name)) = self.notes.operators.get(&e.id) {
            return self.operator(e, *table, name);
        }
        if let (ExprKind::Binary(op, a, b), Some(test)) = (&e.kind, self.notes.is_unit.get(&e.id)) {
            return self.unit_test(op, if test.on_left { b } else { a }, test);
        }
        if let Some(unit) = self.unit(e) {
            return self.put(&unit);
        }
        match &e.kind {
            ExprKind::Call(_, args) if self.notes.erased.contains(&e.id) => {
                let bare = matches!(
                    args[0].kind,
                    ExprKind::Name(_)
                        | ExprKind::Field(..)
                        | ExprKind::Index(..)
                        | ExprKind::Call(..)
                        | ExprKind::Num(_)
                        | ExprKind::Str(_)
                        | ExprKind::Text(_)
                        | ExprKind::Paren(_)
                );
                self.put(if bare { "" } else { "(" });
                self.expr(&args[0]);
                self.put(if bare { "" } else { ")" });
            }
            ExprKind::Nil => self.put("nil"),
            ExprKind::Bool(b) => self.put(if *b { "true" } else { "false" }),
            ExprKind::Num(s) | ExprKind::Str(s) => self.put(s),
            ExprKind::Name(n) => match self.notes.services.get(&e.id).cloned() {
                Some(id) => {
                    self.runtime("use");
                    self.put(&format!("\"{id}\")"));
                }
                None => {
                    self.used(n);
                    self.put(n);
                }
            },
            ExprKind::Paren(inner) => {
                self.put("(");
                self.expr(inner);
                self.put(")");
            }
            ExprKind::Field(base, _) if self.notes.classes.contains_key(&base.id) => {
                let class = lua_string(&self.notes.classes[&base.id]);
                self.put(&class);
            }
            ExprKind::Field(base, name) => {
                self.expr(base);
                self.put(&format!(".{}", name.s));
            }
            ExprKind::Index(base, index) => {
                self.expr(base);
                self.put("[");
                self.bracketed(index);
                self.put("]");
            }
            ExprKind::Call(_, args) if self.notes.asserts.contains(&e.id) => {
                // A call that a function returns would hide where it stands from Lua's messages.
                self.put("(");
                self.assertion(args);
                self.put(")");
            }
            ExprKind::Call(f, args) => {
                self.callee(f, args);
                self.put("(");
                self.arguments(e, args);
                self.put(")");
            }
            ExprKind::Text(parts) => {
                self.put("(");
                if let Some(TextPart::Value(_)) = parts.first() {
                    self.put("\"\" .. ");
                }
                for (i, part) in parts.iter().enumerate() {
                    if i > 0 {
                        self.put(" .. ");
                    }
                    match part {
                        TextPart::Ready(raw) => self.put(raw),
                        TextPart::Value(e) if matches!(e.kind, ExprKind::Binary(..) | ExprKind::Unary(..)) => {
                            self.put("(");
                            self.expr(e);
                            self.put(")");
                        }
                        TextPart::Value(e) => self.expr(e),
                    }
                }
                self.put(")");
            }
            ExprKind::Spread(list) => {
                self.runtime("unpack");
                self.expr(list);
                self.put(")");
            }
            ExprKind::Method(base, name, args) if self.notes.sends.contains_key(&e.id) => {
                let view = &self.notes.sends[&e.id];
                if view.tag.is_some() {
                    self.view(view, |s| s.expr(base));
                    self.put(&format!(":{}(", name.s));
                } else {
                    let table = self.tables[view.table].clone();
                    self.used(&table);
                    self.put(&format!("{table}.{}(", name.s));
                    self.expr(base);
                    if !args.is_empty() {
                        self.put(", ");
                    }
                }
                self.list(args);
                self.put(")");
            }
            ExprKind::Method(base, name, args) if self.notes.lists.contains_key(&e.id) => {
                if let Some(chain) = self.chain_expr(e) {
                    self.put("(function() ");
                    self.open_frame(e.span);
                    self.fused(chain, End::Use(Use::Return));
                    self.close_frame();
                    return self.put(" end)()");
                }
                self.runtime(&format!("{}.{}", self.notes.lists[&e.id], name.s));
                self.expr(base);
                if !args.is_empty() {
                    self.put(", ");
                    self.list(args);
                }
                self.put(")");
            }
            ExprKind::Method(base, name, args) => {
                // Lua takes no method right after a literal.
                let literal = matches!(&base.kind, ExprKind::Call(_, args)
                    if self.notes.erased.contains(&base.id) && matches!(args[0].kind, ExprKind::Str(_)));
                self.put(if literal { "(" } else { "" });
                self.callee(base, args);
                self.put(if literal { ")" } else { "" });
                self.put(&format!(":{}(", name.s));
                self.list(args);
                self.put(")");
            }
            ExprKind::Table(items) | ExprKind::Construct(_, items) => match items.split_first() {
                Some((Item::Copy(base), rest)) => self.copy(e, base, rest),
                _ => self.table(e, items, Vec::new()),
            },
            ExprKind::Unary(op, inner) => {
                // Two minus signs in a row would start a comment.
                if *op == "-" && self.out.ends_with('-') {
                    self.put(" ");
                }
                self.put(op);
                if *op == "not" {
                    self.put(" ");
                }
                self.expr(inner);
            }
            ExprKind::Binary(op, a, b) => {
                self.expr(a);
                self.put(&format!(" {op} "));
                self.expr(b);
            }
            ExprKind::Fail(value) => {
                self.runtime("fail");
                self.expr(value);
                self.put(")");
            }
            ExprKind::Cast(inner, _) => {
                let kind = self.cast_kind(e.id);
                self.runtime("cast");
                // The value comes last, since a call may give more than one.
                self.put(&format!("{kind}, "));
                self.expr(inner);
                self.put(")");
            }
            ExprKind::Fn(def) => {
                self.put("function");
                self.function(def);
            }
            ExprKind::Layer(name, def) => {
                self.runtime("layer");
                self.put(&format!("\"{}\", function", self.notes.provides[&name.span.start]));
                self.function(def);
                self.put(")");
            }
            ExprKind::Cookie(decl) => {
                self.runtime("cookie");
                self.put(&format!("\"{}\", {}, ", decl.name.s, self.notes.cookies[&e.id]));
                match &decl.start {
                    // Worked out each time, so that nobody can change it for the next visitor.
                    Some(start) => {
                        self.put("function() return ");
                        self.open_frame(start.span);
                        self.expr(start);
                        self.close_frame();
                        self.put(" end");
                    }
                    None => self.put("nil"),
                }
                let seconds = decl.seconds.map_or("nil".to_string(), |s| s.to_string());
                self.put(&format!(", {seconds}"));
                if let Some(domain) = &decl.domain {
                    self.put(", ");
                    self.expr(domain);
                }
                self.put(")");
            }
            ExprKind::Html(parts) => self.html(parts),
            ExprKind::Route(req, arms) => {
                self.runtime("route");
                self.expr(req);
                self.put(&format!(", {}, {{ ", lua_string(&self.notes.routes[&e.id])));
                for (i, arm) in arms.iter().enumerate() {
                    if i > 0 {
                        self.put(", ");
                    }
                    let names: Vec<&Name> = arm.names().collect();
                    let list: Vec<&str> = names.iter().map(|n| n.s.as_str()).collect();
                    self.space(arm.body.span);
                    self.put(&format!("function({}) return ", list.join(", ")));
                    self.open_frame(arm.body.span);
                    names.iter().for_each(|n| self.local(&n.s, n.span));
                    self.expr(&arm.body);
                    self.close_frame();
                    self.put(" end");
                }
                self.put(" }");
                let mut before = ", { ";
                for (i, arm) in arms.iter().enumerate() {
                    if let Some(form) = &arm.form {
                        self.put(&format!("{before}[{}] = ", i + 1));
                        self.expr(&form.read);
                        before = ", ";
                    }
                }
                let forms = before == ", ";
                self.put(if forms { " }" } else { "" });
                before = if forms { ", { " } else { ", nil, { " };
                for (i, arm) in arms.iter().enumerate() {
                    if let (Some(route), Some(sites)) = (&arm.route, &arm.from) {
                        self.put(&format!("{before}[{}] = ", i + 1));
                        self.expr(sites);
                        before = ", ";
                        self.sites.push((route.method.clone(), route.path.clone(), sites.clone()));
                    }
                }
                self.put(if before == ", " { " }" } else { "" });
                let early: Vec<usize> = (0..arms.len()).filter(|i| arms[*i].prefetch.is_some()).collect();
                if !early.is_empty() {
                    self.put(match (forms, before == ", ") {
                        (_, true) => ", { ",
                        (true, false) => ", nil, { ",
                        (false, false) => ", nil, nil, { ",
                    });
                    let list: Vec<String> = early.iter().map(|i| format!("[{}] = true", i + 1)).collect();
                    self.put(&format!("{} }}", list.join(", ")));
                }
                for i in early {
                    let path = arms[i].route.as_ref().map_or(String::new(), |r| r.path.clone());
                    self.early.push((path, besides(arms, i).into_iter().map(String::from).collect()));
                }
                self.put(")");
            }
            ExprKind::Layers(all) => {
                self.runtime("layers");
                let given: Vec<Given> = all.iter().cloned().map(Given::Layer).collect();
                self.sources(all[0].id, &given);
                self.put(")");
            }
            ExprKind::Try(inner) => self.expr(inner),
            ExprKind::Expect(inner, message) => {
                let many = self.notes.many_expected.contains(&e.id) && !self.notes.truncate.contains(&e.id);
                self.runtime(if many { "expectMany" } else { "expect" });
                self.expr(message);
                self.put(", ");
                self.attempt(inner);
            }
            ExprKind::Match(..) => {
                self.put("(function() ");
                self.open_frame(e.span);
                self.match_stat(e, Use::Return);
                self.close_frame();
                self.put(" end)()");
            }
        }
    }

    /// A call that may fail, as the function, its arguments and `)`, for `try` and `expect`.
    fn attempt(&mut self, e: &Expr) {
        let e = e.bare();
        self.sync(e.span);
        let rt = self.rt.clone();
        self.used(&rt);
        if let Some((table, name)) = self.notes.operators.get(&e.id) {
            let function = format!("{}.{name}", self.tables[*table]);
            self.used(&self.tables[*table].clone());
            let (op, sides): (&str, Vec<&Expr>) = match &e.kind {
                ExprKind::Unary(op, a) => (*op, vec![&**a]),
                ExprKind::Binary(op, a, b) => (*op, vec![&**a, &**b]),
                _ => return,
            };
            self.put(&match op {
                "==" => format!("{rt}.equals, {function}"),
                "~=" => format!("{rt}.differs, {function}"),
                ">" | ">=" => format!("{rt}.flipped, {function}"),
                _ => function,
            });
            for side in sides {
                self.put(", ");
                self.expr(side);
            }
            return self.put(")");
        }
        let args = match &e.kind {
            ExprKind::Cast(inner, _) => {
                let kind = self.cast_kind(e.id);
                self.put(&format!("{rt}.cast, {kind}, "));
                // Only the first value counts.
                self.put("(");
                self.expr(inner);
                return self.put("))");
            }
            ExprKind::Call(f, args) => {
                self.callee(f, args);
                args
            }
            ExprKind::Method(..) if self.chain_expr(e).is_some() => {
                if let Some(chain) = self.chain_expr(e) {
                    self.put("function() ");
                    self.open_frame(e.span);
                    self.fused(chain, End::Use(Use::Return));
                    self.close_frame();
                    self.put(" end");
                }
                return self.put(")");
            }
            ExprKind::Method(base, name, args) => {
                match self.notes.sends.get(&e.id) {
                    _ if self.notes.lists.contains_key(&e.id) => {
                        self.put(&format!("{rt}.{}.{}, ", self.notes.lists[&e.id], name.s));
                        self.expr(base);
                    }
                    Some(view) if view.tag.is_none() => {
                        let table = self.tables[view.table].clone();
                        self.used(&table);
                        self.put(&format!("{table}.{}, ", name.s));
                        self.expr(base);
                    }
                    view => {
                        self.put(&format!("{rt}.send, \"{}\", ", name.s));
                        match view {
                            Some(view) => self.view(view, |s| s.expr(base)),
                            None => self.expr(base),
                        }
                    }
                }
                args
            }
            // Something that can't fail, which is an error by now.
            _ => return self.put(")"),
        };
        if !args.is_empty() {
            self.put(", ");
            self.arguments(e, args);
        }
        self.put(")");
    }

    /// What a call passes on. SQL gets its values as a list.
    /// The function of a call. In `x |> f` it stands behind its argument, maybe on a later
    /// line, and Lua wants it first.
    fn callee(&mut self, f: &Expr, args: &[Expr]) {
        let mut root = f;
        while let ExprKind::Field(base, _) = &root.kind {
            root = base;
        }
        let name = matches!(root.kind, ExprKind::Name(_));
        let outer = self.piped;
        self.piped |= name && args.first().is_some_and(|a| a.span.start < f.span.start);
        self.expr(f);
        self.piped = outer;
    }

    fn arguments(&mut self, e: &Expr, args: &[Expr]) {
        let Some(columns) = self.notes.queries.get(&e.id) else { return self.list(args) };
        let literal = args[0].bare();
        match (&literal.kind, self.notes.wide.get(&literal.id)) {
            (ExprKind::Str(raw), Some(places)) => {
                let mut sql = raw.clone();
                for at in places.iter().rev() {
                    sql.insert_str(*at, "::bigint");
                }
                self.put(&sql);
            }
            _ => self.expr(&args[0]),
        }
        self.put(", {");
        self.list(&args[1..]);
        self.put("}");
        if !columns.is_empty() {
            self.put(&format!(", {{ {} }}", columns.join(", ")));
        }
    }

    /// How `rt.cast` knows the type that `x as T` checks.
    fn cast_kind(&mut self, id: ExprId) -> String {
        match &self.notes.casts[&id] {
            CastTo::Word(word) => word.clone(),
            CastTo::Kind(n) => {
                let kinds = self.kinds.clone();
                self.used(&kinds);
                format!("{kinds}[{n}]")
            }
        }
    }

    /// A case without fields, which is written as its name alone.
    fn unit(&self, e: &Expr) -> Option<String> {
        self.notes.units.get(&e.id).map(|(tag, text)| format!("{{ {} }}", entry(tag, text)))
    }

    /// `order == Unpaid`, by the tag.
    fn unit_test(&mut self, op: &str, other: &Expr, test: &UnitTest) {
        let text = lua_string(&test.text);
        if test.direct {
            self.expr(other);
            return self.put(&format!("{} {op} {text}", access(&test.tag)));
        }
        if op == "~=" {
            self.put("not ");
        }
        self.runtime("is");
        self.expr(other);
        self.put(&format!(", {}, {text})", lua_string(&test.tag)));
    }

    /// An operator that a record defines, as a call.
    fn operator(&mut self, e: &Expr, table: usize, name: &str) {
        let function = format!("{}.{name}", self.tables[table]);
        self.used(&self.tables[table].clone());
        match &e.kind {
            ExprKind::Unary(_, inner) => {
                self.put(&format!("{function}("));
                self.expr(inner);
            }
            ExprKind::Binary(op, a, b) => {
                if *op == "~=" {
                    self.put("not ");
                }
                match *op {
                    "==" | "~=" => {
                        self.runtime("equals");
                        self.put(&format!("{function}, "));
                    }
                    ">" | ">=" => {
                        self.runtime("flipped");
                        self.put(&format!("{function}, "));
                    }
                    _ => self.put(&format!("{function}(")),
                }
                self.expr(a);
                self.put(", ");
                self.expr(b);
            }
            _ => {}
        }
        self.put(")");
    }

    /// `assert(a == b)`, which shows both values if they differ. Lua's own `assert` only says that
    /// something wasn't true.
    fn assertion(&mut self, args: &[Expr]) {
        let mut parts = Vec::new();
        match args.get(1) {
            // It would be worked out for each part.
            Some(message) if !matches!(message.bare().kind, ExprKind::Str(_)) => parts.push(&args[0]),
            _ => conjuncts(&args[0], &mut parts),
        }
        if parts.len() > 1 {
            self.runtime("last");
        }
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            self.assert_one(part, args.get(1));
        }
        if parts.len() > 1 {
            self.put(")");
        }
    }

    fn assert_one(&mut self, e: &Expr, message: Option<&Expr>) {
        self.sync(e.span);
        let e = e.bare();
        let text = lua_string(&self.source(e.span));
        let operator = self.notes.operators.get(&e.id).copied();
        match &e.kind {
            ExprKind::Binary(op @ ("==" | "~=" | "<" | "<=" | ">" | ">="), a, b) => {
                self.runtime("compared");
                self.put(&format!("\"{op}\", {text}, "));
                match (operator, self.notes.is_unit.get(&e.id)) {
                    (Some((table, name)), _) => {
                        let table = self.tables[table].clone();
                        self.used(&table);
                        self.put(&format!("{table}.{name}, "));
                    }
                    (_, Some(test)) => {
                        let rt = self.rt.clone();
                        self.used(&rt);
                        self.put(&format!("{rt}.sameCase({}), ", lua_string(&test.tag)));
                    }
                    _ => self.put("nil, "),
                }
                self.expr(a);
                self.put(", ");
                self.one_value(b, message.is_none());
            }
            ExprKind::Unary("not", inner) => {
                self.runtime("refuted");
                self.put(&format!("{text}, "));
                self.one_value(inner, message.is_none());
            }
            _ => {
                self.runtime("holds");
                self.put(&format!("{text}, "));
                self.expr(e);
            }
        }
        if let Some(message) = message {
            self.put(", ");
            self.one_value(message, true);
        }
        self.put(")");
    }

    /// Write the last argument of a call, of which only the first value counts.
    fn one_value(&mut self, e: &Expr, last: bool) {
        let several = last && e.is_call();
        self.put(if several { "(" } else { "" });
        self.expr(e);
        self.put(if several { ")" } else { "" });
    }

    /// The code at a place, on one line.
    fn source(&self, at: Span) -> String {
        /// More of it wouldn't help.
        const MOST: usize = 200;
        let text = self.text.get(at.start as usize..at.end as usize).unwrap_or_default();
        let lines: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        let whole = lines.join(" ");
        match whole.char_indices().nth(MOST) {
            Some((end, _)) => format!("{}...", &whole[..end]),
            None => whole,
        }
    }

    /// Write a `match` as an `if`, which looks at a field of the value, or at the
    /// value itself.
    fn match_stat(&mut self, e: &Expr, to: Use) {
        let ExprKind::Match(subject, cases) = &e.kind else { return };
        self.sync(e.span);
        let note = &self.notes.matches[&e.id];
        let mark = self.mark();
        let mut value = self.value.clone();
        let mut opened = true;
        let mut values = Vec::new();
        match &subject.kind {
            ExprKind::Name(n) if note.attempt.is_none() && !self.notes.units.contains_key(&subject.id) => {
                value = n.clone();
                self.used(n);
                opened = note.field.is_some();
                if opened {
                    self.put("do ");
                }
            }
            _ if note.attempt.is_some() => {
                let tag = self.tag.clone();
                let mut names = vec![tag, value.clone()];
                names.extend((2..=note.attempt.unwrap_or(1)).map(|n| self.unused(&format!("{value}_{n}"))));
                self.put(&format!("do local {} = ", names.join(", ")));
                self.runtime(if names.len() > 2 { "tryMany" } else { "try" });
                self.attempt(subject);
                self.put("; ");
                names.iter().for_each(|n| self.local(n, subject.span));
                values = names.split_off(1);
            }
            _ => {
                self.put(&format!("do local {value} = "));
                self.expr(subject);
                self.put("; ");
                self.local(&value, subject.span);
            }
        }
        let key = match &note.field {
            Some(field) => {
                let (tag, or_nil) =
                    (self.tag.clone(), if note.may_be_nil { format!("{value} and ") } else { String::new() });
                self.put(&format!("local {tag} = {or_nil}{value}{}; ", access(field)));
                self.local(&tag, subject.span);
                tag
            }
            None if note.attempt.is_some() => self.tag.clone(),
            None => value.clone(),
        };
        if cases.iter().any(|c| c.guard.is_some()) {
            if !opened {
                self.put("do ");
            }
            self.guarded_cases(cases, note, &key, &value, &values, to);
            self.put("end");
            return self.release(mark);
        }
        let last = |i: usize| i + 1 == cases.len();
        for (i, case) in cases.iter().enumerate() {
            self.space(case.span);
            let condition = condition(note, i, &key, &value);
            match (&condition, i) {
                (Some(c), 0) => self.put(&format!("if {c} then")),
                (Some(c), _) => self.put(&format!("elseif {c} then")),
                (None, 0) => self.put("do"),
                (None, _) => self.put("else"),
            }
            if case.is_plain() {
                self.put(" ");
                self.give(to);
                self.put(&format!("{value} "));
            }
            let inside = self.mark();
            if !case.is_plain() {
                self.name_parts(case, &note.insides[i], &value, &values);
            }
            match &case.body {
                _ if case.is_plain() => {}
                CaseBody::Block(b) => self.block(b),
                CaseBody::Expr(body) => {
                    self.space(body.span);
                    self.result(body, to);
                    self.put(" ");
                }
            }
            self.release(inside);
            if last(i) && condition.is_some() {
                self.put("else ");
                self.runtime("unmatched");
                self.put(&format!("{key}) "));
            }
        }
        self.put("end");
        if opened {
            self.put(" end");
        }
        self.release(mark);
    }

    /// Give names to what a case matched. They get their values at once, since one may hide the
    /// variable that the `match` looks at.
    fn name_parts(&mut self, case: &Case, inside: &Inside, value: &str, values: &[String]) {
        let more: &[Name] = if let Pattern::Ok(more) = &case.look.pattern { more } else { &[] };
        let whole = case.look.binding.iter().map(|b| (b, value.to_string()));
        let more = more.iter().zip(values.iter().skip(1).cloned());
        let parts = inside.names.iter().map(|(n, path)| (n, format!("{value}{path}")));
        let all: Vec<(&Name, String)> = whole.chain(more).chain(parts).collect();
        if all.is_empty() {
            return;
        }
        let names: Vec<&str> = all.iter().map(|(n, _)| n.s.as_str()).collect();
        let from: Vec<&str> = all.iter().map(|(_, v)| v.as_str()).collect();
        self.put(&format!(" local {} = {};", names.join(", "), from.join(", ")));
        all.iter().for_each(|(n, _)| self.local(&n.s, n.span));
    }

    /// Cases of which some have a condition of their own. If that is false, the next case has
    /// its turn, so each is an `if` by itself, and jumps to the end when it is done.
    fn guarded_cases(&mut self, cases: &[Case], note: &MatchNote, key: &str, value: &str, values: &[String], to: Use) {
        let (mut jumps, mut open) = (false, true);
        for (i, case) in cases.iter().enumerate() {
            self.space(case.span);
            let condition = condition(note, i, key, value);
            self.put(&condition.as_ref().map_or("do".to_string(), |c| format!("if {c} then")));
            let inside = self.mark();
            self.name_parts(case, &note.insides[i], value, values);
            if let Some(guard) = &case.guard {
                self.put(" if ");
                self.expr(guard);
                self.put(" then");
            }
            let leaves = match &case.body {
                CaseBody::Block(b) => {
                    self.put(" do");
                    self.block(b);
                    self.put("end ");
                    let last = b.stats.last().map(|s| &s.kind);
                    matches!(last, Some(StatKind::Return(_) | StatKind::Break | StatKind::Continue))
                }
                CaseBody::Expr(body) => {
                    self.space(body.span);
                    self.result(body, to);
                    self.put(" ");
                    matches!(to, Use::Return)
                }
            };
            let last = i + 1 == cases.len();
            if !leaves && !last {
                self.put("goto matched ");
                jumps = true;
            }
            self.put(if case.guard.is_some() { "end end " } else { "end " });
            self.release(inside);
            open = condition.is_some() || case.guard.is_some();
        }
        if open {
            self.runtime("unmatched");
            self.put(&format!("{key}) "));
        }
        if jumps {
            self.put("::matched:: ");
        }
    }

    /// Write the value of one case as a statement.
    fn result(&mut self, e: &Expr, to: Use) {
        if matches!(e.kind, ExprKind::Match(..)) {
            return self.match_stat(e, to);
        }
        if let Some(chain) = self.chain_stat(e) {
            return self.fused(chain, End::Use(to));
        }
        // Lua only takes calls as statements.
        let call = match &e.kind {
            ExprKind::Call(..) => !self.notes.erased.contains(&e.id),
            ExprKind::Method(..) | ExprKind::Fail(_) | ExprKind::Expect(..) => true,
            ExprKind::Try(e) => e.is_call(),
            _ => false,
        };
        match (&e.kind, to) {
            (ExprKind::Call(_, args), Use::Drop) if self.notes.asserts.contains(&e.id) => return self.assertion(args),
            _ => {}
        }
        match to {
            Use::Drop if call => {}
            Use::Drop if matches!(e.kind, ExprKind::Nil) => return,
            _ => self.give(to),
        }
        self.expr(e);
    }

    /// Write what comes before the value of a case.
    fn give(&mut self, to: Use) {
        match to {
            Use::Return => self.put("return "),
            Use::Set(name) => self.put(&format!("{name} = ")),
            Use::Drop => self.put("local _ = "),
        }
    }

    /// The name of the class, if that is all that `e` is.
    fn class(&self, e: &Expr) -> Option<String> {
        let ExprKind::Field(base, _) = &e.kind else { return None };
        self.notes.classes.get(&base.id).cloned()
    }

    /// HTML becomes one call with a text. A long one is a list of texts, since each part of
    /// `a .. b .. c` takes one of the 250 registers of a function.
    fn html(&mut self, parts: &[Part]) {
        self.runtime("html");
        let holes = parts.iter().filter(|p| !matches!(p, Part::Ready(_))).count();
        let (open, between, close) = if holes > MAX_JOINED { ("{ ", ", ", " }") } else { ("", " .. ", "") };
        self.put(open);
        let mut first = true;
        // What is known already goes into as few strings as possible.
        let mut ready = String::new();
        for part in parts {
            let (kind, e) = match part {
                Part::Ready(text) => {
                    ready += text;
                    continue;
                }
                Part::Hole(kind, e) => (kind, e),
                Part::Browser(b) => {
                    let compiled = match &b.code {
                        Code::Value(e) => gives(&b.attribute).and_then(|g| browser::value(e, g).ok()),
                        Code::Act(all) => browser::act(all).ok(),
                        Code::Bind(name, _) => {
                            ready += &format!(" {}=\"{}\"", b.attribute, name.s.trim_start_matches('$'));
                            continue;
                        }
                    };
                    let Some(compiled) = compiled else { continue };
                    if compiled.given.is_empty() {
                        ready += &format!(" {}=\"lj:{}\"", b.attribute, compiled.name());
                        continue;
                    }
                    if !ready.is_empty() {
                        self.put(if first { "" } else { between });
                        self.put(&lua_string(&std::mem::take(&mut ready)));
                        first = false;
                    }
                    self.put(if first { "" } else { between });
                    first = false;
                    self.runtime("browserAttribute");
                    self.put(&format!("\"{}\", \"{}\", {}", b.attribute, compiled.name(), compiled.given.len()));
                    for e in compiled.given {
                        self.put(", ");
                        self.space(e.span);
                        self.expr(e);
                    }
                    self.put(")");
                    continue;
                }
            };
            if let (Hole::Attribute(name), Some(class)) = (kind, self.class(e)) {
                ready += &format!(" {name}=\"{class}\"");
                continue;
            }
            if !ready.is_empty() {
                self.put(if first { "" } else { between });
                self.put(&lua_string(&std::mem::take(&mut ready)));
                first = false;
            }
            self.put(if first { "" } else { between });
            first = false;
            self.space(e.span);
            match kind {
                Hole::Text | Hole::Part | Hole::Number => self.runtime("text"),
                Hole::AddressStart => self.runtime("text"),
                Hole::AddressPart => self.runtime("addressPart"),
                Hole::ScriptText => self.runtime("scriptText"),
                // The parser makes a `Part::Browser` of these.
                Hole::Act(_) | Hole::Bind(..) => self.runtime("text"),
                Hole::Json(name) | Hole::Signals(name) => {
                    self.runtime("jsonAttribute");
                    self.put(&format!("\"{name}\", "));
                }
                Hole::Attribute(name) | Hole::Switch(name) | Hole::Address(name) => {
                    self.runtime("attribute");
                    self.put(&format!("\"{name}\", "));
                }
            }
            let address = matches!(kind, Hole::Address(_) | Hole::AddressStart);
            if address {
                self.runtime("address");
            }
            self.expr(e);
            self.put(if address { "))" } else { ")" });
        }
        if !ready.is_empty() || first {
            self.put(if first { "" } else { between });
            self.put(&lua_string(&ready));
        }
        self.put(&format!("{close})"));
    }

    /// The order in which to build a group of layers and services, then the group.
    fn sources(&mut self, first: ExprId, given: &[Given]) {
        let order: Vec<String> = self.notes.order[&first].iter().map(|i| (i + 1).to_string()).collect();
        self.put(&format!("{{ {} }}, {{ ", order.join(", ")));
        for (i, g) in given.iter().enumerate() {
            if i > 0 {
                self.put(", ");
            }
            match g {
                Given::Value(value, name) => {
                    self.sync(value.span);
                    self.put(&format!("{{ \"{}\", value = ", self.notes.provides[&name.span.start]));
                    self.expr(value);
                }
                Given::Layer(e) => {
                    self.sync(e.span);
                    self.put(&format!("{{ \"{}\", layer = ", self.notes.gives[&e.id].join("\", \"")));
                    self.expr(e);
                }
            }
            self.put(" }");
        }
        self.put(" }");
    }

    /// An index or key. `[[` would start a long string.
    fn bracketed(&mut self, e: &Expr) {
        let at = self.out.len();
        self.expr(e);
        if self.out[at..].starts_with('[') {
            self.out.insert(at, ' ');
            self.out.push(' ');
        }
    }

    /// Whether this can be written once for each field: a variable, or a field of one.
    fn is_place(&self, e: &Expr) -> bool {
        match &e.kind {
            ExprKind::Name(_) => !self.notes.services.contains_key(&e.id) && !self.notes.units.contains_key(&e.id),
            ExprKind::Field(base, _) => !self.notes.classes.contains_key(&base.id) && self.is_place(base),
            _ => false,
        }
    }

    /// `{ ...user, age = 3 }` names each field, which LuaJIT compiles, and a loop over them not.
    fn copy(&mut self, e: &Expr, base: &Expr, items: &[Item]) {
        let fields = self.notes.copies.get(&e.id).cloned().unwrap_or_default();
        let from = |name: &str| fields.iter().map(|f| format!("{f} = {name}.{f}")).collect();
        if self.is_place(base) && !self.notes.views.contains_key(&base.id) {
            self.sync(base.span);
            let start = self.out.len();
            self.expr(base);
            let name = self.out.split_off(start);
            return self.table(e, items, from(&name));
        }
        let value = self.value.clone();
        self.put(&format!("(function() local {value} = "));
        self.open_frame(e.span);
        self.expr(base);
        self.put("; ");
        self.local(&value, base.span);
        self.put("return ");
        self.table(e, items, from(&value));
        self.close_frame();
        self.put(" end)()");
    }

    /// `copied` are entries that are ready.
    fn table(&mut self, e: &Expr, items: &[Item], copied: Vec<String>) {
        let tag = self.notes.error_tags.get(&e.id).cloned();
        let fills = self.notes.fills.get(&e.id).cloned().unwrap_or_default();
        if tag.is_none() && fills.is_empty() && copied.is_empty() && items.is_empty() {
            self.put("{}");
            return;
        }
        self.put("{ ");
        let mut first: Vec<String> = tag.iter().map(|tag| format!("_tag = \"{tag}\"")).collect();
        first.extend(fills.iter().map(|(name, text)| entry(name, text)));
        first.extend(copied);
        self.put(&first.join(", "));
        for (i, item) in items.iter().enumerate() {
            if i > 0 || !first.is_empty() {
                self.put(", ");
            }
            match item {
                Item::Copy(v) | Item::Pos(v) => self.expr(v),
                Item::Named(name, v) => {
                    self.sync(name.span);
                    self.put(&format!("{} = ", name.s));
                    self.expr(v);
                }
                Item::Keyed(k, v) => {
                    self.sync(k.span);
                    self.put("[");
                    self.bracketed(k);
                    self.put("] = ");
                    self.expr(v);
                }
            }
        }
        self.put(" }");
    }
}
