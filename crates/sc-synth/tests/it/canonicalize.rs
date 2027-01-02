//! Canonicalization and folding of the Word IR (`canonicalize`): one unit test for each rule
//! of `craft_word::fold` (a positive case, a negative case where it must not fire) and for the
//! marks. Each case runs at widths 1 to 4 and at wider widths. At widths 1 to 4 it is exhaustive
//! with the reference evaluator: each free value (an `undef`) is an input shared by its
//! readers, and for every input and every choice on the rewritten side some choice on the
//! original side gives the same outputs. At wider widths it is proved by SAT on the lowered
//! circuits of the two sides with the free values as inputs, the original side with the choice
//! that matches. The golden lowering is never the oracle: it fixes every free value.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are operands, s a select, t a one-hot select, w a width"
)]

use craft_core::id::DpRegionId;
use craft_kernel::Env;
use craft_pass::run_pass;
use craft_word::{OpKind, OpSpec, Pred, Rule, ValueId, WordIr};
use sc_synth::{CanonCounts, Canonicalize, WordRefinement, WordSubject, canonicalize};

use crate::common::word_oracle::{
    B, exhaustive, kinds, proved_equal, regions, sorted, value, verified,
};

struct Ops {
    w: u32,
    a: ValueId,
    b: ValueId,
    s: ValueId,
    t: ValueId,
}

fn run(ir: &WordIr) -> (WordIr, CanonCounts) {
    canonicalize(ir).unwrap_or_else(|d| panic!("{d:#?}"))
}

// ---- the cases --------------------------------------------------------------------------------

type Build<'a> = &'a dyn Fn(&mut B, &Ops) -> Vec<ValueId>;

/// A rule under test: whether it fires, from which width, the kinds that are left, and the
/// wider widths for the SAT proof.
struct Case {
    rule: Rule,
    fires: bool,
    min_w: u32,
    kinds: Option<Vec<OpKind>>,
    wide: &'static [u32],
}

impl Case {
    fn pos(rule: Rule) -> Case {
        Case {
            rule,
            fires: true,
            min_w: 1,
            kinds: None,
            wide: &[8, 16],
        }
    }

    fn neg(rule: Rule) -> Case {
        Case {
            fires: false,
            ..Case::pos(rule)
        }
    }

    fn from(mut self, w: u32) -> Case {
        self.min_w = w;
        self
    }

    fn left(mut self, k: &[OpKind]) -> Case {
        self.kinds = Some(sorted(k));
        self
    }

    fn wide(mut self, w: &'static [u32]) -> Case {
        self.wide = w;
        self
    }
}

fn module(w: u32, build: Build<'_>) -> Option<B> {
    let mut b = B::new();
    let o = Ops {
        w,
        a: b.input("a", w),
        b: b.input("b", w),
        s: b.input("s", 1),
        t: b.input("t", 2),
    };
    let outs = build(&mut b, &o);
    if outs.is_empty() {
        return None;
    }
    for (i, v) in outs.iter().enumerate() {
        b.out(&format!("o{i}"), *v);
    }
    Some(b)
}

/// Runs the case at every width; `matched` builds the original side with the choice of the
/// free values that the rewritten side matches, for the SAT proof.
fn check_matched(c: &Case, build: Build<'_>, matched: Option<Build<'_>>) -> Vec<WordIr> {
    let mut afters = Vec::new();
    for w in (c.min_w..=4).chain(c.wide.iter().copied()) {
        let Some(b) = module(w, build) else { continue };
        let (after, counts) = run(&b.ir);
        let n = counts.stats.count(c.rule);
        assert_eq!(
            n > 0,
            c.fires,
            "{} at width {w}: fired {n} times",
            c.rule.name()
        );
        if let Some(k) = &c.kinds {
            assert_eq!(&kinds(&after), k, "{} at width {w}", c.rule.name());
        }
        verified(&after);
        if w <= 4 {
            exhaustive(&b.ir, &after);
        } else {
            match matched {
                Some(m) => proved_equal(&module(w, m).unwrap().ir, &after),
                None => proved_equal(&b.ir, &after),
            }
        }
        afters.push(after);
    }
    assert!(!afters.is_empty());
    afters
}

fn check(c: &Case, build: Build<'_>) -> Vec<WordIr> {
    check_matched(c, build, None)
}

// ---- constant folding --------------------------------------------------------------------------

#[test]
fn const_fold_folds_an_op_of_constants() {
    let c = Case::pos(Rule::ConstFold).left(&[OpKind::Const]);
    check(&c, &|b, o| {
        let (x, y) = (b.k(o.w, 1), b.k(o.w, 1));
        vec![b.n2(OpKind::Add, x, y)]
    });
}

#[test]
fn const_fold_folds_every_kind_of_op() {
    let c = Case::pos(Rule::ConstFold).from(2);
    let afters = check(&c, &|b, o| {
        let w = o.w;
        let (x, y) = (b.k(w, 2), b.k(w, 1));
        let one = b.k(1, 1);
        let sel = b.k(2, 2);
        let mut v = Vec::new();
        for k in [
            OpKind::Add,
            OpKind::Sub,
            OpKind::Mul,
            OpKind::DivU,
            OpKind::DivS,
            OpKind::ModU,
            OpKind::ModS,
            OpKind::And,
            OpKind::Or,
            OpKind::Xor,
            OpKind::Shl,
            OpKind::ShrU,
            OpKind::ShrS,
        ] {
            v.push(b.n2(k, x, y));
        }
        for k in [
            OpKind::Neg,
            OpKind::Not,
            OpKind::AndR,
            OpKind::OrR,
            OpKind::XorR,
        ] {
            v.push(b.n1(k, x));
        }
        v.push(b.cmp(Pred::Ult, x, y));
        v.push(b.cmp(Pred::Sge, x, y));
        v.push(b.extract(x, 1, 1));
        v.push(b.n2(OpKind::Concat, x, y));
        v.push(b.op(OpSpec::Replicate { a: x, count: 2 }));
        v.push(b.ext(OpKind::Zext, x, w + 1));
        v.push(b.ext(OpKind::Sext, x, w + 1));
        v.push(b.mux(one, x, y));
        v.push(b.op(OpSpec::OnehotMux { sel, data: &[x, y] }));
        v
    });
    for a in afters {
        assert!(
            kinds(&a).iter().all(|k| *k == OpKind::Const),
            "{:?}",
            kinds(&a)
        );
    }
}

#[test]
fn const_fold_leaves_a_division_by_zero() {
    // The result has don't-care bits, so no constant stands for it.
    let c = Case::neg(Rule::ConstFold).left(&[OpKind::Const, OpKind::Const, OpKind::DivU]);
    check(&c, &|b, o| {
        let (x, z) = (b.k(o.w, 1), b.k(o.w, 0));
        vec![b.n2(OpKind::DivU, x, z)]
    });
}

#[test]
fn const_fold_leaves_a_select_that_is_not_one_hot() {
    let c = Case::neg(Rule::ConstFold).wide(&[]);
    check(&c, &|b, o| {
        let sel = b.k(2, 3);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
}

// ---- identities --------------------------------------------------------------------------------

macro_rules! unit_case {
    ($pos:ident, $neg:ident, $rule:expr, $pos_kinds:expr,
     |$b:ident, $o:ident| $pos_build:expr, |$nb:ident, $no:ident| $neg_build:expr) => {
        #[test]
        fn $pos() {
            let c = Case::pos($rule).left($pos_kinds);
            check(&c, &|$b, $o| $pos_build);
        }

        #[test]
        fn $neg() {
            let c = Case::neg($rule);
            check(&c, &|$nb, $no| $neg_build);
        }
    };
}

unit_case!(
    and_zero_is_zero,
    and_zero_needs_a_zero,
    Rule::AndZero,
    &[OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::And, o.a, z)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::And, o.a, x)]
    }
);
unit_case!(
    and_ones_drops_the_ones,
    and_ones_needs_all_ones,
    Rule::AndOnes,
    &[],
    |b, o| {
        let x = b.ones(o.w);
        vec![b.n2(OpKind::And, o.a, x)]
    },
    |b, o| {
        if o.w < 2 {
            return vec![];
        }
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::And, o.a, x)]
    }
);
unit_case!(
    and_self_is_one_operand,
    and_self_needs_equal_operands,
    Rule::AndSelf,
    &[],
    |b, o| vec![b.n2(OpKind::And, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::And, o.a, o.b)]
);
unit_case!(
    and_not_self_is_zero,
    and_not_self_needs_the_same_value,
    Rule::AndNotSelf,
    &[OpKind::Const],
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n2(OpKind::And, o.a, n)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.b);
        vec![b.n2(OpKind::And, o.a, n)]
    }
);
unit_case!(
    or_ones_is_ones,
    or_ones_needs_all_ones,
    Rule::OrOnes,
    &[OpKind::Const],
    |b, o| {
        let x = b.ones(o.w);
        vec![b.n2(OpKind::Or, o.a, x)]
    },
    |b, o| {
        if o.w < 2 {
            return vec![];
        }
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Or, o.a, x)]
    }
);
unit_case!(
    or_zero_drops_the_zero,
    or_zero_needs_a_zero,
    Rule::OrZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Or, o.a, z)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Or, o.a, x)]
    }
);
unit_case!(
    or_self_is_one_operand,
    or_self_needs_equal_operands,
    Rule::OrSelf,
    &[],
    |b, o| vec![b.n2(OpKind::Or, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::Or, o.a, o.b)]
);
unit_case!(
    or_not_self_is_ones,
    or_not_self_needs_the_same_value,
    Rule::OrNotSelf,
    &[OpKind::Const],
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n2(OpKind::Or, n, o.a)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.b);
        vec![b.n2(OpKind::Or, n, o.a)]
    }
);
unit_case!(
    xor_zero_drops_the_zero,
    xor_zero_needs_a_zero,
    Rule::XorZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Xor, o.a, z)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Xor, o.a, x)]
    }
);
unit_case!(
    xor_self_is_zero,
    xor_self_needs_equal_operands,
    Rule::XorSelf,
    &[OpKind::Const],
    |b, o| vec![b.n2(OpKind::Xor, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::Xor, o.a, o.b)]
);
unit_case!(
    add_zero_drops_the_zero,
    add_zero_needs_a_zero,
    Rule::AddZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Add, z, o.a)]
    },
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Add, x, o.a)]
    }
);
unit_case!(
    sub_zero_is_the_minuend,
    sub_zero_needs_a_zero_subtrahend,
    Rule::SubZero,
    &[],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Sub, o.a, z)]
    },
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Sub, z, o.a)]
    }
);
unit_case!(
    sub_self_is_zero,
    sub_self_needs_equal_operands,
    Rule::SubSelf,
    &[OpKind::Const],
    |b, o| vec![b.n2(OpKind::Sub, o.a, o.a)],
    |b, o| vec![b.n2(OpKind::Sub, o.a, o.b)]
);
unit_case!(
    mul_one_is_the_other_operand,
    mul_one_needs_a_one,
    Rule::MulOne,
    &[],
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.n2(OpKind::Mul, x, o.a), b.n2(OpKind::Mul, o.b, x)]
    },
    |b, o| vec![b.n2(OpKind::Mul, o.a, o.b)]
);
unit_case!(
    mul_zero_is_zero,
    mul_zero_needs_a_zero,
    Rule::MulZero,
    &[OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.n2(OpKind::Mul, o.a, z)]
    },
    |b, o| vec![b.n2(OpKind::Mul, o.a, o.b)]
);
unit_case!(
    double_not_is_the_operand,
    a_single_not_stays,
    Rule::DoubleNot,
    &[],
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n1(OpKind::Not, n)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n1(OpKind::Neg, n)]
    }
);
unit_case!(
    double_neg_is_the_operand,
    a_single_neg_stays,
    Rule::DoubleNeg,
    &[],
    |b, o| {
        let n = b.n1(OpKind::Neg, o.a);
        vec![b.n1(OpKind::Neg, n)]
    },
    |b, o| {
        let n = b.n1(OpKind::Not, o.a);
        vec![b.n1(OpKind::Neg, n)]
    }
);

#[test]
fn shift_zero_is_the_operand_for_every_shift() {
    for k in [OpKind::Shl, OpKind::ShrU, OpKind::ShrS] {
        let c = Case::pos(Rule::ShiftZero).left(&[]);
        check(&c, &|b, o| {
            let z = b.k(o.w, 0);
            vec![b.n2(k, o.a, z)]
        });
        let c = Case::neg(Rule::ShiftZero);
        check(&c, &|b, o| {
            let one = b.k(o.w, 1);
            vec![b.n2(k, o.a, one)]
        });
    }
}

// ---- bit moves ---------------------------------------------------------------------------------

unit_case!(
    extract_full_is_the_operand,
    a_partial_extract_stays,
    Rule::ExtractFull,
    &[],
    |b, o| vec![b.extract(o.a, 0, o.w)],
    |b, o| {
        if o.w < 2 {
            return vec![];
        }
        vec![b.extract(o.a, 0, o.w - 1)]
    }
);

#[test]
fn extract_of_extract_is_one_extract() {
    let c = Case::pos(Rule::ExtractOfExtract)
        .from(3)
        .left(&[OpKind::Extract]);
    check(&c, &|b, o| {
        let x = b.extract(o.a, 1, o.w - 1);
        vec![b.extract(x, 1, o.w - 2)]
    });
    let c = Case::neg(Rule::ExtractOfExtract).from(2);
    check(&c, &|b, o| vec![b.extract(o.a, 1, o.w - 1)]);
}

#[test]
fn extract_of_concat_takes_the_part_or_a_smaller_concat() {
    let c = Case::pos(Rule::ExtractOfConcat).left(&[]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        vec![b.extract(x, 0, o.w), b.extract(x, o.w, o.w)]
    });
    let c = Case::pos(Rule::ExtractOfConcat).from(2);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        vec![b.extract(x, 1, o.w)]
    });
    let c = Case::neg(Rule::ExtractOfConcat);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::And, o.a, o.b);
        vec![b.extract(x, 0, 1)]
    });
}

#[test]
fn extract_of_zext_takes_the_operand_or_zero() {
    let c = Case::pos(Rule::ExtractOfZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 3);
        vec![b.extract(x, 0, o.w), b.extract(x, o.w, 3)]
    });
    // An extract that reaches over the edge of the operand is the operand from `low`, zero
    // extended.
    let c = Case::pos(Rule::ExtractOfZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 3);
        vec![b.extract(x, 0, o.w + 1)]
    });
    let c = Case::pos(Rule::ExtractOfZext).from(2);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 3);
        vec![b.extract(x, 1, o.w + 1), b.extract(x, o.w - 1, 3)]
    });
}

#[test]
fn extract_of_sext_takes_the_operand_or_the_sign() {
    let c = Case::pos(Rule::ExtractOfSext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 3);
        vec![b.extract(x, 0, o.w), b.extract(x, o.w, 3)]
    });
    // An extract that reaches over the edge of the operand is the operand from `low`, sign
    // extended.
    let c = Case::pos(Rule::ExtractOfSext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 3);
        vec![b.extract(x, 0, o.w + 1)]
    });
    let c = Case::pos(Rule::ExtractOfSext).from(2);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 3);
        vec![b.extract(x, 1, o.w + 1), b.extract(x, o.w - 1, 3)]
    });
}

#[test]
fn concat_flatten_makes_one_concat() {
    let c = Case::pos(Rule::ConcatFlatten).left(&[OpKind::Concat]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        vec![b.n2(OpKind::Concat, x, o.a)]
    });
    let c = Case::neg(Rule::ConcatFlatten);
    check(&c, &|b, o| vec![b.n2(OpKind::Concat, o.a, o.b)]);
}

#[test]
fn concat_adjacent_joins_extracts_of_one_value() {
    let c = Case::pos(Rule::ConcatAdjacent).from(2).left(&[]);
    check(&c, &|b, o| {
        let hi = b.extract(o.a, 1, o.w - 1);
        let lo = b.extract(o.a, 0, 1);
        vec![b.n2(OpKind::Concat, hi, lo)]
    });
    // The low part first is a rotation, not a join.
    let c = Case::neg(Rule::ConcatAdjacent).from(2);
    check(&c, &|b, o| {
        let lo = b.extract(o.a, 0, 1);
        let hi = b.extract(o.a, 1, o.w - 1);
        vec![b.n2(OpKind::Concat, lo, hi)]
    });
    // Extracts of two values are not one.
    let c = Case::neg(Rule::ConcatAdjacent).from(2);
    check(&c, &|b, o| {
        let hi = b.extract(o.a, 1, o.w - 1);
        let lo = b.extract(o.b, 0, 1);
        vec![b.n2(OpKind::Concat, hi, lo)]
    });
}

#[test]
fn concat_of_a_repeated_top_bit_is_a_sign_extension() {
    let c = Case::pos(Rule::ConcatSext).from(2).left(&[OpKind::Sext]);
    check(&c, &|b, o| {
        let top = b.extract(o.a, o.w - 1, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 3 });
        vec![b.n2(OpKind::Concat, fill, o.a)]
    });
    // One copy of the top bit.
    let c = Case::pos(Rule::ConcatSext).from(2).left(&[OpKind::Sext]);
    check(&c, &|b, o| {
        let top = b.extract(o.a, o.w - 1, 1);
        vec![b.n2(OpKind::Concat, top, o.a)]
    });
    // Another bit than the top one is not a sign.
    let c = Case::neg(Rule::ConcatSext).from(2);
    check(&c, &|b, o| {
        let bit = b.extract(o.a, 0, 1);
        let fill = b.op(OpSpec::Replicate { a: bit, count: 3 });
        vec![b.n2(OpKind::Concat, fill, o.a)]
    });
    // The top bit of another value is not a sign.
    let c = Case::neg(Rule::ConcatSext).from(2);
    check(&c, &|b, o| {
        let top = b.extract(o.b, o.w - 1, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 3 });
        vec![b.n2(OpKind::Concat, fill, o.a)]
    });
    // The value first is a rotation, not an extension.
    let c = Case::neg(Rule::ConcatSext).from(2);
    check(&c, &|b, o| {
        let top = b.extract(o.a, o.w - 1, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 3 });
        vec![b.n2(OpKind::Concat, o.a, fill)]
    });
}

#[test]
fn concat_of_a_repeated_top_bit_of_a_part_or_with_many_copies_is_a_sext() {
    // `{{3{y[w-2]}}, y[w-2:0]}` for a computed `y`: the part is not the whole value.
    let c = Case::pos(Rule::ConcatSext)
        .from(2)
        .left(&[OpKind::Add, OpKind::Extract, OpKind::Sext]);
    check(&c, &|b, o| {
        let y = b.n2(OpKind::Add, o.a, o.b);
        let lo = b.extract(y, 0, o.w - 1);
        let top = b.extract(y, o.w - 2, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 3 });
        vec![b.n2(OpKind::Concat, fill, lo)]
    });
    // An arithmetic shift right by one: `{y[w-1], y[w-1:1]}`.
    let c = Case::pos(Rule::ConcatSext)
        .from(2)
        .left(&[OpKind::Add, OpKind::Extract, OpKind::Sext]);
    check(&c, &|b, o| {
        let y = b.n2(OpKind::Add, o.a, o.b);
        let lo = b.extract(y, 1, o.w - 1);
        let top = b.extract(y, o.w - 1, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 2 });
        vec![b.n2(OpKind::Concat, fill, lo)]
    });
    // Several operands of copies in front, and an operand after the value.
    let c = Case::pos(Rule::ConcatSext).from(2).left(&[OpKind::Sext]);
    check(&c, &|b, o| {
        let top = b.extract(o.a, o.w - 1, 1);
        let f2 = b.op(OpSpec::Replicate { a: top, count: 2 });
        let f3 = b.op(OpSpec::Replicate { a: top, count: 3 });
        vec![b.op(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[f2, f3, o.a],
        })]
    });
    let c = Case::pos(Rule::ConcatSext)
        .from(2)
        .left(&[OpKind::Concat, OpKind::Sext]);
    check(&c, &|b, o| {
        let top = b.extract(o.a, o.w - 1, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 2 });
        vec![b.op(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[fill, o.a, o.b],
        })]
    });
    // The bit below the top of the part is not a sign.
    let c = Case::neg(Rule::ConcatSext).from(2);
    check(&c, &|b, o| {
        let y = b.n2(OpKind::Add, o.a, o.b);
        let lo = b.extract(y, 0, o.w - 1);
        let top = b.extract(y, o.w - 1, 1);
        let fill = b.op(OpSpec::Replicate { a: top, count: 3 });
        vec![b.n2(OpKind::Concat, fill, lo)]
    });
    // Copies of two different bits are not one run.
    let c = Case::neg(Rule::ConcatSext).from(2);
    check(&c, &|b, o| {
        let t1 = b.extract(o.a, o.w - 1, 1);
        let t2 = b.extract(o.b, o.w - 1, 1);
        let f1 = b.op(OpSpec::Replicate { a: t1, count: 2 });
        let f2 = b.op(OpSpec::Replicate { a: t2, count: 2 });
        vec![b.op(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[f1, f2, o.a],
        })]
    });
}

#[test]
fn sext_of_sext_is_one_sext() {
    let c = Case::pos(Rule::SextOfSext).left(&[OpKind::Sext]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 1);
        vec![b.ext(OpKind::Sext, x, o.w + 3)]
    });
    let c = Case::neg(Rule::SextOfSext);
    check(&c, &|b, o| vec![b.ext(OpKind::Sext, o.a, o.w + 3)]);
    // A zero extension under a sign extension is not one.
    let c = Case::neg(Rule::SextOfSext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 1);
        vec![b.ext(OpKind::Sext, x, o.w + 3)]
    });
}

#[test]
fn zext_of_zext_is_one_zext() {
    let c = Case::pos(Rule::ZextOfZext).left(&[OpKind::Zext]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 1);
        vec![b.ext(OpKind::Zext, x, o.w + 3)]
    });
    let c = Case::neg(Rule::ZextOfZext);
    check(&c, &|b, o| vec![b.ext(OpKind::Zext, o.a, o.w + 3)]);
    // A sign extension under a zero extension is not one.
    let c = Case::neg(Rule::ZextOfZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 1);
        vec![b.ext(OpKind::Zext, x, o.w + 3)]
    });
}

unit_case!(
    replicate_one_is_the_operand,
    replicate_two_stays,
    Rule::ReplicateOne,
    &[],
    |b, o| vec![b.op(OpSpec::Replicate { a: o.a, count: 1 })],
    |b, o| vec![b.op(OpSpec::Replicate { a: o.a, count: 2 })]
);

// ---- selects -----------------------------------------------------------------------------------

#[test]
fn mux_const_select_takes_an_arm() {
    let c = Case::pos(Rule::MuxConstSelect).left(&[]);
    check(&c, &|b, o| {
        let (one, zero) = (b.k(1, 1), b.k(1, 0));
        vec![b.mux(one, o.a, o.b), b.mux(zero, o.a, o.b)]
    });
    let c = Case::neg(Rule::MuxConstSelect);
    check(&c, &|b, o| vec![b.mux(o.s, o.a, o.b)]);
}

unit_case!(
    mux_same_is_the_arm,
    mux_with_two_arms_stays,
    Rule::MuxSame,
    &[],
    |b, o| vec![b.mux(o.s, o.a, o.a)],
    |b, o| vec![b.mux(o.s, o.a, o.b)]
);
unit_case!(
    mux_bool_is_the_select,
    mux_bool_needs_one_and_zero,
    Rule::MuxBool,
    &[],
    |b, o| {
        let (x, y) = (b.k(1, 1), b.k(1, 0));
        vec![b.mux(o.s, x, y)]
    },
    |b, o| {
        let y = b.k(1, 0);
        vec![b.mux(o.s, o.s, y)]
    }
);
unit_case!(
    mux_not_bool_is_the_inverted_select,
    mux_not_bool_needs_zero_and_one,
    Rule::MuxNotBool,
    &[OpKind::Not],
    |b, o| {
        let (x, y) = (b.k(1, 0), b.k(1, 1));
        vec![b.mux(o.s, x, y)]
    },
    |b, o| {
        let y = b.k(1, 1);
        vec![b.mux(o.s, o.s, y)]
    }
);
unit_case!(
    mux_not_select_swaps_the_arms,
    mux_select_without_not_stays,
    Rule::MuxNotSelect,
    &[OpKind::Mux],
    |b, o| {
        let n = b.n1(OpKind::Not, o.s);
        vec![b.mux(n, o.a, o.b)]
    },
    |b, o| vec![b.mux(o.s, o.a, o.b)]
);

#[test]
fn mux_nested_takes_the_arm_of_the_inner_select() {
    let c = Case::pos(Rule::MuxNested).left(&[OpKind::Mux, OpKind::Xor]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Xor, o.a, o.b);
        let inner = b.mux(o.s, o.a, o.b);
        vec![b.mux(o.s, inner, x)]
    });
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Xor, o.a, o.b);
        let inner = b.mux(o.s, o.a, o.b);
        vec![b.mux(o.s, x, inner)]
    });
    // Another select inside: both stay.
    let c =
        Case::neg(Rule::MuxNested).left(&[OpKind::Mux, OpKind::Mux, OpKind::Extract, OpKind::Xor]);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Xor, o.a, o.b);
        let s0 = b.extract(o.t, 0, 1);
        let inner = b.mux(s0, o.a, o.b);
        vec![b.mux(o.s, inner, x)]
    });
}

#[test]
fn undef_arm_takes_the_other_arm_when_only_the_select_reads_it() {
    let c = Case::pos(Rule::UndefArm).left(&[]);
    check_matched(
        &c,
        &|b, o| {
            let (d, e) = (b.dc(o.w), b.dc(o.w));
            vec![b.mux(o.s, d, o.a), b.mux(o.s, o.b, e)]
        },
        // The choice that the rewritten side matches: the free value is the other arm.
        Some(&|b, o| vec![b.mux(o.s, o.a, o.a), b.mux(o.s, o.b, o.b)]),
    );
}

#[test]
fn undef_arm_needs_the_undef_to_have_one_reader() {
    // The free value is shared by its readers: taking it to be `a` for the select would change
    // what the second reader sees.
    let c = Case::neg(Rule::UndefArm);
    check(&c, &|b, o| {
        let d = b.dc(o.w);
        vec![b.mux(o.s, d, o.a), b.n2(OpKind::Xor, d, o.b)]
    });
}

#[test]
fn onehot_const_takes_the_arm_of_the_set_bit() {
    let c = Case::pos(Rule::OnehotConst).left(&[]).wide(&[8]);
    check(&c, &|b, o| {
        let (s0, s1) = (b.k(2, 1), b.k(2, 2));
        let d = &[o.a, o.b];
        vec![
            b.op(OpSpec::OnehotMux { sel: s0, data: d }),
            b.op(OpSpec::OnehotMux { sel: s1, data: d }),
        ]
    });
}

#[test]
fn onehot_const_needs_exactly_one_constant_bit_and_no_other() {
    // A constant 1 beside a variable bit: the select may have two bits set (a free value).
    let c = Case::neg(Rule::OnehotConst);
    check(&c, &|b, o| {
        let one = b.k(1, 1);
        let sel = b.n2(OpKind::Concat, one, o.s);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
    let c = Case::neg(Rule::OnehotConst).wide(&[]);
    check(&c, &|b, o| {
        let sel = b.k(2, 3);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
}

/// The select of a decode of `t`: the hits of the first `n` values of `t`, bit 0 the hit of 0,
/// and, when `with_else`, the bit of the paths that no hit has.
fn decode_select(b: &mut B, o: &Ops, n: u64, with_else: bool) -> ValueId {
    let mut hits = Vec::new();
    for k in 0..n {
        let c = b.k(2, k);
        hits.push(b.op(OpSpec::Icmp {
            pred: Pred::Eq,
            a: o.t,
            b: c,
        }));
    }
    let mut parts = hits.clone();
    if with_else {
        let any = b.op(OpSpec::Nary {
            kind: OpKind::Or,
            args: &hits,
        });
        parts.push(b.op(OpSpec::Nary {
            kind: OpKind::Not,
            args: &[any],
        }));
    }
    parts.reverse();
    b.op(OpSpec::Nary {
        kind: OpKind::Concat,
        args: &parts,
    })
}

#[test]
fn onehot_same_joins_the_selects_of_equal_entries_of_a_decode() {
    // Entries a, b, a, c under the hits of 0, 1, 2 and the else of a decode of `t`: the first and
    // third share one select bit, the `or` of theirs. The select is exclusive, so both sides
    // are `undef` where no bit is set and equal elsewhere.
    let c = Case::pos(Rule::OnehotSame);
    check(&c, &|b, o| {
        let sel = decode_select(b, o, 3, true);
        let x = b.n2(OpKind::Xor, o.a, o.b);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b, o.a, x],
        })]
    });
}

#[test]
fn onehot_same_of_all_equal_entries_needs_a_total_select() {
    // The four hits of a 2-bit value cover it: always a bit set, so the entry.
    check(&Case::pos(Rule::OnehotSame).left(&[]), &|b, o| {
        let sel = decode_select(b, o, 4, false);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.a, o.a, o.a],
        })]
    });
    // Three hits leave a value with no bit set, where the op is `undef`: it stays.
    check(&Case::neg(Rule::OnehotSame), &|b, o| {
        let sel = decode_select(b, o, 3, false);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.a, o.a],
        })]
    });
}

#[test]
fn onehot_same_needs_an_exclusive_select_and_equal_entries() {
    // The raw conditions of a `unique`: an overlap is `undef`, and stays so.
    let c = Case::neg(Rule::OnehotSame);
    check(&c, &|b, o| {
        let t0 = b.op(OpSpec::Extract {
            a: o.t,
            low: 0,
            width: 1,
        });
        let sel = b.op(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[t0, o.s, t0],
        });
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b, o.a],
        })]
    });
    // A decode with no equal entries.
    check(&c, &|b, o| {
        let sel = decode_select(b, o, 3, true);
        let (x, y) = (b.n2(OpKind::Xor, o.a, o.b), b.n2(OpKind::And, o.a, o.b));
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b, x, y],
        })]
    });
}

#[test]
fn onehot_pair_is_a_mux_on_complementary_selects() {
    let c = Case::pos(Rule::OnehotPair);
    check(&c, &|b, o| {
        let n = b.op(OpSpec::Nary {
            kind: OpKind::Not,
            args: &[o.s],
        });
        let sel = b.op(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[n, o.s],
        });
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
}

#[test]
fn onehot_pair_is_a_mux_on_two_values_under_a_total_decode() {
    // Entries a, a, b, b under the four hits of a 2-bit value: exactly one bit is set, so the
    // second value is the `not` of the first and the op is a `mux` on the `or` of its hits.
    let c = Case::pos(Rule::OnehotPair);
    check(&c, &|b, o| {
        let sel = decode_select(b, o, 4, false);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.a, o.b, o.b],
        })]
    });
    // Three hits leave a value with no bit set, where the op is `undef`: it stays.
    let c = Case::neg(Rule::OnehotPair);
    check(&c, &|b, o| {
        let sel = decode_select(b, o, 3, false);
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.a, o.b],
        })]
    });
}

#[test]
fn onehot_pair_needs_complementary_selects() {
    let c = Case::neg(Rule::OnehotPair);
    check(&c, &|b, o| {
        let t0 = b.op(OpSpec::Extract {
            a: o.t,
            low: 0,
            width: 1,
        });
        let sel = b.op(OpSpec::Nary {
            kind: OpKind::Concat,
            args: &[t0, o.s],
        });
        vec![b.op(OpSpec::OnehotMux {
            sel,
            data: &[o.a, o.b],
        })]
    });
}

// ---- compares ----------------------------------------------------------------------------------

#[test]
fn the_predicates_have_one_canonical_form() {
    for (p, rule, left) in [
        (Pred::Ne, Rule::PredNe, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Ugt, Rule::PredUgt, vec![OpKind::Icmp]),
        (Pred::Uge, Rule::PredUge, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Ule, Rule::PredUle, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Sgt, Rule::PredSgt, vec![OpKind::Icmp]),
        (Pred::Sge, Rule::PredSge, vec![OpKind::Icmp, OpKind::Not]),
        (Pred::Sle, Rule::PredSle, vec![OpKind::Icmp, OpKind::Not]),
    ] {
        let c = Case::pos(rule).left(&left);
        check(&c, &|b, o| vec![b.cmp(p, o.a, o.b)]);
    }
}

#[test]
fn the_canonical_predicates_are_not_rewritten() {
    for (p, rule) in [
        (Pred::Eq, Rule::PredNe),
        (Pred::Ult, Rule::PredUgt),
        (Pred::Ult, Rule::PredUge),
        (Pred::Ult, Rule::PredUle),
        (Pred::Slt, Rule::PredSgt),
        (Pred::Slt, Rule::PredSge),
        (Pred::Slt, Rule::PredSle),
    ] {
        let c = Case::neg(rule).left(&[OpKind::Icmp]);
        check(&c, &|b, o| vec![b.cmp(p, o.a, o.b)]);
    }
}

#[test]
fn all_orderings_of_a_pair_share_one_ult() {
    // The lowering opens one carry chain for the pair.
    let c = Case::pos(Rule::PredUge).left(&[OpKind::Icmp, OpKind::Not]);
    check(&c, &|b, o| {
        vec![
            b.cmp(Pred::Ult, o.a, o.b),
            b.cmp(Pred::Uge, o.a, o.b),
            b.cmp(Pred::Ugt, o.b, o.a),
            b.cmp(Pred::Ule, o.b, o.a),
        ]
    });
}

#[test]
fn cmp_self_is_decided() {
    let c = Case::pos(Rule::CmpSelf).left(&[OpKind::Const, OpKind::Const]);
    check(&c, &|b, o| {
        vec![
            b.cmp(Pred::Eq, o.a, o.a),
            b.cmp(Pred::Ult, o.a, o.a),
            b.cmp(Pred::Slt, o.a, o.a),
            b.cmp(Pred::Uge, o.a, o.a),
        ]
    });
    let c = Case::neg(Rule::CmpSelf);
    check(&c, &|b, o| vec![b.cmp(Pred::Eq, o.a, o.b)]);
}

unit_case!(
    ult_zero_is_false,
    ult_zero_needs_a_zero_bound,
    Rule::UltZero,
    &[OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Ult, o.a, z)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.a, o.b)]
);
unit_case!(
    zero_ult_is_not_equal_to_zero,
    zero_ult_needs_a_zero_operand,
    Rule::ZeroUlt,
    &[OpKind::Icmp, OpKind::Not, OpKind::Const],
    |b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Ult, z, o.a)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.b, o.a)]
);
unit_case!(
    ult_one_is_equal_to_zero,
    ult_one_needs_a_bound_of_one,
    Rule::UltOne,
    &[OpKind::Icmp, OpKind::Const],
    |b, o| {
        let x = b.k(o.w, 1);
        vec![b.cmp(Pred::Ult, o.a, x)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.a, o.b)]
);
unit_case!(
    ones_ult_is_false,
    ones_ult_needs_all_ones,
    Rule::OnesUlt,
    &[OpKind::Const],
    |b, o| {
        let x = b.ones(o.w);
        vec![b.cmp(Pred::Ult, x, o.a)]
    },
    |b, o| vec![b.cmp(Pred::Ult, o.b, o.a)]
);

#[test]
fn ult_ones_is_not_equal_to_ones() {
    let c = Case::pos(Rule::UltOnes)
        .from(2)
        .left(&[OpKind::Icmp, OpKind::Not, OpKind::Const]);
    check(&c, &|b, o| {
        let x = b.ones(o.w);
        vec![b.cmp(Pred::Ult, o.a, x)]
    });
    let c = Case::neg(Rule::UltOnes).from(2);
    check(&c, &|b, o| {
        let x = b.k(o.w, 2);
        vec![b.cmp(Pred::Ult, o.a, x)]
    });
}

#[test]
fn eq_zext_compares_the_operand_or_is_false() {
    let c = Case::pos(Rule::EqZext).left(&[OpKind::Icmp, OpKind::Const]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 2);
        let k = b.k(o.w + 2, 1);
        vec![b.cmp(Pred::Eq, x, k)]
    });
    let c = Case::pos(Rule::EqZext).left(&[OpKind::Const]);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Zext, o.a, o.w + 2);
        let k = b.k(o.w + 2, 1 << o.w);
        vec![b.cmp(Pred::Eq, x, k)]
    });
    // A sign extension is not a zero extension.
    let c = Case::neg(Rule::EqZext);
    check(&c, &|b, o| {
        let x = b.ext(OpKind::Sext, o.a, o.w + 2);
        let k = b.k(o.w + 2, 1 << o.w);
        vec![b.cmp(Pred::Eq, x, k)]
    });
}

#[test]
fn eq_concat_compares_each_part() {
    let c = Case::pos(Rule::EqConcat);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        let k = b.k(2 * o.w, 1);
        vec![b.cmp(Pred::Eq, x, k)]
    });
}

#[test]
fn eq_concat_needs_a_constant() {
    let c = Case::neg(Rule::EqConcat);
    check(&c, &|b, o| {
        let x = b.n2(OpKind::Concat, o.a, o.b);
        let y = b.n2(OpKind::Concat, o.b, o.a);
        vec![b.cmp(Pred::Eq, x, y)]
    });
}

#[test]
fn slt_zero_reads_the_sign_bit() {
    let c = Case::pos(Rule::SltZero);
    check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Slt, o.a, z), b.cmp(Pred::Sge, o.a, z)]
    });
}

#[test]
fn sgt_zero_is_not_the_sign_bit() {
    // `a > 0` also needs `a != 0`: it must not become the inverted sign bit.
    let c = Case::neg(Rule::SltZero).left(&[OpKind::Icmp, OpKind::Const]);
    check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Sgt, o.a, z)]
    });
    let c = Case::neg(Rule::SltZero);
    check(&c, &|b, o| {
        let z = b.k(o.w, 0);
        vec![b.cmp(Pred::Sle, o.a, z)]
    });
}

#[test]
fn or_eq_ult_is_a_compare_of_the_pair() {
    let c = Case::pos(Rule::OrEqUlt).left(&[OpKind::Icmp, OpKind::Icmp, OpKind::Not, OpKind::Not]);
    check(&c, &|b, o| {
        let e = b.cmp(Pred::Eq, o.a, o.b);
        let l = b.cmp(Pred::Ult, o.a, o.b);
        let g = b.cmp(Pred::Ugt, o.a, o.b);
        let e2 = b.cmp(Pred::Eq, o.b, o.a);
        vec![b.n2(OpKind::Or, e, l), b.n2(OpKind::Or, g, e2)]
    });
    // A compare of another pair is not joined.
    let c = Case::neg(Rule::OrEqUlt);
    check(&c, &|b, o| {
        let e = b.cmp(Pred::Eq, o.a, o.b);
        let n = b.n1(OpKind::Not, o.b);
        let l = b.cmp(Pred::Ult, o.a, n);
        vec![b.n2(OpKind::Or, e, l)]
    });
    // `ne` or a strict order alone is not `ule`.
    let c = Case::neg(Rule::OrEqUlt);
    check(&c, &|b, o| {
        let e = b.cmp(Pred::Ne, o.a, o.b);
        let l = b.cmp(Pred::Ult, o.a, o.b);
        vec![b.n2(OpKind::Or, e, l)]
    });
}

// ---- marks, stability, threads, runner ---------------------------------------------------------

fn tagged_add_zero(tag: Option<u32>) -> (WordIr, WordIr, CanonCounts) {
    let mut b = B::new();
    let a = b.input("a", 4);
    let z = b.k(4, 0);
    let op =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Add,
                args: &[a, z],
            },
            tag.map(DpRegionId::new),
            None,
        )
        .unwrap();
    let x = value(&b.ir, op);
    b.out("x", x);
    let (after, counts) = run(&b.ir);
    (b.ir, after, counts)
}

#[test]
fn an_op_with_a_tag_is_neither_rewritten_nor_killed() {
    let (_, after, counts) = tagged_add_zero(None);
    assert_eq!(counts.stats.count(Rule::AddZero), 1);
    assert!(!kinds(&after).contains(&OpKind::Add));
    let (before, after, counts) = tagged_add_zero(Some(3));
    assert_eq!(counts.stats.count(Rule::AddZero), 0);
    assert!(after.content_eq(&before));
    let add = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::Add)
        .unwrap();
    assert_eq!(after.op_dp_region(add), Some(DpRegionId::new(3)));
}

#[test]
fn a_tagged_op_that_loses_its_readers_stays() {
    // `and(x, 0)` is 0: the tagged add under it has no reader any more, and keeps its mark.
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let op =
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
    let x = value(&b.ir, op);
    let z = b.k(4, 0);
    let y = b.n2(OpKind::And, x, z);
    b.out("y", y);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.count(Rule::AndZero), 1);
    let add = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::Add)
        .expect("the tagged add is alive");
    assert_eq!(after.op_dp_region(add), Some(DpRegionId::new(3)));
}

#[test]
fn rules_do_not_see_through_a_tagged_op() {
    // `extract(concat)` of a tagged concat is left alone.
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let op =
        b.ir.add_op(
            b.m,
            OpSpec::Nary {
                kind: OpKind::Concat,
                args: &[a, c],
            },
            Some(DpRegionId::new(1)),
            None,
        )
        .unwrap();
    let x = value(&b.ir, op);
    let y = b.extract(x, 0, 4);
    b.out("y", y);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.count(Rule::ExtractOfConcat), 0);
    assert!(after.content_eq(&b.ir));
}

#[test]
fn an_array_read_is_neither_folded_nor_loses_its_flag() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let c = b.input("b", 4);
    let sel = b.k(2, 1);
    let op =
        b.ir.add_op(b.m, OpSpec::OnehotMux { sel, data: &[a, c] }, None, None)
            .unwrap();
    b.ir.set_array_read(op).unwrap();
    let x = value(&b.ir, op);
    b.out("x", x);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.count(Rule::OnehotConst), 0);
    let mux = after
        .ops_of(after.modules()[0])
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::OnehotMux)
        .unwrap();
    assert!(after.is_array_read(mux));
}

/// A module that fires many rules, in one chain.
fn busy() -> WordIr {
    let mut b = B::new();
    let a = b.input("a", 6);
    let c = b.input("b", 6);
    let s = b.input("s", 1);
    let z = b.k(6, 0);
    let ones = b.ones(6);
    let x = b.n2(OpKind::Add, a, z);
    let y = b.n2(OpKind::And, c, ones);
    let n = b.n1(OpKind::Not, s);
    let m = b.mux(n, x, y);
    let g = b.cmp(Pred::Uge, m, c);
    let e = b.cmp(Pred::Eq, m, c);
    let l = b.cmp(Pred::Ult, m, c);
    let o = b.n2(OpKind::Or, e, l);
    let cat = b.n2(OpKind::Concat, a, c);
    let sl = b.extract(cat, 3, 6);
    b.out("g", g);
    b.out("o", o);
    b.out("sl", sl);
    b.ir
}

#[test]
fn a_second_run_changes_nothing() {
    let ir = busy();
    let (once, c1) = run(&ir);
    assert!(c1.stats.total() > 5, "{}", c1.stats.total());
    let (twice, c2) = run(&once);
    assert_eq!(c2.stats.total(), 0, "{:?}", c2.stats);
    assert_eq!((c2.added, c2.killed), (0, 0));
    assert!(craft_word::text::structurally_equal(&once, &twice));
    verified(&once);
}

#[test]
fn a_value_on_a_word_cycle_and_its_readers_are_left_alone() {
    // `w = concat(not(w[0]), i)`: a cycle of words, not of bits, as in the test of the numbering.
    let mut b = B::new();
    let i = b.input("i", 1);
    let z = b.k(1, 0);
    let w = b.n2(OpKind::Concat, z, i);
    let l = b.extract(w, 0, 1);
    let n = b.n1(OpKind::Not, l);
    b.ir.set_arg(b.ir.value_op(w), 0, n).unwrap();
    let dn = b.n1(OpKind::Not, n);
    // A fold away from the cycle.
    let zz = b.k(1, 0);
    let f = b.n2(OpKind::Or, i, zz);
    b.out("dn", dn);
    b.out("f", f);
    let (after, counts) = run(&b.ir);
    assert!(counts.stats.cyclic >= 4, "{}", counts.stats.cyclic);
    assert_eq!(counts.stats.count(Rule::OrZero), 1);
    assert_eq!(counts.stats.count(Rule::DoubleNot), 0);
    for k in [OpKind::Concat, OpKind::Extract, OpKind::Not] {
        assert!(kinds(&after).contains(&k), "{k:?}");
    }
}

fn many_modules() -> WordIr {
    let mut ir = WordIr::new();
    for k in 0..12u32 {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut b = B { ir, m };
        let a = b.input("a", 6);
        let c = b.input("b", 6);
        let z = b.k(6, 0);
        let mut acc = a;
        for j in 0..(5 + 40 * k) {
            let x = b.n2(OpKind::Add, acc, z);
            let y = b.cmp(Pred::Ugt, x, c);
            let n = b.n1(OpKind::Not, y);
            let e = b.op(OpSpec::Ext {
                kind: OpKind::Zext,
                a: n,
                width: 6,
            });
            acc = b.n2(OpKind::Xor, e, x);
            if j % 3 == 0 {
                acc = b.n2(OpKind::Or, acc, a);
            }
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
    for threads in [8, 16] {
        let n = craft_kernel::run_at(threads, || run(&ir)).unwrap();
        assert_eq!(n.1, one.1, "{threads} threads");
        assert!(
            craft_word::text::structurally_equal(&n.0, &one.0),
            "{threads} threads"
        );
    }
    assert!(one.1.stats.total() > 0);
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let ir = many_modules();
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "canonicalize".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = Canonicalize::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(pass.counts.stats.total() > 0);
    let (direct, counts) = run(&ir);
    assert_eq!(pass.counts, counts);
    assert!(craft_word::text::structurally_equal(&s.ir, &direct));
}

#[test]
fn a_fold_that_drops_an_adder_is_counted() {
    let mut b = B::new();
    let a = b.input("a", 4);
    let z = b.k(4, 0);
    let x = b.n2(OpKind::Sub, a, a);
    let y = b.n2(OpKind::Add, a, z);
    b.out("x", x);
    b.out("y", y);
    let (_, counts) = run(&b.ir);
    assert_eq!(counts.arith_removed(), 2);
}

#[test]
fn every_rule_has_a_name_and_an_entry() {
    let mut names: Vec<&str> = Rule::ALL.iter().map(|r| r.name()).collect();
    names.sort_unstable();
    let n = names.len();
    names.dedup();
    assert_eq!(names.len(), n);
}

#[test]
fn an_op_that_a_fold_made_unread_goes_with_the_new_op_it_was_replaced_by() {
    // `uge(a, b)` is replaced by a new `not` of an `ult`, and `and(.., 0)` then reads nothing:
    // no new op is made for the dead value, and its replacement is not recorded.
    for w in [2, 8, 64] {
        let mut b = B::new();
        let a = b.input("a", w);
        let c = b.input("b", w);
        // A new op of another width comes first, so a stray reference to the first new op shows.
        let cat = b.n2(OpKind::Concat, a, c);
        let part = b.extract(cat, 1, w);
        let g = b.cmp(Pred::Uge, a, c);
        let z = b.k(1, 0);
        let y = b.n2(OpKind::And, g, z);
        b.out("y", y);
        b.out("part", part);
        let (after, counts) = run(&b.ir);
        assert_eq!(counts.stats.count(Rule::AndZero), 1);
        verified(&after);
    }
}

/// Every op that reads in the same cycle comes after the combinational ops it reads.
fn assert_operands_precede(ir: &WordIr, what: &str) {
    for m in ir.modules() {
        let ops = ir.ops_of(m);
        let pos: std::collections::HashMap<u32, usize> = ops
            .iter()
            .enumerate()
            .flat_map(|(i, o)| ir.op_results(*o).map(move |r| (r, i)))
            .collect();
        for (i, op) in ops.iter().enumerate() {
            if matches!(
                ir.op_kind(*op),
                OpKind::Reg | OpKind::Latch | OpKind::ClockGate | OpKind::Inst | OpKind::Output
            ) {
                // An output port is a row that the verifier keeps in place.
                continue;
            }
            for a in ir.op_args(*op) {
                let p = ops[pos[&a.raw()]];
                if !matches!(
                    ir.op_kind(p),
                    OpKind::Reg
                        | OpKind::Latch
                        | OpKind::ClockGate
                        | OpKind::Inst
                        | OpKind::Input
                        | OpKind::Undef
                ) {
                    assert!(pos[&a.raw()] < i, "{what}: {op} reads {a} of a later op");
                }
            }
        }
    }
}

#[test]
fn the_ops_that_a_rule_adds_come_before_their_readers() {
    // `uge(a, b)` becomes `not(ult(a, b))`: two new ops that the output and a register read.
    for w in [2u32, 8] {
        let mut b = B::new();
        let clk = b.input("clk", 1);
        let a = b.input("a", w);
        let c = b.input("b", w);
        let g = b.cmp(Pred::Uge, a, c);
        let n = b.n1(OpKind::Not, g);
        let r = b.op(OpSpec::Reg {
            name: "q",
            clk,
            d: n,
            en: None,
            reset: None,
        });
        b.out("g", g);
        b.out("q", r);
        let (after, counts) = run(&b.ir);
        assert!(counts.added > 0);
        assert_operands_precede(&after, "after canonicalize");
        verified(&after);
    }
    let (after, _) = run(&busy());
    assert_operands_precede(&after, "busy");
}

// ---- arrays are opaque to the rules -----------------------------------------------------------

/// A constant of an integer type and a constant of an array type with the same bits are two
/// values: numbering keys them by type, so they are never merged.
#[test]
fn a_constant_array_and_an_integer_constant_of_equal_bits_are_not_merged() {
    let mut b = B::new();
    let i = b.input("i", 1);
    let int0 = b.k(8, 0);
    let bits = craft_word::Bits::from_u64(8, 0).unwrap();
    let arr0 = b.op(OpSpec::ConstArray {
        bits: &bits,
        elem: 4,
    });
    let arr1 = b.op(OpSpec::ConstArray {
        bits: &bits,
        elem: 2,
    });
    let g0 = b.op(OpSpec::ArrayGet { a: arr0, i });
    let g1 = b.op(OpSpec::ArrayGet { a: arr1, i });
    b.out("k", int0);
    b.out("g0", g0);
    b.out("g1", g1);
    let (out, _) = run(&b.ir);
    let live: Vec<_> = out.ops_of(out.modules()[0]);
    let consts: Vec<_> = live
        .iter()
        .filter(|o| out.op_kind(**o) == OpKind::Const)
        .map(|o| out.value_ty(value(&out, *o)))
        .collect();
    assert_eq!(consts.len(), 3, "{consts:?}");
    assert!(consts.contains(&craft_word::Ty::Int(8)));
    assert!(consts.contains(&craft_word::Ty::array(2, 4).unwrap()));
    assert!(consts.contains(&craft_word::Ty::array(4, 2).unwrap()));
}

/// A `mux` of array constants is not folded as an integer `mux`: `mux(s, 1, 0)` on one-bit
/// arrays is not the select, and the type of every array stays.
#[test]
fn a_mux_of_array_constants_keeps_its_type() {
    let mut b = B::new();
    let s = b.input("s", 1);
    let i = b.input("i", 1);
    let one = craft_word::Bits::from_u64(1, 1).unwrap();
    let zero = craft_word::Bits::from_u64(1, 0).unwrap();
    let a1 = b.op(OpSpec::ConstArray {
        bits: &one,
        elem: 1,
    });
    let a0 = b.op(OpSpec::ConstArray {
        bits: &zero,
        elem: 1,
    });
    let m = b.mux(s, a1, a0);
    let same = b.mux(s, a1, a1);
    let sel = b.mux(s, a0, a1);
    let g = b.op(OpSpec::ArrayGet { a: m, i });
    let h = b.op(OpSpec::ArrayGet { a: same, i });
    let n = b.op(OpSpec::ArrayGet { a: sel, i });
    b.out("g", g);
    b.out("h", h);
    b.out("n", n);
    let (out, _) = run(&b.ir);
    verified(&out);
    let live = out.ops_of(out.modules()[0]);
    let muxes: Vec<_> = live
        .iter()
        .filter(|o| out.op_kind(**o) == OpKind::Mux)
        .collect();
    assert_eq!(muxes.len(), 3, "no mux is folded away or into an integer");
    for o in muxes {
        assert_eq!(
            out.value_ty(value(&out, *o)),
            craft_word::Ty::array(1, 1).unwrap()
        );
    }
    assert!(!live.iter().any(|o| out.op_kind(*o) == OpKind::Not));
}

// ---- memories are opaque to the rules ---------------------------------------------------------

/// A memory with two write ports of constant operands and a read port at a constant address:
/// no rule folds the read to the data, drops a write that is disabled or merges the two writes.
#[test]
fn memory_ops_are_not_folded_merged_or_dropped() {
    let mut b = B::new();
    let clk = b.input("clk", 1);
    let a = b.input("a", 2);
    let mem = b.op(OpSpec::Memory {
        name: "m[0:3][2:0]",
        rows: 4,
        width: 3,
    });
    let one = b.k(1, 1);
    let zero = b.k(1, 0);
    let d = b.k(3, 5);
    let ones = b.ones(3);
    let nomask = b.k(3, 0);
    for (priority, (en, mask)) in [(one, ones), (zero, ones), (one, nomask)]
        .into_iter()
        .enumerate()
    {
        b.op(OpSpec::WritePort {
            mem,
            clk,
            addr: a,
            en,
            data: d,
            mask,
            priority: priority as u32,
        });
    }
    let r0 = b.op(OpSpec::ReadPort { mem, addr: a });
    let r1 = b.op(OpSpec::ReadPort { mem, addr: a });
    b.out("r0", r0);
    b.out("r1", r1);
    let (out, _) = run(&b.ir);
    verified(&out);
    let live = out.ops_of(out.modules()[0]);
    let count = |k: OpKind| live.iter().filter(|o| out.op_kind(**o) == k).count();
    assert_eq!(count(OpKind::Memory), 1);
    assert_eq!(count(OpKind::WritePort), 3);
    assert_eq!(count(OpKind::ReadPort), 2);
    // The write ports are kept in order, with their enables and masks and their priorities.
    assert_eq!(ports_of(&out), ports_of(&b.ir));
    assert_eq!(
        ports_of(&b.ir),
        vec![(0, 1, 7), (1, 0, 7), (2, 1, 0)],
        "the order the test builds: (priority, enable, mask)"
    );
    // The comparison can fail: a module with the first two ports swapped differs.
    let mut swapped = B::new();
    let clk = swapped.input("clk", 1);
    let a = swapped.input("a", 2);
    let mem = swapped.op(OpSpec::Memory {
        name: "m[0:3][2:0]",
        rows: 4,
        width: 3,
    });
    let (one, zero, d, ones) = (
        swapped.k(1, 1),
        swapped.k(1, 0),
        swapped.k(3, 5),
        swapped.ones(3),
    );
    for (priority, en) in [(0, zero), (1, one)] {
        swapped.op(OpSpec::WritePort {
            mem,
            clk,
            addr: a,
            en,
            data: d,
            mask: ones,
            priority,
        });
    }
    assert_ne!(ports_of(&swapped.ir)[..2], ports_of(&b.ir)[..2]);
}

/// The write ports of the first module in op order, each as (priority, the constant of its
/// enable, the constant of its mask); a port operand that is no constant counts as 99.
fn ports_of(ir: &WordIr) -> Vec<(u32, u64, u64)> {
    let konst = |v: ValueId| {
        let op = ir.value_op(v);
        if ir.op_kind(op) == OpKind::Const {
            u64::from(ir.const_bits(op).words()[0])
        } else {
            99
        }
    };
    ir.ops_of(ir.modules()[0])
        .into_iter()
        .filter(|o| ir.op_kind(*o) == OpKind::WritePort)
        .map(|o| {
            let args = ir.op_args(o);
            (
                ir.write_priority(o).unwrap(),
                konst(args[3]),
                konst(args[5]),
            )
        })
        .collect()
}
