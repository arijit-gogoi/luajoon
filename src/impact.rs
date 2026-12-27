//! `luajoon impact` and `luajoon map`: what a change would reach, and what a
//! program consists of. Agents read this, so it stays short and says which line
//! to look at.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use crate::check::{closest, Effect};
use crate::graph::{read_all, shown_path, Graph, Key, Kind, Node, Ripple, Use};
use crate::json::{object, Json};
use crate::project::STACK;

/// Places to list before only counting the rest. `--json` has them all.
const LINES: usize = 40;

/// Lines of a map with every signature in it, before it shows only names.
const PAGE: usize = 150;

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// The checker needs a large stack.
fn with_stack<T: Send>(f: impl FnOnce() -> Result<T, String> + Send) -> Result<T, String> {
    std::thread::scope(|s| match std::thread::Builder::new().stack_size(STACK).spawn_scoped(s, f) {
        Ok(worker) => worker.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
        Err(e) => Err(format!("can't start a thread: {e}")),
    })
}

/// Look at the programs in a directory. A file stands for the ones around it, and is
/// then all that the question is about.
fn look(path: &Path) -> Result<(Graph, Option<String>), String> {
    if path.is_dir() {
        return Ok((read_all(path, &read)?, None));
    }
    if read(path).is_none() {
        return Err(format!("can't read `{}`", path.display()));
    }
    let here = std::env::current_dir().ok().and_then(|d| path.strip_prefix(d).ok()).unwrap_or(path);
    let near = here.is_relative() && !here.starts_with("..");
    let dir = if near { Path::new(".") } else { here.parent().unwrap_or(Path::new(".")) };
    let g = read_all(dir, &read)?;
    let file = shown_path(here);
    if !g.nodes.values().any(|n| n.file == file) {
        return Err(format!("no program in `{}` has `{file}`", dir.display()) + doubt(&g).trim_end());
    }
    Ok((g, Some(file)))
}

/// Everything that a change to something would reach.
#[derive(Default)]
struct Reach {
    /// Where it is used itself, tests aside.
    direct: BTreeSet<Use>,
    /// Definitions that depend on it in some way, except the ones in `direct`.
    through: BTreeSet<Key>,
    routes: BTreeSet<Key>,
    /// Test files, with how often each uses it directly.
    tests: BTreeMap<String, usize>,
}

/// The thing itself, and its fields or columns.
fn whole(g: &Graph, key: &Key) -> Vec<Key> {
    let inside = format!("{key}.");
    let part = |(k, n): &(&Key, &Node)| *k == key || k.starts_with(&inside) && n.kind != Kind::Function;
    g.nodes.iter().filter(part).map(|(k, _)| k.clone()).collect()
}

fn routes_in<'g>(g: &'g Graph, item: &'g Key) -> impl Iterator<Item = &'g Key> {
    // A line of a `route` is known by the code in it, and belongs to what that is in.
    let all = g.uses.values().flatten().filter(move |u| u.from == *item);
    all.filter_map(|u| u.route.as_ref()).collect::<BTreeSet<_>>().into_iter()
}

/// The lines of every `route` in `item`. A `_` stands for the routes of what it calls.
fn all_routes(g: &Graph, item: &Key, out: &mut BTreeSet<Key>) {
    for r in routes_in(g, item) {
        if out.insert(r.clone()) && g.nodes[r].name == "_" {
            behind(g, r, out);
        }
    }
}

fn behind(g: &Graph, rest: &Key, out: &mut BTreeSet<Key>) {
    for (k, all) in &g.uses {
        if all.iter().any(|u| u.route.as_ref() == Some(rest) && u.from != *k) {
            all_routes(g, k, out);
        }
    }
}

/// The members of services that a function gives code for, all of which may use the
/// helpers next to it. `main` provides services that have nothing to do with each other.
fn gives_in<'g>(g: &'g Graph, item: &Key) -> BTreeSet<&'g Key> {
    if g.nodes[item].kind != Kind::Function || g.nodes[item].name == "main" {
        return BTreeSet::new();
    }
    let all = g.uses.values().flatten().filter(|u| u.from == *item);
    all.filter_map(|u| u.gives.as_ref()).collect()
}

fn reach(g: &Graph, key: &Key) -> Reach {
    let near = |u: &Use| if u.gives.is_none() { gives_in(g, &u.from) } else { BTreeSet::new() };
    let mut out = Reach::default();
    let start = whole(g, key);
    for k in &start {
        all_routes(g, k, &mut out.routes);
    }
    let mut open = start.clone();
    open.extend(start.iter().flat_map(|k| gives_in(g, k)).cloned());
    let mut seen: BTreeSet<Key> = open.iter().cloned().collect();
    while let Some(k) = open.pop() {
        let first = start.contains(&k);
        for u in g.uses.get(&k).into_iter().flatten() {
            let from = &g.nodes[&u.from];
            if start.contains(&u.from) {
                continue;
            }
            if from.test {
                *out.tests.entry(u.file.clone()).or_default() += usize::from(first);
                continue;
            }
            if first {
                out.direct.insert(Use { route: None, gives: None, changes: false, sets: false, ..u.clone() });
            }
            if u.sets || g.nodes[&k].kind == Kind::Route {
                // Only the line itself has to fit.
                continue;
            }
            match &u.route {
                Some(r) if g.nodes[r].name == "_" => {
                    // `_ => loggedIn(req, fn(user) => inside(req, user))` answers what
                    // `inside` does, unless it is `inside` that changed.
                    if routes_in(g, &k).next().is_none() {
                        behind(g, r, &mut out.routes);
                    }
                }
                Some(r) => drop(out.routes.insert(r.clone())),
                None => all_routes(g, &u.from, &mut out.routes),
            }
            // What uses a service depends on the code behind it.
            for next in u.gives.iter().chain(near(u)).chain([&u.from]) {
                if seen.insert(next.clone()) {
                    open.push(next.clone());
                }
            }
        }
    }
    out.routes.retain(|r| g.nodes[r].name != "_");
    let direct: BTreeSet<&Key> = out.direct.iter().map(|u| &u.from).collect();
    out.through = seen.into_iter().filter(|k| !start.contains(k) && !direct.contains(k)).collect();
    out
}

/// The tables that something reads and changes, however indirectly.
fn tables(g: &Graph, key: &Key) -> (BTreeSet<Key>, BTreeSet<Key>) {
    let (mut reads, mut changes) = (BTreeSet::new(), BTreeSet::new());
    let mut seen: BTreeSet<Key> = whole(g, key).into_iter().collect();
    let mut open: Vec<Key> = seen.iter().cloned().collect();
    let start_is_route = g.nodes[key].kind == Kind::Route;
    while let Some(k) = open.pop() {
        for (target, all) in &g.uses {
            let here = |u: &&Use| {
                let own = u.from == k && !(u.gives.is_some() && start_is_route);
                let route = u.route.as_ref() == Some(&k);
                own || route || u.gives.as_ref() == Some(&k) && !g.nodes[&u.from].test
            };
            let mut found = all.iter().filter(here).peekable();
            if found.peek().is_none() {
                continue;
            }
            if g.nodes.get(target).is_some_and(|n| n.kind == Kind::Table) {
                let (change, look): (Vec<&Use>, Vec<&Use>) = found.partition(|u| u.changes);
                if !change.is_empty() {
                    changes.insert(target.clone());
                }
                if !look.is_empty() {
                    reads.insert(target.clone());
                }
            } else if seen.insert(target.clone()) {
                open.push(target.clone());
            }
        }
    }
    (reads, changes)
}

/// What `name` can mean.
fn resolve(g: &Graph, name: &str, only: Option<&str>) -> Result<Vec<Key>, String> {
    let name = name.trim();
    let own = |n: &Node| n.kind != Kind::Loose && n.name != "_" && only.is_none_or(|f| n.file == f);
    let all = || g.nodes.iter().filter(|(_, n)| own(n));
    let keys =
        |test: &dyn Fn(&Node) -> bool| -> Vec<Key> { all().filter(|(_, n)| test(n)).map(|(k, _)| k.clone()).collect() };
    // `store.joon:12` is the last thing that starts at or before that line.
    if let Some((file, line)) = name.rsplit_once(':').and_then(|(f, l)| Some((f, l.parse::<u32>().ok()?))) {
        let file = file.trim_start_matches("./");
        let here = |n: &Node| n.file == file && n.line <= line && n.kind != Kind::Column;
        if let Some((k, _)) = all().filter(|(_, n)| here(n)).max_by_key(|(_, n)| n.line) {
            return Ok(vec![k.clone()]);
        }
    }
    let mut found = keys(&|n| n.name == name);
    if found.is_empty() {
        found = keys(&|n| format!("{}.{}", n.module, n.name) == name);
    }
    if found.is_empty() {
        found = keys(&|n| n.kind == Kind::Route && n.name.split(' ').nth(1) == Some(name));
    }
    if found.is_empty() {
        // `User.greet`, `greet` and `User:greet` are all the same method.
        let inside = |n: &Node| match n.name.split_once(':').or(n.name.split_once('.')) {
            Some((of, last)) => last == name || name.split_once(['.', ':']) == Some((of, last)),
            None => false,
        };
        found = keys(&|n| matches!(n.kind, Kind::Member | Kind::Column | Kind::Function) && inside(n));
    }
    if found.iter().any(|k| !g.nodes[k].library) {
        found.retain(|k| !g.nodes[k].library);
    }
    if !found.is_empty() {
        return Ok(found);
    }
    let names: BTreeSet<&String> = all().map(|(_, n)| &n.name).collect();
    let names: Vec<String> = names.into_iter().cloned().collect();
    let near = closest(name, &names).map(|n| format!("; did you mean `{n}`?"));
    let hint = near.unwrap_or("; `luajoon map` shows what there is".to_string());
    let place = only.map_or(count(g.files.len(), "file"), |f| format!("`{f}`"));
    Err(format!("nothing in {place} is called `{name}`{hint}"))
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

/// `app.joon: index, save; store.joon: find`
fn by_file<'g>(g: &'g Graph, keys: impl IntoIterator<Item = &'g Key>) -> String {
    let mut files: BTreeMap<&str, Vec<&Node>> = BTreeMap::new();
    for n in keys.into_iter().map(|k| &g.nodes[k]) {
        files.entry(&n.file).or_default().push(n);
    }
    let mut out = Vec::new();
    for (file, mut all) in files {
        all.sort_by_key(|n| n.line);
        let names: Vec<&str> = all.iter().map(|n| n.name.as_str()).collect();
        let more = if names.len() > 15 { format!(" and {} more", names.len() - 15) } else { String::new() };
        out.push(format!("{file}: {}{more}", names[..names.len().min(15)].join(", ")));
    }
    out.join("\n  ")
}

fn names(g: &Graph, keys: &BTreeSet<Key>) -> String {
    keys.iter().map(|k| g.nodes[k].name.as_str()).collect::<Vec<_>>().join(", ")
}

fn can_probe(g: &Graph, key: &Key) -> bool {
    let n = &g.nodes[key];
    let database = |n: &Node| g.nodes.get(&format!("{}#{}", n.file, n.name.split('.').next().unwrap_or("")));
    match n.kind {
        _ if n.library => false,
        Kind::Function => n.name != "main",
        Kind::Member => n.shown.starts_with("fn ") && database(n).is_some_and(|s| s.kind == Kind::Service),
        _ => false,
    }
}

fn show_ripple(g: &Graph, r: &Ripple, what: &str, word: &str, stop: &str) -> String {
    if *r == Ripple::default() {
        return format!("\n{what}, no other code has to change.\n");
    }
    // The compiler asks for these in tests too, but they are rarely what decides.
    let split = |all: &BTreeSet<Key>| -> (BTreeSet<Key>, usize) {
        let own: BTreeSet<Key> = all.iter().filter(|k| !g.nodes[*k].test).cloned().collect();
        let tests = all.len() - own.len();
        (own, tests)
    };
    let mut out = format!("\n{what}:\n");
    let lines = |all: &BTreeSet<(String, u32, String)>| -> String {
        all.iter().take(LINES).map(|(file, line, text)| format!("  {file}:{line}  {text}\n")).collect()
    };
    for (all, head) in
        [(&r.signatures, format!("add it to {word} of")), (&r.fibers, "add `Fiber` to `requires` of".to_string())]
    {
        let (own, tests) = split(all);
        let also = if tests > 0 { format!("{} in tests", count(tests, "function")) } else { String::new() };
        out += &match (own.is_empty(), tests) {
            (true, 0) => continue,
            (true, _) => format!(" {head} {also}\n"),
            (false, 0) => format!(" {head}\n  {}\n", by_file(g, &own)),
            (false, _) => format!(" {head}\n  {}\n  and {also}\n", by_file(g, &own)),
        };
    }
    if !r.nested.is_empty() {
        out += &format!(" and of these functions inside others\n{}", lines(&r.nested));
    }
    if !r.stops.is_empty() {
        let or = if out.lines().count() > 2 { "or " } else { "" };
        out += &format!(" {or}{stop}\n{}", lines(&r.stops));
    }
    out
}

/// What a new error and a new service would do, which is often the same.
fn show_ripples(g: &Graph, key: &Key) -> String {
    let error = g.ripple(key, Effect::Error, &read);
    let service = g.ripple(key, Effect::Service, &read);
    if error == service {
        let what = "If it can fail with a new error, or needs a new service";
        return show_ripple(g, &error, what, "`fails` or `requires`", "handle or provide it before it gets to");
    }
    show_ripple(g, &error, "If it can fail with a new error", "`fails`", "handle it before it gets to")
        + &show_ripple(g, &service, "If it needs a new service", "`requires`", "provide it before it gets to")
}

fn show_impact(g: &Graph, key: &Key) -> String {
    let n = &g.nodes[key];
    let r = reach(g, key);
    let mut out = format!("{}\n  {}:{}\n", n.shown, n.file, n.line);
    if n.library {
        out = format!("{}\n  from \"{}\"\n", n.shown, n.module);
    }
    let sql = matches!(n.kind, Kind::Table | Kind::Column);
    let head = match n.kind {
        Kind::Route => "Pages ask for it in",
        _ => "Used in",
    };
    // A place counts once, however many fields it mentions.
    let mut places: BTreeMap<(&str, u32, &str), &str> = BTreeMap::new();
    for u in &r.direct {
        places.insert((&u.file, u.line, &g.nodes[&u.from].name), &u.text);
    }
    out += &match places.len() {
        0 if r.tests.is_empty() && n.name == "main" => "\nThis is where the program starts.\n".to_string(),
        0 if r.tests.is_empty() && n.kind == Kind::Route => {
            "\nNo page asks for it. Addresses that come from a value aren't known here.\n".to_string()
        }
        0 if r.tests.is_empty() => "\nNothing uses it.\n".to_string(),
        0 => "\nOnly tests use it.\n".to_string(),
        k => format!("\n{head} {}:\n", count(k, "place")),
    };
    let changes: BTreeSet<(&str, u32)> = if sql {
        let all = g.uses.get(key).into_iter().flatten();
        all.filter(|u| u.changes).map(|u| (u.file.as_str(), u.line)).collect()
    } else {
        BTreeSet::new()
    };
    for ((file, line, from), text) in places.iter().take(LINES) {
        let how = match (sql, changes.contains(&(*file, *line))) {
            (true, true) => " changes it",
            (true, false) => " reads it",
            _ => "",
        };
        out += &format!("  {file}:{line}  {from}{how}  {text}\n");
    }
    if places.len() > LINES {
        out += &format!("  and {} more; `--json` has them all\n", places.len() - LINES);
    }
    let effect = |of: fn(&Node) -> &BTreeSet<Key>| {
        let all = g.nodes.iter().filter(|(_, n)| !n.test && of(n).contains(key));
        all.map(|(k, _)| k).collect::<Vec<_>>()
    };
    match n.kind {
        // The types say exactly who can fail with it, which is more useful than
        // everything that calls code that mentions it.
        Kind::Error => {
            let all = effect(|n| &n.fails);
            if !all.is_empty() {
                out += &format!("\nCan fail with it:\n  {}\n", by_file(g, all));
            }
        }
        Kind::Service | Kind::Database => {
            let all = effect(|n| &n.requires);
            if !all.is_empty() {
                out += &format!("\nNeed it:\n  {}\n", by_file(g, all));
            }
        }
        _ if !r.through.is_empty() => {
            out += &format!("\nThrough them it reaches:\n  {}\n", by_file(g, &r.through));
        }
        _ => {}
    }
    // Whoever needs a service or can fail is listed above.
    if !r.routes.is_empty() && !matches!(n.kind, Kind::Error | Kind::Service | Kind::Database) {
        out += &format!("\nRoutes: {}\n", names(g, &r.routes));
        let askers = |r: &Key| g.uses.get(r).into_iter().flatten().map(|u| u.from.clone()).collect::<Vec<_>>();
        let asked: BTreeSet<Key> = r.routes.iter().flat_map(askers).filter(|k| !g.nodes[k].test).collect();
        if !asked.is_empty() {
            out += &format!("Pages that ask for them:\n  {}\n", by_file(g, &asked));
        }
    }
    if !sql && !n.library && n.kind != Kind::Database {
        let (reads, changes) = tables(g, key);
        let part = |word: &str, all: &BTreeSet<Key>| (!all.is_empty()).then(|| format!("{word} {}", names(g, all)));
        let parts: Vec<String> = [part("reads", &reads), part("changes", &changes)].into_iter().flatten().collect();
        if !parts.is_empty() {
            out += &format!("\nTables behind it: {}\n", parts.join("; "));
        }
    }
    if can_probe(g, key) {
        out += &show_ripples(g, key);
    }
    if !r.tests.is_empty() {
        let direct: usize = r.tests.values().sum();
        let also = if direct > 0 { format!("  ({} in them)", count(direct, "use")) } else { String::new() };
        let files: Vec<&str> = r.tests.keys().map(String::as_str).collect();
        out += &format!("\nTests that reach it: luajoon test {}{also}\n", files.join(" "));
    }
    out
}

fn list(all: impl IntoIterator<Item = impl Into<Json>>) -> Json {
    Json::Arr(all.into_iter().map(Into::into).collect())
}

fn node_json(n: &Node) -> Json {
    object! {
        "kind" => n.kind.name(), "name" => n.name.as_str(), "module" => n.module.as_str(),
        "file" => n.file.as_str(), "line" => n.line, "declaration" => n.shown.as_str(),
        "exported" => n.exported, "test" => n.test,
    }
}

fn nodes_json<'g>(g: &'g Graph, keys: impl IntoIterator<Item = &'g Key>) -> Json {
    let brief = |n: &Node| object! { "name" => n.name.as_str(), "file" => n.file.as_str(), "line" => n.line };
    list(keys.into_iter().map(|k| brief(&g.nodes[k])))
}

fn uses_json(g: &Graph, keys: &[Key]) -> Json {
    let mut out: Vec<Json> = Vec::new();
    for u in keys.iter().filter_map(|k| g.uses.get(k)).flatten() {
        let from = &g.nodes[&u.from];
        let one = object! {
            "file" => u.file.as_str(), "line" => u.line, "in" => from.name.as_str(),
            "text" => u.text.as_str(), "test" => from.test, "changes" => u.changes,
        };
        if !out.contains(&one) {
            out.push(one);
        }
    }
    out.into()
}

fn ripple_json(g: &Graph, r: &Ripple) -> Json {
    let line = |(file, at, text): &(String, u32, String)| {
        object! { "file" => file.as_str(), "line" => *at, "text" => text.as_str() }
    };
    object! {
        "signatures" => nodes_json(g, &r.signatures),
        "nested" => list(r.nested.iter().map(line)),
        "fibers" => nodes_json(g, &r.fibers),
        "stops" => list(r.stops.iter().map(line)),
    }
}

fn impact_json(g: &Graph, key: &Key) -> Json {
    let r = reach(g, key);
    let (reads, changes) = tables(g, key);
    let mut out = node_json(&g.nodes[key]);
    let more = object! {
        "uses" => uses_json(g, &whole(g, key)),
        "through" => nodes_json(g, &r.through),
        "routes" => nodes_json(g, &r.routes),
        "reads" => nodes_json(g, &reads),
        "changes" => nodes_json(g, &changes),
        "tests" => list(r.tests.keys().map(String::as_str)),
    };
    if let (Json::Obj(all), Json::Obj(more)) = (&mut out, more) {
        all.extend(more);
        if can_probe(g, key) {
            all.push(("newError".into(), ripple_json(g, &g.ripple(key, Effect::Error, &read))));
            all.push(("newService".into(), ripple_json(g, &g.ripple(key, Effect::Service, &read))));
        }
    }
    out
}

/// A warning if the program has errors, since parts can be missing then.
fn doubt(g: &Graph) -> String {
    match g.errors {
        0 => String::new(),
        n => format!(
            "\nNote: {} in this code, so something may be missing here. See `luajoon check`.\n",
            count(n, "error")
        ),
    }
}

/// `luajoon impact <name>`
pub fn impact(name: &str, path: &Path, json: bool) -> Result<String, String> {
    with_stack(|| {
        let (g, only) = look(path)?;
        let found = resolve(&g, name, only.as_deref()).map_err(|e| e + doubt(&g).trim_end())?;
        if json {
            let all = list(found.iter().map(|k| impact_json(&g, k)));
            return Ok(format!("{}\n", object! { "errors" => g.errors as u32, "found" => all }));
        }
        if found.len() > 4 {
            let lines = found.iter().map(|k| &g.nodes[k]).map(|n| format!("  {}:{}  {}\n", n.file, n.line, n.shown));
            let head = format!("{} are called `{name}`. Ask for one, such as", count(found.len(), "thing"));
            let first = &g.nodes[&found[0]];
            return Ok(format!(
                "{head} `luajoon impact {}:{}`:\n{}",
                first.file,
                first.line,
                lines.collect::<String>()
            ));
        }
        let all: Vec<String> = found.iter().map(|k| show_impact(&g, k)).collect();
        Ok(all.join("\n----\n\n") + &doubt(&g))
    })
}

// The map --------------------------------------------------------------------------------

/// `only` is a file to show with everything in it.
fn show_map(g: &Graph, full: bool, only: Option<&str>) -> String {
    let mut out = String::new();
    let mut tests = Vec::new();
    for (path, f) in g.files.iter().filter(|(p, _)| only.is_none_or(|o| *p == o)) {
        if f.test && only.is_none() {
            tests.push(path.as_str());
            continue;
        }
        let about = if f.about.is_empty() { String::new() } else { format!("  {}", f.about) };
        out += &format!("{path}{about}\n");
        let own = |m: &&String| g.files.values().any(|f| f.module == **m);
        let uses: Vec<&str> = f.imports.iter().filter(own).map(String::as_str).collect();
        if !uses.is_empty() {
            out += &format!("  uses {}\n", uses.join(", "));
        }
        if f.generated {
            continue;
        }
        let mut nodes: Vec<(&Key, &Node)> = g.nodes.iter().filter(|(_, n)| n.file == *path).collect();
        nodes.sort_by_key(|(_, n)| n.line);
        let (mut hidden, mut offered) = (Vec::new(), Vec::new());
        for (_, n) in nodes {
            match n.kind {
                // The enum shows its cases.
                Kind::Member | Kind::Loose | Kind::Column | Kind::Table | Kind::Case => {}
                Kind::Route if n.name == "_" => {}
                Kind::Route => out += &format!("  {}\n", n.shown),
                _ if !n.exported && only.is_none() => hidden.push(n.name.as_str()),
                _ if !full => offered.push(n.name.as_str()),
                _ => {
                    out += &format!("  {}\n", n.shown);
                    if n.kind == Kind::Database {
                        out += &show_tables(g, n);
                    }
                }
            }
        }
        for (word, names) in [("offers", offered), ("inside", hidden)] {
            if !names.is_empty() {
                out += &format!("  {word}: {}\n", names.join(", "));
            }
        }
        out += "\n";
    }
    if !tests.is_empty() {
        out += &format!("Tests: {}\n", tests.join(", "));
    }
    out
}

/// The tables of a database, and who reads and changes them.
fn show_tables(g: &Graph, database: &Node) -> String {
    let path = database.shown.split('"').nth(1).unwrap_or("");
    let file = Path::new(&database.file).with_file_name(path).display().to_string().replace('\\', "/");
    let mut out = String::new();
    // With migrations, each table is in one of the files there.
    let own = |f: &str| f == file || f.rsplit_once('/').is_some_and(|(dir, _)| dir == file);
    for (key, n) in g.nodes.iter().filter(|(_, n)| n.kind == Kind::Table && own(&n.file)) {
        out += &format!("    {}\n", n.shown);
        let who = |changes: bool| -> BTreeSet<Key> {
            let all = g.uses.get(key).into_iter().flatten().filter(|u| u.changes == changes);
            all.map(|u| u.from.clone()).filter(|k| !g.nodes[k].test).collect()
        };
        for (word, all) in [("read", who(false)), ("changed", who(true))] {
            if !all.is_empty() {
                out += &format!("      {word} by {}\n", names(g, &all));
            }
        }
    }
    out
}

/// `luajoon map`
pub fn map(path: &Path, json: bool) -> Result<String, String> {
    with_stack(|| {
        let (g, only) = look(path)?;
        let only = only.as_deref();
        if json {
            let node = |(k, n): (&Key, &Node)| {
                let mut out = node_json(n);
                if let Json::Obj(all) = &mut out {
                    all.push(("uses".into(), uses_json(&g, std::slice::from_ref(k))));
                }
                out
            };
            let all = g
                .nodes
                .iter()
                .filter(|(_, n)| n.kind != Kind::Loose && n.name != "_" && only.is_none_or(|f| n.file == f));
            return Ok(format!("{}\n", object! { "errors" => g.errors as u32, "nodes" => list(all.map(node)) }));
        }
        let mut out = show_map(&g, true, only);
        if only.is_none() && out.lines().count() > PAGE {
            out = show_map(&g, false, None);
            out += "\nThis is a large program, so only names are shown. `luajoon map <file.joon>` shows signatures.\n";
        }
        out += "\n`luajoon impact <name>` shows what a change to something would reach.\n";
        Ok(out + &doubt(&g))
    })
}
