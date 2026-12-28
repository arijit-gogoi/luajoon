//! Talks to `luajoon lsp` the way an editor does. A `|` in the source marks the
//! cursor.

use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdout, Command, Stdio};

const SHAPES: &str = "\
error TooBig { size: number }

-- A box with sides.
record Box { width: number, height: number }

service Log
  -- Writes one line.
  fn line(text: string)
end

-- The area of a box.
-- Fails if it is huge.
export fn area(b: Box): number fails TooBig needs Log
  Log.line(\"area\")
  if b.width > 100 then fail TooBig { size = b.width } end
  return b.width * b.height
end

fn secret() end
";

struct Editor {
    server: Child,
    out: BufReader<ChildStdout>,
    dir: PathBuf,
    version: u32,
}

impl Editor {
    fn new(name: &str) -> Editor {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("lsp-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("lib")).expect("create directory");
        std::fs::write(dir.join("lib/shapes.joon"), SHAPES).expect("write file");
        let mut server = Command::new(env!("CARGO_BIN_EXE_luajoon"))
            .arg("lsp")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("start the server");
        let out = BufReader::new(server.stdout.take().expect("stdout"));
        let mut e = Editor { server, out, dir, version: 0 };
        let answer = e.ask("initialize", "{\"capabilities\":{}}");
        assert!(answer.contains("\"hoverProvider\":true"), "{answer}");
        e.tell("initialized", "{}");
        e
    }

    fn send(&mut self, message: &str) {
        let input = self.server.stdin.as_mut().expect("stdin");
        write!(input, "Content-Length: {}\r\n\r\n{message}", message.len()).expect("send");
    }

    fn receive(&mut self) -> String {
        let mut line = String::new();
        self.out.read_line(&mut line).expect("a header");
        let n = line.trim().strip_prefix("Content-Length: ").expect("a length").parse().expect("a number");
        self.out.read_line(&mut line).expect("a blank line");
        let mut body = vec![0; n];
        self.out.read_exact(&mut body).expect("a body");
        String::from_utf8(body).expect("UTF-8")
    }

    fn tell(&mut self, method: &str, params: &str) {
        self.send(&format!("{{\"jsonrpc\":\"2.0\",\"method\":\"{method}\",\"params\":{params}}}"));
    }

    /// Send a request and wait for its answer.
    fn ask(&mut self, method: &str, params: &str) -> String {
        self.send(&format!("{{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"{method}\",\"params\":{params}}}"));
        loop {
            let m = self.receive();
            if m.contains("\"id\":7") {
                return m;
            }
        }
    }

    fn uri(&self, file: &str) -> String {
        // As VS Code writes it on Windows: `file:///c%3A/dir/file`.
        let dir = self.dir.display().to_string().replace('\\', "/").replace(':', "%3A");
        format!("file:///{}/{file}", dir.trim_start_matches('/'))
    }

    /// Set a file's text, then wait for its errors.
    fn write(&mut self, file: &str, text: &str) -> String {
        let (uri, text) = (self.uri(file), text.replace('\\', "\\\\").replace('"', "\\\"").replace('\n', "\\n"));
        self.version += 1;
        let v = self.version;
        if v == 1 {
            let doc = format!("{{\"uri\":\"{uri}\",\"languageId\":\"luajoon\",\"version\":{v},\"text\":\"{text}\"}}");
            self.tell("textDocument/didOpen", &format!("{{\"textDocument\":{doc}}}"));
        } else {
            let doc = format!("{{\"uri\":\"{uri}\",\"version\":{v}}}");
            let changes = format!("[{{\"text\":\"{text}\"}}]");
            self.tell("textDocument/didChange", &format!("{{\"textDocument\":{doc},\"contentChanges\":{changes}}}"));
        }
        self.errors(file)
    }

    fn errors(&mut self, file: &str) -> String {
        let uri = self.uri(file);
        loop {
            let m = self.receive();
            if m.contains("publishDiagnostics") && m.contains(&format!("\"params\":{{\"uri\":\"{uri}\"")) {
                return m;
            }
        }
    }

    /// Ask about the place marked `|` in `text`.
    fn at(&mut self, method: &str, text: &str) -> String {
        let cursor = text.find('|').expect("a cursor");
        self.write("main.joon", &text.replacen('|', "", 1));
        let before = &text[..cursor];
        let line = before.matches('\n').count();
        let character = before.lines().last().filter(|_| !before.ends_with('\n')).map_or(0, |l| l.len());
        let uri = self.uri("main.joon");
        let position = format!("{{\"line\":{line},\"character\":{character}}}");
        self.ask(
            &format!("textDocument/{method}"),
            &format!("{{\"textDocument\":{{\"uri\":\"{uri}\"}},\"position\":{position}}}"),
        )
    }

    /// The names offered at the cursor.
    fn complete(&mut self, text: &str) -> Vec<String> {
        let answer = self.at("completion", text);
        answer.split("\"label\":\"").skip(1).filter_map(|s| s.split('"').next()).map(str::to_string).collect()
    }
}

impl Drop for Editor {
    fn drop(&mut self) {
        let _ = self.server.kill();
        let _ = self.server.wait();
    }
}

const IMPORT: &str = "import { area, Box, Log, TooBig } from \"lib.shapes\"\n";

#[test]
fn shows_errors_as_the_text_changes() {
    let mut e = Editor::new("errors");
    let errors = e.write("main.joon", "local x: number = \"é\"\nlocal y: number = 1\n");
    assert!(errors.contains("expected `number`, found `string`"), "{errors}");
    assert!(
        errors.contains("\"start\":{\"line\":0,\"character\":18},\"end\":{\"line\":0,\"character\":21}"),
        "{errors}"
    );
    let errors = e.write("main.joon", "local x: number = \n");
    assert!(errors.contains("expected an expression"), "{errors}");
    let errors = e.write("main.joon", &format!("{IMPORT}fn main()\n  area(Box {{ width = 1, height = 2 }})\nend\n"));
    assert!(errors.contains("`area` can fail with `TooBig`, and nothing here deals with that"), "{errors}");
    assert!(errors.contains("`main` needs the service `Log`"), "{errors}");
    let errors = e.write("main.joon", "local x = 1\n");
    assert!(errors.contains("\"diagnostics\":[]"), "{errors}");
}

#[test]
fn shows_errors_of_imported_files() {
    let mut e = Editor::new("imported");
    std::fs::write(e.dir.join("bad.joon"), "export local x = \n").expect("write file");
    let text = "import { x } from \"bad\"\n";
    let errors = e.write("main.joon", text);
    assert!(errors.contains("`bad` has errors, so this file can't be checked"), "{errors}");
    // Once it is fixed on disk, its errors are cleared.
    std::fs::write(e.dir.join("bad.joon"), "export local x = 1\n").expect("write file");
    let uri = e.uri("main.joon");
    e.tell("textDocument/didSave", &format!("{{\"textDocument\":{{\"uri\":\"{uri}\"}}}}"));
    let errors = e.errors("bad.joon");
    assert!(errors.contains("\"diagnostics\":[]"), "{errors}");
    let errors = e.errors("main.joon");
    assert!(errors.contains("\"diagnostics\":[]"), "{errors}");
}

/// In a project, a module deep in `src/` and a test find the others from there.
#[test]
fn knows_projects() {
    let write = |e: &Editor, file: &str, text: &str| {
        let path = e.dir.join(file);
        std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
        std::fs::write(path, text).expect("write file");
    };
    for file in ["src/db/users.joon", "tests/users_test.joon"] {
        let mut e = Editor::new(if file.starts_with("src") { "project-src" } else { "project-tests" });
        write(&e, "src/main.joon", "fn main() end\n");
        write(&e, "src/size.joon", "export fn size(): number return 1 end\n");
        write(&e, file, "");
        let errors = e.write(file, "import { size } from \"size\"\nlocal x: string = size()\n");
        assert!(errors.contains("expected `string`, found `number`"), "{errors}");
    }
}

#[test]
fn describes_what_is_under_the_cursor() {
    let mut e = Editor::new("hover");
    let has = |answer: String, wanted: &[&str]| {
        for w in wanted {
            assert!(answer.contains(w), "no {w} in {answer}");
        }
    };
    let main = |body: &str| format!("{IMPORT}fn main()\n  {body}\nend\n");
    has(
        e.at("hover", &main("ar|ea(Box { width = 1, height = 2 })")),
        &["fn area(Box): number fails TooBig needs Log", "The area of a box.\\nFails if it is huge."],
    );
    // What isn't written is worked out.
    has(
        e.at("hover", &format!("{IMPORT}fn dou|ble(b: Box) return area(b) * 2 end\n")),
        &["fn double(Box): number fails TooBig needs Log"],
    );
    has(e.at("hover", &main("local b = B|ox { width = 1, height = 2 }")), &["record Box {", "A box with sides."]);
    // A check narrows the type.
    has(e.at("hover", "opaque record Em|ail { text: string }\n"), &["opaque record Email { text: string }"]);
    has(e.at("hover", "fn f(s: string?)\n  if s then print(|s) end\nend\n"), &["s: string\\n"]);
    has(e.at("hover", &main("local n = (\"a\"):up|per()")), &["fn upper(string): string"]);
    has(e.at("hover", &main("Log.li|ne(\"x\")")), &["fn line(string)", "Writes one line."]);
    has(e.at("hover", &main("L|og.line(\"x\")")), &["service Log\\n  fn line(string)\\nend"]);
    has(e.at("hover", "import { sl|eep } from \"luajoon.std\"\n"), &["fn sleep(number) needs Fiber"]);
    has(e.at("hover", "local x = 1 |\n"), &["\"result\":null"]);
}

#[test]
fn finds_definitions() {
    let mut e = Editor::new("definition");
    let main = |body: &str| format!("{IMPORT}fn main()\n  {body}\nend\n");
    let answer = e.at("definition", &main("ar|ea(Box { width = 1, height = 2 })"));
    assert!(
        answer.contains("lib/shapes.joon\"") && answer.contains("\"start\":{\"line\":12,\"character\":10}"),
        "{answer}"
    );
    let answer = e.at("definition", &main("local b = Box { width = 1, height = 2 }\n  print(b.hei|ght)"));
    assert!(
        answer.contains("lib/shapes.joon\"") && answer.contains("\"start\":{\"line\":3,\"character\":28}"),
        "{answer}"
    );
    let answer = e.at("definition", &main("local abc = 1\n  print(a|bc)"));
    assert!(answer.contains("main.joon\"") && answer.contains("\"start\":{\"line\":2,\"character\":8}"), "{answer}");
    // Lua's own functions have no file to go to.
    let answer = e.at("definition", &main("pri|nt(1)"));
    assert!(answer.contains("\"result\":null"), "{answer}");
}

#[test]
fn completes_unfinished_code() {
    let mut e = Editor::new("completion");
    let main = |body: &str| format!("{IMPORT}fn main()\n  {body}\nend\n");
    let b = "local b = Box { width = 1, height = 2 }\n  ";
    assert_eq!(e.complete(&main(&format!("{b}print(b.|)"))), ["height", "width"]);
    assert_eq!(e.complete(&main(&format!("{b}b.|"))), ["height", "width"]);
    assert_eq!(e.complete(&main(&format!("{b}if b.wi|"))), ["height", "width"]);
    assert_eq!(e.complete(&main("local b = Box { | }")), ["height", "width"]);
    assert_eq!(e.complete(&main("Log.|")), ["line"]);
    let of_list = e.complete(&main("local xs = { 1 } xs:|"));
    assert!(of_list.contains(&"filter".to_string()) && of_list.contains(&"iter".to_string()), "{of_list:?}");
    let of_iterator = e.complete(&main("local xs = { 1 } print(xs:iter():|)"));
    assert!(of_iterator.contains(&"toList".to_string()), "{of_iterator:?}");
    // The function isn't closed yet.
    assert_eq!(e.complete(&format!("{IMPORT}fn main()\n  Log.|\n")), ["line"]);
    assert_eq!(e.complete("import { | } from \"lib.shapes\"\n"), ["Box", "Log", "TooBig", "area"]);
    assert_eq!(e.complete(&main("print(\"a.|\")")), [""; 0]);
    let all = e.complete(&main("local near = 1\n  ne|"));
    for name in ["near", "area", "main", "print", "string", "Log", "provide"] {
        assert!(all.contains(&name.to_string()), "no {name} in {all:?}");
    }
    assert!(!all.contains(&"secret".to_string()));
    let types = e.complete(&format!("{IMPORT}fn f(b: |) end\n"));
    assert!(types.contains(&"Box".to_string()) && !types.contains(&"print".to_string()), "{types:?}");
    let text = e.complete(&main("local n = (\"a\"):|"));
    assert!(text.contains(&"upper".to_string()), "{text:?}");
    let errors = e.complete(&main("match area(Box { width = 1, height = 2 }) { Ok n => print(n), T|"));
    assert!(errors.contains(&"TooBig".to_string()), "{errors:?}");
}

#[test]
fn knows_methods() {
    let mut e = Editor::new("methods");
    let program = |body: &str| {
        let methods = "-- Says hello.\nfn User:greet(to: string): string return to end\nfn User.new(): User return User { id = 1 } end\n";
        format!("record User {{ read id: number }}\n{methods}fn main()\n  local u = User.new()\n  {body}\nend\n")
    };
    assert_eq!(e.complete(&program("print(u:|)")), ["greet", "id"]);
    assert!(e.complete(&program("print(User.|)")).contains(&"new".to_string()));
    let answer = e.at("hover", &program("print(u:gr|eet(\"a\"))"));
    assert!(answer.contains("fn greet(string): string") && answer.contains("Says hello."), "{answer}");
    let answer = e.at("definition", &program("print(u:gr|eet(\"a\"))"));
    assert!(answer.contains("\"start\":{\"line\":2,\"character\":8}"), "{answer}");
    let answer = e.at("documentSymbol", &program("|"));
    assert!(answer.contains("\"name\":\"User:greet\"") && answer.contains("\"name\":\"User.new\""), "{answer}");
}

#[test]
fn outlines_a_file_and_stops() {
    let mut e = Editor::new("symbols");
    let answer = e.at("documentSymbol", &format!("|{SHAPES}"));
    for name in ["TooBig", "Box", "Log", "area", "secret"] {
        assert!(answer.contains(&format!("\"name\":\"{name}\"")), "{answer}");
    }
    let answer = e.ask("no/such", "{}");
    assert!(answer.contains("-32601"), "{answer}");
    e.ask("shutdown", "null");
    e.tell("exit", "null");
    assert_eq!(e.server.wait().expect("exit").code(), Some(0));
}
