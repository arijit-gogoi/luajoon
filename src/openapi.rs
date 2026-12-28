//! Turns an OpenAPI description, which says what a web API offers, into LuaJoon.
//!
//! `import { getPet, Pet } from "pets"` finds `pets.openapi.json` if there is no
//! `pets.joon`, and compiles what [`generate`] gives. This is ordinary source text,
//! so everything after it works as for a module written by hand. What a program
//! doesn't use isn't written to its output.
//!
//! One of several objects becomes an enum if a field tells them apart. A schema can be a case
//! of only one enum, so another choice that has it joins the cases, as in `type Animal = Cat |
//! Bird`. What has no type in LuaJoon, such as text or a number, becomes `unknown`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write;

use crate::json::Json;
use crate::lexer::{lex, Tok};
use crate::parser::case_text;

const METHODS: [&str; 8] = ["get", "post", "put", "patch", "delete", "options", "head", "query"];

/// Names that the generated code uses itself, or that mean something in Lua.
const TAKEN: &[&str] = &[
    "Answer",
    "HttpError",
    "JsonError",
    "Fiber",
    "_G",
    "_VERSION",
    "address",
    "answer",
    "arg",
    "assert",
    "broken",
    "collectgarbage",
    "coroutine",
    "debug",
    "dofile",
    "error",
    "fetch",
    "getmetatable",
    "headerList",
    "io",
    "ipairs",
    "layer",
    "load",
    "loadfile",
    "loadstring",
    "main",
    "math",
    "module",
    "next",
    "newtype",
    "os",
    "package",
    "pairs",
    "pcall",
    "print",
    "rawequal",
    "rawget",
    "rawset",
    "record",
    "request",
    "require",
    "route",
    "select",
    "service",
    "setmetatable",
    "string",
    "table",
    "text",
    "tonumber",
    "tostring",
    "type",
    "database",
    "unpack",
    "value",
    "xpcall",
];

struct Generator<'a> {
    root: &'a Json,
    /// The name of the API, such as `Pets`.
    api: String,
    names: HashSet<String>,
    /// The LuaJoon name of each schema that has one.
    schemas: HashMap<String, String>,
    /// The field of a schema that tells it from the others of a union, and its text.
    tags: HashMap<String, (String, String)>,
    /// The schemas that are cases, with the schema of their enum if that has a name.
    owned: HashMap<String, Option<String>>,
    out: String,
}

fn words(s: &str) -> Vec<&str> {
    s.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).collect()
}

fn capital(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or(String::new(), |c| c.to_ascii_uppercase().to_string() + chars.as_str())
}

/// `pet-store` becomes `PetStore`.
fn type_name(s: &str) -> String {
    let name: String = words(s).into_iter().map(capital).collect();
    if name.starts_with(|c: char| c.is_ascii_digit()) || name.is_empty() {
        return format!("T{name}");
    }
    name
}

/// `pets/list-all` becomes `petsListAll`.
fn value_name(s: &str) -> String {
    let name = type_name(s);
    let lower = name.chars().take_while(|c| c.is_ascii_uppercase()).count();
    // `URLPath` becomes `urlPath`, and `URL` becomes `url`.
    let lower = if lower > 1 && lower < name.len() { lower - 1 } else { lower };
    name[..lower].to_ascii_lowercase() + &name[lower..]
}

fn is_name(s: &str) -> bool {
    matches!(lex(s).as_deref(), Ok([t, _]) if matches!(t.tok, Tok::Name(_)))
}

/// The name, or one like it that isn't in use.
fn fresh(name: &str, taken: &mut HashSet<String>) -> String {
    let mut out = name.to_string();
    let mut n = 1;
    while !is_name(&out) || taken.contains(&out) {
        n += 1;
        out = format!("{name}{n}");
    }
    taken.insert(out.clone());
    out
}

fn quoted(s: &str) -> String {
    crate::emit::lua_string(s)
}

fn comment(out: &mut String, text: &str) {
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    if let Some(line) = first {
        let _ = writeln!(out, "-- {}", line.trim_start_matches('['));
    }
}

fn is_true(v: &Json) -> bool {
    *v == Json::Bool(true)
}

fn nullable(schema: &Json) -> bool {
    is_true(schema.at(&["nullable"])) || schema.at(&["type"]).items().iter().any(|t| t.str() == Some("null"))
}

fn entries(v: &Json) -> &[(String, Json)] {
    match v {
        Json::Obj(all) => all,
        _ => &[],
    }
}

/// The name of a schema that this refers to.
fn target(schema: &Json) -> Option<&str> {
    schema.at(&["$ref"]).str()?.strip_prefix("#/components/schemas/")
}

/// The only text that a schema allows.
fn only_text(schema: &Json) -> Option<&str> {
    match schema.at(&["enum"]).items() {
        [one] => one.str(),
        _ => schema.at(&["const"]).str(),
    }
}

/// The schemas that something is one of, without null.
fn choices(schema: &Json) -> Option<Vec<&Json>> {
    let all = ["oneOf", "anyOf"].iter().map(|key| schema.at(&[key]).items()).find(|all| !all.is_empty())?;
    Some(all.iter().filter(|s| s.at(&["type"]).str() != Some("null")).collect())
}

fn optional(t: String) -> String {
    if t == "unknown" || t.ends_with('?') {
        t
    } else {
        t + "?"
    }
}

/// The type for what a content type holds: JSON, or text that is passed as it is.
enum Content<'a> {
    Json(&'a Json),
    Text,
}

/// The first JSON among the content types, or else the first of all.
fn content(v: &Json) -> Option<(&str, Content<'_>)> {
    let all = entries(v.at(&["content"]));
    let is_json = |t: &str| {
        let t = t.split(';').next().unwrap_or("").trim();
        t == "application/json" || t.ends_with("+json") || t == "*/*"
    };
    match all.iter().find(|(t, _)| is_json(t)) {
        Some((t, v)) => Some((if t == "*/*" { "application/json" } else { t }, Content::Json(v.at(&["schema"])))),
        None => all.first().map(|(t, _)| (t.as_str(), Content::Text)),
    }
}

/// A parameter of a generated function.
struct Param {
    name: String,
    original: String,
    ty: String,
    place: &'static str,
    required: bool,
    /// Whether a list is one value with commas.
    joined: bool,
}

pub fn generate(text: &str, module: &str) -> Result<String, String> {
    let Some(root) = Json::parse(text.trim_start_matches('\u{feff}')) else {
        return Err("this file isn't valid JSON".into());
    };
    if !root.at(&["openapi"]).str().is_some_and(|v| v.starts_with("3.")) {
        return Err("only OpenAPI 3 descriptions work; there are converters for Swagger 2".into());
    }
    let api = type_name(module.rsplit('.').next().unwrap_or(module));
    let mut g = Generator {
        root: &root,
        names: TAKEN.iter().map(|s| s.to_string()).chain([api.clone(), format!("{api}Error")]).collect(),
        schemas: HashMap::new(),
        tags: HashMap::new(),
        owned: HashMap::new(),
        out: String::new(),
        api,
    };
    g.find_tags(&root);
    g.module();
    Ok(g.out)
}

/// The text that a `discriminator` gives one of its schemas: from its `mapping`, or
/// else the schema's name.
fn mapped(schema: &Json, one: &Json) -> Option<String> {
    let name = target(one)?;
    let mapping = entries(schema.at(&["discriminator", "mapping"]));
    let leads = |to: &Json| to.str().is_some_and(|to| to == name || to.ends_with(&format!("/schemas/{name}")));
    let mut texts = mapping.iter().filter(|(_, to)| leads(to)).map(|(text, _)| text.clone());
    match (texts.next(), texts.next()) {
        (Some(text), None) => Some(text),
        (None, _) => Some(name.to_string()),
        // Several texts for one record.
        _ => None,
    }
}

impl<'a> Generator<'a> {
    fn module(&mut self) {
        let api = self.api.clone();
        let url = self.root.at(&["servers"]).items().first().and_then(|s| s.at(&["url"]).str()).unwrap_or("");
        let url = if url.starts_with("http") && !url.contains('{') { url } else { "" };
        comment(&mut self.out, self.root.at(&["info", "title"]).str().unwrap_or(""));
        let _ = write!(
            self.out,
            r#"import {{ fetch, HttpError, Answer }} from "luajoon.http"
import {{ JsonError }} from "luajoon.json"
import {{ address, headerList }} from "luajoon.client"

-- Without a `status`, there was no answer.
error {api}Error {{ operation: string, message: string, status: number?, body: string }}

service {api}
  fn send(method: string, path: string, headers: {{[string]: string}}, body: string?): Answer fails HttpError requires Fiber
end

-- `headers` go with every request, such as `Authorization`.
export fn {connect}(url: string?, headers: {{[string]: string}}?): {api}
  local base = (url or {url}):gsub("/+$", "")
  return {{
    send = fn(method, path, more, body)
      for name, value in pairs(headers or {{}}) do more[name] = value end
      return fetch(base .. path, {{ method = method, headers = more, body = body }})?
    end,
  }}
end

fn request(operation: string, method: string, path: string, headers: {{[string]: string}}, body: string?): Answer fails {api}Error requires {api}
  local answer = match {api}.send(method, path, headers, body) {{
    Ok answer => answer,
    HttpError e => fail {api}Error {{ operation = operation, message = e.message, body = "" }},
  }}
  if answer.status < 200 or answer.status > 299 then
    fail {api}Error {{ operation = operation, message = "the answer is " .. answer.status, status = answer.status, body = answer.body }}
  end
  return answer
end

fn broken(operation: string, answer: Answer, e: JsonError): never fails {api}Error
  fail {api}Error {{ operation = operation, message = e.message, status = answer.status, body = answer.body }}
end
"#,
            url = quoted(url),
            connect = fresh(&format!("connect{api}"), &mut self.names),
        );
        let schemas = entries(self.root.at(&["components", "schemas"]));
        for (name, _) in schemas {
            let ours = fresh(&type_name(name), &mut self.names);
            self.schemas.insert(name.clone(), ours);
        }
        for (name, schema) in schemas {
            for one in self.named_choice(schema).into_iter().flatten().filter_map(target) {
                self.owned.entry(one.to_string()).or_insert_with(|| Some(name.clone()));
            }
        }
        for (name, schema) in schemas {
            // Its enum has it.
            if self.tags.contains_key(name) {
                continue;
            }
            let ours = self.schemas[name].clone();
            self.out.push('\n');
            comment(&mut self.out, schema.at(&["description"]).str().unwrap_or(""));
            match self.fields_of(schema) {
                Some(fields) => self.record(&ours, &fields, None),
                None if self.named_choice(schema).is_some() => {
                    let all = choices(schema).unwrap_or_default();
                    let members = self.enum_of(schema, &all, &ours, Some(name)).unwrap_or_default();
                    if members != [ours.clone()] {
                        if self.out.ends_with("}\n") {
                            self.out.push('\n');
                        }
                        let _ = writeln!(self.out, "type {ours} derives Json = {}", members.join(" | "));
                    }
                }
                None => {
                    let ty = self.type_of(schema, &ours, &mut vec![name.clone()]);
                    let derives = if ty.starts_with('(') && ty.ends_with(')') { " derives Json" } else { "" };
                    let _ = writeln!(self.out, "type {ours}{derives} = {ty}");
                }
            }
        }
        for (path, item) in entries(self.root.at(&["paths"])) {
            let item = self.follow(item);
            for method in METHODS {
                if let op @ Json::Obj(_) = item.at(&[method]) {
                    self.operation(path, method, item, op);
                }
            }
        }
        // The choice that one of these is in couldn't be an enum.
        for (name, schema) in schemas {
            if self.owned.contains_key(name) || !self.tags.contains_key(name) {
                continue;
            }
            self.out.push('\n');
            comment(&mut self.out, schema.at(&["description"]).str().unwrap_or(""));
            let fields = self.fields_of(schema).unwrap_or_default();
            self.record(&self.schemas[name].clone(), &fields, self.tags.get(name).cloned());
        }
    }

    /// The value that a `$ref` leads to, within the same file.
    fn follow<'v>(&self, mut v: &'v Json) -> &'v Json
    where
        'a: 'v,
    {
        for _ in 0..20 {
            let Some(to) = v.at(&["$ref"]).str() else { return v };
            let Some(path) = to.strip_prefix("#/") else { return &Json::Null };
            let keys: Vec<String> = path.split('/').map(|k| k.replace("~1", "/").replace("~0", "~")).collect();
            v = self.root.at(&keys.iter().map(String::as_str).collect::<Vec<_>>());
        }
        &Json::Null
    }

    // Types ----------------------------------------------------------------------------

    /// The properties of an object, and whether each is required. `None` for
    /// anything else.
    fn fields_of<'v>(&self, schema: &'v Json) -> Option<Vec<(String, &'v Json, bool)>>
    where
        'a: 'v,
    {
        self.collect(schema, 0).filter(|f| !f.is_empty())
    }

    fn collect<'v>(&self, schema: &'v Json, depth: u32) -> Option<Vec<(String, &'v Json, bool)>>
    where
        'a: 'v,
    {
        if depth > 20 || !schema.at(&["oneOf"]).items().is_empty() || !schema.at(&["anyOf"]).items().is_empty() {
            return None;
        }
        let mut out: Vec<(String, &Json, bool)> = Vec::new();
        let mut required: Vec<&str> = schema.at(&["required"]).items().iter().filter_map(Json::str).collect();
        for part in schema.at(&["allOf"]).items() {
            let part = self.follow(part);
            required.extend(part.at(&["required"]).items().iter().filter_map(Json::str));
            for f in self.collect(part, depth + 1)? {
                match out.iter_mut().find(|o| o.0 == f.0) {
                    Some(old) => *old = f,
                    None => out.push(f),
                }
            }
        }
        for (name, v) in entries(schema.at(&["properties"])) {
            out.retain(|f| f.0 != *name);
            out.push((name.clone(), v, false));
        }
        for f in &mut out {
            f.2 |= required.contains(&f.0.as_str());
        }
        Some(out)
    }

    /// The field that tells the objects of a union apart, and its text in each.
    fn tag_of(&self, schema: &Json, all: &[&Json]) -> Option<(String, Vec<String>)> {
        if all.len() < 2 {
            return None;
        }
        let mut records = Vec::new();
        for one in all {
            let full = self.follow(one);
            if one.at(&["$ref"]).str().is_some() && target(one).is_none() || nullable(full) {
                return None;
            }
            records.push(self.fields_of(full)?);
        }
        let named = schema.at(&["discriminator", "propertyName"]).str();
        let names = named.into_iter().chain(records[0].iter().map(|f| f.0.as_str()));
        for name in names {
            let mut texts: Vec<String> = Vec::new();
            for (one, fields) in all.iter().zip(&records) {
                let Some((_, field, true)) = fields.iter().find(|f| f.0 == name && name != "_tag") else { break };
                let field = self.follow(field);
                let text = match only_text(field) {
                    Some(text) => Some(text.to_string()),
                    None if named == Some(name) && field.at(&["type"]).str() == Some("string") => mapped(schema, one),
                    None => None,
                };
                texts.extend(text.filter(|t| !texts.contains(t)));
            }
            if texts.len() == all.len() {
                return Some((name.to_string(), texts));
            }
        }
        None
    }

    /// Find the unions in the description first, because a record comes before the
    /// unions that it is in.
    fn find_tags(&mut self, v: &Json) {
        if let Some(all) = choices(v) {
            if let Some((field, texts)) = self.tag_of(v, &all) {
                for (one, text) in all.iter().zip(texts) {
                    if let Some(name) = target(one) {
                        self.tags.entry(name.to_string()).or_insert((field.clone(), text));
                    }
                }
            }
        }
        match v {
            Json::Arr(all) => all.iter().for_each(|v| self.find_tags(v)),
            Json::Obj(all) => all.iter().for_each(|(_, v)| self.find_tags(v)),
            _ => {}
        }
    }

    /// The field that tells the objects of a choice apart, and the text in each. A schema can be
    /// in several, but has one tag.
    fn told_apart(&self, schema: &Json, all: &[&Json]) -> Option<(String, Vec<String>)> {
        let (field, texts) = self.tag_of(schema, all)?;
        let known = |one: &&Json, text: &String| {
            target(one).is_none_or(|t| self.tags.get(t).is_some_and(|(f, t)| *f == field && t == text))
        };
        all.iter().zip(&texts).all(|(one, text)| known(one, text)).then_some((field, texts))
    }

    /// The parts of a schema that is a choice between objects, and not also null.
    fn named_choice<'v>(&self, schema: &'v Json) -> Option<Vec<&'v Json>> {
        let all = choices(schema)?;
        let whole = !nullable(schema) && ["oneOf", "anyOf"].iter().any(|k| schema.at(&[k]).items().len() == all.len());
        (whole && self.told_apart(schema, &all).is_some()).then_some(all)
    }

    /// Write an enum for one of several objects, if they can be told apart. Returns its name, or
    /// all the cases if some of them belong to another enum. `of` is the schema that this is.
    fn enum_of(&mut self, schema: &Json, all: &[&Json], name: &str, of: Option<&String>) -> Option<Vec<String>> {
        let (tag, texts) = self.told_apart(schema, all)?;
        let is_new = |one: &&Json| {
            target(one).is_none_or(|t| self.owned.get(t).is_none_or(|by| of.is_some() && by.as_ref() == of))
        };
        let new: Vec<bool> = all.iter().map(is_new).collect();
        let whole = new.iter().all(|n| *n);
        let name = match of {
            Some(_) if whole => name.to_string(),
            Some(_) => fresh(&format!("{name}Case"), &mut self.names),
            None => fresh(name, &mut self.names),
        };
        for one in all.iter().zip(&new).filter(|(_, new)| **new).filter_map(|(one, _)| target(one)) {
            self.owned.entry(one.to_string()).or_insert(None);
        }
        let (mut names, mut cases) = (Vec::new(), String::new());
        for ((one, text), new) in all.iter().zip(texts).zip(new) {
            let ours = match target(one).and_then(|t| self.schemas.get(t)) {
                Some(ours) => ours.clone(),
                None => fresh(&format!("{name}{}", type_name(&text)), &mut self.names),
            };
            names.push(ours.clone());
            if !new {
                continue;
            }
            let full = self.follow(one);
            comment(&mut cases, full.at(&["description"]).str().unwrap_or(""));
            let written = if text == case_text(&ours) { String::new() } else { format!(" as {}", quoted(&text)) };
            let mut fields = self.fields_of(full)?;
            fields.retain(|f| f.0 != tag);
            let lines = self.field_lines(&ours, &fields, Some(&tag), None);
            let body = if fields.is_empty() { String::new() } else { format!(" {{\n{lines}}}") };
            let _ = writeln!(cases, "{ours}{written}{body},");
        }
        if !cases.is_empty() {
            let with = if tag == "kind" { String::new() } else { format!(" with {{ tag = {} }}", quoted(&tag)) };
            let cases: String = cases.lines().map(|l| format!("  {l}\n")).collect();
            let _ = writeln!(self.out, "enum {name} derives Json{with} {{\n{cases}}}");
        }
        Some(if whole { vec![name] } else { names })
    }

    fn record(&mut self, name: &str, fields: &[(String, &Json, bool)], fixed: Option<(String, String)>) {
        let lines = self.field_lines(name, fields, None, fixed);
        let _ = writeln!(self.out, "record {name} derives Json {{\n{lines}}}");
    }

    /// The fields of a record or case. `tag` is a name that none can have, and `fixed` one that
    /// always holds this text.
    fn field_lines(
        &mut self,
        name: &str,
        fields: &[(String, &Json, bool)],
        tag: Option<&str>,
        fixed: Option<(String, String)>,
    ) -> String {
        let mut taken: HashSet<String> = ["_tag"].into_iter().chain(tag).map(String::from).collect();
        let mut lines = String::new();
        // Types of fields may add records of their own, which go before this one.
        for (original, schema, required) in fields {
            let ours = if is_name(original) { original.clone() } else { value_name(original) };
            let ours = fresh(&ours, &mut taken);
            let inner = format!("{name}{}", type_name(original));
            let ty = match &fixed {
                Some((field, text)) if field == original => quoted(text),
                _ => self.type_of(schema, &inner, &mut Vec::new()),
            };
            let ty = if *required { ty } else { optional(ty) };
            let rename = if ours == *original { String::new() } else { format!(" as {}", quoted(original)) };
            let _ = writeln!(lines, "  {ours}{rename}: {ty},");
        }
        lines
    }

    /// The type for a schema. An object inside another gets a record called `name`.
    /// `within` has the schemas around it that are only other names for a type.
    fn type_of(&mut self, schema: &Json, name: &str, within: &mut Vec<String>) -> String {
        if let Some(to) = schema.at(&["$ref"]).str() {
            let Some(target) = to.strip_prefix("#/components/schemas/") else {
                return "unknown".into();
            };
            let Some(ours) = self.schemas.get(target).cloned() else { return "unknown".into() };
            let full = self.root.at(&["components", "schemas", target]);
            if self.fields_of(full).is_none() && !within.is_empty() && self.reaches(full, within, 0) {
                return "unknown".into(); // a type can't contain itself without a record
            }
            // Another name for a type has the `?` in it, but a record can't.
            return if self.fields_of(full).is_some() && nullable(full) { optional(ours) } else { ours };
        }
        let mut kinds: Vec<&str> = schema.at(&["type"]).items().iter().filter_map(Json::str).collect();
        kinds.extend(schema.at(&["type"]).str());
        let null = nullable(schema);
        kinds.retain(|k| *k != "null");
        let ty = self.plain_type(schema, &kinds, name, within);
        if null {
            optional(ty)
        } else {
            ty
        }
    }

    fn reaches(&self, schema: &Json, names: &[String], depth: u32) -> bool {
        if depth > 20 {
            return true;
        }
        match schema {
            Json::Arr(all) => all.iter().any(|v| self.reaches(v, names, depth + 1)),
            Json::Obj(all) => all.iter().any(|(key, v)| match (key.as_str(), v.str()) {
                ("$ref", Some(to)) => {
                    let Some(name) = to.strip_prefix("#/components/schemas/") else { return false };
                    let next = self.root.at(&["components", "schemas", name]);
                    names.iter().any(|n| n == name)
                        || self.fields_of(next).is_none() && self.reaches(next, names, depth + 1)
                }
                _ => self.reaches(v, names, depth + 1),
            }),
            _ => false,
        }
    }

    fn plain_type(&mut self, schema: &Json, kinds: &[&str], name: &str, within: &mut Vec<String>) -> String {
        for key in ["oneOf", "anyOf"] {
            let all = schema.at(&[key]).items();
            if all.is_empty() {
                continue;
            }
            let is_null = |s: &&Json| s.at(&["type"]).str() == Some("null");
            let rest: Vec<&Json> = all.iter().filter(|s| !is_null(s)).collect();
            let ty = match rest.as_slice() {
                [one] => self.type_of(one, name, within),
                _ => match self.enum_of(schema, &rest, name, None).as_deref() {
                    Some([one]) => {
                        self.out.push('\n');
                        one.clone()
                    }
                    Some(all) => format!("({})", all.join(" | ")),
                    None => "unknown".into(),
                },
            };
            return if rest.len() < all.len() { optional(ty) } else { ty };
        }
        if let [one] = schema.at(&["allOf"]).items() {
            if entries(schema.at(&["properties"])).is_empty() {
                return self.type_of(one, name, within);
            }
        }
        if let Some(fields) = self.fields_of(schema) {
            let name = fresh(name, &mut self.names);
            self.record(&name, &fields, None);
            self.out.push('\n');
            return name;
        }
        let texts = schema.at(&["enum"]).items();
        match kinds {
            ["string"] => "string".into(),
            ["integer"] => "integer".into(),
            ["number"] | ["integer", "number"] | ["number", "integer"] => "number".into(),
            ["boolean"] => "boolean".into(),
            ["array"] => self.list(schema, name, within),
            [] if *schema.at(&["items"]) != Json::Null => self.list(schema, name, within),
            [] if !texts.is_empty() && texts.iter().all(|t| t.str().is_some()) => "string".into(),
            ["object"] => {
                let ty = match schema.at(&["additionalProperties"]) {
                    more @ Json::Obj(_) => self.type_of(more, &format!("{name}Value"), within),
                    _ => "unknown".into(),
                };
                if ty.ends_with('?') {
                    return "{[string]: unknown}".into();
                }
                format!("{{[string]: {ty}}}")
            }
            _ => "unknown".into(),
        }
    }

    fn list(&mut self, schema: &Json, name: &str, within: &mut Vec<String>) -> String {
        let item = self.type_of(schema.at(&["items"]), &format!("{name}Item"), within);
        // A list can't hold nil.
        if item.ends_with('?') {
            return "unknown[]".into();
        }
        item + "[]"
    }

    // Operations --------------------------------------------------------------------------

    fn params(&mut self, path: &str, item: &Json, op: &Json, name: &str) -> Vec<Param> {
        let mut out: Vec<Param> = Vec::new();
        let mut taken: HashSet<String> = self.names.iter().cloned().collect();
        taken.extend(["body", "options"].map(String::from));
        let own = op.at(&["parameters"]).items().iter();
        for p in own.chain(item.at(&["parameters"]).items()) {
            let p = self.follow(p);
            let Some(original) = p.at(&["name"]).str() else { continue };
            let place = match p.at(&["in"]).str() {
                Some("path") if path.contains(&format!("{{{original}}}")) => "path",
                Some("query") => "query",
                Some("header") => "header",
                _ => continue,
            };
            let ignored = ["accept", "content-type", "authorization"].contains(&original.to_lowercase().as_str());
            let known = out.iter().any(|o| o.original == original && o.place == place);
            if known || place == "header" && ignored {
                continue;
            }
            let schema = self.follow(p.at(&["schema"])).clone();
            let is_object = self.fields_of(&schema).is_some()
                || choices(&schema).is_some_and(|all| self.told_apart(&schema, &all).is_some());
            let ty = match self.type_of(&schema, &format!("{name}{}", type_name(original)), &mut Vec::new()) {
                t if t.starts_with(['{', 'u', '(']) || is_object => {
                    if t == "unknown[]" {
                        t
                    } else {
                        "string".into()
                    }
                }
                t => t.trim_end_matches('?').to_string(),
            };
            let required = is_true(p.at(&["required"])) || place == "path";
            let joined = *p.at(&["explode"]) == Json::Bool(false) || place != "query";
            out.push(Param {
                name: fresh(&value_name(original), &mut taken),
                original: original.to_string(),
                ty,
                place,
                required,
                joined,
            });
        }
        // A path can have values that the description forgets to list.
        let mut rest = path;
        while let Some((_, after)) = rest.split_once('{') {
            let Some((original, after)) = after.split_once('}') else { break };
            rest = after;
            if !out.iter().any(|o| o.original == original && o.place == "path") {
                out.push(Param {
                    name: fresh(&value_name(original), &mut taken),
                    original: original.to_string(),
                    ty: "string".into(),
                    place: "path",
                    required: true,
                    joined: true,
                });
            }
        }
        // In the order of the path, then the others as described.
        let at = |p: &Param| path.find(&format!("{{{}}}", p.original)).filter(|_| p.place == "path");
        out.sort_by_key(|p| at(p).unwrap_or(usize::MAX));
        out
    }

    fn operation(&mut self, path: &str, method: &str, item: &Json, op: &Json) {
        let id = op.at(&["operationId"]).str().map_or(format!("{method} {path}"), String::from);
        let api = self.api.clone();
        let name = fresh(&value_name(&id), &mut self.names);
        let prefix = capital(&name);
        let params = self.params(path, item, op, &prefix);

        let mut signature: Vec<String> =
            params.iter().filter(|p| p.required).map(|p| format!("{}: {}", p.name, p.ty)).collect();
        let mut before = String::new();
        let mut body = None;
        let mut content_type = None;
        let written = self.follow(op.at(&["requestBody"])).clone();
        if let Some((kind, holds)) = content(&written) {
            content_type = Some(kind.to_string());
            let required = is_true(written.at(&["required"]));
            let ty = match &holds {
                Content::Json(schema) => self.type_of(schema, &format!("{prefix}Body"), &mut Vec::new()),
                Content::Text => "string".into(),
            };
            let ty = if required { ty } else { optional(ty) };
            let text = match holds {
                Content::Json(_) => {
                    let write = self.wrapper(&format!("{prefix}Request"), &ty);
                    // The derived record around it knows the names of every field.
                    let _ = writeln!(
                        before,
                        "  local text: string? = {write}.toJson({write} {{ value = body }}):sub(10, -2)"
                    );
                    if ty.ends_with('?') || ty == "unknown" {
                        before.push_str("  if body == nil then text = nil end\n");
                    }
                    "text"
                }
                Content::Text => "body",
            };
            signature.push(format!("body: {ty}"));
            body = Some(text);
        }
        let options: Vec<&Param> = params.iter().filter(|p| !p.required).collect();
        if !options.is_empty() {
            let record = fresh(&format!("{prefix}Options"), &mut self.names);
            let fields: Vec<String> = options.iter().map(|p| format!("{}: {}?", p.name, p.ty)).collect();
            let _ = writeln!(self.out, "\nrecord {record} {{ {} }}", fields.join(", "));
            signature.push(format!("options: {record}?"));
        }

        // The first answer that means success, and whether another one is empty.
        let responses = entries(op.at(&["responses"]));
        let success: Vec<&Json> =
            responses.iter().filter(|(code, _)| code.starts_with('2')).map(|(_, r)| self.follow(r)).collect();
        let holds = success.iter().find_map(|r| content(r));
        let sometimes = success.iter().any(|r| content(r).is_none());
        let (ty, read) = match holds {
            None => (String::new(), String::new()),
            Some((_, Content::Text)) => ("string".to_string(), "answer.body".to_string()),
            Some((_, Content::Json(schema))) => {
                let schema = schema.clone();
                let ty = self.type_of(&schema, &format!("{prefix}Answer"), &mut Vec::new());
                let read = self.wrapper(&format!("{prefix}Result"), &ty);
                let read = format!("{read}.fromJson('{{\"value\":' .. answer.body .. \"}}\")");
                (
                    ty,
                    format!(
                        "match {read} {{ Ok result => result.value, JsonError e => broken({}, answer, e)? }}",
                        quoted(&name)
                    ),
                )
            }
        };

        self.out.push('\n');
        let about = op.at(&["summary"]).str().or(op.at(&["description"]).str()).unwrap_or("");
        comment(&mut self.out, about);
        let result = match ty.as_str() {
            "" => String::new(),
            t if sometimes => format!(": {}", optional(t.to_string())),
            t => format!(": {t}"),
        };
        let _ = writeln!(
            self.out,
            "export fn {name}({}){result} fails {api}Error requires {api}\n{before}",
            signature.join(", ")
        );
        self.out.pop();
        let value = |p: &Param| match p.required {
            true => p.name.clone(),
            false => format!("options and options.{}", p.name),
        };
        let listed = |place: &str| -> Vec<String> {
            let these = params.iter().filter(|p| p.place == place);
            these
                .map(|p| {
                    let joined = if p.joined && place == "query" { ", true" } else { "" };
                    format!("{{ {}, {}{joined} }}", quoted(&p.original), value(p))
                })
                .collect()
        };
        let table = |all: Vec<String>| if all.is_empty() { "{}".into() } else { format!("{{ {} }}", all.join(", ")) };
        let mut headers = listed("header");
        if !ty.is_empty() && ty != "string" {
            headers.push("{ \"Accept\", \"application/json\" }".into());
        }
        if let Some(kind) = content_type {
            headers.push(format!("{{ \"Content-Type\", {} }}", quoted(&kind)));
        }
        let mut template = path.to_string();
        let in_path: Vec<&Param> = params.iter().filter(|p| p.place == "path").collect();
        for p in &in_path {
            template = template.replace(&format!("{{{}}}", p.original), "{}");
        }
        let call = format!(
            "request({}, \"{}\", address({}, {}, {}), headerList({}){})?",
            quoted(&name),
            method.to_uppercase(),
            quoted(&template),
            table(in_path.iter().map(|p| p.name.clone()).collect()),
            table(listed("query")),
            table(headers),
            body.map_or(String::new(), |b| format!(", {b}")),
        );
        if read.is_empty() {
            let _ = writeln!(self.out, "  {call}\nend");
        } else {
            let empty = if sometimes { "  if answer.body == \"\" then return nil end\n" } else { "" };
            let _ = writeln!(self.out, "  local answer = {call}\n{empty}  return {read}\nend");
        }
    }

    /// A record with one field, to convert a value of any type.
    fn wrapper(&mut self, name: &str, ty: &str) -> String {
        let name = fresh(name, &mut self.names);
        let _ = writeln!(self.out, "\nrecord {name} derives Json {{ value: {ty} }}");
        name
    }
}
