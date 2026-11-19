//! Running one measured command as a process tree, within a time limit and a memory cap.
//!
//! [`measure_tree`] makes the calling process a child subreaper (`PR_SET_CHILD_SUBREAPER`), so
//! every orphan of the tree is re-parented to it and stays visible and reapable. The command
//! starts in its own process group. Every 100 ms the process reaps what has ended, scans
//! `/proc` for its descendants (a descendant that starts its own group, like the slang
//! worker, is still found by its parent) and sums their resident sets for the memory cap. At
//! the time limit or above the cap it kills the command's group (only while the command is
//! not yet reaped, so the group id is still its own) and every descendant of the scan, then
//! scans and kills again until no descendant is left. Descendants that are left when the
//! command ends normally are killed and reaped the same way. Only pids of a fresh scan of
//! its own descendants are signalled, never a pid after it was reaped.
//!
//! The peak memory is `ru_maxrss` of `getrusage(RUSAGE_CHILDREN)`: the largest resident set of
//! any single process of the tree that was waited for (by its parent or, for orphans, by the
//! subreaper). It is exact for each process and does not depend on the sampling. The sampled
//! sum of the resident sets of the tree is kept next to it, since processes run at the same
//! time.
//!
//! The rusage counts every child the calling process ever waited for, so each measurement
//! runs in a fresh process: the hidden `bench corpus measure`, or one test process under
//! nextest.
//! Process tree measurement requires Linux and returns an error on other platforms.

use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use nix::errno::Errno;
use nix::sys::resource::{UsageWho, getrusage};
use nix::sys::signal::{Signal, kill, killpg};
use nix::sys::wait::{WaitPidFlag, WaitStatus, waitpid};
use nix::unistd::Pid;
use serde::{Deserialize, Serialize};
use std::os::unix::process::CommandExt as _;

/// How long the harness keeps killing what is left after the measured process ended.
const KILL_GRACE: Duration = Duration::from_secs(5);

/// Why the harness killed the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Killed {
    Timeout,
    /// The tree used its CPU time limit (user plus system time of its processes).
    CpuLimit,
    MemoryCap,
}

/// The limits of one run.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub timeout: Duration,
    /// The limit on the CPU time of the tree, when there is one.
    pub cpu: Option<Duration>,
    /// The cap on the sampled sum of the resident sets, in KiB.
    pub cap_kib: u64,
}

/// What one run of a process tree gave.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Measured {
    /// Set when the harness killed the tree.
    pub killed: Option<Killed>,
    /// The exit code of the command, when it exited.
    pub exit_code: Option<i32>,
    /// The signal that ended the command, when one did.
    pub signal: Option<i32>,
    pub wall_s: f64,
    /// User plus system CPU seconds of every process of the tree that was waited for.
    pub cpu_s: f64,
    /// `ru_maxrss` of the reaped tree, in KiB: the largest single process.
    pub max_rss_kib: u64,
    /// The largest sum of the resident sets of the tree read in one 100 ms sample, in KiB.
    pub sampled_peak_kib: u64,
    /// Descendants still running after the command ended, which the harness killed.
    pub leftover: u64,
}

/// `(pid, parent pid)` of every process.
pub(crate) fn processes() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir("/proc") else {
        return out;
    };
    for e in dir.flatten() {
        let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
            continue;
        };
        if let Some(ppid) = parent_of_stat(&stat) {
            out.push((pid, ppid));
        }
    }
    out
}

/// The parent pid of a `/proc/<pid>/stat` line (the field after the state, after the name in
/// parentheses, which may hold spaces).
pub(crate) fn parent_of_stat(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// The descendants of `root`, without `root`.
pub(crate) fn descendants(root: u32, procs: &[(u32, u32)]) -> Vec<u32> {
    let mut out = vec![root];
    let mut i = 0;
    while i < out.len() {
        let p = out[i];
        out.extend(procs.iter().filter(|(_, pp)| *pp == p).map(|(c, _)| *c));
        i += 1;
    }
    out.remove(0);
    out
}

/// Clock ticks per second of the times in `/proc/<pid>/stat` (`USER_HZ`, 100 on Linux).
const CLK_TCK: f64 = 100.0;

/// The CPU seconds of `pid` and of the children it has waited for (`utime`, `stime`, `cutime`
/// and `cstime` of `/proc/<pid>/stat`).
fn cpu_secs(pid: u32) -> f64 {
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return 0.0;
    };
    let Some(end) = stat.rfind(')') else {
        return 0.0;
    };
    // After the name: state, ppid, pgrp, session, tty, tpgid, flags, 4 fault counts, then the
    // four times.
    let ticks: f64 = stat[end + 1..]
        .split_whitespace()
        .skip(11)
        .take(4)
        .filter_map(|f| f.parse::<f64>().ok())
        .sum();
    ticks / CLK_TCK
}

/// The resident set of `pid` in KiB.
pub(crate) fn rss_kib(pid: u32) -> u64 {
    std::fs::read_to_string(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|t| {
            let l = t.lines().find(|l| l.starts_with("VmRSS:"))?.to_owned();
            l.split_whitespace().nth(1)?.parse().ok()
        })
        .unwrap_or(0)
}

fn pid(p: u32) -> Pid {
    Pid::from_raw(i32::try_from(p).unwrap_or(i32::MAX))
}

/// Reaps every ended child; records the status of `main` when it is among them.
fn reap(main: u32, status: &mut Option<WaitStatus>) {
    loop {
        match waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)) {
            Ok(WaitStatus::StillAlive) | Err(_) => return,
            Ok(st) => {
                if st.pid() == Some(pid(main)) {
                    *status = Some(st);
                }
            }
        }
    }
}

/// Refuse measurement where child subreaping and `/proc` are unavailable.
pub(crate) fn ensure_supported() -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("process tree measurement requires Linux");
    }
    Ok(())
}

/// Runs `cmd` as described in the module documentation, with its output in `log`.
#[allow(
    clippy::disallowed_methods,
    reason = "wall time is a measured result here"
)]
pub(crate) fn measure_tree(mut cmd: Command, log: &Path, lim: Limits) -> Result<Measured> {
    ensure_supported()?;
    #[cfg(target_os = "linux")]
    nix::sys::prctl::set_child_subreaper(true).context("PR_SET_CHILD_SUBREAPER")?;
    let me = std::process::id();
    let file =
        std::fs::File::create(log).with_context(|| format!("cannot create {}", log.display()))?;
    cmd.stdout(file.try_clone()?)
        .stderr(file)
        .stdin(Stdio::null())
        .process_group(0);
    let start = Instant::now();
    let main = cmd
        .spawn()
        .context("cannot start the measured process")?
        .id();
    let mut status: Option<WaitStatus> = None;
    let mut killed = None;
    let mut sampled = 0;
    let mut leftover = 0;
    let mut wall = None;
    loop {
        reap(main, &mut status);
        if status.is_some() && wall.is_none() {
            wall = Some(start.elapsed());
        }
        let tree = descendants(me, &processes());
        if status.is_some() {
            if tree.is_empty() {
                break;
            }
            // Ended, but something is left: kill it, then reap and scan again, for at most
            // `KILL_GRACE` after the end.
            if wall.is_some_and(|w| start.elapsed() > w + KILL_GRACE) {
                bail!("processes {tree:?} survive SIGKILL after the measured process ended");
            }
            if killed.is_none() {
                leftover = leftover.max(tree.len() as u64);
            }
            for p in &tree {
                let _ = kill(pid(*p), Signal::SIGKILL);
            }
            std::thread::sleep(Duration::from_millis(10));
            continue;
        }
        let rss: u64 = tree.iter().map(|p| rss_kib(*p)).sum();
        sampled = sampled.max(rss);
        if killed.is_none() {
            if start.elapsed() >= lim.timeout {
                killed = Some(Killed::Timeout);
            } else if lim
                .cpu
                .is_some_and(|c| tree.iter().map(|p| cpu_secs(*p)).sum::<f64>() >= c.as_secs_f64())
            {
                killed = Some(Killed::CpuLimit);
            } else if rss > lim.cap_kib {
                killed = Some(Killed::MemoryCap);
            }
        }
        if killed.is_some() {
            // `main` is not reaped yet, so its group id is still its own.
            let _ = killpg(pid(main), Signal::SIGKILL);
            for p in &tree {
                let _ = kill(pid(*p), Signal::SIGKILL);
            }
            std::thread::sleep(Duration::from_millis(10));
        } else {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    // Nothing is left; make sure every zombie is gone before reading the usage.
    while !matches!(
        waitpid(Pid::from_raw(-1), Some(WaitPidFlag::WNOHANG)),
        Err(Errno::ECHILD) | Ok(WaitStatus::StillAlive)
    ) {}
    let usage = getrusage(UsageWho::RUSAGE_CHILDREN).context("getrusage")?;
    let (exit_code, signal) = match status {
        Some(WaitStatus::Exited(_, c)) => (Some(c), None),
        Some(WaitStatus::Signaled(_, s, _)) => (None, Some(s as i32)),
        _ => (None, None),
    };
    #[allow(
        clippy::cast_precision_loss,
        reason = "seconds and microseconds of a CPU time"
    )]
    let secs = |t: nix::sys::time::TimeVal| {
        // Darwin's microseconds field is i32; Linux's is i64.
        #[cfg(target_os = "macos")]
        let micros = f64::from(t.tv_usec());
        #[cfg(not(target_os = "macos"))]
        let micros = t.tv_usec() as f64;
        t.tv_sec() as f64 + micros / 1e6
    };
    Ok(Measured {
        killed,
        exit_code,
        signal,
        wall_s: wall.unwrap_or_else(|| start.elapsed()).as_secs_f64(),
        max_rss_kib: u64::try_from(usage.max_rss()).unwrap_or(0),
        cpu_s: secs(usage.user_time()) + secs(usage.system_time()),
        sampled_peak_kib: sampled,
        leftover,
    })
}

/// The hidden `bench corpus measure`: runs `argv` in a fresh process and writes the
/// [`Measured`] as JSON to `out`.
pub(crate) fn run(argv: &[String], log: &Path, out: &Path, lim: Limits) -> Result<()> {
    let (prog, rest) = argv.split_first().context("no command to measure")?;
    let mut cmd = Command::new(prog);
    cmd.args(rest);
    let m = measure_tree(cmd, log, lim)?;
    std::fs::write(out, serde_json::to_string(&m)?)
        .with_context(|| format!("cannot write {}", out.display()))
}

// These tests start real process trees. Each measures in its own test process (nextest), since
// the subreaper and the child rusage belong to the whole process.
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn unsupported_platform_does_not_start_or_create_a_log() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("started");
        let log = tmp.path().join("log");
        let mut cmd = Command::new("/usr/bin/touch");
        cmd.arg(&marker);
        let err = measure_tree(cmd, &log, lim(1, 1024)).unwrap_err();
        assert_eq!(err.to_string(), "process tree measurement requires Linux");
        assert!(!marker.exists());
        assert!(!log.exists());
    }

    #[cfg(target_os = "linux")]
    fn sh(script: &str) -> Command {
        let mut c = Command::new("bash");
        c.arg("-c").arg(script);
        c
    }

    fn lim(secs: u64, cap_kib: u64) -> Limits {
        Limits {
            timeout: Duration::from_secs(secs),
            cpu: None,
            cap_kib,
        }
    }

    #[cfg(target_os = "linux")]
    fn alive(p: u32) -> bool {
        Path::new(&format!("/proc/{p}")).exists()
    }

    #[cfg(target_os = "linux")]
    fn read_pid(path: &Path) -> u32 {
        for _ in 0..100 {
            if let Ok(t) = std::fs::read_to_string(path)
                && let Ok(p) = t.trim().parse()
            {
                return p;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("no pid in {}", path.display());
    }

    #[cfg(target_os = "linux")]
    fn pgid(p: u32) -> u32 {
        let stat = std::fs::read_to_string(format!("/proc/{p}/stat")).unwrap();
        let rest = &stat[stat.rfind(')').unwrap() + 1..];
        rest.split_whitespace().nth(2).unwrap().parse().unwrap()
    }

    #[test]
    fn the_parent_pid_is_read_after_the_name() {
        assert_eq!(parent_of_stat("12 (a b) S 7 12 12 0"), Some(7));
        assert_eq!(parent_of_stat("12 (x) y) R 1 2"), Some(1));
        assert_eq!(parent_of_stat("garbage"), None);
    }

    #[test]
    fn descendants_hold_the_whole_subtree_only() {
        let procs = [(1, 0), (10, 1), (11, 10), (12, 11), (20, 1), (13, 10)];
        assert_eq!(descendants(10, &procs), [11, 13, 12]);
        assert_eq!(descendants(20, &procs), [] as [u32; 0]);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_normal_exit_gives_its_code_and_a_peak() {
        let tmp = tempfile::tempdir().unwrap();
        let m = measure_tree(
            sh("echo hi; exit 3"),
            &tmp.path().join("log"),
            lim(30, u64::MAX),
        )
        .unwrap();
        assert_eq!(m.killed, None);
        assert_eq!(m.exit_code, Some(3));
        assert_eq!(m.signal, None);
        assert!(m.max_rss_kib > 0, "{m:?}");
        assert_eq!(
            std::fs::read_to_string(tmp.path().join("log")).unwrap(),
            "hi\n"
        );
    }

    // The rusage covers every child of the process, so each measurement has its own test.
    #[test]
    #[cfg(target_os = "linux")]
    fn cpu_time_counts_the_work_of_the_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let busy = measure_tree(
            sh("i=0; while [ $i -lt 300000 ]; do i=$((i+1)); done"),
            &tmp.path().join("log"),
            lim(60, u64::MAX),
        )
        .unwrap();
        assert!(busy.cpu_s > 0.05, "{busy:?}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_cpu_limit_kills_a_busy_tree_and_not_a_sleeping_one() {
        let tmp = tempfile::tempdir().unwrap();
        let limit = Limits {
            cpu: Some(Duration::from_secs(1)),
            ..lim(60, u64::MAX)
        };
        let busy = measure_tree(sh("while :; do :; done"), &tmp.path().join("log"), limit).unwrap();
        assert_eq!(busy.killed, Some(Killed::CpuLimit), "{busy:?}");
        assert!(busy.wall_s < 30.0 && busy.cpu_s >= 0.9, "{busy:?}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_cpu_limit_does_not_kill_a_waiting_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let limit = Limits {
            cpu: Some(Duration::from_secs(1)),
            ..lim(60, u64::MAX)
        };
        let idle = measure_tree(sh("sleep 3"), &tmp.path().join("log"), limit).unwrap();
        assert_eq!(idle.killed, None, "{idle:?}");
        assert_eq!(idle.exit_code, Some(0));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn cpu_secs_reads_the_four_times() {
        let me = std::process::id();
        // Spin until the process has used a tick of CPU time (10 ms).
        for _ in 0..200_000 {
            if cpu_secs(me) > 0.0 {
                break;
            }
            std::hint::black_box((0..100_000u64).sum::<u64>());
        }
        let t = cpu_secs(me);
        assert!(t > 0.0 && t < 10_000.0, "{t}");
        assert_eq!(cpu_secs(u32::MAX), 0.0);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn cpu_time_does_not_count_waiting() {
        let tmp = tempfile::tempdir().unwrap();
        let idle = measure_tree(sh("sleep 2"), &tmp.path().join("log"), lim(60, u64::MAX)).unwrap();
        assert!(
            idle.wall_s >= 2.0 && idle.cpu_s < idle.wall_s / 2.0,
            "{idle:?}"
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_child_killed_by_a_signal_is_reported_with_it() {
        let tmp = tempfile::tempdir().unwrap();
        let m = measure_tree(
            sh("kill -SEGV $$"),
            &tmp.path().join("log"),
            lim(30, u64::MAX),
        )
        .unwrap();
        assert_eq!(m.killed, None);
        assert_eq!(m.exit_code, None);
        assert_eq!(m.signal, Some(Signal::SIGSEGV as i32));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_timeout_kills_the_whole_tree_including_other_groups() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("pid");
        // `set -m` puts the background job in its own process group, like the slang worker.
        let script = format!("set -m; sleep 60 & echo $! > {}; wait", f.display());
        let m = measure_tree(sh(&script), &tmp.path().join("log"), lim(1, u64::MAX)).unwrap();
        let g = read_pid(&f);
        assert_eq!(m.killed, Some(Killed::Timeout));
        assert_eq!(m.signal, Some(Signal::SIGKILL as i32));
        assert!(m.wall_s < 10.0, "{m:?}");
        assert!(!alive(g), "grandchild {g} survived");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_grandchild_really_is_in_another_group() {
        // The control for the test above: without the harness the job has its own group.
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("pid");
        let mut c = sh(&format!(
            "set -m; sleep 5 & echo $! > {}; wait",
            f.display()
        ));
        let mut child = c.process_group(0).spawn().unwrap();
        let g = read_pid(&f);
        assert_ne!(pgid(g), child.id());
        let _ = kill(pid(g), Signal::SIGKILL);
        child.wait().unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_memory_cap_kills_the_tree() {
        let tmp = tempfile::tempdir().unwrap();
        let m = measure_tree(sh("sleep 60"), &tmp.path().join("log"), lim(30, 0)).unwrap();
        assert_eq!(m.killed, Some(Killed::MemoryCap));
        assert!(m.wall_s < 10.0, "{m:?}");
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn orphans_left_after_a_normal_exit_are_killed_and_reaped() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("pid");
        let script = format!("sleep 60 & echo $! > {}; exit 0", f.display());
        let m = measure_tree(sh(&script), &tmp.path().join("log"), lim(30, u64::MAX)).unwrap();
        let g = read_pid(&f);
        assert_eq!(m.killed, None);
        assert_eq!(m.exit_code, Some(0));
        assert_eq!(m.leftover, 1);
        assert!(!alive(g), "orphan {g} survived");
        assert!(m.wall_s < 10.0, "{m:?}");
    }
}
