//! Where the files of a program are.
//!
//! A directory with `src/main.joon` is a project. What is in `src/` finds its modules from there,
//! however deep it is. Tests in `tests/` do too, and can also import each other. Beside `src/`
//! are the crate `native/`, migrations, and whatever `const` reads. Anywhere else, all of that is
//! next to the program's first file.

use std::path::{Component, Path, PathBuf};

const SRC: &str = "src";
const TESTS: &str = "tests";
const MAIN: &str = "main.joon";

/// What to say where commands without a file find no program.
pub const NO_PROGRAM: &str = "there is no `src/main.joon` or `main.joon` here; name the program's first file, \
     or make a project with `luajoon new my-app`";

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    /// Where the names of modules start.
    pub modules: PathBuf,
    /// For a file in a project's `tests/`, that directory.
    pub tests: Option<PathBuf>,
    /// Where everything is that isn't LuaJoon.
    pub project: PathBuf,
    /// The module that the file is.
    pub module: String,
}

/// The program that commands mean when they name no file.
pub fn first_file() -> Option<PathBuf> {
    [Path::new(SRC).join(MAIN), PathBuf::from(MAIN)].into_iter().find(|p| p.is_file())
}

/// Without `.` and `..`.
fn plain(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => drop(out.pop()),
            part => out.push(part),
        }
    }
    out
}

/// The way from one directory to another. Both are absolute.
fn way(from: &Path, to: &Path) -> PathBuf {
    let shared = from.ancestors().find(|a| to.starts_with(a));
    // On Windows, they can be on different drives.
    let Some(shared) = shared else { return to.to_path_buf() };
    let up = from.strip_prefix(shared).map_or(0, |rest| rest.components().count());
    let down = to.strip_prefix(shared).unwrap_or(to);
    std::iter::repeat_n(Path::new(".."), up).chain([down]).filter(|p| !p.as_os_str().is_empty()).collect()
}

fn module(root: &Path, file: &Path) -> String {
    let inside = file.strip_prefix(root).unwrap_or(file).with_extension("");
    let parts: Vec<_> = inside.components().map(|c| c.as_os_str().to_string_lossy().to_string()).collect();
    parts.join(".")
}

impl Layout {
    /// For a program that starts with `file`.
    pub fn of(file: &Path) -> Layout {
        Layout::in_project(file).unwrap_or_else(|| Layout::at(file.parent().unwrap_or(Path::new("")), file))
    }

    /// For a file outside of a project, whose modules are in `root`.
    pub fn at(root: &Path, file: &Path) -> Layout {
        Layout { modules: root.into(), tests: None, project: root.into(), module: module(root, file) }
    }

    /// For a file in the `src/` or `tests/` of a project.
    pub fn in_project(file: &Path) -> Option<Layout> {
        let full = plain(&std::path::absolute(file).ok()?);
        for dir in full.ancestors().skip(1) {
            let tests = dir.ends_with(TESTS);
            let Some(project) = dir.parent().filter(|_| tests || dir.ends_with(SRC)) else { continue };
            // Many people keep all their projects in a directory `src`.
            if !project.join(SRC).join(MAIN).is_file() {
                continue;
            }
            // Messages name files in the way that the command did.
            let shown = match file.is_absolute() {
                true => project.to_path_buf(),
                false => way(&std::env::current_dir().ok()?, project),
            };
            return Some(Layout {
                modules: shown.join(SRC),
                tests: tests.then(|| shown.join(TESTS)),
                module: module(dir, &full),
                project: shown,
            });
        }
        None
    }

    /// Whether what isn't LuaJoon has a place of its own.
    pub fn is_project(&self) -> bool {
        self.project != self.modules
    }

    /// Whether this looks like the tests of a project that has no `src/main.joon`.
    pub fn lacks_main(&self) -> bool {
        let Ok(full) = std::path::absolute(here(&self.modules)) else { return false };
        !self.is_project() && plain(&full).ancestors().any(|d| d.ends_with(TESTS) && d.with_file_name(SRC).is_dir())
    }

    /// The directories with modules.
    pub fn roots(&self) -> impl Iterator<Item = &PathBuf> {
        std::iter::once(&self.modules).chain(&self.tests)
    }

    /// What the project's directory is called.
    pub fn name(&self) -> Option<String> {
        let full = plain(&std::path::absolute(here(&self.project)).ok()?);
        Some(full.file_name()?.to_string_lossy().to_string())
    }
}

/// A directory as the system takes it, for which an empty path is none.
pub fn here(dir: &Path) -> &Path {
    if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn finds_the_way() {
        let from = |from: &str, to: &str| way(Path::new(from), Path::new(to)).display().to_string();
        assert_eq!(from("/a/b", "/a/b"), "");
        assert_eq!(from("/a/b", "/a/b/c"), "c");
        assert_eq!(from("/a/b/c", "/a"), "../..");
        assert_eq!(from("/a/b", "/x"), "../../x");
        assert_eq!(plain(Path::new("/a/./b/../c")), Path::new("/a/c"));
    }

    #[test]
    fn finds_projects() {
        let dir = std::env::temp_dir().join(format!("luajoon-layout-{}", std::process::id()));
        // A project in a directory that happens to be called `src`.
        let app = dir.join("src/app");
        std::fs::create_dir_all(app.join("src")).expect("a directory");
        std::fs::write(app.join("src/main.joon"), "").expect("a file");
        let of = |file: &str| Layout::of(&app.join(file));
        let main = of("src/main.joon");
        assert_eq!((&main.modules, &main.project, main.tests.as_ref()), (&app.join("src"), &app, None));
        assert_eq!((main.module.as_str(), main.name().as_deref()), ("main", Some("app")));
        assert_eq!(of("src/db/users_test.joon").module, "db.users_test");
        let test = of("tests/api/notes_test.joon");
        assert_eq!((test.modules, test.tests), (app.join("src"), Some(app.join("tests"))));
        assert_eq!(test.module, "api.notes_test");
        let other = of("tools/one.joon");
        assert!(!other.is_project() && other.modules == app.join("tools") && other.module == "one");
        std::fs::remove_dir_all(dir).expect("remove it");
    }
}
