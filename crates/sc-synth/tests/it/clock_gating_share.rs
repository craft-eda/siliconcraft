//! Why this file is Rust: the relations, solver calls, classes, budgets and thread-count runs of the sharing, which IR text cannot say; the shared gates that a Bit IR text shows are cases in `tests/passes/clock_gating/`.
//!
//! The sharing of clock gates by the pass: groups of equal enable functions share one gate (S1),
//! groups below the least width join the gate of an enable they imply (S2). Every fixture runs
//! through `run_pass` with `ClockGateRefinement` and must give `Ok` with nothing undecided.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, e, m"
)]

use craft_bit::{BModuleId, BitIr, DffSpec, Lit, SetReset};
use craft_pass::{Subject, run_pass};
use sc_synth::{
    BitSubject, ClockGateOpts, ClockGateRefinement, ClockGating, GateClass, RelKind, Relation,
};

use super::clock_gating::{Fx, by_name, env, fx, gates, out, reproof, subject};
use super::clock_gating_check::product_enable;
use super::common::fixture::match_lib;

/// What a run gives: the result, the pass and the relations it recorded.
struct Done {
    s: BitSubject,
    pass: ClockGating<'static>,
    relations: Vec<Relation>,
}

fn share(
    ir: BitIr,
    (min_width, implication, conflicts, max_candidates): (u32, bool, u64, u32),
) -> Done {
    let mut s = subject(ir);
    let mut pass = ClockGating::new(
        match_lib(),
        ClockGateOpts {
            min_width,
            implication,
            prove: reproof(conflicts),
            max_candidates,
            hold: false,
            hold_levels: 25,
            hold_candidates: 1000,
            hold_conflicts: 10,
            hold_vars: 1000,
            hold_flops: 10,
            hold_cover: false,
            hold_cover_vars: 16,
            hold_cover_alphas: 4,
            hold_cover_steps: 4096,
            constraint_roots: false,
            reproof: reproof(1000),
        },
    );
    let check = ClockGateRefinement::new(reproof(1000));
    run_pass(&mut env(), &mut pass, &mut s, &check).unwrap();
    assert_eq!(check.undecided(), 0);
    let verified = s.verify();
    assert!(verified.is_empty(), "{verified:#?}");
    let relations = pass.record().relations.clone();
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
            "module top: 6 register bits are in groups whose enable equals another group's enable by simulation but was not proved within 1 conflicts, so they stay apart; 6 of them have a gate (a[0], a[1], a[2], c[0], c[1], ...)"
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
    let k = rare_hard(&mut d);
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

#[test]
fn guided_simulation_separates_rare_enables_without_sat() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    let k = rare(&mut d);
    let e2 = and(&mut d, e.not(), k.not()).not();
    d.bus("a", 3, clk, Some(e));
    d.bus("b", 3, clk, Some(e2));
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 2);
    assert_eq!(done.relations, []);
    assert_eq!(done.pass.report.solver_calls, 0);
}

/// Many groups: some with an equal twin, some with a small implying group.
fn many() -> BitIr {
    let mut d = fx();
    let clk = d.clk;
    let w = input(&mut d, "w");
    let u = input(&mut d, "u");
    for g in 0..4200 {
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
        craft_kernel::pool(threads).unwrap().install(|| {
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
    assert_eq!(first.1.gates, 4200);
    assert_eq!(first.1.gated_bits, 4200 * 3 + 50 + 150);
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

/// An enable that is 1 on one value of 2^20 (no pattern of the signatures meets it), and a
/// second enable `e | k` that the signatures see as `e`.
fn rare(d: &mut Fx) -> Lit {
    let mut k = Lit::TRUE;
    for i in 0..20 {
        let v = d.ir.add_input(d.m, "k", i).unwrap();
        let v = if i < 10 { v.not() } else { v };
        k = and(d, k, v);
    }
    k
}

#[test]
fn an_edited_bit_ir_with_a_fanin_of_a_higher_id_still_merges_equal_enables() {
    let mut d = fx();
    let (clk, x) = (d.clk, d.x);
    let x2 = input(&mut d, "x2");
    let y = input(&mut d, "y");
    let e1 = and(&mut d, x, y);
    let z = and(&mut d, x, x2);
    let e2 = and(&mut d, z, x2);
    // `e1` now reads `z`, a node with a higher ID: `x & z`, equal to `e2`.
    d.ir.replace_uses(y, z).unwrap();
    assert!(z.node().raw() > e1.node().raw());
    d.bus("a", 2, clk, Some(e1));
    d.bus("b", 2, clk, Some(e2));
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.gated_bits, 4);
    assert_eq!(done.relations.len(), 1);
}

#[test]
fn the_merge_is_transitive_over_the_class_of_equal_signatures() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    let k = rare(&mut d);
    // A is `e`; B and C are `e | k` written two ways. All three have the same signature, B and
    // C are equal functions, A is not equal to either.
    let b = and(&mut d, e.not(), k.not()).not();
    let both = and(&mut d, e, k);
    let t = d.ir.xor(d.m, e, k, None).unwrap();
    let c = d.ir.xor(d.m, t, both, None).unwrap();
    assert_ne!(b, c);
    d.bus("a", 3, clk, Some(e));
    d.bus("b", 3, clk, Some(b));
    d.bus("c", 3, clk, Some(c));
    let done = share(d.ir, on(3));
    // B and C merge in the first SAT round after guided simulation splits A out: two gates, one relation.
    assert_eq!(done.pass.report.gates, 2);
    assert_eq!(done.relations.len(), 1);
    assert_eq!(done.relations[0].kind, RelKind::Equal);
}

#[test]
fn both_groups_of_an_open_pair_are_counted_and_a_small_one_is_in_the_class() {
    let mut d = fx();
    let clk = d.clk;
    let (en, e2) = product_enable(&mut d, 8);
    // The first group is below the width and the second reaches it: merging would gate both.
    d.bus("a", 2, clk, Some(en));
    d.bus("c", 3, clk, Some(e2));
    // Implication is off, so the small group is left by the open equality alone.
    let done = share(d.ir, (3, false, 1, 8));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.total(GateClass::EqualUndecided), 2);
    assert_eq!(done.pass.report.total(GateClass::BelowWidth), 0);
    assert_eq!(
        note(&done, "SYN1206"),
        [
            "module top: 5 register bits are in groups whose enable equals another group's enable by simulation but was not proved within 1 conflicts, so they stay apart; 3 of them have a gate (a[0], a[1], c[0], c[1], c[2])"
        ]
    );
}

#[test]
fn an_open_pair_that_could_not_reach_the_width_together_is_below_the_width() {
    let mut d = fx();
    let clk = d.clk;
    let (en, e2) = product_enable(&mut d, 8);
    d.bus("a", 1, clk, Some(en));
    d.bus("c", 1, clk, Some(e2));
    let done = share(d.ir, (3, true, 1, 8));
    assert_eq!(done.pass.report.total(GateClass::BelowWidth), 2);
    assert_eq!(done.pass.report.total(GateClass::EqualUndecided), 0);
    assert_eq!(note(&done, "SYN1206"), Vec::<String>::new());
}

#[test]
fn groups_with_equal_enables_and_different_winning_resets_do_not_share() {
    let mut d = fx();
    let (clk, x, y, r) = (d.clk, d.x, d.f, d.r);
    let r2 = input(&mut d, "r2");
    let e1 = and(&mut d, x, y);
    let e2 = and(&mut d, e1, y);
    let e3 = and(&mut d, e2, y);
    for i in 0..3 {
        d.flop_with(
            &format!("a[{i}]"),
            clk,
            Some(e1),
            Some((r, SetReset::Reset)),
        );
        d.flop_with(
            &format!("b[{i}]"),
            clk,
            Some(e2),
            Some((r2, SetReset::Reset)),
        );
        d.flop(&format!("c[{i}]"), clk, Some(e3));
    }
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 3);
    assert_eq!(done.relations, []);
    assert_eq!(done.pass.report.solver_calls, 0);
}

#[test]
fn a_small_group_with_a_winning_reset_joins_the_or_gate_and_keeps_its_enable() {
    let mut d = fx();
    let (clk, e, s, r) = (d.clk, d.e, d.f, d.r);
    let both = and(&mut d, e, s);
    for i in 0..3 {
        d.flop_with(&format!("a[{i}]"), clk, Some(e), Some((r, SetReset::Reset)));
    }
    d.flop_with("b[0]", clk, Some(both), Some((r, SetReset::Reset)));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.relations.len(), 1);
    assert_eq!(done.relations[0].kind, RelKind::Implies);
    let b0 = by_name(&done.s.ir, m, "b[0]");
    assert_eq!(b0.en, Some(both));
    assert_eq!(b0.sync_ctrl, Some((r, SetReset::Reset)));
    // The gate enable is the OR of `e` and the reset, not `e`.
    let gate_en = gate_en_of(&done, m, "b[0]").unwrap();
    assert_ne!(gate_en, e);
    assert!(gate_en.is_compl());
}

#[test]
fn a_small_group_with_a_reset_under_its_enable_joins_the_plain_gate() {
    let mut d = fx();
    let (clk, e, s, r) = (d.clk, d.e, d.f, d.r);
    let both = and(&mut d, e, s);
    let under_e = and(&mut d, r, e);
    let under_both = and(&mut d, r, both);
    for i in 0..3 {
        d.flop_with(
            &format!("a[{i}]"),
            clk,
            Some(e),
            Some((under_e, SetReset::Reset)),
        );
    }
    d.flop_with("b[0]", clk, Some(both), Some((under_both, SetReset::Reset)));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.relations.len(), 1);
    assert_eq!(gate_en_of(&done, m, "b[0]"), Some(e));
    assert_eq!(by_name(&done.s.ir, m, "b[0]").en, Some(both));
}

#[test]
fn modules_with_equal_enables_get_their_own_gates() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    d.bus("a", 3, clk, Some(e));
    let other = d.ir.add_module("other");
    let clk2 = d.ir.add_input(other, "clk", 0).unwrap();
    let e2 = d.ir.add_input(other, "e", 0).unwrap();
    let dd = d.ir.add_input(other, "d", 0).unwrap();
    for i in 0..3 {
        let spec = DffSpec {
            clk: clk2,
            d: dd,
            en: Some(e2),
            async_ctrl: None,
            sync_ctrl: None,
        };
        d.ir.dff(other, spec, &format!("b[{i}]"), None).unwrap();
    }
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 2);
    assert_eq!(done.relations, []);
    assert_eq!(done.pass.report.solver_calls, 0);
}

#[test]
fn a_candidate_that_is_no_part_of_the_enable_is_found_by_the_signatures() {
    let mut d = fx();
    let (clk, e, f, g) = (d.clk, d.e, d.f, d.r);
    // The gated enable is `e | g`; the small enable `e & f` implies it, and `e | g` is no
    // literal of the AND tree of `e & f`.
    let wide = and(&mut d, e.not(), g.not()).not();
    let small = and(&mut d, e, f);
    d.bus("a", 3, clk, Some(wide));
    d.flop("b[0]", clk, Some(small));
    let m = d.m;
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.relations.len(), 1);
    assert_eq!(gate_en_of(&done, m, "b[0]"), Some(wide));
}

#[test]
fn an_enable_with_no_ones_in_its_signature_is_counted_not_searched() {
    let mut d = fx();
    let (clk, e) = (d.clk, d.e);
    let k = rare(&mut d);
    d.bus("a", 4, clk, Some(e));
    d.flop("s[0]", clk, Some(k));
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, 1);
    assert_eq!(done.pass.report.total(GateClass::SearchLimited), 1);
    assert_eq!(
        note(&done, "SYN1217"),
        [
            "module top: 1 register bits stay ungated: the search for an implied enable ended at its limit of 128 candidates, or their enable has no signature to search by (s[0])"
        ]
    );
}

#[test]
fn a_scan_that_ends_at_its_limit_is_counted() {
    let mut d = fx();
    let clk = d.clk;
    let (s, t) = (input(&mut d, "s"), input(&mut d, "t"));
    for g in 0..60 {
        let en = input(&mut d, &format!("g{g}"));
        d.bus(&format!("r{g}_"), 3, clk, Some(en));
    }
    let small = and(&mut d, s, t);
    d.flop("q[0]", clk, Some(small));
    // One candidate, so the scan looks at 16 of the 60 gated groups.
    let done = share(d.ir, (3, true, 1000, 1));
    assert_eq!(done.pass.report.gates, 60);
    assert_eq!(done.pass.report.total(GateClass::SearchLimited), 1);
    assert_eq!(
        note(&done, "SYN1217"),
        [
            "module top: 1 register bits stay ungated: the search for an implied enable ended at its limit of 16 candidates, or their enable has no signature to search by (q[0])"
        ]
    );
}

#[test]
fn a_second_run_after_an_implied_join_gates_nothing() {
    let mut d = fx();
    let (clk, e, s) = (d.clk, d.e, d.f);
    let both = and(&mut d, e, s);
    d.bus("a", 4, clk, Some(e));
    d.flop("b[0]", clk, Some(both));
    let first = share(d.ir, on(3));
    assert_eq!(first.pass.report.total(GateClass::Implied), 1);
    let second = share(first.s.ir.clone(), on(3));
    assert_eq!(second.pass.report.gates, 0);
    assert_eq!(second.pass.report.total(GateClass::NoEnable), 4);
    assert_eq!(second.pass.report.total(GateClass::BelowWidth), 1);
    assert!(second.s.ir.content_eq(&first.s.ir));
}

/// A rare-1 predicate (`1` on a single 32-bit pattern with alternating polarities and `a == b`
/// encoded as OR-of-ANDs before the polarity check) so random, biased and bounded guided
/// simulation all miss it while SAT solves it by unit propagation.
fn rare_hard(d: &mut Fx) -> Lit {
    let mut eq_all = Lit::TRUE;
    let mut alt_all = Lit::TRUE;
    for i in 0..32u32 {
        let a = d.ir.add_input(d.m, "ha", i).unwrap();
        let b = d.ir.add_input(d.m, "hb", i).unwrap();
        let both_one = and(d, a, b);
        let both_zero = and(d, a.not(), b.not());
        let eq = and(d, both_one.not(), both_zero.not()).not();
        eq_all = and(d, eq_all, eq);
        let want_a = if i.is_multiple_of(2) { a.not() } else { a };
        alt_all = and(d, alt_all, want_a);
    }
    and(d, eq_all, alt_all)
}

#[test]
fn a_class_of_signatures_that_tell_nothing_costs_a_proof_per_group_not_per_pair() {
    let mut d = fx();
    let clk = d.clk;
    let k = rare_hard(&mut d);
    // Every enable is `k & y`: 1 on one value of 2^64 and more, so random, biased and guided
    // simulation all see 0 and the 40 enables are one class, yet no two are equal functions.
    let groups: u32 = 40;
    for g in 0..groups {
        let y = input(&mut d, &format!("y{g}"));
        let en = and(&mut d, k, y);
        d.bus(&format!("r{g}_"), 3, clk, Some(en));
    }
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, groups);
    assert_eq!(done.relations, []);
    // Counterexample refinement splits the class in a few rounds instead of `groups * (groups - 1) / 2 = 780`.
    let calls = done.pass.report.solver_calls;
    assert!(calls >= u64::from(groups) - 1, "{calls}");
    assert!(calls <= 3 * u64::from(groups), "{calls}");
}

#[test]
fn guided_simulation_splits_a_class_of_rare_and_enables_without_sat() {
    let mut d = fx();
    let clk = d.clk;
    let k = rare(&mut d);
    let groups: u32 = 40;
    for g in 0..groups {
        let y = input(&mut d, &format!("y{g}"));
        let en = and(&mut d, k, y);
        d.bus(&format!("r{g}_"), 3, clk, Some(en));
    }
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, groups);
    assert_eq!(done.relations, []);
    assert_eq!(done.pass.report.solver_calls, 0);
}

#[test]
fn counterexample_shielding_on_non_constant_enables_splits_in_a_few_rounds() {
    let mut d = fx();
    let (clk, s) = (d.clk, d.e);
    let h = rare_hard(&mut d);
    // Group 0 has `s | (s_a & s_b)` while groups 1..40 have `s | (h & y_g)`: all 40 see both 0
    // and 1 from `s`, yet SAT on `(g_0, g_k)` prefers setting `g_0 = 1, g_k = 0` via `s_a & s_b`.
    let sa = input(&mut d, "sa");
    let sb = input(&mut d, "sb");
    let easy = and(&mut d, sa, sb);
    let mut k_easy = easy;
    for i in 0..16u32 {
        let v = d.ir.add_input(d.m, "ez", i).unwrap();
        k_easy = and(&mut d, k_easy, v);
    }
    let g0 = and(&mut d, s.not(), k_easy.not()).not();
    d.bus("g0_", 3, clk, Some(g0));
    let groups: u32 = 40;
    for g in 1..groups {
        let y = input(&mut d, &format!("y{g}"));
        let hy = and(&mut d, h, y);
        let en = and(&mut d, s.not(), hy.not()).not();
        d.bus(&format!("g{g}_"), 3, clk, Some(en));
    }
    let done = share(d.ir, on(3));
    assert_eq!(done.pass.report.gates, groups);
    assert_eq!(done.relations, []);
    let calls = done.pass.report.solver_calls;
    assert!(calls <= 4 * u64::from(groups), "{calls}");
}

fn add_guided_and_cex_classes(ir: &mut BitIr, m: BModuleId, clk: Lit, prefix: &str) -> (u32, u32) {
    let input_m = |ir: &mut BitIr, name: &str| ir.add_input(m, name, 0).unwrap();
    let and_m = |ir: &mut BitIr, a: Lit, b: Lit| ir.and(m, a, b, None).unwrap();
    let bus_m = |ir: &mut BitIr, base: &str, width: usize, en: Lit| {
        for i in 0..width {
            let d = ir.add_input(m, &format!("{base}d{i}"), 0).unwrap();
            let spec = DffSpec {
                clk,
                d,
                en: Some(en),
                async_ctrl: None,
                sync_ctrl: None,
            };
            ir.dff(m, spec, &format!("{base}{i}"), None).unwrap();
        }
    };

    // Rare-1 class split by guided simulation (no SAT needed).
    let mut k_rare = Lit::TRUE;
    for i in 0..20u32 {
        let v = ir.add_input(m, &format!("{prefix}_kr"), i).unwrap();
        let v = if i < 10 { v.not() } else { v };
        k_rare = and_m(ir, k_rare, v);
    }
    for g in 0..16u32 {
        let y = input_m(ir, &format!("{prefix}_ry{g}"));
        let en = and_m(ir, k_rare, y);
        bus_m(ir, &format!("{prefix}_r{g}_"), 3, en);
    }

    // Rare-hard shielded non-constant class split by SAT + opposite-witness + CEX refinement.
    let mut eq_all = Lit::TRUE;
    let mut alt_all = Lit::TRUE;
    for i in 0..32u32 {
        let a = ir.add_input(m, &format!("{prefix}_ha"), i).unwrap();
        let b = ir.add_input(m, &format!("{prefix}_hb"), i).unwrap();
        let both_one = and_m(ir, a, b);
        let both_zero = and_m(ir, a.not(), b.not());
        let eq = and_m(ir, both_one.not(), both_zero.not()).not();
        eq_all = and_m(ir, eq_all, eq);
        let want_a = if i.is_multiple_of(2) { a.not() } else { a };
        alt_all = and_m(ir, alt_all, want_a);
    }
    let h = and_m(ir, eq_all, alt_all);

    let s = input_m(ir, &format!("{prefix}_s"));
    let mut k_easy = Lit::TRUE;
    for i in 0..18u32 {
        let v = ir.add_input(m, &format!("{prefix}_ez"), i).unwrap();
        k_easy = and_m(ir, k_easy, v);
    }
    let g0 = and_m(ir, s.not(), k_easy.not()).not();
    bus_m(ir, &format!("{prefix}_g0_"), 3, g0);
    for g in 1..16u32 {
        let y = input_m(ir, &format!("{prefix}_sy{g}"));
        let hy = and_m(ir, h, y);
        let en = and_m(ir, s.not(), hy.not()).not();
        bus_m(ir, &format!("{prefix}_g{g}_"), 3, en);
    }

    // Two distinct structural forms of `s | h` that merge in SAT.
    let u = input_m(ir, &format!("{prefix}_u"));
    let lhs = and_m(ir, s.not(), h.not()).not();
    let p = and_m(ir, lhs, u);
    let q = and_m(ir, lhs, u.not());
    let rhs = and_m(ir, p.not(), q.not()).not();
    bus_m(ir, &format!("{prefix}_eq0_"), 3, lhs);
    bus_m(ir, &format!("{prefix}_eq1_"), 3, rhs);

    // 16 guided + 16 shielded + 1 merged equal pair (33 gates total per module).
    (33, 1)
}

#[test]
fn guided_and_cex_refinement_give_the_same_result_at_any_thread_count() {
    let build = || {
        let mut ir = BitIr::new();
        let m0 = ir.add_module("m0");
        let clk0 = ir.add_input(m0, "clk", 0).unwrap();
        let (gates0, rels0) = add_guided_and_cex_classes(&mut ir, m0, clk0, "a");
        let m1 = ir.add_module("m1");
        let clk1 = ir.add_input(m1, "clk", 0).unwrap();
        let (gates1, rels1) = add_guided_and_cex_classes(&mut ir, m1, clk1, "b");
        (ir, gates0 + gates1, rels0 + rels1)
    };
    let one = |threads: usize| {
        let (ir, want_gates, want_rels) = build();
        craft_kernel::pool(threads).unwrap().install(|| {
            let done = share(ir, on(3));
            (
                done.s.ir,
                done.pass.report.clone(),
                done.relations,
                done.pass.notes().clone(),
                want_gates,
                want_rels,
            )
        })
    };
    let first = one(1);
    assert_eq!(first.1.gates, first.4);
    assert_eq!(first.2.len(), first.5 as usize);
    for threads in [2, 8] {
        let again = one(threads);
        assert!(first.0.content_eq(&again.0), "{threads} threads");
        assert_eq!(first.1, again.1, "{threads} threads");
        assert_eq!(first.2, again.2, "{threads} threads");
        assert_eq!(first.3, again.3, "{threads} threads");
    }
}
