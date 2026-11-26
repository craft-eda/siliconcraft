//! The LUT cover: counts against a brute force over covers, the depth label, the simulation
//! check and the thread count.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::collections::{BTreeMap, BTreeSet};

use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_kernel::determinism_check;
use sc_synth::enumerate;
use sc_synth::map::lut::{LutCover, LutMode, LutOpts, lut_check, lut_cover};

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

/// `inputs` inputs and `gates` AND and XOR gates over the nodes made so far, favouring the last
/// ones; the last `outs` gates are outputs.
fn random(seed: u64, inputs: u32, gates: usize, outs: usize) -> (BitIr, BModuleId) {
    let mut rng = Rng(seed);
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut pool: Vec<Lit> = (0..inputs)
        .map(|i| ir.add_input(m, "i", i).unwrap())
        .collect();
    for _ in 0..gates {
        let n = pool.len();
        let pick = |rng: &mut Rng| {
            let i = if rng.below(2) == 0 {
                n - 1 - rng.below(n.min(4))
            } else {
                rng.below(n)
            };
            let l = pool[i];
            if rng.below(2) == 0 { l.not() } else { l }
        };
        let (a, b) = (pick(&mut rng), pick(&mut rng));
        let g = if rng.below(4) == 0 {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    let n = pool.len();
    for o in 0..outs {
        ir.add_output(m, "o", o as u32, pool[n - 1 - o]).unwrap();
    }
    (ir, m)
}

fn counts(c: &LutCover) -> (usize, u32) {
    (c.luts.len(), c.levels)
}

fn is_logic(ir: &BitIr, n: NodeId) -> bool {
    matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor)
}

fn level(
    ir: &BitIr,
    n: NodeId,
    cuts: &sc_synth::Cuts,
    done: &BTreeMap<u32, usize>,
    lv: &mut BTreeMap<u32, u32>,
) -> u32 {
    if !is_logic(ir, n) {
        return 0;
    }
    if let Some(&v) = lv.get(&n.raw()) {
        return v;
    }
    let c = &cuts.mappable(n)[done[&n.raw()]];
    let v = 1 + c
        .leaves()
        .iter()
        .map(|l| level(ir, *l, cuts, done, lv))
        .max()
        .unwrap_or(0);
    lv.insert(n.raw(), v);
    v
}

fn go(
    ir: &BitIr,
    cuts: &sc_synth::Cuts,
    need: &BTreeSet<u32>,
    done: &mut BTreeMap<u32, usize>,
    outs: &[NodeId],
    best: &mut (usize, u32),
) {
    let Some(&next) = need.iter().find(|r| !done.contains_key(r)) else {
        let mut lv = BTreeMap::new();
        let d = outs
            .iter()
            .map(|o| level(ir, *o, cuts, done, &mut lv))
            .max()
            .unwrap_or(0);
        best.0 = best.0.min(done.len());
        best.1 = best.1.min(d);
        return;
    };
    let n = NodeId::new(next);
    for (j, c) in cuts.mappable(n).iter().enumerate() {
        let mut need2 = need.clone();
        for l in c.leaves() {
            if is_logic(ir, *l) {
                need2.insert(l.raw());
            }
        }
        done.insert(next, j);
        go(ir, cuts, &need2, done, outs, best);
        done.remove(&next);
    }
}

/// The least table count and the least level count over every choice of a cut for each needed
/// node, from all the cuts of at most `k` leaves.
fn brute(ir: &BitIr, m: BModuleId, k: u8, outs: &[NodeId]) -> (usize, u32) {
    let cuts = enumerate(ir, m, k, 4096);
    let need: BTreeSet<u32> = outs
        .iter()
        .filter(|o| is_logic(ir, **o))
        .map(|o| o.raw())
        .collect();
    let mut best = (usize::MAX, u32::MAX);
    go(ir, &cuts, &need, &mut BTreeMap::new(), outs, &mut best);
    best
}

fn outs_of(ir: &BitIr, m: BModuleId, outs: usize) -> Vec<NodeId> {
    let logic: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|n| is_logic(ir, *n))
        .collect();
    logic.iter().rev().take(outs).copied().collect()
}

/// The table size of the brute-force cases: three inputs keep the choices few enough to try all.
const K: u8 = 3;

fn small_opts() -> LutOpts {
    LutOpts {
        k: K,
        keep: 64,
        ..LutOpts::default()
    }
}

/// A chain of 21 inputs: every table takes five new inputs, so the chain needs four.
#[test]
fn a_chain_of_21_inputs_takes_four_tables_of_six() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..21).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let mut x = ir.and(m, i[0], i[1], None).unwrap();
    for l in &i[2..] {
        x = ir.and(m, x, *l, None).unwrap();
    }
    ir.add_output(m, "o", 0, x).unwrap();
    for mode in [LutMode::Size, LutMode::Depth] {
        let c = lut_cover(&ir, m, mode, &LutOpts::default());
        assert_eq!(counts(&c), (4, 4), "{mode:?}");
        lut_check(&ir, m, &c, 4, 1).unwrap();
    }
}

/// Size mode finds the brute-force least count and depth mode the least levels over all cuts,
/// on small random circuits (all cuts kept, so the kept cuts are all cuts).
#[test]
fn the_modes_reach_the_brute_force_minima_and_are_simulated_equal() {
    for seed in 0..120 {
        let (gates, outs) = (8 + (seed % 5) as usize, 1 + (seed % 2) as usize);
        let (ir, m) = random(seed, 6, gates, outs);
        let o = outs_of(&ir, m, outs);
        let (min_luts, min_levels) = brute(&ir, m, K, &o);
        let size = lut_cover(&ir, m, LutMode::Size, &small_opts());
        let depth = lut_cover(&ir, m, LutMode::Depth, &small_opts());
        lut_check(&ir, m, &size, 4, seed).unwrap();
        lut_check(&ir, m, &depth, 4, seed).unwrap();
        assert_eq!(
            depth.levels, min_levels,
            "seed {seed}: depth mode misses the least levels"
        );
        assert_eq!(depth.label_depth, min_levels, "seed {seed}");
        assert_eq!(
            size.luts.len(),
            min_luts,
            "seed {seed}: size mode misses the least count"
        );
        assert!(depth.luts.len() >= min_luts, "seed {seed}");
    }
}

/// On larger circuits the two modes are told apart: the depth mode never has more levels than
/// the size mode, and there are circuits where the size mode has fewer tables and more levels.
#[test]
fn the_modes_trade_levels_for_tables() {
    let mut differ = 0;
    for seed in 0..40 {
        let (ir, m) = random(seed, 12, 90, 3);
        let size = lut_cover(&ir, m, LutMode::Size, &LutOpts::default());
        let depth = lut_cover(&ir, m, LutMode::Depth, &LutOpts::default());
        lut_check(&ir, m, &size, 4, seed).unwrap();
        lut_check(&ir, m, &depth, 4, seed).unwrap();
        assert!(depth.levels <= size.levels, "seed {seed}");
        assert_eq!(depth.levels, depth.label_depth, "seed {seed}");
        if size.levels > depth.levels && size.luts.len() < depth.luts.len() {
            differ += 1;
        }
    }
    assert!(
        differ > 0,
        "no circuit where size mode has fewer tables and more levels"
    );
}

/// A table with one wrong bit is found by the simulation.
#[test]
fn the_simulation_finds_a_wrong_table() {
    let (ir, m) = random(5, 8, 40, 2);
    let good = lut_cover(&ir, m, LutMode::Size, &LutOpts::default());
    lut_check(&ir, m, &good, 4, 9).unwrap();
    for t in 0..good.luts.len() {
        let mut bad = good.clone();
        let rows = 1u32 << bad.luts[t].leaves.len();
        bad.luts[t].tt ^= 1u64 << (rows - 1);
        assert!(
            lut_check(&ir, m, &bad, 4, 9).is_err(),
            "table {t} with a wrong row passes"
        );
    }
}

/// The cover is the same at 1, 2 and 8 threads, in both modes.
#[test]
fn the_cover_does_not_depend_on_the_thread_count() {
    let (ir, m) = random(11, 24, 3000, 8);
    for mode in [LutMode::Size, LutMode::Depth] {
        let c = determinism_check(|| lut_cover(&ir, m, mode, &LutOpts::default()));
        lut_check(&ir, m, &c, 4, 3).unwrap();
        assert!(c.luts.len() > 100, "{}", c.luts.len());
    }
}
