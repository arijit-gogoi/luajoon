//! Files on this computer, for `luajoon.files`, which has checked the names.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::engine::Done;

/// Do it where nobody waits, since disks can take their time.
async fn apart(path: PathBuf, work: impl FnOnce(&Path) -> std::io::Result<Done> + Send + 'static) -> Done {
    let work = move || work(&path).unwrap_or_else(|e| Done::Problem(e.to_string(), None));
    let done = tokio::task::spawn_blocking(work).await;
    done.unwrap_or_else(|_| Done::Problem("there is a bug in the server".into(), None))
}

/// Write a file under another name first, so that nobody ever sees half of one, not even after the
/// power has failed.
fn write(path: &Path, content: &[u8]) -> std::io::Result<()> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    // No file of the program can begin with a dot.
    let number = COUNT.fetch_add(1, Ordering::Relaxed);
    let half = dir.join(format!(".saving-{}-{number}", std::process::id()));
    let written = fs::File::create(&half).and_then(|mut file| {
        file.write_all(content)?;
        file.sync_all()
    });
    if let Err(e) = written.and_then(|()| fs::rename(&half, path)) {
        let _ = fs::remove_file(&half);
        return Err(e);
    }
    // The new name is in the directory, which is a file of its own. Not all systems can do this.
    #[cfg(unix)]
    let _ = fs::File::open(dir).and_then(|d| d.sync_all());
    Ok(())
}

pub async fn save(path: PathBuf, content: Vec<u8>) -> Done {
    apart(path, move |path| write(path, &content).map(|()| Done::Nothing)).await
}

/// Gives a text, or true if there is no such file.
pub async fn load(path: PathBuf) -> Done {
    let read = |path: &Path| match fs::metadata(path) {
        Ok(m) if m.is_file() => fs::read(path).map(Done::Text),
        Ok(_) => Ok(Done::Nothing),
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(Done::Nothing),
        Err(e) => Err(e),
    };
    apart(path, read).await
}

pub async fn remove(path: PathBuf) -> Done {
    let remove = |path: &Path| match fs::remove_file(path) {
        Err(e) if !matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Err(e),
        _ => Ok(Done::Nothing),
    };
    apart(path, remove).await
}
