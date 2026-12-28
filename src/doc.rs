//! `luajoon doc`: what the modules that come with LuaJoon offer. It shows the
//! declarations in `lib/` as they are written, with their comments.
//!
//! A word such as `unstable` says whether later versions keep something as it is. The one
//! before a module counts for all of it, except for what has its own.

use crate::parser::STABILITY;
use crate::project::{
    BENCH_LIB, CHANNELS_LIB, CLIENTS_LIB, DATASTAR_LIB, FILES_LIB, HTML_LIB, JOBS_LIB, JSON_LIB, LISTS_LIB, LUA_LIB,
    MAIL_LIB, OBSERVE_LIB, POSTGRES_JOBS_LIB, PROCESS_LIB, PUBSUB_LIB, SAMPLES_LIB, SCHEDULE_LIB, STD_LIB, TESTING_LIB,
    TEST_CLOCK_LIB, TIME_LIB,
};

/// How to write programs, for someone who has never seen LuaJoon.
pub const GUIDE: &str = include_str!("../docs/GUIDE.md");

struct Module {
    name: &'static str,
    stability: Option<&'static str>,
    /// The lines above the module.
    about: Vec<&'static str>,
    /// Its members with their comments.
    members: Vec<Member>,
}

struct Member {
    name: &'static str,
    /// Its own, if it has one.
    stability: Option<&'static str>,
    /// Its comments and its declaration, without the word for its stability.
    lines: Vec<&'static str>,
}

/// `unstable` and `fn live()` of `unstable fn live()`.
fn split(line: &'static str) -> (Option<&'static str>, &'static str) {
    match line.split_once(' ') {
        Some((word, rest)) if STABILITY.contains(&word) => (Some(word), rest),
        _ => (None, line),
    }
}

impl Module {
    fn stability(&self) -> &'static str {
        self.stability.expect("tested below")
    }
}

impl Member {
    /// Its declaration with its comments, and with a word for its stability if there is one.
    fn show(&self, stability: Option<&str>) -> String {
        let declared = self.lines.iter().position(|l| !comment(l));
        let line = |(i, l): (usize, &&str)| match stability {
            Some(word) if Some(i) == declared => format!("{word} {l}"),
            _ => l.to_string(),
        };
        self.lines.iter().enumerate().map(line).collect::<Vec<_>>().join("\n")
    }

    /// For when it is found without its module.
    fn alone(&self, module: &Module) -> String {
        self.show(Some(self.stability.unwrap_or(module.stability())))
    }
}

fn comment(line: &str) -> bool {
    line.trim_start().starts_with("--")
}

fn modules() -> Vec<Module> {
    let mut out: Vec<Module> = Vec::new();
    for file in [
        LUA_LIB,
        LISTS_LIB,
        STD_LIB,
        TIME_LIB,
        JSON_LIB,
        OBSERVE_LIB,
        BENCH_LIB,
        SAMPLES_LIB,
        CLIENTS_LIB,
        SCHEDULE_LIB,
        TESTING_LIB,
        TEST_CLOCK_LIB,
        JOBS_LIB,
        POSTGRES_JOBS_LIB,
        PUBSUB_LIB,
        MAIL_LIB,
        FILES_LIB,
        PROCESS_LIB,
        CHANNELS_LIB,
        HTML_LIB,
        DATASTAR_LIB,
    ] {
        // Comments that wait for what they are about.
        let mut above: Vec<&'static str> = Vec::new();
        let mut inside = false;
        for line in file.lines() {
            let (stability, bare) = split(line);
            if let Some(rest) = bare.strip_prefix("extern module \"") {
                let name = rest.split('"').next().unwrap_or(rest);
                out.push(Module { name, stability, about: std::mem::take(&mut above), members: Vec::new() });
                inside = true;
            } else if line == "end" {
                inside = false;
                above.clear();
            } else if line.is_empty() {
                above.clear();
            } else if let (true, Some(m)) = (inside, out.last_mut()) {
                let text = line.strip_prefix("  ").unwrap_or(line);
                let first = text.starts_with(|c: char| c.is_alphabetic()) && text != "end";
                if comment(text) && !text.starts_with(' ') {
                    above.push(text);
                } else if first {
                    let (stability, text) = split(text);
                    let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
                    let mut word = words.next().unwrap_or("");
                    if text.starts_with("opaque record ") || text.starts_with("pure ") {
                        word = words.next().unwrap_or("");
                    }
                    let named = matches!(
                        word,
                        "fn" | "record" | "enum" | "interface" | "error" | "service" | "type" | "newtype"
                    ) && !text[word.len()..].starts_with(':');
                    let name = if named { words.next().unwrap_or("") } else { word };
                    let mut lines = std::mem::take(&mut above);
                    lines.push(text);
                    m.members.push(Member { name, stability, lines });
                } else if let Some(member) = m.members.last_mut() {
                    member.lines.append(&mut above);
                    member.lines.push(text);
                }
            } else if comment(line) {
                above.push(line);
            }
        }
    }
    out
}

/// The import that gives something, or nothing for what is always there.
fn heading(module: &str) -> String {
    match module {
        "_G" => "always available:".to_string(),
        "luajoon.list" => "always available, as `list:name(...)`:".to_string(),
        "luajoon.iterator" => "always available, as `iterator:name(...)`:".to_string(),
        m if m.starts_with("luajoon.") => format!("import {{ ... }} from \"{m}\""),
        m => format!("always available, as `{m}.name`:"),
    }
}

/// Every module by name.
pub fn list() -> String {
    let mut out = String::new();
    for m in modules() {
        let named = |member: &Member| match member.stability {
            Some(own) => format!("{} ({own})", member.name),
            None => member.name.to_string(),
        };
        let names: Vec<String> = m.members.iter().map(named).collect();
        let name = if m.name == "_G" { "(always there)" } else { m.name };
        out += &format!("{name}, {}: {}\n", m.stability(), names.join(", "));
    }
    out + "\n`luajoon doc luajoon.std` shows a module, and `luajoon doc timeout` one name.\n\
        Later versions keep what is stable as it is. What is unstable may change in any of them,\n\
        and what is deprecated will go.\n"
}

/// A module, or everything called `name`, or `None` if there is neither.
pub fn find(name: &str) -> Option<String> {
    let all = modules();
    if let Some(m) = all.iter().find(|m| m.name == name) {
        let about: String = m.about.iter().map(|l| format!("{l}\n")).collect();
        let members: Vec<String> = m.members.iter().map(|m| m.show(m.stability)).collect();
        let except = if m.members.iter().any(|m| m.stability.is_some()) { ", except what says otherwise" } else { "" };
        let stability = format!("Everything here is {}{except}.", m.stability());
        return Some(format!("{about}{}\n{stability}\n\n{}\n", heading(m.name), members.join("\n")));
    }
    // `string.find` names both.
    let (module, member) = match name.rsplit_once('.') {
        Some((m, n)) => (Some(m), n),
        None => (None, name),
    };
    let mut out = Vec::new();
    for m in all.iter().filter(|m| module.is_none_or(|n| n == m.name)) {
        for found in m.members.iter().filter(|f| f.name == member) {
            out.push(format!("{}\n\n{}\n", heading(m.name).replace("...", member), found.alone(m)));
        }
    }
    (!out.is_empty()).then(|| out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_modules_and_names() {
        let std = find("luajoon.std").expect("a module");
        assert!(std.contains("fn timeout<T") && std.contains("service Scope opaque: never end"), "{std}");
        let one = find("retry").expect("a function");
        assert!(one.starts_with("import { retry } from \"luajoon.std\"\n\n-- Runs `body` again"), "{one}");
        assert!(one.trim_end().ends_with("fails e needs r & Fiber"), "{one}");
        let request = find("Request").expect("a record");
        assert!(request.contains("rawPath: string?") && request.trim_end().ends_with('}'), "{request}");
        assert!(find("string.find").is_some_and(|t| t.contains("plain: boolean?")));
        assert!(find("nothing").is_none());
        // Every line of the declarations belongs to something.
        for m in modules() {
            assert!(m.stability.is_some(), "{} needs a word such as `unstable` before `extern module`", m.name);
            assert!(!m.members.is_empty() && m.members.iter().all(|m| !m.name.is_empty()), "{}", m.name);
        }
    }

    #[test]
    fn says_how_stable_everything_is() {
        // Nothing is stable yet.
        assert!(find("luajoon.std").is_some_and(|t| t.contains("\nEverything here is unstable.\n")));
        assert!(find("retry").is_some_and(|t| t.contains("\nunstable fn retry<")));
        assert!(find("string.find").is_some_and(|t| t.contains("\nunstable pure fn find(")));
        assert!(list().contains("luajoon.std, unstable: args,"));
        // A name can have a word of its own.
        assert_eq!(split("stable opaque record A {"), (Some("stable"), "opaque record A {"));
        assert_eq!(split("stable: boolean"), (None, "stable: boolean"));
        let own = Member { name: "a", stability: Some("stable"), lines: vec!["a: number"] };
        let other = Member { name: "b", stability: None, lines: vec!["-- About b.", "b: number"] };
        let module = Module { name: "m", stability: Some("unstable"), about: Vec::new(), members: Vec::new() };
        assert_eq!(own.alone(&module), "stable a: number");
        assert_eq!(other.alone(&module), "-- About b.\nunstable b: number");
    }

    /// What is stable stays as `tests/stable.txt` has it. Without that file, nothing is yet. After adding something, or
    /// calling something stable, run this with `UPDATE_STABLE=1`. That refuses to change or
    /// remove a declaration, which could break programs: deprecate the old one instead.
    #[test]
    fn keeps_what_is_stable() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/stable.txt");
        let mut now = Vec::new();
        for m in modules() {
            for one in &m.members {
                if one.stability.unwrap_or(m.stability()) != "unstable" {
                    let code: Vec<&str> = one.lines.iter().copied().filter(|l| !comment(l)).collect();
                    now.push(format!("{}.{}", m.name, code.join("\n")));
                }
            }
        }
        let old = std::fs::read_to_string(path).unwrap_or_default().replace("\r\n", "\n");
        let old: Vec<&str> = old.split("\n\n").map(str::trim_end).filter(|d| !d.is_empty()).collect();
        for d in &old {
            assert!(
                now.iter().any(|n| n == d),
                "this is stable, so it can't change or go. If programs that use it still compile, \
                 change tests/stable.txt by hand:\n{d}"
            );
        }
        if std::env::var_os("UPDATE_STABLE").is_some() {
            std::fs::write(path, now.join("\n\n") + "\n").expect("write the file");
        } else {
            let new: Vec<&String> = now.iter().filter(|n| !old.contains(&n.as_str())).collect();
            assert!(new.is_empty(), "new and stable; run this test with UPDATE_STABLE=1: {new:?}");
        }
    }
}
