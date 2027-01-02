//! The engine core: the waves of a body, the cut store over them, the forward pass of the
//! depths and the pair search, each with the chunks forced small so that a wave is really split.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::sync::{Arc, OnceLock};

use craft_bit::{BModuleId, BitIr, Lit, NodeId};
use craft_core::id::LibCellId;
use craft_kernel::{TASK_COST, determinism_check};

use super::RoundStats;
use super::body::{Body, Kind};
use super::cands::{Candidates, Packed};
use super::cuts::{self as engine_cuts, Limits};
use super::ledger::{Global, Imp};
use super::objective::Objective;
use super::state::{
    AREA_VISIT, ExactMode, Probe, State, cover_on, cover_with, group_roots, visit_probe,
};
use super::{CoverInput, CoverResult};
use crate::map::cost::{MinArea, Site};
use crate::map::cover::cover;
use crate::map::engine::cuts::{Cuts, Unit, enumerate, priced, priced_in};
use crate::map::multi::{Group, find_in, select};
use crate::map::seq::depths;
use crate::matchlib::MatchLib;

fn lib() -> &'static MatchLib {
    static LIB: OnceLock<MatchLib> = OnceLock::new();
    LIB.get_or_init(|| {
        let dir = craft_testdata::sky130_hd();
        let file = |p: &std::path::Path| sc_libbuild::SourceFile {
            bytes: std::fs::read(p).unwrap(),
            path: p.display().to_string(),
        };
        let mut cells: Vec<_> = std::fs::read_dir(dir.join("cells"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "lef"))
            .collect();
        cells.sort();
        let inputs = sc_libbuild::LibInputs {
            liberty: file(&dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib")),
            tech_lef: file(&dir.join("sky130_fd_sc_hd__nom.tlef")),
            cell_lefs: cells.iter().map(|p| file(p)).collect(),
        };
        let loaded = craft_db::LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
        };
        let set = craft_db::LibSet::from_libraries("tt", vec![loaded]).unwrap();
        MatchLib::new(&set, &crate::DontUse::none()).unwrap()
    })
}

fn module(n_inputs: u32) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins = (0..n_inputs)
        .map(|i| ir.add_input(m, "i", i).unwrap())
        .collect();
    (ir, m, ins)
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

/// Eight inputs and `gates` AND and XOR gates over the nodes made so far, the last ones and some
/// others as outputs.
fn random_circuit(seed: u64, gates: usize) -> (BitIr, BModuleId) {
    let (ir, m, _) = random_circuit_outputs(seed, gates);
    (ir, m)
}

/// [`random_circuit`] with its output literals.
fn random_circuit_outputs(seed: u64, gates: usize) -> (BitIr, BModuleId, Vec<Lit>) {
    let mut rng = Rng(seed);
    let (mut ir, m, mut pool) = module(8);
    for _ in 0..gates {
        let a = pool[rng.below(pool.len())];
        let mut b = pool[rng.below(pool.len())];
        while b.node() == a.node() {
            b = pool[rng.below(pool.len())];
        }
        let a = if rng.next() & 1 == 1 { a.not() } else { a };
        let b = if rng.next() & 1 == 1 { b.not() } else { b };
        let g = if rng.next().is_multiple_of(3) {
            ir.xor(m, a, b, None).unwrap()
        } else {
            ir.and(m, a, b, None).unwrap()
        };
        pool.push(g);
    }
    let n = pool.len();
    for (bit, l) in pool[n - 6..].iter().enumerate() {
        ir.add_output(m, "o", bit as u32, *l).unwrap();
    }
    let outputs = pool[n - 6..].to_vec();
    (ir, m, outputs)
}

/// Everything a cut store says, in a form that compares.
/// A cut as the digest keeps it: leaves, table, flow bits.
type CutKey = (Vec<u32>, u64, u64);

fn digest(cuts: &Cuts) -> Vec<(u32, u64, Vec<CutKey>)> {
    cuts.nodes()
        .into_iter()
        .map(|n| {
            (
                n.raw(),
                cuts.flow(n).to_bits(),
                cuts.of(n)
                    .iter()
                    .map(|c| {
                        (
                            c.leaves().iter().map(|l| l.raw()).collect(),
                            c.tt(),
                            c.flow().to_bits(),
                        )
                    })
                    .collect(),
            )
        })
        .collect()
}

fn small_cuts(ir: &BitIr, m: BModuleId, chunk_cost: u64) -> (Cuts, craft_kernel::WaveStats) {
    priced(
        ir,
        m,
        &ir.nodes_of(m),
        (6, 8, true),
        &MinArea::new(lib()),
        chunk_cost,
    )
}

#[test]
fn a_wave_is_the_nodes_of_one_level() {
    let (ir, m) = random_circuit(5, 300);
    let nodes = ir.nodes_of(m);
    let body = Body::new(&ir, m, &nodes, None);
    let mut wave_of = vec![u32::MAX; body.len()];
    for w in 0..body.waves.len() {
        let vs = body.waves.wave(w);
        assert!(vs.windows(2).all(|p| p[0] < p[1]), "wave {w} is in order");
        for &v in vs {
            wave_of[v as usize] = w as u32;
        }
    }
    assert!(
        wave_of.iter().all(|&w| w != u32::MAX),
        "every node is in a wave"
    );
    for i in 0..body.len() {
        let want = match body.kind(i) {
            Kind::Source => 0,
            _ => 1 + body.fanin(i).iter().map(|&f| wave_of[f]).max().unwrap(),
        };
        assert_eq!(wave_of[i], want, "node {}", body.ids[i]);
    }
    assert!(body.waves.len() > 3);
}

#[test]
fn a_small_chunk_cost_really_splits_the_waves() {
    let (ir, m) = random_circuit(7, 300);
    let (_, split) = small_cuts(&ir, m, 1);
    assert!(split.split_waves > 0, "{split:?}");
    assert!(split.widest > 1, "{split:?}");
    assert!(split.chunks > split.waves, "{split:?}");
    // A body this small fits one chunk in every wave: more than one wave proves nothing.
    let (_, whole) = small_cuts(&ir, m, TASK_COST);
    assert_eq!(whole.split_waves, 0, "{whole:?}");
    assert!(whole.waves > 1);
}

#[test]
fn the_cuts_do_not_depend_on_the_chunks_or_the_thread_count() {
    for seed in [1, 2, 3] {
        let (ir, m) = random_circuit(seed, 400);
        let want = digest(&small_cuts(&ir, m, TASK_COST).0);
        for chunk in [1, 7, 100] {
            let got = determinism_check(|| digest(&small_cuts(&ir, m, chunk).0));
            assert_eq!(got, want, "seed {seed}, chunk cost {chunk}");
        }
    }
}

#[test]
fn the_pairs_do_not_depend_on_the_chunks_or_the_thread_count() {
    for seed in [4, 5] {
        let (ir, m) = random_circuit(seed, 400);
        let cuts = small_cuts(&ir, m, TASK_COST).0;
        let (want, want_stats) = find_in(&ir, &cuts, lib(), TASK_COST);
        assert!(
            want_stats.records > 0 && want_stats.groups > 0,
            "{want_stats:?}"
        );
        for chunk in [1, 5, 50] {
            let (got, stats): (Vec<Group>, _) =
                determinism_check(|| find_in(&ir, &cuts, lib(), chunk));
            assert_eq!(got, want, "seed {seed}, chunk cost {chunk}");
            assert_eq!(stats, want_stats);
        }
    }
}

/// `z = (a & b) & (c & d)`: `x` and `y` lie in one wave; with one node to a chunk they lie in
/// two chunks, and the best cover of `z` is one four-input cell over a cut that has a leaf pair
/// from each.
#[test]
fn a_cut_whose_leaves_lie_in_two_chunks_gives_the_best_cover() {
    let (mut ir, m, i) = module(4);
    let x = ir.and(m, i[0], i[1], None).unwrap();
    let y = ir.and(m, i[2], i[3], None).unwrap();
    let z = ir.and(m, x, y, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    // The function of the four-input AND over four leaves: only the last row is 1.
    let optimum = lib()
        .matches(1 << 15, 4)
        .iter()
        .filter(|c| c.in_neg == 0 && !c.out_neg)
        .map(|c| c.area)
        .fold(f64::INFINITY, f64::min);
    let one = {
        let (cuts, stats) = small_cuts(&ir, m, TASK_COST);
        assert_eq!(stats.split_waves, 0);
        cover(&ir, m, &cuts, lib()).unwrap()
    };
    let (cuts, stats) = small_cuts(&ir, m, 1);
    assert!(stats.split_waves > 0 && stats.widest >= 2, "{stats:?}");
    let split = cover(&ir, m, &cuts, lib()).unwrap();
    assert_eq!(split.gates.len(), 1, "{:?}", split.gates);
    assert!(
        (split.area - one.area).abs() < 1e-9,
        "{} {}",
        split.area,
        one.area
    );
    assert!(
        (split.area - optimum).abs() < 1e-9,
        "{} {optimum}",
        split.area
    );
}

/// Two half adders whose nodes are made one after the other (sum, sum, carry, carry), so that
/// the sum and the carry of a pair lie in different chunks and the leaf sets interleave. The
/// best cover takes a half adder cell for each pair.
#[test]
fn a_pair_whose_nodes_lie_in_two_chunks_gives_the_best_cover() {
    let (mut ir, m, i) = module(4);
    let s1 = ir.xor(m, i[0], i[1], None).unwrap();
    let s2 = ir.xor(m, i[2], i[3], None).unwrap();
    let c1 = ir.and(m, i[0], i[1], None).unwrap();
    let c2 = ir.and(m, i[2], i[3], None).unwrap();
    for (k, l) in [s1, s2, c1, c2].into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    let demands: Vec<Lit> = [s1, s2, c1, c2].to_vec();
    let ha = lib()
        .multi_cells()
        .iter()
        .filter_map(|c| lib().cell_area(c.cell))
        .fold(f64::INFINITY, f64::min);
    let run = |chunk: u64| {
        let (cuts, stats) = small_cuts(&ir, m, chunk);
        let (groups, pairs) = find_in(&ir, &cuts, lib(), chunk);
        let cover =
            crate::map::cover::cover_groups(&ir, m, &cuts, lib(), 2, &demands, &groups).unwrap();
        (cover, pairs, stats)
    };
    let (one, one_pairs, _) = run(TASK_COST);
    let (split, pairs, stats) = run(1);
    assert!(stats.split_waves > 0 && stats.widest >= 2, "{stats:?}");
    assert_eq!(pairs, one_pairs);
    assert!(pairs.chosen2 >= 2, "both pairs are chosen: {pairs:?}");
    assert!(
        (split.area - one.area).abs() < 1e-9,
        "{} {}",
        split.area,
        one.area
    );
    assert!(
        (split.area - 2.0 * ha).abs() < 1e-9,
        "{} against two of {ha}",
        split.area
    );
}

/// The depth of every node as the walk of the module computed it before the waves: the
/// reference of the forward pass.
fn depths_by_walk(cuts: &Cuts) -> Vec<u32> {
    let ids = cuts.known();
    let mut depth = vec![u32::MAX; ids.len()];
    for root in 0..ids.len() {
        let mut stack = vec![root];
        while let Some(&xi) = stack.last() {
            if depth[xi] != u32::MAX {
                stack.pop();
                continue;
            }
            let x = NodeId::new(ids[xi]);
            let Some(cut) = cuts.mappable(x).first() else {
                depth[xi] = 0;
                stack.pop();
                continue;
            };
            let mut ready = true;
            let mut deepest = 0;
            for l in cut.leaves() {
                let Some(li) = cuts.index(*l) else { continue };
                match depth[li] {
                    u32::MAX if *l != x => {
                        ready = false;
                        stack.push(li);
                    }
                    u32::MAX => {}
                    dv => deepest = deepest.max(dv),
                }
            }
            if ready {
                depth[xi] = deepest + 1;
                stack.pop();
            }
        }
    }
    depth
}

#[test]
fn the_unit_depth_pass_equals_the_depths_of_the_walk() {
    for (seed, k, keep) in [(1, 6, 8), (2, 3, 2), (3, 2, 1)] {
        let (ir, m) = random_circuit(seed, 300);
        let nodes = ir.nodes_of(m);
        let body = Body::new(&ir, m, &nodes, None);
        let (cuts, _) = priced_in(&body, (k, keep, false), &MinArea::new(lib()), TASK_COST);
        let want = depths_by_walk(&cuts);
        assert!(want.iter().any(|&d| d > 2), "the fixture is deep enough");
        for chunk in [1, 9, TASK_COST] {
            let got = determinism_check(|| depths(&body, &cuts, chunk));
            assert_eq!(got, want, "seed {seed}, chunk cost {chunk}");
        }
    }
}

#[test]
fn the_depth_of_a_chain_counts_its_levels() {
    // With cuts of two leaves only, each AND of a chain is one level deeper than the one
    // before it.
    let (mut ir, m, i) = module(5);
    let mut x = ir.and(m, i[0], i[1], None).unwrap();
    for l in &i[2..] {
        x = ir.and(m, x, *l, None).unwrap();
    }
    ir.add_output(m, "x", 0, x).unwrap();
    let nodes = ir.nodes_of(m);
    let body = Body::new(&ir, m, &nodes, None);
    let (cuts, _) = priced_in(&body, (2, 1, false), &MinArea::new(lib()), TASK_COST);
    let d = depths(&body, &cuts, 1);
    assert_eq!(d[body.index(x.node()).unwrap()], 4);
    assert_eq!(d[body.index(i[0].node()).unwrap()], 0);
}

/// The number of LUTs of the cover that follows the best cut of each node from the outputs.
fn luts(ir: &BitIr, m: BModuleId, cuts: &Cuts, outputs: &[Lit]) -> usize {
    let _ = (ir, m);
    let mut seen = std::collections::BTreeSet::new();
    let mut todo: Vec<NodeId> = outputs.iter().map(|l| l.node()).collect();
    while let Some(n) = todo.pop() {
        let Some(best) = cuts.mappable(n).first() else {
            continue;
        };
        if seen.insert(n.raw()) {
            todo.extend(best.leaves().iter().copied());
        }
    }
    seen.len()
}

/// A chain of 21 inputs: with a price of one per cut, the best cut of the node that has taken
/// `5 k + 1` inputs is the node of `5 (k - 1) + 1` inputs and five more, so every LUT takes
/// five new inputs and the chain needs four.
#[test]
fn a_unit_price_through_the_cut_store_gives_the_known_lut_count() {
    let (mut ir, m, i) = module(21);
    let mut x = ir.and(m, i[0], i[1], None).unwrap();
    for l in &i[2..] {
        x = ir.and(m, x, *l, None).unwrap();
    }
    ir.add_output(m, "o", 0, x).unwrap();
    let cuts = enumerate(&ir, m, 6, 8);
    assert_eq!(luts(&ir, m, &cuts, &[x]), 4);
    // The same through the waves cut to one node a chunk: the unit ranking on the cut store.
    let body = Body::new(&ir, m, &ir.nodes_of(m), None);
    let lim = Limits {
        k: 6,
        keep: 8,
        slot: false,
    };
    let (small, stats) = engine_cuts::enumerate_ranked(&body, &Unit, lim, 1);
    assert!(
        stats.split_waves > 0,
        "the sources are cut into chunks: {stats:?}"
    );
    assert_eq!(luts(&ir, m, &small, &[x]), 4);
    // Cuts of at most three leaves take two new inputs each.
    let cuts3 = enumerate(&ir, m, 3, 8);
    assert_eq!(luts(&ir, m, &cuts3, &[x]), 10);
}

#[test]
fn context_nodes_are_leaves_and_only_active_nodes_get_cuts() {
    let (mut ir, m, i) = module(4);
    let x = ir.and(m, i[0], i[1], None).unwrap();
    let y = ir.and(m, x, i[2], None).unwrap();
    let z = ir.and(m, y, i[3], None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    let nodes = ir.nodes_of(m);
    let cost = MinArea::new(lib());
    let all = Body::new(&ir, m, &nodes, None);
    let (full, _) = priced_in(&all, (6, 8, false), &cost, TASK_COST);
    assert!(
        full.mappable(z.node()).iter().any(|c| c.size() == 4),
        "all active: the cut over the four inputs"
    );
    let only_z = |n: NodeId| n == z.node();
    let part = Body::new(&ir, m, &nodes, Some(&only_z));
    assert_eq!(part.kind(part.index(y.node()).unwrap()), Kind::Source);
    let (cuts, _) = priced_in(&part, (6, 8, false), &cost, TASK_COST);
    for c in cuts.mappable(z.node()) {
        assert!(
            c.leaves()
                .iter()
                .all(|l| [y.node(), i[3].node()].contains(l)),
            "{c:?} reaches past the context"
        );
    }
    assert!(
        cuts.mappable(y.node()).is_empty(),
        "context has no cuts to map"
    );
}

/// 300 inputs and 30 000 gates over distinct pairs of them: one wide wave, far above the cost of
/// a chunk.
fn wide() -> (BitIr, BModuleId) {
    let (mut ir, m, i) = module(300);
    'pairs: for a in 0..i.len() {
        for b in a + 1..i.len() {
            if ir.node_count() > 30_300 {
                break 'pairs;
            }
            ir.and(m, i[a], i[b], None).unwrap();
        }
    }
    (ir, m)
}

#[test]
fn a_module_that_runs_as_one_task_among_others_runs_its_waves_whole() {
    let (ir, m) = wide();
    let nodes = ir.nodes_of(m);
    let waves_split = |chunk: u64| {
        priced(&ir, m, &nodes, (6, 8, false), &MinArea::new(lib()), chunk)
            .1
            .split_waves
    };
    let cost = nodes.len() as u64;
    craft_kernel::run_at(8, || {
        // Alone, the body is cut into chunks that fill the pool.
        let alone = crate::map::by_share(&[cost], None, |_, c| waves_split(c)).unwrap();
        assert!(alone[0] > 0, "{alone:?}");
        // Eight modules of this size: each is at most the fair share, so none splits a wave.
        let beside = crate::map::by_share(&[cost; 8], None, |_, c| waves_split(c)).unwrap();
        assert_eq!(beside, vec![0; 8]);
        // One module above the fair share runs alone and splits; the small ones do not.
        let mixed =
            crate::map::by_share(&[cost * 20, cost, cost], None, |_, c| waves_split(c)).unwrap();
        assert!(mixed[0] > 0 && mixed[1] == 0 && mixed[2] == 0, "{mixed:?}");
    })
    .unwrap();
}

/// What the candidates say, in a form that compares: the library cell of each candidate (not
/// its entry in the table), the packed inputs, the cut and the flags, per node.
/// The cell of a candidate (`None` for a wire), its packed inputs, its cut and its flags.
type CandKey = (Option<u32>, u32, u16, u8);

fn cands_digest(cuts: &Cuts, chunk: u64) -> Vec<Vec<CandKey>> {
    let ids = cuts.known().to_vec();
    let logic: Vec<bool> = ids
        .iter()
        .map(|&r| !cuts.mappable(NodeId::new(r)).is_empty())
        .collect();
    let cd = Candidates::build(cuts, lib(), &ids, &logic, chunk);
    (0..ids.len())
        .map(|n| {
            (0..cd.count(n))
                .map(|i| {
                    let p = cd.packed(n, i);
                    let cell = (p.flags() & Packed::WIRE == 0)
                        .then(|| cd.cells()[p.cell() as usize].raw());
                    (cell, p.ins(), p.cut(), p.flags())
                })
                .collect()
        })
        .collect()
}

fn priced_cuts(ir: &BitIr, m: BModuleId) -> Cuts {
    let nodes = ir.nodes_of(m);
    priced(
        ir,
        m,
        &nodes,
        (6, 8, false),
        &MinArea::new(lib()),
        TASK_COST,
    )
    .0
}

#[test]
fn the_candidates_do_not_depend_on_the_chunks_or_the_thread_count() {
    for seed in [6, 7, 8] {
        let (ir, m) = random_circuit(seed, 400);
        let cuts = priced_cuts(&ir, m);
        let want = cands_digest(&cuts, u64::MAX);
        assert!(
            want.iter().map(Vec::len).sum::<usize>() > 400,
            "the fixture has candidates"
        );
        for chunk in [1, 9, 200] {
            let got = determinism_check(|| cands_digest(&cuts, chunk));
            assert_eq!(got, want, "seed {seed}, chunk cost {chunk}");
        }
    }
}

/// The cells are numbered in the order a serial walk over the nodes meets them, whatever the
/// chunks, so the table of the cover reads the same.
#[test]
fn the_cells_of_the_candidates_are_numbered_in_node_order() {
    let (ir, m) = random_circuit(9, 400);
    let cuts = priced_cuts(&ir, m);
    let ids = cuts.known().to_vec();
    let logic: Vec<bool> = ids
        .iter()
        .map(|&r| !cuts.mappable(NodeId::new(r)).is_empty())
        .collect();
    let whole = Candidates::build(&cuts, lib(), &ids, &logic, u64::MAX);
    let split = Candidates::build(&cuts, lib(), &ids, &logic, 1);
    assert_eq!(whole.cells(), split.cells());
    assert!(whole.cells().len() > 3);
    for cd in [&whole, &split] {
        let mut first_seen = Vec::new();
        for p in cd.all().copied() {
            if p.flags() & Packed::WIRE == 0 {
                let c = cd.cells()[p.cell() as usize];
                if !first_seen.contains(&c) {
                    first_seen.push(c);
                }
            }
        }
        assert_eq!(first_seen, cd.cells());
    }
}

/// What the three toy objectives share: values are numbers, a leaf's value is shared among its
/// uses, the best is the least. They differ in `$own` (the own cost the exact passes add up) and
/// in `$value` (the value of a cell from its site and the shared values of its leaves).
macro_rules! toy_objective {
    ($t:ty, own: |$oat:ident| $own:expr, value: |$vat:ident, $leaves:ident| $value:expr, share: |$v:ident, $u:ident| $share:expr) => {
        impl Objective for $t {
            type Value = f64;

            fn none(&self) -> f64 {
                f64::INFINITY
            }

            fn is_some(&self, v: &f64) -> bool {
                v.is_finite()
            }

            fn source(&self, _: Site<'_>) -> f64 {
                0.0
            }

            fn better(&self, a: &f64, b: &f64) -> bool {
                a < b
            }

            fn share(&self, $v: f64, $u: f64) -> f64 {
                $share
            }

            fn cell(&self, _: LibCellId, $vat: Site<'_>, $leaves: &[f64]) -> f64 {
                $value
            }

            fn wire(&self, leaf: f64, _: Site<'_>) -> f64 {
                leaf
            }

            fn inverted(&self, v: f64, _: Site<'_>) -> f64 {
                v + 1.0
            }

            fn group(
                &self,
                _: LibCellId,
                _: usize,
                _: Site<'_>,
                leaves: &[f64],
                mine: f64,
                all: f64,
            ) -> f64 {
                (1.0 + leaves.iter().sum::<f64>()) * mine / all
            }

            fn own_cell(&self, _: LibCellId, $oat: Site<'_>) -> f64 {
                $own
            }

            fn own_inverter(&self, _: Site<'_>) -> f64 {
                1.0
            }

            fn own_group(&self, _: LibCellId, _: Site<'_>) -> f64 {
                1.0
            }

            fn tie(&self) -> f64 {
                1e-9
            }

            type Mark = ();

            fn mark_none(&self) {}

            fn mark_source(&self, _: Site<'_>) {}

            fn mark_cell(&self, _: LibCellId, _: Site<'_>, _: &[()]) {}

            fn mark_group(&self, _: LibCellId, _: usize, _: Site<'_>, _: &[()]) {}

            fn mark_inverted(&self, (): (), _: Site<'_>) {}

            fn admits(&self, _: Site<'_>, (): (), _: Option<Site<'_>>) -> bool {
                true
            }

            fn admits_swap(&self, _: Site<'_>, (): (), _: Site<'_>) -> bool {
                true
            }
        }
    };
}

/// A cell costs the cube of its input count less one (a four-input cell 27, a two-input one 1),
/// an inverter and a group 1.
struct Cubic;

/// Every cell costs one, an inverter included.
struct PerCell;

/// A value that is not a sum: the arrival, the latest leaf plus a unit for the cell. The own
/// cost stays one a cell, so the exact passes count cells. It is written without touching the
/// engine: the value of a cell is whatever the objective reads from the site and the leaves.
struct Arrival;

fn cube(at: &Site<'_>) -> f64 {
    f64::from(at.leaves.len() as u32 - 1).powi(3)
}

toy_objective!(Cubic, own: |at| cube(&at), value: |at, leaves| cube(&at) + leaves.iter().sum::<f64>(), share: |v, u| v / u);
toy_objective!(PerCell, own: |_at| 1.0, value: |_at, leaves| 1.0 + leaves.iter().sum::<f64>(), share: |v, u| v / u);
toy_objective!(Arrival, own: |_at| 1.0, value: |_at, leaves| 1.0 + leaves.iter().copied().fold(0.0, f64::max), share: |v, _u| v);

fn run_with<O: Objective<Value = f64, Mark = ()>>(
    ir: &BitIr,
    m: BModuleId,
    out: Lit,
    obj: &O,
    exact: u8,
) -> CoverResult {
    run_chunked(ir, m, out, obj, exact, craft_kernel::TASK_COST)
}

fn run_chunked<O: Objective<Value = f64, Mark = ()>>(
    ir: &BitIr,
    m: BModuleId,
    out: Lit,
    obj: &O,
    exact: u8,
    chunk_cost: u64,
) -> CoverResult {
    let cuts = priced_cuts(ir, m);
    let demands = [out];
    let input = CoverInput {
        role_nodes: &[],
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands: &demands,
        groups: &[],
        exact,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost,
    };
    cover_on(&input, obj).unwrap()
}

/// `z = (a & b) & (c & d)`. With one per cell the four-input AND is one cell: one gate, the
/// objective 1. With a cell of n inputs at (n - 1)^3 the same engine takes two-input cells only
/// (three of them cost 3, one four-input cell 27). The objective decides, in the flow pass
/// alone (`exact: 0`) and after the exact passes; the engine names none. An arrival objective,
/// whose value is the latest leaf and not a sum, takes the one-level cell: its value is read from
/// the site and the leaves by the objective alone.
#[test]
fn the_objective_decides_the_cover() {
    let (mut ir, m, i) = module(4);
    let x = ir.and(m, i[0], i[1], None).unwrap();
    let y = ir.and(m, i[2], i[3], None).unwrap();
    let z = ir.and(m, x, y, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();

    for exact in [0, 2] {
        let unit = run_with(&ir, m, z, &PerCell, exact);
        assert_eq!(unit.cover.gates.len(), 1, "{:?}", unit.cover.gates);
        assert_eq!(unit.cover.gates[0].inputs.len(), 4);
        assert!((unit.objective - 1.0).abs() < 1e-12, "{}", unit.objective);

        let cubic = run_with(&ir, m, z, &Cubic, exact);
        assert_eq!(cubic.cover.gates.len(), 3, "{:?}", cubic.cover.gates);
        assert!(
            cubic.cover.gates.iter().all(|g| g.inputs.len() == 2),
            "{:?}",
            cubic.cover.gates
        );
        assert!((cubic.objective - 3.0).abs() < 1e-12, "{}", cubic.objective);

        let arrival = run_with(&ir, m, z, &Arrival, exact);
        assert_eq!(arrival.cover.gates.len(), 1, "{:?}", arrival.cover.gates);
        assert_eq!(arrival.cover.gates[0].inputs.len(), 4);
    }
}

/// The objective of a cover is the sum of the own costs of its cells: under one per cell it is
/// the number of gates, inverters included.
#[test]
fn the_objective_of_a_cover_is_the_sum_of_the_own_costs() {
    for seed in [11, 12] {
        let (ir, m) = random_circuit(seed, 60);
        let out = Lit::new(*ir.nodes_of(m).last().unwrap(), false);
        let r = run_with(&ir, m, out, &PerCell, 2);
        assert!(
            (r.objective - f64::from(r.cover.gates.len() as u32)).abs() < 1e-9,
            "seed {seed}: {} against {} gates",
            r.objective,
            r.cover.gates.len()
        );
    }
}

/// The chunk cost of the module reaches the candidates: a module that runs as one task among
/// others (`u64::MAX`, see `by_share`) makes them in one chunk on its own thread, with no pool
/// of chunks inside the pool of modules; a module that runs alone is cut by cost. The cover is
/// the same.
#[test]
fn the_chunk_cost_of_the_module_reaches_the_candidates() {
    let (ir, m) = random_circuit(13, 300);
    let out = Lit::new(*ir.nodes_of(m).last().unwrap(), false);
    let task = run_chunked(&ir, m, out, &PerCell, 2, u64::MAX);
    let split = run_chunked(&ir, m, out, &PerCell, 2, 1);
    assert_eq!(task.stats.chunks, 1);
    assert!(split.stats.chunks > 1, "{}", split.stats.chunks);
    assert_eq!(task.cover.gates, split.cover.gates);
}

/// The level of each node by its definition: 0 for a source, one more than the later fanin for a
/// logic node (the local index is in ID order and the IDs of a random circuit are topological,
/// so one forward walk is enough).
fn levels_of(body: &Body<'_>) -> Vec<u32> {
    let mut level = vec![0u32; body.len()];
    for i in 0..body.len() {
        if body.kind(i) != Kind::Source {
            level[i] = 1 + body.fanin(i).iter().map(|&f| level[f]).max().unwrap();
        }
    }
    level
}

fn level_order_with(body: &Body<'_>, parallel: bool) -> Vec<u32> {
    let logic: Vec<bool> = (0..body.len())
        .map(|i| body.kind(i) != Kind::Source)
        .collect();
    super::body::level_order(
        &logic,
        |i| {
            let [a, b] = body.fanin(i);
            [a as u32, b as u32]
        },
        parallel,
    )
}

fn level_order_of(body: &Body<'_>) -> Vec<u32> {
    level_order_with(body, true)
}

#[test]
fn the_level_order_visits_every_node_after_its_fanins_by_level_then_id() {
    for seed in [3, 5, 11] {
        let (ir, m) = random_circuit(seed, 400);
        let nodes = ir.nodes_of(m);
        let body = Body::new(&ir, m, &nodes, None);
        let order = level_order_of(&body);
        let level = levels_of(&body);
        let logic: Vec<usize> = (0..body.len())
            .filter(|&i| body.kind(i) != Kind::Source)
            .collect();
        assert_eq!(order.len(), logic.len(), "every logic node, once");
        let mut pos = vec![usize::MAX; body.len()];
        for (k, &v) in order.iter().enumerate() {
            assert_eq!(pos[v as usize], usize::MAX, "node {v} twice");
            pos[v as usize] = k;
        }
        for &i in &logic {
            assert_ne!(pos[i], usize::MAX, "logic node {i} is missing");
            for f in body.fanin(i) {
                if body.kind(f) != Kind::Source {
                    assert!(pos[f] < pos[i], "fanin {f} of {i} comes first");
                }
            }
        }
        for w in order.windows(2) {
            let (a, b) = (w[0] as usize, w[1] as usize);
            assert!(
                (level[a], a) < (level[b], b),
                "level then index: {a} (level {}) before {b} (level {})",
                level[a],
                level[b]
            );
        }
        // The IDs of this circuit are topological, so the order by ID alone is another valid
        // one: the level order must differ from it, or the test could not tell them apart.
        assert_ne!(
            order,
            logic.iter().map(|&i| i as u32).collect::<Vec<_>>(),
            "seed {seed}: the level order is not the ID order"
        );
    }
}

#[test]
fn the_level_order_does_not_depend_on_the_thread_count() {
    let (ir, m) = random_circuit(7, 600);
    let nodes = ir.nodes_of(m);
    let body = Body::new(&ir, m, &nodes, None);
    determinism_check(|| level_order_of(&body));
}

#[test]
fn the_serial_level_order_of_a_module_among_others_is_the_parallel_one() {
    for seed in [3, 7, 11] {
        let (ir, m) = random_circuit(seed, 500);
        let nodes = ir.nodes_of(m);
        let body = Body::new(&ir, m, &nodes, None);
        let level = levels_of(&body);
        let serial = level_order_with(&body, false);
        assert_eq!(serial, level_order_with(&body, true), "seed {seed}");
        for w in serial.windows(2) {
            let (a, b) = (w[0] as usize, w[1] as usize);
            assert!((level[a], a) < (level[b], b), "seed {seed}: {a} before {b}");
        }
    }
}

fn probe(ir: &BitIr, m: BModuleId, which: Probe, chunk_cost: u64) -> Vec<(u32, [u64; 2])> {
    let cuts = priced_cuts(ir, m);
    let demands: Vec<Lit> = ir
        .nodes_of(m)
        .iter()
        .rev()
        .take(6)
        .map(|&n| Lit::new(n, false))
        .collect();
    let input = CoverInput {
        role_nodes: &[],
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands: &demands,
        groups: &[],
        exact: 0,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost,
    };
    visit_probe(&input, &PerCell, which)
}

/// The area cover takes the level order and the delay cover the depth-first one: the entry
/// points read the same constants as the probe. A seed where the two orders are the same
/// could not tell them apart, so the test needs one where they differ.
#[test]
fn the_area_cover_visits_by_level_and_the_delay_cover_depth_first() {
    let mut told_apart = 0;
    for seed in [3, 5, 11, 17] {
        let (ir, m) = random_circuit(seed, 300);
        let ids = |p: &[(u32, [u64; 2])]| p.iter().map(|x| x.0).collect::<Vec<_>>();
        let area = probe(&ir, m, Probe::Area, TASK_COST);
        let delay = probe(&ir, m, Probe::Delay, TASK_COST);
        let level = probe(&ir, m, Probe::Level, TASK_COST);
        let depth = probe(&ir, m, Probe::Depth, TASK_COST);
        assert_eq!(ids(&area), ids(&level), "seed {seed}: the area cover");
        assert_eq!(ids(&delay), ids(&depth), "seed {seed}: the delay cover");
        // The same order with the module as one task among others (the order is made on its
        // thread) and alone with chunks of one cut (the order is made in parallel): the cuts of
        // the module fit one chunk of `TASK_COST`, so the first run is the serial path too.
        let cuts = priced_cuts(&ir, m);
        assert!((cuts.total() as u64) < TASK_COST, "seed {seed}: one chunk");
        assert_eq!(
            ids(&probe(&ir, m, Probe::Area, u64::MAX)),
            ids(&probe(&ir, m, Probe::Area, 1)),
            "seed {seed}: serial and parallel"
        );
        if ids(&level) != ids(&depth) {
            told_apart += 1;
        }
    }
    assert!(told_apart > 0, "no seed tells the two orders apart");
}

/// The (earlier, later) roots of every group of `ir` under the order `which`.
fn roots_under(ir: &BitIr, m: BModuleId, demands: &[Lit], which: Probe) -> Vec<(u32, u32)> {
    let cuts = priced_cuts(ir, m);
    let (groups, _) = find_in(ir, &cuts, lib(), TASK_COST);
    let input = CoverInput {
        role_nodes: &[],
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands,
        groups: &groups,
        exact: 0,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost: TASK_COST,
    };
    group_roots(&input, &PerCell, which)
}

/// The later root of a group is the one the visit order reaches later. With both roots on one
/// level it is the one with the later place in the order inside the level.
#[test]
fn a_group_with_both_roots_on_one_level_is_decided_at_the_root_that_comes_later_in_the_level() {
    let (mut ir, m, i) = module(2);
    let sum = ir.xor(m, i[0], i[1], None).unwrap();
    let carry = ir.and(m, i[0], i[1], None).unwrap();
    ir.add_output(m, "s", 0, sum).unwrap();
    ir.add_output(m, "c", 0, carry).unwrap();
    let demands = [sum, carry];
    let level = roots_under(&ir, m, &demands, Probe::Level);
    assert_eq!(level.len(), 1, "one half adder: {level:?}");
    assert_eq!(level[0], (sum.node().raw(), carry.node().raw()));
    assert_eq!(roots_under(&ir, m, &demands, Probe::Area), level);
}

/// A full adder whose carry is made before its sum, so that the carry has the lower node ID and
/// the higher level. The level order reaches the sum (level 2) before the carry (level 3), the
/// depth-first order reaches the carry's cone first and the sum after it: the later root, which
/// decides, follows the order of the visits and not the node ID.
#[test]
fn a_group_with_roots_on_two_levels_is_decided_at_the_root_that_the_order_reaches_later() {
    let (mut ir, m, i) = module(3);
    let x = ir.xor(m, i[0], i[1], None).unwrap();
    let g = ir.and(m, i[0], i[1], None).unwrap();
    let p = ir.and(m, i[2], x, None).unwrap();
    let carry = ir.and(m, g.not(), p.not(), None).unwrap().not();
    let sum = ir.xor(m, x, i[2], None).unwrap();
    ir.add_output(m, "c", 0, carry).unwrap();
    ir.add_output(m, "s", 0, sum).unwrap();
    let demands = [sum, carry];
    let level = roots_under(&ir, m, &demands, Probe::Level);
    let depth = roots_under(&ir, m, &demands, Probe::Depth);
    let (s, c) = (sum.node().raw(), carry.node().raw());
    assert!(c < s, "the carry node is made before the sum");
    // The inner xor and and are a half adder of their own; take the full adder.
    let adder = |v: &[(u32, u32)]| *v.iter().find(|r| [r.0, r.1].contains(&s)).unwrap();
    assert_eq!(adder(&level), (s, c), "the carry is at the deeper level");
    assert_eq!(
        adder(&depth),
        (c, s),
        "the depth-first order ends at the sum"
    );
    assert_eq!(roots_under(&ir, m, &demands, Probe::Area), level);
    assert_eq!(roots_under(&ir, m, &demands, Probe::Delay), depth);
}

/// Any topological order gives the same area-flow values.
#[test]
fn the_flow_values_do_not_depend_on_the_visit_order() {
    for seed in [3, 5, 11, 17] {
        let (ir, m) = random_circuit(seed, 300);
        let mut level = probe(&ir, m, Probe::Level, TASK_COST);
        let mut depth = probe(&ir, m, Probe::Depth, TASK_COST);
        // Both orders reach every node: some phase of each logic node has a finite flow (an
        // order that is not topological leaves them unreached, and two such orders would agree).
        for (id, v) in &level {
            assert!(
                v.iter().any(|&b| f64::from_bits(b).is_finite()),
                "seed {seed}: node {id} has no flow"
            );
        }
        level.sort_unstable();
        depth.sort_unstable();
        assert_eq!(level, depth, "seed {seed}");
    }
}

// ---- the exact passes in rounds -------------------------------------------------------------

/// The cover of `ir` for `outputs` with the area objective, the exact passes in `mode`.
fn area_cover_in(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    outputs: &[Lit],
    groups: &[Group],
    mode: ExactMode,
) -> CoverResult {
    let cost = MinArea::new(lib());
    let obj = crate::map::objective::AreaObjective::new(&cost, &[]);
    let input = CoverInput {
        role_nodes: &[],
        ir,
        module: m,
        cuts,
        lib: lib(),
        demands: outputs,
        groups,
        exact: 2,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost: TASK_COST,
    };
    cover_with(&input, &obj, mode).unwrap()
}

/// The result of a cover, as it compares: the gates and wires, the area and the objective of
/// each pass by their bits, and the ties.
fn same_cover(a: &CoverResult, b: &CoverResult) -> bool {
    a.cover == b.cover
        && a.cell_area.to_bits() == b.cell_area.to_bits()
        && a.objective.to_bits() == b.objective.to_bits()
        && a.stats.ties == b.stats.ties
}

/// The prefix costs the tests force: one node (every visit is its own round), a few dozen
/// nodes, and the whole order in one round.
const PREFIXES: [u64; 3] = [1, 400, u64::MAX];

/// Runs `ir` serially and in rounds at every prefix and at 1, 2 and 8 threads. Every round
/// cover equals the serial one, and the counts of the rounds are the same at every thread
/// count. Returns the counts of the two passes for each prefix.
fn rounds_equal_serial(
    ir: &BitIr,
    m: BModuleId,
    cuts: &Cuts,
    outputs: &[Lit],
    groups: &[Group],
    what: &str,
) -> Vec<[RoundStats; 2]> {
    let serial = area_cover_in(ir, m, cuts, outputs, groups, ExactMode::Serial);
    let mut all = Vec::new();
    for prefix in PREFIXES {
        let mut first = None;
        for threads in [1, 2, 8] {
            let got = craft_kernel::run_at(threads, || {
                area_cover_in(ir, m, cuts, outputs, groups, ExactMode::Rounds(prefix))
            })
            .unwrap();
            assert!(
                same_cover(&got, &serial),
                "{what}: prefix {prefix} at {threads} threads differs from the serial pass"
            );
            match first {
                None => first = Some(got.stats.exact),
                Some(f) => assert_eq!(
                    got.stats.exact, f,
                    "{what}: prefix {prefix}: counts at {threads} threads"
                ),
            }
        }
        all.push(first.unwrap());
    }
    all
}

#[test]
fn random_bodies_with_groups_give_the_serial_cover_in_rounds() {
    let mut groups_seen = 0;
    let mut reevaluations = 0;
    for seed in [3, 5, 11, 17, 23, 29] {
        let (ir, m, outputs) = random_circuit_outputs(seed, 300);
        let (cuts, _) = small_cuts(&ir, m, TASK_COST);
        let (groups, _) = find_in(&ir, &cuts, lib(), TASK_COST);
        groups_seen += groups.len();
        let counts = rounds_equal_serial(&ir, m, &cuts, &outputs, &groups, &format!("seed {seed}"));
        for per_prefix in &counts {
            for pass in per_prefix {
                reevaluations += pass.reevaluations;
            }
        }
        // The prefix of one node: a round for each visit and nothing is evaluated twice.
        for pass in &counts[0] {
            assert_eq!(pass.rounds, pass.visits, "seed {seed}");
            assert_eq!(pass.reevaluations, 0, "seed {seed}");
        }
    }
    assert!(groups_seen > 0, "no multi-output group in the fixtures");
    assert!(reevaluations > 0, "the conflict path ran on no random body");
}

/// Fixture A of the chunking tests (a cut whose leaves lie in two chunks) and fixture B (a pair
/// whose nodes lie in two chunks) with the exact passes in rounds of one node and of more.
#[test]
fn the_chunking_fixtures_give_the_serial_cover_in_rounds() {
    let (mut ir, m, i) = module(4);
    let x = ir.and(m, i[0], i[1], None).unwrap();
    let y = ir.and(m, i[2], i[3], None).unwrap();
    let z = ir.and(m, x, y, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    for chunk in [TASK_COST, 1] {
        let (cuts, _) = small_cuts(&ir, m, chunk);
        let counts = rounds_equal_serial(
            &ir,
            m,
            &cuts,
            &[z],
            &[],
            &format!("fixture A, chunk {chunk}"),
        );
        assert!(counts[0][0].rounds > 1, "{counts:?}");
    }

    let (mut ir, m, i) = module(4);
    let s1 = ir.xor(m, i[0], i[1], None).unwrap();
    let s2 = ir.xor(m, i[2], i[3], None).unwrap();
    let c1 = ir.and(m, i[0], i[1], None).unwrap();
    let c2 = ir.and(m, i[2], i[3], None).unwrap();
    let outs = [s1, s2, c1, c2];
    for (k, l) in outs.into_iter().enumerate() {
        ir.add_output(m, "o", k as u32, l).unwrap();
    }
    for chunk in [TASK_COST, 1] {
        let (cuts, _) = small_cuts(&ir, m, chunk);
        let (groups, pairs) = find_in(&ir, &cuts, lib(), chunk);
        assert!(pairs.chosen2 >= 2, "{pairs:?}");
        let counts = rounds_equal_serial(
            &ir,
            m,
            &cuts,
            &outs,
            &groups,
            &format!("fixture B, chunk {chunk}"),
        );
        assert!(counts[0][0].rounds > 1, "{counts:?}");
    }
}

/// A full adder whose two duals are both groups: a node is the root of two groups (one for each
/// phase), so the later root decides twice at one node. The rounds give the serial cover.
#[test]
fn both_duals_of_a_full_adder_give_the_serial_cover_in_rounds() {
    // The leaves are gates, so a negated leaf is not dearer than a plain one and both wirings tie.
    let (mut ir, m, i) = module(6);
    let g: Vec<Lit> = (0..3)
        .map(|k| ir.and(m, i[2 * k], i[2 * k + 1], None).unwrap())
        .collect();
    let x = ir.xor(m, g[0], g[1], None).unwrap();
    let s = ir.xor(m, x, g[2], None).unwrap();
    let ab = ir.and(m, g[0], g[1], None).unwrap();
    let ac = ir.and(m, g[0], g[2], None).unwrap();
    let bc = ir.and(m, g[1], g[2], None).unwrap();
    let t = ir.and(m, ab.not(), ac.not(), None).unwrap();
    let co = ir.and(m, t, bc.not(), None).unwrap().not();
    ir.add_output(m, "s", 0, s).unwrap();
    ir.add_output(m, "c", 0, co).unwrap();
    for chunk in [TASK_COST, 1] {
        let (cuts, _) = small_cuts(&ir, m, chunk);
        let (found, _) = find_in(&ir, &cuts, lib(), chunk);
        let groups = select(&found);
        let roots = |g: &Group| [g.roots[0].node, g.roots[1].node];
        let duals = groups
            .iter()
            .filter(|g| g.size == 3 && groups.iter().filter(|h| roots(h) == roots(g)).count() > 1)
            .count();
        assert!(duals >= 2, "chunk {chunk}: {groups:?}");
        rounds_equal_serial(
            &ir,
            m,
            &cuts,
            &[s, co],
            &groups,
            &format!("duals, chunk {chunk}"),
        );
    }
}

/// The worst case of the round path: every node after the first of a window fails, so each
/// round commits one node. The cover is still the serial one, and the rounds are the visits.
#[test]
fn a_failure_after_the_first_node_of_every_round_gives_the_serial_cover() {
    let mut groups_seen = 0;
    for seed in [3, 11, 23] {
        let (ir, m, outputs) = random_circuit_outputs(seed, 300);
        let (cuts, _) = small_cuts(&ir, m, TASK_COST);
        let (groups, _) = find_in(&ir, &cuts, lib(), TASK_COST);
        groups_seen += groups.len();
        let serial = area_cover_in(&ir, m, &cuts, &outputs, &groups, ExactMode::Serial);
        for threads in [1, 8] {
            for prefix in [400, u64::MAX] {
                let got = craft_kernel::run_at(threads, || {
                    area_cover_in(
                        &ir,
                        m,
                        &cuts,
                        &outputs,
                        &groups,
                        ExactMode::RoundsFailing(prefix),
                    )
                })
                .unwrap();
                assert!(
                    same_cover(&got, &serial),
                    "seed {seed}: prefix {prefix} at {threads} threads differs from the serial pass"
                );
                for pass in &got.stats.exact {
                    assert!(pass.visits > 1, "seed {seed}: {pass:?}");
                    assert_eq!(pass.rounds, pass.visits, "seed {seed}: {pass:?}");
                }
            }
        }
    }
    assert!(groups_seen > 0, "no multi-output group in the fixtures");
}

/// The cover that the flow takes (`cover_on`) at `threads` threads, for a module whose chunk cost
/// is `chunk_cost`.
fn default_cover(
    threads: usize,
    chunk_cost: u64,
    (ir, m, cuts, outputs, groups): (&BitIr, BModuleId, &Cuts, &[Lit], &[Group]),
) -> CoverResult {
    craft_kernel::run_at(threads, || {
        let cost = MinArea::new(lib());
        let obj = crate::map::objective::AreaObjective::new(&cost, &[]);
        let input = CoverInput {
            role_nodes: &[],
            ir,
            module: m,
            cuts,
            lib: lib(),
            demands: outputs,
            groups,
            exact: 2,
            exact_stop: false,
            flop_qn: &[],
            timed: None,
            live: None,
            chunk_cost,
        };
        cover_on(&input, &obj).unwrap()
    })
    .unwrap()
}

/// The default path (`cover_on`, which is what the flow runs) gives one cover at 1, 2 and 8
/// threads on bodies with multi-output groups: the serial pass on one thread, the rounds on
/// more. The counts of the rounds are the same at 2 and at 8 threads. A module that runs as one
/// task among others (chunk cost `u64::MAX`) takes the serial pass at any thread count.
#[test]
fn the_default_path_gives_one_cover_at_every_thread_count() {
    let mut groups_seen = 0;
    for seed in [3, 5, 11, 17, 23, 29] {
        let (ir, m, outputs) = random_circuit_outputs(seed, 300);
        let (cuts, _) = small_cuts(&ir, m, TASK_COST);
        let (groups, _) = find_in(&ir, &cuts, lib(), TASK_COST);
        groups_seen += groups.len();
        let body = (&ir, m, &cuts, &outputs[..], &groups[..]);
        let none = [RoundStats::default(); 2];
        let one = default_cover(1, TASK_COST, body);
        assert_eq!(
            one.stats.exact, none,
            "seed {seed}: one thread runs the serial passes"
        );
        let two = default_cover(2, TASK_COST, body);
        let eight = default_cover(8, TASK_COST, body);
        for got in [&two, &eight] {
            assert!(same_cover(got, &one), "seed {seed}: the cover differs");
            assert!(
                got.stats.exact.iter().all(|p| p.rounds > 0),
                "seed {seed}: the rounds did not run"
            );
        }
        assert_eq!(
            two.stats.exact, eight.stats.exact,
            "seed {seed}: the counts of the rounds depend on the threads"
        );
        let nested = default_cover(8, u64::MAX, body);
        assert!(same_cover(&nested, &one), "seed {seed}: nested cover");
        assert_eq!(
            nested.stats.exact, none,
            "seed {seed}: a module inside a task of the pool runs no rounds"
        );
    }
    assert!(groups_seen > 0, "no multi-output group in the fixtures");
}

// ---- the tie of equal cost -------------------------------------------------------------------

/// The cover of `ir` for `outputs` with one unit per cell and two exact passes, in `mode`.
fn unit_cover(ir: &BitIr, m: BModuleId, outputs: &[Lit], mode: ExactMode) -> CoverResult {
    let cuts = priced_cuts(ir, m);
    let input = CoverInput {
        role_nodes: &[],
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands: outputs,
        groups: &[],
        exact: 2,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost: TASK_COST,
    };
    cover_with(&input, &PerCell, mode).unwrap()
}

/// The levels of cells of a cover: the longest chain of gates (a source is level 0).
fn levels(cover: &crate::map::cover::Cover) -> u32 {
    use std::collections::BTreeMap;
    fn depth(
        cover: &crate::map::cover::Cover,
        at: &BTreeMap<u32, usize>,
        memo: &mut BTreeMap<u32, u32>,
        l: Lit,
    ) -> u32 {
        let Some(&i) = at.get(&l.raw()) else {
            return 0;
        };
        if let Some(&d) = memo.get(&l.raw()) {
            return d;
        }
        let d = 1 + cover.gates[i]
            .inputs
            .iter()
            .map(|x| depth(cover, at, memo, *x))
            .max()
            .unwrap_or(0);
        memo.insert(l.raw(), d);
        d
    }
    let at: BTreeMap<u32, usize> = cover
        .gates
        .iter()
        .enumerate()
        .map(|(i, g)| (g.root.raw(), i))
        .collect();
    let mut memo = BTreeMap::new();
    cover
        .gates
        .iter()
        .map(|g| depth(cover, &at, &mut memo, g.root))
        .max()
        .unwrap_or(0)
}

/// With one unit per cell, a tie of equal cost is decided by the arrival: on these circuits the
/// covers have no more cells than before and fewer levels (the last column of each case is the
/// number of levels when the current choice stays on a tie). The cover is the same serially and in
/// rounds at 1, 2 and 8 threads.
#[test]
fn a_tie_of_equal_cost_takes_the_shallower_cover() {
    // (seed, cells, levels now, levels with the rule that keeps the current choice)
    let cases = [
        (24u64, 7, 2, 3),
        (26, 9, 2, 3),
        (30, 7, 3, 4),
        (39, 10, 3, 4),
        (44, 12, 4, 5),
    ];
    for (seed, cells, now, before) in cases {
        let (ir, m, outs) = random_circuit_outputs(seed, 14 + (seed % 9) as usize);
        let serial = unit_cover(&ir, m, &outs, ExactMode::Serial);
        assert_eq!(serial.cover.gates.len(), cells, "seed {seed}: cells");
        assert_eq!(
            levels(&serial.cover),
            now,
            "seed {seed}: levels (before: {before})"
        );
        for threads in [1, 2, 8] {
            let rounds =
                craft_kernel::run_at(threads, || unit_cover(&ir, m, &outs, ExactMode::Rounds(1)))
                    .unwrap();
            assert!(
                same_cover(&rounds, &serial),
                "seed {seed} at {threads} threads"
            );
        }
    }
}

/// The area cover of `ir` for `outputs` with the role nodes `roles`.
fn cover_with_roles(ir: &BitIr, m: BModuleId, outputs: &[Lit], roles: &[u32]) -> CoverResult {
    let cuts = priced_cuts(ir, m);
    let cost = MinArea::new(lib());
    let obj = crate::map::objective::AreaObjective::new(&cost, &[]);
    let input = CoverInput {
        role_nodes: roles,
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands: outputs,
        groups: &[],
        exact: 2,
        exact_stop: false,
        flop_qn: &[],
        timed: None,
        live: None,
        chunk_cost: TASK_COST,
    };
    cover_with(&input, &obj, ExactMode::Serial).unwrap()
}

/// A role node needs a net in either phase and no cell of a phase of its own: when a demand
/// already reads it (in any phase) the roles add no gate, and when nothing reads it the roles add
/// the one gate that makes its net.
#[test]
fn a_role_node_adds_a_gate_only_when_no_demand_reads_it() {
    let (mut ir, m, i) = module(3);
    let t = ir.and(m, i[0], i[1], None).unwrap();
    let u = ir.and(m, i[1], i[2], None).unwrap();
    ir.add_output(m, "t", 0, t).unwrap();
    // `t` is an output in its positive phase: read, so the role adds nothing. A role in the
    // cheaper phase of its own, the complement, would add a `nand` that nothing reads.
    let plain = cover_with_roles(&ir, m, &[t], &[]);
    assert_eq!(plain.cover.gates.len(), 1, "{:?}", plain.cover.gates);
    let read = cover_with_roles(&ir, m, &[t], &[t.node().raw()]);
    assert!(same_cover(&read, &plain), "{:?}", read.cover.gates);
    // `u` is read by nothing: one gate for its net.
    let lone = cover_with_roles(&ir, m, &[t], &[u.node().raw()]);
    assert_eq!(lone.cover.gates.len(), 2, "{:?}", lone.cover.gates);
}

/// Runs `f` on the state of the area cover of `ir` after the flow pass and the selection of
/// `demands`, with the ledger.
fn with_state<R>(
    ir: &BitIr,
    m: BModuleId,
    demands: &[Lit],
    f: impl FnOnce(&State<'_, crate::map::objective::AreaObjective<'_, MinArea>>, Global) -> R,
) -> R {
    let cuts = priced_cuts(ir, m);
    let cost = MinArea::new(lib());
    let obj = crate::map::objective::AreaObjective::new(&cost, &[]);
    let (mut st, mut led) = State::new(
        ir,
        &cuts,
        lib(),
        demands,
        &[],
        &[],
        &obj,
        TASK_COST,
        AREA_VISIT,
    );
    st.flow(&mut led);
    st.select(&mut led, demands);
    f(&st, led)
}

/// The readers of a role node move to the other phase in the exact passes: the held use is the
/// only use of its phase, so it is released, and the node keeps its net in the phase they read.
#[test]
fn a_held_role_is_released_when_the_readers_moved_to_the_other_phase() {
    let (mut ir, m, i) = module(2);
    let t = ir.and(m, i[0], i[1], None).unwrap();
    ir.add_output(m, "t", 0, t).unwrap();
    with_state(&ir, m, &[], |st, mut led| {
        let n = st.loc(t.node().raw());
        let held = st.select_roles(&mut led, &[t.node().raw()]);
        let [(h, p)] = held[..] else {
            panic!("{held:?}")
        };
        assert_eq!(h, n);
        assert_eq!(led.refs[n][p], 1);
        st.bump(&mut led, n, 1 - p, true);
        st.release_roles(&mut led, &held);
        assert_eq!(led.refs[n][p], 0, "the held phase is released");
        assert!(led.refs[n][1 - p] > 0, "the node keeps a net");
    });
}

/// The held phase is an inverter of the other phase: the inverter is the only use of the other
/// phase, so releasing the held phase would leave the node without a net.
#[test]
fn a_held_role_that_is_an_inverter_keeps_its_net() {
    let (mut ir, m, i) = module(2);
    let t = ir.and(m, i[0], i[1], None).unwrap();
    ir.add_output(m, "t", 0, t).unwrap();
    with_state(&ir, m, &[], |st, mut led| {
        let n = st.loc(t.node().raw());
        let (p, q) = (0, 1);
        // Phase `q` is the cell, phase `p` an inverter of it, and the held use is the only use
        // of `p`; the inverter is the only use of `q`.
        st.bump(&mut led, n, q, true);
        led.imp[n][p] = Imp::Inv;
        led.refs[n][p] = 1;
        assert_eq!(led.refs[n][q], 1);
        st.release_roles(&mut led, &[(n, p)]);
        assert_ne!(led.refs[n], [0; 2], "the node has a net");
        assert_eq!(led.refs[n][p], 1, "the held inverter stays");
    });
}

/// A release can take the last use of a node that was released before it (the next adder reads
/// the carry of the one before): the node is held again, so the exact passes' result keeps a net
/// for every role.
#[test]
fn a_release_that_takes_the_last_use_of_an_earlier_role_holds_it_again() {
    let (mut ir, m, i) = module(3);
    let a = ir.xor(m, i[0], i[1], None).unwrap();
    let b = ir.and(m, a, i[2], None).unwrap();
    ir.add_output(m, "b", 0, b).unwrap();
    with_state(&ir, m, &[], |st, mut led| {
        let (na, nb) = (st.loc(a.node().raw()), st.loc(b.node().raw()));
        assert!(na < nb);
        // `b` is read in phase 0 by something that reads nothing of `a`; its held phase 1
        // is a cell that reads `a` in phase 0. `a` is held in phase 1.
        led.refs[nb][0] = 1;
        led.imp[nb][0] = Imp::None;
        st.bump(&mut led, nb, 1, true);
        st.bump(&mut led, na, 1, true);
        assert_ne!(led.imp[nb][1], Imp::Inv);
        assert_eq!(led.refs[na][0], 1, "the cell of `b` reads `a`");
        st.release_roles(&mut led, &[(na, 1), (nb, 1)]);
        assert_ne!(led.refs[na], [0; 2], "`a` has a net");
        assert_ne!(led.refs[nb], [0; 2], "`b` has a net");
    });
}

/// A candidate keeps its cell, cut position, six inputs of four bits and its flags apart in
/// eight bytes: the inputs never reach the flags and the flags never reach the inputs.
#[test]
fn a_packed_candidate_keeps_its_fields_apart() {
    use crate::map::engine::cands::Packed;
    for (cell, ins, cut, flags) in [
        (0u32, 0u32, 0u16, 0u8),
        (65_535, 0x00ff_ffff, u16::MAX, 0xff),
        (7, 0x0012_3456, 300, 6 | Packed::NEG),
        (1, 0x0000_0003, 2, 1 | Packed::WIRE | Packed::CONST),
    ] {
        let p = Packed::new(cell, ins, cut, flags);
        assert_eq!(
            (p.cell(), p.ins(), p.cut(), p.flags()),
            (cell, ins, cut, flags)
        );
    }
    let mut p = Packed::new(3, 0x00ab_cdef, 9, 4);
    p.set_cell(40_000);
    assert_eq!(
        (p.cell(), p.ins(), p.cut(), p.flags()),
        (40_000, 0x00ab_cdef, 9, 4)
    );
    assert_eq!(std::mem::size_of::<Packed>(), 8);
}
