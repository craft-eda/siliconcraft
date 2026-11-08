//! Tests of the obligation stage ([`crate::xprove`]).
#![allow(clippy::many_single_char_names, reason = "small test designs")]

use std::time::Duration;

use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Aig, Init, Lit, RailMap, eval};

use crate::cover::Simulation;
use crate::induct::StepCheck;
use crate::sim::SimScope;
use crate::xprove::{StageParams, group, mask_bads, prove_obligations};

fn params(threads: usize, induct_work: u64, bmc_work: u64) -> StageParams {
    StageParams {
        induct_work,
        bmc_work,
        step_conflicts: 1000,
        bmc_conflicts: 100_000,
        backstop: Duration::from_mins(1),
        check: StepCheck::Each {
            conflicts: 1000,
            lanes: true,
        },
        sim: Simulation {
            rounds: 4,
            steps: 16,
            seed: 3,
        },
        scope: SimScope::Latches,
        depth: 4,
        threads,
    }
}

struct Fixture {
    aig: Aig,
    first: Lit,
}

/// Bad 0: `a & !a` (no state needed). Bad 1: `a & c` (reachable in step 0). Bad 2: a latch that
/// stays 0. Bad 3: a latch that copies an input. Bad 4: the clamped pair `i1 & i0`, never both 1
/// (an invariant of two latches that no single latch shows).
fn fixture() -> Fixture {
    let mut b = Aig::builder();
    let a = b.input("a");
    let c = b.input("c");
    let d1 = b.input("d1");
    let d0 = b.input("d0");
    let f = b.latch("first", Init::One);
    let fl = b.latch_lit(f);
    b.set_next(f, Lit::FALSE);
    let contradiction = b.and(a, !a);
    let both = b.and(a, c);
    let z = b.latch("z", Init::Zero);
    let zl = b.latch_lit(z);
    let zn = b.and(zl, a);
    b.set_next(z, zn);
    let t = b.latch("t", Init::Zero);
    let tl = b.latch_lit(t);
    b.set_next(t, c);
    let i1 = b.latch("i1", Init::Zero);
    let i0 = b.latch("i0", Init::Zero);
    let (l1, l0) = (b.latch_lit(i1), b.latch_lit(i0));
    let both_in = b.and(d1, d0);
    let n1 = b.and(d1, !both_in);
    let n0 = b.and(d0, !both_in);
    b.set_next(i1, n1);
    b.set_next(i0, n0);
    let pair = b.and(l1, l0);
    b.bad("comb-false", contradiction);
    b.bad("comb-open", both);
    b.bad("stays-zero", zl);
    b.bad("follows", tl);
    b.bad("pair", pair);
    Fixture {
        aig: b.finish().unwrap(),
        first: fl,
    }
}

#[test]
fn units_join_on_shared_logic_and_not_on_first_or_inputs() {
    let mut b = Aig::builder();
    let a = b.input("a");
    let f = b.latch("first", Init::One);
    let fl = b.latch_lit(f);
    b.set_next(f, Lit::FALSE);
    let x = b.latch("x", Init::Zero);
    let y = b.latch("y", Init::Zero);
    let (xl, yl) = (b.latch_lit(x), b.latch_lit(y));
    b.set_next(x, a);
    b.set_next(y, a);
    let gx = b.and(xl, !fl);
    let gy = b.and(yl, !fl);
    let shared = b.and(xl, yl);
    b.bad("bx", gx);
    b.bad("by", gy);
    b.bad("both", shared);
    let aig = b.finish().unwrap();
    let g = group(&aig, &RailMap::new(), fl, &[0, 1]);
    assert_eq!(
        g.iter().map(|g| g.bads.clone()).collect::<Vec<_>>(),
        vec![vec![0], vec![1]],
        "first and an input do not join"
    );
    let g = group(&aig, &RailMap::new(), fl, &[0, 1, 2]);
    assert_eq!(
        g.iter().map(|g| g.bads.clone()).collect::<Vec<_>>(),
        vec![vec![0, 1, 2]],
        "a shared latch joins"
    );
    assert!(g[0].cost >= 3);
}

#[test]
fn the_stage_proves_refutes_and_leaves_open_what_it_should() {
    let f = fixture();
    let s = prove_obligations(
        &f.aig,
        &RailMap::new(),
        f.first,
        &[0, 1, 2, 3, 4],
        &[],
        &params(1, u64::MAX, u64::MAX),
    );
    assert_eq!(s.proved, vec![0, 2, 4], "{:?}", s.stats);
    assert_eq!(s.stats.comb_proved, 1);
    assert_eq!(
        s.refuted.iter().map(|r| r.bad).collect::<Vec<_>>(),
        vec![1, 3]
    );
    assert_eq!(s.open, Vec::<u32>::new());
    // Each trace replays on the AIG it was found on and shows its bad.
    for r in &s.refuted {
        let t = r.trace_in(&f.aig);
        let ev = eval(&f.aig, &t);
        let hit = (0..ev.num_steps()).any(|k| ev.bad_at(r.bad as usize, k));
        assert!(hit, "bad {} not shown", r.bad);
    }
    assert_eq!(s.stats.unit_proved, 2);
}

#[test]
fn a_stage_without_budget_proves_nothing_and_leaves_the_bads_open() {
    let f = fixture();
    let s = prove_obligations(
        &f.aig,
        &RailMap::new(),
        f.first,
        &[0, 2, 4],
        &[],
        &params(1, 0, 0),
    );
    assert!(s.proved.is_empty(), "{:?}", s.proved);
    assert_eq!(s.lemmas, Vec::new());
    assert_eq!(s.open, vec![0, 2, 4]);
}

#[test]
fn the_result_is_the_same_at_every_thread_count() {
    let f = fixture();
    let run = |t: usize| {
        let s = prove_obligations(
            &f.aig,
            &RailMap::new(),
            f.first,
            &[0, 1, 2, 3, 4],
            &[],
            &params(t, 10_000_000, 10_000_000),
        );
        format!("{s:?}")
    };
    let one = run(1);
    assert_eq!(one, run(2));
    assert_eq!(one, run(8));
}

#[test]
fn a_masked_bad_is_constant_and_the_others_keep_their_index() {
    let f = fixture();
    let m = mask_bads(&f.aig, &[2, 4]);
    assert_eq!(m.bads().len(), f.aig.bads().len());
    assert_eq!(m.bads()[2].1, Lit::FALSE);
    assert_eq!(m.bads()[4].1, Lit::FALSE);
    assert_eq!(m.bads()[3].1, f.aig.bads()[3].1);
}

/// The value of `lit` under the latch values `state` and the input values `inputs`.
fn value(aig: &Aig, lit: Lit, state: &[bool], inputs: &[bool]) -> bool {
    fn var(aig: &Aig, v: u32, state: &[bool], inputs: &[bool]) -> bool {
        match aig.node(v) {
            None => false,
            Some(Node::Input(k)) => inputs[k],
            Some(Node::Latch(id)) => state[id.index()],
            Some(Node::And(a, b)) => {
                let f = |l: Lit| var(aig, l.var(), state, inputs) != l.is_negated();
                f(a) && f(b)
            }
        }
    }
    var(aig, lit.var(), state, inputs) != lit.is_negated()
}

/// The lemmas of the stage, with the proved bads and the reset facts (`first` means the reset
/// state), are inductive in the whole AIG: every state that satisfies them steps to one that
/// does, and the reset state satisfies them. A lemma in the literals of a cone instead of the
/// AIG would fail here.
#[test]
fn the_lemmas_of_the_stage_are_inductive_in_the_whole_aig() {
    let f = fixture();
    let s = prove_obligations(
        &f.aig,
        &RailMap::new(),
        f.first,
        &[0, 1, 2, 3, 4],
        &[],
        &params(1, u64::MAX, u64::MAX),
    );
    assert!(!s.lemmas.is_empty(), "the pair bad needs a lemma");
    let n = f.aig.latches().len();
    let w = |state: &[bool], inputs: &[bool]| {
        let reset_ok = !value(&f.aig, f.first, state, inputs)
            || f.aig
                .latches()
                .iter()
                .enumerate()
                .all(|(i, l)| l.init == Init::Free || state[i] == (l.init == Init::One));
        let lemmas_ok = s.lemmas.iter().all(|c| {
            let l = c.lemma(&RailMap::new(), f.first);
            value(&f.aig, l.first, state, inputs)
                || match l.relation {
                    crate::sim::Candidate::Const(a, v) => value(&f.aig, a, state, inputs) == v,
                    crate::sim::Candidate::Equal(a, b) => {
                        value(&f.aig, a, state, inputs) == value(&f.aig, b, state, inputs)
                    }
                    crate::sim::Candidate::Inverse(a, b) => {
                        value(&f.aig, a, state, inputs) != value(&f.aig, b, state, inputs)
                    }
                    _ => true,
                }
        });
        let safe = s
            .proved
            .iter()
            .all(|&k| !value(&f.aig, f.aig.bads()[k as usize].1, state, inputs));
        reset_ok && lemmas_ok && safe
    };
    let mut checked = 0;
    for st in 0..1u32 << n {
        let state: Vec<bool> = (0..n).map(|i| st >> i & 1 == 1).collect();
        for inp in 0..16u32 {
            let inputs: Vec<bool> = (0..4).map(|i| inp >> i & 1 == 1).collect();
            if !w(&state, &inputs) {
                continue;
            }
            let next: Vec<bool> = f
                .aig
                .latches()
                .iter()
                .map(|l| value(&f.aig, l.next, &state, &inputs))
                .collect();
            for inp2 in 0..16u32 {
                let inputs2: Vec<bool> = (0..4).map(|i| inp2 >> i & 1 == 1).collect();
                assert!(w(&next, &inputs2), "state {st} input {inp} leaves the set");
                checked += 1;
            }
        }
    }
    assert!(checked > 0);
}
