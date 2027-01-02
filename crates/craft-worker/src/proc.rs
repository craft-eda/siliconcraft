//! Supervising one child process and the tree below it: its own process group, a wall-clock
//! limit, a memory cap over the tree, cancellation, and a kill of the whole tree.
//!
//! [`run()`](crate::run()) uses it for worker jobs; other callers
//! use it for their own pinned binaries. The wall-clock limit and the memory cap stop a
//! process and never reach a result; the caller decides what a stop means.
//!
//! On Linux, a tool may start helpers that leave its process group (a limiter that calls `setpgrp`
//! before it runs the real tool). The tree of a process is therefore found through the
//! parent links, not through the group: the children of a process are read from
//! `/proc/<pid>/task/<tid>/children`, and from a scan of `/proc` where the kernel does not
//! offer that file. Every process seen in the tree at a sample (and at the start) is held
//! through a pidfd (a kernel without pidfds, such as 4.18, holds it by pid and start time, see
//! `Hold`). A kill freezes the held processes with `SIGSTOP`, so none can start
//! another process, then sends `SIGKILL` through the pidfds and to the group. The pidfds
//! survive the exit of the parent, which reparents its children out of the tree, and they
//! cannot name a process that reused a pid; a held pid is signalled only while its start time
//! still matches, and a frozen process cannot exit, so its pid stays its own. A helper that is born and loses its parent
//! between two samples is not held: it dies only if it stayed in the group. The workspace
//! forbids `unsafe`, so the child cannot be put in a session of its own (that needs a call
//! between `fork` and `exec`), and a subreaper would take the statuses of other children
//! of the program.
//! On other platforms only the process group is killed; helpers that leave it can survive.
//! Tree memory limits are unsupported there and produce an error.

use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::Read;
use std::os::fd::OwnedFd;
use std::os::unix::process::CommandExt;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use craft_api::diag::Diagnostic;
use craft_kernel::Job;
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};

/// How often [`watch`] looks at the process, the job and the clock.
const POLL: Duration = Duration::from_millis(10);

/// How often [`watch`] sums the resident sets of the tree. A scan of the tree costs far more
/// than a look at the process, so it runs on its own, slower clock. A tree can grow by what
/// it allocates in this time (plus the time of the scan) before the cap stops it.
pub const MEMORY_POLL: Duration = Duration::from_millis(150);

#[cfg(target_os = "linux")]
/// How many rounds of freezing [`Process::kill`] makes to find the processes that were
/// started while it froze the others.
const FREEZE_ROUNDS: usize = 8;

/// How a process of the tree is held.
#[cfg(target_os = "linux")]
#[derive(Debug)]
enum Hold {
    /// By pidfd: it cannot name a process that reused the pid.
    Fd(OwnedFd),
    /// By pid and start time (field 22 of `/proc/<pid>/stat`), where the kernel has no
    /// pidfds (before 5.3). The pid is signalled only while the start time still matches.
    Pid(u64),
}

#[cfg(target_os = "linux")]
impl Hold {
    /// Holds `pid` by pidfd, else by pid and start time. `None` when it is gone.
    fn of(pid: Pid) -> Option<Hold> {
        match rustix::process::pidfd_open(pid, rustix::process::PidfdFlags::empty()) {
            Ok(fd) => Some(Hold::Fd(fd)),
            Err(rustix::io::Errno::SRCH) => None,
            Err(_) => start_time(pid.as_raw_nonzero().get()).map(Hold::Pid),
        }
    }

    /// Sends `sig`; false when the process is gone (or no longer the one that was held).
    fn signal(&self, pid: i32, sig: Signal) -> bool {
        match self {
            Hold::Fd(fd) => !matches!(
                rustix::process::pidfd_send_signal(fd, sig),
                Err(rustix::io::Errno::SRCH)
            ),
            Hold::Pid(start) => {
                let Some(raw) = Pid::from_raw(pid) else {
                    return false;
                };
                start_time(pid) == Some(*start)
                    && !matches!(
                        rustix::process::kill_process(raw, sig),
                        Err(rustix::io::Errno::SRCH)
                    )
            }
        }
    }
}

/// The start time of `pid` in clock ticks since boot, or `None` when it does not exist.
#[cfg(target_os = "linux")]
fn start_time(pid: i32) -> Option<u64> {
    parse_stat(&std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?).map(|s| s.start_time)
}

/// Owns a child process. Dropping it kills its process group and reaps the child, unless it
/// already ended. On Linux it also kills the sampled tree. This covers early returns and panics.
#[derive(Debug)]
pub struct Process {
    child: Child,
    ended: bool,
    /// The processes of the tree seen so far, by pid and how each is held.
    #[cfg(target_os = "linux")]
    held: Vec<(i32, Hold)>,
}

impl Process {
    /// Starts `program` in its own process group, in `cwd`, with a cleared environment plus
    /// `LC_ALL=C` and `TZ=UTC`. Standard input is `stdin` or empty; the two output streams
    /// go to the given files (or pipes that the caller reads, see [`capture`]).
    ///
    /// # Errors
    ///
    /// The error of the operating system when the process cannot start.
    pub fn spawn<A: AsRef<OsStr>>(
        program: &Path,
        args: impl IntoIterator<Item = A>,
        cwd: &Path,
        stdin: Option<File>,
        stdout: File,
        stderr: File,
    ) -> std::io::Result<Process> {
        Self::spawn_env(program, args, &[], cwd, stdin, stdout, stderr)
    }

    /// Like [`Process::spawn`], with the variables of `env` set in addition to `LC_ALL=C` and
    /// `TZ=UTC`. An entry of `env` named `LC_ALL` or `TZ` is dropped, so
    /// the two fixed variables always have their fixed values.
    ///
    /// # Errors
    ///
    /// The error of the operating system when the process cannot start.
    pub fn spawn_env<A: AsRef<OsStr>>(
        program: &Path,
        args: impl IntoIterator<Item = A>,
        env: &[(OsString, OsString)],
        cwd: &Path,
        stdin: Option<File>,
        stdout: File,
        stderr: File,
    ) -> std::io::Result<Process> {
        let child = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .process_group(0)
            .env_clear()
            .env("LC_ALL", "C")
            .env("TZ", "UTC")
            .envs(
                env.iter()
                    .filter(|(k, _)| k != "LC_ALL" && k != "TZ")
                    .map(|(k, v)| (k, v)),
            )
            .stdin(stdin.map_or_else(Stdio::null, Stdio::from))
            .stdout(Stdio::from(stdout))
            .stderr(Stdio::from(stderr))
            .spawn()?;
        Ok(Process {
            child,
            ended: false,
            #[cfg(target_os = "linux")]
            held: Vec::new(),
        })
    }

    /// Kills the child's process group and, on Linux, its sampled tree, and reaps the child.
    /// Does nothing once the child has been reaped.
    pub fn kill(&mut self) {
        if self.ended {
            return;
        }
        self.kill_tree();
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.ended = true;
    }

    /// Reads the tree of the child and holds a pidfd for each process not held yet. Returns
    /// the pids of the tree as read now.
    #[cfg(target_os = "linux")]
    fn track(&mut self) -> Vec<i32> {
        let Some(pid) = self.pid() else {
            return Vec::new();
        };
        let tree = process_tree(pid.as_raw_nonzero().get());
        for p in &tree {
            if self.held.iter().any(|(q, _)| q == p) {
                continue;
            }
            if let Some(raw) = Pid::from_raw(*p)
                && let Some(hold) = Hold::of(raw)
            {
                self.held.push((*p, hold));
            }
        }
        tree
    }

    /// Sends `sig` to every held process and forgets those that are gone.
    #[cfg(target_os = "linux")]
    fn signal_held(&mut self, sig: Signal) {
        self.held.retain(|(p, hold)| hold.signal(*p, sig));
    }

    /// Freezes the held processes until no new one shows up, then kills them and the group.
    /// The child must not be reaped yet, so the group id cannot belong to anyone else.
    #[cfg(target_os = "linux")]
    fn kill_tree(&mut self) {
        let Some(pid) = self.pid() else { return };
        let mut frozen: Vec<i32> = Vec::new();
        for _ in 0..FREEZE_ROUNDS {
            self.track();
            let mut any = false;
            for (p, hold) in &self.held {
                if !frozen.contains(p) {
                    any = true;
                    hold.signal(*p, Signal::STOP);
                    frozen.push(*p);
                }
            }
            if !any {
                break;
            }
        }
        self.signal_held(Signal::KILL);
        let _ = rustix::process::kill_process_group(pid, Signal::KILL);
    }

    #[cfg(not(target_os = "linux"))]
    fn kill_tree(&mut self) {
        // The child has not been reaped, so its process group ID cannot be reused.
        if let Some(pid) = self.pid() {
            let _ = rustix::process::kill_process_group(pid, Signal::KILL);
        }
    }

    fn pid(&self) -> Option<Pid> {
        i32::try_from(self.child.id()).ok().and_then(Pid::from_raw)
    }

    /// True when the child has ended, without reaping it.
    fn exited(&self) -> bool {
        let Some(pid) = self.pid() else { return true };
        // An error (no such child) also means there is nothing left to wait for.
        rustix::process::waitid(
            WaitId::Pid(pid),
            WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
        )
        .map_or(true, |s| s.is_some())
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
    /// The cap on the sum of the resident sets of the process tree, in bytes, or `None`.
    /// A cap is supported only on Linux.
    pub memory_bytes: Option<u64>,
    /// Kill what the child left behind when it exits by itself: the processes of its tree
    /// that were seen at a sample (the tree is read every [`MEMORY_POLL`], with or without a
    /// memory cap, while this is set), and its group on Linux. Elsewhere only the group is
    /// killed. A helper that was born and lost its
    /// parent between two samples is reached only through the group. The kill comes before
    /// the child is reaped, so the group id cannot have been reused.
    pub kill_leftovers: bool,
}

/// How a watched process ended.
#[derive(Debug)]
pub enum Watched {
    /// It ended by itself.
    Exited(ExitStatus),
    /// The wall-clock limit passed; the tree was killed.
    TimedOut,
    /// The resident sets of the tree passed the cap; the tree was killed.
    OverMemory,
    /// The job was cancelled (the diagnostic is `KRN0003`); the tree was killed.
    Cancelled(Box<Diagnostic>),
}

/// The outcome of [`watch`] and the largest resident total it saw.
#[derive(Debug)]
pub struct Watching {
    /// How the process ended.
    pub ended: Watched,
    /// The largest sum of resident sets of the tree over all samples. `None` when no memory
    /// cap was given or no sample could be taken.
    pub peak_rss_bytes: Option<u64>,
}

/// Waits for the process. Kills its tree and group on cancellation, at the wall-clock limit
/// and over the memory cap.
///
/// The memory is the sum of the resident sets of the child and every process below it, read
/// from `/proc` every [`MEMORY_POLL`]. A process that has lost its parent, or that is slower
/// to show up than the poll, is not counted. The first [`MEMORY_POLL`] after the start is not
/// judged: `/proc` can still show the memory of this process as that of the child.
///
/// # Errors
///
/// The error of the operating system when waiting fails, or `Unsupported` if a tree memory
/// cap is requested outside Linux. The process is killed before returning the latter error.
#[allow(
    clippy::disallowed_methods,
    reason = "wall-clock limit: it stops a process and never reaches results"
)]
pub fn watch(p: &mut Process, w: &Watch<'_>) -> std::io::Result<Watching> {
    #[cfg(not(target_os = "linux"))]
    if w.memory_bytes.is_some() {
        p.kill();
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "process tree memory limits require Linux",
        ));
    }
    let start = std::time::Instant::now();
    #[cfg(target_os = "linux")]
    let mut last_sample: Option<std::time::Instant> = None;
    #[cfg(target_os = "linux")]
    let mut peak = None::<u64>;
    #[cfg(not(target_os = "linux"))]
    let peak = None;
    let ended = loop {
        if p.exited() {
            if w.kill_leftovers {
                p.kill_tree();
            }
            let status = p.child.wait()?;
            p.ended = true;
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
        #[cfg(target_os = "linux")]
        if (w.memory_bytes.is_some() || w.kill_leftovers)
            && last_sample.is_none_or(|t| t.elapsed() >= MEMORY_POLL)
        {
            last_sample = Some(std::time::Instant::now());
            let tree = p.track();
            // Until the `exec` of the child is over, `/proc` shows the memory of this process as
            // that of the child, so the sample at the start only tracks the tree.
            if let Some(cap) = w.memory_bytes
                && start.elapsed() >= MEMORY_POLL
            {
                let rss = rss_of(&tree);
                peak = Some(peak.map_or(rss, |q| q.max(rss)));
                if rss > cap {
                    p.kill();
                    break Watched::OverMemory;
                }
            }
        }
        std::thread::sleep(POLL);
    };
    Ok(Watching {
        ended,
        peak_rss_bytes: peak,
    })
}

/// The sum of the resident sets, in bytes, of the processes `pids`.
#[cfg(target_os = "linux")]
fn rss_of(pids: &[i32]) -> u64 {
    let page = rustix::param::page_size() as u64;
    pids.iter()
        .filter_map(|pid| {
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            parse_stat(&stat).map(|s| s.rss_pages.saturating_mul(page))
        })
        .fold(0, u64::saturating_add)
}

/// `root` (while it exists) and every process below it, found through the parent links.
#[cfg(target_os = "linux")]
fn process_tree(root: i32) -> Vec<i32> {
    if children_file_exists() {
        let mut out = Vec::new();
        let mut todo = vec![root];
        while let Some(pid) = todo.pop() {
            if out.contains(&pid) {
                continue;
            }
            let Some(kids) = children_of(pid) else {
                continue;
            };
            out.push(pid);
            todo.extend(kids);
        }
        out
    } else {
        tree_by_scan(root)
    }
}

/// True when the kernel offers `/proc/<pid>/task/<tid>/children`.
#[cfg(target_os = "linux")]
fn children_file_exists() -> bool {
    static SUPPORTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *SUPPORTED.get_or_init(|| {
        let me = rustix::process::getpid().as_raw_nonzero().get();
        Path::new(&format!("/proc/{me}/task/{me}/children")).exists()
    })
}

/// The children of `pid`, or `None` when it does not exist (any more).
#[cfg(target_os = "linux")]
fn children_of(pid: i32) -> Option<Vec<i32>> {
    let mut kids = Vec::new();
    for task in std::fs::read_dir(format!("/proc/{pid}/task"))
        .ok()?
        .flatten()
    {
        let Ok(text) = std::fs::read_to_string(task.path().join("children")) else {
            continue;
        };
        kids.extend(
            text.split_whitespace()
                .filter_map(|s| s.parse::<i32>().ok()),
        );
    }
    Some(kids)
}

/// The tree of `root` from a scan of every process, for kernels without the children file.
#[cfg(target_os = "linux")]
fn tree_by_scan(root: i32) -> Vec<i32> {
    let mut parent_of = Vec::new();
    if let Ok(dir) = std::fs::read_dir("/proc") {
        for entry in dir.flatten() {
            let name = entry.file_name();
            let Some(pid) = name.to_str().and_then(|s| s.parse::<i32>().ok()) else {
                continue;
            };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                continue;
            };
            if let Some(s) = parse_stat(&stat) {
                parent_of.push((pid, s.ppid));
            }
        }
    }
    let mut out = Vec::new();
    if parent_of.iter().any(|(p, _)| *p == root) {
        out.push(root);
    }
    let mut i = 0;
    while i < out.len() {
        let parent = out[i];
        for (pid, ppid) in &parent_of {
            if *ppid == parent && !out.contains(pid) {
                out.push(*pid);
            }
        }
        i += 1;
    }
    out
}

/// The fields of a `/proc/<pid>/stat` line that this module reads.
#[derive(Debug, PartialEq, Eq)]
#[cfg(target_os = "linux")]
struct Stat {
    ppid: i32,
    pgrp: i32,
    rss_pages: u64,
    start_time: u64,
}

/// Parses a `/proc/<pid>/stat` line. The command name (field 2) may hold spaces and
/// parentheses, so the fields are counted after its last `)`.
#[cfg(target_os = "linux")]
fn parse_stat(stat: &str) -> Option<Stat> {
    let rest = &stat[stat.rfind(')')? + 1..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // `f[0]` is field 3 (the state): the parent is field 4, the group field 5, rss field 24.
    Some(Stat {
        ppid: f.get(1)?.parse().ok()?,
        pgrp: f.get(2)?.parse().ok()?,
        rss_pages: f.get(21)?.parse().ok()?,
        start_time: f.get(19)?.parse().ok()?,
    })
}

/// Keeps the first bytes of a stream that a process writes into a pipe.
///
/// A reader thread drains the pipe, so a process that writes without end never blocks and
/// never fills memory or disk: the thread keeps at most the cap and drops the rest.
#[derive(Debug)]
pub struct Collector {
    thread: Option<JoinHandle<(Vec<u8>, bool)>>,
    stop: Arc<AtomicBool>,
}

/// A pipe for one output stream: the write end goes to [`Process::spawn`], the
/// [`Collector`] keeps at most `cap` bytes of what is written.
///
/// # Errors
///
/// The error of the operating system when the pipe cannot be made.
#[allow(
    clippy::disallowed_methods,
    reason = "the thread only drains one pipe and returns its bytes through join; no order between threads matters"
)]
pub fn capture(cap: usize) -> std::io::Result<(File, Collector)> {
    let (reader, writer) = std::io::pipe()?;
    let read_fd = OwnedFd::from(reader);
    let flags = rustix::fs::fcntl_getfl(&read_fd)?;
    rustix::fs::fcntl_setfl(&read_fd, flags | rustix::fs::OFlags::NONBLOCK)?;
    let mut file = File::from(read_fd);
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let thread = std::thread::spawn(move || {
        let mut kept = Vec::new();
        let mut truncated = false;
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match file.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    let room = cap.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                    truncated |= n > room;
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // Nothing to read now. After the stop, a writer that is still open
                    // belongs to a process that escaped; do not wait for it.
                    if flag.load(Ordering::Acquire) {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        (kept, truncated)
    });
    Ok((
        File::from(OwnedFd::from(writer)),
        Collector {
            thread: Some(thread),
            stop,
        },
    ))
}

impl Collector {
    /// Waits for the end of the stream (or, once the process has ended, for the data that is
    /// already in the pipe) and returns the bytes kept and whether more was written.
    #[must_use]
    pub fn finish(mut self) -> (Vec<u8>, bool) {
        self.stop.store(true, Ordering::Release);
        self.thread
            .take()
            .map_or_else(Default::default, |t| t.join().unwrap_or_default())
    }
}

impl Drop for Collector {
    /// Stops the reader thread, so a caller that leaves early (an error from [`watch`]) does
    /// not leave it polling a pipe.
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

/// The absolute path of `name` in `PATH`. Production always spawns a pinned binary, which
/// `pin::Workers::from_manifest` requires to be absolute, so a test keeps the same shape
/// instead of assuming a location such as `/bin`.
///
/// This module settles on two idioms for a cleared environment, used for different reasons:
/// `path_of` names one tool's absolute path, for a test that spawns that tool directly as the
/// program (no script of its own), or that must not hand the child a working `PATH` at all
/// (`spawn_clears_the_environment_so_the_child_has_no_path` checks exactly that, so it cannot
/// export one). `start`, below, exports the test's own `PATH` into a generated script that
/// runs several different tools under a real shell (job control, pipelines, background jobs);
/// naming each of them would be worse than giving the script a working `PATH`, and that
/// script's only absolute path is its `#!/bin/sh` shebang, which the kernel itself resolves.
#[cfg(test)]
fn path_of(name: &str) -> PathBuf {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect::<Vec<_>>())
        .unwrap_or_default()
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("tool `{name}` not found in PATH"))
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use super::*;

    #[test]
    fn memory_cap_is_rejected_and_child_is_stopped() {
        let dir = tempfile::tempdir().unwrap();
        let out = File::create(dir.path().join("out")).unwrap();
        let err = File::create(dir.path().join("err")).unwrap();
        let mut process =
            Process::spawn(&path_of("sleep"), ["60"], dir.path(), None, out, err).unwrap();
        let job = Job::default();
        let error = watch(
            &mut process,
            &Watch {
                job: &job,
                wall: Duration::from_secs(60),
                memory_bytes: Some(1),
                kill_leftovers: false,
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::Unsupported);
        assert_eq!(
            error.to_string(),
            "process tree memory limits require Linux"
        );
        assert!(process.child.try_wait().unwrap().is_some());
    }

    #[test]
    fn kill_stops_the_owned_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let out = File::create(dir.path().join("out")).unwrap();
        let err = File::create(dir.path().join("err")).unwrap();
        let mut process = Process::spawn(
            &path_of("sh"),
            ["-c", "sleep 60 & echo ready > ready; wait"],
            dir.path(),
            None,
            out,
            err,
        )
        .unwrap();
        let group = process.pid().unwrap();
        while !dir.path().join("ready").exists() {
            assert!(!process.exited(), "the shell ended before it was ready");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(rustix::process::test_kill_process_group(group).is_ok());
        process.kill();
        for _ in 0..400 {
            if rustix::process::test_kill_process_group(group) == Err(rustix::io::Errno::SRCH) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the owned process group survived the kill");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process held by pid and start time (no pidfd) is signalled while it is the same
    /// process, and left alone when the start time differs (the pid was reused).
    #[test]
    #[cfg(target_os = "linux")]
    fn a_pid_hold_signals_only_the_same_process() {
        let mut child = Command::new("sleep").arg("120").spawn().unwrap();
        let pid = i32::try_from(child.id()).unwrap();
        let start = start_time(pid).unwrap();
        assert!(!Hold::Pid(start + 1).signal(pid, Signal::KILL));
        assert!(
            child.try_wait().unwrap().is_none(),
            "a reused pid was signalled"
        );
        assert!(Hold::Pid(start).signal(pid, Signal::KILL));
        child.wait().unwrap();
        assert!(!Hold::Pid(start).signal(pid, Signal::KILL));
    }

    /// Between the start of a child and the end of its `exec`, `/proc` shows the memory of this
    /// process as that of the child. A cap that any process exceeds must not stop it then.
    #[test]
    #[cfg(target_os = "linux")]
    #[allow(
        clippy::disallowed_methods,
        reason = "the test measures how long the child ran before the cap stopped it"
    )]
    fn the_memory_of_a_child_is_not_judged_at_its_start() {
        let dir = tempfile::tempdir().unwrap();
        let out = File::create(dir.path().join("out")).unwrap();
        let err = File::create(dir.path().join("err")).unwrap();
        let start = std::time::Instant::now();
        let mut process =
            Process::spawn(&path_of("sleep"), ["60"], dir.path(), None, out, err).unwrap();
        let watching = watch(
            &mut process,
            &Watch {
                job: &Job::default(),
                wall: Duration::from_secs(60),
                memory_bytes: Some(1),
                kill_leftovers: false,
            },
        )
        .unwrap();
        assert!(matches!(watching.ended, Watched::OverMemory));
        assert!(start.elapsed() >= MEMORY_POLL, "{:?}", start.elapsed());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn stat_with_awkward_name() {
        // Field 2 is `a) S 1 (b`; ppid 41 is field 4; pgrp 77 is field 5; rss 1234 is field 24; start time 5 is field 22.
        let line = "42 (a) S 1 (b) S 41 77 77 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 100 1234 0";
        assert_eq!(
            parse_stat(line),
            Some(Stat {
                ppid: 41,
                pgrp: 77,
                rss_pages: 1234,
                start_time: 5
            })
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn short_stat_is_none() {
        assert_eq!(parse_stat("42 (a) S 1"), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn own_tree_has_resident_memory() {
        let me = rustix::process::getpid().as_raw_nonzero().get();
        assert!(rss_of(&process_tree(me)) > 0);
        assert!(process_tree(me).contains(&me));
        assert!(tree_by_scan(me).contains(&me));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn tree_by_scan_and_by_children_agree_on_a_child() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = start(dir.path(), "sleep 60 & sleep 60");
        let root = p.child.id().cast_signed();
        // The shell starts its children one after the other, so a snapshot can fall between two
        // starts. Compare the two views on a tree that two reads of the children agree on; a
        // real difference between them stays and fails after 1000 tries (about 10 s).
        let sorted = |mut v: Vec<i32>| {
            v.sort_unstable();
            v
        };
        let mut tries = 0;
        let (a, b) = loop {
            assert!(!p.exited(), "the shell ended before its children were seen");
            let a = sorted(process_tree(root));
            let b = sorted(tree_by_scan(root));
            let again = sorted(process_tree(root));
            if a.len() >= 2 && a == again && a == b {
                break (a, b);
            }
            tries += 1;
            if tries == 1000 {
                break (a, b);
            }
            std::thread::sleep(Duration::from_millis(10));
        };
        assert!(a.len() >= 2, "{a:?}");
        assert_eq!(a, b);
        p.kill();
    }

    /// The two fixed variables cannot be replaced through `spawn_env`.
    #[test]
    fn spawn_env_keeps_the_fixed_variables() {
        let dir = tempfile::tempdir().unwrap();
        let out = File::create(dir.path().join("o")).unwrap();
        let err = File::create(dir.path().join("e")).unwrap();
        // `echo` is a shell builtin: the script needs no PATH, only the `#!/bin/sh`
        // shebang, which the kernel resolves by its own absolute path.
        let script = dir.path().join("echo_env.sh");
        std::fs::write(&script, "#!/bin/sh\necho $TZ $LC_ALL $MINE\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let env = [
            (OsString::from("TZ"), OsString::from("X")),
            (OsString::from("LC_ALL"), OsString::from("X")),
            (OsString::from("MINE"), OsString::from("1")),
        ];
        let mut p =
            Process::spawn_env(&script, ["x"; 0], &env, dir.path(), None, out, err).unwrap();
        assert!(p.child.wait().unwrap().success());
        p.ended = true;
        assert_eq!(
            std::fs::read_to_string(dir.path().join("o")).unwrap(),
            "UTC C 1\n"
        );
    }

    /// The cleared environment gives the child no `PATH`; a worker names every tool it
    /// needs by an absolute path for exactly this reason (`capture_keeps_the_cap_and_drops_the_rest`
    /// does the same for its own script).
    #[test]
    fn spawn_clears_the_environment_so_the_child_has_no_path() {
        let dir = tempfile::tempdir().unwrap();
        let out = File::create(dir.path().join("o")).unwrap();
        let err = File::create(dir.path().join("e")).unwrap();
        // `env` with no arguments lists the child's own environment, one `NAME=VALUE` line
        // per variable; it needs no PATH itself, since it is spawned by its own absolute path.
        let mut p = Process::spawn(&path_of("env"), ["x"; 0], dir.path(), None, out, err).unwrap();
        assert!(p.child.wait().unwrap().success());
        p.ended = true;
        let vars = std::fs::read_to_string(dir.path().join("o")).unwrap();
        assert!(
            !vars.lines().any(|line| line.starts_with("PATH=")),
            "child environment carried a PATH: {vars:?}"
        );
    }

    use std::os::unix::fs::PermissionsExt;

    /// Starts a shell script in `dir` with the PATH of the test (see `path_of`'s doc comment
    /// for why this file uses an exported `PATH` here and a named absolute path elsewhere).
    fn start(dir: &Path, script: &str) -> Process {
        let path = std::env::var("PATH").unwrap_or_default();
        let file = dir.join("t.sh");
        std::fs::write(
            &file,
            format!("#!/bin/sh\nexport PATH='{path}'\n{script}\n"),
        )
        .unwrap();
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
            kill_leftovers: false,
        }
    }

    /// True when the process exists and is not a zombie.
    #[cfg(target_os = "linux")]
    fn alive(pid: i32) -> bool {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|s| !s.contains(") Z "))
    }

    /// Waits for the file to hold a pid. There is no time bound: the wait ends with the pid,
    /// or with a panic when the process that writes it has ended without writing it.
    #[cfg(target_os = "linux")]
    fn read_pid(path: &Path, p: &Process) -> i32 {
        loop {
            let ended = p.exited();
            if let Ok(t) = std::fs::read_to_string(path)
                && let Ok(n) = t.trim().parse()
            {
                return n;
            }
            assert!(!ended, "the tool ended without a pid in {}", path.display());
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(target_os = "linux")]
    fn gone(pid: i32) -> bool {
        for _ in 0..400 {
            if !alive(pid) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }

    /// The body of a tool that starts the shell commands `helper` in a group of its own
    /// (bash with job control gives a background job a group, as a limiter that calls
    /// `setpgrp` does; the real `check` runs its tools this way) and records its pid.
    #[cfg(target_os = "linux")]
    fn escaping(dir: &Path, helper: &str) -> String {
        let path = std::env::var("PATH").unwrap_or_default();
        let script = dir.join("helper.sh");
        // The helper starts its work only once its pid is recorded, so a test that stops
        // the tool at a limit finds the pid however late the shell got to write it.
        let pidfile = dir.join("helper.pid");
        std::fs::write(
            &script,
            format!(
                "#!/bin/sh\nexport PATH='{path}'\nuntil [ -s {} ]; do sleep 0.01; done\n{helper}\n",
                pidfile.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        format!(
            "bash -c 'set -m; {} & echo $! > {}; wait'",
            script.display(),
            dir.join("helper.pid").display()
        )
    }

    #[cfg(target_os = "linux")]
    fn pgrp_of(pid: i32) -> i32 {
        let s = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        parse_stat(&s).unwrap().pgrp
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn memory_cap_counts_a_helper_in_another_group_and_kills_it() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        // The leader holds little; the helper, in a group of its own, holds 80 MB.
        let script = escaping(
            dir.path(),
            "x=$(head -c 80000000 /dev/zero | tr '\\0' a); sleep 120",
        );
        let mut p = start(dir.path(), &script);
        let w = watch(&mut p, &limits(&job, Some(20_000_000))).unwrap();
        assert!(matches!(w.ended, Watched::OverMemory), "{:?}", w.ended);
        assert!(w.peak_rss_bytes.unwrap() > 20_000_000);
        let helper = read_pid(&dir.path().join("helper.pid"), &p);
        assert!(gone(helper), "the helper outlived the memory stop");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn helper_is_in_another_group() {
        let dir = tempfile::tempdir().unwrap();
        let script = escaping(dir.path(), "sleep 120");
        let mut p = start(dir.path(), &script);
        let leader = p.child.id().cast_signed();
        let helper = read_pid(&dir.path().join("helper.pid"), &p);
        // The subshell is the helper; wait until it has moved into its own group.
        // (`pgrp_of` panics when the helper is gone, so this cannot wait for ever.)
        while pgrp_of(helper) == leader {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_ne!(pgrp_of(helper), pgrp_of(leader));
        p.kill();
        assert!(gone(helper), "kill left the helper running");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn wall_limit_kills_a_helper_in_another_group() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        let script = escaping(dir.path(), "sleep 120");
        let mut p = start(dir.path(), &script);
        // The limit is for a tool that has started its helper: wait for the helper first,
        // so a slow start cannot spend the limit before there is anything to kill.
        let helper = read_pid(&dir.path().join("helper.pid"), &p);
        let limit = Watch {
            wall: Duration::from_millis(300),
            ..limits(&job, None)
        };
        let w = watch(&mut p, &limit).unwrap();
        assert!(matches!(w.ended, Watched::TimedOut), "{:?}", w.ended);
        assert!(gone(helper));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn cancel_kills_a_helper_in_another_group() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        let script = escaping(dir.path(), "sleep 120");
        let mut p = start(dir.path(), &script);
        let helper_file = dir.path().join("helper.pid");
        read_pid(&helper_file, &p);
        job.cancel();
        let w = watch(&mut p, &limits(&job, None)).unwrap();
        match w.ended {
            Watched::Cancelled(d) => assert_eq!(d.code().as_str(), "KRN0003"),
            other => panic!("{other:?}"),
        }
        assert!(gone(read_pid(&helper_file, &p)));
    }

    #[test]
    #[cfg(target_os = "linux")]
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
    #[cfg(target_os = "linux")]
    fn leftovers_are_killed_only_when_asked() {
        for kill_leftovers in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let job = Job::default();
            // The leader exits and leaves a child in its group.
            let pid_file = dir.path().join("kid.pid");
            let mut p = start(
                dir.path(),
                &format!("sleep 120 &\necho $! > {}\nexit 0", pid_file.display()),
            );
            let w = watch(
                &mut p,
                &Watch {
                    kill_leftovers,
                    ..limits(&job, None)
                },
            )
            .unwrap();
            assert!(matches!(w.ended, Watched::Exited(_)));
            let kid = read_pid(&pid_file, &p);
            if kill_leftovers {
                assert!(gone(kid), "the leftover child was not killed");
            } else {
                assert!(alive(kid), "the leftover child was killed");
                let _ = rustix::process::kill_process(Pid::from_raw(kid).unwrap(), Signal::KILL);
            }
        }
    }

    #[test]
    fn wall_limit_stops_the_process() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        let mut p = start(dir.path(), "sleep 60");
        let limit = Watch {
            wall: Duration::from_millis(50),
            ..limits(&job, None)
        };
        let w = watch(&mut p, &limit).unwrap();
        assert!(matches!(w.ended, Watched::TimedOut), "{:?}", w.ended);
    }

    #[test]
    fn capture_keeps_the_cap_and_drops_the_rest() {
        let (w, c) = capture(10).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let err = File::create(dir.path().join("e")).unwrap();
        let script = dir.path().join("t.sh");
        // The script runs two tools under one pipeline; it carries the PATH of the test
        // rather than naming each of them (the `start` idiom below, for the same reason).
        let path = std::env::var("PATH").unwrap_or_default();
        std::fs::write(
            &script,
            format!("#!/bin/sh\nexport PATH='{path}'\nhead -c 3000000 /dev/zero | tr '\\0' a\n"),
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let job = Job::default();
        let mut p = Process::spawn(&script, ["x"; 0], dir.path(), None, w, err).unwrap();
        let r = watch(&mut p, &limits(&job, None)).unwrap();
        assert!(matches!(r.ended, Watched::Exited(_)));
        let (kept, truncated) = c.finish();
        assert_eq!(kept, b"aaaaaaaaaa");
        assert!(truncated);
    }

    #[test]
    fn dropping_the_collector_stops_its_thread() {
        let (_w, c) = capture(10).unwrap();
        // The writer stays open, so the thread would poll for ever without the stop flag.
        let flag = Arc::clone(&c.stop);
        drop(c);
        assert!(flag.load(Ordering::Acquire));
        // The thread has let go of its clone of the flag once it has ended.
        for _ in 0..400 {
            if Arc::strong_count(&flag) == 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the reader thread is still running");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_helper_in_another_group_dies_when_the_leader_has_exited() {
        let dir = tempfile::tempdir().unwrap();
        let job = Job::default();
        let path = std::env::var("PATH").unwrap_or_default();
        let helper = dir.path().join("helper.sh");
        std::fs::write(
            &helper,
            format!("#!/bin/sh\nexport PATH='{path}'\nsleep 120\n"),
        )
        .unwrap();
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).unwrap();
        // The leader starts the helper in a group of its own, lets a few samples go by,
        // and exits without waiting for it.
        let body = format!(
            "bash -c 'set -m; {} & echo $! > {}; sleep 1'",
            helper.display(),
            dir.path().join("helper.pid").display()
        );
        let mut p = start(dir.path(), &body);
        let w = Watch {
            kill_leftovers: true,
            ..limits(&job, None)
        };
        let r = watch(&mut p, &w).unwrap();
        assert!(matches!(r.ended, Watched::Exited(_)), "{:?}", r.ended);
        assert!(
            gone(read_pid(&dir.path().join("helper.pid"), &p)),
            "the helper outlived its leader"
        );
    }

    #[test]
    fn capture_under_the_cap_is_not_truncated() {
        let (w, c) = capture(100).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let err = File::create(dir.path().join("e")).unwrap();
        let script = dir.path().join("t.sh");
        std::fs::write(&script, "#!/bin/sh\necho hi\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        let job = Job::default();
        let mut p = Process::spawn(&script, ["x"; 0], dir.path(), None, w, err).unwrap();
        watch(&mut p, &limits(&job, None)).unwrap();
        assert_eq!(c.finish(), (b"hi\n".to_vec(), false));
    }
}
