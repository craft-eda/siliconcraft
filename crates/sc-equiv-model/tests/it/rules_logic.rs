//! The per-rule tests of the logic and select family, one per check of `rules/logic.rs`, each
//! with the exact rules. Task 24 runs the same checks with mutated rules.

use crate::rules;

use rules::logic;
use sc_equiv_model::rules::Rules;

macro_rules! rule_tests {
    ($($name:ident => $check:expr),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                if let Err(e) = ($check)(&Rules::exact()) {
                    panic!("{e}");
                }
            }
        )*
    };
}

/// The checks must fail under a seeded fault (the control that shows they can fail).
#[cfg(feature = "mutation-controls")]
mod mutation {
    #![allow(clippy::unwrap_used, reason = "test helper")]

    use super::logic;
    use sc_equiv_model::rules::{Mutation, Rules};

    fn fails(m: Mutation, check: fn(&Rules) -> Result<(), String>, needle: &str) {
        let e = check(&Rules::mutated(m)).unwrap_err();
        assert!(e.contains(needle), "{e}");
    }

    #[test]
    fn if_on_x_takes_else_is_caught() {
        fails(
            Mutation::IfOnXTakesElse,
            logic::check_if_form_merges_like_cond,
            "the clause gives x",
        );
    }

    #[test]
    fn cond_on_x_takes_false_is_caught() {
        fails(
            Mutation::CondOnXTakesFalse,
            logic::check_cond_x_condition_merges_arms,
            "the clause gives x",
        );
        // Equal defined arms hide this fault: the else arm is the same value.
        assert_eq!(
            logic::check_cond_x_condition_equal_arms_defined(&Rules::mutated(
                Mutation::CondOnXTakesFalse
            )),
            Ok(())
        );
    }

    #[test]
    fn constant_x_condition_taking_a_branch_is_caught() {
        fails(
            Mutation::IfOnXTakesElse,
            logic::check_cond_constant_x_condition_merges_arms,
            "the clause gives x",
        );
        fails(
            Mutation::CondOnXTakesFalse,
            logic::check_cond_constant_x_condition_merges_arms,
            "the clause gives x",
        );
    }

    #[test]
    fn case_on_x_matches_nothing_is_caught() {
        fails(
            Mutation::CaseOnXNoMatch,
            logic::check_select_x_selector_merges_matching_items,
            "the clause gives x",
        );
    }

    #[test]
    fn case_default_always_reachable_is_caught() {
        // More x than the clause: a complete label set must not merge the default.
        fails(
            Mutation::CaseOnXDefaultAlwaysReachable,
            logic::check_select_x_selector_merges_matching_items,
            "the clause gives",
        );
        fails(
            Mutation::CaseOnXDefaultAlwaysReachable,
            logic::check_select_masked_shadow_and_coverage,
            "the clause gives",
        );
        fails(
            Mutation::CaseOnXDefaultAlwaysReachable,
            logic::check_select_wide_selector,
            "the clause gives",
        );
    }

    #[test]
    fn and_ignores_definite_0_is_caught() {
        fails(
            Mutation::AndIgnoresDefinite0,
            logic::check_and,
            "x, the clause gives",
        );
    }

    #[test]
    fn shift_x_amount_is_zero_is_caught() {
        fails(
            Mutation::ShiftXAmountIsZero,
            logic::check_shift_x_amount,
            "the clause gives x",
        );
    }

    #[test]
    fn dyn_slice_x_index_is_zero_is_caught() {
        fails(
            Mutation::DynSliceXIndexIsZero,
            logic::check_select_x_index,
            "the clause gives x",
        );
    }

    #[test]
    fn unrelated_mutations_leave_the_logic_rules_alone() {
        let r = Rules::mutated(Mutation::ArithXOnlyLowBits);
        assert_eq!(logic::check_and(&r), Ok(()));
        assert_eq!(logic::check_if_form_merges_like_cond(&r), Ok(()));
    }
}

rule_tests! {
    const_four_state_bits_11_3 => logic::check_const,
    free_value_is_defined => logic::check_free,
    not_table_11_15 => logic::check_not,
    and_x_operand_11_4_8_table_11_11 => logic::check_and,
    or_x_operand_11_4_8_table_11_12 => logic::check_or,
    xor_x_operand_11_4_8_table_11_13 => logic::check_xor,
    xnor_x_operand_11_4_8_table_11_14 => logic::check_xnor,
    reduction_and_x_11_4_9 => logic::check_reduction_and,
    reduction_or_x_11_4_9 => logic::check_reduction_or,
    reduction_xor_x_11_4_9 => logic::check_reduction_xor,
    reduction_nand_x_11_4_9 => logic::check_reduction_nand,
    reduction_nor_x_11_4_9 => logic::check_reduction_nor,
    reduction_xnor_x_11_4_9 => logic::check_reduction_xnor,
    two_state_x_reads_0_6_11_2 => logic::check_two_state,
    log_not_x_11_4_7 => logic::check_log_not,
    log_and_x_11_4_7 => logic::check_log_and,
    log_or_x_11_4_7 => logic::check_log_or,
    eq_x_operand_11_4_5 => logic::check_eq,
    ne_x_operand_11_4_5 => logic::check_ne,
    case_eq_is_eq_1364_1_5_5 => logic::check_case_eq,
    case_ne_is_ne_1364_1_5_5 => logic::check_case_ne,
    wild_eq_constant_wildcards_11_4_6 => logic::check_wild_eq,
    wild_ne_constant_wildcards_11_4_6 => logic::check_wild_ne,
    shift_x_amount_all_x_11_4_10 => logic::check_shift_x_amount,
    shift_defined_amount_fills_11_4_10 => logic::check_shift_defined_amount,
    concat_keeps_x_11_4_12 => logic::check_concat,
    repl_keeps_x_11_4_12_1 => logic::check_repl,
    slice_keeps_x_11_5_1 => logic::check_slice,
    ext_zero_and_sign_keep_x => logic::check_ext,
    select_x_index_reads_x_11_5_1 => logic::check_select_x_index,
    select_out_of_range_reads_x_11_5_1 => logic::check_select_out_of_range,
    select_partial_out_of_range_reads_x_only_outside_11_5_1 => logic::check_select_partial_out_of_range,
    cond_x_condition_merges_arms_11_4_11 => logic::check_cond_x_condition_merges_arms,
    cond_x_condition_equal_arms_defined_11_4_11 => logic::check_cond_x_condition_equal_arms_defined,
    if_form_merges_like_cond => logic::check_if_form_merges_like_cond,
    cond_constant_x_condition_merges_arms_11_4_11 => logic::check_cond_constant_x_condition_merges_arms,
    unique_form_merges_like_cond => logic::check_unique_form_merges_like_cond,
    priority_form_merges_like_cond => logic::check_priority_form_merges_like_cond,
    case_select_defined_selector_first_match_12_5 => logic::check_select_defined_selector,
    case_select_x_selector_merges_matching_items_only
        => logic::check_select_x_selector_merges_matching_items,
    case_select_default_reachable_only_if_uncovered
        => logic::check_select_default_reachable_only_if_uncovered,
    case_select_full_labels_leave_the_default_free
        => logic::check_select_full_labels_leave_the_default_free,
    case_select_unique_priority_forms_merge_alike => logic::check_select_unique_priority_forms,
    case_select_shadowed_label_not_merged => logic::check_select_shadowed_label_not_merged,
    casez_select_first_match_masks_1364_1_b9 => logic::check_select_masked_first_match,
    casez_select_shadow_and_coverage_with_masks => logic::check_select_masked_shadow_and_coverage,
    casez_select_wide_selector_matches_enumeration => logic::check_select_masked_wide_selector,
    case_select_wide_selector_matches_enumeration => logic::check_select_wide_selector,
    case_select_x_label_matches_either_value_1364_1_5_5
        => logic::check_select_x_label_matches_either_value,
    casez_select_disjoint_labels_any_x_selector => logic::check_select_masked_disjoint_labels,
    casez_select_disjoint_wide_decode_matches_enumeration => logic::check_select_masked_disjoint_wide,
    casez_select_overlapping_wide_labels_match_enumeration => logic::check_select_masked_overlapping_wide,
}
