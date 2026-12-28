//! Programs in a project: `src/main.joon`, with tests, Rust, migrations and data beside `src/`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn project(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("project-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create directory");
    for (path, text) in files {
        write(&dir, path, text);
    }
    dir
}

fn write(dir: &Path, path: &str, text: &str) {
    let path = dir.join(path);
    std::fs::create_dir_all(path.parent().expect("a parent")).expect("create directory");
    std::fs::write(path, text).expect("write file");
}

/// What a command prints, if it succeeds or fails as it should.
#[track_caller]
fn expect(dir: &Path, args: &[&str], success: bool, wanted: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_luajoon")).args(args).current_dir(dir).output().expect("run luajoon");
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    let text = text.replace("\r\n", "\n");
    assert!(out.status.success() == success && wanted.iter().all(|w| text.contains(w)), "{args:?}: {text}");
    text
}

const MAIN: &str = "import { names } from \"db.names\"
import { args } from \"luajoon.std\"
fn main()
  print(#names(), table.concat(args(), \",\"))
end
";
const NAMES: &str = "import { small } from \"text\"\nexport fn names(): string[] return { small(\"A\") } end\n";
const TEXT: &str = "export fn small(s: string): string return s:lower() end\n";

#[test]
fn finds_the_first_file() {
    let files = [("src/main.joon", MAIN), ("src/db/names.joon", NAMES), ("src/text.joon", TEXT)];
    let dir = project("first", &files);
    expect(&dir, &["check"], true, &[]);
    assert_eq!(expect(&dir, &["run"], true, &[]), "1\t\n");
    assert_eq!(expect(&dir, &["run", "--lua", "lua5.4", "--", "a", "--b"], true, &[]), "1\ta,--b\n");
    assert_eq!(expect(&dir, &["run", "src/main.joon", "--", "c"], true, &[]), "1\t--,c\n");
    expect(&dir, &["run", "a"], false, &["`luajoon run -- a` gives it to `src/main.joon`"]);
    expect(&dir, &["build", "-o", "out"], true, &[]);
    assert!(dir.join("out/main.lua").is_file() && dir.join("out/db/names.lua").is_file());
    expect(&dir, &["map"], true, &["src/db/names.joon", "uses text"]);
    // `src/main.joon` counts before another one.
    write(&dir, "main.joon", "fn main() print(\"other\") end\n");
    assert_eq!(expect(&dir, &["run"], true, &[]), "1\t\n");
    let small = project("small", &[("main.joon", "fn main() print(\"small\") end\n")]);
    assert_eq!(expect(&small, &["run"], true, &[]), "small\n");
    let none = project("none", &[]);
    for command in ["check", "run", "build", "openapi"] {
        expect(&none, &[command], false, &["there is no `src/main.joon` or `main.joon` here", "luajoon new my-app"]);
    }
    expect(&none, &["check", "--json"], false, &["{\"ok\":false,"]);
    #[cfg(feature = "serve")]
    expect(&none, &["serve"], false, &["there is no `src/main.joon`"]);
}

#[test]
fn tests_import_from_src() {
    let deep = "import { names } from \"db.names\"\nimport { first } from \"helpers\"\n\
                test \"a name\" assert(first(names()) == \"a\") end\n";
    let files = [
        ("src/main.joon", MAIN),
        ("src/db/names.joon", NAMES),
        ("src/db/names_test.joon", "import { names } from \"db.names\"\ntest \"one\" assert(#names() == 1) end\n"),
        ("src/text.joon", TEXT),
        (
            "tests/helpers.joon",
            "import { small } from \"text\"\nimport { two } from \"plain\"\n\
          export fn first(all: string[]): string? return two() == 2 and all[1] or small(\"\") end\n",
        ),
        ("tests/plain.d.joon", "extern module \"plain\"\n  fn two(): number\nend\n"),
        ("tests/plain.lua", "return { two = function() return 2 end }\n"),
        ("tests/api/deep_test.joon", deep),
    ];
    let dir = project("tests", &files);
    let all = "ok      src/db/names_test.joon\nok      tests/api/deep_test.joon\n2 passed, 0 failed\n";
    assert_eq!(expect(&dir, &["test"], true, &[]), all);
    // From elsewhere, and with a full path.
    expect(&dir.join("tests/api"), &["test"], true, &["ok      deep_test.joon"]);
    expect(&dir.join("src"), &["test", "../tests"], true, &["1 passed"]);
    expect(&dir, &["test", &dir.join("tests").display().to_string()], true, &["1 passed"]);
    // An error names the file as seen from here.
    write(&dir, "src/text.joon", "export fn small(s: string): string return 1 end\n");
    expect(&dir.join("tests"), &["test"], false, &["../src/text.joon:1:"]);
    write(&dir, "src/text.joon", TEXT);
    // What is only for tests isn't in the program.
    write(&dir, "src/main.joon", "import { first } from \"helpers\"\nfn main() print(first({})) end\n");
    let missing =
        expect(&dir, &["check"], false, &["module `helpers` can't be found", "looked for `src/helpers.joon`"]);
    assert!(!missing.contains("tests"), "{missing}");
    write(&dir, "src/main.joon", MAIN);
    write(&dir, "src/helpers.joon", "export fn first(all: string[]): string? return all[1] end\n");
    expect(&dir, &["test", "tests"], false, &["both `src` and `tests` have a module `helpers`"]);
    std::fs::remove_file(dir.join("src/helpers.joon")).expect("remove it");
    std::fs::remove_file(dir.join("tests/helpers.joon")).expect("remove it");
    expect(&dir, &["test", "tests"], false, &["looked for `src/helpers.joon`", "and in `tests`"]);
    std::fs::rename(dir.join("src/main.joon"), dir.join("src/app.joon")).expect("rename it");
    expect(&dir, &["test", "tests"], false, &["once there is a `src/main.joon`"]);
}

#[test]
fn finds_the_rest_beside_src() {
    let main = "import { names, Shop } from \"db.shop\"
import { readFile } from \"luajoon.fs\"
import { add } from \"native\"
record Config derives Json { name: string }
const config = Config.fromJson(readFile(\"config.json\")?)?
fn main()
  print(config.name, add(1, 2))
  if config.name == \"\" then test() end
end
fn test()
  provide layer Shop => Shop.open(\":memory:\") expect \"a database\" in print(#(names() expect \"names\")) end
end
";
    let shop = "import { SqliteError } from \"luajoon.sqlite\"
database Shop from \"migrations\"
styles Card from \"card.css\"
export fn names(): string[] fails SqliteError needs Shop
  print(Card.card)
  return Shop.query(\"SELECT name FROM items\")?:map(fn(row) => row.name)
end
";
    let manifest = "[package]\nname = \"rust\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n";
    let files = [
        ("src/main.joon", main),
        ("src/db/shop.joon", shop),
        ("src/db/card.css", ".card { color: red }"),
        ("migrations/1_items.sql", "CREATE TABLE items (name TEXT NOT NULL);"),
        ("config.json", "{\"name\":\"shop\"}"),
        ("native/Cargo.toml", manifest),
        ("native/src/lib.rs", "pub fn add(a: f64, b: f64) -> f64 { a + b }\n"),
    ];
    let dir = project("beside", &files);
    expect(&dir, &["check"], true, &[]);
    expect(&dir, &["run"], true, &["shop\t3\n"]);
    assert!(dir.join("target/luajoon").is_dir() && !dir.join("src/target").exists());
    std::fs::rename(dir.join("config.json"), dir.join("src/config.json")).expect("move it");
    expect(&dir, &["check"], false, &["`config.json`: there is no such text file in the directory with `src/`"]);
    std::fs::rename(dir.join("src/config.json"), dir.join("config.json")).expect("move it");
    std::fs::rename(dir.join("migrations"), dir.join("src/db/migrations")).expect("move it");
    expect(&dir, &["check"], true, &[]);
    std::fs::rename(dir.join("src/db/migrations"), dir.join("old")).expect("move it");
    expect(&dir, &["check"], false, &["can't read `migrations`", "or at the one with `src/`"]);
    std::fs::rename(dir.join("old"), dir.join("migrations")).expect("move it");
    std::fs::rename(dir.join("native"), dir.join("src/native")).expect("move it");
    expect(&dir, &["check"], false, &["there is no `native/Cargo.toml`", "next to `src/`, makes one"]);
}

#[test]
fn makes_a_project() {
    let dir = project("new", &[]);
    expect(&dir, &["new", "my-app"], true, &["Made my-app/src/main.joon\n", "  cd my-app\n  luajoon dev\n"]);
    let app = dir.join("my-app");
    assert_eq!(expect(&app, &["check", "--strict"], true, &[]), "");
    expect(&app, &["test"], true, &["ok      tests/app_test.joon\n2 passed, 0 failed\n"]);
    #[cfg(feature = "serve")]
    {
        expect(&app, &["build", "--program"], true, &["Made my-app"]);
        let ignored = std::fs::read_to_string(app.join(".gitignore")).expect("a file");
        assert!(ignored.starts_with("/my-app\n"), "{ignored}");
    }
    expect(&dir, &["new", "my-app"], false, &["there is a `my-app/src` already"]);
    expect(&dir, &["new", "my app"], false, &["has only letters"]);
    expect(&dir, &["new", "src"], false, &["needs another name"]);
    // A repository that was cloned keeps what it has.
    write(&dir, "cloned/.gitignore", "mine\n");
    expect(&dir, &["new", "cloned"], true, &["Made cloned/src/main.joon"]);
    assert_eq!(std::fs::read_to_string(dir.join("cloned/.gitignore")).expect("a file"), "mine\n");
}
