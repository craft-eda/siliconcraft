//! Sharing of mutually exclusive operators (`resource_share`): one test for each decision of
//! the activation walk, one for each op kind that shares, one for each check that keeps a share
//! sound, and the marks. Each share is exhaustive at widths 1 to 4 against the reference
//! evaluator (each `undef` an input shared by its readers) and proved by SAT on the lowered
//! circuits at wider widths (see `common/word_oracle.rs`).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    reason = "tests; a, b, c, d are operands, s, t, u selects, w a width"
)]

use craft_api::knob::Knobs as _;
use craft_core::id::DpRegionId;
use craft_kernel::{Env, Job};
use craft_pass::run_pass;
use craft_word::{OpKind, OpSpec, Pred, ValueId, WordIr};
use sc_synth::{
    ExclusiveCounts, ResourceShare, ShareOpts, WordRefinement, WordSubject, resource_share,
};

use crate::common::word_oracle::{B, exhaustive, proved_equal, value, verified};

fn run_with(ir: &WordIr, gain: bool, conflicts: u64) -> (WordIr, ExclusiveCounts) {
    let opts = ShareOpts {
        conflicts,
        require_gain: gain,
        fault: None,
    };
    resource_share(ir, &opts, &Job::default()).unwrap_or_else(|d| panic!("{d:#?}"))
}

/// Shares every kind and width, as the rules are tested.
fn run(ir: &WordIr) -> (WordIr, ExclusiveCounts) {
    run_with(ir, false, 200_000)
}

#[derive(Clone, Copy, Debug)]
enum K {
    N(OpKind),
    C(Pred),
}

fn mk(b: &mut B, k: K, x: ValueId, y: ValueId) -> ValueId {
    match k {
        K::N(kind) => b.n2(kind, x, y),
        K::C(p) => b.cmp(p, x, y),
    }
}

fn count(ir: &WordIr, k: K) -> usize {
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| match k {
            K::N(kind) => ir.op_kind(*o) == kind,
            K::C(p) => ir.op_kind(*o) == OpKind::Icmp && ir.icmp_pred(*o) == Some(p),
        })
        .count()
}

fn count_kind(ir: &WordIr, k: OpKind) -> usize {
    count(ir, K::N(k))
}

struct Ins {
    a: ValueId,
    b: ValueId,
    c: ValueId,
    d: ValueId,
    s: ValueId,
}

fn ins(b: &mut B, w: u32) -> Ins {
    Ins {
        a: b.input("a", w),
        b: b.input("b", w),
        c: b.input("c", w),
        d: b.input("d", w),
        s: b.input("s", 1),
    }
}

// ---- the share itself, for every kind ----------------------------------------------------------

fn pair(k: K, wide: &[u32]) {
    for w in 1..=4 {
        let mut b = B::new();
        let i = ins(&mut b, w);
        let x = mk(&mut b, k, i.a, i.b);
        let y = mk(&mut b, k, i.c, i.d);
        let o = b.mux(i.s, x, y);
        b.out("o", o);
        let (after, counts) = run(&b.ir);
        assert_eq!(counts.shared, 1, "{k:?} w{w}: {counts:?}");
        assert_eq!(count(&after, k), 1, "{k:?} w{w}");
        assert_eq!(
            count_kind(&after, OpKind::Mux),
            3,
            "{k:?} w{w}: one mux of each operand and the original"
        );
        exhaustive(&b.ir, &after);
        verified(&after);
    }
    for w in wide {
        let mut b = B::new();
        let i = ins(&mut b, *w);
        let x = mk(&mut b, k, i.a, i.b);
        let y = mk(&mut b, k, i.c, i.d);
        let o = b.mux(i.s, x, y);
        b.out("o", o);
        let (after, counts) = run(&b.ir);
        assert_eq!(counts.shared, 1, "{k:?} w{w}");
        proved_equal(&b.ir, &after);
    }
}

#[test]
fn add_shares() {
    pair(K::N(OpKind::Add), &[8, 16]);
}
#[test]
fn sub_shares() {
    pair(K::N(OpKind::Sub), &[8, 16]);
}
#[test]
fn mul_shares() {
    pair(K::N(OpKind::Mul), &[8]);
}
#[test]
fn divu_shares() {
    pair(K::N(OpKind::DivU), &[6]);
}
#[test]
fn divs_shares() {
    pair(K::N(OpKind::DivS), &[6]);
}
#[test]
fn modu_shares() {
    pair(K::N(OpKind::ModU), &[6]);
}
#[test]
fn mods_shares() {
    pair(K::N(OpKind::ModS), &[6]);
}
#[test]
fn shl_shares() {
    pair(K::N(OpKind::Shl), &[8, 16]);
}
#[test]
fn shru_shares() {
    pair(K::N(OpKind::ShrU), &[8, 16]);
}
#[test]
fn shrs_shares() {
    pair(K::N(OpKind::ShrS), &[8, 16]);
}
#[test]
fn ult_shares() {
    pair(K::C(Pred::Ult), &[8, 16]);
}
#[test]
fn eq_shares() {
    pair(K::C(Pred::Eq), &[8, 16]);
}
#[test]
fn slt_shares() {
    pair(K::C(Pred::Slt), &[8, 16]);
}

#[test]
fn three_exclusive_ops_become_one() {
    for w in 1..=3 {
        let mut b = B::new();
        let i = ins(&mut b, w);
        let e = b.input("e", w);
        let f = b.input("f", w);
        let t = b.input("t", 1);
        let x = b.n2(OpKind::Add, i.a, i.b);
        let y = b.n2(OpKind::Add, i.c, i.d);
        let z = b.n2(OpKind::Add, e, f);
        let inner = b.mux(t, y, z);
        let o = b.mux(i.s, x, inner);
        b.out("o", o);
        let (after, counts) = run(&b.ir);
        assert_eq!((counts.shared, counts.clusters), (2, 1), "w{w}");
        assert_eq!(count_kind(&after, OpKind::Add), 1);
        exhaustive(&b.ir, &after);
        verified(&after);
    }
}

#[test]
fn a_shared_operand_needs_no_mux() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let x = b.n2(OpKind::Sub, i.a, i.b);
    let y = b.n2(OpKind::Sub, i.a, i.d);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!((counts.shared, counts.muxes), (1, 1));
    exhaustive(&b.ir, &after);
}

#[test]
fn commuted_operands_line_up_for_a_commutative_op() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.d, i.a);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!((counts.shared, counts.muxes), (1, 1));
    exhaustive(&b.ir, &after);
    // `sub` is not commutative: the same pair of operands needs two muxes.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let x = b.n2(OpKind::Sub, i.a, i.b);
    let y = b.n2(OpKind::Sub, i.d, i.a);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (_, counts) = run(&b.ir);
    assert_eq!((counts.shared, counts.muxes), (1, 2));
}

// ---- the decisions of the activation walk -------------------------------------------------------

#[test]
fn a_mux_arm_is_active_under_its_select() {
    // The ops sit in different outputs, under a select and its complement.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(i.s, x, z);
    let o2 = b.mux(i.s, z, y);
    b.out("o1", o1);
    b.out("o2", o2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1);
    exhaustive(&b.ir, &after);
}

#[test]
fn overlapping_conditions_do_not_share() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let t = b.input("t", 1);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(i.s, x, z);
    let o2 = b.mux(t, y, z);
    b.out("o1", o1);
    b.out("o2", o2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0);
    assert!(counts.overlapping >= 1, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 2);
    // `s` and `s & t` overlap too.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let t = b.input("t", 1);
    let z = b.k(4, 0);
    let st = b.n2(OpKind::And, i.s, t);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(i.s, x, z);
    let o2 = b.mux(st, y, z);
    b.out("o1", o1);
    b.out("o2", o2);
    assert_eq!(run(&b.ir).1.shared, 0);
}

#[test]
fn a_condition_that_the_atoms_make_exclusive_is_proved_through_the_logic() {
    // `a < b` and `b < a` are two atoms of one shape that only the compare encoding relates.
    let mut b = B::new();
    let i = ins(&mut b, 8);
    let z = b.k(8, 0);
    let lt = b.cmp(Pred::Ult, i.a, i.b);
    let gt = b.cmp(Pred::Ult, i.b, i.a);
    let x = b.n2(OpKind::Add, i.c, i.d);
    let y = b.n2(OpKind::Sub, i.c, i.d);
    let _ = y;
    let w = b.n2(OpKind::Add, i.a, i.d);
    let o1 = b.mux(lt, x, z);
    let o2 = b.mux(gt, w, z);
    b.out("o1", o1);
    b.out("o2", o2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    proved_equal(&b.ir, &after);
}

#[test]
fn an_open_proof_shares_nothing() {
    let build = || {
        let mut b = B::new();
        let i = ins(&mut b, 16);
        let z = b.k(16, 0);
        let lt = b.cmp(Pred::Ult, i.a, i.b);
        let gt = b.cmp(Pred::Ult, i.b, i.a);
        let x = b.n2(OpKind::Add, i.c, i.d);
        let w = b.n2(OpKind::Add, i.a, i.d);
        let o1 = b.mux(lt, x, z);
        let o2 = b.mux(gt, w, z);
        b.out("o1", o1);
        b.out("o2", o2);
        b.ir
    };
    let ir = build();
    let (_, open) = run_with(&ir, false, 1);
    assert_eq!(open.shared, 0, "{open:?}");
    assert!(open.open >= 1, "{open:?}");
    let (_, closed) = run_with(&ir, false, 200_000);
    assert_eq!(closed.shared, 1, "{closed:?}");
}

#[test]
fn a_pair_whose_exclusion_rests_on_a_dont_care_arm_does_not_share() {
    // `mux(s, x, dc)` may become `x` everywhere, and `mux(s, dc, y)` may become `y`.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let d1 = b.dc(4);
    let d2 = b.dc(4);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(i.s, x, d1);
    let o2 = b.mux(i.s, d2, y);
    b.out("o1", o1);
    b.out("o2", o2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 2);
}

#[test]
fn an_arm_of_a_onehot_mux_is_active_under_its_select_bit_and_the_bits_must_exclude() {
    // sel = {not s, s}: bit 0 is `s`, bit 1 is `not s`: exclusive.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let ns = b.n1(OpKind::Not, i.s);
    let sel = b.nary(OpKind::Concat, &[ns, i.s]);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o = b.op(OpSpec::OnehotMux { sel, data: &[x, y] });
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    exhaustive(&b.ir, &after);
    // The select is an input: both bits may be set, and the walk does not say "exactly one".
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let sel = b.input("sel", 2);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o = b.op(OpSpec::OnehotMux { sel, data: &[x, y] });
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 2);
}

#[test]
fn onehot_selects_from_compares_of_one_field_exclude() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let x2 = b.input("x", 3);
    let k1 = b.k(3, 1);
    let k2 = b.k(3, 2);
    let e1 = b.cmp(Pred::Eq, x2, k1);
    let e2 = b.cmp(Pred::Eq, x2, k2);
    let sel = b.nary(OpKind::Concat, &[e2, e1]);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o = b.op(OpSpec::OnehotMux { sel, data: &[x, y] });
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    exhaustive(&b.ir, &after);
}

fn with_reg(b: &mut B, d: ValueId) {
    let clk = b.input("clk", 1);
    let r = b.op(OpSpec::Reg {
        name: "q",
        clk,
        d,
        en: None,
        reset: None,
    });
    b.out("q", r);
}

/// `op1` is read at an observation point built by `observe`, which shows the result of the
/// state op under the select `s`, so that a walk that passed the state op would take that
/// condition for the one of `op1`; `op2` is under `not s`.
fn observed_never_shares(observe: impl Fn(&mut B, ValueId, ValueId)) {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    observe(&mut b, x, i.s);
    // `x` is also read under `s`, as `y` is under `not s`: only the observation point keeps it
    // from excluding `y`.
    let ox = b.mux(i.s, x, z);
    b.out("ox", ox);
    let o = b.mux(i.s, z, y);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 2);
}

#[test]
fn a_value_read_by_an_output_is_always_active() {
    observed_never_shares(|b, x, _| b.out("x", x));
}

#[test]
fn a_value_read_by_a_register_is_always_active() {
    observed_never_shares(|b, x, s| {
        let clk = b.input("clk", 1);
        let r = b.op(OpSpec::Reg {
            name: "q",
            clk,
            d: x,
            en: None,
            reset: None,
        });
        let z = b.k(4, 0);
        let o = b.mux(s, r, z);
        b.out("q", o);
    });
}

#[test]
fn a_value_read_by_a_latch_is_always_active() {
    observed_never_shares(|b, x, s| {
        let en = b.input("en", 1);
        let l = b.op(OpSpec::Latch {
            name: "l",
            en,
            d: x,
        });
        let z = b.k(4, 0);
        let o = b.mux(s, l, z);
        b.out("l", o);
    });
}

#[test]
fn a_value_read_by_a_tristate_is_always_active() {
    observed_never_shares(|b, x, s| {
        let en = b.input("en", 1);
        let t = b.op(OpSpec::Tristate { en, data: x });
        let z = b.k(4, 0);
        let o = b.mux(s, t, z);
        b.out("t", o);
    });
}

#[test]
fn a_value_read_by_a_clock_gate_is_always_active() {
    observed_never_shares(|b, x, s| {
        let clk = b.input("clk", 1);
        let te = b.input("te", 1);
        let en = b.op(OpSpec::Extract {
            a: x,
            low: 0,
            width: 1,
        });
        let g = b.op(OpSpec::ClockGate {
            name: "g",
            clk,
            en,
            te,
        });
        let z = b.k(1, 0);
        let o = b.mux(s, g, z);
        b.out("g", o);
    });
}

#[test]
fn a_value_read_by_an_instance_is_always_active() {
    let mut ir = WordIr::new();
    let top = ir.add_module("top").unwrap();
    let callee = ir.add_module("callee").unwrap();
    let mut cb = B { ir, m: callee };
    let p = cb.input("p", 4);
    cb.out("r", p);
    let mut b = B { ir: cb.ir, m: top };
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let inst =
        b.ir.add_op(
            top,
            OpSpec::Inst {
                callee,
                name: "u",
                args: &[x],
            },
            None,
            None,
        )
        .unwrap();
    let r = value(&b.ir, inst);
    let rs = b.mux(i.s, r, z);
    b.out("r", rs);
    let ox = b.mux(i.s, x, z);
    b.out("ox", ox);
    let o = b.mux(i.s, z, y);
    b.out("o", o);
    let (after, counts) = resource_share(
        &b.ir,
        &ShareOpts {
            conflicts: 1000,
            require_gain: false,
            fault: None,
        },
        &Job::default(),
    )
    .unwrap();
    assert_eq!(counts.shared, 0, "{counts:?}");
    assert_eq!(
        after
            .ops_of(top)
            .into_iter()
            .filter(|o| after.op_kind(*o) == OpKind::Add)
            .count(),
        2
    );
}

#[test]
fn the_walk_passes_a_mux_into_a_register_but_not_the_register() {
    // Under a select, then into a register: active under the select.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let d = b.mux(i.s, x, y);
    with_reg(&mut b, d);
    let _ = z;
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 1);
    // The select of a mux that a register reads is a register output: a later cycle's value is
    // an atom, never a condition on this cycle's op.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let clk = b.input("clk", 1);
    let q = b.op(OpSpec::Reg {
        name: "q",
        clk,
        d: i.s,
        en: None,
        reset: None,
    });
    let o1 = b.mux(q, x, z);
    let o2 = b.mux(q, z, y);
    b.out("o1", o1);
    b.out("o2", o2);
    let (_, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "a register output is an atom: {counts:?}");
}

#[test]
fn a_path_that_enters_a_mux_by_its_select_adds_no_condition() {
    // `x` and `y` are compares that select inside muxes read under `s` and under `not s`: the
    // select path takes the activation of its mux and nothing more, so they exclude.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.cmp(Pred::Ult, i.a, i.b);
    let y = b.cmp(Pred::Ult, i.c, i.d);
    let m = b.mux(x, i.a, i.b);
    let n = b.mux(y, i.c, i.d);
    let o1 = b.mux(i.s, m, z);
    let o2 = b.mux(i.s, z, n);
    b.out("o1", o1);
    b.out("o2", o2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    exhaustive(&b.ir, &after);
    // Read by the select of a mux that an output shows, the compare is always active.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.cmp(Pred::Ult, i.a, i.b);
    let y = b.cmp(Pred::Ult, i.c, i.d);
    let m = b.mux(x, i.a, i.b);
    let n = b.mux(y, i.c, i.d);
    let o1 = b.mux(i.s, n, z);
    b.out("m", m);
    b.out("o1", o1);
    assert_eq!(run(&b.ir).1.shared, 0);
}

// ---- the checks that keep a share sound ---------------------------------------------------------

#[test]
fn a_pair_on_one_path_does_not_share() {
    // op2 reads op1 through a mux: sharing would make the shared op read itself.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let t = i.s;
    let op1 = b.n2(OpKind::Add, i.a, i.b);
    let m = b.mux(t, op1, z);
    let op2 = b.n2(OpKind::Add, m, i.c);
    let o = b.mux(t, op1, op2);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
    assert!(counts.loops >= 1, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 2);
    verified(&after);
}

#[test]
fn a_value_on_a_cycle_of_words_is_always_active() {
    // x = add(a, y), y = mux(s, x, c): a cycle of words. Another add sits under `not s`.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.mux(i.s, x, i.c);
    let xop =
        b.ir.ops_of(b.m)
            .into_iter()
            .find(|o| value(&b.ir, *o) == x)
            .unwrap();
    b.ir.set_arg(xop, 1, y).unwrap();
    let w = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(i.s, y, z);
    let o2 = b.mux(i.s, z, w);
    b.out("o1", o1);
    b.out("o2", o2);
    let (_, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
}

#[test]
fn an_op_whose_fanout_reaches_a_cycle_is_always_active() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.mux(i.s, x, i.c);
    let xop =
        b.ir.ops_of(b.m)
            .into_iter()
            .find(|o| value(&b.ir, *o) == x)
            .unwrap();
    // `p` feeds the cycle; it is read only under `s`.
    let p = b.n2(OpKind::Add, i.a, i.d);
    b.ir.set_arg(xop, 0, p).unwrap();
    b.ir.set_arg(xop, 1, y).unwrap();
    let q = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(i.s, p, z);
    let o2 = b.mux(i.s, z, q);
    b.out("o1", o1);
    b.out("o2", o2);
    let (_, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
}

#[test]
fn two_shares_that_close_a_loop_together_make_only_one() {
    // op1 -> op3 and op4 -> op2: each pair shares alone, both would read each other.
    let mut b = B::new();
    let i = ins(&mut b, 2);
    let g = b.input("g", 2);
    let h = b.input("h", 2);
    let z = b.k(2, 0);
    let op1 = b.n2(OpKind::Add, i.a, i.b);
    let op3 = b.n2(OpKind::Mul, op1, g);
    let op4 = b.n2(OpKind::Mul, i.c, i.d);
    let op2 = b.n2(OpKind::Add, op4, h);
    let ot = b.mux(i.s, op3, op4);
    let o3 = b.mux(i.s, z, op2);
    b.out("ot", ot);
    b.out("o3", o3);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    assert!(counts.loops >= 1, "{counts:?}");
    verified(&after);
    exhaustive(&b.ir, &after);
}

#[test]
fn an_op_that_feeds_the_atoms_of_its_own_condition_does_not_share() {
    // `op1` feeds `s1`, which selects in a mux read under u, and also one read under v. Its
    // activation keeps the atom `s1`, which is downstream of `op1`.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let u = b.input("u", 1);
    let v = b.input("v", 1);
    let z = b.k(4, 0);
    let op1 = b.n2(OpKind::Add, i.a, i.b);
    let s1 = b.n1(OpKind::OrR, op1);
    let m1 = b.mux(s1, op1, z);
    let m3 = b.mux(s1, i.c, i.d);
    let o1 = b.mux(u, m1, z);
    let o2 = b.mux(v, m3, z);
    let op2 = b.n2(OpKind::Add, i.c, i.d);
    let nv = b.mux(v, z, op2);
    let o3 = b.mux(u, z, nv);
    b.out("o1", o1);
    b.out("o2", o2);
    b.out("o3", o3);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 0, "{counts:?}");
    assert!(counts.loops >= 1, "{counts:?}");
    verified(&after);
}

#[test]
fn different_widths_or_kinds_do_not_share() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Sub, i.c, i.d);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    assert_eq!(run(&b.ir).1.shared, 0);
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let e = b.input("e", 3);
    let f = b.input("f", 3);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, e, f);
    let yz = b.ext(OpKind::Zext, y, 4);
    let o = b.mux(i.s, x, yz);
    b.out("o", o);
    assert_eq!(run(&b.ir).1.shared, 0);
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let x = b.cmp(Pred::Ult, i.a, i.b);
    let y = b.cmp(Pred::Slt, i.c, i.d);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    assert_eq!(run(&b.ir).1.shared, 0);
}

#[test]
fn a_share_does_not_read_a_select_that_an_earlier_share_changed() {
    // The adds share first. `sb` reads the first add, and two subtractions are exclusive only
    // through `sb`: the value of `sb` differs where the first add is not observed.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let e = b.input("e", 4);
    let z = b.k(4, 0);
    let op1 = b.n2(OpKind::Add, i.a, i.b);
    let op2 = b.n2(OpKind::Add, i.c, i.d);
    let sb = b.cmp(Pred::Ult, op1, e);
    let p = b.n2(OpKind::Sub, i.a, i.c);
    let q = b.n2(OpKind::Sub, i.b, i.d);
    let m1 = b.mux(sb, p, z);
    let m2 = b.mux(sb, z, q);
    let m = b.n2(OpKind::Or, m1, m2);
    let o = b.mux(i.s, m, z);
    let r = b.mux(i.s, op1, op2);
    b.out("o", o);
    b.out("r", r);
    let _ = z;
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    assert_eq!(count_kind(&after, OpKind::Add), 1);
    assert_eq!(count_kind(&after, OpKind::Sub), 2);
    verified(&after);
}

// ---- the area estimate --------------------------------------------------------------------------

#[test]
fn a_share_that_costs_more_than_it_saves_is_not_made() {
    // Two 16-bit compares need two operand muxes of 16 bits each: more than one compare.
    let mut b = B::new();
    let i = ins(&mut b, 16);
    let x = b.cmp(Pred::Ult, i.a, i.b);
    let y = b.cmp(Pred::Ult, i.c, i.d);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (_, counts) = run_with(&b.ir, true, 1000);
    assert_eq!((counts.shared, counts.no_gain), (0, 1), "{counts:?}");
    // Two 16-bit adders with one operand in common: one mux.
    let mut b = B::new();
    let i = ins(&mut b, 16);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.a, i.d);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (after, counts) = run_with(&b.ir, true, 1000);
    assert_eq!(counts.shared, 1, "{counts:?}");
    assert!(counts.saved > 0);
    proved_equal(&b.ir, &after);
    // Two multipliers share even with both operands muxed.
    let mut b = B::new();
    let i = ins(&mut b, 16);
    let x = b.n2(OpKind::Mul, i.a, i.b);
    let y = b.n2(OpKind::Mul, i.c, i.d);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    assert_eq!(run_with(&b.ir, true, 1000).1.shared, 1);
}

#[test]
fn compares_against_different_constants_do_not_share() {
    // `x == 1` and `x == 2` cost a wire of ands each; one shared compare needs an operand mux
    // and a full xor compare.
    let mut b = B::new();
    let i = ins(&mut b, 12);
    let k1 = b.k(12, 1);
    let k2 = b.k(12, 2);
    let x = b.cmp(Pred::Eq, i.a, k1);
    let y = b.cmp(Pred::Eq, i.a, k2);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (_, counts) = run_with(&b.ir, true, 1000);
    assert_eq!((counts.shared, counts.no_gain), (0, 1), "{counts:?}");
    assert_eq!(run(&b.ir).1.shared, 1, "the rule itself is sound");
}

#[test]
fn shifts_by_a_constant_amount_do_not_share() {
    // A constant shift is a move of wires.
    let mut b = B::new();
    let i = ins(&mut b, 16);
    let k1 = b.k(16, 1);
    let k2 = b.k(16, 2);
    let x = b.n2(OpKind::Shl, i.a, k1);
    let y = b.n2(OpKind::Shl, i.a, k2);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    assert_eq!(run_with(&b.ir, true, 1000).1.shared, 0);
    assert_eq!(run(&b.ir).1.shared, 1);
}

#[test]
fn an_add_of_a_constant_is_cheaper_than_the_mux_that_would_share_it() {
    let mut b = B::new();
    let i = ins(&mut b, 8);
    let k1 = b.k(8, 3);
    let k2 = b.k(8, 5);
    let x = b.n2(OpKind::Add, i.a, k1);
    let y = b.n2(OpKind::Add, i.a, k2);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (_, counts) = run_with(&b.ir, true, 1000);
    // The adds cost 2 * 4 * 8 = 64, the shared add 7 * 8 = 56 and one constant mux 8.
    assert_eq!(counts.shared, 0, "{counts:?}");
}

#[test]
fn an_op_in_an_addend_tree_is_not_split() {
    // `mul` feeds `add`: the lowering makes one counter tree and one final adder of the pair.
    let build = |tree: bool| {
        let mut b = B::new();
        let i = ins(&mut b, 8);
        let m = b.n2(OpKind::Mul, i.a, i.b);
        let x = if tree {
            b.n2(OpKind::Add, m, i.c)
        } else {
            b.n2(OpKind::Add, i.a, i.c)
        };
        let y = b.n2(OpKind::Add, i.c, i.d);
        let o = b.mux(i.s, x, y);
        b.out("o", o);
        b.ir
    };
    assert_eq!(run_with(&build(true), true, 1000).1.shared, 0);
    assert_eq!(run_with(&build(true), false, 1000).1.shared, 1);
    assert_eq!(run_with(&build(false), true, 1000).1.shared, 1);
}

// ---- marks --------------------------------------------------------------------------------------

fn tagged_pair(t1: Option<u32>, t2: Option<u32>) -> (WordIr, WordIr, ExclusiveCounts) {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let add = |b: &mut B, x, y, t: Option<u32>| {
        let op =
            b.ir.add_op(
                b.m,
                OpSpec::Nary {
                    kind: OpKind::Add,
                    args: &[x, y],
                },
                t.map(DpRegionId::new),
                None,
            )
            .unwrap();
        value(&b.ir, op)
    };
    let x = add(&mut b, i.a, i.b, t1);
    let y = add(&mut b, i.c, i.d, t2);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    (b.ir, after, counts)
}

#[test]
fn ops_with_equal_tags_share_and_keep_the_tag() {
    let (before, after, counts) = tagged_pair(Some(0), Some(0));
    assert_eq!(counts.shared, 1);
    let adds: Vec<_> = after
        .ops_of(after.modules()[0])
        .into_iter()
        .filter(|o| after.op_kind(*o) == OpKind::Add)
        .collect();
    assert_eq!(adds.len(), 1);
    assert_eq!(after.op_dp_region(adds[0]), Some(DpRegionId::new(0)));
    exhaustive(&before, &after);
}

#[test]
fn ops_with_different_tags_do_not_share() {
    for (t1, t2) in [(Some(0), None), (None, Some(0)), (Some(0), Some(1))] {
        let (_, after, counts) = tagged_pair(t1, t2);
        assert_eq!(counts.shared, 0, "{t1:?} {t2:?}");
        assert_eq!(count_kind(&after, OpKind::Add), 2);
    }
}

#[test]
fn an_array_read_keeps_its_flag() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let sel = b.input("sel", 2);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o = b.op(OpSpec::OnehotMux { sel, data: &[x, y] });
    let op =
        b.ir.ops_of(b.m)
            .into_iter()
            .find(|p| value(&b.ir, *p) == o)
            .unwrap();
    b.ir.set_array_read(op).unwrap();
    b.out("o", o);
    let (after, _) = run(&b.ir);
    let reads: Vec<_> = after
        .ops_of(after.modules()[0])
        .into_iter()
        .filter(|p| after.op_kind(*p) == OpKind::OnehotMux)
        .collect();
    assert_eq!(reads.len(), 1);
    assert!(after.is_array_read(reads[0]));
}

// ---- threads, runner ----------------------------------------------------------------------------

fn many_modules() -> WordIr {
    let mut ir = WordIr::new();
    for k in 0..10u32 {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut b = B { ir, m };
        let i = ins(&mut b, 8);
        let mut acc = b.k(8, 0);
        for j in 0..(2 + 6 * k) {
            let t = b.input(&format!("t{j}"), 1);
            let x = b.n2(OpKind::Add, i.a, i.b);
            let y = b.n2(OpKind::Add, i.c, i.d);
            let o = b.mux(t, x, y);
            acc = b.n2(OpKind::Xor, acc, o);
        }
        b.out("o", acc);
        ir = b.ir;
    }
    ir
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let ir = many_modules();
    let one = craft_kernel::run_at(1, || run(&ir)).unwrap();
    assert!(one.1.shared > 0);
    for threads in [8, 16] {
        let n = craft_kernel::run_at(threads, || run(&ir)).unwrap();
        assert_eq!(n.1, one.1, "{threads} threads");
        assert!(
            craft_word::text::structurally_equal(&n.0, &one.0),
            "{threads} threads"
        );
    }
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let ir = many_modules();
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs()
        .into_iter()
        .chain(craft_sat::SatKnobs::defs())
    {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "resource_share".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: crate::common::word_oracle::regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = ResourceShare::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(pass.counts.shared > 0, "{:?}", pass.counts);
}

/// The AND and XOR nodes of the lowered module.
fn lowered_size(ir: &WordIr) -> usize {
    use crate::common::fixture::{libs, match_lib};
    use craft_bit::NodeKind;
    let l = sc_synth::lower(ir, libs(), match_lib(), &sc_synth::LowerOpts::default()).unwrap();
    l.bit
        .modules()
        .into_iter()
        .flat_map(|m| l.bit.nodes_of(m))
        .filter(|n| matches!(l.bit.node_kind(*n), NodeKind::And | NodeKind::Xor))
        .count()
}

#[test]
fn a_share_makes_the_lowered_circuit_smaller_where_the_estimate_says_so() {
    // Two 32-bit adders and one with a shared constant and a narrow operand.
    for (name, narrow) in [
        ("32-bit variables", false),
        ("a zero-extended byte and a constant", true),
    ] {
        let mut b = B::new();
        let i = ins(&mut b, 32);
        let x8 = b.input("x8", 8);
        let y8 = b.input("y8", 8);
        let k = b.k(32, 4);
        let (x, y) = if narrow {
            let zx = b.ext(OpKind::Zext, x8, 32);
            let zy = b.ext(OpKind::Zext, y8, 32);
            (b.n2(OpKind::Add, zx, k), b.n2(OpKind::Add, zy, k))
        } else {
            (b.n2(OpKind::Add, i.a, i.b), b.n2(OpKind::Add, i.c, i.d))
        };
        let o = b.mux(i.s, x, y);
        b.out("o", o);
        let (after, counts) = run(&b.ir);
        assert_eq!(counts.shared, 1, "{name}");
        let (before_n, after_n) = (lowered_size(&b.ir), lowered_size(&after));
        assert!(after_n < before_n, "{name}: {before_n} then {after_n}");
    }
}

#[test]
fn a_sign_extended_operand_is_as_wide_as_its_result() {
    // `K + zext(x)` against `K + sext(y)`: the shared add reads a variable at every bit, so it
    // saves less than two chains of half adders cost.
    let mut b = B::new();
    let i = ins(&mut b, 32);
    let x8 = b.input("x8", 8);
    let y8 = b.input("y8", 8);
    let k = b.k(32, 4);
    let zx = b.ext(OpKind::Zext, x8, 32);
    let sy = b.ext(OpKind::Sext, y8, 32);
    let x = b.n2(OpKind::Add, k, zx);
    let y = b.n2(OpKind::Add, k, sy);
    let o = b.mux(i.s, x, y);
    b.out("o", o);
    assert_eq!(run_with(&b.ir, true, 1000).1.shared, 0);
    assert_eq!(run(&b.ir).1.shared, 1);
}

// ---- one chain for signed and unsigned order ----------------------------------------------------

const SIGNED: [Pred; 4] = [Pred::Slt, Pred::Sle, Pred::Sgt, Pred::Sge];

fn signed_count(ir: &WordIr) -> usize {
    SIGNED.iter().map(|p| count(ir, K::C(*p))).sum()
}

/// `ult(a, b)` and a signed compare of the same operands, in either order.
fn signed_pair(w: u32, p: Pred, swap: bool) -> WordIr {
    let mut b = B::new();
    let i = ins(&mut b, w);
    let u = b.cmp(Pred::Ult, i.a, i.b);
    let s = if swap {
        b.cmp(p, i.b, i.a)
    } else {
        b.cmp(p, i.a, i.b)
    };
    b.out("o_u", u);
    b.out("o_s", s);
    b.ir
}

#[test]
fn a_signed_compare_reads_the_chain_of_the_unsigned_one() {
    for p in SIGNED {
        for swap in [false, true] {
            // `slt` and `sge` of (a, b) read `ult(a, b)`; `sgt` and `sle` read `ult(b, a)`, which
            // is the compare of the swapped pair.
            if matches!(p, Pred::Slt | Pred::Sge) == swap {
                continue;
            }
            for w in 2..=4 {
                let ir = signed_pair(w, p, swap);
                let (after, counts) = run(&ir);
                assert_eq!(counts.signed, 1, "{p:?} swap {swap} w{w}: {counts:?}");
                assert_eq!(signed_count(&after), 0, "{p:?} w{w}");
                assert_eq!(count(&after, K::C(Pred::Ult)), 1, "{p:?} w{w}");
                exhaustive(&ir, &after);
                verified(&after);
            }
            for w in [8, 16] {
                let ir = signed_pair(w, p, swap);
                let (after, counts) = run(&ir);
                assert_eq!(counts.signed, 1, "{p:?} w{w}");
                proved_equal(&ir, &after);
            }
        }
    }
}

#[test]
fn a_signed_compare_with_a_constant_needs_one_xor() {
    for p in SIGNED {
        for k in 0..16 {
            let mut b = B::new();
            let a = b.input("a", 4);
            let c = b.k(4, k);
            let u = b.cmp(Pred::Ult, a, c);
            let s = b.cmp(p, a, c);
            let r = b.cmp(p, c, a);
            let ur = b.cmp(Pred::Ult, c, a);
            b.out("o_u", u);
            b.out("o_s", s);
            b.out("o_r", r);
            b.out("o_ur", ur);
            let (after, counts) = run(&b.ir);
            assert_eq!(counts.signed, 2, "{p:?} {k}: {counts:?}");
            assert_eq!(signed_count(&after), 0);
            exhaustive(&b.ir, &after);
        }
    }
}

#[test]
fn two_signed_orders_of_one_pair_share_the_xors() {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let u = b.cmp(Pred::Ult, i.a, i.b);
    let s1 = b.cmp(Pred::Slt, i.a, i.b);
    let s2 = b.cmp(Pred::Sge, i.a, i.b);
    b.out("o_u", u);
    b.out("o_s1", s1);
    b.out("o_s2", s2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.signed, 2);
    assert_eq!(count_kind(&after, OpKind::Xor), 1);
    exhaustive(&b.ir, &after);
}

#[test]
fn a_signed_compare_stays_without_an_unsigned_one_of_its_operands() {
    // No `ult` at all.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let s = b.cmp(Pred::Slt, i.a, i.b);
    b.out("o_s", s);
    assert_eq!(run(&b.ir).1.signed, 0);
    // The `ult` of the swapped pair is the chain of `slt` and no more than that: `sgt(a, b)`
    // reads it, `slt(a, b)` does not.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let v = b.cmp(Pred::Ult, i.b, i.a);
    let s = b.cmp(Pred::Slt, i.a, i.b);
    b.out("o_v", v);
    b.out("o_s", s);
    assert_eq!(run(&b.ir).1.signed, 0);
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let v = b.cmp(Pred::Ult, i.b, i.a);
    let s = b.cmp(Pred::Sgt, i.a, i.b);
    b.out("o_v", v);
    b.out("o_s", s);
    assert_eq!(run(&b.ir).1.signed, 1);
    // An `ult` of other operands.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let u = b.cmp(Pred::Ult, i.a, i.c);
    let s = b.cmp(Pred::Slt, i.a, i.b);
    b.out("o_u", u);
    b.out("o_s", s);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.signed, 0);
    assert_eq!(count(&after, K::C(Pred::Slt)), 1);
    // An unsigned compare that is no `ult` is not a chain to read.
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let u = b.cmp(Pred::Ule, i.a, i.b);
    let s = b.cmp(Pred::Slt, i.a, i.b);
    b.out("o_u", u);
    b.out("o_s", s);
    assert_eq!(run(&b.ir).1.signed, 0);
}

#[test]
fn a_one_bit_signed_compare_stays() {
    for p in SIGNED {
        let ir = signed_pair(1, p, false);
        let (after, counts) = run(&ir);
        assert_eq!(counts.signed, 0, "{p:?}");
        assert_eq!(signed_count(&after), 1);
    }
}

#[test]
fn signed_compares_of_different_marks_stay() {
    let build = |t1: Option<u32>, t2: Option<u32>| {
        let mut b = B::new();
        let i = ins(&mut b, 4);
        let cmp = |b: &mut B, p, t: Option<u32>| {
            let op =
                b.ir.add_op(
                    b.m,
                    OpSpec::Icmp {
                        pred: p,
                        a: i.a,
                        b: i.b,
                    },
                    t.map(DpRegionId::new),
                    None,
                )
                .unwrap();
            value(&b.ir, op)
        };
        let u = cmp(&mut b, Pred::Ult, t1);
        let s = cmp(&mut b, Pred::Slt, t2);
        b.out("o_u", u);
        b.out("o_s", s);
        b.ir
    };
    assert_eq!(run(&build(Some(0), None)).1.signed, 0);
    assert_eq!(run(&build(None, Some(0))).1.signed, 0);
    let ir = build(Some(0), Some(0));
    let (after, counts) = run(&ir);
    assert_eq!(counts.signed, 1);
    let ult = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.icmp_pred(*o) == Some(Pred::Ult))
        .unwrap();
    assert_eq!(after.op_dp_region(ult), Some(DpRegionId::new(0)));
    exhaustive(&ir, &after);
}

// ---- memories and arrays ----------------------------------------------------------------------

/// A memory of two rows of one bit.
fn memory(b: &mut B) -> ValueId {
    b.op(OpSpec::Memory {
        name: "m[0:1][0:0]",
        rows: 2,
        width: 1,
    })
}

#[test]
fn adds_behind_read_ports_under_a_select_share() {
    // A read port is no root: the add behind it is active when the read is.
    let mut b = B::new();
    let i = ins(&mut b, 1);
    let mem = memory(&mut b);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let rx = b.op(OpSpec::ReadPort { mem, addr: x });
    let ry = b.op(OpSpec::ReadPort { mem, addr: y });
    let o = b.mux(i.s, rx, ry);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1);
    assert_eq!(count_kind(&after, OpKind::Add), 1);
    assert_eq!(count_kind(&after, OpKind::ReadPort), 2);
    exhaustive(&b.ir, &after);
    verified(&after);
}

#[test]
fn adds_behind_array_gets_under_a_select_share() {
    // The index of an `array_get` is active when the element is read.
    let mut b = B::new();
    let i = ins(&mut b, 1);
    let e0 = b.input("e0", 2);
    let e1 = b.input("e1", 2);
    let arr = b.op(OpSpec::ArrayCreate { args: &[e0, e1] });
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let gx = b.op(OpSpec::ArrayGet { a: arr, i: x });
    let gy = b.op(OpSpec::ArrayGet { a: arr, i: y });
    let o = b.mux(i.s, gx, gy);
    b.out("o", o);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1);
    assert_eq!(count_kind(&after, OpKind::Add), 1);
    verified(&after);
}

#[test]
fn adds_behind_a_select_that_feeds_a_write_port_share() {
    // The data of a write port is read at every edge, like an output: the two adds behind the
    // arms of its select are exclusive, so they share.
    let mut b = B::new();
    let i = ins(&mut b, 1);
    let clk = b.input("clk", 1);
    let en = b.input("en", 1);
    let mask = b.k(1, 1);
    let mem = memory(&mut b);
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let data = b.mux(i.s, x, y);
    b.op(OpSpec::WritePort {
        mem,
        clk,
        addr: i.a,
        en,
        data,
        mask,
        priority: 0,
    });
    let r = b.op(OpSpec::ReadPort { mem, addr: i.b });
    b.out("r", r);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1);
    assert_eq!(count_kind(&after, OpKind::Add), 1);
    assert_eq!(count_kind(&after, OpKind::WritePort), 1);
    exhaustive(&b.ir, &after);
    verified(&after);
}

// ---- the folds of the circuit builder, seen through the exclusion proof -------------------------

/// Two adds under the selects `f(b, s, t)` and `g(b, s, t)` (one bit inputs `s`, `t`); the adds
/// share when the two selects are never 1 together.
fn exclusion_of(
    f: impl Fn(&mut B, ValueId, ValueId) -> ValueId,
    g: impl Fn(&mut B, ValueId, ValueId) -> ValueId,
) {
    let mut b = B::new();
    let i = ins(&mut b, 4);
    let t = b.input("t", 1);
    let z = b.k(4, 0);
    let (s1, s2) = (f(&mut b, i.s, t), g(&mut b, i.s, t));
    let x = b.n2(OpKind::Add, i.a, i.b);
    let y = b.n2(OpKind::Add, i.c, i.d);
    let o1 = b.mux(s1, x, z);
    let o2 = b.mux(s2, y, z);
    b.out("o1", o1);
    b.out("o2", o2);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.shared, 1, "{counts:?}");
    exhaustive(&b.ir, &after);
}

#[test]
fn an_and_with_a_true_input_is_the_other_input() {
    // `s & 1` is `s`, `!s` is its opposite: exclusive.
    exclusion_of(
        |b, s, _| {
            let one = b.k(1, 1);
            b.n2(OpKind::And, s, one)
        },
        |b, s, _| b.n1(OpKind::Not, s),
    );
}

#[test]
fn an_xor_of_equal_inputs_is_false() {
    // `t ^ t` is 0, so it is exclusive with anything.
    exclusion_of(|_, s, _| s, |b, _, t| b.n2(OpKind::Xor, t, t));
}

#[test]
fn an_xor_with_a_complemented_input_is_the_complement() {
    // `!s ^ t` is `!(s ^ t)`: exclusive with `s ^ t`.
    exclusion_of(
        |b, s, t| b.n2(OpKind::Xor, s, t),
        |b, s, t| {
            let n = b.n1(OpKind::Not, s);
            b.n2(OpKind::Xor, n, t)
        },
    );
}

#[test]
fn a_mux_with_a_false_select_is_its_else_arm() {
    // `0 ? t : s` is `s`: exclusive with `!s`.
    exclusion_of(
        |b, s, t| {
            let zero = b.k(1, 0);
            b.mux(zero, t, s)
        },
        |b, s, _| b.n1(OpKind::Not, s),
    );
}

#[test]
fn a_mux_of_complement_arms_is_an_xor() {
    // `t ? s : !s` is `!(t ^ s)`: exclusive with `t ^ s`, overlapping with `s`.
    exclusion_of(
        |b, s, t| {
            let n = b.n1(OpKind::Not, s);
            b.mux(t, s, n)
        },
        |b, s, t| b.n2(OpKind::Xor, t, s),
    );
}
