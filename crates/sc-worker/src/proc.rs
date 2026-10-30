//! Supervising one child process: its own process group, a wall-clock limit, a memory cap
//! over the whole group, cancellation, and a kill of the group on every exit path.
//!
//! [`run()`](crate::run()) uses it for worker jobs; other callers (the equivalence tools)
//! use it for their own pinned binaries. The wall-clock limit and the memory cap stop a
//! process and never reach a result; the caller decides what a stop means.

use std::ffi::OsStr;
use std::fs::File;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use sc_api::diag::Diagnostic;
use sc_kernel::Job;

/// How often [`watch`] looks at the process, the job, the clock and the memory.
const POLL: Duration = Duration::from_millis(10);

/// Owns a child process. Dropping it kills the child's whole process group and reaps the
/// child, unless it already ended. This covers early returns and panics.
#[derive(Debug)]
pub struct Process {
    child: Child,
    ended: bool,
}

impl Process {
    /// Starts `program` in its own process group, in `cwd`, with a cleared environment plus
    /// `LC_ALL=C` and `TZ=UTC`. Standard input is `stdin` or empty; the two output streams
    /// go to the given files, so a full pipe can never block the caller.
    ///
    /// # Errors
    ///
    /// The error of the operating system when the process cannot start.
    pub fn spawn<A: AsRef<OsStr>>(
        program: &Path,
        args: impl IntoIterator<Item = A>,
        cwd: &Path,
        stdin: Option<&Path>,
        stdout: File,
        stderr: File,
    ) -> std::io::Result<Process> {
        let stdin = match stdin {
            Some(p) => Stdio::from(File::open(p)?),
            None => Stdio::null(),
        };
        let child = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .process_group(0)
            .env_clear()
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .stdin(stdin)
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn()?;
        Ok(Process {
            child,
            ended: false,
        })
    }

    /// Sends SIGKILL to the process group (the child and its children) and reaps the child.
    /// Does nothing once the child has ended.
    pub fn kill(&mut self) {
        if self.ended {
            return;
        }
        self.kill_group();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ended = true;
    }

    fn kill_group(&self) {
        if let Some(pid) = self.pid() {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
    }

    fn pid(&self) -> Option<rustix::process::Pid> {
        i32::try_from(self.child.id())
            .ok()
            .and_then(rustix::process::Pid::from_raw)
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.kill();
    }
}

/// The limits [`watch`] enforces.
#[derive(Clone, Copy, Debug)]
pub struct Watch<'a> {
    /// The job, polled for cancellation.
    pub job: &'a Job,
    /// The longest the process may run (wall-clock time).
    pub wall: Duration,
    /// The cap on the sum of the resident sets of the process group, in bytes, or `None`.
    pub memory_bytes: Option<u64>,
}

/// How a watched process ended.
#[derive(Debug)]
pub enum Watched {
    /// It ended by itself.
    Exited(ExitStatus),
    /// The wall-clock limit passed; the group was killed.
    TimedOut,
    /// The group's resident sets passed the cap; the group was killed.
    OverMemory,
    /// The job was cancelled (the diagnostic is `KRN0003`); the group was killed.
    Cancelled(Box<Diagnostic>),
}

/// The outcome of [`watch`] and the largest resident total it saw.
#[derive(Debug)]
pub struct Watching {
    /// How the process ended.
    pub ended: Watched,
    /// The largest sum of resident sets of the group over all polls. `None` when no memory
    /// cap was given or `/proc` could not be read.
    pub peak_rss_bytes: Option<u64>,
}

/// Waits for the process. Kills its group on cancellation, at the wall-clock limit and over
/// the memory cap. The group is also killed when the process has ended, so no child of it
/// outlives the call.
///
/// The memory is the sum of the resident sets of every process whose group is the child's,
/// read from `/proc` at each poll, so it covers children but not a process that left the
/// group. A process can pass the cap between two polls.
///
/// # Errors
///
/// The error of the operating system when waiting fails.
#[allow(
    clippy::disallowed_methods,
    reason = "wall-clock limit: it stops a process and never reaches results"
)]
pub fn watch(p: &mut Process, w: &Watch<'_>) -> std::io::Result<Watching> {
    let start = std::time::Instant::now();
    let mut peak = None::<u64>;
    let ended = loop {
        if let Some(status) = p.child.try_wait()? {
            p.ended = true;
            // Children that outlive the leader belong to the group too.
            p.kill_group();
            break Watched::Exited(status);
        }
        if let Err(cancelled) = w.job.check() {
            p.kill();
            break Watched::Cancelled(Box::new(cancelled));
        }
        if start.elapsed() >= w.wall {
            p.kill();
            break Watched::TimedOut;
        }
        if let (Some(cap), Some(pid)) = (w.memory_bytes, p.pid())
            && let Some(rss) = group_rss(pid.as_raw_nonzero().get())
        {
            peak = Some(peak.map_or(rss, |q| q.max(rss)));
            if rss > cap {
                p.kill();
                break Watched::OverMemory;
            }
        }
        std::thread::sleep(POLL);
    };
    Ok(Watching {
        ended,
        peak_rss_bytes: peak,
    })
}

/// The sum of the resident sets, in bytes, of the processes in group `pgrp`; `None` when
/// `/proc` cannot be listed.
fn group_rss(pgrp: i32) -> Option<u64> {
    let page = rustix::param::page_size() as u64;
    let mut total = 0u64;
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let name = entry.file_name();
        let Some(pid) = name
            .to_str()
            .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
        else {
            continue;
        };
        // A process that ended since the listing has no file: skip it.
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if let Some((group, pages)) = parse_stat(&stat)
            && group == pgrp
        {
            total = total.saturating_add(pages.saturating_mul(page));
        }
    }
    Some(total)
}

/// The process group (field 5) and the resident pages (field 24) of a `/proc/<pid>/stat`
/// line. The command name (field 2) may hold spaces and parentheses, so the fields are
/// counted after its last `)`.
fn parse_stat(stat: &str) -> Option<(i32, u64)> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // `f[0]` is field 3 (the state).
    Some((f.get(2)?.parse().ok()?, f.get(21)?.parse().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stat_with_awkward_name() {
        // Field 2 is `a) S 1 (b`; pgrp 77 is field 5; rss 1234 is field 24.
        let line = "42 (a) S 1 (b) S 41 77 77 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 100 1234 0";
        assert_eq!(parse_stat(line), Some((77, 1234)));
    }

    #[test]
    fn short_stat_is_none() {
        assert_eq!(parse_stat("42 (a) S 1"), None);
    }

    #[test]
    fn own_group_has_resident_memory() {
        let me = rustix::process::getpgrp().as_raw_nonzero().get();
        assert!(group_rss(me).unwrap() > 0);
    }

    use std::os::unix::fs::PermissionsExt;

    /// Starts a shell script in `dir` with the PATH of the test.
    fn start(dir: &Path, script: &str) -> Process {
        let path = std::env::var("PATH").unwrap_or_default();
        let file = dir.join("t.sh");
        std::fs::write(&file, format!("#!/bin/sh\nPATH='{path}'\n{script}\n")).unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
        let out = File::create(dir.join("o")).unwrap();
        let err = File::create(dir.join("e")).unwrap();
        Process::spawn(&file, ["x"; 0], dir, None, out, err).unwrap()
    }

    fn limits(job: &Job, memory_bytes: Option<u64>) -> Watch<'_> {
        // A generous bound: a test that reaches it has failed to stop the process.
        Watch {
            job,
            wall: Duration::from_secs(60),
            memory_bytes,
        }
    }

    #[test]
    fn memory_cap_kills_the_group() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        // A shell holding 80 MB, with a child in the same group.
        let mut p = start(
            dir.path(),
            "x=$(head -c 80000000 /dev/zero | tr '\\0' a)\nsleep 60 & sleep 60",
        );
        let w = watch(&mut p, &limits(&job, Some(20_000_000))).unwrap();
        assert!(matches!(w.ended, Watched::OverMemory), "{:?}", w.ended);
        assert!(w.peak_rss_bytes.unwrap() > 20_000_000);
    }

    #[test]
    fn under_the_cap_the_exit_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        let mut p = start(dir.path(), "exit 3");
        let w = watch(&mut p, &limits(&job, Some(1 << 40))).unwrap();
        match w.ended {
            Watched::Exited(st) => assert_eq!(st.code(), Some(3)),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn cancel_is_reported_with_krn0003() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        job.cancel();
        let mut p = start(dir.path(), "sleep 60");
        let w = watch(&mut p, &limits(&job, None)).unwrap();
        match w.ended {
            Watched::Cancelled(d) => assert_eq!(d.code().as_str(), "KRN0003"),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn wall_limit_stops_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        let mut p = start(dir.path(), "sleep 60");
        let limit = Watch {
            job: &job,
            wall: Duration::from_millis(50),
            memory_bytes: None,
        };
        let w = watch(&mut p, &limit).unwrap();
        assert!(matches!(w.ended, Watched::TimedOut), "{:?}", w.ended);
    }
}
