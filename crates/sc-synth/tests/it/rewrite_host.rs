//! `rewrite` on the whole stored body through the rewrite driver (`LogicCommand` for `rewrite` and
//! `rewrite -z`, `RewriteGen` on `BitTarget`): the function is kept, the result is the same at
//! any thread count, a decision that loses a claim is made again in a later wave, and the
//! revalidation of the splice (each step) keeps a stale decision out.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::verbose_bit_mask,
    reason = "tests; literals read best as a, b, m"
)]

use craft_api::diag::Diagnostic;
use craft_api::live::Live;
use craft_bit::{BModuleId, BitIr, Lit, NodeKind};
use craft_core::id::DpRegionId;
use craft_db::{Db, Role};
use craft_logic::frozen::{ACTIVE_EDIT, EDIT};
use craft_logic::rwr::RewriteParams;
use craft_logic::{AigOps as _, KernelPar, Network, Storage};
use craft_pass::Pass;
use craft_pass::rewrite::{Fail, Footprint, Gain, Generator, Layout, Priority, Seeding};
use craft_pass::rewrite::{RoundCfg, RoundOut, run_round};
use sc_check::{ConeSim, Patterns};
use sc_synth::rewrite::{BitCfg, BitTarget, RewriteGen};
use sc_synth::rewrite::{BitRepl, BitWindow};
use sc_synth::{LogicCommand, ScriptCommand, StepFaults, StepReport};

use super::logic_command::{env, live_gates, random_module, run_one, subject};

/// The truth table of every output port `o*` over every input assignment (at most 16 inputs), in
/// the order of the input nodes.
pub(crate) fn truth(ir: &BitIr, m: BModuleId) -> Vec<Vec<u64>> {
    let inputs: Vec<_> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| ir.node_kind(n) == NodeKind::Input)
        .collect();
    assert!(inputs.len() <= 16);
    let lits: Vec<Lit> = ir
        .ports_of(m)
        .into_iter()
        .map(|p| ir.port_info(p))
        .filter(|i| ir.str(i.name).starts_with('o'))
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
    let live = inputs.len() as u32;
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

fn text(ir: &BitIr) -> String {
    craft_bit::text::print(ir, &Db::new().snapshot().design)
}

fn run_host(ir: &BitIr, command: ScriptCommand) -> (BitIr, StepReport) {
    let mut s = subject(ir.clone(), 0);
    let mut pass = LogicCommand::new(command);
    pass.run(&mut s, &mut env()).unwrap();
    (s.ir, pass.report)
}

#[test]
fn the_host_keeps_the_function_and_rewrites() {
    let mut total = 0;
    for seed in 1..=16u64 {
        let (ir, m, _) = random_module(seed, 10, 200, 8);
        let want = truth(&ir, m);
        for command in [ScriptCommand::Rewrite, ScriptCommand::RewriteZ] {
            let (after, rep) = run_host(&ir, command);
            assert_eq!(truth(&after, m), want, "seed {seed}, {}", command.name());
            total += rep.spliced;
        }
    }
    assert!(total > 0, "the host replaced nothing on any module");
}

#[test]
fn the_result_is_the_same_text_at_1_8_and_16_threads() {
    for seed in [2u64, 7, 11] {
        // more roots than one wave (256), so there are several waves and retried decisions
        let (ir, _, _) = random_module(seed, 12, 900, 8);
        let at = |threads: usize| {
            craft_kernel::run_at(threads, || {
                let (after, rep) = run_host(&ir, ScriptCommand::Rewrite);
                (text(&after), rep.spliced, rep.conflicts)
            })
            .unwrap()
        };
        let one = at(1);
        assert!(one.1 > 0, "seed {seed}: nothing replaced");
        for t in [8, 16] {
            assert_eq!(at(t), one, "seed {seed}, {t} threads");
        }
    }
}

/// One round of the host on the module with waves of `wave` roots, committed.
fn round(ir: &mut BitIr, m: BModuleId, wave: usize) -> RoundOut<u32> {
    let mut t = BitTarget::open(ir, m, BitCfg::default(), &[]).unwrap();
    t.net_mut().start_reverse_levels();
    let mut t = t.without_cuts().with_cut_bank();
    let g = RewriteGen::new(RewriteParams::default());
    let o = run_round(
        &mut t,
        &g,
        &Live::none(),
        None,
        &RoundCfg { claim_wave: wave },
    )
    .unwrap();
    t.finish().unwrap();
    o
}

/// One round of the host with the lag of the frees of the cut bank given: the printed body and
/// what the bank freed and made again.
fn round_with_lag(ir: &BitIr, m: BModuleId, lag: u32) -> (String, u64, u64) {
    let mut ir = ir.clone();
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    t.net_mut().start_reverse_levels();
    let mut t = t.without_cuts().with_cut_bank().with_free_lag(lag);
    let g = RewriteGen::new(RewriteParams::default());
    run_round(
        &mut t,
        &g,
        &Live::none(),
        None,
        &RoundCfg { claim_wave: 16 },
    )
    .unwrap();
    let stats = t.cut_bank().unwrap().stats();
    t.finish().unwrap();
    (text(&ir), stats.freed, stats.made_after_free)
}

/// The lag of the frees is a policy of memory: the result is the same with none, a short lag and
/// no frees at all. A short lag frees some sets and holds some back, and makes fewer sets again
/// than none.
#[test]
fn the_lag_of_the_frees_does_not_change_the_result() {
    let (mut freed_short, mut freed_none, mut again_short, mut again_none) = (0, 0, 0, 0);
    for seed in [2u64, 7, 11] {
        let (ir, m, _) = random_module(seed, 12, 900, 8);
        let (text_none, freed_0, again_0) = round_with_lag(&ir, m, 0);
        let (text_short, freed_8, again_8) = round_with_lag(&ir, m, 8);
        let (text_all, freed_max, _) = round_with_lag(&ir, m, u32::MAX);
        assert_eq!(text_short, text_none, "seed {seed}: a lag of 8");
        assert_eq!(text_all, text_none, "seed {seed}: no frees");
        assert_eq!(freed_max, 0, "seed {seed}: nothing is freed within the lag");
        freed_none += freed_0;
        freed_short += freed_8;
        again_none += again_0;
        again_short += again_8;
    }
    assert!(
        freed_short > 0,
        "a lag of 8 frees nothing: the test checks nothing"
    );
    assert!(freed_short < freed_none, "a lag of 8 holds no set back");
    assert!(again_short <= again_none);
}

/// Decisions of one wave that meet (one frees or reads what the other frees) are not applied
/// together: the one with the lower gain is made again in a later wave on the session the first
/// left. On these modules the order of the gains is the order of the ids, so the result is the
/// serial apply, which a wave of one root gives.
#[test]
fn decisions_that_meet_in_a_wave_apply_over_two_waves_like_a_serial_apply() {
    for seed in [5u64, 7, 11, 18, 22, 31, 34, 36, 45] {
        let (ir, m, _) = random_module(seed, 8, 60, 4);
        let (mut wide, mut one) = (ir.clone(), ir.clone());
        let w = round(&mut wide, m, 256);
        let s = round(&mut one, m, 1);
        assert!(w.conflicts > 0, "seed {seed}: no decisions met");
        assert_eq!(s.conflicts, 0, "seed {seed}: a wave of one root has none");
        assert_eq!(w.spliced, s.spliced, "seed {seed}: both decisions apply");
        assert_eq!(text(&wide), text(&one), "seed {seed}: not the serial apply");
        assert_eq!(truth(&wide, m), truth(&ir, m), "seed {seed}: function");
    }
}

/// The five gates of the case `a_wave_applies_by_gain_and_not_by_completion` (one gate after
/// `rewrite`) in region 0, which has an array read on a gate of its own (`w`).
pub(crate) fn array_region() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let r = Some(DpRegionId::new(0));
    let i: Vec<Lit> = (0..6).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let g7 = ir.and(m, i[0], i[1], r).unwrap();
    let g8 = ir.and(m, i[3], i[4], r).unwrap();
    let g9 = ir.and(m, g7, g8, r).unwrap();
    let g10 = ir.and(m, i[4], g9.not(), r).unwrap();
    let g11 = ir.and(m, i[1].not(), g10.not(), r).unwrap();
    let w = ir.and(m, i[2], i[5], r).unwrap();
    ir.add_output(m, "o0", 0, g11).unwrap();
    ir.add_output(m, "o1", 0, w).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::RData(0), w)]);
    (ir, m)
}

#[test]
fn a_frozen_region_is_left_alone_by_the_host_and_rewritten_without_the_guards() {
    let (ir, m) = array_region();
    let run = |faults: StepFaults| run_one(ir.clone(), ScriptCommand::Rewrite, faults, None);
    assert_eq!(live_gates(&run(StepFaults::default()).ir, m), 6);
    // thawed: the same gates are rewritten, so the guard is what keeps them
    let thaw = StepFaults {
        thaw: true,
        ..StepFaults::default()
    };
    assert_eq!(live_gates(&run(thaw).ir, m), 2);
    // the layers of the guard (the rule of the port that skips a frozen root, the barrier of the
    // cuts, the walks of the MFFC, the rules of the merges) each have a fault and a test in
    // `craft-logic` `tests/it/frozen.rs`; the host adds no layer of its own that a result shows
}

/// The value of `n` over the assignment of the leaves: the cone of the node ends at the leaves.
fn cone_value(
    net: &impl Storage,
    n: u32,
    leaves: &[(u32, bool)],
    memo: &mut std::collections::BTreeMap<u32, bool>,
) -> bool {
    if let Some(&(_, v)) = leaves.iter().find(|&&(l, _)| l == n) {
        return v;
    }
    if n == 0 {
        return false;
    }
    if let Some(&v) = memo.get(&n) {
        return v;
    }
    let (kind, f) = net
        .cut_gate(n)
        .unwrap_or_else(|| panic!("node {n} is no gate and no leaf of the cut"));
    let [a, b] = f.map(|l| cone_value(net, l.node(), leaves, memo) ^ l.is_compl());
    let v = match kind {
        craft_logic::Kind::And => a & b,
        craft_logic::Kind::Xor => a ^ b,
    };
    memo.insert(n, v);
    v
}

/// Delegates to `RewriteGen` and, before each decision, requires every cut of the set the target
/// holds for the root, whose leaves are all alive, to have the function of the root over its
/// leaves, and the set to be the one a fresh walk of the body as it is makes (the set of a fill).
struct SetsAreSound {
    inner: RewriteGen,
    looked: std::sync::atomic::AtomicUsize,
}

impl<'a> Generator<BitTarget<'a>> for SetsAreSound {
    fn layout(&self) -> Layout {
        self.inner.layout()
    }

    fn seeding(&self) -> Seeding {
        self.inner.seeding()
    }

    fn checks(&self) -> bool {
        false
    }

    fn seeds(
        &self,
        t: &mut BitTarget<'a>,
        dirty: Option<&[u32]>,
    ) -> Result<Vec<(u32, Priority)>, Fail> {
        self.inner.seeds(t, dirty)
    }

    fn rewrite(
        &self,
        t: &BitTarget<'a>,
        w: &BitWindow,
    ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        let net = t.net();
        let bank = t.cut_bank().unwrap();
        if net.is_live(w.root) && net.cut_gate(w.root).is_some() {
            let Some(set) = bank.get(w.root) else {
                panic!("the root {} has no set when it is decided", w.root);
            };
            let fresh = craft_logic::rwr::Scratch::new(net)
                .cut_set(net, w.root)
                .map(|c| c.to_vec());
            assert_eq!(
                Some(set.to_vec()),
                fresh,
                "the set of the root {} is not the one of a fresh walk",
                w.root
            );
            for cut in set
                .iter()
                .filter(|c| c.leaves().iter().all(|&l| net.is_live(l)))
            {
                let k = cut.num_leaves();
                for row in 0..1u32 << k {
                    let leaves: Vec<(u32, bool)> = cut
                        .leaves()
                        .iter()
                        .enumerate()
                        .map(|(i, &l)| (l, row >> i & 1 == 1))
                        .collect();
                    let v =
                        cone_value(net, w.root, &leaves, &mut std::collections::BTreeMap::new());
                    assert_eq!(
                        cut.truth() >> row & 1 == 1,
                        v,
                        "root {} cut {:?} row {row}",
                        w.root,
                        cut.leaves()
                    );
                }
            }
        }
        self.looked
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.inner.rewrite(t, w)
    }

    fn footprint(&self, w: &BitWindow, r: &BitRepl, into: &mut Footprint) {
        self.inner.footprint(w, r, into);
    }
}

/// A seeded module with XOR rows (the cascade of a replacement makes fresh ones) and gates of a
/// region that an array read freezes, `n` gates.
fn module_with_xors_and_a_frozen_region(seed: u64) -> (BitIr, BModuleId) {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let region = Some(DpRegionId::new(0));
    let mut pool: Vec<Lit> = (0..6)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut tagged = None;
    for _ in 0..70 {
        let pick = |n: u64, pool: &[Lit]| pool[(n % pool.len() as u64) as usize];
        let (mut a, mut b) = (pick(next(), &pool), pick(next(), &pool));
        if next() & 1 == 1 {
            a = a.not();
        }
        if next() & 3 == 0 {
            b = b.not();
        }
        if a.node() == b.node() {
            continue;
        }
        let r = (next() % 6 == 0).then_some(region).flatten();
        let g = if next() % 3 == 0 {
            ir.xor(m, a, b, r).unwrap()
        } else {
            ir.and(m, a, b, r).unwrap()
        };
        if r.is_some() {
            tagged = Some(g);
        }
        pool.push(g);
    }
    for o in 0..4 {
        let l = pool[pool.len() - 1 - o];
        ir.add_output(m, &format!("o{o}"), 0, l).unwrap();
    }
    if let Some(t) = tagged {
        ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::RData(0), t)]);
    }
    (ir, m)
}

#[test]
fn every_cut_of_a_decided_root_with_live_leaves_has_the_function_of_the_root() {
    let mut edits = 0;
    for seed in 1..=60u64 {
        let (mut ir, m) = module_with_xors_and_a_frozen_region(seed);
        let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
        t.net_mut().start_reverse_levels();
        t.net_mut().set_frozen_active(ACTIVE_EDIT);
        let tag = craft_bit::hash::tag_of(Some(DpRegionId::new(0)));
        t.net_mut().freeze_marks(&KernelPar, &[(tag, EDIT)]);
        let mut t = t.without_cuts().with_cut_bank();
        let g = SetsAreSound {
            inner: RewriteGen::new(RewriteParams::default()),
            looked: std::sync::atomic::AtomicUsize::new(0),
        };
        let o = run_round(&mut t, &g, &Live::none(), None, &RoundCfg { claim_wave: 4 }).unwrap();
        edits += o.spliced;
    }
    assert!(edits > 0, "no edit: the test would pass on nothing");
}

/// `r = (a & b) & x` is `a & b & c & d` as `e = a & (b & x)` is, with `x = c & d` shared: the best
/// graph of `r` is the one `e` already is, so the root is replaced by an existing gate and builds
/// none. The reader `q` of `r`, a gate of a frozen region, reads `e` after the splice, and its set
/// is made again from the sets of its fanins, so no cut of it names `r`.
#[test]
fn a_replacement_by_an_existing_gate_leaves_no_cut_that_names_it_in_use() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let i: Vec<Lit> = (0..5).map(|k| ir.add_input(m, "i", k).unwrap()).collect();
    let (a, b, c, d, f) = (i[0], i[1], i[2], i[3], i[4]);
    let x = ir.and(m, c, d, None).unwrap();
    let y = ir.and(m, b, x, None).unwrap();
    let e = ir.and(m, a, y, None).unwrap();
    let ab = ir.and(m, a, b, None).unwrap();
    let r = ir.and(m, ab, x, None).unwrap();
    let q = ir.and(m, r, f, Some(DpRegionId::new(0))).unwrap();
    ir.add_output(m, "o0", 0, e).unwrap();
    ir.add_output(m, "o1", 0, q).unwrap();
    let want = truth(&ir, m);
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    t.net_mut().start_reverse_levels();
    t.net_mut().set_frozen_active(ACTIVE_EDIT);
    let tag = craft_bit::hash::tag_of(Some(DpRegionId::new(0)));
    t.net_mut().freeze_marks(&KernelPar, &[(tag, EDIT)]);
    let mut t = t.without_cuts().with_cut_bank();
    let g = SetsAreSound {
        inner: RewriteGen::new(RewriteParams::default()),
        looked: std::sync::atomic::AtomicUsize::new(0),
    };
    let o = run_round(&mut t, &g, &Live::none(), None, &RoundCfg { claim_wave: 1 }).unwrap();
    assert_eq!(o.spliced, 1, "the root is replaced by the gate that exists");
    t.finish().unwrap();
    assert_eq!(truth(&ir, m), want);
}

/// The counters of a bank land in the fields of the step report that carry their names.
#[test]
fn the_bank_counters_are_added_to_the_step_report_under_their_names() {
    let st = craft_logic::cut_bank::BankStats {
        made: 1,
        made_again: 2,
        made_after_free: 3,
        made_after_drop: 4,
        made_stale: 5,
        freed: 6,
        held_peak: 7,
        ..craft_logic::cut_bank::BankStats::default()
    };
    let mut rep = StepReport::default();
    rep.add_bank(st);
    rep.add_bank(craft_logic::cut_bank::BankStats { held_peak: 4, ..st });
    assert_eq!(
        (
            rep.cut_sets_made,
            rep.cut_sets_made_again,
            rep.cut_sets_made_after_free,
            rep.cut_sets_made_after_drop,
            rep.cut_sets_made_stale,
            rep.cut_sets_freed,
            rep.cut_sets_held_peak
        ),
        (2, 4, 6, 8, 10, 12, 7)
    );
    // a real run reports sets
    let (ir, _, _) = random_module(7, 12, 900, 8);
    let (_, rep) = run_host(&ir, ScriptCommand::Rewrite);
    assert!(rep.cut_sets_made > 0 && rep.cut_sets_held_peak > 0);
    assert_eq!(
        rep.cut_sets_made_again,
        rep.cut_sets_made_after_free + rep.cut_sets_made_after_drop + rep.cut_sets_made_stale
    );
}
