//! The sharing of clock gates by the pass: groups of equal enable functions share one gate (S1),
//! groups below the least width join the gate of an enable they imply (S2). Every fixture runs
//! through `run_pass` with `ClockGateRefinement` and must give `Ok` with nothing undecided.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, e, m"
)]

use sc_bit::{BModuleId, BitIr, Lit};
use sc_synth::runner::{Subject, run_pass};
use sc_synth::{
    BitSubject, ClockGateOpts, ClockGatePass, ClockGateRefinement, GateClass, RelKind, Relation,
};

use super::clock_gate::{Fx, by_name, env, fx, gates, out, reproof, subject};
use super::clock_gate_check::product_enable;
use super::common::fixture::match_lib;

/// What a run gives: the result, the pass and the relations it recorded.
struct Done {
    s: BitSubject,
    pass: ClockGatePass<'static>,
    relations: Vec<Relation>,
}

fn share(
    ir: BitIr,
    (min_width, implication, conflicts, max_candidates): (u32, bool, u64, u32),
) -> Done {
    let mut s = subject(ir);
    let mut pass = ClockGatePass::new(
        match_lib(),
        ClockGateOpts {
            min_width,
            implication,
            prove: reproof(conflicts),
            max_candidates,
            reproof: reproof(1000),
        },
    );
    let check = ClockGateRefinement::new(pass.record(), reproof(1000));
    run_pass(&mut env(), &mut pass, &mut s, &check).unwrap();
    assert_eq!(check.undecided(), 0);
    let verified = s.verify();
    assert!(verified.is_empty(), "{verified:#?}");
    let relations = pass.record().lock().unwrap().relations.clone();
    Done { s, pass, relations }
}

/// The defaults of a test: the sharing on, 1000 conflicts, 8 candidates.
fn on(min_width: u32) -> (u32, bool, u64, u32) {
    (min_width, true, 1000, 8)
}

fn note(done: &Done, code: &str) -> Vec<String> {
    done.pass
        .notes()
        .iter()
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

fn input(d: &mut Fx, name: &str) -> Lit {
    d.ir.add_input(d.m, name, 0).unwrap()
}

fn and(d: &mut Fx, a: Lit, b: Lit) -> Lit {
    d.ir.and(d.m, a, b, None).unwrap()
}

/// The clock of register `name` in the result and the enable of the gate it is behind.
fn gate_en_of(done: &Done, m: BModuleId, name: &str) -> Option<Lit> {
    let clk = by_name(&done.s.ir, m, name).clk.unwrap();
    gates(&done.s.ir, m)
        .into_iter()
        .find(|(_, g)| out(g) == clk)
        .and_then(|(_, g)| g.en)
}

#[test]
fn groups_with_equal_enable_functions_share_one_gate() {
    let mut d = fx();
    let (clk, x, y) = (d.clk, d.x, d.f);
    let e1 = and(&mut d, x, y);
    // The same function as another literal: `x & y & y`.
    let e2 = and(&mut d, e1, y);
    assert_ne!(e1, e2);
    d.bus("a", 2, clk, Some(e1));
    d.bus("b", 2, clk, Some(e2));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.gated_bits, 4);
    assert_eq!(done.relations.len(), 1);
    assert_eq!(done.relations[0].kind, RelKind::Equal);
    assert_eq!(gates(&done.s.ir, m).len(), 1);
    for n in ["a[0]", "a[1]", "b[0]", "b[1]"] {
        assert_eq!(by_name(&done.s.ir, m, n).en, None, "{n}");
        assert_eq!(gate_en_of(&done, m, n), Some(e1), "{n}");
    }
    assert_eq!(
        note(&done, "SYN1201"),
        [
            "module top: 4 register bits share 1 new clock gates by their enable (a[0], a[1], b[0], b[1])"
        ]
    );
}

#[test]
fn a_small_group_whose_enable_implies_a_gated_enable_joins_its_gate() {
    let mut d = fx();
    let (clk, e, s) = (d.clk, d.e, d.f);
    let both = and(&mut d, e, s);
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(both));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.gated_bits, 5);
    assert_eq!(done.relations.len(), 1);
    assert_eq!(done.relations[0].kind, RelKind::Implies);
    // The flop keeps its own enable behind the gate of `e`.
    assert_eq!(by_name(&done.s.ir, m, "b[0]").en, Some(both));
    assert_eq!(gate_en_of(&done, m, "b[0]"), Some(e));
    assert_eq!(done.pass.report.total(GateClass::Implied), 1);
    assert_eq!(
        note(&done, "SYN1202"),
        [
            "module top: 1 register bits joined the gate of an enable that their own enable implies, and keep their own enable (b[0])"
        ]
    );
}

#[test]
fn the_tightest_proved_candidate_is_taken() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    let t = input(&mut d, "t");
    let s = input(&mut d, "s");
    let et = and(&mut d, e, t);
    let ets = and(&mut d, et, s);
    d.bus("a", 4, clk, Some(e));
    d.bus("b", 4, clk, Some(et));
    d.flop("c[0]", clk, Some(ets));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 2);
    assert_eq!(gate_en_of(&done, m, "c[0]"), Some(et));
    assert_eq!(by_name(&done.s.ir, m, "c[0]").en, Some(ets));
}

#[test]
fn a_candidate_the_signatures_refute_is_not_asked() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    let s = input(&mut d, "s");
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(s));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.solver_calls, 0);
    assert_eq!(done.pass.report.total(GateClass::BelowWidth), 1);
    assert_eq!(by_name(&done.s.ir, m, "b[0]").clk, Some(clk));
}

#[test]
fn an_implication_the_budget_does_not_decide_is_its_own_class() {
    let mut d = fx();
    let (clk, s) = (d.clk, d.f);
    let (en, e2) = product_enable(&mut d, 8);
    let e1 = and(&mut d, en, s);
    d.bus("g", 3, clk, Some(e2));
    d.flop("c[0]", clk, Some(e1));
    let m = d.m;
    let done = share(d.ir, (3, true, 1, 8));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.total(GateClass::ImplicationUndecided), 1);
    assert_eq!(done.relations, []);
    assert_eq!(by_name(&done.s.ir, m, "c[0]").clk, Some(clk));
    assert_eq!(
        note(&done, "SYN1205"),
        [
            "module top: 1 register bits stay ungated: an implication to a gated enable was not decided within 1 conflicts (c[0])"
        ]
    );
}

#[test]
fn an_equal_enable_the_budget_does_not_decide_stays_apart() {
    let mut d = fx();
    let clk = d.clk;
    let (en, e2) = product_enable(&mut d, 8);
    d.bus("a", 3, clk, Some(en));
    d.bus("c", 3, clk, Some(e2));
    let done = share(d.ir, (3, true, 1, 8));
    assert_eq!(done.pass.report.gates, 2);
    assert_eq!(done.relations, []);
    assert_eq!(
        note(&done, "SYN1206"),
        [
            "module top: 3 register bits are in groups whose enable equals another group's enable by simulation but was not proved within 1 conflicts, so they stay apart; 3 of them have a gate (c[0], c[1], c[2])"
        ]
    );
}

#[test]
fn max_candidates_bounds_the_questions() {
    let build = || {
        let mut d = fx();
        let clk = d.clk;
        let (x, y, z) = (d.e, d.f, d.r);
        d.bus("x", 3, clk, Some(x));
        d.bus("y", 3, clk, Some(y));
        d.bus("z", 3, clk, Some(z));
        let xy = and(&mut d, x, y);
        let xyz = and(&mut d, xy, z);
        d.flop("s[0]", clk, Some(xyz));
        d.ir
    };
    let one = share(build(), (3, true, 1000, 1));
    assert_eq!(one.pass.report.solver_calls, 1);
    assert_eq!(one.pass.report.total(GateClass::Implied), 1);
    let all = share(build(), (3, true, 1000, 8));
    assert_eq!(all.pass.report.solver_calls, 3);
}

#[test]
fn with_implication_off_no_small_group_joins() {
    let mut d = fx();
    let (clk, e, s) = (d.clk, d.e, d.f);
    let both = and(&mut d, e, s);
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(both));
    let done = share(d.ir, (3, false, 1000, 8));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.gated_bits, 4);
    assert_eq!(done.pass.report.solver_calls, 0);
    assert_eq!(done.pass.report.total(GateClass::BelowWidth), 1);
    assert_eq!(done.pass.report.total(GateClass::Implied), 0);
}

#[test]
fn an_implication_the_signatures_miss_is_refuted_by_the_proof() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    let s = input(&mut d, "s");
    // `m` is 1 on one value of 2^20, so no pattern of the signatures meets it.
    let mut m_lit = Lit::TRUE;
    for i in 0..20 {
        let v = d.ir.add_input(d.m, "k", i).unwrap();
        let v = if i < 10 { v.not() } else { v };
        m_lit = and(&mut d, m_lit, v);
    }
    let se = and(&mut d, s, e);
    let en1 = and(&mut d, se.not(), m_lit.not()).not();
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(en1));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert!(done.pass.report.solver_calls >= 1);
    assert_eq!(done.pass.report.total(GateClass::BelowWidth), 1);
    assert_eq!(done.relations, []);
    assert_eq!(by_name(&done.s.ir, m, "b[0]").en, Some(en1));
    assert_eq!(by_name(&done.s.ir, m, "b[0]").clk, Some(clk));
}

#[test]
fn an_equality_the_signatures_miss_is_refuted_by_the_proof() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    // `k` is 1 on one value of 2^20, so no pattern of the signatures meets it.
    let mut k = Lit::TRUE;
    for i in 0..20 {
        let v = d.ir.add_input(d.m, "k", i).unwrap();
        let v = if i < 10 { v.not() } else { v };
        k = and(&mut d, k, v);
    }
    let e2 = and(&mut d, e.not(), k.not()).not();
    d.bus("a", 3, clk, Some(e));
    d.bus("b", 3, clk, Some(e2));
    let done = share(d.ir, on(3));
    // Equal on every pattern, different as functions: two gates, no relation, no open note.
    assert_eq!(done.pass.report.gates, 2);
    assert_eq!(done.relations, []);
    assert!(done.pass.report.solver_calls >= 1);
    assert_eq!(note(&done, "SYN1206"), Vec::<String>::new());
}

/// Many groups: some with an equal twin, some with a small implying group.
fn many() -> BitIr {
    let mut d = fx();
    let clk = d.clk;
    let w = input(&mut d, "w");
    let u = input(&mut d, "u");
    for g in 0..300 {
        let en = input(&mut d, &format!("en{g}"));
        d.bus(&format!("r{g}_"), 3, clk, Some(en));
        if g < 50 {
            let both = and(&mut d, en, w);
            d.flop(&format!("s{g}"), clk, Some(both));
        } else if g < 100 {
            // `en` again, as `(en & u) | (en & !u)`.
            let p = and(&mut d, en, u);
            let q = and(&mut d, en, u.not());
            let same = and(&mut d, p.not(), q.not()).not();
            assert_ne!(same, en);
            d.bus(&format!("t{g}_"), 3, clk, Some(same));
        }
    }
    d.ir
}

#[test]
fn sharing_gives_the_same_result_at_any_thread_count() {
    let one = |threads: usize| {
        let ir = many();
        sc_kernel::pool(threads).unwrap().install(|| {
            let done = share(ir, on(3));
            (
                done.s.ir,
                done.pass.report.clone(),
                done.relations,
                done.pass.notes().len(),
            )
        })
    };
    let first = one(1);
    assert_eq!(first.1.gates, 300);
    assert_eq!(first.1.gated_bits, 900 + 50 + 150);
    assert_eq!(first.1.total(GateClass::Implied), 50);
    assert_eq!(first.2.len(), 100);
    for threads in [2, 8] {
        let again = one(threads);
        assert!(first.0.content_eq(&again.0), "{threads} threads");
        assert_eq!(first.1, again.1, "{threads} threads");
        assert_eq!(first.2, again.2, "{threads} threads");
        assert_eq!(first.3, again.3, "{threads} threads");
    }
}
