//! `luajoon doc`: what the modules that come with LuaJoon offer. It shows the
//! declarations in `lib/` as they are written, with their comments.

use crate::project::{BENCH_LIB, CLIENTS_LIB, DATASTAR_LIB, HTML_LIB, LUA_LIB, STD_LIB};

/// How to write programs, for someone who has never seen LuaJoon.
pub const GUIDE: &str = include_str!("../docs/GUIDE.md");

struct Module {
    name: &'static str,
    /// The lines above the module.
    about: Vec<&'static str>,
    /// Its members with their comments.
    members: Vec<Member>,
}

struct Member {
    name: &'static str,
    lines: Vec<&'static str>,
}

fn comment(line: &str) -> bool {
    line.trim_start().starts_with("--")
}

fn modules() -> Vec<Module> {
    let mut out: Vec<Module> = Vec::new();
    for file in [LUA_LIB, STD_LIB, BENCH_LIB, CLIENTS_LIB, HTML_LIB, DATASTAR_LIB] {
        // Comments that wait for what they are about.
        let mut above: Vec<&'static str> = Vec::new();
        let mut inside = false;
        for line in file.lines() {
            if let Some(rest) = line.strip_prefix("extern module \"") {
                let name = rest.split('"').next().unwrap_or(rest);
                out.push(Module { name, about: std::mem::take(&mut above), members: Vec::new() });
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
                    let mut words = text.split(|c: char| !c.is_alphanumeric() && c != '_');
                    let word = words.next().unwrap_or("");
                    let named =
                        matches!(word, "record" | "error" | "service" | "type") && !text[word.len()..].starts_with(':');
                    let name = if named { words.next().unwrap_or("") } else { word };
                    let mut lines = std::mem::take(&mut above);
                    lines.push(text);
                    m.members.push(Member { name, lines });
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
        m if m.starts_with("luajoon.") => format!("import {{ ... }} from \"{m}\""),
        m => format!("always available, as `{m}.name`:"),
    }
}

/// Every module by name.
pub fn list() -> String {
    let mut out = String::new();
    for m in modules() {
        let names: Vec<&str> = m.members.iter().map(|m| m.name).collect();
        let name = if m.name == "_G" { "(always there)" } else { m.name };
        out += &format!("{name}: {}\n", names.join(", "));
    }
    out + "\n`luajoon doc luajoon.std` shows a module, and `luajoon doc timeout` one name.\n"
}

/// A module, or everything called `name`, or `None` if there is neither.
pub fn find(name: &str) -> Option<String> {
    let all = modules();
    if let Some(m) = all.iter().find(|m| m.name == name) {
        let about: String = m.about.iter().map(|l| format!("{l}\n")).collect();
        let members: Vec<String> = m.members.iter().map(|m| m.lines.join("\n")).collect();
        return Some(format!("{about}{}\n\n{}\n", heading(m.name), members.join("\n")));
    }
    // `string.find` names both.
    let (module, member) = match name.rsplit_once('.') {
        Some((m, n)) => (Some(m), n),
        None => (None, name),
    };
    let mut out = Vec::new();
    for m in all.iter().filter(|m| module.is_none_or(|n| n == m.name)) {
        for found in m.members.iter().filter(|f| f.name == member) {
            out.push(format!("{}\n\n{}\n", heading(m.name).replace("...", member), found.lines.join("\n")));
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
        assert!(std.contains("timeout: fn<T") && std.contains("service Scope opaque: never end"), "{std}");
        let one = find("retry").expect("a function");
        assert!(one.starts_with("import { retry } from \"luajoon.std\"\n\n-- Runs `body` again"), "{one}");
        assert!(one.trim_end().ends_with("fails e requires r & Fiber"), "{one}");
        let request = find("Request").expect("a record");
        assert!(request.contains("rawPath: string?") && request.trim_end().ends_with('}'), "{request}");
        assert!(find("string.find").is_some_and(|t| t.contains("plain: boolean?")));
        assert!(find("nothing").is_none());
        // Every line of the declarations belongs to something.
        for m in modules() {
            assert!(!m.members.is_empty() && m.members.iter().all(|m| !m.name.is_empty()), "{}", m.name);
        }
    }
}
