//! The Bit target of the rewrite driver hosts a rewrite that builds new gates: a toy generator
//! (the factored form of the function over a cut, priced on the session) shows the contract.
//! Evaluation reads the session in parallel; the splice revalidates each decision (root, leaves
//! alive, no loop, gain priced again) and applies it serially; a site that loses a claim is made
//! again in a later wave, and a site refused at the splice is dirty in the next round.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_check::{ConeSim, Patterns};
use sc_core::id::DpRegionId;
use sc_db::Role;
use sc_kernel::run_at;
use sc_logic::dar_refactor::{Decision as DarDecision, Marks, RefactorParams as DarParams};
use sc_logic::factor::{DecEdge, DecGraph, truth_to_graph};
use sc_logic::window::MffcScratch;
use sc_logic::{Build, Edit, Fanouts, LocalLit, Network, Storage, Tt};
use sc_pass::rewrite::{
    Gain, Generator, Layout, Priority, RoundCfg, Seeding, Target, drive, run_round,
};
use sc_synth::rewrite::{BitCfg, BitFaults, BitGraph, BitRepl, BitTarget, BitWindow, price_graph};

// ---------------------------------------------------------------------------------------------
// The toy generator

/// The toy: for each root, the best factored form over one of its cuts that frees more gates
/// than it adds (the first cut wins a tie). `only` limits the roots (local ids).
struct Factor {
    only: Option<Vec<u32>>,
}

impl<'a> Generator<BitTarget<'a>> for Factor {
    fn layout(&self) -> Layout {
        Layout::Claims
    }

    fn seeding(&self) -> Seeding {
        Seeding::DirtyAfterFirst
    }

    fn levels(&self) -> u32 {
        2
    }

    fn seeds(
        &self,
        t: &mut BitTarget<'a>,
        dirty: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Vec<Diagnostic>> {
        let mut s = t.sites(dirty);
        if let Some(only) = &self.only {
            s.retain(|(n, _)| only.contains(n));
        }
        Ok(s)
    }

    fn rewrite(
        &self,
        t: &BitTarget<'a>,
        w: &BitWindow,
    ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        let mut scratch = MffcScratch::new();
        let mut best: Option<(BitGraph, i64)> = None;
        for c in &w.cuts {
            let n = c.num_leaves();
            if n < 2 {
                continue;
            }
            let mask = if n >= 6 {
                u64::MAX
            } else {
                (1u64 << (1u32 << n)) - 1
            };
            let tt = Tt::from_u64(u8::try_from(n).unwrap(), c.truth() & mask);
            let Some(graph) = truth_to_graph(&tt) else {
                continue;
            };
            if graph.konst {
                continue;
            }
            let leaves: Vec<LocalLit> = c
                .leaves()
                .iter()
                .map(|&l| LocalLit::new(l, false))
                .collect();
            let Some(p) = price_graph(t.net(), &mut scratch, w.root, &graph, &leaves) else {
                continue;
            };
            if p.gain() > 0 && best.as_ref().is_none_or(|b| p.gain() > b.1) {
                let g = BitGraph {
                    graph,
                    leaves,
                    compl: false,
                    writes: p.writes.clone(),
                };
                best = Some((g, p.gain()));
            }
        }
        Ok(best.map(|(g, gain)| (BitRepl::Graph(g), Gain(gain))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut sc_pass::rewrite::Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}

/// A generator that proposes what it was given, for the roots it was given.
struct Fixed {
    repls: Vec<(u32, BitRepl, i64)>,
    /// Seed the next round from the dirty sites (the sites that lost a claim or were refused).
    track: bool,
}

impl<'a> Generator<BitTarget<'a>> for Fixed {
    fn layout(&self) -> Layout {
        Layout::Claims
    }

    fn seeding(&self) -> Seeding {
        if self.track {
            Seeding::DirtyAfterFirst
        } else {
            Seeding::WholeEachRound
        }
    }

    fn seeds(
        &self,
        t: &mut BitTarget<'a>,
        _: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Vec<Diagnostic>> {
        Ok(self
            .repls
            .iter()
            .filter(|(n, ..)| t.is_site(*n))
            .map(|(n, ..)| (*n, Priority(0)))
            .collect())
    }

    fn rewrite(
        &self,
        _t: &BitTarget<'a>,
        w: &BitWindow,
    ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        Ok(self
            .repls
            .iter()
            .find(|(n, ..)| *n == w.root)
            .map(|(_, r, g)| (r.clone(), Gain(*g))))
    }

    fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut sc_pass::rewrite::Footprint) {
        into.reads.extend(r.reads_of_repl());
        into.writes.extend_from_slice(r.writes_of_repl());
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers

/// A graph that is one leaf: the root is replaced by that leaf.
fn wire(leaves: u32, leaf: u32) -> DecGraph {
    DecGraph {
        leaves,
        nodes: Vec::new(),
        root: DecEdge {
            node: leaf,
            compl: false,
        },
        konst: false,
    }
}

fn graph_repl(graph: DecGraph, leaves: &[u32], writes: &[u32]) -> BitRepl {
    BitRepl::Graph(BitGraph {
        graph,
        leaves: leaves.iter().map(|&n| LocalLit::new(n, false)).collect(),
        compl: false,
        writes: writes.to_vec(),
    })
}

/// The function of every output `y*` of module `m`, on every input pattern (up to 16 inputs):
/// the rows of the cone of the outputs, on the shared simulation kernel.
fn truth_rows(ir: &BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let inputs: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_kind(n) == NodeKind::Input)
        .collect();
    assert!(inputs.len() <= 16);
    let lits: Vec<Lit> = ir
        .ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|i| ir.str(i.name).starts_with('y'))
        .map(|i| Lit::from_raw(i.driver))
        .collect();
    let sim = ConeSim::new(ir, m, &lits).unwrap();
    let words = (1u32 << inputs.len()).div_ceil(64).max(1);
    let mut rows = Vec::new();
    for leaf in sim.leaves() {
        let k = inputs.iter().position(|n| n == leaf).unwrap();
        for w in 0..words {
            let mut x = 0u64;
            for j in 0..64u32 {
                let p = u64::from(w) * 64 + u64::from(j);
                x |= (p >> k & 1) << j;
            }
            rows.push(x);
        }
    }
    let values = sim.run(&Patterns::from_rows(words, rows).unwrap()).unwrap();
    let live = u32::try_from(inputs.len()).unwrap();
    lits.iter()
        .map(|&l| {
            (0..words)
                .map(|w| {
                    let v = values.word(l, w).unwrap();
                    if live >= 6 {
                        v
                    } else {
                        v & ((1u64 << (1u32 << live)) - 1)
                    }
                })
                .collect()
        })
        .collect()
}

fn gate_count(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

/// Inputs a, b, c, d, e; `g1 = a & b`, `g2 = a & c`, `g3 = b & c`, `g4 = g2 & g3`,
/// `r = g1 & g4` (the function `a & b & c`) and the output `y = r`. The local ids follow the
/// creation order from 1: a to e are 1 to 5, g1 to g4 are 6 to 9, r is 10.
fn cone() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let _d = ir.add_input(m, "d", 0).unwrap();
    let _e = ir.add_input(m, "e", 0).unwrap();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, a, c, None).unwrap();
    let g3 = ir.and(m, b, c, None).unwrap();
    let g4 = ir.and(m, g2, g3, None).unwrap();
    let r = ir.and(m, g1, g4, None).unwrap();
    ir.add_output(m, "y", 0, r).unwrap();
    (ir, m)
}

const A: u32 = 1;
const B: u32 = 2;
const C: u32 = 3;
const D: u32 = 4;
const G1: u32 = 6;
const G2: u32 = 7;
const G3: u32 = 8;
const G4: u32 = 9;
const R: u32 = 10;

/// `a & b & c` over the leaves `a, b, c` (0, 1, 2): `(a & b) & c`.
fn and3() -> DecGraph {
    let e = |node, compl| DecEdge { node, compl };
    DecGraph {
        leaves: 3,
        nodes: vec![[e(0, false), e(1, false)], [e(3, false), e(2, false)]],
        root: e(4, false),
        konst: false,
    }
}

/// The graph repl for `r` of [`cone`]: `a & b & c` over the leaves a, b, c.
fn cone_repl(writes: &[u32]) -> BitRepl {
    graph_repl(and3(), &[A, B, C], writes)
}

// ---------------------------------------------------------------------------------------------
// The price

#[test]
fn a_graph_is_priced_on_the_session_with_the_mffc_above_its_leaves() {
    let (mut ir, m) = cone();
    let t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let leaves = [A, B, C].map(|n| LocalLit::new(n, false));
    let mut scratch = MffcScratch::new();
    let p = price_graph(t.net(), &mut scratch, R, &and3(), &leaves).unwrap();
    // r, g1, g4, g2 and g3 go (5); the graph adds two gates, and `a & b` is g1, which is in the
    // MFFC, so it counts as new.
    assert_eq!((p.saved, p.added, p.gain()), (5, 2, 3));
    assert_eq!(p.writes, vec![G1, G2, G3, G4, R]);
}

#[test]
fn the_level_rule_refuses_a_graph_that_makes_the_root_later() {
    // r = (a & b) & (c & d) is at level 2 and frees 3 gates.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, c, d, None).unwrap();
    let r = ir.and(m, g1, g2, None).unwrap();
    ir.add_output(m, "y", 0, r).unwrap();
    let t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let leaves = [1, 2, 3, 4].map(|n| LocalLit::new(n, false));
    let e = |node, compl| DecEdge { node, compl };
    let graph = |nodes: Vec<[DecEdge; 2]>| DecGraph {
        leaves: 4,
        nodes,
        root: e(6, false),
        konst: false,
    };
    let mut scratch = MffcScratch::new();
    // `(a & c) & (b & d)` is at level 2 as well: priced, 3 freed for 3 added.
    let same = graph(vec![
        [e(0, false), e(2, false)],
        [e(1, false), e(3, false)],
        [e(4, false), e(5, false)],
    ]);
    let p = price_graph(t.net(), &mut scratch, 7, &same, &leaves).unwrap();
    assert_eq!((p.saved, p.added, p.gain()), (3, 3, 0));
    // `((a & b) & c) & d` is at level 3: replacing r by it would make r later, so it is no
    // candidate although it adds no more gates than it frees.
    let deeper = graph(vec![
        [e(0, false), e(1, false)],
        [e(4, false), e(2, false)],
        [e(5, false), e(3, false)],
    ]);
    assert_eq!(
        price_graph(t.net(), &mut scratch, 7, &deeper, &leaves),
        None
    );
}

// ---------------------------------------------------------------------------------------------
// The toy through the driver

fn run_factor(ir: &mut BitIr, m: BModuleId, wave: usize) -> (usize, usize, usize, usize) {
    let mut t = BitTarget::open(ir, m, BitCfg::default(), &[]).unwrap();
    let g = Factor { only: None };
    let mut total = (0, 0, 0, 0);
    drive(
        50,
        g.seeding(),
        |_, dirty| -> Result<sc_pass::rewrite::Step<u32>, Vec<Diagnostic>> {
            let o = run_round(
                &mut t,
                &g,
                &Live::none(),
                dirty,
                &RoundCfg { claim_wave: wave },
            )?;
            total.0 += o.spliced;
            total.1 += o.conflicts;
            total.2 += o.windows;
            total.3 += o.cycles;
            if o.spliced == 0 && o.conflicts == 0 {
                return Ok(sc_pass::rewrite::Step::End {
                    stop: "fixpoint",
                    counted: false,
                });
            }
            Ok(sc_pass::rewrite::Step::Go(o.dirty))
        },
    )
    .unwrap();
    t.finish().unwrap();
    total
}

#[test]
fn the_cone_is_factored_and_the_function_is_kept() {
    let (mut ir, m) = cone();
    let before = ir.clone();
    let counts = run_factor(&mut ir, m, 256);
    assert_eq!(gate_count(&before, m), 5);
    assert_eq!(gate_count(&ir, m), 2, "a & b & c is two gates");
    assert_eq!(counts.0, 1, "one splice: {counts:?}");
    assert_eq!(truth_rows(&ir, m), truth_rows(&before, m));
}

/// A random AND graph over 12 inputs with a lot of shared and repeated structure.
fn random_ands(seed: u64, n: usize) -> (BitIr, BModuleId) {
    let mut s = seed;
    let mut next = move || {
        s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let mut lits: Vec<Lit> = (0..12)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut outs = Vec::new();
    for k in 0..n {
        // the operands come from the last 14 literals: deep cones with reuse
        let lo = lits.len().saturating_sub(14);
        let pick = |r: u64, l: &[Lit]| {
            let x = l[lo + usize::try_from(r >> 1).unwrap() % (l.len() - lo)];
            if r & 1 == 1 { x.not() } else { x }
        };
        let a = pick(next(), &lits);
        let b = pick(next(), &lits);
        let g = ir.and(m, a, b, None).unwrap();
        lits.push(g);
        if k % 9 == 0 {
            outs.push(g);
        }
    }
    for (i, l) in outs.into_iter().enumerate() {
        ir.add_output(m, &format!("y{i}"), 0, l).unwrap();
    }
    (ir, m)
}

fn factored(threads: usize, wave: usize) -> (BitIr, (usize, usize, usize, usize)) {
    run_at(threads, move || {
        let (mut ir, m) = random_ands(5, 600);
        let c = run_factor(&mut ir, m, wave);
        (ir, c)
    })
    .unwrap()
}

#[test]
fn a_random_graph_keeps_its_function_and_is_the_same_at_any_thread_count() {
    let (before, m) = random_ands(5, 600);
    for (wave, expect) in [(8usize, (16, 2, 98, 0)), (256, (16, 6, 137, 0))] {
        let (one, counts) = factored(1, wave);
        // (splices, conflicts, windows, cycles) over all rounds
        assert_eq!(counts, expect, "wave {wave}");
        assert_eq!(gate_count(&one, m), 26, "wave {wave}");
        assert_eq!(truth_rows(&one, m), truth_rows(&before, m), "wave {wave}");
        for threads in [8, 16] {
            let (ir, again) = factored(threads, wave);
            assert_eq!(again, counts, "wave {wave}, {threads} threads");
            assert!(ir.content_eq(&one), "wave {wave}, {threads} threads");
        }
    }
}

// ---------------------------------------------------------------------------------------------
// A claim conflict is retried in a later wave

#[test]
fn the_retry_sees_the_state_the_splice_left() {
    struct Moving;
    impl<'a> Generator<BitTarget<'a>> for Moving {
        fn layout(&self) -> Layout {
            Layout::Claims
        }
        fn seeding(&self) -> Seeding {
            Seeding::WholeEachRound
        }
        fn seeds(
            &self,
            t: &mut BitTarget<'a>,
            _: Option<&[u32]>,
        ) -> Result<Vec<(u32, Priority)>, Vec<Diagnostic>> {
            Ok(t.sites(None).into_iter().filter(|(n, _)| *n >= 6).collect())
        }
        fn rewrite(
            &self,
            t: &BitTarget<'a>,
            w: &BitWindow,
        ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
            // u (local 6) is replaced by x (5): a wire. v (7) is replaced by the gate that
            // feeds it when its window is made: u in the first wave, x after u is spliced.
            if w.root == 6 {
                return Ok(Some((graph_repl(wire(1, 0), &[5], &[6]), Gain(2))));
            }
            let fanins = t.net().gate_of(w.root).unwrap().fanins;
            let leaf = fanins
                .iter()
                .map(|l| l.node())
                .find(|&n| t.net().gate_of(n).is_some())
                .unwrap();
            Ok(Some((
                graph_repl(wire(1, 0), &[leaf], &[w.root, 6]),
                Gain(1),
            )))
        }
        fn footprint(&self, _w: &BitWindow, r: &BitRepl, into: &mut sc_pass::rewrite::Footprint) {
            into.reads.extend(r.reads_of_repl());
            into.writes.extend_from_slice(r.writes_of_repl());
        }
    }
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let u = ir.and(m, x, c, None).unwrap();
    let v = ir.and(m, u, d, None).unwrap();
    ir.add_output(m, "y", 0, v).unwrap();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let o = run_round(
        &mut t,
        &Moving,
        &Live::none(),
        None,
        &RoundCfg { claim_wave: 8 },
    )
    .unwrap();
    // wave 1 holds u and v: u splices, v conflicts; wave 2 holds v alone.
    assert_eq!(
        (o.sites, o.windows, o.proposed, o.spliced, o.conflicts),
        (2, 3, 3, 2, 1),
        "{o:?}"
    );
    t.finish().unwrap();
    // u became x; v, made again, read x as its gate fanin and became x: one gate is left
    assert_eq!(gate_count(&ir, m), 1);
}

// ---------------------------------------------------------------------------------------------
// Revalidation at the splice

/// The window of `root` on `t`.
fn window(t: &mut BitTarget<'_>, root: u32) -> BitWindow {
    t.prepare(0, &[root]).unwrap().pop().unwrap().unwrap()
}

#[test]
fn a_root_that_is_no_longer_a_site_is_refused() {
    let (mut ir, m) = cone();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let w = window(&mut t, R);
    // `r` is replaced by `a` below the target: the splice must not touch what is no gate.
    t.net_mut().replace(R, LocalLit::new(A, false), true);
    assert!(t.splice(&w, cone_repl(&[R])).unwrap().is_none());
}

#[test]
fn a_root_that_a_role_holds_is_refused() {
    let (mut ir, m) = cone();
    let r = ir.nodes_of(m).into_iter().last().unwrap();
    ir.set_arith_ports(
        m,
        DpRegionId::new(0),
        vec![(Role::Sum(0), Lit::new(r, false))],
    );
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    // The window is made by hand of a root that is no site, so the splice meets it as a stale
    // decision: the role holds `r`.
    let w = BitWindow {
        root: R,
        cuts: Vec::new(),
    };
    assert!(!t.is_site(R));
    assert!(t.splice(&w, cone_repl(&[R])).unwrap().is_none());
}

/// Inputs a, b, c, d; `p = a & b`, `g1 = p & c`, `g2 = p & d`, `r = g1 & g2` (`p & c & d`) and
/// `q = b & d`; the outputs are `r` and `z = q`. The local ids are 1 to 4, then p 5, g1 6, g2 7,
/// r 8 and q 9. `r` over the leaves p, c, d is priced at 3 freed and 2 added.
fn shared_leaf() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let p = ir.and(m, a, b, None).unwrap();
    let g1 = ir.and(m, p, c, None).unwrap();
    let g2 = ir.and(m, p, d, None).unwrap();
    let r = ir.and(m, g1, g2, None).unwrap();
    let q = ir.and(m, b, d, None).unwrap();
    ir.add_output(m, "y", 0, r).unwrap();
    ir.add_output(m, "z", 0, q).unwrap();
    (ir, m)
}

#[test]
fn a_leaf_that_died_is_refused() {
    let (mut ir, m) = shared_leaf();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let w = window(&mut t, 8);
    let repl = graph_repl(and3(), &[5, 3, 4], &[6, 7, 8]);
    // An earlier splice of the wave replaced the leaf `p` by `q` (a gate of the same level).
    // The graph still pays on the session (3 freed, 2 added: the lookup of a gate over the dead
    // leaf finds none), so only the check of the leaves refuses it.
    t.net_mut().replace(5, LocalLit::new(9, false), true);
    assert!(!t.net().is_live(5));
    let mut scratch = MffcScratch::new();
    let leaves = [5, 3, 4].map(|n| LocalLit::new(n, false));
    let p = price_graph(t.net(), &mut scratch, 8, &and3(), &leaves).unwrap();
    assert_eq!(p.gain(), 1);
    assert!(t.splice(&w, repl).unwrap().is_none());
}

#[test]
fn a_graph_that_closes_a_loop_through_a_leaf_is_dropped_by_the_driver() {
    // x = a & b, y = x & c, z = y & a. `x` replaced by a graph that reads `z`.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    let z = ir.and(m, y, a, None).unwrap();
    ir.add_output(m, "y", 0, z).unwrap();
    let before = ir.clone();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let g = Fixed {
        repls: vec![(4, graph_repl(wire(1, 0), &[6], &[4]), 1)],
        track: false,
    };
    let o = run_round(&mut t, &g, &Live::none(), None, &RoundCfg::default()).unwrap();
    assert_eq!((o.cycles, o.spliced), (1, 0), "{o:?}");
    t.finish().unwrap();
    assert!(ir.content_eq(&before));
}

/// The refactor arm of `&dc2`: a decision whose leaf reads the root is dropped by the driver before
/// the splice (`cycles`), also when the price is bypassed (`skip_reprice`), so the guard that
/// carries "no loop" is `closes_cycle` and not the price.
#[test]
fn a_dar_refactor_through_a_leaf_that_reads_the_root_is_dropped_by_the_driver() {
    // x = a & b, y = x & c, z = y & a. `x` replaced by a graph that reads `z`.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    let z = ir.and(m, y, a, None).unwrap();
    ir.add_output(m, "y", 0, z).unwrap();
    let before = ir.clone();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[])
        .unwrap()
        .with_faults(BitFaults {
            skip_reprice: true,
            ..BitFaults::default()
        });
    let cand = DarDecision {
        cut: vec![6],
        marks: Marks::Supp,
        graph: wire(1, 0),
        gain: 1,
        level: 0,
        required: i64::from(i32::MAX),
        params: DarParams {
            update_level: false,
            use_zeros: false,
        },
    };
    let repl = BitRepl::DarRefactor {
        cand: Box::new(cand),
        cone: Vec::new(),
        writes: vec![4],
    };
    let g = Fixed {
        repls: vec![(4, repl, 1)],
        track: false,
    };
    let o = run_round(&mut t, &g, &Live::none(), None, &RoundCfg::default()).unwrap();
    assert_eq!((o.cycles, o.spliced), (1, 0), "{o:?}");
    t.finish().unwrap();
    assert!(ir.content_eq(&before));
}

#[test]
fn a_gain_that_fell_is_priced_again_and_the_splice_reports_it() {
    let (mut ir, m) = cone();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let w = window(&mut t, R);
    // Priced on the start: 5 freed, 2 added. Then `g2` gets a reader of its own below the
    // target (a new output): it is no longer in the MFFC, so 4 are freed: gain 2, not 3.
    t.net_mut()
        .and(LocalLit::new(G2, false), LocalLit::new(D, false));
    let s = t
        .splice(&w, cone_repl(&[G1, G2, G3, G4, R]))
        .unwrap()
        .unwrap();
    assert_eq!(s.gain, 2);
    assert_eq!(s.mffc, vec![G1, G3, G4, R]);
}

#[test]
fn a_gain_that_is_no_longer_positive_drops_the_site() {
    let (mut ir, m) = cone();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let w = window(&mut t, R);
    // `g4` gets a reader of its own: the MFFC is `r` and `g1`, 2 freed for 2 added.
    let _ = t
        .net_mut()
        .and(LocalLit::new(G4, false), LocalLit::new(D, false));
    let before = t.net().num_ids();
    assert!(
        t.splice(&w, cone_repl(&[G1, G2, G3, G4, R]))
            .unwrap()
            .is_none()
    );
    assert_eq!(t.net().num_ids(), before, "nothing was built");
}

/// A fanout-free chain `g_i = g_{i-1} & x_i` of 200 gates over 201 inputs: the local ids are 1 to
/// 201 for `x_0 .. x_200` and 202 to 401 for `g_1 .. g_200`.
fn chain() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let x: Vec<Lit> = (0..=200)
        .map(|i| ir.add_input(m, &format!("x{i}"), 0).unwrap())
        .collect();
    let mut g = ir.and(m, x[0], x[1], None).unwrap();
    for xi in &x[2..] {
        g = ir.and(m, g, *xi, None).unwrap();
    }
    ir.add_output(m, "y", 0, g).unwrap();
    (ir, m)
}

#[test]
fn the_nodes_a_graph_window_writes_are_those_of_its_cut_not_of_the_chain() {
    let (mut ir, m) = chain();
    let t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    // The top gate is 401; the cut is {g_198 (399), x_199 (200), x_200 (201)}. The graph
    // `(x_199 & x_200) & g_198` frees g_199 and g_200 and adds two gates.
    let e = |node, compl| DecEdge { node, compl };
    let graph = DecGraph {
        leaves: 3,
        nodes: vec![[e(1, false), e(2, false)], [e(3, false), e(0, false)]],
        root: e(4, false),
        konst: false,
    };
    let leaves = [399, 200, 201].map(|n| LocalLit::new(n, false));
    let mut scratch = MffcScratch::new();
    let p = price_graph(t.net(), &mut scratch, 401, &graph, &leaves).unwrap();
    assert_eq!((p.saved, p.added, p.gain()), (2, 2, 0));
    assert_eq!(
        p.writes,
        vec![400, 401],
        "the MFFC stops at the leaves of the cut"
    );
}

#[test]
fn a_site_refused_at_the_splice_is_dirty_in_the_next_round() {
    let (mut ir, m) = shared_leaf();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    // The leaf `p` is gone before the round: the proposal for `r` reads a dead node.
    t.net_mut().replace(5, LocalLit::new(9, false), true);
    let g = Fixed {
        repls: vec![(8, graph_repl(and3(), &[5, 3, 4], &[6, 7, 8]), 1)],
        track: true,
    };
    let o = run_round(&mut t, &g, &Live::none(), None, &RoundCfg::default()).unwrap();
    assert_eq!(
        (o.windows, o.proposed, o.spliced, o.conflicts),
        (1, 1, 0, 0),
        "{o:?}"
    );
    assert_eq!(o.dirty, vec![8]);
}

#[test]
fn a_constant_is_spliced_although_a_leaf_of_its_cut_died() {
    // p = c & d; x1 = p & b; x2 = p & !b; z = x1 & x2 is 0 over the cut {b, p}.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let p = ir.and(m, c, d, None).unwrap();
    let x1 = ir.and(m, p, b, None).unwrap();
    let x2 = ir.and(m, p, b.not(), None).unwrap();
    let z = ir.and(m, x1, x2, None).unwrap();
    ir.add_output(m, "y", 0, z).unwrap();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let w = window(&mut t, 7);
    let cut = *w.cuts.iter().find(|c| c.leaves() == [1, 4]).unwrap();
    let writes = t.mffc(7);
    assert_eq!(
        writes,
        vec![4, 5, 6, 7],
        "a constant frees the whole cone, the leaf p included"
    );
    let repl = BitRepl::Lit {
        lit: LocalLit::FALSE,
        cut,
        writes,
    };
    // The leaf p is replaced by `c` below the target; z is still 0.
    t.net_mut().replace(4, LocalLit::new(2, false), true);
    assert!(!t.net().is_live(4));
    assert!(t.splice(&w, repl).unwrap().is_some());
}

#[test]
fn a_merge_in_the_cascade_keeps_the_levels_exact() {
    // r1 = root & y and r2 = new & y; root becomes new, so r1 has the operands of r2 and is
    // merged into it, and the readers of r1 read r2. Every gate stays above its fanins.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let y = ir.add_input(m, "y", 0).unwrap();
    let root = ir.and(m, a, b, None).unwrap();
    let new = ir.and(m, a, c, None).unwrap();
    let r1 = ir.and(m, root, y, None).unwrap();
    let r2 = ir.and(m, new, y, None).unwrap();
    let t1 = ir.and(m, r1, c, None).unwrap();
    let t2 = ir.and(m, r2, a, None).unwrap();
    let t3 = ir.and(m, t1, b, None).unwrap();
    ir.add_output(m, "o1", 0, t3).unwrap();
    ir.add_output(m, "o2", 0, t2).unwrap();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let w = window(&mut t, 5);
    let repl = graph_repl(wire(1, 0), &[6], &[5]);
    assert!(!t.closes_cycle(&w, &repl));
    let s = t.splice(&w, repl).unwrap().unwrap();
    assert_eq!(s.gain, 1);
    // r1 (7) is gone, merged into r2 (8)
    assert!(!t.net().is_live(7));
    for n in 1..t.net().num_ids() {
        if let Some(g) = t.net().gate_of(n) {
            for f in g.fanins {
                assert!(
                    t.net().level(n) > t.net().level(f.node()),
                    "gate {n} is not above its fanin {}",
                    f.node()
                );
            }
        }
    }
}
