//! Programs that are a copy of `luajoon` with something at its end: the compiled LuaJoon code.
//! `luajoon` looks there when it starts, before it reads any arguments. The runtime isn't in
//! what is attached, since every `luajoon` has it.
//!
//! At the end of the file are the modules, their length in 8 bytes, and `MARK`. The system
//! doesn't care about what follows the part of a file that it loads.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use luajoon_server::Module;

use crate::layout::Layout;
use crate::project::RUNTIME;
use crate::run::named;

/// The last bytes of such a program.
const MARK: &[u8; 16] = b"\0luajoon program";
/// The length and the mark.
const FOOTER: u64 = 24;

/// Written in front of the modules.
const WEB: u8 = b'w';
const ONCE: u8 = b'o';

/// The file of the program that runs, also if another one has taken its name since.
fn own_file() -> std::io::Result<File> {
    if cfg!(target_os = "linux") {
        if let Ok(file) = File::open("/proc/self/exe") {
            return Ok(file);
        }
    }
    File::open(std::env::current_exe()?)
}

fn pack(web: bool, modules: &[&Module]) -> Vec<u8> {
    let mut out = vec![if web { WEB } else { ONCE }];
    for text in modules.iter().flat_map(|m| [&m.name, &m.file, &m.lua]) {
        out.extend((text.len() as u64).to_le_bytes());
        out.extend(text.as_bytes());
    }
    out
}

fn unpack(bytes: &[u8]) -> Option<(bool, Vec<Module>)> {
    let (&kind, mut rest) = bytes.split_first()?;
    let mut text = || {
        let (length, after) = rest.split_first_chunk::<8>()?;
        let (text, after) = after.split_at_checked(usize::try_from(u64::from_le_bytes(*length)).ok()?)?;
        rest = after;
        // Whether something is left.
        Some((String::from_utf8(text.to_vec()).ok()?, !rest.is_empty()))
    };
    let mut modules = Vec::new();
    loop {
        let ((name, _), (file, _), (lua, more)) = (text()?, text()?, text()?);
        modules.push(Module { name, file, lua });
        if !more {
            return Some((kind == WEB, modules));
        }
    }
}

/// Where the attached code begins in a file and how long it is, if there is some.
fn find(file: &mut File) -> std::io::Result<Option<(u64, u64)>> {
    let size = file.seek(SeekFrom::End(0))?;
    if size < FOOTER {
        return Ok(None);
    }
    file.seek(SeekFrom::Start(size - FOOTER))?;
    let mut footer = [0; FOOTER as usize];
    file.read_exact(&mut footer)?;
    let (length, mark) = footer.split_at(8);
    if mark != MARK {
        return Ok(None);
    }
    let length = u64::from_le_bytes(length.try_into().unwrap_or_default());
    Ok((size - FOOTER).checked_sub(length).map(|start| (start, length)))
}

/// Whether a file can go: if it is a program for this system, it is probably one made before.
fn replaceable(path: &Path) -> std::io::Result<bool> {
    fn head(mut file: File) -> std::io::Result<[u8; 4]> {
        let mut first = [0; 4];
        file.read_exact(&mut first).map(|()| first)
    }
    Ok(path.is_file() && head(File::open(path)?).ok() == Some(head(own_file()?)?))
}

/// Make room for a new program with this path. One that runs can't be written to, but another
/// can take its name.
pub(crate) fn clear(path: &Path) -> Result<(), String> {
    if path.symlink_metadata().is_err() {
        return Ok(());
    }
    if !replaceable(path).unwrap_or(false) {
        let why = "it exists and isn't a program; `-o <dir>` names another directory for the new one";
        return Err(format!("can't write `{}`: {why}", path.display()));
    }
    std::fs::remove_file(path).map_err(|e| format!("can't write `{}`: {e}", path.display()))
}

/// Write a program to `path`. The first module has `main`.
pub(crate) fn write(path: &Path, web: bool, modules: &[&Module]) -> Result<(), String> {
    clear(path)?;
    let code = pack(web, modules);
    let copy = || {
        let mut from = own_file()?;
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o777);
        let mut to = options.open(path)?;
        std::io::copy(&mut from, &mut to)?;
        to.write_all(&code)?;
        to.write_all(&(code.len() as u64).to_le_bytes())?;
        to.write_all(MARK)
    };
    copy().map_err(|e: std::io::Error| {
        // Without its end, it would be a `luajoon`.
        let _ = std::fs::remove_file(path);
        format!("can't write `{}`: {e}", path.display())
    })
}

/// Run what is attached to this program. Gives nothing if this is `luajoon` itself.
pub fn start() -> Option<ExitCode> {
    let mut file = own_file().ok()?;
    let (start, length) = find(&mut file).ok()??;
    let mut read = || {
        file.seek(SeekFrom::Start(start)).ok()?;
        let mut code = Vec::new();
        (&mut file).take(length).read_to_end(&mut code).ok()?;
        unpack(&code)
    };
    let Some((web, mut modules)) = read() else {
        eprintln!("error: this program is damaged");
        return Some(ExitCode::FAILURE);
    };
    let runtime =
        |(path, lua): &(&str, &str)| Module { name: named(path), file: path.to_string(), lua: lua.to_string() };
    modules.extend(RUNTIME.iter().map(runtime));
    Some(luajoon_server::run(web, modules, None))
}

/// The path of a program made from the file `entry`. The first file of a project gives it the
/// project's name.
pub(crate) fn path(entry: &Path, layout: &Layout, dir: &Path) -> PathBuf {
    let own = layout.name().filter(|_| layout.is_project() && layout.module == "main");
    let name = own.unwrap_or_else(|| entry.file_stem().unwrap_or_default().to_string_lossy().to_string());
    dir.join(name + std::env::consts::EXE_SUFFIX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_it_writes() {
        let module =
            |name: &str, lua: &str| Module { name: name.into(), file: format!("{name}.joon"), lua: lua.into() };
        let all = [module("main", "print(\"é\")\n"), module("empty", "")];
        let code = pack(true, &[&all[0], &all[1]]);
        let (web, read) = unpack(&code).expect("the modules");
        let parts = |m: &Module| (m.name.clone(), m.file.clone(), m.lua.clone());
        assert!(web && read.iter().map(parts).eq(all.iter().map(parts)));
        assert!(!unpack(&pack(false, &[&all[0]])).expect("the module").0);
        // None of this may panic.
        for end in 0..code.len() {
            assert!(unpack(&code[..end]).is_none_or(|(_, some)| some.len() < all.len()), "{end}");
        }
        let mut wrong = code.clone();
        wrong[1..9].fill(0xff);
        assert!(unpack(&wrong).is_none());
    }
}
