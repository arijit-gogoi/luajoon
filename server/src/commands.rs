//! Other programs, for `luajoon.process`.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};

use crate::engine::{Done, Stop};

/// How long a program can take to clean up when it is asked to stop.
const PATIENCE: Duration = Duration::from_secs(5);
/// How often to look whether it has.
const LOOK: Duration = Duration::from_millis(10);

/// What to run, as Lua gives it.
pub struct Wanted {
    pub command: OsString,
    pub arguments: Vec<OsString>,
    pub dir: Option<PathBuf>,
    pub env: HashMap<OsString, OsString>,
    pub input: Vec<u8>,
    /// Whether it shares the terminal of this program, instead of having its output collected.
    pub show: bool,
}

/// How a program ended, and what it wrote.
pub struct Ran {
    pub code: i32,
    pub out: Vec<u8>,
    pub err: Vec<u8>,
}

/// The status, or 128 and the number of the signal that ended it, as a shell has it.
fn code(status: ExitStatus) -> i32 {
    #[cfg(unix)]
    if let Some(signal) = std::os::unix::process::ExitStatusExt::signal(&status) {
        return 128 + signal;
    }
    status.code().unwrap_or(1)
}

fn start(wanted: &Wanted) -> Result<Child, String> {
    let name = wanted.command.to_string_lossy();
    if let Some(dir) = wanted.dir.as_ref().filter(|d| !d.is_dir()) {
        return Err(format!("can't run `{name}`: there is no directory `{}`", dir.display()));
    }
    let mut command = Command::new(&wanted.command);
    // If this program ends without waiting for it.
    command.args(&wanted.arguments).envs(&wanted.env).kill_on_drop(true);
    if let Some(dir) = &wanted.dir {
        command.current_dir(dir);
    }
    if !wanted.show {
        command.stdout(Stdio::piped()).stderr(Stdio::piped());
        // Not the input of this program, which it would take away.
        command.stdin(if wanted.input.is_empty() { Stdio::null() } else { Stdio::piped() });
        // In a session of its own, it can be stopped with all that it has started. Without a terminal, it
        // can't ask for a password there either, but fails instead of waiting for one that nobody sees.
        #[cfg(unix)]
        // SAFETY: between `fork` and `exec`, this only makes one system call.
        unsafe {
            command.pre_exec(|| rustix::process::setsid().map(drop).map_err(Into::into));
        }
    }
    command.spawn().map_err(|e| match e.kind() {
        ErrorKind::NotFound => format!("there is no program `{name}`"),
        _ => format!("can't run `{name}`: {e}"),
    })
}

/// Stop a program: ask first, and insist later. Returns when it has ended, with all of its session.
async fn stop(child: &mut Child, number: Option<u32>, show: bool) {
    #[cfg(unix)]
    if let Some(number) = number.and_then(|n| rustix::process::Pid::from_raw(n as i32)) {
        use rustix::process::{kill_process, kill_process_group, Signal};
        // One that has ended and been waited for could have given its number to another.
        if !show {
            let _ = kill_process_group(number, Signal::TERM);
        } else if !child_ended(child) {
            let _ = kill_process(number, Signal::TERM);
        }
        let begin = Instant::now();
        loop {
            let ended = child_ended(child);
            if ended && (show || !session_runs(number)) {
                return;
            }
            if begin.elapsed() > PATIENCE {
                break;
            }
            tokio::time::sleep(LOOK).await;
        }
        if !show {
            let _ = kill_process_group(number, Signal::KILL);
        }
    }
    let _ = (number, show);
    let _ = child.kill().await;
}

/// Whether something of a session still runs. What has ended counts until its parent asks about it,
/// which in a container may take seconds or never happen, so on Linux `/proc` has the better answer.
#[cfg(unix)]
fn session_runs(number: rustix::process::Pid) -> bool {
    if rustix::process::test_kill_process_group(number).is_err() {
        return false;
    }
    let Ok(all) = std::fs::read_dir("/proc") else { return true };
    let mut seen = false;
    for entry in all.flatten() {
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        seen = true;
        // `12 (name) S 1 12 ...`: the state, the parent and the group. The name can hold anything.
        let mut parts = stat.rsplit(')').next().unwrap_or("").split_whitespace();
        let state = parts.next().unwrap_or("");
        let group = parts.nth(1).and_then(|g| g.parse().ok());
        if group == Some(number.as_raw_nonzero().get()) && !matches!(state, "Z" | "X") {
            return true;
        }
    }
    !seen
}

#[cfg(unix)]
fn child_ended(child: &mut Child) -> bool {
    matches!(child.try_wait(), Ok(Some(_)) | Err(_))
}

/// Run a program until it ends, or until `stopped`.
pub async fn run(wanted: Wanted, stopped: Stop) -> Done {
    let mut child = match start(&wanted) {
        Ok(child) => child,
        Err(problem) => return Done::Problem(problem, None),
    };
    let number = child.id();
    let (stdin, stdout, stderr) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let work = async {
        let write = async {
            if let Some(mut stdin) = stdin {
                // It needn't read all of it.
                let _ = stdin.write_all(&wanted.input).await;
            }
        };
        let read_out = async {
            if let Some(mut pipe) = stdout {
                let _ = pipe.read_to_end(&mut out).await;
            }
        };
        let read_err = async {
            if let Some(mut pipe) = stderr {
                let _ = pipe.read_to_end(&mut err).await;
            }
        };
        tokio::join!(write, read_out, read_err, child.wait()).3
    };
    let ended = tokio::select! {
        status = work => Some(status),
        _ = stopped => None,
    };
    match ended {
        Some(Ok(status)) => Done::Ran(Ran { code: code(status), out, err }),
        Some(Err(e)) => Done::Problem(format!("can't wait for `{}`: {e}", wanted.command.to_string_lossy()), None),
        None => {
            stop(&mut child, number, wanted.show).await;
            Done::Nothing
        }
    }
}
