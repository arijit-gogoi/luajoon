//! Refuses `prefetch` on a line of a `route` that changes something: browsers load such a page
//! when a pointer rests on a link to it, before anyone has clicked.
//!
//! `loops.rs` walks through the program and says what uses what. This knows what changes
//! something in the library, and looks for it from each line on. What the server does about
//! prefetching is in `runtime/luajoon/route.lua` and `server.lua`.

use std::collections::{BTreeSet, HashMap, VecDeque};

use crate::diag::{Diag, Span};
use crate::loops::{Found, Key};
use crate::types::World;

/// What changes something outside of the request, by module. A test compares it with `lib/`.
const CHANGES: &[(&str, &[&str])] = &[
    ("io", &["open", "write"]),
    ("luajoon.files", &["Files.save", "Files.delete"]),
    ("luajoon.fs", &["writeFile", "appendFile"]),
    ("luajoon.jobs", &["Jobs.add", "Jobs.retry", "Jobs.remove", "work", "runDue"]),
    // Otherwise a visitor would use it up without a click.
    ("luajoon.limits", &["Limit.take", "Limit.reset"]),
    ("luajoon.mail", &["Mailer.send"]),
    // It would count pages that nobody has opened.
    ("luajoon.metrics", &["Counter.add"]),
    ("luajoon.postgres", &["Postgres.execute", "Postgres.script"]),
    ("luajoon.postgres_jobs", &["Jobs.add", "Jobs.retry", "Jobs.remove", "work", "runDue"]),
    ("luajoon.postgres_pubsub", &["Topic.publish"]),
    ("luajoon.pubsub", &["Topic.publish"]),
    ("luajoon.redis", &["Redis.set", "Redis.delete", "Redis.increment", "Redis.call", "Redis.pipeline"]),
    (
        "luajoon.shared",
        &[
            "Dictionary.set",
            "Dictionary.add",
            "Dictionary.delete",
            "Dictionary.increment",
            "Dictionary.push",
            "Dictionary.pop",
            "Dictionary.receive",
        ],
    ),
    ("luajoon.sqlite", &["Sqlite.execute", "Sqlite.script"]),
    ("luajoon.web", &["setCookie", "clearCookie", "Cookie.set", "Cookie.clear"]),
    ("os", &["exit", "remove", "rename", "tmpname"]),
];
/// Not a change, but these answer without an end, so there is nothing to load early.
const STREAMS: &[(&str, &[&str])] = &[("luajoon.datastar", &["live"]), ("luajoon.server", &["stream"])];

/// A line of a `route` with `prefetch`.
pub struct Early {
    pub part: usize,
    pub word: Span,
    pub key: Key,
}

/// What a function does that a page which is loaded early mustn't, and where.
#[derive(Clone, Debug)]
pub struct Act {
    pub what: String,
    pub place: String,
}

/// Every line with `prefetch` that can't have it, with the part that it is in.
pub fn refused(found: &Found, world: &World) -> Vec<(usize, Diag)> {
    if found.early.is_empty() {
        return Vec::new();
    }
    let known = library(world);
    found.early.iter().filter_map(|line| Some((line.part, message(line, reach(found, &known, &line.key)?)))).collect()
}

fn message(line: &Early, act: Act) -> Diag {
    let Act { what, place } = act;
    let msg = format!("browsers load a page with `prefetch` before anyone has clicked, but this one {what}");
    let d = Diag::new(line.word, msg).note(format!("that is at {place}"));
    if what.contains("stream") {
        return d.note("leave out `prefetch`");
    }
    d.note("leave out `prefetch`, or let the page ask for the change once it is really open, as in `<body data-init={post(\"/seen\")}>`")
}

/// The nearest thing that this line does and mustn't.
fn reach(found: &Found, known: &HashMap<Key, String>, line: &Key) -> Option<Act> {
    let mut seen = BTreeSet::from([line]);
    let mut open = VecDeque::from([line]);
    while let Some(key) = open.pop_front() {
        if let Some(act) = found.acts.get(key) {
            return Some(act.clone());
        }
        for (next, place) in found.steps.get(key).into_iter().flatten() {
            if let Some(what) = known.get(next) {
                return Some(Act { what: what.clone(), place: place.clone() });
            }
            if seen.insert(next) {
                open.push_back(next);
            }
        }
    }
    None
}

/// Everything outside of the program that changes something, or may.
fn library(world: &World) -> HashMap<Key, String> {
    let mut names: HashMap<Key, String> = HashMap::new();
    for ((module, at), nature) in &world.natures {
        names.insert((module.clone(), at.start), nature.name().to_string());
    }
    for d in world.records.iter().chain(&world.services) {
        for (member, at) in &d.places {
            names.insert((d.module.clone(), at.start), format!("{}.{member}", d.name));
        }
    }
    let has = |all: &[(&str, &[&str])], module: &str, name: &str| {
        all.iter().any(|(m, names)| *m == module && names.contains(&name))
    };
    let mut out = HashMap::new();
    for (key, name) in names {
        if has(CHANGES, &key.0, &name) {
            out.insert(key, format!("changes something with `{name}`"));
        } else if has(STREAMS, &key.0, &name) {
            out.insert(key, format!("answers with a stream, by `{name}`"));
        }
    }
    // What the program's own Lua and Rust functions do can't be seen.
    for ((module, at), nature) in &world.natures {
        let own = !module.starts_with("luajoon.")
            && !["_G", "string", "table", "math", "os", "io"].contains(&module.as_str());
        if own && nature.is_unmarked() {
            let what = format!(
                "calls `{}`, and the compiler can't see whether that changes something, since it isn't `pure`",
                nature.name()
            );
            out.insert((module.clone(), at.start), what);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name that changes in `lib/` would otherwise be let through without a word.
    #[test]
    fn knows_the_library() {
        let mut lib = HashMap::new();
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/lib")).expect("lib") {
            let text = std::fs::read_to_string(file.expect("a file").path()).expect("text");
            for module in text.split("extern module \"").skip(1) {
                let (name, body) = module.split_once('"').expect("a name");
                lib.insert(name.to_string(), body.to_string());
            }
        }
        for (module, names) in CHANGES.iter().chain(STREAMS) {
            let body = lib.get(*module).unwrap_or_else(|| panic!("no module {module}"));
            for name in *names {
                let (within, member) = match name.split_once('.') {
                    Some((owner, member)) => {
                        let from = [format!("record {owner}"), format!("service {owner}")]
                            .iter()
                            .find_map(|t| body.find(t.as_str()));
                        (&body[from.unwrap_or_else(|| panic!("no {owner} in {module}"))..], member)
                    }
                    None => (body.as_str(), *name),
                };
                let good = [format!("fn {member}("), format!("fn {member}<"), format!(" {member}: fn(")]
                    .iter()
                    .any(|t| within.contains(t.as_str()));
                assert!(good, "no {name} in {module}");
            }
        }
    }
}
