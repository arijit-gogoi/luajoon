//! Rust functions that LuaJoon code can call.
//!
//! `import { render } from "native.pdf"` finds the crate `native/` next to the program, or to `src/`, and
//! reads `native/src/pdf.rs`. Each `pub fn` there becomes a function with a LuaJoon type.
//!
//! - `mod.rs` reads the Rust and says what LuaJoon sees.
//! - `types.rs` has the types that both sides know, and how a value goes across.
//! - `glue.rs` is the Rust around the functions. It isn't compiled here, but with the crate.
//! - `cargo.rs` compiles it, as a library to load or as a part of one program.
//!
//! A call hands over a list of 64-bit words, and gets one back; `runtime/luajoon/native.lua`
//! has the other side of it. Rust's compiler checks the glue against the functions, so a
//! type that only looks like a known one is an error there.

pub mod cargo;
mod types;

pub use cargo::CRATE;

use std::collections::{BTreeMap, HashMap};

use proc_macro2::Span as At;
use syn::spanned::Spanned;
use syn::{Attribute, Expr, Fields, FnArg, Item, ItemFn, Lit, Meta, Pat, ReturnType, Visibility};

use crate::diag::{Diag, Span};
use crate::lexer::KEYWORDS;
use types::{Codec, Reader, Type};

/// Written above a function in Rust.
const SLOW: &str = "luajoon: slow";
/// The one for a function whose answer only depends on its arguments, so that a `cached` one can call it.
const PURE: &str = "luajoon: pure";

/// A Rust file, as LuaJoon sees it.
pub struct Native {
    /// What a `.d.joon` file would say.
    pub declaration: String,
    /// The Lua module that calls the functions.
    pub lua: String,
    pub glue: Glue,
    /// Functions that LuaJoon can't call, with the reason.
    pub left_out: HashMap<String, Diag>,
}

/// The part of the glue for one file.
#[derive(Clone)]
pub struct Glue {
    code: String,
    /// The number and the name of each function.
    functions: Vec<(u32, String)>,
}

fn span(at: At) -> Span {
    let range = at.byte_range();
    Span { start: range.start as u32, end: range.end as u32, line: at.start().line as u32 }
}

fn problem(at: &impl Spanned, msg: impl Into<String>) -> Diag {
    Diag::new(span(at.span()), msg)
}

fn public(v: &Visibility) -> bool {
    matches!(v, Visibility::Public(_))
}

/// The lines of the comment above something.
fn comments(attributes: &[Attribute]) -> Vec<(String, At)> {
    let mut out = Vec::new();
    for a in attributes {
        let Meta::NameValue(pair) = &a.meta else { continue };
        if let (true, Expr::Lit(value)) = (pair.path.is_ident("doc"), &pair.value) {
            if let Lit::Str(text) = &value.lit {
                out.extend(text.value().lines().map(|l| (l.trim().to_string(), a.span())));
            }
        }
    }
    out
}

/// A comment as LuaJoon writes it, without what is meant for this module.
fn comment(attributes: &[Attribute], indent: &str) -> String {
    let lines = comments(attributes).into_iter().filter(|(l, _)| l != SLOW && l != PURE);
    lines.map(|(l, _)| format!("{indent}-- {l}").trim_end().to_string() + "\n").collect()
}

/// Whether a function takes long, and whether it is pure. That is part of the comment,
/// because Rust only allows attributes that it knows.
fn marked(f: &ItemFn) -> Result<(bool, bool), Diag> {
    let (mut slow, mut pure) = (false, false);
    for (line, at) in comments(&f.attrs) {
        if line == SLOW {
            slow = true;
        } else if line == PURE {
            pure = true;
        } else if line.starts_with("luajoon:") {
            return Err(Diag::new(span(at), format!("LuaJoon only knows `/// {SLOW}` and `/// {PURE}`")));
        }
    }
    Ok((slow, pure))
}

/// A name that LuaJoon can say.
fn name(ident: &syn::Ident) -> Result<String, Diag> {
    let text = ident.to_string();
    if text.starts_with("r#") || KEYWORDS.contains(&text.as_str()) {
        return Err(problem(ident, format!("`{text}` means something else in LuaJoon, so this needs another name")));
    }
    Ok(text)
}

/// Whether the crate's `lib.rs` lets others use a module. Gives what to write there.
pub fn opens(lib: &str, module: &str) -> Result<(), String> {
    // What is wrong in it is for Rust's compiler to say.
    let Ok(file) = syn::parse_file(lib) else { return Ok(()) };
    let open = file.items.iter().any(|i| matches!(i, Item::Mod(m) if m.ident == module && public(&m.vis)));
    if open {
        Ok(())
    } else {
        Err(format!("pub mod {module};"))
    }
}

/// Errors that a function's `Err` can be: their names, the Rust pattern for each, and fields.
struct Failure {
    name: String,
    pattern: String,
    fields: Vec<(String, Type)>,
}

/// What the items of a file offer to its functions.
struct File<'a> {
    items: &'a [Item],
    /// As in `::native::pdf`.
    path: String,
    /// The records that functions use, by name.
    records: BTreeMap<String, Vec<(String, Type)>>,
}

impl File<'_> {
    fn types(&self) -> Reader {
        let names =
            self.items.iter().filter_map(|i| if let Item::Struct(s) = i { Some(s.ident.to_string()) } else { None });
        Reader::new(names)
    }

    fn fields(&self, owner: &str, fields: &Fields, all_public: bool) -> Result<Vec<(String, Type)>, Diag> {
        let mut out = Vec::new();
        for f in fields {
            let Some(ident) = &f.ident else {
                return Err(problem(f, format!("the fields of `{owner}` need names, as in `{{ message: String }}`")));
            };
            if !all_public && !public(&f.vis) {
                let msg = format!("LuaJoon can't reach the field `{ident}` of `{owner}`");
                return Err(problem(ident, msg).note("write `pub` before it"));
            }
            out.push((name(ident)?, self.types().read(&f.ty)?.owned(&f.ty)?));
        }
        Ok(out)
    }

    /// Add the records that a type consists of.
    fn need(&mut self, t: &Type) -> Result<(), Diag> {
        for wanted in t.records() {
            if self.records.contains_key(&wanted) {
                continue;
            }
            let item = self.items.iter().find_map(|i| match i {
                Item::Struct(s) if s.ident == wanted => Some(s),
                _ => None,
            });
            let Some(s) = item else { continue };
            if !public(&s.vis) {
                return Err(problem(&s.ident, format!("`{wanted}` must be `pub` for LuaJoon to see it")));
            }
            if !s.generics.params.is_empty() {
                return Err(problem(&s.generics, format!("LuaJoon can't use `{wanted}`, because it is generic")));
            }
            name(&s.ident)?;
            let fields = self.fields(&wanted, &s.fields, false)?;
            // First, since a record can contain itself.
            self.records.insert(wanted, fields.clone());
            for (_, t) in &fields {
                self.need(t)?;
            }
        }
        Ok(())
    }

    fn failures(&mut self, t: &syn::Type) -> Result<Vec<Failure>, Diag> {
        let wrong = || {
            let d = problem(t, "LuaJoon needs an error with a name here, from this file");
            d.note("such as `pub struct Broken { pub message: String }`, or an enum for several")
        };
        let syn::Type::Path(path) = t else { return Err(wrong()) };
        let Some(wanted) = path.path.get_ident() else { return Err(wrong()) };
        let mut out = Vec::new();
        for item in self.items {
            match item {
                Item::Struct(s) if s.ident == *wanted && s.generics.params.is_empty() => {
                    let name = name(&s.ident)?;
                    let fields = self.fields(&name, &s.fields, false)?;
                    out.push(Failure { pattern: name.clone(), name, fields });
                }
                Item::Enum(e) if e.ident == *wanted && e.generics.params.is_empty() => {
                    for v in &e.variants {
                        let name = name(&v.ident)?;
                        let fields = self.fields(&name, &v.fields, true)?;
                        out.push(Failure { pattern: format!("{wanted}::{name}"), name, fields });
                    }
                }
                _ => {}
            }
        }
        if out.is_empty() {
            return Err(wrong());
        }
        for (_, t) in out.iter().flat_map(|f| &f.fields).map(|f| (&f.0, f.1.clone())).collect::<Vec<_>>() {
            self.need(&t)?;
        }
        Ok(out)
    }

    fn function(&mut self, f: &ItemFn) -> Result<Function, Diag> {
        let s = &f.sig;
        let refuse = |at: &dyn Fn() -> Diag, note: &str| Err(at().note(note));
        let fn_name = name(&s.ident)?;
        let (slow, pure) = marked(f)?;
        if let Some(a) = &s.asyncness {
            let at = || problem(a, format!("LuaJoon can't call `{fn_name}`, because it is `async`"));
            return refuse(&at, "a function that waits can be an ordinary one with `/// luajoon: slow` above it");
        }
        if s.unsafety.is_some() {
            return Err(problem(&s.ident, format!("LuaJoon can't call `{fn_name}`, because it is `unsafe`")));
        }
        if s.generics.params.iter().any(|p| !matches!(p, syn::GenericParam::Lifetime(_))) {
            let at = || problem(&s.generics, format!("LuaJoon can't call `{fn_name}`, because it is generic"));
            return refuse(&at, "a second `pub fn` can call it with types that are known");
        }
        let mut arguments = Vec::new();
        for (i, a) in s.inputs.iter().enumerate() {
            let FnArg::Typed(a) = a else { continue };
            let t = self.types().read(&a.ty)?;
            self.need(&t.t)?;
            let written = if let Pat::Ident(p) = &*a.pat { p.ident.to_string() } else { format!("a{}", i + 1) };
            let taken = KEYWORDS.contains(&written.as_str()) || written.starts_with("r#");
            let shown = if taken { format!("{}_", written.trim_start_matches("r#")) } else { written };
            arguments.push((shown, t));
        }
        let (mut result, mut failures, mut fails) = (None, Vec::new(), false);
        if let ReturnType::Type(_, t) = &s.output {
            let mut t = &**t;
            if let Some([good, bad]) = types::arguments(t, "Result") {
                failures = self.failures(bad)?;
                fails = true;
                t = good;
            } else if types::is(t, "Result") {
                let d = problem(t, "LuaJoon needs both types of a `Result`, as in `Result<String, Broken>`");
                return Err(d);
            }
            if !matches!(t, syn::Type::Tuple(t) if t.elems.is_empty()) {
                let found = self.types().read(t)?.returned(t)?;
                self.need(&found)?;
                result = Some(found);
            }
        }
        Ok(Function { name: fn_name, arguments, result, failures, fails, slow, pure, about: comment(&f.attrs, "  ") })
    }
}

struct Function {
    name: String,
    arguments: Vec<(String, types::Argument)>,
    result: Option<Type>,
    failures: Vec<Failure>,
    fails: bool,
    slow: bool,
    pure: bool,
    about: String,
}

/// Tells functions apart, and also the same one before and after it changed.
fn number(text: &str) -> u32 {
    text.bytes().fold(0x811c_9dc5, |hash, b| (hash ^ u32::from(b)).wrapping_mul(0x0100_0193))
}

impl Function {
    fn declare(&self) -> String {
        let arguments: Vec<String> = self.arguments.iter().map(|(n, t)| format!("{n}: {}", t.t.joon())).collect();
        let mut out = format!(
            "{}  {}fn {}({})",
            self.about,
            if self.pure { "pure " } else { "" },
            self.name,
            arguments.join(", ")
        );
        if let Some(t) = &self.result {
            out += &format!(": {}", t.joon());
        }
        let names: Vec<&str> = self.failures.iter().map(|f| f.name.as_str()).collect();
        if !names.is_empty() {
            out += &format!(" fails {}", names.join(" | "));
        }
        if self.slow {
            out += " needs Fiber";
        }
        out + "\n"
    }

    fn lua(&self, number: u32) -> String {
        let list = |all: Vec<String>| format!("{{ {} }}", all.join(", ")).replace("{  }", "{}");
        let arguments = list(self.arguments.iter().map(|(_, t)| t.t.lua()).collect());
        let failure = |f: &Failure| format!("{{ \"{}\", {} }}", f.name, fields_in_lua(&f.fields));
        let failures = list(self.failures.iter().map(failure).collect());
        let result = self.result.as_ref().map_or("nil".to_string(), Codec::lua);
        format!("{{ {number}, {arguments}, {result}, {failures}, {} }}", self.slow)
    }

    /// The Rust that reads the arguments, calls the function and writes what it gives.
    fn rust(&self, path: &str, glue: &str) -> String {
        let mut out = format!("fn {glue}(r: &mut Reader, w: &mut Writer) -> Result<u32, String> {{\n");
        let mut passed = Vec::new();
        for (i, (shown, t)) in self.arguments.iter().enumerate() {
            out += &format!("    let a{i} = {}.map_err(|e| format!(\"`{shown}` {{e}}\"))?;\n", t.t.read());
            passed.push(t.pass(&format!("a{i}")));
        }
        let call = format!("{path}::{}({})", self.name, passed.join(", "));
        let good = |value: &str| match &self.result {
            Some(t) => format!("let v = &{value}; {}", t.write("v")),
            None => format!("let () = {value};"),
        };
        if self.fails {
            out += &format!("    match {call} {{\n        Ok(v) => {{ {} Ok(0) }}\n", good("v"));
            for (i, f) in self.failures.iter().enumerate() {
                // Other names than the fields have, which could be those of the glue.
                let names: Vec<String> = f.fields.iter().enumerate().map(|(i, (n, _))| format!("{n}: e{i}")).collect();
                let writes = f.fields.iter().enumerate().map(|(i, (_, t))| t.write(&format!("(&e{i})")));
                let writes: String = writes.collect();
                let pattern = format!("{path}::{} {{ {} }}", f.pattern, names.join(", "));
                out += &format!("        Err({pattern}) => {{ w.count({i}); {writes} Ok(1) }}\n");
            }
            out + "    }\n}\n"
        } else {
            out + &format!("    {}\n    Ok(0)\n}}\n", good(&call))
        }
    }
}

fn fields_in_lua(fields: &[(String, Type)]) -> String {
    let all: Vec<String> = fields.iter().map(|(n, t)| format!("{{ \"{n}\", {} }}", t.lua())).collect();
    format!("{{ {} }}", all.join(", ")).replace("{  }", "{}")
}

fn fields_in_joon(fields: &[(String, Type)]) -> String {
    let all: Vec<String> = fields.iter().map(|(n, t)| format!("{n}: {}", t.joon())).collect();
    format!("{{ {} }}", all.join(", ")).replace("{  }", "{}")
}

/// Read a Rust file, whose module is called `module` in LuaJoon, such as `native.pdf`.
pub fn read(text: &str, module: &str) -> Result<Native, Diag> {
    // Rust would say what is wrong better, but only after this.
    let file = syn::parse_file(text).map_err(|e| Diag::new(span(e.span()), format!("this isn't Rust: {e}")))?;
    // The colons say that it is a crate, whatever else has its name.
    let path = format!("::{}", module.replace('.', "::"));
    let mut found = File { items: &file.items, path: path.clone(), records: BTreeMap::new() };
    let (mut functions, mut left_out) = (Vec::new(), HashMap::new());
    for item in &file.items {
        let Item::Fn(f) = item else { continue };
        if !public(&f.vis) {
            continue;
        }
        // A record that it needs may have failed later than others were added.
        let before = found.records.clone();
        match found.function(f) {
            Ok(f) => functions.push(f),
            Err(d) => {
                found.records = before;
                left_out.insert(f.sig.ident.to_string(), d);
            }
        }
    }
    let File { records, path, .. } = found;

    let mut declaration = format!("extern module \"{module}\"\n");
    let mut lua = "local N = require(\"luajoon.native\")\nlocal R = {}\n".to_string();
    let mut code = String::new();
    // Names in the glue are different for each file.
    let prefix = format!("for_{}", module.replace('.', "_"));
    let mut errors: Vec<&str> = Vec::new();
    for f in functions.iter().flat_map(|f| &f.failures) {
        if !errors.contains(&f.name.as_str()) {
            errors.push(&f.name);
            declaration += &format!("  error {} {}\n", f.name, fields_in_joon(&f.fields));
        }
    }
    for (name, fields) in &records {
        let item =
            file.items.iter().find_map(|i| if let Item::Struct(s) = i { (s.ident == name).then_some(s) } else { None });
        declaration += &item.map_or(String::new(), |s| comment(&s.attrs, "  "));
        declaration += &format!("  record {name} {}\n", fields_in_joon(fields));
        lua += &format!("R.{name} = {}\n", fields_in_lua(fields));
        let reads: String = fields
            .iter()
            .map(|(n, t)| {
                format!("        {n}: {}.map_err(|e| format!(\"the field `{n}` of `{name}` {{e}}\"))?,\n", t.read())
            })
            .collect();
        let writes: String = fields.iter().map(|(n, t)| format!("    {}\n", t.write(&format!("(&v.{n})")))).collect();
        code += &format!(
            "fn read_{name}(r: &mut Reader) -> Result<{path}::{name}, String> {{\n    Ok({path}::{name} {{\n{reads}    }})\n}}\n\
             fn write_{name}(w: &mut Writer, v: &{path}::{name}) -> Result<(), String> {{\n{writes}    Ok(())\n}}\n"
        );
    }
    lua += &format!("return N.module(\"{module}\", {{\n");
    let shapes = fields_text(&records);
    let mut numbers = Vec::new();
    for f in &functions {
        let shown = f.declare();
        let failures: String = f.failures.iter().map(|e| e.name.clone() + &fields_in_joon(&e.fields)).collect();
        let rust = f.rust(&path, &f.name);
        let number = number(&format!("{module} {rust} {failures} {shapes}"));
        numbers.push((number, format!("{prefix}::{}", f.name)));
        declaration += &shown;
        lua += &format!("  {} = {},\n", f.name, f.lua(number));
        code += &rust;
    }
    declaration += "end\n";
    lua += "})\n";
    let code = format!("mod {prefix} {{\nuse super::*;\n{code}}}\n").replace("\nfn ", "\npub fn ");
    Ok(Native { declaration, lua, glue: Glue { code, functions: numbers }, left_out })
}

fn fields_text(records: &BTreeMap<String, Vec<(String, Type)>>) -> String {
    records.iter().map(|(n, f)| n.clone() + &fields_in_joon(f)).collect()
}

/// All of the Rust around the functions of a crate.
pub fn glue(all: &[Glue]) -> Result<String, String> {
    let mut out = include_str!("glue.rs").to_string();
    let mut known: HashMap<u32, &str> = HashMap::new();
    out += "\nfn find(number: u32) -> Option<Function> {\n    Some(match number {\n";
    for (number, name) in all.iter().flat_map(|g| &g.functions) {
        if let Some(other) = known.insert(*number, name) {
            return Err(format!("`{name}` and `{other}` got the same number; another name for one of them helps"));
        }
        out += &format!("        {number} => {name},\n");
    }
    out += "        _ => return None,\n    })\n}\n\n";
    for g in all {
        out += &g.code;
    }
    Ok(out)
}
