//! The cost of a whole `check_comb` on generated pairs (ignored: a measurement, Linux only).
//! Run alone: `cargo nextest run --release -p sc-check --run-ignored only --no-capture
//! measure_check`. The same file runs on a checkout without the shared kernel, so two trees can
//! be compared back to back. `SC_CHECK_NODES` sets the gates of a module (4000).
#![allow(
    clippy::unwrap_used,
    clippy::disallowed_methods,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    reason = "a measurement: wall-clock time is its result, and nothing reads it back"
)]

use sc_bit::{BModuleId, BitIr, Lit};
use sc_check::{CheckOpts, Pairs, check_comb, comb_cut, id_key, pair};
use sc_kernel::{Job, run_at};
use sc_sat::{BatSolver, Budget};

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
