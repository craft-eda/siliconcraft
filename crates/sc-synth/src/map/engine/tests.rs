//! The engine core: the waves of a body, the cut store over them, the forward pass of the
//! depths and the pair search, each with the chunks forced small so that a wave is really split.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are circuit nodes"
)]

use std::sync::{Arc, OnceLock};

use sc_bit::{BModuleId, BitIr, Lit, NodeId};
use sc_core::id::LibCellId;
use sc_kernel::{TASK_COST, determinism_check};

use super::RoundStats;
use super::body::{Body, Kind};
use super::cands::{Candidates, Packed};
use super::cuts::{self as engine_cuts, Limits};
use super::objective::Objective;
use super::state::{ExactMode, Probe, cover_on, cover_with, group_roots, visit_probe};
use super::{CoverInput, CoverResult};
use crate::map::cost::{MinArea, Site};
use crate::map::cover::cover;
use crate::map::cuts::{Cuts, Unit, enumerate, priced, priced_in};
use crate::map::multi::{Group, find_in};
use crate::map::seq::depths;
use crate::matchlib::MatchLib;

fn lib() -> &'static MatchLib {
    static LIB: OnceLock<MatchLib> = OnceLock::new();
    LIB.get_or_init(|| {
        let dir = sc_io::testdata::sky130_hd();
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
        let loaded = sc_db::LoadedLib {
            path: "sky130".to_owned(),
            digest: [0; 32],
            library: Arc::new(sc_libbuild::build(&inputs, "test").unwrap().library),
        };
        let set = sc_db::LibSet::from_libraries("tt", vec![loaded]).unwrap();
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

fn small_cuts(ir: &BitIr, m: BModuleId, chunk_cost: u64) -> (Cuts, sc_kernel::WaveStats) {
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
    let (small, stats) = engine_cuts::enumerate(&body, &Unit, lim, 1);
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
    sc_kernel::run_at(8, || {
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
                    let cell =
                        (p.flags & Packed::WIRE == 0).then(|| cd.cells()[p.cell as usize].raw());
                    (cell, p.ins, p.cut, p.flags)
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
            if p.flags & Packed::WIRE == 0 {
                let c = cd.cells()[p.cell as usize];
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
    run_chunked(ir, m, out, obj, exact, sc_kernel::TASK_COST)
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
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands: &demands,
        groups: &[],
        exact,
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
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands: &demands,
        groups: &[],
        exact: 0,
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
        ir,
        module: m,
        cuts: &cuts,
        lib: lib(),
        demands,
        groups: &groups,
        exact: 0,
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
        ir,
        module: m,
        cuts,
        lib: lib(),
        demands: outputs,
        groups,
        exact: 2,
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
            let got = sc_kernel::run_at(threads, || {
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
                let got = sc_kernel::run_at(threads, || {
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
    sc_kernel::run_at(threads, || {
        let cost = MinArea::new(lib());
        let obj = crate::map::objective::AreaObjective::new(&cost, &[]);
        let input = CoverInput {
            ir,
            module: m,
            cuts,
            lib: lib(),
            demands: outputs,
            groups,
            exact: 2,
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

// ---- the delay objectives against the clock path ----------------------------------------------

/// A delay model with numbers of its own: a pin delay from the cell and the pin, an arc that
/// also depends on the output pin, and a fanout term from the load.
struct ToyDelay;

impl crate::map::delay::MatchDelay for ToyDelay {
    fn name(&self) -> &'static str {
        "toy"
    }

    fn pin_delay(&self, cell: LibCellId, pin: u16, load_ff: f64) -> Option<crate::map::Fs> {
        Some(
            60_000 + i64::from(cell.raw() % 11) * 9_000 + i64::from(pin) * 4_000
                + (load_ff * 1_500.0) as i64,
        )
    }

    fn arc_delay(&self, cell: LibCellId, from: u16, to: u16, load_ff: f64) -> Option<crate::map::Fs> {
        self.pin_delay(cell, from, load_ff).map(|d| d + i64::from(to) * 3_000)
    }

    fn fanout_delay(&self, load_ff: f64, cell: LibCellId) -> crate::map::Fs {
        (load_ff * 2_000.0) as i64 + i64::from(cell.raw() % 3) * 1_000
    }

    fn c_ref_ff(&self) -> f64 {
        2.0
    }
}

/// The delay cover under the clock path and under the objectives on the same inputs.
fn clock_and_objective(
    (ir, m, cuts, demands, groups): (&BitIr, BModuleId, &Cuts, &[Lit], &[Group]),
    times: &crate::map::ModuleTimes,
    relax: crate::map::Relax,
    exact: u8,
) -> (
    Result<CoverResult, String>,
    Result<CoverResult, String>,
) {
    let model = ToyDelay;
    let wire = crate::timing::NoWire;
    let timed = crate::map::Timed {
        model: &model,
        wire: &wire,
        times,
        sink_caps: None,
        loads: None,
        relax,
    };
    let d = crate::map::DelayInputs {
        model: &model,
        wire: &wire,
        times,
        sink_caps: None,
        relax,
    };
    let input = CoverInput {
        ir,
        module: m,
        cuts,
        lib: lib(),
        demands,
        groups,
        exact,
        flop_qn: &[],
        timed: Some(&timed),
        live: None,
        chunk_cost: TASK_COST,
    };
    let cost = MinArea::new(lib());
    let old = crate::map::objective::timed_cover(&input, &timed, &cost).map_err(|e| format!("{e:?}"));
    let new = crate::map::timed::delay_cover(&input, &d, &cost).map_err(|e| format!("{e:?}"));
    (old, new)
}

/// The delay cover as objectives of the engine is the cover of the clock path: the same gates,
/// wires, objective of each pass, arrivals, required times and relaxations, on 200 seeded
/// random modules of 30 to 300 nodes with random arrivals and required times, both relaxations,
/// with and without groups.
#[test]
fn the_objective_delay_cover_equals_the_clock_cover() {
    let (mut taken_groups, mut relaxed, mut inverters, mut both_phases, mut errors) =
        (0usize, 0u64, 0usize, 0usize, 0usize);
    for seed in 0..200u64 {
        let gates = 30 + (seed as usize * 37) % 271;
        let (ir, m, outputs) = random_circuit_outputs(1000 + seed, gates);
        let (cuts, _) = small_cuts(&ir, m, TASK_COST);
        let (found, _) = find_in(&ir, &cuts, lib(), TASK_COST);
        let groups: &[Group] = if seed % 2 == 0 { &found } else { &[] };
        let mut rng = Rng(seed ^ 0xD1FF);
        // Demands on both phases of some outputs.
        let mut demands = outputs.clone();
        for o in &outputs {
            if rng.below(3) == 0 {
                demands.push(o.not());
            }
        }
        let mut times = crate::map::ModuleTimes::default();
        for raw in 1..=8u32 {
            let l = Lit::new(NodeId::new(raw), false);
            times.inputs.push((l, rng.below(200_000) as i64));
        }
        let mut outs: Vec<Lit> = demands.clone();
        outs.sort_by_key(|l| l.raw());
        outs.dedup();
        for l in outs {
            // From unreachable to loose.
            let r = match rng.below(4) {
                0 => crate::map::FS_INF,
                1 => 200_000 + rng.below(400_000) as i64,
                2 => 900_000 + rng.below(900_000) as i64,
                _ => 3_000_000,
            };
            times.outputs.push((l, r));
        }
        for relax in [crate::map::Relax::PerOutput, crate::map::Relax::Worst] {
            let (old, new) = clock_and_objective(
                (&ir, m, &cuts, &demands, groups),
                &times,
                relax,
                2,
            );
            match (old, new) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a.cover, b.cover, "seed {seed}, {relax:?}");
                    assert_eq!(a.cell_area.to_bits(), b.cell_area.to_bits(), "seed {seed}");
                    assert_eq!(a.objective.to_bits(), b.objective.to_bits(), "seed {seed}");
                    assert_eq!(a.stats.ties, b.stats.ties, "seed {seed}");
                    taken_groups += a.cover.gates.iter().filter(|g| !g.partners.is_empty()).count();
                    inverters += a
                        .cover
                        .gates
                        .iter()
                        .filter(|g| g.cell == lib().inverter().0)
                        .count();
                    relaxed += u64::from(a.cover.timing.as_ref().map_or(0, |t| t.relaxed));
                    both_phases += outputs
                        .iter()
                        .filter(|o| demands.contains(&o.not()))
                        .count();
                }
                (Err(a), Err(b)) => {
                    assert_eq!(a, b, "seed {seed}, {relax:?}");
                    errors += 1;
                }
                (a, b) => panic!("seed {seed}, {relax:?}: {:?} against {:?}", a.err(), b.err()),
            }
        }
    }
    assert!(taken_groups > 0, "no cover took a group");
    assert!(inverters > 0, "no cover had an inverter");
    assert!(relaxed > 0, "no output was relaxed");
    assert!(both_phases > 0, "no demand on both phases");
    assert_eq!(errors, 0, "a delay cover failed");
}

// ---- the area cover is pinned across the change of the objective trait -----------------------

/// A digest of a cover as it compares: its gates, wires, the objective after each pass and the
/// areas, by their bits.
fn cover_digest(r: &CoverResult) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    format!("{:?}|{:?}", r.cover.gates, r.cover.wires).hash(&mut h);
    for p in &r.cover.objective_passes {
        p.to_bits().hash(&mut h);
    }
    r.cell_area.to_bits().hash(&mut h);
    r.objective.to_bits().hash(&mut h);
    r.stats.ties.hash(&mut h);
    h.finish()
}

/// The area cover of 50 seeded random modules with groups, serially and in rounds, is the one
/// recorded in `area_golden.txt` (written by `UPDATE_GOLDEN=1`).
#[test]
fn the_area_cover_is_bit_for_bit_the_same_with_marks() {
    let mut lines = Vec::new();
    for seed in 0..50u64 {
        let (ir, m, outputs) = random_circuit_outputs(100 + seed, 40 + (seed as usize % 7) * 30);
        let (cuts, _) = small_cuts(&ir, m, TASK_COST);
        let (groups, _) = find_in(&ir, &cuts, lib(), TASK_COST);
        let serial = area_cover_in(&ir, m, &cuts, &outputs, &groups, ExactMode::Serial);
        let rounds = area_cover_in(&ir, m, &cuts, &outputs, &groups, ExactMode::Rounds(400));
        lines.push(format!(
            "{seed} {:016x} {:016x}",
            cover_digest(&serial),
            cover_digest(&rounds)
        ));
    }
    let got = lines.join("\n") + "\n";
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/map/engine/tests/area_golden.txt");
    if std::env::var_os("UPDATE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &got).unwrap();
    }
    let want = std::fs::read_to_string(&path).expect("area_golden.txt (UPDATE_GOLDEN=1 writes it)");
    assert_eq!(got, want);
}
