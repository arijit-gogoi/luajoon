//! `luajoon new`: makes a project with a first page and its test.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// In all of them, `NAME` stands for the project's name.
const FILES: &[(&str, &str)] = &[
    ("src/main.joon", include_str!("new/main.joon")),
    ("src/app.joon", include_str!("new/app.joon")),
    ("src/pages.joon", include_str!("new/pages.joon")),
    ("src/page.css", include_str!("new/page.css")),
    ("tests/app_test.joon", include_str!("new/app_test.joon")),
];

/// The program that `build --program` makes, the Lua that `build` writes, and Cargo's files.
const IGNORED: &str = "/NAME\n/build/\n/target/\n";

fn write(path: &Path, text: &str) -> Result<(), String> {
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| {
        // Never over something that is there.
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
        std::io::Write::write_all(&mut file, text.as_bytes())
    });
    written.map_err(|e| format!("can't write `{}`: {e}", path.display()))
}

fn make(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let name = dir.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let good = |c: char| c.is_alphanumeric() || matches!(c, '-' | '_' | '.');
    if name.is_empty() || !name.chars().all(good) || !name.starts_with(char::is_alphanumeric) {
        return Err("a project's name has only letters, digits, `-`, `_` and `.`, as in `luajoon new my-app`".into());
    }
    if matches!(name, "src" | "tests" | "build" | "target") {
        return Err(format!("`{name}` has a meaning of its own in a project, so this needs another name"));
    }
    // A repository that was just cloned has a directory already.
    if let Some(taken) = ["src", "tests", "main.joon"].iter().map(|n| dir.join(n)).find(|p| p.exists()) {
        return Err(format!("there is a `{}` already", taken.display()));
    }
    let mut made = Vec::new();
    for (path, text) in FILES {
        let path = dir.join(path);
        write(&path, &text.replace("NAME", name))?;
        made.push(path);
    }
    let ignored = dir.join(".gitignore");
    if !ignored.exists() {
        write(&ignored, &IGNORED.replace("NAME", name))?;
        made.push(ignored);
    }
    Ok(made)
}

/// Run `luajoon new <directory>`.
pub fn new(dir: &str) -> ExitCode {
    match make(Path::new(dir)) {
        Ok(made) => {
            made.iter().for_each(|path| println!("Made {}", path.display()));
            println!("\nTo see its first page:\n\n  cd {dir}\n  luajoon dev\n\n`luajoon test` runs its tests.");
            ExitCode::SUCCESS
        }
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}
