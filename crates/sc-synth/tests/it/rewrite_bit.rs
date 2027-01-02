//! The Bit IR target of the rewrite driver: cuts per wave, claims over MFFCs, the constant fold
//! as its first generator, the check `RewriteRefinement` and the same result at any thread count.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use craft_api::diag::{Diagnostic, Severity};
use craft_api::live::Live;
use craft_bit::{BModuleId, BitIr, Lit, NodeId, NodeKind};
use craft_core::id::DpRegionId;
use craft_db::DpRegionTable;
use craft_db::Role;
use craft_kernel::{Env, run_at};
use craft_logic::{LocalLit, Network};
use craft_pass::rewrite::{Gain, Generator, Layout, Priority, RoundCfg, Seeding, run_round};
use craft_pass::{Check, CheckKind, IrKind, OutputBy, Pass, PassMeta, Subject, run_pass};
use sc_synth::rewrite::{
    BitCfg, BitRepl, BitTarget, BitWindow, FoldReport, RewriteRefinement, fold_constants,
};
use sc_synth::{BitRefinement, BitSubject};

fn env() -> Env {
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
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
        self.report = fold_constants(
            &mut s.ir,
            &[],
            BitCfg::default(),
            &self.round,
            20,
            &env.live,
        )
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
    // z, x1 and x2 go in one splice; the cascade of `replace` folds `g = 0 ^ c` to `c` in the
    // same edit, so no gate is left and the output `g` is the input `c`.
    assert_eq!(pass.report.spliced, 1);
    let live = gates(&s.ir, m);
    assert_eq!(live.len(), 0, "no gate is left: {live:?}");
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
    let g = driver("g");
    assert!(!g.is_compl(), "{g:?}");
    assert_eq!(s.ir.node_kind(g.node()), NodeKind::Input);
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
    let rep = fold_constants(
        &mut ir,
        &[],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &live,
    )
    .unwrap();
    // Round 1: t1 (gain 3: t1, t2, p) is spliced first; t2 (gain 2) writes nodes that t1
    // wrote and is dropped. Round 2: t2 is dead, nothing is left.
    assert_eq!(rep.spliced, 1);
    assert_eq!(rep.conflicts, 1);
    assert_eq!(gates(&ir, m).len(), 0);
}

#[test]
fn windows_that_share_a_leaf_both_go() {
    // Two constants over cuts that share the leaf `u`: `z1 = (u & a) & !u` and
    // `z2 = (u & c) & !u`. `u` is read by both cones, so it is in neither MFFC and the claims
    // (the leaves of a cut are only read) do not conflict: both go, in one round.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let u = ir.and(m, a, b, None).unwrap();
    let p1 = ir.and(m, u, a, None).unwrap();
    let z1 = ir.and(m, p1, u.not(), None).unwrap();
    let p2 = ir.and(m, u, c, None).unwrap();
    let z2 = ir.and(m, p2, u.not(), None).unwrap();
    ir.add_output(m, "y1", 0, z1).unwrap();
    ir.add_output(m, "y2", 0, z2).unwrap();
    ir.add_output(m, "u", 0, u).unwrap();
    let rep = fold_constants(
        &mut ir,
        &[],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap();
    assert_eq!(rep.ties, 0);
    assert_eq!(rep.spliced, 2, "{rep:?}");
    assert_eq!(rep.conflicts, 0);
    assert_eq!(gates(&ir, m).len(), 1, "u stays");
}

/// A gate that is a constant only after the cascade of an earlier splice is a site of the next
/// round, although it is not a reader of the root: `z = a & !a` is constant, `v' = v ^ z` is an
/// XOR row that the cascade replaces by `v`, `m' = b & v'` becomes the gate `m = b & v` and
/// `g = (m & a) & !m'` becomes `(m & a) & !m`, a constant over `{m, a}` that no rule of the
/// cascade sees. The levels of the dirty walk are 0, so only the gates whose operands the
/// cascade set seed the round.
#[test]
fn a_gate_the_cascade_rewired_is_seeded_again() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let d = ir.add_input(m, "d", 0).unwrap();
    let z = ir.and(m, a, a.not(), None).unwrap();
    let v = ir.and(m, c, d, None).unwrap();
    let v2 = ir.xor(m, v, z, None).unwrap();
    let mm = ir.and(m, b, v, None).unwrap();
    let m2 = ir.and(m, b, v2, None).unwrap();
    let h = ir.and(m, mm, a, None).unwrap();
    let g = ir.and(m, h, m2.not(), None).unwrap();
    ir.add_output(m, "g", 0, g).unwrap();
    ir.add_output(m, "m", 0, mm).unwrap();
    let cfg = BitCfg {
        levels: 0,
        ..BitCfg::default()
    };
    let rep = fold_constants(&mut ir, &[], cfg, &RoundCfg::default(), 20, &Live::none()).unwrap();
    assert!(rep.rounds >= 2, "{rep:?}");
    assert_eq!(rep.spliced, 2, "z in round 1, g in a later round: {rep:?}");
    let ports = ir.ports_of(m);
    let driver = |name: &str| {
        ports
            .iter()
            .map(|&p| ir.port_info(p))
            .find(|i| ir.str(i.name) == name)
            .map(|i| Lit::from_raw(i.driver))
            .unwrap()
    };
    assert_eq!(driver("g"), Lit::FALSE);
    // `v` and `m` stay (`m` is an output); `h`, `m'`, `v'` and `z` are gone.
    assert_eq!(gates(&ir, m).len(), 2);
}

/// A gate whose operands no edit set can become constant too, when the structure below one of its
/// operands changes: `e = a ^ z` becomes `a` when `z = a & !a` goes, so `p2 = m & e` is the gate
/// `p = m & a` and the cascade replaces it by `p`; `t = p2 & k` is rewired to `p & k`, and
/// `r = t & !p`, whose operands did not change, is constant over `{p, k}`. `r` is one level
/// above a rewired gate: the dirty walk finds it through the readers of `t`.
#[test]
fn a_reader_above_a_rewired_gate_is_seeded_again() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let k = ir.add_input(m, "k", 0).unwrap();
    let z = ir.and(m, a, a.not(), None).unwrap();
    let mm = ir.and(m, b, c, None).unwrap();
    let e = ir.xor(m, a, z, None).unwrap();
    let p = ir.and(m, mm, a, None).unwrap();
    let p2 = ir.and(m, mm, e, None).unwrap();
    let t = ir.and(m, p2, k, None).unwrap();
    let r = ir.and(m, t, p.not(), None).unwrap();
    ir.add_output(m, "r", 0, r).unwrap();
    ir.add_output(m, "p", 0, p).unwrap();
    let cfg = BitCfg {
        levels: 1,
        ..BitCfg::default()
    };
    let rep = fold_constants(&mut ir, &[], cfg, &RoundCfg::default(), 20, &Live::none()).unwrap();
    assert!(rep.rounds >= 2, "{rep:?}");
    assert_eq!(rep.spliced, 2, "z in round 1, r in a later round: {rep:?}");
    let ports = ir.ports_of(m);
    let driver = |name: &str| {
        ports
            .iter()
            .map(|&p| ir.port_info(p))
            .find(|i| ir.str(i.name) == name)
            .map(|i| Lit::from_raw(i.driver))
            .unwrap()
    };
    assert_eq!(driver("r"), Lit::FALSE);
}

/// The roles of an arithmetic region follow a replacement: a role on a gate that the cascade
/// folds to a constant moves to the constant, and the fold reports it. `z = a & !a` is constant,
/// `h = z & b` is replaced by the cascade, and `h` holds the role `Sum(0)`.
#[test]
fn a_role_that_moves_to_a_constant_is_reported() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let z = ir.and(m, a, a.not(), None).unwrap();
    let h = ir.and(m, z, b, None).unwrap();
    ir.add_output(m, "y", 0, h).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(0), vec![(Role::Sum(0), h)]);
    let rep = fold_constants(
        &mut ir,
        &[],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap();
    assert_eq!(rep.roles_moved, 1, "{rep:?}");
    assert_eq!(rep.roles_dropped, 0);
    assert_eq!(
        ir.arith_ports(m, DpRegionId::new(0)),
        &[(Role::Sum(0), Lit::FALSE)]
    );
}

#[test]
fn the_ties_the_open_folds_are_counted() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let u = ir.and(m, a, b, None).unwrap();
    let t = ir.xor(m, u, u, None).unwrap();
    ir.add_output(m, "t", 0, t).unwrap();
    ir.add_output(m, "u", 0, u).unwrap();
    let rep = fold_constants(
        &mut ir,
        &[],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap();
    assert_eq!((rep.ties, rep.spliced), (1, 0), "{rep:?}");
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
            &[],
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

/// The work of a fold, counted by the probes of the IR, is the work of the rows of the module
/// once and does not grow with the rounds: no round scans the module for its readers again.
#[test]
fn the_fold_scans_the_module_once_not_once_per_round() {
    let mut ir = random_ir(11, 1500);
    let m = ir.modules()[0];
    let rows = ir.nodes_of(m).len() as u64;
    ir.set_probes(craft_bit::Probes::counting());
    let rep = fold_constants(
        &mut ir,
        &[],
        BitCfg::default(),
        &RoundCfg::default(),
        30,
        &Live::none(),
    )
    .unwrap();
    let (r, s, e) = (
        ir.probes().rows.get(),
        ir.probes().slots.get(),
        ir.probes().entries.get(),
    );
    assert!(rep.rounds >= 2, "the test needs several rounds: {rep:?}");
    assert!(
        r + s + e <= 2 * rows,
        "rows {r}, slots {s}, entries {e} for {rows} rows"
    );
}

/// A splice prices its window again on the session as it is: `z = a & !a` is constant and is
/// read by `g1 = z & b` and `g2 = z & c`, which are constant over `{a, b}` and `{a, c}`. The
/// three windows are proposed together; the splice of `z` folds `g1` and `g2` away in its
/// cascade, so their splices find no root and are not made.
#[test]
fn a_gain_priced_at_the_snapshot_is_priced_again_at_apply() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let z = ir.and(m, a, a.not(), None).unwrap();
    let g1 = ir.and(m, z, b, None).unwrap();
    let g2 = ir.and(m, z, c, None).unwrap();
    ir.add_output(m, "y1", 0, g1).unwrap();
    ir.add_output(m, "y2", 0, g2).unwrap();
    let rep = fold_constants(
        &mut ir,
        &[],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap();
    assert_eq!(rep.spliced, 1, "{rep:?}");
    assert_eq!(rep.conflicts, 0);
    assert_eq!(gates(&ir, m).len(), 0);
    for p in ir.ports_of(m) {
        let i = ir.port_info(p);
        if ir.str(i.name).starts_with('y') {
            assert_eq!(Lit::from_raw(i.driver), Lit::FALSE);
        }
    }
}

#[test]
fn a_kept_module_is_refused_with_its_own_code_and_nothing_is_written() {
    let (mut ir, m) = constant_cone();
    let before = ir.clone();
    let d = fold_constants(
        &mut ir,
        &[m],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "SYN1714");
    assert_eq!(
        d[0].message,
        "module `top` is a kept module and the Bit target does not rewrite it"
    );
    assert!(ir.content_eq(&before));
    let info = sc_synth::CODES
        .iter()
        .find(|c| c.code.as_str() == "SYN1714")
        .unwrap();
    assert!(info.explanation.ends_with("Severity: error."));
    assert_eq!(sc_synth::codes::SYN1714.severity(), Some(Severity::Error));
}

/// The refusal comes before the first session is opened: a kept module that is not the first
/// leaves the modules before it as they were.
#[test]
fn a_kept_module_that_is_not_first_leaves_every_module_as_it_was() {
    let (mut ir, first) = constant_cone();
    let kept = ir.add_module("kept");
    let x = ir.add_input(kept, "x", 0).unwrap();
    ir.add_output(kept, "x", 0, x).unwrap();
    let before = ir.clone();
    let d = fold_constants(
        &mut ir,
        &[kept],
        BitCfg::default(),
        &RoundCfg::default(),
        20,
        &Live::none(),
    )
    .unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "SYN1714");
    assert!(d[0].message.contains("module `kept`"), "{}", d[0].message);
    assert!(ir.content_eq(&before), "the module `top` was written");
    assert_eq!(gates(&ir, first).len(), 4);
}

/// The loop check at commit follows the levels of the session: for a chain of 400 gates with
/// one gate whose operands were set, it looks at the two fanins of that gate and stops, where a
/// walk of its cone would visit the chain. The visits are counted by the probes of the IR.
#[test]
fn the_loop_check_stops_at_the_levels_of_the_session() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let mut g = ir.and(m, a, b, None).unwrap();
    for _ in 0..400 {
        g = ir.and(m, g, b, None).unwrap().not();
        g = ir.and(m, g, a, None).unwrap();
    }
    ir.add_output(m, "y", 0, g).unwrap();
    ir.set_probes(craft_bit::Probes::counting());
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let top = t.net().num_ids() - 1;
    let [f0, f1] = t.net().gate_of(top).unwrap().fanins.map(LocalLit::raw);
    // The same operands again: the gate is touched and the body is acyclic.
    t.net_mut().body_mut().set_fanins(top, [f0, f1]);
    let probes = t.net().body().ir().probes().clone();
    let before = probes.rows.get();
    t.finish().unwrap();
    let visited = probes.rows.get() - before;
    assert!(
        visited <= 4,
        "the walk visited {visited} nodes of a chain of 800"
    );
}

/// A generator whose replacement is wrong on purpose: it replaces the first gate of a chain
/// `x -> y -> z` by `z`, which closes a loop through `y`.
struct Loop;

impl<'a> Generator<BitTarget<'a>> for Loop {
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
        let n = (1..t.net().num_ids())
            .find(|&n| t.net().gate_of(n).is_some())
            .unwrap();
        Ok(vec![(n, Priority(0))])
    }

    fn rewrite(
        &self,
        _t: &BitTarget<'a>,
        w: &BitWindow,
    ) -> Result<Option<(BitRepl, Gain)>, Diagnostic> {
        // The chain is x, y = x & c, z = y & a, and the local ids follow the rows: z is x + 2.
        Ok(Some((
            BitRepl::Lit {
                lit: LocalLit::new(w.root + 2, false),
                cut: w.cuts[0],
                writes: vec![w.root],
            },
            Gain(1),
        )))
    }
}

#[test]
fn a_loop_made_by_an_edit_is_caught_at_commit() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x = ir.and(m, a, b, None).unwrap();
    let y = ir.and(m, x, c, None).unwrap();
    let z = ir.and(m, y, a, None).unwrap();
    ir.add_output(m, "z", 0, z).unwrap();
    let before = ir.clone();
    // A replacement that would close a loop is dropped by the target before the cascade runs.
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    let out = run_round(&mut t, &Loop, &Live::none(), None, &RoundCfg::default()).unwrap();
    assert_eq!((out.cycles, out.spliced), (1, 0), "{out:?}");
    t.finish().unwrap();
    assert!(ir.content_eq(&before));
    // An edit made below the target (the local ids follow the rows: a, b, c are 1 to 3 and x,
    // y, z are 4 to 6) that closes the loop `y -> z -> y` is found by the check of the touched
    // rows when the session is written back.
    let mut t = BitTarget::open(&mut ir, m, BitCfg::default(), &[]).unwrap();
    t.net_mut().body_mut().set_fanins(5, [6 << 1, 3 << 1]);
    let d = t.finish().unwrap_err();
    assert!(
        ir.content_eq(&before),
        "a loop is found before anything is written"
    );
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "BIT0103");
    assert!(
        d[0].message
            .contains("it is on a loop through logic in module top"),
        "{}",
        d[0].message
    );
}
