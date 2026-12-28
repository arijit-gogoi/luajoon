//! Describes a program's own API as OpenAPI 3.2, for `luajoon openapi` and `openapi()` of
//! `luajoon.server`. `src/openapi.rs` goes the other way.
//!
//! Nobody writes any of it down. `answers.rs` finds out what each line of a `route` reads and
//! answers, `shapes.rs` names the types in that, and `runtime/luajoon/schema.lua` writes their
//! schemas, as it does for `Note.jsonSchema()`.

mod answers;
mod shapes;

use std::collections::{BTreeMap, HashSet};

use answers::{Content, Found, Line, Walk};
use shapes::Shapes;

use crate::ast::*;
use crate::check::Facts;
use crate::diag::{Diag, Source, Span};
use crate::json::{object, Json};
use crate::lsp::comment_above;
use crate::sandbox::Sandbox;
use crate::types::{Ty, World};

/// A module of the program.
pub struct Part<'a> {
    pub name: &'a str,
    pub source: &'a Source,
    pub ast: &'a Module,
    pub facts: &'a Facts,
}

pub struct Description {
    /// What `openapi({ title = "Links" })` says, if it is written there as text.
    pub about: BTreeMap<String, String>,
    /// Everything after `info` and `servers`.
    pub rest: Vec<(String, Json)>,
    /// What it can't say, by the part of the program.
    pub doubts: Vec<(usize, Diag)>,
    /// How many lines are for people with a browser.
    pub pages: usize,
}

/// The version of OpenAPI, the first that knows `QUERY`.
pub const VERSION: &str = "3.2.0";

/// Headers that OpenAPI describes elsewhere, or that a client sends by itself.
const ORDINARY: [&str; 16] = [
    "accept",
    "accept-encoding",
    "accept-language",
    "authorization",
    "connection",
    "content-length",
    "content-type",
    "cookie",
    "host",
    "origin",
    "referer",
    "traceparent",
    "user-agent",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-real-ip",
];

/// Where the schema `types[n]` goes, once it is known, or the parameters in it.
const SCHEMA: &str = "\0schema";
const PARAMETERS: &str = "\0parameters";

/// What a path answers, by method.
type Operations = Vec<(String, Json)>;

/// Describe a program, whose first file is the last part.
pub fn describe(parts: &[Part], world: &World, sandbox: &mut Sandbox) -> Result<Description, String> {
    let mut walk = Walk::new(parts, world);
    let lines = walk.lines();
    let (about, mut doubts) = (walk.about, walk.doubts);
    let mut shapes = Shapes::new(world);
    // By the path without the names in it, because OpenAPI has no two paths that differ in these.
    let mut paths: Vec<(String, String, Operations)> = Vec::new();
    let mut names = HashSet::new();
    let shared = shared_functions(&lines);
    let mut pages = 0;
    let mut secured: Option<bool> = None;
    for line in &lines {
        if !line.json && line.found.is_page(line.route) {
            pages += 1;
            continue;
        }
        let shape: String = line.route.segments.iter().map(|s| "/".to_string() + text_of(s).unwrap_or("{}")).collect();
        let method = line.route.method.to_ascii_lowercase();
        let at = match paths.iter().position(|(s, ..)| *s == shape) {
            Some(at) => at,
            None => {
                let path = line.route.segments.iter().map(|s| match (text_of(s), s.name()) {
                    (None, Some(name)) => format!("/{{{}}}", name.s),
                    (text, _) => format!("/{}", text.unwrap_or_default()),
                });
                paths.push((shape, path.collect(), Vec::new()));
                paths.len() - 1
            }
        };
        let (_, path, item) = &mut paths[at];
        if item.iter().any(|(m, _)| *m == method) {
            let msg = "OpenAPI can't tell this from another path of the program, so the description leaves it out";
            doubts.push((line.part, Diag::new(line.route.path_span, msg)));
            continue;
        }
        if line.found.headers.iter().any(|h| h.eq_ignore_ascii_case("authorization")) {
            *secured.get_or_insert(false) |= line.found.bearer;
        }
        let id = operation_id(parts, line, &shared, &mut names);
        item.push((method, operation(parts, line, path, id, &mut shapes)));
    }
    let made = sandbox.text(&shapes.lua())?;
    let made = Json::parse(&made).ok_or("the schemas aren't valid JSON")?;
    let types = made.at(&["types"]).items();
    let comments = shapes.comments(parts);
    let schemas = match made.at(&["schemas"]) {
        Json::Obj(all) => {
            all.iter().map(|(name, s)| (name.clone(), commented(s.clone(), comments.get(name)))).collect()
        }
        _ => Vec::new(),
    };
    let paths = paths.into_iter().map(|(_, path, item)| (path, fill(Json::Obj(item), types)));
    let mut components = vec![("schemas".to_string(), Json::Obj(schemas))];
    if let Some(bearer) = secured {
        let scheme = if bearer {
            object! { "type" => "http", "scheme" => "bearer" }
        } else {
            object! { "type" => "apiKey", "in" => "header", "name" => "Authorization" }
        };
        components.push(("securitySchemes".into(), object! { "authorization" => scheme }));
    }
    let rest =
        vec![("paths".to_string(), Json::Obj(paths.collect())), ("components".to_string(), Json::Obj(components))];
    Ok(Description { about, rest, doubts, pages })
}

/// A part of a path that is always the same.
fn text_of(s: &Segment) -> Option<&str> {
    match s {
        Segment::Text(t) => Some(t),
        _ => None,
    }
}

/// Put the schemas in their places.
fn fill(v: Json, types: &[Json]) -> Json {
    let which = |v: &Json, key: &str| match v {
        Json::Obj(all) if all.len() == 1 && all[0].0 == key => all[0].1.num(),
        _ => None,
    };
    if let Some(n) = which(&v, SCHEMA) {
        return types[n].clone();
    }
    match v {
        Json::Obj(all) => Json::Obj(all.into_iter().map(|(k, v)| (k, fill(v, types))).collect()),
        Json::Arr(all) => {
            let mut out = Vec::new();
            for v in all {
                match which(&v, PARAMETERS) {
                    Some(n) => out.extend(fields_as_parameters(&types[n])),
                    None => out.push(fill(v, types)),
                }
            }
            Json::Arr(out)
        }
        v => v,
    }
}

/// The parameters of a query that a record reads as a whole.
fn fields_as_parameters(schema: &Json) -> Vec<Json> {
    let Json::Obj(fields) = schema.at(&["properties"]) else { return Vec::new() };
    let needed = |name: &str| schema.at(&["required"]).items().iter().any(|n| n.str() == Some(name));
    fields.iter().map(|(name, s)| parameter("query", name, needed(name), without_null(s.clone()))).collect()
}

/// An address can leave a parameter out, but can't send null.
fn without_null(schema: Json) -> Json {
    let Json::Obj(all) = schema else { return schema };
    let not_null = |v: &Json| *v != Json::Null && v.str() != Some("null");
    let each = all.into_iter().map(|(k, v)| match (k.as_str(), v) {
        ("type" | "enum", Json::Arr(all)) => {
            let mut left: Vec<Json> = all.into_iter().filter(not_null).collect();
            let v = if k == "type" && left.len() == 1 { left.remove(0) } else { Json::Arr(left) };
            (k, v)
        }
        (_, v) => (k, v),
    });
    Json::Obj(each.collect())
}

fn commented(schema: Json, comment: Option<&String>) -> Json {
    match (schema, comment) {
        (Json::Obj(mut all), Some(comment)) if !all.iter().any(|(k, _)| k == "description") => {
            all.push(("description".into(), comment.as_str().into()));
            Json::Obj(all)
        }
        (schema, _) => schema,
    }
}

fn parameter(place: &str, name: &str, required: bool, schema: Json) -> Json {
    object! { "name" => name, "in" => place, "required" => required, "schema" => schema }
}

/// The function that a line calls, as in `GET "/notes" => list(req)?`.
fn function_of<'a>(line: &Line<'a>) -> Option<&'a String> {
    match &line.body.called().kind {
        ExprKind::Call(f, _) => match &f.bare().kind {
            ExprKind::Name(name) => Some(name),
            _ => None,
        },
        _ => None,
    }
}

/// The functions that several lines call, which are no name for any of them.
fn shared_functions(lines: &[Line]) -> HashSet<String> {
    let mut seen = HashSet::new();
    lines.iter().filter_map(function_of).filter(|n| !seen.insert(*n)).cloned().collect()
}

fn operation_id(parts: &[Part], line: &Line, shared: &HashSet<String>, taken: &mut HashSet<String>) -> String {
    // Not one of the library, such as `json`.
    let own = |name: &&String| {
        let part = &parts[line.part];
        let imported = part.ast.imports.iter().find(|i| i.names.iter().any(|n| n.s == **name));
        !shared.contains(*name) && imported.is_none_or(|i| parts.iter().any(|p| p.name == i.from))
    };
    let name = function_of(line).filter(own).cloned().unwrap_or_else(|| {
        let words = line.route.segments.iter().filter_map(|s| text_of(s).or(s.name().map(|n| n.s.as_str())));
        let words = words.flat_map(|w| w.split(|c: char| !c.is_ascii_alphanumeric())).filter(|w| !w.is_empty());
        let capital = |w: &str| w[..1].to_ascii_uppercase() + &w[1..];
        line.route.method.to_ascii_lowercase() + &words.map(capital).collect::<String>()
    });
    let mut out = name.clone();
    let mut n = 1;
    while !taken.insert(out.clone()) {
        n += 1;
        out = format!("{name}{n}");
    }
    out
}

/// The comment right above a line of a `route`, if the line starts there.
fn comment_of(source: &Source, route: &Route) -> String {
    let at: Span = route.path_span;
    let begin = source.text[..at.start as usize].rfind('\n').map_or(0, |i| i + 1);
    if source.text[begin..at.start as usize].trim() == route.method {
        comment_above(&source.text, at).trim().to_string()
    } else {
        String::new()
    }
}

fn operation(parts: &[Part], line: &Line, path: &str, id: String, shapes: &mut Shapes) -> Json {
    let found = &line.found;
    let mut out = Vec::new();
    let mut add = |key: &str, v: Json| out.push((key.to_string(), v));
    let comment = comment_of(parts[line.part].source, line.route);
    if !comment.is_empty() {
        let text = comment.replace('\n', " ");
        let end = text.find(". ").map_or(text.len(), |i| i + 1);
        add("summary", text[..end].trim_end_matches('.').into());
        if end < text.len() {
            add("description", comment.as_str().into());
        }
    }
    add("operationId", id.into());
    let parameters = parameters(line, path, shapes);
    if !parameters.is_empty() {
        add("parameters", parameters.into());
    }
    if let Some(body) = body(found, shapes) {
        add("requestBody", body);
    }
    add("responses", responses(found, shapes));
    if found.headers.iter().any(|h| h.eq_ignore_ascii_case("authorization")) {
        let needed = object! { "authorization" => Vec::new() };
        let refuses = found.answers.iter().any(|a| matches!(a.status, Some(401 | 403)));
        // Without an answer that refuses, it is only looked at.
        let all = if refuses { vec![needed] } else { vec![needed, Json::Obj(Vec::new())] };
        add("security", all.into());
    }
    Json::Obj(out)
}

fn parameters(line: &Line, path: &str, shapes: &mut Shapes) -> Vec<Json> {
    let found = &line.found;
    let mut out = Vec::new();
    // Another line may have given the path other names.
    let names = path.split('/').filter_map(|p| p.strip_prefix('{')?.strip_suffix('}'));
    for (segment, name) in line.route.segments.iter().filter(|s| s.name().is_some()).zip(names) {
        let kind = match segment {
            Segment::Integer(_) => "integer",
            Segment::Number(_) => "number",
            _ => "string",
        };
        let mut one = parameter("path", name, true, object! { "type" => kind });
        if let (Segment::Rest(_), Json::Obj(all)) = (segment, &mut one) {
            all.insert(2, ("description".into(), "The rest of the path, which can have slashes".into()));
        }
        out.push(one);
    }
    for t in &found.queries {
        out.push(object! { PARAMETERS => shapes.fields(t) });
    }
    for (name, number) in &found.query {
        let kind = if *number { "number" } else { "string" };
        out.push(parameter("query", name, false, object! { "type" => kind }));
    }
    for name in found.headers.iter().filter(|h| !ORDINARY.contains(&h.to_ascii_lowercase().as_str())) {
        out.push(parameter("header", name, false, object! { "type" => "string" }));
    }
    for name in &found.cookies {
        out.push(parameter("cookie", name, false, object! { "type" => "string" }));
    }
    out
}

/// One of these types.
fn any_of(all: Vec<Json>) -> Json {
    match <[Json; 1]>::try_from(all) {
        Ok([one]) => one,
        Err(all) => object! { "anyOf" => all },
    }
}

fn holding(kind: &str, schema: Json) -> (String, Json) {
    (kind.to_string(), object! { "schema" => schema })
}

fn body(found: &Found, shapes: &mut Shapes) -> Option<Json> {
    let mut content = Vec::new();
    let mut read = |all: &[Ty], derived: bool| -> Vec<Json> {
        all.iter().map(|t| object! { SCHEMA => shapes.kind(t, derived) }).collect()
    };
    if !found.bodies.is_empty() {
        content.push(holding("application/json", any_of(read(&found.bodies, true))));
    }
    if !found.forms.is_empty() {
        content.push(holding("application/x-www-form-urlencoded", any_of(read(&found.forms, true))));
    }
    if content.is_empty() && found.raw_body {
        content.push(holding("text/plain", object! { "type" => "string" }));
    }
    (!content.is_empty()).then(|| object! { "required" => true, "content" => Json::Obj(content) })
}

fn responses(found: &Found, shapes: &mut Shapes) -> Json {
    // `None`, for what the program works out, comes last.
    let mut statuses: Vec<Option<u32>> = found.answers.iter().map(|a| a.status).collect();
    statuses.sort_by_key(|s| s.unwrap_or(u32::MAX));
    statuses.dedup();
    let mut out = Vec::new();
    for status in statuses {
        let all: Vec<_> = found.answers.iter().filter(|a| a.status == status).collect();
        let mut one = vec![("description".to_string(), Json::from(status.map_or("Another answer", reason)))];
        if all.iter().any(|a| a.leads) {
            let location = object! { "schema" => object! { "type" => "string" } };
            one.push(("headers".into(), object! { "Location" => location }));
        }
        let mut json: Vec<Json> = Vec::new();
        let mut content: Vec<(String, Json)> = Vec::new();
        for a in &all {
            match &a.content {
                Content::Json(t, derived) => {
                    let schema = object! { SCHEMA => shapes.kind(t, *derived) };
                    if !json.contains(&schema) {
                        json.push(schema);
                    }
                }
                Content::Other(Some(kind)) | Content::Page(kind) if !content.iter().any(|(k, _)| k == kind) => {
                    content.push(holding(kind, object! { "type" => "string" }));
                }
                _ => {}
            }
        }
        if !json.is_empty() {
            content.insert(0, holding("application/json", any_of(json)));
        }
        if !content.is_empty() {
            one.push(("content".into(), Json::Obj(content)));
        }
        out.push((status.map_or("default".to_string(), |s| s.to_string()), Json::Obj(one)));
    }
    if out.is_empty() {
        out.push(("default".into(), object! { "description" => "Another answer" }));
    }
    Json::Obj(out)
}

fn reason(status: u32) -> &'static str {
    match status {
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        204 => "No content",
        301 | 308 => "Moved for good",
        302 | 303 | 307 => "Found at another address",
        304 => "Not modified",
        400 => "Bad request",
        401 => "Not logged in",
        403 => "Forbidden",
        404 => "Not found",
        405 => "Method not allowed",
        409 => "Conflict",
        410 => "Gone",
        413 => "Too large",
        415 => "Unsupported media type",
        422 => "Invalid data",
        429 => "Too many requests",
        500 => "Internal error",
        502 => "Bad gateway",
        503 => "Unavailable",
        504 => "Timed out",
        _ => match status / 100 {
            1 => "Information",
            2 => "Success",
            3 => "Redirect",
            4 => "Refused",
            _ => "Failed",
        },
    }
}
