//! The boundary pins of the inline: the diagnostics of the search for the port bits that a
//! constraint names and of the choice of their buffer.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_bit::{BModuleId, BitIr};
use sc_synth::MatchLib;
use sc_synth::inline::{find_pins, inout_warnings, pin_buffer, plan_flat};

/// `leaf(a)` with the output `y = a` and the `inout` port `io`; `top(x)` holds `u`, `o = u.y`.
fn design() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_output(leaf, "y", 0, a).unwrap();
    ir.add_inout(leaf, "io", 0).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, u) = ir.inst(top, leaf, "u", &[x]).unwrap();
    ir.add_output(top, "o", 0, u[0]).unwrap();
    (ir, top)
}

fn patterns(p: &[&str]) -> Vec<String> {
    p.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn a_pattern_that_matches_an_inout_bit_is_a_warning_that_names_the_pin() {
    let (ir, top) = design();
    let plan = plan_flat(&ir, top, &[], &[], None).unwrap();
    let found = find_pins(&plan, &patterns(&["u/io", "u/y"]), 1 << 20).unwrap();
    assert_eq!(found.picks.len(), 1);
    let warnings = inout_warnings(&plan, &found);
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert_eq!(warnings[0].code().as_str(), "SYN1014");
    assert_eq!(
        warnings[0].message,
        "the pin u/io of a constraint is an `inout` port bit: no buffer can keep it"
    );
}

#[test]
fn a_library_without_a_usable_buffer_is_syn1015() {
    let e = pin_buffer(&MatchLib::cellless()).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1015");
    assert_eq!(
        e.message,
        "a constraint names pins of a hierarchy, and the library has no usable buffer to keep them"
    );
}

#[test]
fn matching_over_the_budget_is_syn1019_and_within_it_is_not() {
    let (ir, top) = design();
    let plan = plan_flat(&ir, top, &[], &[], None).unwrap();
    let pats = patterns(&["u/*", "w/*"]);
    let e = find_pins(&plan, &pats, 1)
        .err()
        .expect("one step is too few");
    assert_eq!(e.code().as_str(), "SYN1019");
    assert_eq!(
        e.message,
        "matching 2 pin patterns against the ports of the scopes took more than the budget of 1 steps"
    );
    let found = find_pins(&plan, &pats, sc_synth::inline::PIN_MATCH_STEPS).unwrap();
    assert_eq!(found.picks.len(), 2, "u/a and u/y; u/io is an inout");
    assert_eq!(found.inouts.len(), 1);
}
