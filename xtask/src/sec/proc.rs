//! Runs the external tools of the sign-off check. Every process starts in its own process
//! group, has a time limit and is stopped by us: when the limit passes, and when it has
//! finished, the whole group gets `SIGKILL`, so no child of a tool outlives the run.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use anyhow::{Context, Result};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;

/// How a process ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Exit {
    /// It ended by itself with this exit code (`None`: killed by a signal).
    Done(Option<i32>),
    /// The time limit passed and the process group was killed.
    TimedOut,
}

/// The standard output and the standard error of a run, as text.
#[derive(Debug, Clone)]
pub struct Output {
    pub exit: Exit,
    pub stdout: String,
    pub stderr: String,
}

/// Kills the process group `leader` and ignores a group that is already gone.
fn kill_group(leader: u32) {
    if let Ok(pid) = i32::try_from(leader) {
        // ESRCH (no such group) is the normal answer when everything has exited.
        let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
    }
}

/// Runs `cmd` in its own process group with the output in `out` and `err`, and stops it after
/// `limit`. The group is killed in every case.
///
/// # Errors
/// The process cannot start or its output cannot be read.
pub fn run_limited(mut cmd: Command, out: &Path, err: &Path, limit: Duration) -> Result<Output> {
    use std::os::unix::process::CommandExt as _;
    let stdout =
        std::fs::File::create(out).with_context(|| format!("cannot create {}", out.display()))?;
    let stderr =
        std::fs::File::create(err).with_context(|| format!("cannot create {}", err.display()))?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout))
        .stderr(Stdio::from(stderr))
        .process_group(0)
        .spawn()
        .with_context(|| format!("cannot start {}", cmd.get_program().to_string_lossy()))?;
    let leader = child.id();
    #[allow(clippy::disallowed_methods, reason = "a time limit, not a result")]
    let start = std::time::Instant::now();
    let exit = loop {
        if let Some(status) = child.try_wait()? {
            break Exit::Done(status.code());
        }
        if start.elapsed() >= limit {
            kill_group(leader);
            child.wait()?;
            break Exit::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    kill_group(leader);
    Ok(Output {
        exit,
        stdout: String::from_utf8_lossy(&std::fs::read(out)?).into_owned(),
        stderr: String::from_utf8_lossy(&std::fs::read(err)?).into_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_process_that_ends_is_reported_with_its_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "echo out; echo err >&2; exit 3"]);
        let o = run_limited(
            cmd,
            &dir.path().join("o"),
            &dir.path().join("e"),
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(o.exit, Exit::Done(Some(3)));
        assert_eq!(o.stdout, "out\n");
        assert_eq!(o.stderr, "err\n");
    }

    #[test]
    fn a_process_over_the_limit_is_killed_with_its_children() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("grandchild.pid");
        // The shell starts a child that outlives it unless the whole group is killed.
        let script = format!("sleep 300 & echo $! > {}; wait", marker.display());
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script]);
        #[allow(
            clippy::disallowed_methods,
            reason = "measures the wait of the test only"
        )]
        let t = std::time::Instant::now();
        let o = run_limited(
            cmd,
            &dir.path().join("o"),
            &dir.path().join("e"),
            Duration::from_millis(500),
        )
        .unwrap();
        assert_eq!(o.exit, Exit::TimedOut);
        assert!(t.elapsed() < Duration::from_secs(30));
        let pid = std::fs::read_to_string(&marker).unwrap().trim().to_owned();
        // Give the kernel a moment to reap, then the process must be gone.
        for _ in 0..50 {
            if !Path::new(&format!("/proc/{pid}")).exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        panic!("the child {pid} of the killed process is still running");
    }
}
