//! The cost of a whole `check_comb` on generated pairs, and of `simulate` on generated modules
//! (ignored: measurements, Linux only). Run each alone: `cargo nextest run --release -p sc-check
//! --run-ignored only --no-capture measure_check` and `... measure_simulate`. Both use the
//! public API only, so the file runs unchanged on any checkout and two trees can be compared back
//! to back. `SC_CHECK_NODES` sets the gates of a module (4000). `measure_simulate` takes the
//! cases from `SC_CHECK_CASE` (all) and the thread count from `SC_CHECK_THREADS` (16); run one case
//! and one thread count per process for its own peak memory.
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use craft_bit::{BModuleId, BitIr, Lit};
use craft_kernel::{Job, run_at};
use craft_sat::{BatSolver, Budget};
use sc_check::{CheckOpts, Pairs, check_comb, comb_cut, id_key, pair, patterns, simulate};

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

/// A random AND and XOR circuit over `inputs` inputs of `gates` gates, 16 outputs from the last
/// ones. With `rewrite`, every other AND `a & b` is built as `a ^ (a & !b)`, which is the same
/// function with other structure, so that hashing does not merge it and the sweep has to prove
/// it. With `flip`, output 0 is complemented (a planted difference).
fn circuit(inputs: usize, gates: usize, rewrite: bool, flip: bool) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("m");
    let mut rng = Rng(77);
    let mut all: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "x", i as u32).unwrap())
        .collect();
    for _ in 0..gates {
        let lo = all.len().saturating_sub(300);
        let mut pick = || {
            let l = all[lo + rng.below(all.len() - lo)];
            if rng.next() & 1 == 1 { l.not() } else { l }
        };
        let (a, b) = (pick(), pick());
        let kind = rng.below(4);
        let g = if kind == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else if rewrite && kind == 1 {
            let t = ir.and(m, a, b.not(), None).unwrap();
            ir.xor(m, a, t, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        all.push(g);
    }
    let n = all.len();
    for (i, l) in all[n - 16..].iter().enumerate() {
        let l = if flip && i == 0 { l.not() } else { *l };
        ir.add_output(m, "y", i as u32, l).unwrap();
    }
    (ir, m)
}

fn pairs(a: &(BitIr, BModuleId), b: &(BitIr, BModuleId)) -> Pairs {
    pair(
        &comb_cut(&a.0, a.1),
        &comb_cut(&b.0, b.1),
        &id_key(&a.0),
        &id_key(&b.0),
    )
    .unwrap()
}

fn cpu() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let f: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
    (f[11].parse::<f64>().unwrap() + f[12].parse::<f64>().unwrap()) / 100.0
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
#[ignore = "a measurement"]
fn measure_check() {
    let gates: usize = std::env::var("SC_CHECK_NODES")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(4000);
    let a = circuit(64, gates, false, false);
    let b = circuit(64, gates, true, false);
    let c = circuit(64, gates, true, true);
    let opts = CheckOpts {
        sim_words: 16,
        budget: Budget::conflicts(100_000),
        escalation: 0,
        members: 8,
        local: true,
        seed: 11,
    };
    for round in 0..3 {
        for (name, other) in [("equal", &b), ("planted difference", &c)] {
            let p = pairs(&a, other);
            for threads in [1, 16] {
                let load0 = load();
                let cpu0 = cpu();
                let t = std::time::Instant::now();
                let rep = run_at(threads, || {
                    let mut solver = BatSolver::new();
                    check_comb(
                        (&a.0, a.1),
                        (&other.0, other.1),
                        &p,
                        &opts,
                        &mut solver,
                        &Job::default(),
                    )
                    .unwrap()
                })
                .unwrap();
                println!(
                    "round {round} {name} gates {gates} threads {threads}: wall {:.1} ms, cpu {:.2} s, merged {} hashed {} rounds {} asked {}, load before {load0}",
                    1e3 * t.elapsed().as_secs_f64(),
                    cpu() - cpu0,
                    rep.merged,
                    rep.hashed,
                    rep.rounds,
                    rep.asked,
                );
            }
        }
    }
}

/// The first simulation of a module as the checks run it (the graph and the values), timed
/// apart from the others, at `SC_CHECK_THREADS` threads (16). The hash of the values is
/// taken once, after the timed calls, so that two trees are compared on all of them.
#[test]
#[ignore = "a measurement"]
fn measure_simulate() {
    for case in crate::measure_gen::chosen() {
        let (ir, m) = crate::measure_gen::module(case.shape);
        let cut = comb_cut(&ir, m);
        let pats = patterns(1, u32::try_from(cut.inputs.len()).unwrap(), case.words);
        let nodes = ir.nodes_of(m).len();
        for threads in [crate::measure_gen::threads()] {
            let (cpu0, hwm0) = crate::measure_gen::usage();
            let load0 = load();
            let (first, rest, v) = run_at(threads, || {
                let t = std::time::Instant::now();
                let mut last = simulate(&ir, m, &cut, &pats).unwrap();
                let first = t.elapsed().as_secs_f64();
                let t = std::time::Instant::now();
                for _ in 1..case.calls {
                    last = simulate(&ir, m, &cut, &pats).unwrap();
                }
                (first, t.elapsed().as_secs_f64(), last)
            })
            .unwrap();
            let (cpu1, hwm1) = crate::measure_gen::usage();
            let mut sum = 0u64;
            for (i, n) in ir.nodes_of(m).iter().enumerate() {
                if let Some(r) = v.node(*n) {
                    sum = sum.rotate_left(5)
                        ^ r.iter().fold(i as u64, |a, &x| a.wrapping_mul(31) ^ x);
                }
            }
            println!(
                "{} simulate nodes {nodes} words {} threads {threads}: first {:.3} ms, then {:.3} ms/call, \
                 cpu {:.3} s total, peak RSS before {hwm0:.0} MiB after {hwm1:.0} MiB, \
                 check {sum:016x}, load before {load0}",
                case.name,
                case.words,
                1e3 * first,
                1e3 * rest / (case.calls - 1).max(1) as f64,
                cpu1 - cpu0,
            );
        }
    }
}
