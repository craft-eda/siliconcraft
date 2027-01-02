//! CPU time of a live process tree, read from `/proc`.

use std::fs;

/// Clock ticks per second of the `/proc` times; fixed by the Linux user interface.
const TICKS: f64 = 100.0;

/// The fields of `/proc/PID/stat` that the tree walk needs.
pub(crate) struct Stat {
    pub(crate) comm: String,
    /// User and system time of the process and of its children that ended, in ticks.
    pub(crate) ticks: u64,
}

/// Reads the text of a stat file.
pub(crate) fn parse_stat(text: &str) -> Option<Stat> {
    let (open, close) = (text.find('(')?, text.rfind(')')?);
    let comm = text.get(open + 1..close)?.to_owned();
    let f: Vec<&str> = text.get(close + 1..)?.split_ascii_whitespace().collect();
    let t = |i: usize| f.get(i)?.parse::<u64>().ok();
    Some(Stat {
        comm,
        ticks: t(11)? + t(12)? + t(13)? + t(14)?,
    })
}

/// The threads of a process.
fn threads(pid: u32) -> std::io::Result<fs::ReadDir> {
    fs::read_dir(format!("/proc/{pid}/task"))
}

fn children(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(tasks) = threads(pid) else {
        return out;
    };
    for t in tasks.flatten() {
        if let Ok(s) = fs::read_to_string(t.path().join("children")) {
            out.extend(
                s.split_ascii_whitespace()
                    .filter_map(|x| x.parse::<u32>().ok()),
            );
        }
    }
    out
}

/// The ticks of the live threads of `pid` other than its main thread whose name contains `skip`.
fn skipped_ticks(pid: u32, skip: &str) -> u64 {
    let Ok(tasks) = threads(pid) else {
        return 0;
    };
    tasks
        .flatten()
        .filter(|t| t.file_name().to_str().and_then(|n| n.parse().ok()) != Some(pid))
        .filter_map(|t| fs::read_to_string(t.path().join("stat")).ok())
        .filter_map(|t| parse_stat(&t))
        .filter(|s| s.comm.contains(skip))
        .map(|s| s.ticks)
        .sum()
}

/// CPU seconds of the process `root`, its live descendants and every child that they have
/// waited for, except the processes whose name contains `skip` and what is below them, and the
/// live threads whose name contains `skip`.
pub(crate) fn tree_cpu(root: u32, skip: Option<&str>) -> f64 {
    let (mut total, mut stack) = (0u64, vec![root]);
    while let Some(pid) = stack.pop() {
        let Some(s) = fs::read_to_string(format!("/proc/{pid}/stat"))
            .ok()
            .and_then(|t| parse_stat(&t))
        else {
            continue;
        };
        if skip.is_some_and(|k| s.comm.contains(k)) {
            continue;
        }
        total += s.ticks;
        if let Some(k) = skip {
            total = total.saturating_sub(skipped_ticks(pid, k));
        }
        stack.extend(children(pid));
    }
    total as f64 / TICKS
}

/// The one-minute load average.
pub(crate) fn load() -> String {
    fs::read_to_string("/proc/loadavg")
        .ok()
        .and_then(|s| s.split_ascii_whitespace().next().map(str::to_owned))
        .unwrap_or_else(|| "?".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_with_spaces_and_brackets_is_read() {
        let s =
            parse_stat("12 (a) b (c) S 1 12 12 0 -1 4194304 10 20 0 0 300 40 5 6 20 0 1 0 1 1 1")
                .expect("parsed");
        assert_eq!(s.comm, "a) b (c");
        assert_eq!(s.ticks, 300 + 40 + 5 + 6);
    }

    /// CPU seconds of the calling thread.
    fn own_cpu() -> f64 {
        use nix::time::{ClockId, clock_gettime};
        let t = clock_gettime(ClockId::CLOCK_THREAD_CPUTIME_ID).expect("clock");
        t.tv_sec() as f64 + t.tv_nsec() as f64 * 1e-9
    }

    // The threads work until they have used their CPU time, however long a loaded host takes for
    // it, and stay alive until the counters are read.
    #[test]
    fn a_thread_with_the_name_is_left_out_and_the_others_are_not() {
        let (ready, used) = std::sync::mpsc::channel();
        let spin = |name: &str| {
            let ready = ready.clone();
            let (stop, stopped) = std::sync::mpsc::channel::<()>();
            let thread = std::thread::Builder::new()
                .name(name.to_owned())
                .spawn(move || {
                    while own_cpu() < 0.4 {
                        std::hint::spin_loop();
                    }
                    ready.send(()).expect("the test waits");
                    let _ = stopped.recv();
                })
                .expect("thread");
            (stop, thread)
        };
        let threads = [spin("skip-me"), spin("count-me")];
        for _ in &threads {
            used.recv().expect("a thread has used its time");
        }
        let me = std::process::id();
        let (all, left) = (tree_cpu(me, None), tree_cpu(me, Some("skip-me")));
        for (stop, thread) in threads {
            drop(stop);
            thread.join().expect("join");
        }
        assert!(all - left > 0.3, "{all} {left}");
        assert!(left > 0.3, "{left}");
    }

    #[test]
    fn a_running_process_has_cpu_time_and_a_skipped_one_has_none() {
        let mut c = std::process::Command::new("sh")
            .args(["-c", "while :; do :; done"])
            .spawn()
            .expect("sh");
        while tree_cpu(c.id(), None) <= 0.1 && c.try_wait().expect("wait").is_none() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let (all, none) = (tree_cpu(c.id(), None), tree_cpu(c.id(), Some("sh")));
        c.kill().expect("kill");
        c.wait().expect("wait");
        assert!(all > 0.1, "{all}");
        assert!(none.abs() < f64::EPSILON, "{none}");
    }
}
