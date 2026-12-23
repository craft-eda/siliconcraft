//! The tests of the two rails of gold, one per check of `rules/rails.rs`, with the exact rules.

use crate::rules::rails;
use sc_equiv_model::rules::Rules;

#[test]
fn random_graphs_keep_both_rails() {
    assert_eq!(rails::check_graphs(&Rules::exact()), Ok(()));
}

#[test]
fn the_rail_of_the_known_bits_keeps_every_defined_bit() {
    assert_eq!(rails::check_known_bits(&Rules::exact()), Ok(()));
}

#[test]
fn registers_and_clock_gates_keep_both_rails() {
    assert_eq!(rails::check_registers(&Rules::exact()), Ok(()));
}

#[test]
fn a_three_state_net_keeps_both_rails() {
    assert_eq!(rails::check_three_state_net(&Rules::exact()), Ok(()));
}
