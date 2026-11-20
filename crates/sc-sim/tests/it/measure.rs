//! The cost of the kernel on a generated levelled graph of library-cell-like truth tables
//! (ignored: a measurement, Linux only; it prints wall time, CPU time, parallel efficiency, the
//! share of time with at most one busy thread, peak memory and the load average).
//!
//! Run each test alone: `cargo nextest run --release -p sc-sim --run-ignored only --no-capture
//! measure_`. Knobs: `SC_SIM_NODES` (gates, 400000), `SC_SIM_WIDTH` (gates per level, 4000),
//! `SC_SIM_CYCLES` (cycles per run, 65536), `SC_SIM_THREADS` (the parallel thread count, 16).
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::ignored_unit_patterns,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use sc_kernel::run_at;
use sc_sim::{Builder, Counts, Dispatch, Edge, Graph, Values, set_dispatch};

use crate::common::Rng;

fn env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}

/// The user and system CPU seconds of this process, and its peak resident memory in MiB.
fn usage() -> (f64, f64) {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let rest = &stat[stat.rfind(')').unwrap() + 2..];
    let f: Vec<&str> = rest.split(' ').collect();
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

fn load() -> String {
    std::fs::read_to_string("/proc/loadavg")
        .unwrap()
        .split(' ')
        .take(3)
        .collect::<Vec<_>>()
        .join(" ")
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
                        let ns = t.split(' ').next().and_then(|x| x.parse().ok()).unwrap_or(0);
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
                    .filter(|(k, v)| v.saturating_sub(before.get(*k).copied().unwrap_or(**v)) * 2 > dt)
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

    fn finish(self) -> f64 {
        self.stop.store(true, Ordering::Relaxed);
        let (total, le1) = self.handle.join().unwrap();
        le1 as f64 / total.max(1) as f64
    }
}

/// A levelled graph of tables with 1 to 5 inputs (weighted like a library: mostly 2 to 4), fed
/// by `width` inputs, `levels` levels of `width` gates, each reading the level before or the
/// one before that.
fn cell_graph(width: usize, levels: usize) -> (Graph, Vec<usize>) {
    let mut rng = Rng(1432);
    let mut b = Builder::new();
    let mut prev: Vec<Vec<sc_sim::Id>> = Vec::new();
    let mut inputs = Vec::new();
    let first: Vec<_> = (0..width).map(|_| b.input().unwrap()).collect();
    prev.push(first.clone());
    for l in 1..=levels {
        let mut row = Vec::with_capacity(width);
        for _ in 0..width {
            let k = [1, 2, 2, 2, 3, 3, 3, 4, 4, 5][rng.below(10)];
            let fan: Vec<Edge> = (0..k)
                .map(|i| {
                    let src = &prev[prev.len() - 1 - if i == 0 { 0 } else { rng.below(prev.len().min(2)) }];
                    Edge::new(src[rng.below(width)], false)
                })
                .collect();
            row.push(b.table(rng.next(), &fan).unwrap());
        }
        prev.push(row);
        let _ = l;
    }
    let g = b.build();
    for id in &first {
        inputs.push(g.slot(*id));
    }
    (g, inputs)
}

/// Lanes as cycles: `cycles` cycles in blocks of `64 w`, inputs filled with random words, the
/// graph evaluated, every row counted. Returns (wall seconds, cpu seconds).
fn run_blocks(g: &Graph, inputs: &[usize], w: usize, cycles: usize, threads: usize, label: &str) {
    let blocks = cycles.div_ceil(64 * w);
    let (cpu0, _) = usage();
    let load0 = load();
    let sampler = Sampler::start();
    let start = std::time::Instant::now();
    let (t_eval, t_count, t_fill) = run_at(threads, || {
        let mut vals = Values::new(g, w).unwrap();
        let mut counts = Counts::new(g.len());
        let mut rng = Rng(7);
        let (mut te, mut tc, mut tf) = (0.0, 0.0, 0.0);
        for _ in 0..blocks {
            let t = std::time::Instant::now();
            for &s in inputs {
                for x in vals.row_mut(s) {
                    *x = rng.next();
                }
            }
            tf += t.elapsed().as_secs_f64();
            let t = std::time::Instant::now();
            g.evaluate(&mut vals);
            te += t.elapsed().as_secs_f64();
            let t = std::time::Instant::now();
            counts.add(&vals, w * 64);
            tc += t.elapsed().as_secs_f64();
        }
        let sum: u64 = (0..counts.len()).map(|i| counts.row(i).toggles).sum();
        println!("  checksum of toggles {sum}");
        (te, tc, tf)
    })
    .unwrap();
    let wall = start.elapsed().as_secs_f64();
    let one_busy = sampler.finish();
    let (cpu1, hwm) = usage();
    let cpu = cpu1 - cpu0;
    println!(
        "{label} w {w} threads {threads}: wall {wall:.3} s (eval {t_eval:.3} count {t_count:.3} \
         fill {t_fill:.3}), cpu {cpu:.3} s, efficiency {:.2}, at most one thread busy {:.0} \
         percent, peak RSS {hwm:.0} MiB, nodes {}, levels {}, blocks {blocks}, load before {load0}",
        cpu / (wall * threads as f64),
        100.0 * one_busy,
        g.len(),
        g.depth(),
    );
}

fn graph() -> (Graph, Vec<usize>) {
    let width = env("SC_SIM_WIDTH", 4000);
    let nodes = env("SC_SIM_NODES", 400_000);
    cell_graph(width, nodes / width)
}

/// `W` = 1, 4, 8, 16 at 1 and N threads, with the dispatch of `SC_SIM_DISPATCH`.
#[test]
#[ignore = "a measurement"]
fn measure_w() {
    let (g, inputs) = graph();
    let n = env("SC_SIM_THREADS", 16);
    set_dispatch(match std::env::var("SC_SIM_DISPATCH").as_deref() {
        Ok("multiversion") => Dispatch::Multiversion,
        Ok("pulp") => Dispatch::Pulp,
        _ => Dispatch::Plain,
    });
    let cycles = env("SC_SIM_CYCLES", 65_536);
    for w in [1, 4, 8, 16] {
        for t in [1, n] {
            run_blocks(&g, &inputs, w, cycles, t, "w");
        }
    }
}

/// The three dispatch candidates at `W` = 8 (and 16) at 1 and N threads.
#[test]
#[ignore = "a measurement"]
fn measure_dispatch() {
    let (g, inputs) = graph();
    let n = env("SC_SIM_THREADS", 16);
    let cycles = env("SC_SIM_CYCLES", 65_536);
    for round in 0..2 {
        for (d, name) in [
            (Dispatch::Plain, "plain"),
            (Dispatch::Multiversion, "multiversion"),
            (Dispatch::Pulp, "pulp"),
        ] {
            set_dispatch(d);
            for w in [4, 16] {
                for t in [1, n] {
                    run_blocks(&g, &inputs, w, cycles, t, &format!("{name} round {round}"));
                }
            }
        }
    }
}
