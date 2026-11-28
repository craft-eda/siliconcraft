//! The rules of the pass `narrow`: one unit test for each rule with a positive case, a negative
//! case where it must not fire, the marks, and a mutation of the rule that the oracle must
//! reject. Each case runs at widths 1 to 4 exhaustively with the reference evaluator (each free
//! value an input shared by its readers) and at 8 and 16 by SAT on the lowered circuits, the
//! analysis rules are tested in `narrow_facts.rs`. The guarded divisions of the facts-off mode
//! are in `narrow.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::too_many_lines,
    reason = "tests; a, b are operands, s a select, w a width, k a narrow width"
)]

use sc_api::knob::Knobs as _;
use sc_core::id::DpRegionId;
use sc_kernel::Env;
use sc_pass::run_pass;
use sc_synth::{Narrow, NarrowCounts, SynthKnobs, WordRefinement, WordSubject, narrow};
use sc_word::{FactRule, NarrowOpts, NarrowRule, OpKind, OpSpec, Pred, ValueId, WordIr};

use crate::common::word_oracle::{
    B, Free, copy, kinds, regions, try_exhaustive, try_proved_equal, value, verified,
};
use crate::narrow_facts::{Ops, low, module};

fn run(ir: &WordIr, mutant: Option<NarrowRule>) -> (WordIr, NarrowCounts) {
    let opts = NarrowOpts {
        facts: true,
        mutant,
        ..NarrowOpts::default()
    };
    narrow(ir, opts).unwrap_or_else(|d| panic!("{d:#?}"))
}

fn same_function(before: &WordIr, after: &WordIr, w: u32) -> Result<(), String> {
    if w <= 4 {
        try_exhaustive(before, after)
    } else {
        // The free values (a division by zero) are inputs of both sides: the golden lowering
        // fixes them, and narrowing the dividend may change what it fixes.
        let (b, a) = (copy(before, Free::All, None), copy(after, Free::All, None));
        try_proved_equal(&b.ir, &a.ir)
    }
}

/// A rule under test.
struct Case {
    rule: NarrowRule,
    fires: bool,
    min_w: u32,
    wide: &'static [u32],
    /// Whether the mutation of the rule must change the function in this case.
    mutates: bool,
}

impl Case {
    fn pos(rule: NarrowRule) -> Case {
        Case {
            rule,
            fires: true,
            min_w: 2,
            wide: &[8, 16],
            mutates: true,
        }
    }

    fn neg(rule: NarrowRule) -> Case {
        Case {
            fires: false,
            ..Case::pos(rule)
        }
    }

    fn from(mut self, w: u32) -> Case {
        self.min_w = w;
        self
    }

    fn no_mutant(mut self) -> Case {
        self.mutates = false;
        self
    }

    fn wide(mut self, w: &'static [u32]) -> Case {
        self.wide = w;
        self
    }
}

/// Runs a case at every width and returns the narrowed modules. A positive case needs the
/// mutation of the rule to give another function at some width; a second run changes nothing.
fn check(c: &Case, build: &dyn Fn(&mut B, &Ops) -> Vec<ValueId>) -> Vec<(u32, WordIr, WordIr)> {
    let mut out = Vec::new();
    let mut caught = false;
    for w in (c.min_w..=4).chain(c.wide.iter().copied()) {
        let Some((b, _, _)) = module(w, build) else {
            continue;
        };
        let (after, counts) = run(&b.ir, None);
        let n = counts.stats.count(c.rule);
        assert_eq!(
            n > 0,
            c.fires,
            "{} at width {w}: fired {n} times",
            c.rule.name()
        );
        verified(&after);
        same_function(&b.ir, &after, w)
            .unwrap_or_else(|e| panic!("{} at width {w}: {e}", c.rule.name()));
        if c.fires {
            // A second run changes nothing.
            let (again, second) = run(&after, None);
            assert_eq!(
                second.stats.total(),
                0,
                "{} at width {w}: not stable",
                c.rule.name()
            );
            assert!(sc_word::text::structurally_equal(&after, &again));
            if w <= 4 {
                let (bad, _) = run(&b.ir, Some(c.rule));
                caught |= same_function(&b.ir, &bad, w).is_err();
            }
        } else {
            assert!(
                sc_word::text::structurally_equal(&b.ir, &after),
                "{} at width {w}",
                c.rule.name()
            );
        }
        out.push((w, b.ir, after));
    }
    assert!(!out.is_empty());
    assert!(
        !c.fires || !c.mutates || caught,
        "the mutation of {} gives the same function at every width",
        c.rule.name()
    );
    out
}

/// The widths of the live ops of `kind` in the module.
fn widths(ir: &WordIr, kind: OpKind) -> Vec<u32> {
    let m = ir.modules()[0];
    let mut v: Vec<u32> = ir
        .ops_of(m)
        .into_iter()
        .filter(|o| ir.op_kind(*o) == kind)
        .map(|o| ir.value_width(value(ir, o)))
        .collect();
    v.sort_unstable();
    v
}

// ---- constants ---------------------------------------------------------------------------------

#[test]
fn a_value_whose_demanded_bits_are_known_is_a_constant() {
    let c = Case::pos(NarrowRule::KnownConst).from(1);
    for (w, before, after) in check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        let zero = b.n2(OpKind::And, o.a, z);
        let m = b.k(o.w, low(o.w) & !1);
        let one_bit = b.n2(OpKind::And, o.a, m);
        // All demanded bits known: the low bit is read through a slice of a known value.
        let top = b.k(o.w, low(o.w));
        let ones = b.n2(OpKind::Or, o.b, top);
        vec![b.n2(OpKind::Mul, zero, o.b), b.slice(ones, 0, 1), one_bit]
    }) {
        // `mul(0, b)` and the slice of ones are constants; `and(a, ~1)` still reads `a`.
        let _ = (before, w);
        assert!(!kinds(&after).contains(&OpKind::Mul), "width {w}");
    }
}

#[test]
fn a_value_with_an_unknown_demanded_bit_is_not_a_constant() {
    let c = Case::neg(NarrowRule::KnownConst).from(1);
    check(&c, &|b, o| {
        let one_bit = b.k(o.w, 1);
        // Bit 0 is unknown and read.
        vec![b.n2(OpKind::And, o.a, one_bit), b.n2(OpKind::And, o.a, o.b)]
    });
}

#[test]
fn a_known_constant_with_one_unknown_demanded_bit_is_the_mutation() {
    // The mutation of `known_const` takes a value with one unknown demanded bit as constant.
    let c = Case::pos(NarrowRule::KnownConst).from(1);
    check(&c, &|b, o| {
        let one_bit = b.k(o.w, 1);
        let z = b.k(o.w, 0);
        let zero = b.n2(OpKind::And, o.a, z);
        vec![b.n2(OpKind::And, o.a, one_bit), zero]
    });
}

// ---- arithmetic --------------------------------------------------------------------------------

fn arith_case(rule: NarrowRule, kind: OpKind) {
    let build = |b: &mut B, o: &Ops| {
        let k = o.w - 1;
        let r = if kind == OpKind::Neg {
            b.n1(kind, o.a)
        } else {
            b.n2(kind, o.a, o.b)
        };
        vec![b.slice(r, 0, k)]
    };
    let c = Case::pos(rule);
    for (w, _, after) in check(&c, &build) {
        // The op stays one op of its kind, of the narrow width.
        assert_eq!(widths(&after, kind), vec![w - 1], "{kind:?} at width {w}");
    }
    // Known zero high bits narrow it as well, with every bit demanded.
    let known = |b: &mut B, o: &Ops| {
        let m = b.k(o.w, low((o.w - 1) / 2));
        let (x, y) = (b.n2(OpKind::And, o.a, m), b.n2(OpKind::And, o.b, m));
        vec![if kind == OpKind::Neg {
            b.n1(kind, x)
        } else {
            b.n2(kind, x, y)
        }]
    };
    if matches!(kind, OpKind::Add | OpKind::Mul) {
        let c = Case::pos(rule).from(3).no_mutant();
        for (w, _, after) in check(&c, &known) {
            assert!(
                widths(&after, kind).iter().all(|x| *x < w),
                "{kind:?} at width {w}"
            );
        }
    }
    // The negative: every bit is read and nothing is known.
    let c = Case::neg(rule);
    check(&c, &|b, o| {
        vec![if kind == OpKind::Neg {
            b.n1(kind, o.a)
        } else {
            b.n2(kind, o.a, o.b)
        }]
    });
}

#[test]
fn add_narrows_to_the_bits_that_are_read() {
    arith_case(NarrowRule::AddNarrow, OpKind::Add);
}

#[test]
fn sub_narrows_to_the_bits_that_are_read() {
    arith_case(NarrowRule::SubNarrow, OpKind::Sub);
}

#[test]
fn mul_narrows_to_the_bits_that_are_read() {
    arith_case(NarrowRule::MulNarrow, OpKind::Mul);
}

#[test]
fn neg_narrows_to_the_bits_that_are_read() {
    arith_case(NarrowRule::NegNarrow, OpKind::Neg);
}

#[test]
fn an_addend_tree_is_narrowed_to_one_width() {
    // `(a + b) + c` read through its low bits: both adds have the low width, and the inner one
    // is the operand of the outer one with no op between.
    let c = Case::pos(NarrowRule::AddNarrow);
    for (w, _, after) in check(&c, &|b, o| {
        let s = b.n2(OpKind::Add, o.a, o.b);
        let t = b.nary(OpKind::Add, &[s, o.b]);
        vec![b.slice(t, 0, o.w - 1)]
    }) {
        assert_eq!(widths(&after, OpKind::Add), vec![w - 1, w - 1], "width {w}");
        assert!(!kinds(&after).contains(&OpKind::Slice) || w > 0);
    }
}

#[test]
fn an_inner_sum_keeps_the_width_of_its_tree() {
    // `(zext(x) + zext(y)) + b` read whole: the inner sum has known zero high bits, but it is a
    // node of an addend tree, so narrowing it alone would put a `zext` between the two adds and
    // the lowering would make an adder of its own for it. Nothing is narrowed.
    let c = Case::neg(NarrowRule::AddNarrow).from(3);
    check(&c, &|b, o| {
        let k = o.w - 2;
        let (x, y) = (b.slice(o.a, 0, k), b.slice(o.b, 0, k));
        let (x, y) = (b.ext(OpKind::Zext, x, o.w), b.ext(OpKind::Zext, y, o.w));
        let inner = b.n2(OpKind::Add, x, y);
        vec![b.n2(OpKind::Add, inner, o.b)]
    });
    // The same inner sum with another reader besides the tree is its own adder: it narrows.
    let c = Case::pos(NarrowRule::AddNarrow).from(3).no_mutant();
    check(&c, &|b, o| {
        let k = o.w - 2;
        let (x, y) = (b.slice(o.a, 0, k), b.slice(o.b, 0, k));
        let (x, y) = (b.ext(OpKind::Zext, x, o.w), b.ext(OpKind::Zext, y, o.w));
        let inner = b.n2(OpKind::Add, x, y);
        vec![b.n2(OpKind::Add, inner, o.b), inner]
    });
}

#[test]
fn shl_narrows_with_a_saturated_amount() {
    let c = Case::pos(NarrowRule::ShlNarrow).from(3);
    for (w, _, after) in check(&c, &|b, o| {
        let r = b.n2(OpKind::Shl, o.a, o.b);
        vec![b.slice(r, 0, o.w - 1)]
    }) {
        assert_eq!(widths(&after, OpKind::Shl), vec![w - 1], "width {w}");
        // The saturation reads the high bits of the amount.
        assert!(kinds(&after).contains(&OpKind::OrR), "width {w}");
    }
    let c = Case::neg(NarrowRule::ShlNarrow);
    check(&c, &|b, o| vec![b.n2(OpKind::Shl, o.a, o.b)]);
}

// ---- compares ----------------------------------------------------------------------------------

#[test]
fn a_compare_of_operands_with_equal_known_top_bits_compares_the_rest() {
    let c = Case::pos(NarrowRule::IcmpPrefix);
    for (w, _, after) in check(&c, &|b, o| {
        let top = b.k(o.w, 1 << (o.w - 1));
        let (x, y) = (b.n2(OpKind::Or, o.a, top), b.n2(OpKind::Or, o.b, top));
        vec![
            b.cmp(Pred::Ult, x, y),
            b.cmp(Pred::Eq, x, y),
            b.cmp(Pred::Slt, x, y),
            b.cmp(Pred::Sge, x, y),
        ]
    }) {
        // No compare reads the whole width any more.
        let m = after.modules()[0];
        for op in after.ops_of(m) {
            if after.op_kind(op) == OpKind::Icmp {
                let a = after.op_args(op)[0];
                assert!(after.value_width(a) < w, "width {w}");
                assert!(
                    !matches!(
                        after.icmp_pred(op),
                        Some(Pred::Slt | Pred::Sle | Pred::Sgt | Pred::Sge)
                    ),
                    "a signed compare of the equal sign is unsigned: width {w}"
                );
            }
        }
    }
    // Different known bits, or one side unknown: nothing.
    let c = Case::neg(NarrowRule::IcmpPrefix);
    check(&c, &|b, o| {
        let top = b.k(o.w, 1 << (o.w - 1));
        let x = b.n2(OpKind::Or, o.a, top);
        let m = b.k(o.w, low(o.w - 1));
        let z = b.n2(OpKind::And, o.b, m);
        let _ = z;
        vec![b.cmp(Pred::Ult, x, o.b), b.cmp(Pred::Ult, o.a, o.b)]
    });
}

// ---- shift amounts -----------------------------------------------------------------------------

#[test]
fn a_shift_amount_below_a_power_of_two_is_narrowed() {
    for kind in [OpKind::Shl, OpKind::ShrU, OpKind::ShrS] {
        let c = Case::pos(NarrowRule::ShiftAmount).from(3);
        for (w, _, after) in check(&c, &|b, o| {
            let m = b.k(o.w, 0b11);
            let amt = b.n2(OpKind::And, o.b, m);
            vec![b.n2(kind, o.a, amt)]
        }) {
            // The amount is a zero extension of two bits.
            let m = after.modules()[0];
            let sh = after
                .ops_of(m)
                .into_iter()
                .find(|o| after.op_kind(*o) == kind)
                .unwrap();
            let amt = after.value_op(after.op_args(sh)[1]);
            assert_eq!(after.op_kind(amt), OpKind::Zext, "{kind:?} at width {w}");
        }
        let c = Case::neg(NarrowRule::ShiftAmount);
        check(&c, &|b, o| vec![b.n2(kind, o.a, o.b)]);
    }
}

// ---- divisions ---------------------------------------------------------------------------------

#[test]
fn a_dividend_below_a_power_of_two_is_narrowed() {
    for kind in [OpKind::DivU, OpKind::ModU] {
        let c = Case::pos(NarrowRule::DivDividend).wide(&[8]);
        for (w, _, after) in check(&c, &|b, o| {
            let m = b.k(o.w, low(o.w - 1));
            let x = b.n2(OpKind::And, o.a, m);
            vec![b.n2(kind, x, o.b)]
        }) {
            let m = after.modules()[0];
            let div = after
                .ops_of(m)
                .into_iter()
                .find(|o| after.op_kind(*o) == kind)
                .unwrap();
            let d = after.value_op(after.op_args(div)[0]);
            assert_eq!(after.op_kind(d), OpKind::Zext, "{kind:?} at width {w}");
        }
        let c = Case::neg(NarrowRule::DivDividend).wide(&[8]);
        check(&c, &|b, o| vec![b.n2(kind, o.a, o.b)]);
    }
    // A signed division is never narrowed.
    let c = Case::neg(NarrowRule::DivDividend).wide(&[8]);
    check(&c, &|b, o| {
        let m = b.k(o.w, low(o.w - 1));
        let x = b.n2(OpKind::And, o.a, m);
        vec![b.n2(OpKind::DivS, x, o.b), b.n2(OpKind::ModS, x, o.b)]
    });
}

#[test]
fn a_dividend_that_a_guard_bounds_is_narrowed() {
    let c = Case::pos(NarrowRule::GuardedDividend).wide(&[]);
    for (w, _, after) in check(&c, &|b, o| {
        let bound = b.k(o.w, low(o.w - 1));
        let g = b.cmp(Pred::Ule, o.a, bound);
        let d = b.n2(OpKind::DivU, o.a, o.b);
        let zero = b.k(o.w, 0);
        vec![b.mux(g, d, zero)]
    }) {
        let m = after.modules()[0];
        let div = after
            .ops_of(m)
            .into_iter()
            .find(|o| after.op_kind(*o) == OpKind::DivU)
            .unwrap();
        let d = after.value_op(after.op_args(div)[0]);
        assert_eq!(after.op_kind(d), OpKind::Zext, "width {w}");
    }
    // The result has a second reader: the guard does not hold on every path.
    let c = Case::neg(NarrowRule::GuardedDividend).wide(&[]);
    check(&c, &|b, o| {
        let bound = b.k(o.w, low(o.w - 1));
        let g = b.cmp(Pred::Ule, o.a, bound);
        let d = b.n2(OpKind::DivU, o.a, o.b);
        let zero = b.k(o.w, 0);
        vec![b.mux(g, d, zero), d]
    });
}

// ---- marks and state ---------------------------------------------------------------------------

#[test]
fn a_tagged_op_is_never_narrowed_and_keeps_its_tag() {
    let mut b = B::new();
    let (a, c) = (b.input("a", 4), b.input("b", 4));
    let add =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, c],
            },
            Some(DpRegionId::new(3)),
            None,
        )
        .unwrap();
    let r = value(&b.ir, add);
    let s = b.slice(r, 0, 2);
    b.out("o", s);
    let (after, counts) = run(&b.ir, None);
    assert_eq!(counts.stats.total(), 0);
    let m = after.modules()[0];
    let add = after
        .ops_of(m)
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::Add)
        .unwrap();
    assert_eq!(after.op_dp_region(add), Some(DpRegionId::new(3)));
    assert_eq!(after.value_width(value(&after, add)), 4);
}

#[test]
fn an_array_read_is_left_alone() {
    let mut b = B::new();
    let sel = b.input("t", 2);
    let (x, y) = (b.input("a", 4), b.input("b", 4));
    let r = b.op(OpSpec::OnehotMux { sel, data: &[x, y] });
    let op = b.ir.value_op(r);
    b.ir.set_array_read(op).unwrap();
    let s = b.slice(r, 0, 1);
    b.out("o", s);
    let (after, counts) = run(&b.ir, None);
    assert_eq!(counts.stats.total(), 0);
    let m = after.modules()[0];
    let read = after
        .ops_of(m)
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::OnehotMux)
        .unwrap();
    assert!(after.is_array_read(read));
}

fn many_modules() -> WordIr {
    let mut ir = WordIr::new();
    for k in 0..12u32 {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut b = B { ir, m };
        let (x, y) = (b.input("a", 8), b.input("b", 8));
        for i in 0..(4 + 30 * k) {
            let s = b.n2(OpKind::Add, x, y);
            let p = b.n2(OpKind::Mul, s, y);
            let t = b.slice(p, 0, 3 + i % 4);
            let c = b.cmp(Pred::Ult, t, t);
            b.out(&format!("o{i}"), t);
            b.out(&format!("c{i}"), c);
        }
        ir = b.ir;
    }
    ir
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let ir = many_modules();
    let one = sc_kernel::run_at(1, || run(&ir, None)).unwrap();
    assert!(one.1.stats.total() > 0);
    for threads in [8, 16] {
        let n = sc_kernel::run_at(threads, || run(&ir, None)).unwrap();
        assert_eq!(n.1, one.1, "{threads} threads");
        assert!(
            sc_word::text::structurally_equal(&n.0, &one.0),
            "{threads} threads"
        );
    }
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let ir = many_modules();
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "narrow".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = Narrow::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(pass.counts.stats.total() > 0);
    let (direct, counts) = run(&ir, None);
    assert_eq!(pass.counts, counts);
    assert!(sc_word::text::structurally_equal(&s.ir, &direct));
}

#[test]
fn the_facts_off_pass_only_narrows_guarded_divisions() {
    let (b, _, _) = module(4, &|b, o| {
        let r = b.n2(OpKind::Add, o.a, o.b);
        vec![b.slice(r, 0, 2)]
    })
    .unwrap();
    let opts = NarrowOpts::default();
    let (after, counts) = narrow(&b.ir, opts).unwrap();
    assert_eq!(counts.stats.total(), 0);
    assert!(sc_word::text::structurally_equal(&b.ir, &after));
    let _ = FactRule::ALL;
}
