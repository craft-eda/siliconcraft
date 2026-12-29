//! The per-rule tests of registers, resets and clock gates, one per check of `rules/seq.rs`,
//! each with the exact rules, and the control tests that show the checks can fail.

use crate::rules;

use rules::{clock_nets, loops, seq};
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

rule_tests! {
    a_vector_carries_its_clocks => clock_nets::check_a_vector_carries_its_clocks,
    inverters_and_gates_follow_the_waves => clock_nets::check_inverters_and_gates_follow_the_waves,
    logic_with_known_operands_is_a_wire => clock_nets::check_logic_with_known_operands_is_a_wire,
    a_gated_pin_and_port_have_a_claim => clock_nets::check_a_gated_pin_and_port_have_a_claim,
    a_bit_that_every_arm_keeps_is_no_loop => loops::check_a_bit_that_every_arm_keeps_is_no_loop,
    a_bit_that_an_arm_changes_is_a_loop => loops::check_a_bit_that_an_arm_changes_is_a_loop,
    a_ring_of_choices_of_one_value_is_a_loop => loops::check_a_ring_of_choices_of_one_value_is_a_loop,
    a_model_without_a_loop_has_one_value => loops::check_a_model_without_a_loop_has_one_value,
    choice_of_one_signal_is_a_copy => seq::check_choice_of_one_signal_is_a_copy,
    choice_of_one_signal_refuses_a_z => seq::check_choice_of_one_signal_refuses_a_z,
    label_x_of_a_choice_is_an_unknown_bit => seq::check_label_x_of_a_choice_is_an_unknown_bit,
    gate_by_logical_and => seq::check_gate_by_logical_and,
    async_reset_visible_in_active_step => seq::check_async_reset_visible_in_active_step,
    sync_reset_acts_next_step => seq::check_sync_reset_acts_next_step,
    async_reset_x_merges_reset_and_held => seq::check_async_reset_x_merges,
    unreset_gold_starts_free => seq::check_unreset_gold_starts_free,
    reconvergent_x_stays_x_11_4_8 => seq::check_reconvergent_x_stays_x,
    unreset_impl_is_free => seq::check_unreset_impl_is_free,
    reg_init_sets_initial_value_dual_and_two => seq::check_reg_init_sets_initial_value,
    enable_holds => seq::check_enable_holds,
    clock_none_combinational => seq::check_clock_none_combinational,
    clock_none_with_register_is_eqv0315 => seq::check_clock_none_with_register,
    clock_traced_through_instance_ports => seq::check_clock_traced_through_instance_ports,
    clock_traced_through_identity_assign => seq::check_clock_traced_through_identity_assign,
    x_gate_enable_merges_held_and_next => seq::check_x_gate_enable_merges_held_and_next,
    clock_read_as_data_is_a_level => seq::check_clock_read_as_data,
    gated_clock_read_as_data_shows_its_latch => seq::check_gated_clock_read_as_data,
    standard_clock_gate_becomes_enable => seq::check_standard_clock_gate_becomes_enable,
    gate_latch_through_identity_copy => seq::check_gate_latch_through_identity_copy,
    gate_latch_holds_no_state => seq::check_gate_latch_holds_no_state,
    x_label_on_async_reset_output_is_eqv0311 => seq::check_x_label_on_async_reset_output_is_eqv0311,
    node_reads_async_reset_output => seq::check_node_reads_async_reset_output,
    async_reset_loop_is_eqv0322 => seq::check_async_reset_loop_is_eqv0322,
    sync_reset_needs_the_gate_edge => seq::check_sync_reset_needs_the_gate_edge,
    async_reset_beats_a_closed_gate => seq::check_async_reset_beats_a_closed_gate,
    nested_gates_need_both_enables => seq::check_nested_gates_need_both_enables,
    x_sync_reset_merges => seq::check_x_sync_reset_merges,
    x_latch_gate_enable_merges => seq::check_x_latch_gate_enable_merges,
    gated_clock_across_an_instance_port => seq::check_gated_clock_across_an_instance_port,
    inverted_clock_is_the_other_edge => seq::check_inverted_clock_is_the_other_edge,
    clock_gate_te_opens_gate => seq::check_clock_gate_te_opens_gate,
    latch_transparent_high_is_refused => seq::check_latch_transparent_high_is_refused,
    or_form_is_refused => seq::check_or_form_is_refused,
    and_without_latch_is_refused => seq::check_and_without_latch_is_refused,
    gate_on_other_clock_is_refused => seq::check_gate_on_other_clock_is_refused,
    negedge_reg_is_refused => seq::check_negedge_reg_is_refused,
    loop_through_latch_is_refused => seq::check_loop_through_latch_is_refused,
    z_on_async_reset_names_the_register => seq::check_z_on_async_reset_names_the_register,
    z_on_register_data => seq::check_z_on_register_data,
    z_on_register_enable => seq::check_z_on_register_enable,
    z_on_sync_reset => seq::check_z_on_sync_reset,
    z_on_gate_enable => seq::check_z_on_gate_enable,
    z_on_gate_test_enable => seq::check_z_on_gate_test_enable,
    z_on_latch_data => seq::check_z_on_latch_data,
    z_source_taints_inputs_and_cell_outputs_not_register_state => seq::check_z_source_taints_inputs_and_cell_outputs_not_register_state,
    z_in_reset_values_and_init => seq::check_z_in_reset_values_and_init,
    z_report_is_capped_with_a_count => seq::check_z_report_is_capped_with_a_count,
    tristate_net_into_a_register_is_eqv0311 => seq::check_tristate_net_into_a_register_is_eqv0311,
    gate_rule_matches_latch_form_exhaustively => seq::check_gate_rule_matches_latch_form_exhaustively,
}

/// The checks must fail under a seeded fault.
#[cfg(feature = "mutation-controls")]
mod mutation {
    #![allow(clippy::unwrap_used, reason = "test helper")]

    use super::seq;
    use sc_equiv_model::rules::{Mutation, Rules};

    fn fails(m: Mutation, check: fn(&Rules) -> Result<(), String>, needle: &str) {
        let e = check(&Rules::mutated(m)).unwrap_err();
        assert!(e.contains(needle), "{e}");
    }

    #[test]
    fn unreset_gold_starts_zero_is_caught() {
        fails(
            Mutation::UnresetGoldStartsZero,
            seq::check_unreset_gold_starts_free,
            "free start",
        );
    }

    // More x than the rule.
    #[test]
    fn unreset_gold_starts_x_is_caught() {
        fails(
            Mutation::UnresetGoldStartsX,
            seq::check_unreset_gold_starts_free,
            "free start",
        );
    }

    #[test]
    fn async_reset_on_x_ignored_is_caught() {
        fails(
            Mutation::AsyncResetOnXIgnored,
            seq::check_async_reset_x_merges,
            "the clause gives",
        );
    }

    // More x than the clause: the merge keeps the bits where both values agree.
    #[test]
    fn reset_x_makes_all_x_is_caught() {
        fails(
            Mutation::ResetXMakesAllX,
            seq::check_async_reset_x_merges,
            "the clause gives",
        );
        fails(
            Mutation::ResetXMakesAllX,
            seq::check_enable_holds,
            "the clause gives",
        );
    }

    // The visible output of an asynchronous reset is a conditional: an x reset that takes the
    // else branch there is caught by the same check, through the output path only.
    #[test]
    fn cond_on_x_takes_false_on_the_async_reset_output_is_caught() {
        fails(
            Mutation::CondOnXTakesFalse,
            seq::check_async_reset_x_merges,
            "the clause gives",
        );
    }

    #[test]
    fn reconvergent_x_cancels_is_caught() {
        fails(
            Mutation::ReconvergentXCancels,
            seq::check_reconvergent_x_stays_x,
            "the clause gives",
        );
    }

    #[test]
    fn label_xz_taint_dropped_is_caught() {
        fails(
            Mutation::LabelXzTaintDropped,
            seq::check_x_label_on_async_reset_output_is_eqv0311,
            "expected EQV0311",
        );
    }

    #[test]
    fn clock_gate_latch_ignored_is_caught() {
        fails(
            Mutation::ClockGateLatchIgnored,
            seq::check_and_without_latch_is_refused,
            "expected EQV0318",
        );
    }
}
