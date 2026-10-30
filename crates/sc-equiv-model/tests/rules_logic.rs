//! The per-rule tests of the logic and select family, one per check of `rules/logic.rs`, each
//! with the exact rules. Task 24 runs the same checks with mutated rules.

mod rules;

use rules::logic;
use sc_equiv_model::rules::Rules;

macro_rules! rule_tests {
    ($($name:ident => $check:ident),* $(,)?) => {
        $(
            #[test]
            fn $name() {
                if let Err(e) = logic::$check(&Rules::exact()) {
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
    const_four_state_bits_11_3 => check_const,
    free_value_is_defined => check_free,
    not_table_11_17 => check_not,
    and_x_operand_11_4_8_table_11_13 => check_and,
    or_x_operand_11_4_8_table_11_14 => check_or,
    xor_x_operand_11_4_8_table_11_15 => check_xor,
    xnor_x_operand_11_4_8_table_11_16 => check_xnor,
    reduction_and_x_11_4_9 => check_reduction_and,
    reduction_or_x_11_4_9 => check_reduction_or,
    reduction_xor_x_11_4_9 => check_reduction_xor,
    reduction_nand_x_11_4_9 => check_reduction_nand,
    reduction_nor_x_11_4_9 => check_reduction_nor,
    reduction_xnor_x_11_4_9 => check_reduction_xnor,
    log_not_x_11_4_7 => check_log_not,
    log_and_x_11_4_7 => check_log_and,
    log_or_x_11_4_7 => check_log_or,
    eq_x_operand_11_4_5 => check_eq,
    ne_x_operand_11_4_5 => check_ne,
    case_eq_is_eq_1364_1_5_5 => check_case_eq,
    case_ne_is_ne_1364_1_5_5 => check_case_ne,
    wild_eq_constant_wildcards_11_4_6 => check_wild_eq,
    wild_ne_constant_wildcards_11_4_6 => check_wild_ne,
    shift_x_amount_all_x_11_4_10 => check_shift_x_amount,
    shift_defined_amount_fills_11_4_10 => check_shift_defined_amount,
    concat_keeps_x_11_4_12 => check_concat,
    repl_keeps_x_11_4_12_1 => check_repl,
    slice_keeps_x_11_5_1 => check_slice,
    ext_zero_and_sign_keep_x => check_ext,
    select_x_index_reads_x_11_5_1 => check_select_x_index,
    select_out_of_range_reads_x_11_5_1 => check_select_out_of_range,
    select_partial_out_of_range_reads_x_only_outside_11_5_1 => check_select_partial_out_of_range,
    cond_x_condition_merges_arms_11_4_11 => check_cond_x_condition_merges_arms,
    cond_x_condition_equal_arms_defined_11_4_11 => check_cond_x_condition_equal_arms_defined,
    if_form_merges_like_cond => check_if_form_merges_like_cond,
    cond_constant_x_condition_merges_arms_11_4_11 => check_cond_constant_x_condition_merges_arms,
    unique_form_merges_like_cond => check_unique_form_merges_like_cond,
    priority_form_merges_like_cond => check_priority_form_merges_like_cond,
    case_select_defined_selector_first_match_12_5 => check_select_defined_selector,
    case_select_x_selector_merges_matching_items_only
        => check_select_x_selector_merges_matching_items,
    case_select_default_reachable_only_if_uncovered
        => check_select_default_reachable_only_if_uncovered,
    case_select_unique_priority_forms_merge_alike => check_select_unique_priority_forms,
    case_select_shadowed_label_not_merged => check_select_shadowed_label_not_merged,
    casez_select_first_match_masks_1364_1_b9 => check_select_masked_first_match,
    casez_select_shadow_and_coverage_with_masks => check_select_masked_shadow_and_coverage,
    casez_select_wide_selector_matches_enumeration => check_select_masked_wide_selector,
    case_select_wide_selector_matches_enumeration => check_select_wide_selector,
    case_select_x_label_matches_either_value_1364_1_5_5
        => check_select_x_label_matches_either_value,
    casez_select_disjoint_labels_any_x_selector => check_select_masked_disjoint_labels,
    casez_select_disjoint_wide_decode_matches_enumeration => check_select_masked_disjoint_wide,
}
