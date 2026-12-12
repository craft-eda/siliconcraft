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

use sc_api::diag::Diagnostic;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Lit, NodeKind};
use sc_check::{ConeSim, Patterns};
use sc_core::id::DpRegionId;
use sc_db::{Db, Role};
use sc_logic::frozen::{ACTIVE_EDIT, EDIT};
use sc_logic::rwr::CutBank;
use sc_logic::rwr::RewriteParams;
use sc_logic::{AigOps as _, KernelPar, Network, Storage};
use sc_pass::Pass;
use sc_pass::rewrite::{Fail, Footprint, Gain, Generator, Layout, Priority, Seeding};
use sc_pass::rewrite::{RoundCfg, RoundOut, run_round};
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
    sc_bit::text::print(ir, &Db::new().snapshot().design)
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
            sc_kernel::run_at(threads, || {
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
    let mut t = t.without_cuts().with_cut_bank().unwrap();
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
    // `sc-logic` `tests/it/frozen.rs`; the host adds no layer of its own that a result shows
}

/// Delegates to `RewriteGen` and, before each decision, requires the cut sets of the target to be
/// those of a fill of the session as it is: after every wave the refreshed bank is the fill.
struct SetsEqualFill {
    inner: RewriteGen,
    looked: std::sync::atomic::AtomicUsize,
}

impl<'a> Generator<BitTarget<'a>> for SetsEqualFill {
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
        let fill = CutBank::fill(net).unwrap();
        for id in 0..net.num_ids() {
            if net.is_live(id) && net.cut_gate(id).is_some() {
                assert_eq!(
                    bank.get(id).map(|c| c.to_vec()),
                    fill.get(id).map(|c| c.to_vec()),
                    "the cut sets of node {id} before the decision of root {}",
                    w.root
                );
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
fn after_every_wave_the_cut_sets_are_those_of_a_fill_of_the_body() {
    let mut edits = 0;
    for seed in 1..=60u64 {
        let (mut ir, m) = module_with_xors_and_a_frozen_region(seed);
        let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
        t.net_mut().start_reverse_levels();
        t.net_mut().set_frozen_active(ACTIVE_EDIT);
        let tag = sc_bit::hash::tag_of(Some(DpRegionId::new(0)));
        t.net_mut().freeze_marks(&KernelPar, &[(tag, EDIT)]);
        let mut t = t.without_cuts().with_cut_bank().unwrap();
        let g = SetsEqualFill {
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
/// none. The reader `q` of `r`, a gate of a frozen region, reads `e` after the splice, and its cut
/// sets name `r` until they are made again.
#[test]
fn a_replacement_by_an_existing_gate_makes_the_sets_of_its_readers_again() {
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
    let tag = sc_bit::hash::tag_of(Some(DpRegionId::new(0)));
    t.net_mut().freeze_marks(&KernelPar, &[(tag, EDIT)]);
    let mut t = t.without_cuts().with_cut_bank().unwrap();
    let g = SetsEqualFill {
        inner: RewriteGen::new(RewriteParams::default()),
        looked: std::sync::atomic::AtomicUsize::new(0),
    };
    let o = run_round(&mut t, &g, &Live::none(), None, &RoundCfg { claim_wave: 1 }).unwrap();
    assert_eq!(o.spliced, 1, "the root is replaced by the gate that exists");
    t.finish().unwrap();
    assert_eq!(truth(&ir, m), want);
}
