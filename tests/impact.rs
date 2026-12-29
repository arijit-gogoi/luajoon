//! Runs `luajoon impact` and `luajoon map` on a small web app and on the examples.

use std::path::{Path, PathBuf};
use std::process::Command;

fn luajoon(dir: &Path, args: &[&str]) -> (String, bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_luajoon")).args(args).current_dir(dir).output().expect("run luajoon");
    let text = if out.status.success() { out.stdout } else { out.stderr };
    (String::from_utf8_lossy(&text).to_string(), out.status.success())
}

fn ask(dir: &Path, args: &[&str]) -> String {
    let (text, ok) = luajoon(dir, args);
    assert!(ok, "{text}");
    text
}

fn example(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples").join(name)
}

const STORE: &str = r#"-- Keeps the notes.
import { SqliteError } from "luajoon.sqlite"
database Db from "schema.sql"
record Note { id: integer, title: string }
error Missing { id: integer }

-- One note. It must exist.
export fn find(id: integer): Note fails Missing | SqliteError needs Db
  return Db.first("SELECT id, title FROM notes WHERE id = ?", id)? or fail Missing { id = id }
end

export fn rename(id: integer, title: string) fails SqliteError needs Db
  Db.execute("UPDATE notes SET title = ? WHERE id = ?", title, id)?
end
"#;
const NAMES: &str = "service Names
  fn clean(name: string): string
end

fn trim(name: string) return (name:gsub(\"%s+\", \" \")) end

export fn plain(): Names
  return { clean = fn(name) => trim(name) }
end
";
const APP: &str = r#"import { Request, Response, text } from "luajoon.server"
import { SqliteError } from "luajoon.sqlite"
import { Names } from "names"
import { Db, find, Missing, rename } from "store"

fn show(id: integer): Response fails Missing | SqliteError needs Db
  local note = find(id)?
  return text(200, note.title)
end

fn change(id: integer): Response fails SqliteError needs Db & Names
  rename(id, Names.clean("a  b"))?
  return text(200, "")
end

export fn answer(req: Request): Response fails SqliteError needs Db & Names
  return route req {
    GET "/notes/:id(integer)" => match show(id) { Ok res => res, Missing => text(404, ""), _ e => fail e },
    POST "/notes/:id(integer)" => change(id)?,
  }
end
"#;
const MAIN: &str = r#"import { answer } from "app"
import { Names, plain } from "names"
import { serve } from "luajoon.server"
import { SqliteError } from "luajoon.sqlite"
import { Db } from "store"

fn main()
  match run() { Ok => nil, SqliteError e => error(e.message) }
end

fn run() fails SqliteError needs Fiber
  provide plain(): Names, layer Db => Db.open("notes.db")? in serve(answer)? end
end
"#;
const TEST: &str = r#"import { SqliteError } from "luajoon.sqlite"
import { Db, find, Missing } from "store"

fn main()
  match run() { Ok => nil, _ => print("none") }
end

fn run() fails Missing | SqliteError needs Fiber
  provide layer Db => Db.open(":memory:")? in print(find(1)?.title) end
end
"#;
const SQL: &str = "CREATE TABLE users (id INTEGER PRIMARY KEY);
CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL);
CREATE VIEW titles AS SELECT title FROM notes;
";

/// The app above, in a directory of its own.
fn app(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("impact-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create directory");
    for (file, text) in [
        ("store.joon", STORE),
        ("names.joon", NAMES),
        ("app.joon", APP),
        ("main.joon", MAIN),
        ("test.joon", TEST),
        ("schema.sql", SQL),
    ] {
        std::fs::write(dir.join(file), text).expect("write file");
    }
    dir
}

#[test]
fn shows_what_a_function_reaches() {
    let dir = app("function");
    let shown = ask(&dir, &["impact", "find"]);
    let expected = "\
fn find(id: integer): Note fails Missing | SqliteError needs Db
  store.joon:8

Used in 1 place:
  app.joon:7  show  local note = find(id)?

Through them it reaches:
  app.joon: answer
  main.joon: main, run

Routes: GET /notes/:id(integer)

Tables behind it: reads notes

If it can fail with a new error:
 add it to `fails` of
  app.joon: show, answer
  main.joon: run
  and 1 function in tests
 or handle it before it gets to
  main.joon:8  match run() { Ok => nil, SqliteError e => error(e.message) }

If it needs a new service:
 add it to `needs` of
  app.joon: show, answer
  main.joon: run
  and 1 function in tests
 or provide it before it gets to
  main.joon:8  match run() { Ok => nil, SqliteError e => error(e.message) }
  test.joon:5  match run() { Ok => nil, _ => print(\"none\") }

Tests that reach it: luajoon test test.joon  (1 use in them)
";
    assert_eq!(shown, expected);
}

/// `trim` is only used behind a service, whose users never name it.
#[test]
fn follows_services() {
    let dir = app("service");
    let shown = ask(&dir, &["impact", "trim"]);
    assert!(shown.contains("names.joon:8  plain  return { clean = fn(name) => trim(name) }"), "{shown}");
    assert!(shown.contains("app.joon: change, answer\n") && shown.contains("names.joon: Names.clean\n"), "{shown}");
    assert!(shown.contains("Routes: POST /notes/:id(integer)\n"), "{shown}");
    // The type of the member can't take a new error by itself.
    assert!(shown.contains(" handle or provide it before it gets to\n  names.joon:8  return {"), "{shown}");

    let shown = ask(&dir, &["impact", "Names"]);
    assert!(shown.contains("Need it:\n  app.joon: change, answer\n"), "{shown}");
    let shown = ask(&dir, &["impact", "Names.clean"]);
    assert!(shown.contains("app.joon: change, answer\n  main.joon: run"), "{shown}");
}

#[test]
fn follows_sql() {
    let dir = app("sql");
    let shown = ask(&dir, &["impact", "notes.title"]);
    assert!(shown.starts_with("column notes.title\n  schema.sql:2\n\nUsed in 2 places:\n"), "{shown}");
    assert!(shown.contains("store.joon:9  find reads it  SELECT id, title FROM notes WHERE id = ?\n"), "{shown}");
    assert!(shown.contains("store.joon:13  rename changes it  UPDATE notes SET title = ? WHERE id = ?\n"), "{shown}");
    assert!(shown.contains("Routes: GET /notes/:id(integer), POST /notes/:id(integer)\n"), "{shown}");
    // The rows become a `Note`, though nothing there names its fields.
    assert!(ask(&dir, &["impact", "Note.title"]).contains("store.joon:9  find  "));
    // A view reads the tables behind it.
    let more = STORE.to_string()
        + "\nexport fn titles(): integer fails SqliteError needs Db\n  return #Db.query(\"SELECT title FROM titles\")?\nend\n";
    std::fs::write(dir.join("store.joon"), more).expect("write file");
    assert!(ask(&dir, &["impact", "notes.title"]).contains("  titles reads it  "));
}

#[test]
fn finds_names() {
    let dir = app("names");
    let of = |name: &str| ask(&dir, &["impact", name]).lines().take(2).collect::<Vec<_>>().join("\n");
    let find = "fn find(id: integer): Note fails Missing | SqliteError needs Db\n  store.joon:8";
    for name in ["find", "store.find", "store.joon:9", "./store.joon:8"] {
        assert_eq!(of(name), find, "{name}");
    }
    assert_eq!(of("POST /notes/:id(integer)"), "POST /notes/:id(integer) => change(id)?\n  app.joon:19");
    assert_eq!(of("clean"), "fn Names.clean(string): string\n  names.joon:2");
    assert_eq!(of("Missing"), "error Missing { id: integer }\n  store.joon:5");
    assert_eq!(of("text"), "fn text(integer, string): Response\n  from \"luajoon.server\"");
    let shown = ask(&dir, &["impact", "Missing"]);
    assert!(shown.contains("Can fail with it:\n  app.joon: show\n  store.joon: find\n"), "{shown}");

    let (shown, ok) = luajoon(&dir, &["impact", "fnd"]);
    assert_eq!((shown.as_str(), ok), ("error: nothing in 5 files is called `fnd`; did you mean `find`?\n", false));
    let (shown, ok) = luajoon(&dir, &["impact", "trim", "store.joon"]);
    assert!(!ok && shown.starts_with("error: nothing in `store.joon` is called `trim`"), "{shown}");
    let shown = ask(&dir, &["impact", "find", "store.joon"]);
    assert!(shown.contains("app.joon:7  show"), "{shown}");
}

/// Things with errors in them still get an answer.
#[test]
fn works_on_a_broken_program() {
    let dir = app("broken");
    std::fs::write(dir.join("app.joon"), APP.replace("note.title", "note.name")).expect("write file");
    let shown = ask(&dir, &["impact", "find"]);
    assert!(shown.contains("app.joon:7  show") && shown.contains("app.joon: show, answer"), "{shown}");
    // That error is there already, so a new one has nothing to do with it.
    assert!(!shown.contains("note.name"), "{shown}");
    assert!(shown.ends_with("Note: 1 error in this code, so something may be missing here. See `luajoon check`.\n"));
}

#[test]
fn answers_as_json() {
    let shown = ask(&app("json"), &["impact", "--json", "find"]);
    for part in [
        r#"{"errors":0,"found":[{"kind":"function","name":"find","module":"store","file":"store.joon","line":8,"#,
        r#"{"file":"app.joon","line":7,"in":"show","text":"local note = find(id)?","test":false,"changes":false}"#,
        r#""reads":[{"name":"notes","file":"schema.sql","line":2}],"changes":[],"tests":["test.joon"]"#,
        r#""newError":{"signatures":[{"name":"answer","file":"app.joon","line":16},"#,
    ] {
        assert!(shown.contains(part), "{part}\n{shown}");
    }
}

#[test]
fn draws_a_map() {
    let shown = ask(&app("map"), &["map"]);
    for part in [
        "store.joon  Keeps the notes.\n  database Db from \"schema.sql\"\n    table notes(id, title)\n      read by find\n      changed by rename\n",
        "  record Note { id: integer, title: string }\n",
        "app.joon\n  uses names, store\n  fn answer(",
        "Names\n  GET /notes/:id(integer) => match show(id) { Ok res => res, Missing => text(404, \"\"), _ e => fail e }\n",
        "  service Names fn clean(string): string end\n  fn plain(): Names\n  inside: trim\n",
        "\nTests: test.joon\n",
    ] {
        assert!(shown.contains(part), "{part}\n{shown}");
    }
    // A large program gets names only, and each file can still be shown in full. The limit is a
    // little above what the examples take, so raise it when they grow.
    let all = ask(&example(""), &["map"]);
    assert!(all.contains("only names are shown") && all.lines().count() < 250, "{all}");
    let one = ask(&example(""), &["map", "bookmarks/titles.joon"]);
    assert!(one.contains("fn read(") && !one.contains("store.joon"), "{one}");
}

/// Do what `impact` says for a new error, and see whether the compiler agrees.
#[test]
fn follows_methods_and_operators() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/modules/members");
    let shown = ask(&dir, &["impact", "Square.grow"]);
    assert!(shown.starts_with("fn Square:grow(by: number = 1): Square fails TooBig\n"), "{shown}");
    assert!(shown.contains("main  local big = match square(5):grow(9) { Ok v => v, TooBig e"), "{shown}");
    assert_eq!(shown, ask(&dir, &["impact", "Square:grow"]));
    // Through an enum, and where a record becomes an interface.
    let shown = ask(&dir, &["impact", "Square:area"]);
    assert!(
        shown.contains("main  assert(printed(fn() for _, s in ipairs(some()) do print(s:area(), show(s)) end end)"),
        "{shown}"
    );
    assert!(shown.contains("main  assert(total(square(2), square(1)) == 5 and total() == 0)"), "{shown}");
    let shown = ask(&dir, &["impact", "Square:__add"]);
    assert!(shown.contains("main  sum += square(4)"), "{shown}");
    let shown = ask(&dir, &["impact", "Square.unit"]);
    assert!(shown.contains(" add it to `fails` of\n  shapes.joon: some\n"), "{shown}");
    let shown = ask(&dir, &["map", "shapes.joon"]);
    assert!(shown.contains("  interface Shape { read name: string, fn area(): number }\n"), "{shown}");
    let any = "  enum Any { Square { name: \"square\", side: number }, Circle { name: \"circle\", r: number } }\n";
    assert!(shown.contains(any), "{shown}");
    assert!(shown.contains("  fn Circle:area(): number\n"), "{shown}");
}

#[test]
fn predicts_what_the_compiler_says() {
    let dir = app("prediction");
    let edit = |file: &str, from: &str, to: &str| {
        let path = dir.join(file);
        let text = std::fs::read_to_string(&path).expect("read file");
        assert!(text.contains(from), "{from}");
        std::fs::write(path, text.replacen(from, to, 1)).expect("write file");
    };
    edit("store.joon", "Note fails Missing", "Note fails Missing | Extra");
    edit("store.joon", "error Missing", "error Extra {}\nerror Missing");
    edit("app.joon", "{ Db,", "{ Extra, Db,");
    edit("app.joon", "fails Missing", "fails Extra | Missing");
    edit("app.joon", "answer(req: Request): Response fails", "answer(req: Request): Response fails Extra |");
    edit("main.joon", "{ Db }", "{ Db, Extra }");
    edit("main.joon", "run() fails", "run() fails Extra |");
    edit("test.joon", "{ Db,", "{ Extra, Db,");
    edit("test.joon", "fails Missing", "fails Extra | Missing");
    let (shown, ok) = luajoon(&dir, &["check", "main.joon", "test.joon"]);
    assert!(!ok && shown.contains("main.joon:8:3: error: this `match` doesn't cover `Extra`"), "{shown}");
    assert!(shown.ends_with("\n1 error\n"), "{shown}");
}

#[test]
fn finds_the_route_that_takes_a_form() {
    let dir = app("typed-form");
    let app = APP
        .replace("fn show(", "record New derives Form { title: string }\n\nfn show(")
        .replace(
            "fails SqliteError needs Db & Names\n  return route",
            "fails FormError | SqliteError needs Db & Names\n  return route",
        )
        .replace("POST \"/notes/:id(integer)\" =>", "POST \"/notes/:id(integer)\" (new: New) =>");
    let app = format!("import {{ Form, FormError }} from \"luajoon.web\"\n{app}");
    std::fs::write(dir.join("app.joon"), app).expect("write file");
    let shown = ask(&dir, &["impact", "New"]);
    assert!(shown.contains("Routes: POST /notes/:id(integer)\n"), "{shown}");
}

#[test]
fn finds_the_forms_and_links_of_a_route() {
    let dir = app("forms");
    let page = "import { Html } from \"luajoon.html\"

export fn page(id: integer): Html
  return <form method=\"post\" action=\"/notes/{id}\"><button>Save</button></form>
end
";
    std::fs::write(dir.join("page.joon"), page).expect("write file");
    std::fs::write(dir.join("app.joon"), format!("import {{ page }} from \"page\"\n{APP}")).expect("write file");
    let shown = ask(&dir, &["impact", "POST /notes/:id(integer)"]);
    assert!(
        shown.contains("Pages ask for it in 1 place:\n  page.joon:4  page  return <form method=\"post\""),
        "{shown}"
    );
    let shown = ask(&dir, &["impact", "GET /notes/:id(integer)"]);
    assert!(shown.contains("No page asks for it. Addresses that come from a value aren't known here."), "{shown}");
    let linked = page.replace("<button>Save", "<a href=\"/notes/{id}#top\">Open</a><button>Save");
    std::fs::write(dir.join("page.joon"), linked).expect("write file");
    let shown = ask(&dir, &["impact", "GET /notes/:id(integer)"]);
    assert!(shown.contains("Pages ask for it in 1 place:\n  page.joon:4  page  return <form"), "{shown}");
    let moved = "import { redirect } from \"luajoon.web\"
import { Response } from \"luajoon.server\"

export fn page(id: integer): Response
  return redirect(`/notes/{id}`)
end
";
    std::fs::write(dir.join("page.joon"), moved).expect("write file");
    let shown = ask(&dir, &["impact", "GET /notes/:id(integer)"]);
    assert!(shown.contains("Pages ask for it in 1 place:\n  page.joon:5  page  return redirect("), "{shown}");
}
