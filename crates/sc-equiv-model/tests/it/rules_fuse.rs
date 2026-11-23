//! Fused sums (`blast::fuse`): the named tests of the checks in `rules/fuse.rs` with the exact
//! rules, and the long runs that the mutation controls do not repeat. The mutation controls of
//! the builder are in `mutations.rs`.

#![allow(clippy::unwrap_used, reason = "test code")]

use crate::rules;

use rules::fuse::*;
use sc_equiv_model::rules::Rules;

#[test]
fn values_equal_the_chain_and_the_arithmetic_to_4_bits_and_random_to_64() {
    check_fused_sums_values(&Rules::exact()).unwrap();
}

#[test]
fn x_rails_equal_the_chain() {
    check_fused_sums_x_rails_match_the_chain(&Rules::exact()).unwrap();
}

#[test]
fn two_valued_result_bits_are_free_inputs_when_x() {
    check_fused_sums_two_valued_free_bits(&Rules::exact()).unwrap();
}

#[test]
fn the_structure_is_the_pinned_one() {
    check_fused_sums_structure_is_pinned(&Rules::exact()).unwrap();
}

#[test]
fn wiring_that_changes_nothing_is_looked_through() {
    check_fused_sums_look_through_wiring(&Rules::exact()).unwrap();
}

#[test]
fn a_signal_read_outside_the_nodes_ends_a_tree() {
    check_fused_sums_external_readers_end_a_tree(&Rules::exact()).unwrap();
}

#[test]
fn every_input_to_8_bits_for_every_shape() {
    let rules = Rules::exact();
    let mut n = 0;
    for w in 2..=8 {
        for case in cases(w) {
            values_of_case(&case, w, &rules, true, 0).unwrap();
            n += 1;
        }
    }
    assert!(n > 100, "{n} cases");
}

#[test]
fn random_patterns_to_64_bits_for_every_shape() {
    let rules = Rules::exact();
    for w in [9, 12, 17, 24, 31, 32, 33, 40, 48, 63, 64] {
        for case in cases(w) {
            values_of_case(&case, w, &rules, false, 100).unwrap();
        }
    }
}

#[test]
fn fusing_off_is_the_chain() {
    // With the switch off a three-term sum is two adders: a different circuit, the same value.
    let all = cases(8);
    let case = all.iter().find(|c| c.name == "a+b+c").unwrap();
    let on = fingerprint(&build(
        case,
        &Rules::exact(),
        sc_equiv_model::blast::Encoding::Two,
        false,
    ));
    let off = fingerprint(&build(
        case,
        &Rules::exact().with_fuse_sums(false),
        sc_equiv_model::blast::Encoding::Two,
        false,
    ));
    assert_ne!(on, off);
    values_of_case(case, 8, &Rules::exact().with_fuse_sums(false), true, 0).unwrap();
}
