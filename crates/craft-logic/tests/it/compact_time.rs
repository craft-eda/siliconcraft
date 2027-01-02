//! The commit with a compaction after a structural hashing, on a real body (ignored, release, a
//! measurement).
//!
//! One module made of the optimisation jobs (AIGER files, `SC_JOBS_DIR`) of a real design,
//! `SC_COMPACT_COPIES` copies of the set (default 2) that share their inputs, so that the hashing
//! merges the copies and leaves dead rows. The value is shared: the caller keeps the built value
//! and each run works on a clone of it, as a pass works on a value that the runner keeps for
//! its undo. Each run opens the session, runs both passes of the hashing and then times
//! `BitBody::commit_compact_with` on `SC_COMPACT_THREADS` (default `1,8,16`) threads, with the
//! timer, the CPU count and the peak resident set read inside the pool, after it has started.
//! Printed for each count (the median of `SC_COMPACT_REPS` runs, default 5): the rows before
//! and after, wall time, CPU time, the efficiency (CPU over wall times threads), the share of
//! the 2 ms windows with a busy thread in which exactly one was busy, the peak resident set
//! above the start of the commit, and the load average of the box. The CPU time is the sum of
//! the nanoseconds of `/proc/self/task/*/schedstat` of the threads over the commit, the
//! sampler left out.
//!
//! `SC_JOBS_DIR=<folder of .aig files> cargo nextest run --release -p craft-logic --run-ignored only
//! --no-capture compact_after_strash`

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::print_stderr,
    clippy::many_single_char_names,
    clippy::disallowed_methods,
    reason = "a measurement harness, run by hand"
)]

use std::sync::atomic::{AtomicBool, Ordering};

use craft_bit::{BModuleId, BitBody, BitIr, Lit, NodeId};
use craft_logic::{KernelPar, StrashFaults, StrashOpts};

use super::proc_stat::{reset_peak, status_kb, task_ns};

fn jobs() -> Vec<craft_bit::aiger::Aig> {
    let dir = std::env::var("SC_JOBS_DIR").expect("SC_JOBS_DIR names the folder of the jobs");
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "aig"))
        .collect();
    names.sort();
    names
        .iter()
        .map(|p| craft_bit::aiger::read(&std::fs::read(p).unwrap(), "job").unwrap())
        .collect()
}

/// One module with the logic of every job, `copies` times over the same inputs; a quarter of the
/// outputs are left out, so their cones are unread and the module has dead gates once they are
/// removed.
fn build(aigs: &[craft_bit::aiger::Aig], copies: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("body");
    let mut inputs: Vec<Vec<Lit>> = Vec::new();
    let (mut next_out, mut next_in, mut k) = (0u32, 0u32, 0usize);
    for c in 0..copies {
        for (ja, a) in aigs.iter().enumerate() {
            let a = if a.is_binary_order() {
                a.clone()
            } else {
                a.reencode()
            };
            if c == 0 {
                let v = (0..a.inputs.len())
                    .map(|_| {
                        next_in += 1;
                        ir.add_input(m, "i", next_in - 1).unwrap()
                    })
                    .collect();
                inputs.push(v);
            }
            let mut lits = vec![Lit::FALSE; 1 + a.inputs.len() + a.ands.len()];
            let resolve =
                |lits: &[Lit], x: u32| Lit::from_raw(lits[(x >> 1) as usize].raw() ^ (x & 1));
            lits[1..=a.inputs.len()].copy_from_slice(&inputs[ja]);
            let first = a.inputs.len() + 1;
            for (j, g) in a.ands.iter().enumerate() {
                let (x, y) = (resolve(&lits, g.rhs0), resolve(&lits, g.rhs1));
                lits[first + j] = ir.and(m, x, y, None).unwrap();
            }
            for o in &a.outputs {
                k += 1;
                if k % 4 != 0 {
                    ir.add_output(m, "o", next_out, resolve(&lits, *o)).unwrap();
                    next_out += 1;
                }
            }
        }
    }
    let unread = ir.unread_nodes().unwrap();
    ir.kill_nodes(&unread).unwrap();
    (ir, m)
}

fn live(ir: &BitIr) -> u32 {
    (0..ir.node_count())
        .filter(|&n| ir.is_alive(NodeId::new(n)))
        .count() as u32
}

#[test]
#[ignore = "a measurement, run by hand"]
fn compact_after_strash() {
    let env = |k: &str| std::env::var(k).ok();
    let copies: usize = env("SC_COMPACT_COPIES")
        .and_then(|s| s.parse().ok())
        .unwrap_or(2);
    let threads: Vec<usize> = env("SC_COMPACT_THREADS")
        .unwrap_or_else(|| "1,8,16".into())
        .split(',')
        .filter_map(|s| s.parse().ok())
        .collect();
    let reps: usize = env("SC_COMPACT_REPS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(5);
    let aigs = jobs();
    let (base, m) = build(&aigs, copies);
    eprintln!("built: {} rows ({} live)", base.node_count(), live(&base));
    let mut reference: Option<BitIr> = None;
    for t in threads {
        let mut rows: Vec<Row> = (0..reps).map(|_| one(&base, m, t)).collect();
        rows.sort_by(|a, b| a.wall.total_cmp(&b.wall));
        let r = &rows[reps / 2];
        let active: u32 = r.hist[1..].iter().sum();
        eprintln!(
            "threads {t}: rows {} -> {} (live {}), dropped {} moved {} dead left {}, wall {:.1} ms (min {:.1} max {:.1}), cpu {:.1} ms, efficiency {:.3}, one-thread share {:.3}, peak above start {} MB, load {}",
            r.before,
            r.out.node_count(),
            live(&r.out),
            r.dropped,
            r.moved,
            r.dead_left,
            r.wall * 1e3,
            rows[0].wall * 1e3,
            rows[reps - 1].wall * 1e3,
            r.cpu * 1e3,
            r.cpu / (r.wall * t as f64),
            f64::from(r.hist[1]) / f64::from(active.max(1)),
            r.peak_kb / 1024,
            r.load
        );
        match &reference {
            None => reference = Some(r.out.clone()),
            Some(x) => assert!(x.content_eq(&r.out), "the same value at {t} threads"),
        }
    }
}

struct Row {
    wall: f64,
    cpu: f64,
    hist: Vec<u32>,
    peak_kb: u64,
    before: u32,
    dropped: u32,
    moved: u32,
    dead_left: u32,
    load: String,
    out: BitIr,
}

/// One run on `t` threads: the session and the hashing on a clone of `base` (which the caller
/// keeps, so the chunks are shared), then the timed commit with the compaction.
fn one(base: &BitIr, m: BModuleId, t: usize) -> Row {
    let mut c = base.clone();
    let before = c.node_count();
    let on = AtomicBool::new(false);
    let stop = AtomicBool::new(false);
    let me = std::sync::Mutex::new(String::new());
    let (wall, cpu, peak_kb, map, hist) = std::thread::scope(|sc| {
        let sampler = sc.spawn(|| {
            let id = std::fs::read_link("/proc/thread-self")
                .ok()
                .and_then(|p| p.file_name().map(|s| s.to_string_lossy().into_owned()))
                .unwrap_or_default();
            me.lock().unwrap().clone_from(&id);
            let mut hist = vec![0u32; 65];
            let mut last = task_ns();
            while !stop.load(Ordering::Relaxed) {
                std::thread::sleep(std::time::Duration::from_millis(2));
                let now = task_ns();
                if on.load(Ordering::Relaxed) {
                    let busy = now
                        .iter()
                        .filter(|(i, ns)| **i != id && last.get(*i).is_some_and(|o| *ns > o))
                        .count();
                    hist[busy.min(64)] += 1;
                }
                last = now;
            }
            hist
        });
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (wall, cpu, peak_kb, map) = craft_kernel::run_at(t, || {
            let mut body = BitBody::open_counts(&mut c, m, &KernelPar).unwrap().0;
            let opts = StrashOpts::default();
            let faults = StrashFaults::default();
            let (_, held) =
                craft_logic::strash_pass1_held(&mut body, &KernelPar, opts, faults).unwrap();
            craft_logic::strash_pass2_with(&mut body, &KernelPar, opts, faults, &held).unwrap();
            // the timed part, inside the pool
            let sampler_id = me.lock().unwrap().clone();
            let rss0 = status_kb("VmRSS:");
            reset_peak();
            let cpu0 = task_ns();
            let t0 = std::time::Instant::now();
            on.store(true, Ordering::Relaxed);
            let (_, _, map) = body.commit_compact_with(&KernelPar).unwrap();
            let wall = t0.elapsed().as_secs_f64();
            on.store(false, Ordering::Relaxed);
            let cpu: u64 = task_ns()
                .iter()
                .filter(|(i, _)| **i != sampler_id)
                .map(|(i, ns)| ns.saturating_sub(cpu0.get(i).copied().unwrap_or(0)))
                .sum();
            let peak = status_kb("VmHWM:").saturating_sub(rss0);
            (wall, cpu as f64 / 1e9, peak, map)
        })
        .expect("a pool");
        stop.store(true, Ordering::Relaxed);
        (wall, cpu, peak_kb, map, sampler.join().unwrap())
    });
    Row {
        wall,
        cpu,
        hist,
        peak_kb,
        before,
        dropped: map.dropped(),
        moved: map.moved(),
        dead_left: map.dead_left(),
        load: std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim()
            .to_owned(),
        out: c,
    }
}
