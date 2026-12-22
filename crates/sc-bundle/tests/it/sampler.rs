//! The probes of the measurements, from `/proc` (Linux): the CPU time of the process and a
//! sampler of its running threads. The measurements of `sc-blocks` include this file too, so
//! there is one sampler.

/// The CPU time of this process in clock ticks (user plus system), from `/proc/self/stat`.
pub(crate) fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("/proc/self/stat");
    // The fields after the command name, which ends with the last `)`.
    let rest = &stat[stat.rfind(')').expect("stat") + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
    // utime and stime are fields 14 and 15 of the line, 12 and 13 after the name.
    f[11].parse::<u64>().unwrap() + f[12].parse::<u64>().unwrap()
}

/// The tasks of this process in state `R` (running), the calling thread left out.
fn running_tasks(me: &str) -> usize {
    let Ok(dir) = std::fs::read_dir("/proc/self/task") else {
        return 0;
    };
    dir.filter_map(Result::ok)
        .filter(|e| e.file_name().to_str() != Some(me))
        .filter(|e| {
            std::fs::read_to_string(e.path().join("stat")).is_ok_and(|st| {
                st.rfind(')')
                    .is_some_and(|k| st[k + 1..].trim_start().starts_with('R'))
            })
        })
        .count()
}

/// Samples the running tasks every millisecond until `stop`; returns the samples with exactly
/// one task running and all samples with at least one.
pub(crate) fn sample(stop: &std::sync::atomic::AtomicBool) -> (u64, u64) {
    let me = std::fs::read_link("/proc/thread-self")
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let (mut one, mut busy) = (0u64, 0u64);
    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
        match running_tasks(&me) {
            0 => {}
            1 => {
                one += 1;
                busy += 1;
            }
            _ => busy += 1,
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    (one, busy)
}
