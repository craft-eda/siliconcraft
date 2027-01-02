//! Why this file is Rust: the thread-count runs on a random flop set larger than a wave, the
//! legality code and the helper that the lowering tests use to apply the pass; the controls one
//! by one are the cases in `tests/passes/legalize_dff/`.
//!
//! The pass `legalize_dff`: the controls that no usable flop carries go into the data.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; literals read best as a, b, e, m, and the counts are small"
)]

use std::hash::{Hash, Hasher};

use craft_bit::{BitIr, DffSpec, Lit, NodeId, NodeKind, SeqId, SetReset};
use craft_db::DpRegionTable;
use craft_kernel::determinism_check;
use craft_pass::run_pass;
use sc_synth::host::host_env;
use sc_synth::{
    BitSubject, Carriers, DffFault, FlopKind, HoldEvidence, LegalizeDff, LegalizeRefinement,
    legalize_dff::illegal_controls,
};

/// `ir` after `legalize_dff` with `carriers`, through the runner with its self-check.
pub(crate) fn legalized(ir: BitIr, carriers: Carriers) -> BitIr {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut pass = LegalizeDff::new(carriers.clone());
    run_pass(
        &mut host_env("test"),
        &mut pass,
        &mut s,
        &LegalizeRefinement::new(carriers),
    )
    .unwrap();
    s.ir
}

/// A draw from a fixed generator (xorshift): the same flop set on every run.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

/// A module of `n` flops with random controls: an enable or none, an asynchronous clear or
/// preset or none, a synchronous reset or set (plain, or `a & en`) or none.
fn random_flops(n: usize, seed: u64) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let ins: Vec<Lit> = (0..16)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    let mut rng = Rng(seed);
    let pick = |rng: &mut Rng| {
        let l = ins[rng.below(ins.len() as u64) as usize];
        if rng.below(2) == 0 { l } else { l.not() }
    };
    for k in 0..n {
        let d = pick(&mut rng);
        let en = (rng.below(3) != 0).then(|| pick(&mut rng));
        let async_ctrl = match rng.below(4) {
            0 => Some((pick(&mut rng), SetReset::Reset)),
            1 => Some((pick(&mut rng), SetReset::Set)),
            _ => None,
        };
        let sr = if rng.below(2) == 0 {
            SetReset::Reset
        } else {
            SetReset::Set
        };
        let sync_ctrl = match (rng.below(3), en) {
            (0, _) => Some((pick(&mut rng), sr)),
            (1, Some(e)) => {
                let a = pick(&mut rng);
                Some((ir.and(m, a, e, None).unwrap(), sr))
            }
            _ => None,
        };
        let (_, q) = ir
            .dff(
                m,
                DffSpec {
                    clk,
                    d,
                    en,
                    async_ctrl,
                    sync_ctrl,
                },
                &format!("q{k}"),
                None,
            )
            .unwrap();
        ir.add_output(m, "o", k as u32, q).unwrap();
    }
    ir
}

/// A digest of every row that the pass can change: the nodes and the controls of the flops.
fn digest(ir: &BitIr) -> (u32, u64) {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for i in 0..ir.node_count() {
        let n = NodeId::new(i);
        if ir.is_alive(n) && matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            ir.fanins(n).hash(&mut h);
        }
    }
    for i in 0..ir.seq_count() {
        let info = ir.seq_info(SeqId::new(i));
        (
            info.data.raw(),
            info.en.map(Lit::raw),
            info.sync_ctrl.map(|c| (c.0.raw(), c.1 == SetReset::Set)),
        )
            .hash(&mut h);
    }
    (ir.node_count(), h.finish())
}

fn library() -> Carriers {
    Carriers::new(vec![
        FlopKind::default(),
        FlopKind {
            enable: true,
            ..FlopKind::default()
        },
        FlopKind {
            sync_reset: true,
            clear: true,
            ..FlopKind::default()
        },
    ])
}

/// The result is the same at 1, 2 and 8 threads, on a flop set that spans chunks and waves
/// (the runner's check is left out here: it clones the design for each pattern word).
#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let ir = random_flops(270_000, 0x5eed);
    let (nodes, hash) = determinism_check(|| digest(&legalized_quick(ir.clone(), library())));
    assert!(nodes > ir.node_count(), "the folds made gates");
    assert_ne!(hash, 0);
}

/// The pass without the self-check, for the large sets.
fn legalized_quick(ir: BitIr, carriers: Carriers) -> BitIr {
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut env = host_env("test");
    env.knobs.insert(
        "run.self_check".to_owned(),
        craft_api::knob::KnobValue::Bool(false),
    );
    run_pass(
        &mut env,
        &mut LegalizeDff::new(carriers.clone()),
        &mut s,
        &LegalizeRefinement::new(carriers),
    )
    .unwrap();
    s.ir
}

/// On a smaller random set the runner's check runs (the next state is the same) and no flop
/// keeps a control that no usable flop carries.
#[test]
fn a_random_flop_set_is_legal_and_has_the_same_next_state() {
    for (lib, name) in [
        (library(), "library"),
        (Carriers::new(vec![FlopKind::default()]), "plain flops"),
        (
            Carriers::new(vec![FlopKind::default()]).with_clock_gate(),
            "gating",
        ),
        (Carriers::all(), "all"),
    ] {
        let ir = random_flops(3000, 0xface);
        let out = legalized(ir, lib.clone());
        assert_eq!(illegal_controls(&out, &lib), [], "{name}");
    }
}

/// A flop that keeps a control that no usable flop carries is `SYN0139`.
#[test]
fn a_flop_with_an_uncarried_enable_is_illegal() {
    let ir = random_flops(40, 7);
    let plain = Carriers::new(vec![FlopKind::default()]);
    let bad = illegal_controls(&ir, &plain);
    assert_ne!(bad.len(), 0);
    assert!(bad.iter().all(|d| d.code().as_str() == "SYN0139"));
    assert!(
        bad[0].message.contains("module top: flop q"),
        "{}",
        bad[0].message
    );
}

/// A fault that drops the hold is caught by the check of the runner.
#[test]
fn the_check_of_the_runner_refuses_a_dropped_hold() {
    let ir = random_flops(200, 11);
    let carriers = Carriers::new(vec![FlopKind::default()]);
    let mut s = BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    };
    let mut pass = LegalizeDff::new(carriers.clone());
    pass.fault = Some(DffFault::HoldDropped);
    let e = run_pass(
        &mut host_env("test"),
        &mut pass,
        &mut s,
        &LegalizeRefinement::new(carriers),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN0002", "{}", e.message);
}

/// `n` flops `q_b = rare ? q_b : x_b`, with `rare` the AND of `wide` inputs (a condition that a
/// random pattern hits with probability `2^-wide`), and a second wide AND `other`.
fn rare_holds(n: usize, wide: usize) -> (BitIr, Lit) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let inputs: Vec<Lit> = (0..2 * wide)
        .map(|i| ir.add_input(m, "r", i as u32).unwrap())
        .collect();
    let all = |ir: &mut BitIr, ls: &[Lit]| {
        ls.iter()
            .fold(Lit::TRUE, |a, l| ir.and(m, a, *l, None).unwrap())
    };
    let rare = all(&mut ir, &inputs[..wide]);
    let other = all(&mut ir, &inputs[wide..]);
    for b in 0..n {
        let x = ir.add_input(m, "x", b as u32).unwrap();
        let (seq, q) = ir
            .dff(
                m,
                DffSpec {
                    clk,
                    d: x,
                    en: None,
                    async_ctrl: None,
                    sync_ctrl: None,
                },
                &format!("q{b}"),
                None,
            )
            .unwrap();
        let hold = ir.and(m, rare, q, None).unwrap();
        let load = ir.and(m, rare.not(), x, None).unwrap();
        let d = ir.and(m, hold.not(), load.not(), None).unwrap().not();
        ir.set_seq_data(seq, d).unwrap();
        ir.add_output(m, "o", b as u32, q).unwrap();
    }
    (ir, other)
}

fn subject(ir: BitIr) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: vec![],
        kept: vec![],
    }
}

/// The comparison on patterns does not see an error behind a condition that no pattern hits; the
/// exact proof of the flops that took their holds does. The result is corrupted so that the new
/// enable is also open when a second wide AND is 1, and the corrupted flop differs from the
/// input only when both wide ANDs are 1 (probability `2^-80` on a pattern).
#[test]
fn an_error_behind_a_rare_condition_is_found_by_the_exact_proof() {
    use craft_pass::{Check, Pass};
    let carriers = Carriers::new(vec![FlopKind::default()]).with_clock_gate();
    let (ir, other) = rare_holds(4, 40);
    let before = subject(ir);
    let mut after = before.clone();
    let mut pass = LegalizeDff::new(carriers.clone()).with_holds(2);
    let mut env = host_env("test");
    let evidence = pass.run(&mut after, &mut env).unwrap();
    assert_eq!(evidence.flops.len(), 4);
    assert_eq!(pass.report.holds, 4);
    let check = LegalizeRefinement::new(carriers);
    // As the pass made it, the result is exact.
    let ok = check.check(&before, &after, &evidence, &env, 256).unwrap();
    assert!(ok.is_empty(), "{ok:?}");
    // The planted error: the enable is open when `other` is 1 too.
    let mut bad = after.clone();
    let seq = evidence.flops[1];
    let info = bad.ir.seq_info(seq);
    let (m, _) = bad.ir.seq_live(seq).unwrap();
    let closed = bad
        .ir
        .and(m, info.en.unwrap().not(), other.not(), None)
        .unwrap();
    bad.ir
        .set_dff_controls(&[(seq, info.clk.unwrap(), Some(closed.not()))])
        .unwrap();
    // On patterns alone nothing shows it.
    let none = HoldEvidence::default();
    let blind = check.check(&before, &bad, &none, &env, 256).unwrap();
    assert!(blind.is_empty(), "{blind:?}");
    // The proof finds it, and names the flop.
    let found = check.check(&before, &bad, &evidence, &env, 256).unwrap();
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].what, "q1");
}

/// A gate at the bound of the walk is a leaf wherever it is read, so the result is exact at every
/// bound, and the flops that met it are counted.
#[test]
fn a_small_bound_of_the_walk_leaves_the_result_exact() {
    let carriers = Carriers::new(vec![FlopKind::default()]).with_clock_gate();
    // Two flops with three stages each: `s1 ? q : (s2 ? q : (s3 ? q : x))`.
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let s: Vec<Lit> = (0..3).map(|i| ir.add_input(m, "s", i).unwrap()).collect();
    for b in 0..2u32 {
        let x = ir.add_input(m, "x", b).unwrap();
        let (seq, q) = ir
            .dff(
                m,
                DffSpec {
                    clk,
                    d: x,
                    en: None,
                    async_ctrl: None,
                    sync_ctrl: None,
                },
                &format!("q{b}"),
                None,
            )
            .unwrap();
        let mut cur = x;
        for sel in s.iter().rev() {
            let on = ir.and(m, *sel, q, None).unwrap();
            let off = ir.and(m, sel.not(), cur, None).unwrap();
            cur = ir.and(m, on.not(), off.not(), None).unwrap().not();
        }
        ir.set_seq_data(seq, cur).unwrap();
        ir.add_output(m, "o", b, q).unwrap();
    }
    let mut last = None;
    for bound in [1usize, 2, 3, 4, 5, 6, 8, 100] {
        let mut st = subject(ir.clone());
        let mut pass = LegalizeDff::new(carriers.clone())
            .with_holds(2)
            .with_visit_bound(bound);
        run_pass(
            &mut host_env("test"),
            &mut pass,
            &mut st,
            &LegalizeRefinement::new(carriers.clone()),
        )
        .unwrap();
        if bound == 100 {
            assert_eq!((pass.report.holds, pass.report.holds_capped), (2, 0));
        }
        if bound <= 2 {
            assert_eq!(pass.report.holds_capped, pass.report.holds, "bound {bound}");
        }
        // More bound never finds fewer holds.
        assert!(last.is_none_or(|l| pass.report.holds >= l), "bound {bound}");
        last = Some(pass.report.holds);
    }
}

/// `n` flops `q_b = en ? (s ? q_b : x_b) : q_b` where `s` and `en` are parities of `wide`
/// inputs each: the next state before and after the rule are equal, and the solver has to see
/// that through the parities.
fn parity_holds(n: usize, wide: usize) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let ins: Vec<Lit> = (0..2 * wide)
        .map(|i| ir.add_input(m, "p", i as u32).unwrap())
        .collect();
    let parity = |ir: &mut BitIr, ls: &[Lit]| {
        ls.iter()
            .fold(Lit::FALSE, |a, l| ir.xor(m, a, *l, None).unwrap())
    };
    let s = parity(&mut ir, &ins[..wide]);
    let en = parity(&mut ir, &ins[wide..]);
    for b in 0..n {
        let x = ir.add_input(m, "x", b as u32).unwrap();
        let (seq, q) = ir
            .dff(
                m,
                DffSpec {
                    clk,
                    d: x,
                    en: Some(en),
                    async_ctrl: None,
                    sync_ctrl: None,
                },
                &format!("q{b}"),
                None,
            )
            .unwrap();
        let on = ir.and(m, s, q, None).unwrap();
        let off = ir.and(m, s.not(), x, None).unwrap();
        let d = ir.and(m, on.not(), off.not(), None).unwrap().not();
        ir.set_seq_data(seq, d).unwrap();
        ir.add_output(m, "o", b as u32, q).unwrap();
    }
    ir
}

/// A proof that the conflict budget leaves open is the warning `SYN0145` with its count, never a
/// mismatch and never a proved flop; with the default budget every flop is proved.
#[test]
fn an_open_proof_is_the_warning_syn0145_with_its_count() {
    use craft_pass::{Check, Pass};
    let carriers = Carriers::new(vec![FlopKind::default()]).with_clock_gate();
    let before = subject(parity_holds(4, 24));
    let mut after = before.clone();
    let mut pass = LegalizeDff::new(carriers.clone()).with_holds(2);
    let mut env = host_env("test");
    let evidence = pass.run(&mut after, &mut env).unwrap();
    assert_eq!(evidence.flops.len(), 4);
    let check = LegalizeRefinement::new(carriers);
    // Budget 1: the proofs stay open.
    env.knobs.insert(
        "sat.inproc_conflicts".to_owned(),
        craft_api::knob::KnobValue::Int(1),
    );
    let found = check.check(&before, &after, &evidence, &env, 64).unwrap();
    assert!(found.is_empty(), "{found:?}");
    let open = check.take_open();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].code().as_str(), "SYN0145");
    assert_eq!(open[0].payload["open"], 4, "{:?}", open[0]);
    assert!(open[0].message.contains("q0"), "{}", open[0].message);
    // The default budget decides them all.
    env.knobs.insert(
        "sat.inproc_conflicts".to_owned(),
        craft_api::knob::KnobValue::Int(100_000),
    );
    let found = check.check(&before, &after, &evidence, &env, 64).unwrap();
    assert!(found.is_empty(), "{found:?}");
    assert_eq!(check.take_open().len(), 0);
}

/// `q = a ? (deep chain of `n` stages over q) : x` for two flops; each stage is
/// `s_i ? q : next`. The chain is `n` levels deep and shared nothing.
fn chain_flops(n: usize, flip_arms: bool) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let s: Vec<Lit> = (0..n)
        .map(|i| ir.add_input(m, "s", i as u32).unwrap())
        .collect();
    for b in 0..2u32 {
        let x = ir.add_input(m, "x", b).unwrap();
        let (seq, q) = ir
            .dff(
                m,
                DffSpec {
                    clk,
                    d: x,
                    en: None,
                    async_ctrl: None,
                    sync_ctrl: None,
                },
                &format!("q{b}"),
                None,
            )
            .unwrap();
        let mut cur = x;
        for sel in s.iter().rev() {
            // `sel ? q : cur`, or with the arms written the other way round.
            let (sel, t, f) = if flip_arms {
                (sel.not(), cur, q)
            } else {
                (*sel, q, cur)
            };
            let on = ir.and(m, sel, t, None).unwrap();
            let off = ir.and(m, sel.not(), f, None).unwrap();
            cur = ir.and(m, on.not(), off.not(), None).unwrap().not();
        }
        ir.set_seq_data(seq, cur).unwrap();
        ir.add_output(m, "o", b, q).unwrap();
    }
    ir
}

/// The flops that take their holds do not depend on the order of the arms of a multiplexer, at
/// the bound or away from it, and a flop whose hold is cut by the bound is counted.
#[test]
fn the_bound_does_not_depend_on_the_order_of_the_arms() {
    let carriers = Carriers::new(vec![FlopKind::default()]).with_clock_gate();
    for bound in [1usize, 2, 3, 5, 8, 13, 40, 200] {
        let mut res = Vec::new();
        for flip in [false, true] {
            let mut st = subject(chain_flops(12, flip));
            let mut pass = LegalizeDff::new(carriers.clone())
                .with_holds(2)
                .with_visit_bound(bound);
            run_pass(
                &mut host_env("test"),
                &mut pass,
                &mut st,
                &LegalizeRefinement::new(carriers.clone()),
            )
            .unwrap();
            res.push((pass.report.holds, pass.report.holds_capped));
        }
        assert_eq!(res[0], res[1], "bound {bound}");
        // A bound below the 12 stages cuts the chain: the flops are counted as capped, with
        // their hold or without it.
        if bound < 12 {
            assert_eq!(res[0].1, 2, "bound {bound}");
        } else {
            assert_eq!(res[0], (2, 0), "bound {bound}");
        }
    }
}

/// A chain of 4000 stages is read in a thread with a stack of 2 MB.
#[test]
fn a_chain_of_four_thousand_stages_needs_no_deep_stack() {
    let carriers = Carriers::new(vec![FlopKind::default()]).with_clock_gate();
    let t = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let mut st = subject(chain_flops(1200, false));
            let mut env = host_env("test");
            env.knobs.insert(
                "run.self_check".to_owned(),
                craft_api::knob::KnobValue::Bool(false),
            );
            let mut pass = LegalizeDff::new(carriers.clone()).with_holds(2);
            run_pass(
                &mut env,
                &mut pass,
                &mut st,
                &LegalizeRefinement::new(carriers),
            )
            .unwrap();
            pass.report.holds
        })
        .unwrap();
    assert_eq!(t.join().unwrap(), 2);
}

/// Flops on the falling clock edge keep their holds in the data (clock gating gives them no gate),
/// and the fault takes them.
#[test]
fn a_flop_on_the_falling_edge_takes_no_hold() {
    let carriers = Carriers::new(vec![FlopKind::default()]).with_clock_gate();
    let build = || {
        let mut ir = BitIr::new();
        let m = ir.add_module("top");
        let clk = ir.add_input(m, "clk", 0).unwrap();
        let s = ir.add_input(m, "s", 0).unwrap();
        for b in 0..2u32 {
            let x = ir.add_input(m, "x", b).unwrap();
            let (seq, q) = ir
                .dff(
                    m,
                    DffSpec {
                        clk: clk.not(),
                        d: x,
                        en: None,
                        async_ctrl: None,
                        sync_ctrl: None,
                    },
                    &format!("q{b}"),
                    None,
                )
                .unwrap();
            let on = ir.and(m, s, q, None).unwrap();
            let off = ir.and(m, s.not(), x, None).unwrap();
            let d = ir.and(m, on.not(), off.not(), None).unwrap().not();
            ir.set_seq_data(seq, d).unwrap();
            ir.add_output(m, "o", b, q).unwrap();
        }
        ir
    };
    for (fault, holds) in [(None, 0), (Some(DffFault::HoldFallingTaken), 2)] {
        let mut st = subject(build());
        let mut pass = LegalizeDff::new(carriers.clone()).with_holds(2);
        pass.fault = fault;
        run_pass(
            &mut host_env("test"),
            &mut pass,
            &mut st,
            &LegalizeRefinement::new(carriers.clone()),
        )
        .unwrap();
        assert_eq!(pass.report.holds, holds, "{fault:?}");
    }
}
