//! The cost of the simulation of a cut on fixed generated Bit IR modules (ignored: a measurement, Linux only;
//! it prints wall time per call, CPU time, peak memory and the load average).
//!
//! Run each test alone: `cargo nextest run --release -p sc-check --lib --run-ignored only
//! --no-capture measure_`. The file runs on a checkout without the shared kernel too (the block
//! between the `KERNEL` markers is left out there), so the numbers of two trees can be compared
//! back to back. `SC_CHECK_THREADS` sets the parallel thread count (16).
//! No large Bit IR is checked in (the largest corpus file, `bench/reference/logic/dp-probe.aig`,
//! has 2912 ANDs), so the modules are generated from a fixed seed.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use std::sync::Arc;

use sc_bit::{BModuleId, BitIr, Lit};
use sc_kernel::run_at;

use crate::cut::comb_cut;
use crate::index::LocalIndex;
use crate::patterns::patterns;
use crate::sim::{check_cut, simulate_in};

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

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

/// `inputs` inputs, then levels of `width` AND and XOR gates, each reading the two levels before
/// it (or, with `width` 1, the `back` nodes before it), the last level as outputs.
fn module(inputs: usize, width: usize, levels: usize, back: usize) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut rng = Rng(1432);
    let mut all: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "x", i as u32).unwrap())
        .collect();
    let mut start = 0;
    for _ in 0..levels {
        let prev = start;
        start = all.len();
        for _ in 0..width {
            let (lo, hi) = if width == 1 {
                (all.len().saturating_sub(back), all.len())
            } else {
                (prev, start)
            };
            let pick = |rng: &mut Rng| {
                let l = all[lo + rng.below(hi - lo)];
                if rng.next() & 1 == 1 { l.not() } else { l }
            };
            let (a, b) = (pick(&mut rng), pick(&mut rng));
            let g = if rng.below(4) == 0 {
                ir.xor(m, a, b, None).unwrap()
            } else {
                ir.and(m, a, b, None).unwrap()
            };
            all.push(g);
        }
    }
    for (i, l) in all[start..].iter().take(64).enumerate() {
        ir.add_output(m, "y", i as u32, *l).unwrap();
    }
    (ir, m)
}

/// A hash of every word of every node, so that two trees are compared on all values.
fn digest(ir: &BitIr, m: BModuleId, v: &crate::sim::Values) -> u64 {
    let mut sum = 0u64;
    for (i, n) in ir.nodes_of(m).iter().enumerate() {
        if let Some(r) = v.node(*n) {
            sum = sum.rotate_left(5) ^ r.iter().fold(i as u64, |a, &x| a.wrapping_mul(31) ^ x);
        }
    }
    sum
}

fn report(
    label: &str,
    what: &str,
    (nodes, words, threads, calls): (usize, u32, usize, usize),
    (t0, wall): ((f64, String), f64),
    sum: u64,
) {
    let (cpu1, hwm) = usage();
    println!(
        "{label} {what} nodes {nodes} words {words} threads {threads}: wall {:.3} ms/call, cpu {:.3} s \
         total, peak RSS {hwm:.0} MiB, check {sum:016x}, load before {}",
        1e3 * wall / calls as f64,
        cpu1 - t0.0,
        t0.1,
    );
}

/// Runs the simulation `calls` times at `threads` threads: `simulate_in` as the checks call it
/// the first time (graph and values), and, with the kernel, the run alone on a graph built once
/// (what a replay of counterexamples costs). The hash of the values is taken once, after the
/// timed calls.
fn run(label: &str, (ir, m): &(BitIr, BModuleId), words: u32, calls: usize, threads: usize) {
    let cut = comb_cut(ir, *m);
    let pats = patterns(1, u32::try_from(cut.inputs.len()).unwrap(), words);
    let nodes = ir.nodes_of(*m).len();
    let ix = Arc::new(LocalIndex::new(ir, *m));
    let order = check_cut(ir, &ix, &cut, &pats).unwrap();
    let t0 = (usage().0, load());
    let (wall, v) = run_at(threads, || {
        let mut wall = 0.0;
        let mut last = None;
        for _ in 0..calls {
            let t = std::time::Instant::now();
            last = Some(simulate_in(ir, &ix, &order, &cut, &pats).unwrap());
            wall += t.elapsed().as_secs_f64();
        }
        (wall, last.unwrap())
    })
    .unwrap();
    report(
        label,
        "build+run",
        (nodes, words, threads, calls),
        (t0, wall),
        digest(ir, *m, &v),
    );
    // KERNEL begin
    let g = crate::sim::SimGraph::new(&ix, ir, &order, &cut).unwrap();
    let t0 = (usage().0, load());
    let (wall, v) = run_at(threads, || {
        let mut wall = 0.0;
        let mut last = None;
        for _ in 0..calls {
            let t = std::time::Instant::now();
            last = Some(g.run(&pats).unwrap());
            wall += t.elapsed().as_secs_f64();
        }
        (wall, last.unwrap())
    })
    .unwrap();
    report(
        label,
        "run only",
        (nodes, words, threads, calls),
        (t0, wall),
        digest(ir, *m, &v),
    );
    let t0 = (usage().0, load());
    let t = std::time::Instant::now();
    for _ in 0..calls {
        std::hint::black_box(crate::sim::SimGraph::new(&ix, ir, &order, &cut).unwrap());
    }
    report(
        label,
        "build only",
        (nodes, words, 1, calls),
        (t0, t.elapsed().as_secs_f64()),
        0,
    );
    // KERNEL end
}

fn threads() -> usize {
    std::env::var("SC_CHECK_THREADS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(16)
}

#[test]
#[ignore = "a measurement"]
fn measure_simulate() {
    // A million gates in 50 levels of 20000 (broad), the same size as one deep chain, and a
    // small module that the counterexample replay runs one word at a time.
    let broad = module(256, 20_000, 50, 0);
    let deep = module(256, 1, 1_000_000, 6);
    let small = module(64, 1, 5_000, 6);
    for round in 0..2 {
        for t in [1, threads()] {
            println!("-- round {round}");
            run("broad", &broad, 16, 3, t);
            run("broad", &broad, 1, 20, t);
            run("deep", &deep, 16, 3, t);
            run("deep", &deep, 1, 20, t);
            run("small", &small, 16, 2000, t);
            run("small", &small, 1, 5000, t);
        }
    }
}
