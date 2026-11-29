//! Rules 6, 10, 11 and 12 of the canonicalisation and the decoder sharing of the lowering (issue
//! #1618): one positive and one negative test for each rule, each exhaustive at widths 1 to 4
//! against the Word evaluator (`exhaustive`: every free value an input) and proved by SAT at wider
//! widths, and a mutation for each rule (`FoldMutation`, `DecoderFault`) that the same oracle must
//! reject.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b, c are operands, w a width, k a constant"
)]

use sc_synth::lower::check::self_check;
use sc_synth::{CanonCounts, DecoderFault, LowerOpts, canonicalise_with, lower};
use sc_word::{
    FoldFlag, FoldMutation, FoldOpts, OpKind, OpSpec, Pred, Rule, ValueId, WordIr, decoder_groups,
};

use crate::common::fixture::{libs, match_lib};
use crate::common::word_oracle::{
    B, exhaustive, kinds, proved_equal, try_exhaustive, try_proved_equal, verified,
};

type Build<'a> = &'a dyn Fn(&mut B, u32) -> Vec<ValueId>;

fn module(w: u32, build: Build<'_>) -> B {
    let mut b = B::new();
    let outs = build(&mut b, w);
    for (i, v) in outs.iter().enumerate() {
        b.out(&format!("o{i}"), *v);
    }
    b
}

fn run(b: &B, opts: FoldOpts) -> (WordIr, CanonCounts) {
    canonicalise_with(&b.ir, opts).unwrap_or_else(|d| panic!("{d:#?}"))
}

fn count(ir: &WordIr, kind: OpKind) -> usize {
    kinds(ir).into_iter().filter(|k| *k == kind).count()
}

/// Runs `build` at the widths in `small` (exhaustive) and `wide` (SAT); `fires` says whether
/// `rule` must fire at every width of `from` or above. Returns the results by width.
fn check(
    rule: Rule,
    fires: bool,
    opts: FoldOpts,
    small: std::ops::RangeInclusive<u32>,
    wide: &[u32],
    build: Build<'_>,
) -> Vec<(u32, B, WordIr)> {
    let mut out = Vec::new();
    for w in small.chain(wide.iter().copied()) {
        let b = module(w, build);
        let (after, counts) = run(&b, opts);
        let n = counts.stats.count(rule);
        assert_eq!(
            n > 0,
            fires,
            "{} at width {w}: fired {n} times",
            rule.name()
        );
        verified(&after);
        if w <= 4 {
            exhaustive(&b.ir, &after);
        } else {
            proved_equal(&b.ir, &after);
        }
        out.push((w, b, after));
    }
    out
}

/// The mutated rule fires and the oracle rejects the result at some width of `small`.
fn rejected(rule: Rule, m: FoldMutation, small: std::ops::RangeInclusive<u32>, build: Build<'_>) {
    let opts = FoldOpts::all().mutated(m);
    let mut found = false;
    for w in small {
        let b = module(w, build);
        let (after, counts) = run(&b, opts);
        if counts.stats.count(rule) > 0 && try_exhaustive(&b.ir, &after).is_err() {
            found = true;
        }
    }
    assert!(found, "{m:?} was not rejected");
}

fn all() -> FoldOpts {
    FoldOpts::all()
}

// ---- rule 10: decoders --------------------------------------------------------------------------

/// The bits `i` of `1 << a`, `a` of width `w`, in a value of 8 bits.
fn decoder(b: &mut B, w: u32) -> Vec<ValueId> {
    let a = b.input("a", w);
    let a = if w < 8 { b.ext(OpKind::Zext, a, 8) } else { a };
    let one = b.k(8, 1);
    let sh = b.n2(OpKind::Shl, one, a);
    [0u32, 1, 3, 5, 7]
        .iter()
        .map(|i| b.slice(sh, *i, 1))
        .collect()
}

#[test]
fn decoder_slice_is_an_equality_with_the_index() {
    let r = check(Rule::DecoderSlice, true, all(), 1..=4, &[5, 8], &decoder);
    for (w, _, after) in &r {
        assert_eq!(count(after, OpKind::Shl), 0, "width {w}");
        assert_eq!(count(after, OpKind::Slice), 0, "width {w}");
    }
}

#[test]
fn decoder_slice_is_off_with_the_option() {
    let off = all().with(FoldFlag::Decoders, false);
    check(Rule::DecoderSlice, false, off, 2..=3, &[], &decoder);
}

#[test]
fn decoder_slice_needs_a_shift_of_one_and_a_one_bit_slice() {
    // `shl(2, a)` is not a decoder, and a slice of two bits is not one output.
    check(Rule::DecoderSlice, false, all(), 1..=4, &[8], &|b, w| {
        let a = b.input("a", w);
        let a = if w < 8 { b.ext(OpKind::Zext, a, 8) } else { a };
        let two = b.k(8, 2);
        let sh = b.n2(OpKind::Shl, two, a);
        let one = b.k(8, 1);
        let sh1 = b.n2(OpKind::Shl, one, a);
        vec![b.slice(sh, 3, 1), b.slice(sh1, 2, 2)]
    });
}

#[test]
fn decoder_slice_mutations_are_rejected() {
    rejected(
        Rule::DecoderSlice,
        FoldMutation::DecoderOffByOne,
        1..=4,
        &decoder,
    );
    // A shift of 2 is no decoder: the mutation takes any base as 1.
    rejected(
        Rule::DecoderSlice,
        FoldMutation::DecoderAnyBase,
        1..=4,
        &|b, w| {
            let a = b.input("a", w);
            let a = b.ext(OpKind::Zext, a, 8);
            let two = b.k(8, 2);
            let sh = b.n2(OpKind::Shl, two, a);
            vec![b.slice(sh, 3, 1)]
        },
    );
}

// ---- shifts by a constant -------------------------------------------------------------------------

fn const_shifts(b: &mut B, w: u32) -> Vec<ValueId> {
    let a = b.input("a", w);
    let mut v = Vec::new();
    for k in 0..=w + 1 {
        let c = b.k(w, u64::from(k) & ((1u64 << w) - 1));
        if u64::from(k) >= 1u64 << w {
            continue;
        }
        v.push(b.n2(OpKind::ShrU, a, c));
        v.push(b.n2(OpKind::ShrS, a, c));
    }
    v
}

#[test]
fn a_shift_right_by_a_constant_is_a_bit_move() {
    let r = check(Rule::ShiftConst, true, all(), 2..=4, &[8], &const_shifts);
    for (w, _, after) in &r {
        assert_eq!(count(after, OpKind::ShrU), 0, "width {w}");
        assert_eq!(count(after, OpKind::ShrS), 0, "width {w}");
    }
}

#[test]
fn a_shift_left_or_a_variable_shift_stays() {
    // A shift left by a constant is an addend of a tree, and a variable shift has no bit move.
    let r = check(Rule::ShiftConst, false, all(), 2..=4, &[8], &|b, w| {
        let a = b.input("a", w);
        let s = b.input("s", w);
        let c = b.k(w, 1);
        vec![
            b.n2(OpKind::Shl, a, c),
            b.n2(OpKind::ShrU, a, s),
            b.n2(OpKind::ShrS, a, s),
        ]
    });
    for (_, _, after) in &r {
        assert_eq!(count(after, OpKind::Shl), 1);
    }
}

#[test]
fn shift_const_mutation_is_rejected() {
    rejected(
        Rule::ShiftConst,
        FoldMutation::ShiftOff,
        2..=4,
        &const_shifts,
    );
}

// ---- rule 11: minimum and maximum -------------------------------------------------------------

/// Every spelling of the minimum and the maximum of `a` and `b` for `lt` and `ge`.
fn min_max(b: &mut B, w: u32, signed: bool) -> Vec<ValueId> {
    let (a, c) = (b.input("a", w), b.input("b", w));
    let (lt, gt, ge) = if signed {
        (Pred::Slt, Pred::Sgt, Pred::Sge)
    } else {
        (Pred::Ult, Pred::Ugt, Pred::Uge)
    };
    let c1 = b.cmp(lt, a, c);
    let c2 = b.cmp(lt, c, a);
    let c3 = b.cmp(ge, a, c);
    let c4 = b.cmp(gt, c, a);
    vec![
        b.mux(c1, a, c),
        b.mux(c2, c, a),
        b.mux(c1, c, a),
        b.mux(c2, a, c),
        b.mux(c3, c, a),
        b.mux(c4, c, a),
    ]
}

#[test]
fn every_spelling_of_min_and_max_reads_one_compare() {
    for signed in [false, true] {
        let r = check(Rule::MinMaxOrder, true, all(), 1..=4, &[8], &|b, w| {
            min_max(b, w, signed)
        });
        for (w, _, after) in &r {
            assert_eq!(count(after, OpKind::Icmp), 1, "width {w}, signed {signed}");
            assert_eq!(count(after, OpKind::Mux), 2, "width {w}, signed {signed}");
        }
    }
}

#[test]
fn a_select_over_other_arms_is_not_a_minimum() {
    check(Rule::MinMaxOrder, false, all(), 1..=4, &[8], &|b, w| {
        let (a, c, d) = (b.input("a", w), b.input("b", w), b.input("c", w));
        let lt = b.cmp(Pred::Ult, c, a);
        let lt2 = b.cmp(Pred::Ult, a, c);
        vec![b.mux(lt, c, d), b.mux(lt2, a, d)]
    });
}

#[test]
fn min_max_mutation_is_rejected() {
    rejected(
        Rule::MinMaxOrder,
        FoldMutation::MinMaxArms,
        1..=4,
        &|b, w| min_max(b, w, false),
    );
}

// ---- rule 12a: a compare and a subtract of one pair ----------------------------------------------

fn sub_compare(b: &mut B, w: u32, signed: bool) -> Vec<ValueId> {
    let (a, c) = (b.input("a", w), b.input("b", w));
    let pred = if signed { Pred::Slt } else { Pred::Ult };
    vec![b.n2(OpKind::Sub, a, c), b.cmp(pred, a, c)]
}

#[test]
fn a_compare_and_a_subtract_read_one_subtract() {
    for signed in [false, true] {
        let r = check(Rule::SubCompare, true, all(), 1..=4, &[8], &|b, w| {
            sub_compare(b, w, signed)
        });
        for (w, _, after) in &r {
            assert_eq!(count(after, OpKind::Sub), 1, "width {w}, signed {signed}");
            assert_eq!(count(after, OpKind::Icmp), 0, "width {w}, signed {signed}");
        }
    }
}

#[test]
fn a_compare_of_the_swapped_pair_is_no_borrow_of_the_subtract() {
    // `ult(b, a)` is the borrow of `b - a`, not of `a - b`: both stay.
    let r = check(Rule::SubCompare, false, all(), 1..=4, &[8], &|b, w| {
        let (a, c) = (b.input("a", w), b.input("b", w));
        vec![b.n2(OpKind::Sub, a, c), b.cmp(Pred::Ult, c, a)]
    });
    for (_, _, after) in &r {
        assert_eq!(count(after, OpKind::Sub), 1);
        assert_eq!(count(after, OpKind::Icmp), 1);
    }
}

/// A subtract and a compare of one pair, where a select reads the complement of the compare:
/// its rule builds a new select (`mux_not_select`) before the compare is fused, so the new op
/// reads a value that is made after it and the plan must still put the reader last.
fn sub_compare_select(b: &mut B, w: u32, signed: bool) -> Vec<ValueId> {
    let (a, c, d) = (b.input("a", w), b.input("b", w), b.input("c", w));
    let pred = if signed { Pred::Slt } else { Pred::Ult };
    let diff = b.n2(OpKind::Sub, a, c);
    let lt = b.cmp(pred, a, c);
    let nlt = b.n1(OpKind::Not, lt);
    vec![diff, b.mux(nlt, d, a)]
}

#[test]
fn a_compare_that_selects_the_subtract_stays_a_one_bit_select() {
    for signed in [false, true] {
        check(Rule::SubCompare, true, all(), 1..=4, &[8], &|b, w| {
            sub_compare_select(b, w, signed)
        });
    }
}

#[test]
fn a_tagged_subtract_is_left_alone() {
    let mut b = B::new();
    let (a, c) = (b.input("a", 3), b.input("b", 3));
    let sub =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Sub,
                args: &[a, c],
            },
            Some(sc_core::id::DpRegionId::new(0)),
            None,
        )
        .unwrap();
    let d = ValueId::new(b.ir.op_results(sub).start);
    let lt = b.cmp(Pred::Ult, a, c);
    b.out("o0", d);
    b.out("o1", lt);
    let (after, counts) = run(&b, all());
    assert_eq!(counts.stats.count(Rule::SubCompare), 0);
    assert_eq!(count(&after, OpKind::Sub), 1);
    assert!(
        after
            .ops_of(after.modules()[0])
            .iter()
            .any(|o| after.op_dp_region(*o).is_some())
    );
}

#[test]
fn sub_compare_mutation_is_rejected() {
    rejected(Rule::SubCompare, FoldMutation::BorrowLow, 2..=4, &|b, w| {
        sub_compare(b, w, false)
    });
}

// ---- rule 12b: the equality of a sum ---------------------------------------------------------------

fn add_eq(b: &mut B, w: u32, konst: bool) -> Vec<ValueId> {
    let (a, c) = (b.input("a", w), b.input("b", w));
    let k = if konst {
        b.k(w, 5 & ((1u64 << w) - 1))
    } else {
        b.input("k", w)
    };
    let s = b.n2(OpKind::Add, a, c);
    vec![b.cmp(Pred::Eq, s, k)]
}

#[test]
fn the_equality_of_a_sum_needs_no_carry_chain() {
    for konst in [false, true] {
        let r = check(
            Rule::AddEqCarryFree,
            true,
            all(),
            1..=4,
            &[8, 16],
            &|b, w| add_eq(b, w, konst),
        );
        for (w, _, after) in &r {
            assert_eq!(count(after, OpKind::Add), 0, "width {w}, constant {konst}");
        }
    }
}

#[test]
fn a_sum_with_another_reader_keeps_its_adder_unless_the_timing_arm_is_on() {
    let shared = &|b: &mut B, w: u32| {
        let (a, c, k) = (b.input("a", w), b.input("b", w), b.input("k", w));
        let s = b.n2(OpKind::Add, a, c);
        vec![b.cmp(Pred::Eq, s, k), s]
    };
    let r = check(Rule::AddEqCarryFree, false, all(), 1..=4, &[8], shared);
    for (_, _, after) in &r {
        assert_eq!(count(after, OpKind::Add), 1);
    }
    let timing = all().with(FoldFlag::AddEqShared, true);
    check(Rule::AddEqCarryFree, true, timing, 1..=4, &[8], shared);
}

#[test]
fn add_eq_mutation_is_rejected() {
    rejected(
        Rule::AddEqCarryFree,
        FoldMutation::AddEqPlainK,
        2..=4,
        &|b, w| add_eq(b, w, false),
    );
}

// ---- rule 12c: the compare of a sum -------------------------------------------------------------------

/// `ult(zext(a) + zext(b), c)` on `w + 1` bits.
fn add_ult(b: &mut B, w: u32) -> Vec<ValueId> {
    let (a, c) = (b.input("a", w), b.input("b", w));
    let d = b.input("c", w + 1);
    let (ea, ec) = (b.ext(OpKind::Zext, a, w + 1), b.ext(OpKind::Zext, c, w + 1));
    let s = b.n2(OpKind::Add, ea, ec);
    vec![b.cmp(Pred::Ult, s, d)]
}

#[test]
fn the_compare_of_a_sum_is_a_borrow() {
    let r = check(Rule::AddUltBorrow, true, all(), 1..=4, &[8], &add_ult);
    for (w, _, after) in &r {
        assert_eq!(count(after, OpKind::Icmp), 0, "width {w}");
    }
}

#[test]
fn a_sum_that_may_wrap_or_has_another_reader_keeps_the_compare() {
    check(Rule::AddUltBorrow, false, all(), 1..=4, &[8], &|b, w| {
        let (a, c, d) = (b.input("a", w), b.input("b", w), b.input("c", w));
        let s = b.n2(OpKind::Add, a, c);
        vec![b.cmp(Pred::Ult, s, d)]
    });
    check(Rule::AddUltBorrow, false, all(), 1..=4, &[8], &|b, w| {
        let (a, c) = (b.input("a2", w), b.input("b2", w));
        let (ea, ec) = (b.ext(OpKind::Zext, a, w + 1), b.ext(OpKind::Zext, c, w + 1));
        let s = b.n2(OpKind::Add, ea, ec);
        let d = b.input("d2", w + 1);
        vec![s, b.cmp(Pred::Ult, s, d)]
    });
}

#[test]
fn add_ult_mutation_is_rejected() {
    rejected(
        Rule::AddUltBorrow,
        FoldMutation::AddUltNoOne,
        1..=4,
        &add_ult,
    );
}

// ---- rule 6: the arms of a select --------------------------------------------------------------------

/// `onehot_mux(concat(m == 1, m == 2), ult(a, mux(m == 1, x, y)), same)`, with `ult(a, x)` and
/// `ult(a, y)` in the module, which the arms join when `joined`.
fn arms(b: &mut B, joined: bool) -> Vec<ValueId> {
    let m = b.input("m", 2);
    let a = b.input("a", 3);
    let x = b.input("x", 3);
    let y = b.input("y", 3);
    let (k1, k2) = (b.k(2, 1), b.k(2, 2));
    let is1 = b.cmp(Pred::Eq, m, k1);
    let is2 = b.cmp(Pred::Eq, m, k2);
    let s = b.mux(is1, x, y);
    let lt = b.cmp(Pred::Ult, a, s);
    let sel = b.nary(OpKind::Concat, &[is1, is2]);
    let o = b.op(OpSpec::OnehotMux {
        sel,
        data: &[lt, lt],
    });
    let mut v = vec![o];
    if joined {
        v.push(b.cmp(Pred::Ult, a, x));
        v.push(b.cmp(Pred::Ult, a, y));
    }
    v
}

fn arms_case(joined: bool) -> (B, WordIr, CanonCounts) {
    let b = module(0, &|b, _| arms(b, joined));
    let (after, counts) = run(&b, all());
    (b, after, counts)
}

#[test]
fn the_arms_of_a_onehot_mux_take_the_value_their_condition_allows() {
    let (b, after, counts) = arms_case(true);
    // `m == 1` takes `x`, `m == 2` takes `y`: the select folds in both arms and goes.
    assert_eq!(counts.stats.count(Rule::ArmSpecialise), 2);
    assert_eq!(count(&after, OpKind::Mux), 0);
    assert_eq!(count(&after, OpKind::Icmp), count(&b.ir, OpKind::Icmp) - 1);
    exhaustive(&b.ir, &after);
}

#[test]
fn an_arm_whose_clone_joins_no_compare_stays() {
    let (b, after, counts) = arms_case(false);
    assert_eq!(counts.stats.count(Rule::ArmSpecialise), 0);
    assert_eq!(count(&after, OpKind::Mux), count(&b.ir, OpKind::Mux));
    exhaustive(&b.ir, &after);
}

#[test]
fn a_mux_arm_takes_the_value_its_select_allows() {
    let b = module(0, &|b, _| {
        let m = b.input("m", 2);
        let a = b.input("a", 3);
        let x = b.input("x", 3);
        let y = b.input("y", 3);
        let z = b.input("z", 3);
        let k2 = b.k(2, 2);
        let is2 = b.cmp(Pred::Eq, m, k2);
        let inner = b.mux(is2, x, y);
        let lt = b.cmp(Pred::Ult, a, inner);
        let ltz = b.cmp(Pred::Ult, a, z);
        let o = b.mux(is2, lt, ltz);
        let lx = b.cmp(Pred::Ult, a, x);
        vec![o, lx]
    });
    let (after, counts) = run(&b, all());
    assert_eq!(counts.stats.count(Rule::ArmSpecialise), 1);
    assert_eq!(count(&after, OpKind::Mux), 1, "only the outer select stays");
    exhaustive(&b.ir, &after);
}

#[test]
fn a_set_of_values_decides_a_compare_that_one_value_would_not() {
    // Under `m != 0` the field is in {1, 2, 3}: `m == 0` is false there, so `t` is `m`, and
    // `ult(a, t)` is the `ult(a, m)` that the module has.
    let b = module(0, &|b, _| {
        let m = b.input("m", 2);
        let a = b.input("a", 2);
        let c = b.input("c", 1);
        let k0 = b.k(2, 0);
        let m0 = b.cmp(Pred::Eq, m, k0);
        let nz = b.n1(OpKind::Not, m0);
        let t = b.mux(m0, a, m);
        let lt = b.cmp(Pred::Ult, a, t);
        let o = b.mux(nz, lt, c);
        let lm = b.cmp(Pred::Ult, a, m);
        vec![o, lm]
    });
    let (after, counts) = run(&b, all());
    assert_eq!(counts.stats.count(Rule::ArmSpecialise), 1, "{counts:?}");
    assert_eq!(
        count(&after, OpKind::Mux),
        1,
        "the select of `t` is decided"
    );
    exhaustive(&b.ir, &after);
}

#[test]
fn an_arm_that_nothing_decides_is_left_as_it_is() {
    let b = module(0, &|b, _| {
        let m = b.input("m", 2);
        let a = b.input("a", 3);
        let x = b.input("x", 3);
        let y = b.input("y", 3);
        let k1 = b.k(2, 1);
        let is1 = b.cmp(Pred::Eq, m, k1);
        let lt = b.cmp(Pred::Ult, a, x);
        let ly = b.cmp(Pred::Ult, a, y);
        vec![b.mux(is1, lt, ly)]
    });
    let (after, counts) = run(&b, all());
    assert_eq!(counts.stats.count(Rule::ArmSpecialise), 0);
    assert_eq!(count(&after, OpKind::Icmp), count(&b.ir, OpKind::Icmp));
}

#[test]
fn arms_at_a_wide_width_are_proved() {
    let b = module(0, &|b, _| {
        let m = b.input("m", 2);
        let a = b.input("a", 8);
        let x = b.input("x", 8);
        let y = b.input("y", 8);
        let (k1, k2) = (b.k(2, 1), b.k(2, 2));
        let is1 = b.cmp(Pred::Eq, m, k1);
        let is2 = b.cmp(Pred::Eq, m, k2);
        let s = b.mux(is1, x, y);
        let lt = b.cmp(Pred::Ult, a, s);
        let sel = b.nary(OpKind::Concat, &[is1, is2]);
        let o = b.op(OpSpec::OnehotMux {
            sel,
            data: &[lt, lt],
        });
        vec![o, b.cmp(Pred::Ult, a, x), b.cmp(Pred::Ult, a, y)]
    });
    let (after, counts) = run(&b, all());
    assert_eq!(counts.stats.count(Rule::ArmSpecialise), 2);
    proved_equal(&b.ir, &after);
}

#[test]
fn arm_mutation_is_rejected() {
    let opts = all().mutated(FoldMutation::ArmComplement);
    let b = module(0, &|b, _| arms(b, true));
    let (after, counts) = run(&b, opts);
    assert!(
        counts.stats.count(Rule::ArmSpecialise) == 0
            || try_exhaustive(&b.ir, &after).is_err()
            || try_proved_equal(&b.ir, &after).is_err()
    );
}

// ---- the decoder groups and their lowering ------------------------------------------------------

fn eqs(b: &mut B, w: u32, ks: &[u64]) -> Vec<ValueId> {
    let x = b.input("x", w);
    ks.iter()
        .map(|k| {
            let c = b.k(w, *k);
            b.cmp(Pred::Eq, x, c)
        })
        .collect()
}

fn groups(ir: &WordIr) -> Vec<sc_word::DecoderGroup> {
    decoder_groups(ir, &ir.ops_of(ir.modules()[0]))
}

#[test]
fn a_full_decoder_and_a_sparse_group_share_their_predecoders() {
    let full = module(4, &|b, w| eqs(b, w, &(0..16).collect::<Vec<_>>()));
    let g = groups(&full.ir);
    assert_eq!(g.len(), 1);
    assert!(g[0].shared(), "{:?}", g[0].split);
    let sparse = module(8, &|b, w| eqs(b, w, &[0x12, 0x13, 0x22]));
    let g = groups(&sparse.ir);
    assert_eq!(g.len(), 1);
    assert!(g[0].shared(), "{:?}", g[0].split);
}

#[test]
fn a_single_eq_values_apart_and_a_cheaper_plain_form_are_left_plain() {
    let one = module(4, &|b, w| eqs(b, w, &[3]));
    assert_eq!(groups(&one.ir).len(), 0);
    let apart = module(4, &|b, _| {
        let (x, y) = (b.input("x", 4), b.input("y", 4));
        let (c1, c2) = (b.k(4, 1), b.k(4, 2));
        vec![b.cmp(Pred::Eq, x, c1), b.cmp(Pred::Eq, y, c2)]
    });
    assert_eq!(groups(&apart.ir).len(), 0);
    // Two constants of two bits: the plain form has 2 gates, any split has as many.
    let small = module(2, &|b, w| eqs(b, w, &[1, 2]));
    let g = groups(&small.ir);
    assert_eq!(g.len(), 1);
    assert!(!g[0].shared());
}

fn lowered_nodes(ir: &WordIr, sharing: bool, fault: Option<DecoderFault>) -> (u32, bool) {
    let mut opts = LowerOpts::default();
    opts.datapath.decoder_sharing = sharing;
    opts.decoder_fault = fault;
    let l = lower(ir, libs(), match_lib(), &opts).unwrap();
    let found = self_check(ir, &l, 8, 7).unwrap();
    (l.bit.node_count(), found.is_empty())
}

#[test]
fn the_shared_predecoders_make_fewer_gates_and_the_same_function() {
    for (w, ks) in [
        (4u32, (0..16).collect::<Vec<u64>>()),
        (8, vec![0x12, 0x13, 0x22]),
    ] {
        let b = module(w, &|b, w| eqs(b, w, &ks));
        let (plain, ok_plain) = lowered_nodes(&b.ir, false, None);
        let (shared, ok_shared) = lowered_nodes(&b.ir, true, None);
        assert!(ok_plain && ok_shared);
        // The hash of the lowering already shares the balanced trees of a full decoder, so the
        // gain is where the plain trees pair other bits (the sparse group).
        assert!(shared <= plain, "width {w}: {shared} against {plain}");
        if w == 8 {
            assert!(shared < plain, "width {w}: {shared} against {plain}");
        }
    }
}

#[test]
fn a_fault_in_a_field_term_is_found_by_the_self_check() {
    let b = module(4, &|b, w| eqs(b, w, &(0..16).collect::<Vec<_>>()));
    for f in [DecoderFault::Polarity, DecoderFault::SharedTerm] {
        let (_, ok) = lowered_nodes(&b.ir, true, Some(f));
        assert!(!ok, "{f:?} was not found");
    }
}
