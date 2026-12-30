//! Compiles Rust functions with Cargo: into a library that Lua loads, or into one program
//! with the server and the LuaJoon code.
//!
//! What Cargo needs is written to `target/luajoon/` next to that crate, only where it
//! changed, so that Cargo knows what it can keep.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::{glue, number, Glue};
use crate::layout::here;

/// Where the crate with the functions is, in the project's directory.
pub const CRATE: &str = "native";

/// Write a file unless it is like that already. Says whether it wasn't.
fn write(path: &Path, text: &str) -> Result<bool, String> {
    if std::fs::read_to_string(path).is_ok_and(|old| old == text) {
        return Ok(false);
    }
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::write(path, text));
    written.map(|()| true).map_err(|e| format!("can't write `{}`: {e}", path.display()))
}

/// The directory for Cargo's work, which no version control should have.
fn workshop(root: &Path) -> Result<PathBuf, String> {
    let dir = here(root).join("target").join("luajoon");
    write(&dir.join(".gitignore"), "*\n")?;
    // Cargo runs in another directory.
    dir.canonicalize().map_err(|e| format!("can't find `{}`: {e}", dir.display()))
}

/// The name of the package in a `Cargo.toml`.
fn package(manifest: &str) -> Option<&str> {
    let mut inside = false;
    for line in manifest.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == "[package]";
        } else if let (true, Some(rest)) = (inside, line.strip_prefix("name")) {
            return rest.trim_start().strip_prefix('=')?.trim_start().strip_prefix('"')?.split('"').next();
        }
    }
    None
}

/// The line that makes a crate depend on the functions.
fn dependency(root: &Path) -> Result<String, String> {
    let dir = here(root).join(CRATE);
    let manifest = dir.join("Cargo.toml");
    let text = std::fs::read_to_string(&manifest).map_err(|e| format!("can't read `{}`: {e}", manifest.display()))?;
    let name = package(&text).ok_or_else(|| format!("`{}` has no `name` in `[package]`", manifest.display()))?;
    let dir = dir.canonicalize().map_err(|e| format!("can't find `{}`: {e}", dir.display()))?;
    Ok(format!("{CRATE} = {{ path = {:?}, package = {name:?} }}\n", dir.display().to_string()))
}

/// Use the versions that the lock files name. Cargo adds what is missing, and drops the rest.
fn lock(dir: &Path, locks: &[String]) -> Result<(), String> {
    let mut out = "version = 4\n".to_string();
    let mut known = std::collections::HashSet::new();
    for lock in locks {
        for one in lock.replace("\r\n", "\n").split("\n[[package]]\n").skip(1) {
            let head: Vec<&str> = one.lines().take(3).collect();
            // Those without a source are on this computer, and have no other versions.
            if head.get(2).is_some_and(|l| l.starts_with("source")) && known.insert(head.join(" ")) {
                out += &format!("\n[[package]]\n{}\n", one.trim_end());
            }
        }
    }
    if known.is_empty() {
        return Ok(());
    }
    // Cargo changes its own copy, so another one tells whether ours is new.
    if write(&dir.join("wanted.lock"), &out)? {
        write(&dir.join("Cargo.lock"), &out)?;
    }
    Ok(())
}

fn own_lock(root: &Path) -> String {
    std::fs::read_to_string(here(root).join(CRATE).join("Cargo.lock")).unwrap_or_default()
}

/// Run Cargo for a crate in the workshop. Says what it does if that takes long.
fn build(root: &Path, shop: &Path, name: &str, made: &str, quiet: bool) -> Result<PathBuf, String> {
    let target = shop.join("cargo");
    let made = target.join("release").join(made);
    let mut command = Command::new("cargo");
    command.args(["build", "--release", "--manifest-path"]).arg(shop.join(name).join("Cargo.toml"));
    command.arg("--target-dir").arg(&target);
    if quiet && made.exists() {
        command.arg("--quiet");
    }
    let native = here(root).join(CRATE);
    // Where the settings are that Cargo and Rust look for.
    command.current_dir(if native.is_dir() { &native } else { here(root) });
    // What Cargo prints isn't what the program prints.
    command.stdout(std::process::Stdio::null());
    match command.status() {
        Ok(status) if status.success() => Ok(made),
        Ok(_) => Err("the Rust code doesn't compile; the terminal shows Cargo's messages".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err("this needs Rust, which https://rustup.rs installs: there is no `cargo`".into())
        }
        Err(e) => Err(format!("can't run `cargo`: {e}")),
    }
}

/// Compile the functions of a program into a library, and give its path.
pub fn library(root: &Path, all: &[Glue]) -> Result<PathBuf, String> {
    let shop = workshop(root)?;
    let glue = glue(all)?;
    // Several programs can be here, which call other functions. One that runs may only
    // load its library later.
    let name = format!("library_{:08x}", number(&glue));
    let dir = shop.join(&name);
    let manifest = format!(
        "[package]\nname = \"luajoon-{name}\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n\
         [lib]\nname = \"luajoon_{name}\"\npath = \"lib.rs\"\ncrate-type = [\"cdylib\"]\n\n\
         [dependencies]\n{}\n[workspace]\n",
        dependency(root)?
    );
    write(&dir.join("Cargo.toml"), &manifest)?;
    write(&dir.join("lib.rs"), &glue)?;
    lock(&dir, &[own_lock(root)])?;
    let (prefix, suffix) = (std::env::consts::DLL_PREFIX, std::env::consts::DLL_SUFFIX);
    build(root, &shop, &name, &format!("{prefix}luajoon_{name}{suffix}"), true)
}

/// The source of the server, which becomes a part of every program.
#[cfg(feature = "serve")]
const SERVER: &[(&str, &str)] = &[
    ("Cargo.toml", include_str!("../../server/Cargo.toml")),
    ("src/address.rs", include_str!("../../server/src/address.rs")),
    ("src/commands.rs", include_str!("../../server/src/commands.rs")),
    ("src/desks.rs", include_str!("../../server/src/desks.rs")),
    ("src/dev.js", include_str!("../../server/src/dev.js")),
    ("src/dev.rs", include_str!("../../server/src/dev.rs")),
    ("src/direct.rs", include_str!("../../server/src/direct.rs")),
    ("src/disk.rs", include_str!("../../server/src/disk.rs")),
    ("src/engine.rs", include_str!("../../server/src/engine.rs")),
    ("src/lib.rs", include_str!("../../server/src/lib.rs")),
    ("src/mails.rs", include_str!("../../server/src/mails.rs")),
    ("src/metrics.rs", include_str!("../../server/src/metrics.rs")),
    ("src/options.rs", include_str!("../../server/src/options.rs")),
    ("src/permits.rs", include_str!("../../server/src/permits.rs")),
    ("src/pictures.rs", include_str!("../../server/src/pictures.rs")),
    ("src/postgres/listen.rs", include_str!("../../server/src/postgres/listen.rs")),
    ("src/postgres/mod.rs", include_str!("../../server/src/postgres/mod.rs")),
    ("src/postgres/stop.rs", include_str!("../../server/src/postgres/stop.rs")),
    ("src/postgres/tls.rs", include_str!("../../server/src/postgres/tls.rs")),
    ("src/postgres/values.rs", include_str!("../../server/src/postgres/values.rs")),
    ("src/protobuf.rs", include_str!("../../server/src/protobuf.rs")),
    ("src/secrets.rs", include_str!("../../server/src/secrets.rs")),
    ("src/shared.rs", include_str!("../../server/src/shared.rs")),
    ("src/socket.rs", include_str!("../../server/src/socket.rs")),
    ("src/telemetry.rs", include_str!("../../server/src/telemetry.rs")),
    ("src/threads.rs", include_str!("../../server/src/threads.rs")),
    ("src/topics.rs", include_str!("../../server/src/topics.rs")),
    ("src/uploads.rs", include_str!("../../server/src/uploads.rs")),
    ("src/value.rs", include_str!("../../server/src/value.rs")),
    ("src/visitors.rs", include_str!("../../server/src/visitors.rs")),
    ("src/web.rs", include_str!("../../server/src/web.rs")),
];

/// Compile a program and its Rust functions into one file, and give its path.
#[cfg(feature = "serve")]
pub fn program(root: &Path, program: &luajoon_server::Program, all: &[Glue], web: bool) -> Result<PathBuf, String> {
    let shop = workshop(root)?;
    let dir = shop.join("program");
    let native = dependency(root)?;
    let manifest = format!(
        "[package]\nname = \"luajoon-program\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n\
         [[bin]]\nname = \"luajoon-program\"\npath = \"main.rs\"\n\n\
         [dependencies]\nluajoon-server = {{ path = \"server\" }}\n{native}\n\
         [workspace]\n\n[workspace.lints.rust]\nunused_must_use = \"deny\"\n\n\
         [profile.release]\nlto = \"thin\"\ncodegen-units = 1\n"
    );
    write(&dir.join("Cargo.toml"), &manifest)?;
    for (path, text) in SERVER {
        write(&dir.join("server").join(path), text)?;
    }
    write(&dir.join("glue.rs"), &glue(all)?)?;
    let mut main = "// Written by `luajoon build --program`.\nmod glue;\n".to_string();
    main += "\nconst MODULES: &[(&str, &str, &str)] = &[\n";
    // The first one has `main`.
    for (i, m) in std::iter::once(&program.main).chain(&program.modules).enumerate() {
        write(&dir.join("lua").join(format!("{i}.lua")), &m.lua)?;
        main += &format!("    ({:?}, {:?}, include_str!(\"lua/{i}.lua\")),\n", m.name, m.file);
    }
    main += &format!(
        "];\n\nfn main() -> std::process::ExitCode {{\n    \
         let modules = MODULES.iter().map(|(name, file, lua)| luajoon_server::Module {{\n        \
         name: name.to_string(),\n        file: file.to_string(),\n        lua: lua.to_string(),\n    }});\n    \
         luajoon_server::run({web}, modules.collect(), Some(glue::luajoon_call))\n}}\n"
    );
    write(&dir.join("main.rs"), &main)?;
    lock(&dir, &[include_str!("../../Cargo.lock").to_string(), own_lock(root)])?;
    build(root, &shop, "program", &format!("luajoon-program{}", std::env::consts::EXE_SUFFIX), false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_name_of_a_package() {
        let name = |text| package(text);
        assert_eq!(name("[package]\nname = \"a-b\"\nversion = \"1\"\n"), Some("a-b"));
        assert_eq!(name("[lib]\nname = \"x\"\n\n[package]\nversion = \"1\"\nname=\"y\" # z\n"), Some("y"));
        assert_eq!(name("[dependencies]\nname = \"x\"\n"), None);
    }

    /// What is missing in `SERVER` would be missing in every program.
    #[cfg(feature = "serve")]
    #[test]
    fn has_all_of_the_server() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("server");
        let mut dirs = vec![root.join("src")];
        while let Some(dir) = dirs.pop() {
            for file in std::fs::read_dir(dir).expect("the server") {
                let path = file.expect("a file").path();
                if path.is_dir() {
                    dirs.push(path);
                    continue;
                }
                let name = path.strip_prefix(&root).expect("a file of it").display().to_string();
                assert!(SERVER.iter().any(|(path, _)| *path == name), "{name} isn't in SERVER");
            }
        }
    }
}
