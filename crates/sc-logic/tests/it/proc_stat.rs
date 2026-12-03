//! What the timing tests read from `/proc`: the CPU time of a thread (`schedstat`, nanoseconds on
//! the CPU and waiting on a run queue) and the resident set (`VmRSS`, peak `VmHWM`). Used by
//! `network_time` and `strash_time`, the ignored measurements.

#![allow(dead_code, reason = "each measurement uses some of them")]

use std::collections::BTreeMap;

/// The CPU seconds of the calling thread.
pub fn thread_cpu() -> f64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|s| s.split_whitespace().next()?.parse::<f64>().ok())
        .map_or(0.0, |ns| ns / 1e9)
}

/// A field of `/proc/self/status` in kB.
pub fn status_kb(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with(field))?
                .split_whitespace()
                .nth(1)?
                .parse()
                .ok()
        })
        .unwrap_or(0)
}

/// Resets the peak resident memory mark (`VmHWM`) to the current resident memory.
pub fn reset_peak() {
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

/// The nanoseconds on a CPU of each thread of the process (`schedstat` field 1), by thread id.
pub fn task_ns() -> BTreeMap<String, u64> {
    let mut v = BTreeMap::new();
    if let Ok(d) = std::fs::read_dir("/proc/self/task") {
        for e in d.flatten() {
            let t = e.file_name().to_string_lossy().into_owned();
            let ns = std::fs::read_to_string(e.path().join("schedstat"))
                .ok()
                .and_then(|s| s.split_whitespace().next()?.parse().ok());
            if let Some(ns) = ns {
                v.insert(t, ns);
            }
        }
    }
    v
}

/// The sum over the threads of the time spent waiting on a run queue (`schedstat` field 2).
pub fn wait_ns() -> u64 {
    let mut sum = 0;
    if let Ok(d) = std::fs::read_dir("/proc/self/task") {
        for e in d.flatten() {
            if let Some(ns) = std::fs::read_to_string(e.path().join("schedstat"))
                .ok()
                .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            {
                sum += ns;
            }
        }
    }
    sum
}
