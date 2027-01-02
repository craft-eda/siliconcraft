//! The mutation controls of the x rules.
//!
//! Every `Mutation` variant is in exactly one of two lists. A model-level mutation is a seeded
//! fault of the blasters or the sequential encoder: this file runs every `check_*` function of
//! the shared rule files (`rules/{logic,arith,seq,fuse,rails,clock_nets}.rs`, the same functions that the named tests
//! call with `Rules::exact()`) with `Rules::mutated(m)` and requires that at least one fails,
//! and that the check named in the table is among the ones that fail. A mapping-level mutation
//! is a fault of the RTL mapping; this crate has no test that catches it, and `MAPPING_LEVEL`
//! lists the mutation with the name of the test that will.
//!
//! The crate names itself as a dev-dependency with the feature `mutation-controls`, so the
//! workspace test run has it on; without it this file does not compile.

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::too_many_lines,
    clippy::expect_used,
    reason = "test code: the checks take the one-byte rule set by reference like the other rule files; one long table"
)]

#[cfg(not(feature = "mutation-controls"))]
compile_error!("tests/it/mutations.rs needs the feature mutation-controls");

use crate::rules;

use rules::{arith, clock_nets, fuse, logic, loops, rails, seq, step};
use sc_equiv_model::rules::{Mutation, Rules};
use std::panic::{AssertUnwindSafe, catch_unwind};

type Check = (&'static str, fn(&Rules) -> Result<(), String>);

/// Runs a check that panics on failure (the arithmetic family) as a check that returns.
macro_rules! panicking {
    ($f:path) => {{
        fn run(r: &Rules) -> Result<(), String> {
            catch_unwind(AssertUnwindSafe(|| $f(r))).map_err(|_| "panicked".to_owned())
        }
        run as fn(&Rules) -> Result<(), String>
    }};
}

/// Every `check_*` function of the shared rule files (the gate count report of `arith` is a
/// measurement, not a rule check).
fn all_checks() -> Vec<Check> {
    let logic: &[Check] = &[
        ("logic::check_const", logic::check_const),
        ("logic::check_free", logic::check_free),
        ("logic::check_not", logic::check_not),
        ("logic::check_and", logic::check_and),
        ("logic::check_or", logic::check_or),
        ("logic::check_xor", logic::check_xor),
        ("logic::check_xnor", logic::check_xnor),
        ("logic::check_reduction_and", logic::check_reduction_and),
        ("logic::check_reduction_or", logic::check_reduction_or),
        ("logic::check_reduction_xor", logic::check_reduction_xor),
        ("logic::check_reduction_nand", logic::check_reduction_nand),
        ("logic::check_reduction_nor", logic::check_reduction_nor),
        ("logic::check_reduction_xnor", logic::check_reduction_xnor),
        ("logic::check_two_state", logic::check_two_state),
        ("logic::check_log_not", logic::check_log_not),
        ("logic::check_log_and", logic::check_log_and),
        ("logic::check_log_or", logic::check_log_or),
        ("logic::check_eq", logic::check_eq),
        ("logic::check_ne", logic::check_ne),
        ("logic::check_case_eq", logic::check_case_eq),
        ("logic::check_case_ne", logic::check_case_ne),
        ("logic::check_wild_eq", logic::check_wild_eq),
        ("logic::check_wild_ne", logic::check_wild_ne),
        ("logic::check_shift_x_amount", logic::check_shift_x_amount),
        (
            "logic::check_shift_defined_amount",
            logic::check_shift_defined_amount,
        ),
        ("logic::check_concat", logic::check_concat),
        ("logic::check_repl", logic::check_repl),
        ("logic::check_slice", logic::check_slice),
        ("logic::check_ext", logic::check_ext),
        ("logic::check_select_x_index", logic::check_select_x_index),
        (
            "logic::check_select_out_of_range",
            logic::check_select_out_of_range,
        ),
        (
            "logic::check_select_partial_out_of_range",
            logic::check_select_partial_out_of_range,
        ),
        (
            "logic::check_cond_x_condition_merges_arms",
            logic::check_cond_x_condition_merges_arms,
        ),
        (
            "logic::check_cond_x_condition_equal_arms_defined",
            logic::check_cond_x_condition_equal_arms_defined,
        ),
        (
            "logic::check_cond_constant_x_condition_merges_arms",
            logic::check_cond_constant_x_condition_merges_arms,
        ),
        (
            "logic::check_if_form_merges_like_cond",
            logic::check_if_form_merges_like_cond,
        ),
        (
            "logic::check_unique_form_merges_like_cond",
            logic::check_unique_form_merges_like_cond,
        ),
        (
            "logic::check_priority_form_merges_like_cond",
            logic::check_priority_form_merges_like_cond,
        ),
        (
            "logic::check_select_defined_selector",
            logic::check_select_defined_selector,
        ),
        (
            "logic::check_select_x_selector_merges_matching_items",
            logic::check_select_x_selector_merges_matching_items,
        ),
        (
            "logic::check_select_default_reachable_only_if_uncovered",
            logic::check_select_default_reachable_only_if_uncovered,
        ),
        (
            "logic::check_select_full_labels_leave_the_default_free",
            logic::check_select_full_labels_leave_the_default_free,
        ),
        (
            "logic::check_select_x_label_matches_either_value",
            logic::check_select_x_label_matches_either_value,
        ),
        (
            "logic::check_select_unique_priority_forms",
            logic::check_select_unique_priority_forms,
        ),
        (
            "logic::check_select_shadowed_label_not_merged",
            logic::check_select_shadowed_label_not_merged,
        ),
        (
            "logic::check_select_wide_selector",
            logic::check_select_wide_selector,
        ),
        (
            "logic::check_select_masked_first_match",
            logic::check_select_masked_first_match,
        ),
        (
            "logic::check_select_masked_shadow_and_coverage",
            logic::check_select_masked_shadow_and_coverage,
        ),
        (
            "logic::check_select_masked_wide_selector",
            logic::check_select_masked_wide_selector,
        ),
        (
            "logic::check_select_masked_disjoint_labels",
            logic::check_select_masked_disjoint_labels,
        ),
        (
            "logic::check_select_masked_disjoint_wide",
            logic::check_select_masked_disjoint_wide,
        ),
        (
            "logic::check_select_masked_overlapping_wide",
            logic::check_select_masked_overlapping_wide,
        ),
    ];
    let seq: &[Check] = &[
        (
            "seq::check_gate_by_logical_and",
            seq::check_gate_by_logical_and,
        ),
        (
            "seq::check_async_reset_visible_in_active_step",
            seq::check_async_reset_visible_in_active_step,
        ),
        (
            "seq::check_sync_reset_acts_next_step",
            seq::check_sync_reset_acts_next_step,
        ),
        (
            "seq::check_async_reset_x_merges",
            seq::check_async_reset_x_merges,
        ),
        (
            "seq::check_reconvergent_x_stays_x",
            seq::check_reconvergent_x_stays_x,
        ),
        (
            "seq::check_unreset_gold_starts_free",
            seq::check_unreset_gold_starts_free,
        ),
        (
            "seq::check_unreset_impl_is_free",
            seq::check_unreset_impl_is_free,
        ),
        (
            "seq::check_reg_init_sets_initial_value",
            seq::check_reg_init_sets_initial_value,
        ),
        ("seq::check_enable_holds", seq::check_enable_holds),
        (
            "seq::check_choice_of_one_signal_is_a_copy",
            seq::check_choice_of_one_signal_is_a_copy,
        ),
        (
            "seq::check_choice_of_one_signal_refuses_a_z",
            seq::check_choice_of_one_signal_refuses_a_z,
        ),
        (
            "seq::check_label_x_of_a_choice_is_an_unknown_bit",
            seq::check_label_x_of_a_choice_is_an_unknown_bit,
        ),
        (
            "seq::check_clock_none_combinational",
            seq::check_clock_none_combinational,
        ),
        (
            "seq::check_clock_none_with_register",
            seq::check_clock_none_with_register,
        ),
        (
            "seq::check_clock_traced_through_instance_ports",
            seq::check_clock_traced_through_instance_ports,
        ),
        (
            "seq::check_clock_traced_through_identity_assign",
            seq::check_clock_traced_through_identity_assign,
        ),
        (
            "seq::check_clock_read_as_data",
            seq::check_clock_read_as_data,
        ),
        (
            "seq::check_gated_clock_read_as_data",
            seq::check_gated_clock_read_as_data,
        ),
        (
            "seq::check_standard_clock_gate_becomes_enable",
            seq::check_standard_clock_gate_becomes_enable,
        ),
        (
            "seq::check_gate_latch_through_identity_copy",
            seq::check_gate_latch_through_identity_copy,
        ),
        (
            "seq::check_gate_latch_holds_no_state",
            seq::check_gate_latch_holds_no_state,
        ),
        (
            "seq::check_clock_gate_te_opens_gate",
            seq::check_clock_gate_te_opens_gate,
        ),
        (
            "seq::check_x_gate_enable_merges_held_and_next",
            seq::check_x_gate_enable_merges_held_and_next,
        ),
        (
            "seq::check_latch_transparent_high_is_refused",
            seq::check_latch_transparent_high_is_refused,
        ),
        (
            "seq::check_or_form_is_refused",
            seq::check_or_form_is_refused,
        ),
        (
            "seq::check_and_without_latch_is_refused",
            seq::check_and_without_latch_is_refused,
        ),
        (
            "seq::check_gate_on_other_clock_is_refused",
            seq::check_gate_on_other_clock_is_refused,
        ),
        (
            "seq::check_negedge_reg_is_refused",
            seq::check_negedge_reg_is_refused,
        ),
        (
            "seq::check_loop_through_latch_is_refused",
            seq::check_loop_through_latch_is_refused,
        ),
        (
            "seq::check_gate_rule_matches_latch_form_exhaustively",
            seq::check_gate_rule_matches_latch_form_exhaustively,
        ),
        (
            "seq::check_x_label_on_async_reset_output_is_eqv0311",
            seq::check_x_label_on_async_reset_output_is_eqv0311,
        ),
        (
            "seq::check_node_reads_async_reset_output",
            seq::check_node_reads_async_reset_output,
        ),
        (
            "seq::check_async_reset_loop_is_eqv0322",
            seq::check_async_reset_loop_is_eqv0322,
        ),
        (
            "seq::check_sync_reset_needs_the_gate_edge",
            seq::check_sync_reset_needs_the_gate_edge,
        ),
        (
            "seq::check_async_reset_beats_a_closed_gate",
            seq::check_async_reset_beats_a_closed_gate,
        ),
        (
            "seq::check_nested_gates_need_both_enables",
            seq::check_nested_gates_need_both_enables,
        ),
        (
            "seq::check_x_sync_reset_merges",
            seq::check_x_sync_reset_merges,
        ),
        (
            "seq::check_x_latch_gate_enable_merges",
            seq::check_x_latch_gate_enable_merges,
        ),
        (
            "seq::check_gated_clock_across_an_instance_port",
            seq::check_gated_clock_across_an_instance_port,
        ),
        (
            "seq::check_inverted_clock_is_the_other_edge",
            seq::check_inverted_clock_is_the_other_edge,
        ),
        (
            "seq::check_z_on_async_reset_names_the_register",
            seq::check_z_on_async_reset_names_the_register,
        ),
        (
            "seq::check_z_on_register_data",
            seq::check_z_on_register_data,
        ),
        (
            "seq::check_z_on_register_enable",
            seq::check_z_on_register_enable,
        ),
        ("seq::check_z_on_sync_reset", seq::check_z_on_sync_reset),
        ("seq::check_z_on_gate_enable", seq::check_z_on_gate_enable),
        (
            "seq::check_z_on_gate_test_enable",
            seq::check_z_on_gate_test_enable,
        ),
        ("seq::check_z_on_latch_data", seq::check_z_on_latch_data),
        (
            "seq::check_z_source_taints_inputs_and_cell_outputs_not_register_state",
            seq::check_z_source_taints_inputs_and_cell_outputs_not_register_state,
        ),
        (
            "seq::check_z_in_reset_values_and_init",
            seq::check_z_in_reset_values_and_init,
        ),
        (
            "seq::check_z_report_is_capped_with_a_count",
            seq::check_z_report_is_capped_with_a_count,
        ),
        (
            "seq::check_tristate_net_into_a_register_is_eqv0311",
            seq::check_tristate_net_into_a_register_is_eqv0311,
        ),
    ];
    let arith: &[Check] = &[
        (
            "arith::check_add_any_x_all_x_11_4_3",
            panicking!(arith::check_add_any_x_all_x_11_4_3),
        ),
        (
            "arith::check_sub_any_x_all_x_11_4_3",
            panicking!(arith::check_sub_any_x_all_x_11_4_3),
        ),
        (
            "arith::check_neg_any_x_all_x_11_4_3",
            panicking!(arith::check_neg_any_x_all_x_11_4_3),
        ),
        (
            "arith::check_mul_any_x_all_x_11_4_3",
            panicking!(arith::check_mul_any_x_all_x_11_4_3),
        ),
        (
            "arith::check_div_any_x_all_x_11_4_3",
            panicking!(arith::check_div_any_x_all_x_11_4_3),
        ),
        (
            "arith::check_mod_any_x_all_x_11_4_3",
            panicking!(arith::check_mod_any_x_all_x_11_4_3),
        ),
        (
            "arith::check_div_by_zero_all_x_11_4_3",
            panicking!(arith::check_div_by_zero_all_x_11_4_3),
        ),
        (
            "arith::check_relational_unsigned_11_4_4",
            panicking!(arith::check_relational_unsigned_11_4_4),
        ),
        (
            "arith::check_relational_signed_11_4_4",
            panicking!(arith::check_relational_signed_11_4_4),
        ),
        (
            "arith::check_mul_signed_8x8_exhaustive_two_valued",
            panicking!(arith::check_mul_signed_8x8_exhaustive_two_valued),
        ),
        (
            "arith::check_signed_vs_unsigned_literals_11_8_1",
            panicking!(arith::check_signed_vs_unsigned_literals_11_8_1),
        ),
        (
            "arith::check_division_costs",
            panicking!(arith::check_division_costs),
        ),
    ];
    let fuse: &[Check] = &[
        ("fuse::check_fused_sums_of_the_low_bits", |r| {
            fuse::check_fused_sums_of_the_low_bits(r, 500)
        }),
        (
            "fuse::check_low_bits_have_the_narrow_circuit",
            fuse::check_low_bits_have_the_narrow_circuit,
        ),
        (
            "fuse::check_fused_sums_values",
            fuse::check_fused_sums_values,
        ),
        (
            "fuse::check_fused_sums_x_rails_match_the_chain",
            fuse::check_fused_sums_x_rails_match_the_chain,
        ),
        (
            "fuse::check_fused_sums_two_valued_free_bits",
            fuse::check_fused_sums_two_valued_free_bits,
        ),
        (
            "fuse::check_fused_sums_structure_is_pinned",
            fuse::check_fused_sums_structure_is_pinned,
        ),
        (
            "fuse::check_fused_sums_look_through_wiring",
            fuse::check_fused_sums_look_through_wiring,
        ),
        (
            "fuse::check_fused_sums_external_readers_end_a_tree",
            fuse::check_fused_sums_external_readers_end_a_tree,
        ),
        (
            "fuse::check_fused_extension_joins",
            fuse::check_fused_extension_joins,
        ),
        (
            "fuse::check_fused_sums_z_operands_are_refused",
            fuse::check_fused_sums_z_operands_are_refused,
        ),
    ];
    let rails: &[Check] = &[
        ("rails::check_graphs", rails::check_graphs),
        ("rails::check_registers", rails::check_registers),
        ("rails::check_three_state_net", rails::check_three_state_net),
        ("step::check_fills", step::check_fills),
        (
            "step::check_fills_against_none",
            step::check_fills_against_none,
        ),
    ];
    let loops: &[Check] = &[
        (
            "loops::check_a_bit_that_an_arm_changes_is_a_loop",
            loops::check_a_bit_that_an_arm_changes_is_a_loop,
        ),
        (
            "loops::check_a_model_without_a_loop_has_one_value",
            loops::check_a_model_without_a_loop_has_one_value,
        ),
    ];
    let clocks: &[Check] = &[
        (
            "clock_nets::check_a_vector_carries_its_clocks",
            clock_nets::check_a_vector_carries_its_clocks,
        ),
        (
            "clock_nets::check_inverters_and_gates_follow_the_waves",
            clock_nets::check_inverters_and_gates_follow_the_waves,
        ),
        (
            "clock_nets::check_a_gated_pin_and_port_have_a_claim",
            clock_nets::check_a_gated_pin_and_port_have_a_claim,
        ),
        (
            "clock_nets::check_logic_with_known_operands_is_a_wire",
            clock_nets::check_logic_with_known_operands_is_a_wire,
        ),
    ];
    [logic, seq, arith, fuse, rails, loops, clocks].concat()
}

/// Where a mutation is checked.
#[derive(PartialEq, Eq, Debug)]
enum Place {
    Model,
    Mapping,
    /// In a proof or in the replay of a run, by a test of `crates/sc-equiv/tests/`.
    Proof,
}

/// The place of every variant. The match has no wildcard: a new variant does not compile until
/// it is placed here and in one of the two lists below.
fn place(m: Mutation) -> Place {
    match m {
        Mutation::IfOnXTakesElse
        | Mutation::CaseOnXNoMatch
        | Mutation::CondOnXTakesFalse
        | Mutation::CaseOnXDefaultAlwaysReachable
        | Mutation::AndIgnoresDefinite0
        | Mutation::ReconvergentXCancels
        | Mutation::ArithXOnlyLowBits
        | Mutation::RelationalEqualIsX
        | Mutation::ShiftXAmountIsZero
        | Mutation::DynSliceXIndexIsZero
        | Mutation::AsyncResetOnXIgnored
        | Mutation::UnresetGoldStartsZero
        | Mutation::UnresetGoldStartsX
        | Mutation::ClockGateLatchIgnored
        | Mutation::ClockGateTakesOr
        | Mutation::ClockVectorSwapsBits
        | Mutation::ClockInverterDropped
        | Mutation::ClockEnableDropped
        | Mutation::ClockSelectInverted
        | Mutation::HeldEnableOfNow
        | Mutation::GatedLevelReadsHeld
        | Mutation::GatedLevelReadsNext
        | Mutation::ResetXMakesAllX
        | Mutation::TwoStateKeepsX
        | Mutation::TwoStateReadsValueRail
        | Mutation::EqMismatchReadsX
        | Mutation::EqValueSkipsX
        | Mutation::CondOnXIgnoresArms
        | Mutation::FillInsideTheValue
        | Mutation::FillOnDefinedArith
        | Mutation::FuseDropsBorrow
        | Mutation::FuseReversesTerms
        | Mutation::FuseDropsProductRow
        | Mutation::FuseSignBitPositive
        | Mutation::FuseProductXDropped
        | Mutation::FuseShiftedOutBitsMakeX
        | Mutation::FuseTwoSharesFree
        | Mutation::FuseNoLookThrough
        | Mutation::FuseIgnoresExternal
        | Mutation::FuseNarrowsTooFar
        | Mutation::FuseJoinLowerIgnored
        | Mutation::FuseJoinConstOtherExt
        | Mutation::FuseJoinBoundTooLarge
        | Mutation::FuseJoinConstNarrow
        | Mutation::FuseJoinSextFactor
        | Mutation::FoldsAnyArms
        | Mutation::FoldIgnoresLabelX
        | Mutation::LoopIgnoresControl
        | Mutation::LabelXzTaintDropped => Place::Model,
        Mutation::UniqueViolationKeepsOld
        | Mutation::JumpOnXNotTaken
        | Mutation::ConversionReadsZero
        | Mutation::ConversionMakesX
        | Mutation::ViolationReadsZero
        | Mutation::XIndexReadsZero
        | Mutation::FreshReadsX
        | Mutation::InitFillX
        | Mutation::ArrayFillX
        | Mutation::ElemSelectFillX
        | Mutation::RegisterStartsX
        | Mutation::UndrivenFillX
        | Mutation::TwoStateDefinedByType
        | Mutation::CarryReadsType
        | Mutation::StreamKeepsOrder
        | Mutation::StreamCutsFromLeft
        | Mutation::StreamFillsLeft
        | Mutation::IfaceArrayFromRight
        | Mutation::ConversionKeepsDrive
        | Mutation::EdgeIgnoresMember
        | Mutation::BitsOfOneElement
        | Mutation::ChainAppliedInReverse
        | Mutation::TypeQueryReadsValue
        | Mutation::ResetReadsUndriven
        | Mutation::ResetFollowsInput
        | Mutation::ResetReadsOneInstance
        | Mutation::CoverIgnoresExtension
        | Mutation::ParameterXReadsZero
        | Mutation::CallDropsWrites
        | Mutation::MergesAnyConstant
        | Mutation::LastBlockWins => Place::Mapping,
        Mutation::MadeClockValueUnchecked
        | Mutation::MadeClockMayBeX
        | Mutation::MadeClockPortsIgnored
        | Mutation::MadeClockSharedUnpaired
        | Mutation::MadeClockEdgesFree
        | Mutation::MadeClockOneOrder => Place::Proof,
    }
}

/// Model-level mutations, each with the check that must fail under it (one of possibly several
/// that fail).
const MODEL_LEVEL: &[(Mutation, &str)] = &[
    (
        Mutation::ClockVectorSwapsBits,
        "clock_nets::check_a_vector_carries_its_clocks",
    ),
    (
        Mutation::ClockInverterDropped,
        "clock_nets::check_inverters_and_gates_follow_the_waves",
    ),
    (
        Mutation::ClockEnableDropped,
        "clock_nets::check_a_gated_pin_and_port_have_a_claim",
    ),
    (
        Mutation::GatedLevelReadsHeld,
        "seq::check_gated_clock_read_as_data",
    ),
    (
        Mutation::GatedLevelReadsNext,
        "seq::check_gated_clock_read_as_data",
    ),
    (
        Mutation::HeldEnableOfNow,
        "clock_nets::check_inverters_and_gates_follow_the_waves",
    ),
    (
        Mutation::ClockSelectInverted,
        "clock_nets::check_logic_with_known_operands_is_a_wire",
    ),
    (Mutation::ClockGateTakesOr, "seq::check_gate_by_logical_and"),
    (
        Mutation::LoopIgnoresControl,
        "loops::check_a_model_without_a_loop_has_one_value",
    ),
    (Mutation::FuseDropsBorrow, "fuse::check_fused_sums_values"),
    (
        Mutation::FoldsAnyArms,
        "seq::check_async_reset_visible_in_active_step",
    ),
    (
        Mutation::FoldIgnoresLabelX,
        "seq::check_label_x_of_a_choice_is_an_unknown_bit",
    ),
    (
        Mutation::FuseJoinLowerIgnored,
        "fuse::check_fused_extension_joins",
    ),
    (
        Mutation::FuseJoinConstOtherExt,
        "fuse::check_fused_extension_joins",
    ),
    (
        Mutation::FuseJoinBoundTooLarge,
        "fuse::check_fused_extension_joins",
    ),
    (
        Mutation::FuseJoinConstNarrow,
        "fuse::check_fused_extension_joins",
    ),
    (
        Mutation::FuseJoinSextFactor,
        "fuse::check_fused_extension_joins",
    ),
    (
        Mutation::FuseNarrowsTooFar,
        "fuse::check_fused_sums_of_the_low_bits",
    ),
    (
        Mutation::FuseReversesTerms,
        "fuse::check_fused_sums_structure_is_pinned",
    ),
    (
        Mutation::FuseDropsProductRow,
        "fuse::check_fused_sums_values",
    ),
    (
        Mutation::FuseSignBitPositive,
        "fuse::check_fused_sums_values",
    ),
    (
        Mutation::FuseProductXDropped,
        "fuse::check_fused_sums_x_rails_match_the_chain",
    ),
    (
        Mutation::FuseShiftedOutBitsMakeX,
        "fuse::check_fused_sums_x_rails_match_the_chain",
    ),
    (
        Mutation::FuseTwoSharesFree,
        "fuse::check_fused_sums_two_valued_free_bits",
    ),
    (
        Mutation::FuseNoLookThrough,
        "fuse::check_fused_sums_look_through_wiring",
    ),
    (
        Mutation::FuseIgnoresExternal,
        "fuse::check_fused_sums_external_readers_end_a_tree",
    ),
    (
        Mutation::IfOnXTakesElse,
        "logic::check_if_form_merges_like_cond",
    ),
    (
        Mutation::CaseOnXNoMatch,
        "logic::check_select_x_selector_merges_matching_items",
    ),
    (
        Mutation::CondOnXTakesFalse,
        "logic::check_cond_x_condition_merges_arms",
    ),
    (
        Mutation::CaseOnXDefaultAlwaysReachable,
        "logic::check_select_default_reachable_only_if_uncovered",
    ),
    (Mutation::AndIgnoresDefinite0, "logic::check_and"),
    (
        Mutation::ReconvergentXCancels,
        "seq::check_reconvergent_x_stays_x",
    ),
    (
        Mutation::ArithXOnlyLowBits,
        "arith::check_add_any_x_all_x_11_4_3",
    ),
    (
        Mutation::RelationalEqualIsX,
        "arith::check_relational_unsigned_11_4_4",
    ),
    (Mutation::ShiftXAmountIsZero, "logic::check_shift_x_amount"),
    (
        Mutation::DynSliceXIndexIsZero,
        "logic::check_select_x_index",
    ),
    (
        Mutation::AsyncResetOnXIgnored,
        "seq::check_async_reset_x_merges",
    ),
    (
        Mutation::UnresetGoldStartsZero,
        "seq::check_unreset_gold_starts_free",
    ),
    (
        Mutation::UnresetGoldStartsX,
        "seq::check_unreset_gold_starts_free",
    ),
    (
        Mutation::ClockGateLatchIgnored,
        "seq::check_and_without_latch_is_refused",
    ),
    (Mutation::ResetXMakesAllX, "seq::check_enable_holds"),
    (
        Mutation::LabelXzTaintDropped,
        "seq::check_x_label_on_async_reset_output_is_eqv0311",
    ),
    (Mutation::TwoStateKeepsX, "logic::check_two_state"),
    (Mutation::TwoStateReadsValueRail, "logic::check_two_state"),
    (Mutation::EqMismatchReadsX, "logic::check_eq"),
    (Mutation::EqValueSkipsX, "logic::check_eq"),
    (Mutation::CondOnXIgnoresArms, "rails::check_registers"),
    (Mutation::FillInsideTheValue, "step::check_fills"),
    (
        Mutation::FillOnDefinedArith,
        "step::check_fills_against_none",
    ),
];

/// Proof-level mutations, each with the test of `crates/sc-equiv/tests/` that catches it.
const PROOF_LEVEL: &[(Mutation, &str)] = &[
    (
        Mutation::MadeClockValueUnchecked,
        "mutation_made_clock_value_unchecked_is_caught",
    ),
    (
        Mutation::MadeClockMayBeX,
        "mutation_made_clock_may_be_x_is_caught",
    ),
    (
        Mutation::MadeClockPortsIgnored,
        "mutation_made_clock_ports_ignored_is_caught",
    ),
    (
        Mutation::MadeClockSharedUnpaired,
        "mutation_made_clock_shared_unpaired_is_caught",
    ),
    (
        Mutation::MadeClockEdgesFree,
        "mutation_made_clock_edges_free_is_caught",
    ),
    (
        Mutation::MadeClockOneOrder,
        "mutation_made_clock_one_order_is_caught",
    ),
];

/// Mapping-level mutations, each with the test of `crates/sc-equiv-rtl/tests/` that catches it.
const MAPPING_LEVEL: &[(Mutation, &str)] = &[
    (
        Mutation::UniqueViolationKeepsOld,
        "mutation_unique_violation_keeps_old_is_caught",
    ),
    (
        Mutation::JumpOnXNotTaken,
        "mutation_jump_on_x_not_taken_is_caught",
    ),
    (
        Mutation::ConversionReadsZero,
        "mutation_conversion_reads_zero_is_caught",
    ),
    (
        Mutation::ConversionMakesX,
        "mutation_conversion_makes_x_is_caught",
    ),
    (
        Mutation::ViolationReadsZero,
        "mutation_violation_reads_zero_is_caught",
    ),
    (
        Mutation::XIndexReadsZero,
        "mutation_x_index_reads_zero_is_caught",
    ),
    (Mutation::FreshReadsX, "mutation_fresh_reads_x_is_caught"),
    (Mutation::InitFillX, "mutation_init_fill_x_is_caught"),
    (Mutation::ArrayFillX, "mutation_array_fill_x_is_caught"),
    (
        Mutation::ElemSelectFillX,
        "mutation_elem_select_fill_x_is_caught",
    ),
    (
        Mutation::RegisterStartsX,
        "mutation_register_starts_x_is_caught",
    ),
    (
        Mutation::UndrivenFillX,
        "mutation_undriven_fill_x_is_caught",
    ),
    (
        Mutation::TwoStateDefinedByType,
        "mutation_two_state_defined_by_type_is_caught",
    ),
    (
        Mutation::CarryReadsType,
        "mutation_carry_reads_type_is_caught",
    ),
    (
        Mutation::StreamKeepsOrder,
        "mutation_stream_keeps_order_is_caught",
    ),
    (
        Mutation::StreamCutsFromLeft,
        "mutation_stream_cuts_from_left_is_caught",
    ),
    (
        Mutation::StreamFillsLeft,
        "mutation_stream_fills_left_is_caught",
    ),
    (
        Mutation::IfaceArrayFromRight,
        "mutation_iface_array_from_right_is_caught",
    ),
    (
        Mutation::ConversionKeepsDrive,
        "mutation_conversion_keeps_drive_is_caught",
    ),
    (
        Mutation::EdgeIgnoresMember,
        "mutation_edge_ignores_member_is_caught",
    ),
    (
        Mutation::BitsOfOneElement,
        "mutation_bits_of_one_element_is_caught",
    ),
    (
        Mutation::ChainAppliedInReverse,
        "mutation_chain_applied_in_reverse_is_caught",
    ),
    (
        Mutation::TypeQueryReadsValue,
        "mutation_type_query_reads_value_is_caught",
    ),
    (
        Mutation::ResetReadsUndriven,
        "mutation_reset_reads_undriven_is_caught",
    ),
    (
        Mutation::ResetFollowsInput,
        "mutation_reset_follows_input_is_caught",
    ),
    (
        Mutation::ResetReadsOneInstance,
        "mutation_reset_reads_one_instance_is_caught",
    ),
    (
        Mutation::CoverIgnoresExtension,
        "mutation_cover_ignores_extension_is_caught",
    ),
    (
        Mutation::ParameterXReadsZero,
        "mutation_parameter_x_reads_zero_is_caught",
    ),
    (
        Mutation::CallDropsWrites,
        "mutation_call_drops_writes_is_caught",
    ),
    (
        Mutation::MergesAnyConstant,
        "mutation_merges_any_constant_is_caught",
    ),
    (
        Mutation::LastBlockWins,
        "mutation_last_block_wins_is_caught",
    ),
];

/// Requires that the check of the table fails under one mutation.
fn caught(m: Mutation) {
    let Some((_, named)) = MODEL_LEVEL.iter().find(|(x, _)| *x == m) else {
        panic!("{m:?} is not in MODEL_LEVEL");
    };
    let rules = Rules::mutated(m);
    let checks = all_checks();
    let Some((_, check)) = checks.iter().find(|(n, _)| n == named) else {
        panic!("{m:?} names the unknown check {named}");
    };
    if check(&rules).is_err() {
        return;
    }
    // The named check passed: say which checks do fail, to help the fix.
    let bad: Vec<&str> = checks
        .iter()
        .filter(|(_, f)| f(&rules).is_err())
        .map(|(n, _)| *n)
        .collect();
    panic!("{m:?} does not fail {named}; fails {bad:?}");
}

/// One test per model-level mutation, so that nextest runs them in parallel.
macro_rules! model_mutation_tests {
    ($($test:ident => $m:expr),* $(,)?) => {
        $(
            #[test]
            fn $test() {
                caught($m);
            }
        )*

        /// The tests above, by mutation name.
        const MODEL_TESTS: &[(&str, &str)] = &[$((stringify!($test), stringify!($m))),*];
    };
}

model_mutation_tests! {
    model_mutation_loop_ignores_control_is_caught => Mutation::LoopIgnoresControl,
    model_mutation_if_on_x_takes_else_is_caught => Mutation::IfOnXTakesElse,
    model_mutation_case_on_x_no_match_is_caught => Mutation::CaseOnXNoMatch,
    model_mutation_cond_on_x_takes_false_is_caught => Mutation::CondOnXTakesFalse,
    model_mutation_case_on_x_default_always_reachable_is_caught => Mutation::CaseOnXDefaultAlwaysReachable,
    model_mutation_and_ignores_definite0_is_caught => Mutation::AndIgnoresDefinite0,
    model_mutation_reconvergent_x_cancels_is_caught => Mutation::ReconvergentXCancels,
    model_mutation_arith_x_only_low_bits_is_caught => Mutation::ArithXOnlyLowBits,
    model_mutation_relational_equal_is_x_is_caught => Mutation::RelationalEqualIsX,
    model_mutation_shift_x_amount_is_zero_is_caught => Mutation::ShiftXAmountIsZero,
    model_mutation_dyn_slice_x_index_is_zero_is_caught => Mutation::DynSliceXIndexIsZero,
    model_mutation_async_reset_on_x_ignored_is_caught => Mutation::AsyncResetOnXIgnored,
    model_mutation_unreset_gold_starts_zero_is_caught => Mutation::UnresetGoldStartsZero,
    model_mutation_unreset_gold_starts_x_is_caught => Mutation::UnresetGoldStartsX,
    model_mutation_clock_vector_swaps_bits_is_caught => Mutation::ClockVectorSwapsBits,
    model_mutation_clock_inverter_dropped_is_caught => Mutation::ClockInverterDropped,
    model_mutation_clock_enable_dropped_is_caught => Mutation::ClockEnableDropped,
    model_mutation_gated_level_reads_held_is_caught => Mutation::GatedLevelReadsHeld,
    model_mutation_gated_level_reads_next_is_caught => Mutation::GatedLevelReadsNext,
    model_mutation_held_enable_of_now_is_caught => Mutation::HeldEnableOfNow,
    model_mutation_clock_select_inverted_is_caught => Mutation::ClockSelectInverted,
    model_mutation_clock_gate_takes_or_is_caught => Mutation::ClockGateTakesOr,
    model_mutation_clock_gate_latch_ignored_is_caught => Mutation::ClockGateLatchIgnored,
    model_mutation_reset_x_makes_all_x_is_caught => Mutation::ResetXMakesAllX,
    model_mutation_label_xz_taint_dropped_is_caught => Mutation::LabelXzTaintDropped,
    model_mutation_two_state_keeps_x_is_caught => Mutation::TwoStateKeepsX,
    model_mutation_two_state_reads_value_rail_is_caught => Mutation::TwoStateReadsValueRail,
    model_mutation_eq_mismatch_reads_x_is_caught => Mutation::EqMismatchReadsX,
    model_mutation_eq_value_skips_x_is_caught => Mutation::EqValueSkipsX,
    model_mutation_cond_on_x_ignores_arms_is_caught => Mutation::CondOnXIgnoresArms,
    model_mutation_fill_inside_the_value_is_caught => Mutation::FillInsideTheValue,
    model_mutation_fill_on_defined_arith_is_caught => Mutation::FillOnDefinedArith,
    model_mutation_fuse_drops_borrow_is_caught => Mutation::FuseDropsBorrow,
    model_mutation_fuse_reverses_terms_is_caught => Mutation::FuseReversesTerms,
    model_mutation_fuse_drops_product_row_is_caught => Mutation::FuseDropsProductRow,
    model_mutation_fuse_sign_bit_positive_is_caught => Mutation::FuseSignBitPositive,
    model_mutation_fuse_product_x_dropped_is_caught => Mutation::FuseProductXDropped,
    model_mutation_fuse_shifted_out_bits_make_x_is_caught => Mutation::FuseShiftedOutBitsMakeX,
    model_mutation_fuse_two_shares_free_is_caught => Mutation::FuseTwoSharesFree,
    model_mutation_fuse_no_look_through_is_caught => Mutation::FuseNoLookThrough,
    model_mutation_fuse_ignores_external_is_caught => Mutation::FuseIgnoresExternal,
    model_mutation_fuse_narrows_too_far_is_caught => Mutation::FuseNarrowsTooFar,
    model_mutation_fuse_join_lower_ignored_is_caught => Mutation::FuseJoinLowerIgnored,
    model_mutation_fuse_join_const_other_ext_is_caught => Mutation::FuseJoinConstOtherExt,
    model_mutation_fuse_join_bound_too_large_is_caught => Mutation::FuseJoinBoundTooLarge,
    model_mutation_fuse_join_const_narrow_is_caught => Mutation::FuseJoinConstNarrow,
    model_mutation_fuse_join_sext_factor_is_caught => Mutation::FuseJoinSextFactor,
    model_mutation_folds_any_arms_is_caught => Mutation::FoldsAnyArms,
    model_mutation_fold_ignores_label_x_is_caught => Mutation::FoldIgnoresLabelX,
}

/// The table and the tests above agree: every model-level mutation has a test, and only those.
#[test]
fn every_model_mutation_has_a_test() {
    assert_eq!(MODEL_TESTS.len(), MODEL_LEVEL.len());
    for (m, _) in MODEL_LEVEL {
        let name = format!("Mutation::{m:?}");
        assert!(
            MODEL_TESTS.iter().any(|(_, t)| *t == name),
            "{name} has no mutation test"
        );
    }
}

#[test]
fn mutation_if_on_x_takes_else_is_caught() {
    let r = Rules::mutated(Mutation::IfOnXTakesElse);
    let e = logic::check_if_form_merges_like_cond(&r).unwrap_err();
    assert!(e.contains("the clause gives x"), "{e}");
    // The exact rules pass the same check.
    assert_eq!(
        logic::check_if_form_merges_like_cond(&Rules::exact()),
        Ok(())
    );
}

/// The four faults of the two rails also show in random graphs, and the one that conditionals
/// and registers share fails the check of the conditional too.
#[test]
fn mutations_of_the_rails_are_caught_in_graphs() {
    for m in [
        Mutation::TwoStateReadsValueRail,
        Mutation::EqMismatchReadsX,
        Mutation::EqValueSkipsX,
        Mutation::CondOnXIgnoresArms,
    ] {
        let e = rails::check_graphs(&Rules::mutated(m)).unwrap_err();
        assert!(e.contains("has the rails"), "{m:?}: {e}");
    }
    let r = Rules::mutated(Mutation::CondOnXIgnoresArms);
    let e = logic::check_cond_x_condition_merges_arms(&r).unwrap_err();
    assert!(e.contains("the clause gives x"), "{e}");
}

/// The variants of `enum Mutation`, read from its source.
fn declared_variants() -> Vec<String> {
    let src = include_str!("../../src/rules.rs");
    let start = src.find("pub enum Mutation {").expect("enum Mutation");
    let body = &src[start + "pub enum Mutation {".len()..];
    let end = body.find("\n}").expect("end of enum");
    let mut out = Vec::new();
    for line in body[..end].lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with("///") || t.starts_with("#[") {
            continue;
        }
        // Anything else must be a variant `Name,`; a line that is not is not guessed at.
        let name = t
            .strip_suffix(',')
            .filter(|n| !n.is_empty() && n.chars().all(char::is_alphanumeric));
        let Some(name) = name else {
            panic!("cannot read the line of enum Mutation: {line:?}");
        };
        out.push(name.to_owned());
    }
    out
}

#[test]
fn every_mutation_is_in_exactly_one_list() {
    let model: Vec<String> = MODEL_LEVEL.iter().map(|(m, _)| format!("{m:?}")).collect();
    let mapping: Vec<String> = MAPPING_LEVEL
        .iter()
        .map(|(m, _)| format!("{m:?}"))
        .collect();
    let proof: Vec<String> = PROOF_LEVEL.iter().map(|(m, _)| format!("{m:?}")).collect();
    let declared = declared_variants();
    assert_eq!(declared.len(), 86, "the variants read: {declared:?}");
    for v in &declared {
        let all = model.iter().chain(&mapping).chain(&proof);
        let n = all.filter(|x| *x == v).count();
        assert_eq!(n, 1, "{v} is in {n} lists");
    }
    assert_eq!(
        model.len() + mapping.len() + proof.len(),
        declared.len(),
        "a list names a non-variant"
    );
    for (m, _) in MODEL_LEVEL {
        assert_eq!(place(*m), Place::Model, "{m:?}");
    }
    for (m, _) in MAPPING_LEVEL {
        assert_eq!(place(*m), Place::Mapping, "{m:?}");
    }
    for (m, _) in PROOF_LEVEL {
        assert_eq!(place(*m), Place::Proof, "{m:?}");
    }
}

#[test]
fn the_named_checks_exist() {
    let names: Vec<&str> = all_checks().into_iter().map(|(n, _)| n).collect();
    for (m, named) in MODEL_LEVEL {
        assert!(
            names.contains(named),
            "{m:?} names the unknown check {named}"
        );
    }
}

/// Every `pub fn check_*` of the rule files is run by `all_checks`, so a new rule check cannot
/// be left out of the mutation run.
#[test]
fn every_rule_check_is_run() {
    let ran: Vec<&str> = all_checks().into_iter().map(|(n, _)| n).collect();
    for (family, src) in [
        ("logic", include_str!("rules/logic.rs")),
        ("seq", include_str!("rules/seq.rs")),
        ("arith", include_str!("rules/arith.rs")),
        ("fuse", include_str!("rules/fuse.rs")),
        ("rails", include_str!("rules/rails.rs")),
        ("clock_nets", include_str!("rules/clock_nets.rs")),
    ] {
        for line in src.lines() {
            let t = line.trim_start();
            let Some(at) = t.find("fn check_") else {
                continue;
            };
            // `pub fn`, `pub(crate) fn`, `pub(super) fn` and the indented forms; private helpers are not checks.
            let prefix = t[..at].trim();
            if !prefix.starts_with("pub") {
                continue;
            }
            let name = t[at + "fn check_".len()..]
                .split(['(', '<'])
                .next()
                .unwrap_or("");
            if family == "arith" && name == "gate_counts" {
                continue;
            }
            let full = format!("{family}::check_{name}");
            assert!(ran.contains(&full.as_str()), "{full} is not in all_checks");
        }
    }
}

/// Every mapping-level mutation has its test in `crates/sc-equiv-rtl/tests/it/` and every proof-level one in
/// `crates/sc-equiv/tests/it/`, and the rule set of the mutation carries it there.
#[test]
fn every_other_mutation_has_its_test() {
    for (of, level) in [("sc-equiv-rtl", MAPPING_LEVEL), ("sc-equiv", PROOF_LEVEL)] {
        let dir = std::path::Path::new(crate::manifest_dir()).join(format!("../{of}/tests/it"));
        let mut sources = String::new();
        for entry in std::fs::read_dir(&dir).expect("the tests of the crate") {
            let path = entry.expect("entry").path();
            if path.extension().is_some_and(|e| e == "rs") {
                sources.push_str(&std::fs::read_to_string(&path).expect("test source"));
            }
        }
        for (m, test) in level {
            assert!(
                sources.contains(&format!("fn {test}()")),
                "{m:?} names the test {test}, which crates/{of}/tests/it/ does not define"
            );
            assert_eq!(Rules::mutated(*m).mutation(), Some(*m));
        }
    }
}

/// A default that is merged for every x selector shows in a full case too.
#[test]
fn a_default_that_is_always_reachable_is_not_free() {
    let rules = Rules::mutated(Mutation::CaseOnXDefaultAlwaysReachable);
    let e = logic::check_select_full_labels_leave_the_default_free(&rules).unwrap_err();
    assert!(e.contains("with the default"), "{e}");
}
