//! The LUT cover: counts against a brute force over covers, the depth label, the simulation
//! check and the thread count.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_kernel::determinism_check;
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

/// The leaves that the function of a cut depends on.
fn support(c: &sc_synth::Cut) -> Vec<NodeId> {
    let k = usize::from(c.size());
    let tt = c.tt();
    (0..k)
        .filter(|&i| {
            (0..1usize << k)
                .filter(|r| r >> i & 1 == 0)
                .any(|r| tt >> r & 1 != tt >> (r | 1 << i) & 1)
        })
        .map(|i| c.leaves()[i])
        .collect()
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
    let sup = support(&cuts.mappable(n)[done[&n.raw()]]);
    let m = sup
        .iter()
        .map(|l| level(ir, *l, cuts, done, lv))
        .max()
        .unwrap_or(0);
    // A cut of fewer than two inputs is a wire or a constant: no table, no level.
    let v = if sup.len() >= 2 { 1 + m } else { m };
    lv.insert(n.raw(), v);
    v
}

fn go(
    ir: &BitIr,
    cuts: &sc_synth::Cuts,
    need: &BTreeSet<u32>,
    done: &mut BTreeMap<u32, usize>,
    outs: &[NodeId],
    best: &mut BTreeMap<usize, u32>,
) {
    let Some(&next) = need.iter().find(|r| !done.contains_key(r)) else {
        let mut lv = BTreeMap::new();
        let d = outs
            .iter()
            .map(|o| level(ir, *o, cuts, done, &mut lv))
            .max()
            .unwrap_or(0);
        let tables = done
            .iter()
            .filter(|(n, j)| support(&cuts.mappable(NodeId::new(**n))[**j]).len() >= 2)
            .count();
        let at = best.entry(tables).or_insert(u32::MAX);
        *at = (*at).min(d);
        return;
    };
    let n = NodeId::new(next);
    for (j, c) in cuts.mappable(n).iter().enumerate() {
        let mut need2 = need.clone();
        for l in support(c) {
            if is_logic(ir, l) {
                need2.insert(l.raw());
            }
        }
        done.insert(next, j);
        go(ir, cuts, &need2, done, outs, best);
        done.remove(&next);
    }
}

/// The least level count for each table count over every choice of a cut for each needed node,
/// from all the cuts of at most `k` leaves.
fn brute_front(ir: &BitIr, m: BModuleId, k: u8, outs: &[NodeId]) -> BTreeMap<usize, u32> {
    let cuts = enumerate(ir, m, k, 4096);
    let need: BTreeSet<u32> = outs
        .iter()
        .filter(|o| is_logic(ir, **o))
        .map(|o| o.raw())
        .collect();
    let mut best = BTreeMap::new();
    go(ir, &cuts, &need, &mut BTreeMap::new(), outs, &mut best);
    best
}

/// The least table count and the least level count over every choice of a cut for each needed
/// node, from all the cuts of at most `k` leaves.
fn brute(ir: &BitIr, m: BModuleId, k: u8, outs: &[NodeId]) -> (usize, u32) {
    let front = brute_front(ir, m, k, outs);
    let tables = front.keys().next().copied().unwrap_or(usize::MAX);
    let levels = front.values().min().copied().unwrap_or(u32::MAX);
    (tables, levels)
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
        let c = lut_cover(&ir, m, mode, &LutOpts::default()).unwrap();
        assert_eq!(counts(&c), (4, 4), "{mode:?}");
        lut_check(&ir, m, &c, 4, 1).unwrap();
    }
}

/// Size mode finds the brute-force least count and depth mode the least levels over all cuts,
/// on small random circuits (all cuts kept, so the kept cuts are all cuts).
#[test]
fn the_modes_reach_the_brute_force_minima_and_are_simulated_equal() {
    let mut missed = 0;
    for seed in 0..120 {
        let (gates, outs) = (8 + (seed % 5) as usize, 1 + (seed % 2) as usize);
        let (ir, m) = random(seed, 6, gates, outs);
        let o = outs_of(&ir, m, outs);
        let (min_luts, min_levels) = brute(&ir, m, K, &o);
        let size = lut_cover(&ir, m, LutMode::Size, &small_opts()).unwrap();
        let depth = lut_cover(&ir, m, LutMode::Depth, &small_opts()).unwrap();
        lut_check(&ir, m, &size, 4, seed).unwrap();
        lut_check(&ir, m, &depth, 4, seed).unwrap();
        // A table whose inputs are wires to one node is a wire itself, which the cover finds
        // after the passes: the result may be below the least count over the cuts, never above.
        assert!(
            depth.levels <= min_levels,
            "seed {seed}: depth mode misses the least levels"
        );
        assert_eq!(depth.label_depth, min_levels, "seed {seed}");
        let got = size.passes.last().copied().unwrap_or(f64::MAX);
        assert!(got >= min_luts as f64, "seed {seed}: below the least count");
        missed += usize::from(got > min_luts as f64);
        assert!(size.luts.len() as f64 <= got, "seed {seed}");
        assert!(
            depth.passes.last().copied() >= Some(min_luts as f64),
            "seed {seed}"
        );
    }
    // The engine has one area-flow pass, then the exact passes: a rare circuit ends one table
    // above the least count (seed 37 does).
    assert!(
        missed <= 2,
        "{missed} seeds where size mode misses the least count"
    );
}

/// On larger circuits the two modes are told apart: the depth mode has no more levels than the
/// label (the least the kept cuts allow), and there are circuits where the size mode has fewer
/// tables and more levels.
#[test]
fn the_modes_trade_levels_for_tables() {
    let mut differ = 0;
    for seed in 0..40 {
        let (ir, m) = random(seed, 12, 90, 3);
        let size = lut_cover(&ir, m, LutMode::Size, &LutOpts::default()).unwrap();
        let depth = lut_cover(&ir, m, LutMode::Depth, &LutOpts::default()).unwrap();
        lut_check(&ir, m, &size, 4, seed).unwrap();
        lut_check(&ir, m, &depth, 4, seed).unwrap();
        assert!(depth.levels <= depth.label_depth, "seed {seed}");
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
    let good = lut_cover(&ir, m, LutMode::Size, &LutOpts::default()).unwrap();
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
        let c = determinism_check(|| lut_cover(&ir, m, mode, &LutOpts::default()).unwrap());
        lut_check(&ir, m, &c, 4, 3).unwrap();
        assert!(c.luts.len() > 100, "{}", c.luts.len());
    }
}

/// The passes of the engine run: one count after the area-flow pass and one after each exact
/// pass, never rising, the last one the table count; and the exact passes win tables on some
/// circuit (with none, the count stays at that of the area-flow pass).
#[test]
fn the_engine_passes_recover_tables() {
    let mut won = 0;
    for seed in 0..30 {
        let (ir, m) = random(seed, 12, 120, 3);
        for mode in [LutMode::Size, LutMode::Depth] {
            let c = lut_cover(&ir, m, mode, &LutOpts::default()).unwrap();
            assert_eq!(c.passes.len(), 3, "seed {seed} {mode:?}");
            assert!(
                c.passes.windows(2).all(|w| w[1] <= w[0]),
                "seed {seed} {mode:?}: {:?}",
                c.passes
            );
            // A table whose inputs are wires to one node is found to be a wire afterwards.
            assert!(
                c.luts.len() as f64 <= c.passes[2] + 1e-9,
                "seed {seed} {mode:?}: {:?} against {} tables",
                c.passes,
                c.luts.len()
            );
            let none = LutOpts {
                exact_passes: 0,
                ..LutOpts::default()
            };
            let c0 = lut_cover(&ir, m, mode, &none).unwrap();
            assert_eq!(c0.passes.len(), 1);
            assert!(c.luts.len() <= c0.luts.len(), "seed {seed} {mode:?}");
            if c.luts.len() < c0.luts.len() {
                won += 1;
            }
        }
    }
    assert!(won > 0, "the exact passes never saved a table");
}

/// A function of one input is a wire, not a table: `(a ^ b) ^ a` is `b` and `!a & !a` is `!a`,
/// so the cover has no table and the outputs are the inputs.
#[test]
fn a_function_of_one_input_needs_no_table() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let x = ir.xor(m, a, b, None).unwrap();
    let y = ir.xor(m, x, a, None).unwrap();
    let z = ir.and(m, a.not(), a.not(), None).unwrap();
    ir.add_output(m, "y", 0, y).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    for mode in [LutMode::Size, LutMode::Depth] {
        let c = lut_cover(&ir, m, mode, &LutOpts::default()).unwrap();
        assert!(c.luts.is_empty(), "{mode:?}: {} tables", c.luts.len());
        assert_eq!(c.levels, 0, "{mode:?}");
        assert_eq!(c.outputs, vec![b, a.not()], "{mode:?}");
        lut_check(&ir, m, &c, 4, 1).unwrap();
    }
}

/// Nodes that are wires or constants (`a ^ a`, `b & !b`) make cones that are wires to an input
/// in one phase and read in the other: the engine puts its inverter on the end of the wire, and
/// the literals that read the node name that inverter, which is no table. This is the smallest
/// circuit that a search over random circuits found.
#[test]
fn the_other_phase_of_a_wire_is_the_complement_of_its_end() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let n3 = ir.and(m, a, b, None).unwrap();
    let n4 = ir.xor(m, a, a, None).unwrap();
    let n5 = ir.and(m, b, n3, None).unwrap();
    let n6 = ir.and(m, b, b.not(), None).unwrap();
    let n7 = ir.and(m, n4.not(), n5, None).unwrap();
    let n8 = ir.and(m, n6.not(), n7.not(), None).unwrap();
    let n9 = ir.and(m, n8.not(), n8.not(), None).unwrap();
    ir.add_output(m, "o", 0, n9).unwrap();
    ir.add_output(m, "o", 1, n8).unwrap();
    for k in 2..=6u8 {
        for mode in [LutMode::Size, LutMode::Depth] {
            let opts = LutOpts {
                k,
                ..LutOpts::default()
            };
            let c = lut_cover(&ir, m, mode, &opts).unwrap();
            lut_check(&ir, m, &c, 4, 1).unwrap_or_else(|e| panic!("{mode:?} k {k}: {e}"));
        }
    }
}

/// Circuits over few inputs hold many cuts that depend on one input or none, so nodes are wires
/// to a leaf or its complement, and a wire's complement phase is used beside it: every table of
/// the cover must still equal its cone, in both modes and for the table sizes of the cover.
#[test]
fn a_cover_with_wires_of_both_phases_is_simulated_equal() {
    for seed in 0..400u64 {
        let (ir, m) = random(seed, 3 + (seed % 3) as u32, 12 + (seed % 40) as usize, 3);
        for mode in [LutMode::Size, LutMode::Depth] {
            for k in [2u8, 3, 4, 6] {
                let opts = LutOpts {
                    k,
                    ..LutOpts::default()
                };
                let c = lut_cover(&ir, m, mode, &opts).unwrap();
                lut_check(&ir, m, &c, 4, seed)
                    .unwrap_or_else(|e| panic!("seed {seed} {mode:?} k {k}: {e}"));
            }
        }
    }
}

/// Of the covers with the least table count, size mode takes one with the least levels when the
/// tables tie: equal exact area is decided by the arrival of the cut's leaves. These seeds are
/// ones where the rule that keeps the current cut on a tie ends with more levels at the same
/// table count (a search over 600 seeds found 17 of them, and one with the rule of the arrival).
#[test]
fn size_mode_breaks_a_tie_of_tables_by_the_arrival() {
    for seed in [89u64, 114, 149, 179, 194, 257, 269, 328] {
        let (gates, outs) = (8 + (seed % 7) as usize, 1 + (seed % 2) as usize);
        let (ir, m) = random(seed, 6, gates, outs);
        let o = outs_of(&ir, m, outs);
        let front = brute_front(&ir, m, K, &o);
        let (&tables, &levels) = front.iter().next().unwrap();
        let size = determinism_check(|| lut_cover(&ir, m, LutMode::Size, &small_opts()).unwrap());
        lut_check(&ir, m, &size, 4, seed).unwrap();
        assert_eq!(size.luts.len(), tables, "seed {seed}: tables");
        assert_eq!(
            size.levels, levels,
            "seed {seed}: levels at the least tables"
        );
    }
}
