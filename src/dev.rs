//! `luajoon dev`: serve a web app while someone works on it. When a file changes, the app is
//! compiled again and takes the place of the one before, and the browser shows the new page or
//! what is wrong; server/src/dev.rs has that part.
//!
//! It looks at the files again and again, since Linux in Windows (WSL) isn't told about changes
//! to files of Windows, nor are many containers and network drives.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use luajoon_server::Dev;

use crate::layout::{here, Layout};
use crate::native::cargo::CRATE;
use crate::run::{compiled_with, find, read};
use crate::serve::{program, Request};

/// How often to look for changes.
const LOOK: Duration = Duration::from_millis(150);
/// Files that matter although the compiler may not have read them: a program finds Lua modules
/// while it runs, Cargo reads the rest, and a new file can take the place of another.
const SOURCES: &[&str] = &["joon", "lua", "sql", "css", "rs", "toml"];

/// When a file was last written and its size, or none if there is no such file.
type Stamp = Option<(SystemTime, u64)>;
type Files = BTreeMap<PathBuf, Stamp>;

fn stamp(path: &Path) -> Stamp {
    let about = std::fs::metadata(path).ok()?;
    // Directories also change when a program writes its data there.
    Some(if about.is_dir() { (SystemTime::UNIX_EPOCH, 0) } else { (about.modified().ok()?, about.len()) })
}

fn is_source(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, end)| SOURCES.contains(&end))
}

/// The files that count now: what the compiler has read or looked for, the sources and
/// directories beside those, and the Rust functions.
fn look<'a>(layout: &Layout, used: impl Iterator<Item = &'a PathBuf>) -> Files {
    let mut files = Files::new();
    let mut directories = BTreeSet::from([layout.modules.as_path(), &layout.project]);
    for path in used {
        directories.extend(path.parent());
        if path.is_dir() {
            directories.insert(path);
        }
        files.insert(path.clone(), stamp(path));
    }
    for dir in directories {
        for entry in std::fs::read_dir(here(dir)).into_iter().flatten().flatten() {
            let (path, name) = (dir.join(entry.file_name()), entry.file_name());
            if is_source(&name.to_string_lossy()) || entry.file_type().is_ok_and(|t| t.is_dir()) {
                files.entry(path).or_insert_with_key(|path| stamp(path));
            }
        }
    }
    let mut rust = Vec::new();
    find(&layout.project.join(CRATE), |name| name.ends_with(".rs") || name.ends_with(".toml"), &mut rust);
    files.extend(rust.into_iter().map(|path| (path.clone(), stamp(&path))));
    files
}

/// What makes one version of a program differ from another: its Lua, and the files that
/// it reads without the compiler.
#[derive(PartialEq)]
struct Version {
    modules: Vec<(String, String)>,
    lua: Files,
}

/// The library of Rust functions that the program uses, which has a name of its own. Under the
/// same name, the system would give a new program the old library.
#[derive(Default)]
struct Library {
    from: Stamp,
    path: PathBuf,
    count: u32,
}

impl Library {
    fn place(&mut self, made: &Path) -> Result<PathBuf, String> {
        let from = stamp(made);
        if self.count == 0 || from != self.from {
            self.remove();
            self.count += 1;
            let name = format!("dev-{}-{}{}", std::process::id(), self.count, std::env::consts::DLL_SUFFIX);
            self.path = made.with_file_name(name);
            self.from = from;
            std::fs::copy(made, &self.path).map_err(|e| format!("can't write `{}`: {e}", self.path.display()))?;
        }
        Ok(self.path.clone())
    }

    /// A program that has it open keeps it.
    fn remove(&self) {
        if self.count > 0 {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// Wait until files differ from what they were, and nobody writes to them any more.
fn wait(layout: &Layout, before: &Files) {
    let mut last = None;
    loop {
        let begin = Instant::now();
        let now = look(layout, before.keys());
        if now != *before && last.as_ref() == Some(&now) {
            return;
        }
        let changing = now != *before;
        last = Some(now);
        // Where files are slow, such as those of Windows in WSL, not to be busy all the time.
        let pause = if changing { LOOK / 3 } else { LOOK };
        std::thread::sleep(pause.max(begin.elapsed() * 5));
    }
}

fn work(entry: &Path, dev: &Dev, library: &Mutex<Library>) {
    let layout = Layout::of(entry);
    let mut running = None;
    let mut first = true;
    loop {
        let begin = Instant::now();
        let used = Mutex::new(Files::new());
        let watched = |path: &Path| {
            // Before reading it, so that a change after that is noticed.
            let now = stamp(path);
            used.lock().unwrap_or_else(|e| e.into_inner()).entry(path.to_path_buf()).or_insert(now);
            read(path)
        };
        let compiled =
            compiled_with(entry, &watched, |made| library.lock().unwrap_or_else(|e| e.into_inner()).place(&made));
        let used = used.into_inner().unwrap_or_else(|e| e.into_inner());
        let mut files = look(&layout, used.keys());
        let lua = files.iter().filter(|(path, _)| path.extension().is_some_and(|e| e == "lua"));
        let lua: Files = lua.map(|(path, stamp)| (path.clone(), *stamp)).collect();
        let done = compiled.and_then(|modules| {
            let modules_now = modules.iter().map(|m| (m.path.clone(), m.lua.clone())).collect();
            let version = Version { modules: modules_now, lua };
            if running.as_ref() == Some(&version) {
                dev.tell(None);
                return Ok(());
            }
            running = None;
            dev.run(program(entry, modules)?).map_err(|e| format!("error: {e}\n"))?;
            running = Some(version);
            if !first {
                eprintln!("Changed in {} ms", begin.elapsed().as_millis());
            }
            Ok(())
        });
        if let Err(problem) = done {
            eprint!("{problem}");
            dev.tell(Some(problem));
        }
        first = false;
        files.extend(used);
        wait(&layout, &files);
    }
}

pub fn develop(request: Request) -> ExitCode {
    let entry = request.file;
    let library = std::sync::Arc::new(Mutex::new(Library::default()));
    let kept = library.clone();
    let shown = entry.display().to_string();
    let ready = move |address| {
        eprintln!("Serving {shown} on http://{address} until Ctrl+C. Save a file, and the browser shows it.")
    };
    let served = luajoon_server::develop(request.options, ready, move |dev| work(&entry, dev, &kept));
    library.lock().unwrap_or_else(|e| e.into_inner()).remove();
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(problem) => {
            eprintln!("error: {problem}");
            ExitCode::FAILURE
        }
    }
}
