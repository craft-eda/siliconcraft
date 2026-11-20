//! The cost of the replay of an RTL trace on the routed `ibex.minimal` (ignored: it needs the
//! plain netlist and an FST of the RTL simulation of `bench timing-correlate --design
//! ibex.minimal --rtl-trace`: `SC_REPLAY_NETLIST` is `.../rtl-trace/gate/netlist.v` and
//! `SC_REPLAY_TRACE` is `.../rtl-trace/loop_mem/trace.fst`; `SC_REPLAY_THREADS` is the thread
//! count, 8 by default, and `SC_REPLAY_WORDS` the words per net, the default of the replay
//! otherwise). Run alone, it prints wall time, CPU time, efficiency, the share of the time with at
//! most one thread busy, peak memory and the load average:
//! `cargo nextest run --release -p sc-replay --run-ignored only --no-capture measure_replay`.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::ignored_unit_patterns,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sc_db::Db;
use sc_kernel::run_at;
use sc_replay::{Params, replay};
use sc_wave::Wave;

use crate::common;

/// The user and system CPU seconds of this process, and its peak resident memory in MiB.
fn usage() -> (f64, f64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
    // Fields 14 and 15 of the line are utime and stime, in clock ticks of 10 ms.
    let cpu = (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0;
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let hwm = status
        .lines()
        .find_map(|l| l.strip_prefix("VmHWM:"))
        .and_then(|l| l.trim().strip_suffix("kB"))
        .map(|k| k.trim().parse::<f64>().unwrap() / 1024.0)
        .unwrap();
    (cpu, hwm)
}

/// Samples the run time of every thread of the process (but its own) every 2 ms, and counts the
/// samples in which at most one thread ran for more than half of the interval.
struct Sampler {
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<(u64, u64)>,
}

impl Sampler {
    fn start() -> Sampler {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            let me = std::fs::read_link("/proc/thread-self")
                .unwrap()
                .file_name()
                .unwrap()
                .to_owned();
            let read = || -> BTreeMap<String, u64> {
                let mut m = BTreeMap::new();
                for e in std::fs::read_dir("/proc/self/task").unwrap().flatten() {
                    if e.file_name() == me {
                        continue;
                    }
                    if let Ok(t) = std::fs::read_to_string(e.path().join("schedstat")) {
                        let ns = t
                            .split(' ')
                            .next()
                            .and_then(|x| x.parse().ok())
                            .unwrap_or(0);
                        m.insert(e.file_name().to_string_lossy().into_owned(), ns);
                    }
                }
                m
            };
            let (mut total, mut le1) = (0_u64, 0_u64);
            let mut before = read();
            let mut at = std::time::Instant::now();
            while !flag.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = read();
                let dt = at.elapsed().as_nanos() as u64;
                at = std::time::Instant::now();
                let busy = now
                    .iter()
                    .filter(|(k, v)| {
                        v.saturating_sub(before.get(*k).copied().unwrap_or(**v)) * 2 > dt
                    })
                    .count();
                total += 1;
                if busy <= 1 {
                    le1 += 1;
                }
                before = now;
            }
            (total, le1)
        });
        Sampler { stop, handle }
    }

    /// The share of samples with at most one busy thread.
    fn finish(self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        let (total, le1) = self.handle.join().unwrap();
        le1 as f64 / total.max(1) as f64
    }
}

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap()
        .split(' ')
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
}

#[test]
#[ignore = "needs the netlist and the trace of the rtl trace step"]
fn measure_replay_ibex() {
    let netlist = std::env::var("SC_REPLAY_NETLIST").expect("SC_REPLAY_NETLIST");
    let trace = std::env::var("SC_REPLAY_TRACE").expect("SC_REPLAY_TRACE");
    let threads: usize = std::env::var("SC_REPLAY_THREADS").map_or(8, |v| v.parse().unwrap());
    let words: Option<usize> = std::env::var("SC_REPLAY_WORDS")
        .ok()
        .map(|v| v.parse().unwrap());
    let text = std::fs::read(&netlist).unwrap();
    let (parsed, _) = sc_verilog::read::read(&text, "netlist.v").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[parsed], Some("ibex_minimal_synth"), &mut t).unwrap();
    let _ = t.commit("t");
    let snap = db.snapshot();
    let wave = Wave::open(&trace).unwrap();
    let mut p = Params::new("ibex_tb/dut", "clk_i");
    p.words = words;
    for round in 0..3 {
        let (cpu0, _) = usage();
        let load0 = load();
        let sampler = Sampler::start();
        let start = std::time::Instant::now();
        let r = run_at(threads, || { let nl = sc_replay::Netlist::new(&snap.design).unwrap(); replay(&nl, &wave, &p).unwrap() }).unwrap();
        let wall = start.elapsed().as_secs_f64();
        let one_busy = sampler.finish();
        let (cpu1, hwm) = usage();
        let cpu = cpu1 - cpu0;
        println!(
            "replay threads {threads} round {round}: wall {wall:.3} s, cpu {cpu:.3} s, \
             efficiency {:.2}, at most one thread busy {:.0} percent of the time, peak RSS \
             {hwm:.0} MiB, cycles {}, words {}, nodes {}, load before {load0}",
            cpu / (wall * threads as f64),
            100.0 * one_busy,
            r.cycles,
            r.words,
            r.plan.graph.len()
        );
    }
}
