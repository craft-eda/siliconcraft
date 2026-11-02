//! Per-rule tests of the arithmetic and ordering operators (IEEE 1800-2023 clause 11), with the
//! mutation controls that show the checks can fail.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::similar_names,
    clippy::type_complexity,
    clippy::trivially_copy_pass_by_ref,
    reason = "test code: reference arithmetic on small integers and short names in builders"
)]
use crate::rules;

use rules::arith::*;
use sc_equiv_model::blast::Encoding;
use sc_equiv_model::ir::Op;
use sc_equiv_model::rules::Rules;

#[test]
fn add_any_x_all_x_11_4_3() {
    check_add_any_x_all_x_11_4_3(&Rules::exact());
}

#[test]
fn sub_any_x_all_x_11_4_3() {
    check_sub_any_x_all_x_11_4_3(&Rules::exact());
}

#[test]
fn neg_any_x_all_x_11_4_3() {
    check_neg_any_x_all_x_11_4_3(&Rules::exact());
}

#[test]
fn mul_any_x_all_x_11_4_3() {
    check_mul_any_x_all_x_11_4_3(&Rules::exact());
}

#[test]
fn div_any_x_all_x_11_4_3() {
    check_div_any_x_all_x_11_4_3(&Rules::exact());
}

#[test]
fn mod_any_x_all_x_11_4_3() {
    check_mod_any_x_all_x_11_4_3(&Rules::exact());
}

#[test]
fn div_by_zero_all_x_11_4_3() {
    check_div_by_zero_all_x_11_4_3(&Rules::exact());
}

#[test]
fn unsigned_lt_le_gt_ge_11_4_4() {
    check_relational_unsigned_11_4_4(&Rules::exact());
}

#[test]
fn signed_lt_11_4_4() {
    check_relational_signed_11_4_4(&Rules::exact());
}

#[test]
fn mul_signed_8x8_exhaustive_two_valued() {
    check_mul_signed_8x8_exhaustive_two_valued(&Rules::exact());
}

#[test]
fn signed_and_unsigned_literals_11_8_1() {
    check_signed_vs_unsigned_literals_11_8_1(&Rules::exact());
}

#[test]
fn gate_counts_follow_the_documented_formulas() {
    let t = check_gate_counts(&Rules::exact());
    assert_eq!(t.len(), 12);
}

#[test]
fn division_costs_and_the_shared_divider() {
    check_division_costs(&Rules::exact());
}

#[test]
fn a_two_valued_x_result_is_one_free_input_per_bit() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::{XLit, arith};
    // Division: 4 result bits, 4 fresh free inputs. Addition has no x source: none.
    for (op, free) in [
        (Op::Div { signed: false }, 4),
        (Op::Div { signed: true }, 4),
        (Op::Mod { signed: false }, 4),
        (Op::Mod { signed: true }, 4),
        (Op::Add, 0),
    ] {
        let mut b = AigBuilder::new();
        let a: Vec<XLit> = (0..4)
            .map(|i| XLit::defined(b.input(format!("a{i}"))))
            .collect();
        let before = b.num_inputs();
        let r = arith::blast(&op, &[&a, &a], 4, Encoding::Two, &Rules::exact(), &mut b).unwrap();
        assert_eq!(b.num_inputs() - before, free, "{op:?}");
        assert!(r.iter().all(|x| x.x == sc_equiv_model::aig::Lit::FALSE));
    }
}

#[test]
fn a_wrong_width_is_an_internal_refusal() {
    use sc_equiv_model::aig::AigBuilder;
    use sc_equiv_model::blast::{XLit, arith};
    let mut b = AigBuilder::new();
    let a: Vec<XLit> = (0..3)
        .map(|i| XLit::defined(b.input(format!("a{i}"))))
        .collect();
    let r = arith::blast(
        &Op::Add,
        &[&a, &a],
        4,
        Encoding::Dual,
        &Rules::exact(),
        &mut b,
    );
    assert!(r.unwrap_err().to_string().contains("3 bit"));
    let r = arith::blast(
        &Op::Shl,
        &[&a, &a],
        3,
        Encoding::Dual,
        &Rules::exact(),
        &mut b,
    );
    assert!(r.unwrap_err().to_string().contains("does not handle"));
    let r = arith::blast(
        &Op::Lt { signed: false },
        &[&a, &a[..2]],
        1,
        Encoding::Dual,
        &Rules::exact(),
        &mut b,
    );
    assert!(r.is_err());
}

mod mutation {
    use super::*;
    use sc_equiv_model::rules::Mutation;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    fn caught(m: Mutation, f: fn(&Rules)) -> bool {
        let r = Rules::mutated(m);
        catch_unwind(AssertUnwindSafe(|| f(&r))).is_err()
    }

    /// Less x than the rule: x only in the low half of the result.
    #[test]
    fn arith_x_only_in_low_bits_is_caught() {
        for f in [
            check_add_any_x_all_x_11_4_3,
            check_sub_any_x_all_x_11_4_3,
            check_neg_any_x_all_x_11_4_3,
            check_mul_any_x_all_x_11_4_3,
            check_div_any_x_all_x_11_4_3,
            check_mod_any_x_all_x_11_4_3,
            check_div_by_zero_all_x_11_4_3,
        ] {
            assert!(caught(Mutation::ArithXOnlyLowBits, f));
        }
    }

    /// More x than the rule: an ordering of equal defined operands is x.
    #[test]
    fn relational_equal_is_x_is_caught() {
        assert!(caught(
            Mutation::RelationalEqualIsX,
            check_relational_unsigned_11_4_4
        ));
        assert!(caught(
            Mutation::RelationalEqualIsX,
            check_relational_signed_11_4_4
        ));
        assert!(caught(
            Mutation::RelationalEqualIsX,
            check_signed_vs_unsigned_literals_11_8_1
        ));
    }

    #[test]
    fn mutations_leave_other_ops_alone() {
        // The relational mutation does not touch + and the low-bits one not the orderings.
        let r = Rules::mutated(Mutation::RelationalEqualIsX);
        check_add_any_x_all_x_11_4_3(&r);
        let r = Rules::mutated(Mutation::ArithXOnlyLowBits);
        check_relational_unsigned_11_4_4(&r);
    }
}
