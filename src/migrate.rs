//! `luajoon migrate` and `luajoon database`, which work like the commands of sqlx. This
//! reads the command and the files; `migrate.lua` does the rest, on the server's Lua, with the
//! same code that a program uses.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::SystemTime;

use crate::diag::Source;
use crate::emit::lua_string;
use crate::project::sql_problem;
use crate::sql::migrations::{checksum, load, next_version, Migration, Way};
use crate::sql::{read_migrations, Dialect};

/// Where the files are, unless `--source` says something else.
const SOURCE: &str = "migrations";

pub const USAGE: &str = "\
Usage:
  luajoon migrate add <description>   Make a file for a new migration
  luajoon migrate info                Show which have run, and which haven't
  luajoon migrate run                 Run those that haven't
  luajoon migrate revert              Undo the latest one, with its `.down.sql`
  luajoon migrate override skip       Note them as if they had run, without running them
  luajoon database create             Create the database
  luajoon database setup              Create it, and run the migrations
  luajoon database drop               Delete it, after asking
  luajoon database reset              Delete it, and set it up again

These work like sqlx's, and with the databases of programs that use sqlx.

  --database-url <address>  Which database: `postgres://user:password@localhost/name`, or
                            the path of an SQLite file. Otherwise DATABASE_URL says it, in
                            the environment or in a file `.env`. (-D)
  --source <directory>      Where the files are, unless in `migrations`
  --dry-run                 Only show what `run`, `revert` or `skip` would do
  --target-version <n>      Run up to this one, or undo those after it; 0 undoes all
  --ignore-missing          Allow migrations in the database that have no file here
  --reversible, --simple    For `add`: with or without a `.down.sql`, instead of like the last (-r)
  --sequential, --timestamp For `add`: number the file 0001, 0002, or by the time (-s, -t)
  -y, --force               For `drop` and `reset`: don't ask, and close others' connections (-f)
";

#[derive(Default)]
struct Command<'a> {
    /// The words that aren't options.
    words: Vec<&'a str>,
    url: Option<&'a str>,
    source: Option<&'a str>,
    target: Option<i64>,
    /// The options without a value.
    flags: Vec<&'a str>,
}

/// Options that take no value, by their names here.
const FLAGS: &[(&str, &str)] = &[
    ("--dry-run", "dry"),
    ("--ignore-missing", "ignoreMissing"),
    ("--reversible", "reversible"),
    ("-r", "reversible"),
    ("--simple", "simple"),
    ("--sequential", "sequential"),
    ("-s", "sequential"),
    ("--timestamp", "timestamp"),
    ("-t", "timestamp"),
    ("-y", "yes"),
    ("--force", "force"),
    ("-f", "force"),
];

/// Those that each command takes, besides `--source`.
const TAKES: &[(&[&str], &str, &[&str])] = &[
    (&["migrate", "add"], "add", &["reversible", "simple", "sequential", "timestamp"]),
    (&["migrate", "info"], "info", &["url"]),
    (&["migrate", "run"], "run", &["url", "dry", "ignoreMissing", "target"]),
    (&["migrate", "revert"], "revert", &["url", "dry", "ignoreMissing", "target"]),
    (&["migrate", "override", "skip"], "skip", &["url", "dry", "ignoreMissing", "target"]),
    (&["database", "create"], "create", &["url"]),
    (&["database", "setup"], "setup", &["url", "ignoreMissing"]),
    (&["database", "drop"], "drop", &["url", "yes", "force"]),
    (&["database", "reset"], "reset", &["url", "yes", "force", "ignoreMissing"]),
];

fn read_command<'a>(args: &[&'a str]) -> Result<Command<'a>, String> {
    let mut out = Command::default();
    let mut rest = args.iter().copied();
    while let Some(arg) = rest.next() {
        let (name, given) = match arg.split_once('=') {
            Some((name, value)) if name.starts_with("--") => (name, Some(value)),
            _ => (arg, None),
        };
        if let Some((_, flag)) = FLAGS.iter().find(|(n, _)| *n == name) {
            out.flags.push(flag);
            continue;
        }
        if !name.starts_with('-') {
            out.words.push(arg);
            continue;
        }
        let what = match name {
            "--database-url" | "-D" => "url",
            "--target-version" => "target",
            "--source" => "source",
            _ => return Err(format!("there is no option `{name}`")),
        };
        let value = given.or_else(|| rest.next()).ok_or(format!("`{name}` needs a value"))?;
        match what {
            "url" => out.url = Some(value),
            "source" => out.source = Some(value),
            _ => {
                let n = value.parse::<i64>().ok().filter(|n| *n >= 0);
                out.target = Some(n.ok_or(format!("`{name}` needs the number of a migration"))?);
            }
        }
        if what != "source" {
            out.flags.push(what);
        }
    }
    Ok(out)
}

/// What a line of a `.env` file gives to `DATABASE_URL`.
fn from_env_file(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let line = line.trim();
        let (name, value) = line.strip_prefix("export ").unwrap_or(line).split_once('=')?;
        let value = value.trim();
        let inner = ['"', '\''].iter().find_map(|q| value.strip_prefix(*q)?.split(*q).next());
        let plain = || value.split(" #").next().unwrap_or(value).trim_end();
        (name.trim() == "DATABASE_URL").then(|| inner.unwrap_or_else(plain).to_string())
    })
}

/// The address from the environment, or from the nearest `.env`.
fn from_surroundings() -> Option<String> {
    if let Some(url) = std::env::var("DATABASE_URL").ok().filter(|u| !u.is_empty()) {
        return Some(url);
    }
    let here = std::env::current_dir().ok()?;
    let file = here.ancestors().map(|d| d.join(".env")).find(|f| f.is_file())?;
    from_env_file(&std::fs::read_to_string(file).ok()?)
}

/// A database, as `migrate.lua` needs it.
#[derive(Debug, PartialEq)]
struct Place {
    dialect: Dialect,
    /// An address for Postgres, and a path for SQLite.
    url: String,
    /// For messages, without the password.
    title: String,
    /// For Postgres, the database's name.
    name: String,
    /// Addresses of other databases on the same server, to create this one from.
    servers: Vec<String>,
}

fn unescape(text: &str) -> String {
    let (b, mut out, mut i) = (text.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
        match hex.and_then(|h| u8::from_str_radix(h, 16).ok()).filter(|_| b[i] == b'%') {
            Some(byte) => {
                out.push(byte);
                i += 3;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).to_string()
}

fn place(url: &str) -> Result<Place, String> {
    let Some((scheme, rest)) = url.split_once("://").filter(|(s, _)| matches!(*s, "postgres" | "postgresql")) else {
        let path = url.strip_prefix("sqlite://").or(url.strip_prefix("sqlite:")).unwrap_or(url);
        if path.contains("://") {
            return Err("a database is `postgres://user:password@localhost/name`, or the path of an SQLite file".into());
        }
        // sqlx takes options such as `?mode=rwc` there.
        let path = path.split('?').next().unwrap_or(path).to_string();
        if path.is_empty() {
            return Err("the path of the SQLite file is empty".into());
        }
        let title = format!("`{path}`");
        return Ok(Place { dialect: Dialect::Sqlite, url: path, title, name: String::new(), servers: Vec::new() });
    };
    let (address, query) = rest.split_once('?').map_or((rest, String::new()), |(a, q)| (a, format!("?{q}")));
    let (server, name) = address.split_once('/').unwrap_or((address, ""));
    if name.is_empty() {
        return Err("the address of the database has no name at the end, as in `postgres://localhost/name`".into());
    }
    let host = server.rsplit('@').next().unwrap_or(server);
    let name = unescape(name);
    Ok(Place {
        dialect: Dialect::Postgres,
        url: url.to_string(),
        title: if host.is_empty() { format!("`{name}`") } else { format!("`{name}` on {host}") },
        name,
        servers: ["postgres", "template1"].iter().map(|n| format!("{scheme}://{server}/{n}{query}")).collect(),
    })
}

/// What `migrate.lua` gets, as a Lua module.
fn plan(command: &str, c: &Command, place: &Place, source: &Path, all: &[Migration]) -> String {
    let (schema, problem) = read_migrations(all, place.dialect);
    let postgres = place.dialect == Dialect::Postgres;
    let mut out = format!("return {{ command = {}, postgres = {postgres}", lua_string(command));
    let mut text = |name: &str, value: &str| out += &format!(", {name} = {}", lua_string(value));
    text("url", &place.url);
    text("title", &place.title);
    text("name", &place.name);
    text("source", &format!("`{}`", source.display()));
    if let [server, other] = place.servers.as_slice() {
        text("server", server);
        text("otherServer", other);
    }
    if let Some((file, p)) = problem {
        let m = &all[file];
        let source = Source { path: m.path.clone(), text: m.sql.clone() };
        text("problem", &source.render_as("error", &sql_problem(&m.sql, p)));
        out += &format!(", problemAt = {}", m.version);
    }
    for flag in &c.flags {
        if !matches!(*flag, "url" | "target") {
            out += &format!(", {flag} = true");
        }
    }
    if let Some(target) = c.target {
        out += &format!(", target = {target}");
    }
    out += &format!(", memory = {}, steps = {{\n", place.url == ":memory:");
    let list = |all: &[String]| all.iter().map(|s| lua_string(s)).collect::<Vec<_>>().join(", ");
    let content = |m: &Migration| format!("sql = {}, alone = {}", lua_string(&m.sql), m.alone());
    for m in all.iter().filter(|m| m.way != Way::Down) {
        let step = schema.steps.iter().find(|s| s.version == m.version);
        let (statements, risks) = step.map_or((&[][..], &[][..]), |s| (&s.statements, &s.risks));
        out += &format!("  {{ version = {}, description = {}, ", m.version, lua_string(&m.description));
        out += &format!("checksum = \"{}\", {}, ", checksum(&m.sql), content(m));
        out += &format!("statements = {{ {} }}, risks = {{ {} }}", list(statements), list(risks));
        if let Some(down) = all.iter().find(|d| d.version == m.version && d.way == Way::Down) {
            out += &format!(", down = {{ {} }}", content(down));
        }
        out += " },\n";
    }
    out + "} }\n"
}

/// Make the files for a new migration, and give their paths.
fn add(c: &Command, words: &[&str], source: &Path) -> Result<Vec<PathBuf>, String> {
    let description = words.join("_").split_whitespace().collect::<Vec<_>>().join("_");
    if description.is_empty() {
        return Err("say what it does, as in `luajoon migrate add create users`".into());
    }
    if description.contains(['/', '\\']) {
        return Err("the description becomes the name of a file, so it can't have a `/`".into());
    }
    let has = |flag| c.flags.contains(&flag);
    if has("simple") && has("reversible") || has("sequential") && has("timestamp") {
        return Err("these options contradict each other".into());
    }
    let failed = |path: &Path, e: std::io::Error| format!("can't write `{}`: {e}", path.display());
    std::fs::create_dir_all(source).map_err(|e| failed(source, e))?;
    let all = load(source, &crate::run::read).map_err(|(path, msg)| format!("`{path}`: {msg}"))?;
    let counted = has("sequential").then_some(true).or(has("timestamp").then_some(false));
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs();
    let version = next_version(&all, counted, now);
    let pair = has("reversible") || !has("simple") && all.last().is_some_and(|m| m.way != Way::Only);
    let files: &[(Way, &str)] = if pair {
        &[(Way::Up, "-- Add up migration script here\n"), (Way::Down, "-- Add down migration script here\n")]
    } else {
        &[(Way::Only, "-- Add migration script here\n")]
    };
    let mut made = Vec::new();
    for (way, text) in files {
        let path = source.join(format!("{version}_{description}{}", way.suffix()));
        let file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path);
        file.and_then(|mut f| std::io::Write::write_all(&mut f, text.as_bytes())).map_err(|e| failed(&path, e))?;
        made.push(path);
    }
    Ok(made)
}

#[cfg(feature = "serve")]
fn perform(plan: String) -> Result<u8, String> {
    crate::serve::run_lua("migrate.lua", include_str!("migrate.lua"), ("luajoon.plan", plan))
}

#[cfg(not(feature = "serve"))]
fn perform(_: String) -> Result<u8, String> {
    Err("this `luajoon` was built without its server, which this needs".into())
}

fn command(args: &[&str]) -> Result<u8, String> {
    let c = read_command(args)?;
    // `db` and `mig` are sqlx's short names.
    let mut words = c.words.clone();
    match words.first_mut() {
        Some(w) if *w == "db" => *w = "database",
        _ => {}
    }
    let Some((names, command, takes)) = TAKES.iter().find(|(names, ..)| words.starts_with(names)) else {
        eprint!("{USAGE}");
        return Ok(2);
    };
    let rest = &words[names.len()..];
    if let Some(flag) = c.flags.iter().find(|f| !takes.contains(f)) {
        let option = FLAGS.iter().find(|(_, f)| f == flag).map_or(*flag, |(n, _)| *n);
        let option = match option {
            "url" => "--database-url",
            "target" => "--target-version",
            other => other,
        };
        return Err(format!("`luajoon {}` has no option `{option}`", names.join(" ")));
    }
    let source = Path::new(c.source.unwrap_or(SOURCE));
    if *command == "add" {
        for path in add(&c, rest, source)? {
            println!("Creating {}", path.display());
        }
        return Ok(0);
    }
    if let Some(word) = rest.first() {
        return Err(format!("`luajoon {}` can't use `{word}`", names.join(" ")));
    }
    let url = c.url.map(str::to_string).or_else(from_surroundings).ok_or(
        "which database? Name it with `--database-url <address>`, or as DATABASE_URL in the environment or in `.env`",
    )?;
    let place = place(&url)?;
    let all = if matches!(*command, "create" | "drop") {
        Vec::new()
    } else {
        let all = load(source, &crate::run::read);
        all.map_err(|(path, msg)| format!("`{path}`: {msg}; `luajoon migrate add` makes a migration"))?
    };
    perform(plan(command, &c, &place, source, &all))
}

/// Run `luajoon migrate ...` or `luajoon database ...`.
pub fn migrate(args: &[&str]) -> ExitCode {
    match command(args) {
        Ok(status) => ExitCode::from(status),
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_env_files() {
        let read = |text: &str| from_env_file(text).unwrap_or_default();
        assert_eq!(read("# x\nPORT=1\nDATABASE_URL=postgres://a/b?c=d # e\n"), "postgres://a/b?c=d");
        assert_eq!(read("export DATABASE_URL = \"my app.db\" # e"), "my app.db");
        assert_eq!(read("DATABASE_URL='a#b'"), "a#b");
        assert_eq!(read("OTHER=1"), "");
    }

    #[test]
    fn reads_places() {
        let title = |url: &str| place(url).map(|p| (p.title, p.url));
        for url in ["sqlite:data/a.db", "sqlite://data/a.db?mode=rwc", "data/a.db"] {
            assert_eq!(title(url), Ok(("`data/a.db`".into(), "data/a.db".into())));
        }
        let p = place("postgres://me:p%2Fw@db:6432/my%20shop?sslmode=require").expect("a good address");
        assert_eq!((p.name.as_str(), p.title.as_str()), ("my shop", "`my shop` on db:6432"));
        assert_eq!(p.servers[0], "postgres://me:p%2Fw@db:6432/postgres?sslmode=require");
        assert!(place("mysql://a/b").is_err());
        assert!(place("postgres://a").is_err());
    }
}
