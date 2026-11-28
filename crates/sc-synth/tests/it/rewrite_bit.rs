//! The Bit IR target of the rewrite driver: cuts per wave, claims over MFFCs, the constant fold
//! as its first generator, the check `RewriteRefinement` and the same result at any thread count.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_api::live::Live;
use sc_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use sc_db::DpRegionTable;
use sc_kernel::{Env, run_at};
use sc_pass::rewrite::RoundCfg;
use sc_pass::{Check, CheckKind, IrKind, OutputBy, Pass, PassMeta, Subject, run_pass};
use sc_synth::rewrite::{BitCfg, FoldReport, RewriteRefinement, fold_constants};
use sc_synth::{BitRefinement, BitSubject, SynthKnobs};

fn env() -> Env {
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "rewrite".into();
    env.seed = 1;
    env
}

fn subject(ir: BitIr) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    }
}

fn gates(ir: &BitIr, m: BModuleId) -> Vec<NodeId> {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .collect()
}

/// `z = (a & b) & (a & !b)` is 0 over the cut `{a, b}`; `g = z ^ c`. Outputs `z` and `g`.
fn constant_cone() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.and(m, a, b, None).unwrap();
    let x2 = ir.and(m, a, b.not(), None).unwrap();
    let z = ir.and(m, x1, x2, None).unwrap();
    let g = ir.xor(m, z, c, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    ir.add_output(m, "g", 0, g).unwrap();
    (ir, m)
}

/// The pass of the tests: the constant fold under the check `RewriteRefinement`.
struct Fold {
    report: FoldReport,
    round: RoundCfg,
}

impl Pass<BitSubject> for Fold {
    type Evidence = ();

    fn meta(&self) -> PassMeta {
        PassMeta::new(
            "fold_test",
            "The constant fold of the rewrite driver",
            IrKind::Bit,
        )
        .with_phases(&["rewrite_check"])
        .with_check(CheckKind::Output {
            by: OutputBy::Simulate {
                patterns: "synth.self_check_patterns",
            },
        })
    }

    fn run(&mut self, s: &mut BitSubject, env: &mut Env) -> Result<(), Diagnostic> {
        self.report = fold_constants(&mut s.ir, BitCfg::default(), &self.round, 20, &env.live)
            .map_err(|mut d| d.remove(0))?;
        Ok(())
    }
}

fn fold_pass() -> Fold {
    Fold {
        report: FoldReport::default(),
        round: RoundCfg::default(),
    }
}

#[test]
fn a_constant_cone_is_replaced_and_swept() {
    let (ir, m) = constant_cone();
    let mut s = subject(ir);
    let mut pass = fold_pass();
    run_pass(&mut env(), &mut pass, &mut s, &RewriteRefinement).unwrap();
    // z, x1 and x2 go in one splice; g reads the constant now and is itself a function of c
    // alone, which the fold over `{c}` does not see as a constant.
    assert_eq!(pass.report.spliced, 1);
    let live = gates(&s.ir, m);
    assert_eq!(live.len(), 1, "only g is left: {live:?}");
    let ports = s.ir.ports_of(m);
    let driver = |name: &str| {
        ports
            .iter()
            .map(|&p| s.ir.port_info(p))
            .find(|i| s.ir.str(i.name) == name)
            .map(|i| Lit::from_raw(i.driver))
            .unwrap()
    };
    assert_eq!(driver("z"), Lit::FALSE);
    assert_eq!(s.ir.fanins(live[0])[0], Lit::FALSE, "g reads the constant");
}

#[test]
fn the_check_catches_a_wrong_replacement() {
    // The input and a copy whose output `z` is driven by 1 instead: not a refinement.
    let (ir, m) = constant_cone();
    let before = subject(ir.clone());
    let mut wrong = ir;
    let z = wrong
        .ports_of(m)
        .into_iter()
        .find(|&p| wrong.str(wrong.port_info(p).name) == "z")
        .unwrap();
    wrong.set_port_driver(m, z, Lit::TRUE).unwrap();
    let after = subject(wrong);
    let found = RewriteRefinement
        .check(&before, &after, &(), &env(), 256)
        .unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].unit, "top");
    assert!(found[0].what.starts_with("z["), "{}", found[0].what);
    // BitRefinement is the check for a pass that adds nothing; a rewrite of cones is not one.
    let _ = BitRefinement;
}

/// `t1 = t2 & !t2` and `t2 = p & !p`, both constant; `t2` is in the MFFC of `t1`.
fn nested() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let p = ir.and(m, a, b, None).unwrap();
    let t2 = ir.and(m, p, p.not(), None).unwrap();
    let t1 = ir.and(m, t2, t2.not(), None).unwrap();
    ir.add_output(m, "y", 0, t1).unwrap();
    (ir, m)
}

#[test]
fn nested_windows_claim_the_same_nodes_and_the_larger_gain_wins() {
    let (mut ir, m) = nested();
    let live = Live::none();
    let rep = fold_constants(&mut ir, BitCfg::default(), &RoundCfg::default(), 20, &live).unwrap();
    // Round 1: t1 (gain 3: t1, t2, p) is spliced first; t2 (gain 2) writes nodes that t1
    // wrote and is dropped. Round 2: t2 is dead, nothing is left.
    assert_eq!(rep.spliced, 1);
    assert_eq!(rep.conflicts, 1);
    assert_eq!(gates(&ir, m).len(), 0);
}

#[test]
fn windows_that_share_a_leaf_both_go() {
    // Two constant roots over the same leaf `u`; `u` is read by both, so it is in neither MFFC.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let u = ir.and(m, a, b, None).unwrap();
    let z1 = ir.and(m, u, u.not(), None).unwrap();
    let z2 = ir.xor(m, u, u, None).unwrap();
    ir.add_output(m, "y1", 0, z1).unwrap();
    ir.add_output(m, "y2", 0, z2).unwrap();
    ir.add_output(m, "u", 0, u).unwrap();
    let rep = fold_constants(
        &mut ir,
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap();
    assert_eq!(rep.spliced, 2);
    assert_eq!(rep.conflicts, 0);
    assert_eq!(gates(&ir, m).len(), 1, "u stays");
}

/// The cut of a root over a leaf set that a later round makes constant: a gate that reads a
/// folded one is a site in the next round (the rewired reader is dirty).
#[test]
fn a_reader_of_a_folded_gate_is_seeded_again() {
    // z = a & !a (0); g = z & b; h = g ^ g?? h reads g: g folds only through z. After round 1
    // g = 0 & b is constant over {z, b}... the cut of g has leaf z in round 1 already, so g is
    // found in round 1 too; the test checks the fixpoint: no gate is left.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let z = ir.and(m, a, a.not(), None).unwrap();
    let g = ir.and(m, z, b, None).unwrap();
    let h = ir.xor(m, g, a, None).unwrap();
    ir.add_output(m, "h", 0, h).unwrap();
    let rep = fold_constants(
        &mut ir,
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap();
    assert!(rep.spliced >= 1);
    let left = gates(&ir, m);
    // h = 0 ^ a stays (it is a function of a; no constant cut).
    assert_eq!(left.len(), 1, "{left:?}");
}

/// A random AND/XOR graph with constant cones in it.
fn random_ir(seed: u64, n: usize) -> BitIr {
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
    let mut lits: Vec<Lit> = (0..16)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut outs = Vec::new();
    for k in 0..n {
        let pick = |r: u64, l: &[Lit]| {
            let x = l[usize::try_from(r >> 1).unwrap() % l.len()];
            if r & 1 == 1 { x.not() } else { x }
        };
        let a = pick(next(), &lits);
        let g = match next() % 8 {
            0 => ir.and(m, a, a.not(), None).unwrap(),
            1 => ir.xor(m, a, a, None).unwrap(),
            2 | 3 => {
                let b = pick(next(), &lits);
                ir.xor(m, a, b, None).unwrap()
            }
            _ => {
                let b = pick(next(), &lits);
                ir.and(m, a, b, None).unwrap()
            }
        };
        lits.push(g);
        if k % 7 == 0 {
            outs.push(g);
        }
    }
    for (i, l) in outs.into_iter().enumerate() {
        ir.add_output(m, &format!("o{i}"), 0, l).unwrap();
    }
    ir
}

fn folded(threads: usize, wave: usize) -> (BitIr, FoldReport) {
    run_at(threads, move || {
        let mut ir = random_ir(11, 1500);
        let rep = fold_constants(
            &mut ir,
            BitCfg::default(),
            &RoundCfg { claim_wave: wave },
            30,
            &Live::none(),
        )
        .unwrap();
        (ir, rep)
    })
    .unwrap()
}

#[test]
fn the_fold_is_the_same_at_any_thread_count_and_refines_the_input() {
    for wave in [16usize, 400] {
        let (one, rep) = folded(1, wave);
        assert!(rep.spliced > 0, "the random graph has constants");
        for threads in [8, 16] {
            let (ir, again) = folded(threads, wave);
            assert_eq!(again, rep, "wave {wave}, {threads} threads");
            assert!(ir.content_eq(&one), "wave {wave}, {threads} threads");
        }
    }
    // The check on the whole graph: the fold refines its input.
    let mut s = subject(random_ir(11, 1500));
    run_pass(&mut env(), &mut fold_pass(), &mut s, &RewriteRefinement).unwrap();
}

#[test]
fn the_runner_verifies_the_result() {
    let (ir, _) = constant_cone();
    let s = subject(ir);
    assert_eq!(s.verify().len(), 0);
}
