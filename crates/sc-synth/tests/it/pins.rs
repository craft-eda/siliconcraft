//! The boundary pins of the inline: the diagnostics of the search for the port bits that a
//! constraint names and of the choice of their buffer.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use craft_bit::{BModuleId, BitIr};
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
    let plan = plan_flat(&ir, top, &[], None).unwrap();
    let found = find_pins(&plan, &patterns(&["u/io", "u/y"]), 1 << 20).unwrap();
    assert_eq!(found.picks.len(), 1);
    let warnings = inout_warnings(&plan, &found, &|l| l.to_owned());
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
    let plan = plan_flat(&ir, top, &[], None).unwrap();
    let pats = patterns(&["u/*", "w/*"]);
    let e = find_pins(&plan, &pats, 1).expect_err("one step is too few");
    assert_eq!(e.code().as_str(), "SYN1019");
    assert_eq!(
        e.message,
        "matching 2 pin patterns against the ports of the scopes took more than the budget of 1 steps"
    );
    let found = find_pins(&plan, &pats, sc_synth::inline::PIN_MATCH_STEPS).unwrap();
    assert_eq!(found.picks.len(), 2, "u/a and u/y; u/io is an inout");
    assert_eq!(found.inouts.len(), 1);
}

/// `leaf(a)` with `y = a` and an `inout` port; `mid(x)` holds `leaf` as `g`; `top` holds `mid` as
/// `u` and `v`. `mid` is the boundary that stays.
fn kept_parent() -> (BitIr, BModuleId, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_output(leaf, "y", 0, a).unwrap();
    ir.add_inout(leaf, "io", 0).unwrap();
    let mid = ir.add_module("mid");
    let x = ir.add_input(mid, "x", 0).unwrap();
    let (_, g) = ir.inst(mid, leaf, "g", &[x]).unwrap();
    ir.add_output(mid, "y", 0, g[0]).unwrap();
    let top = ir.add_module("top");
    let t = ir.add_input(top, "t", 0).unwrap();
    let (_, u) = ir.inst(top, mid, "u", &[t]).unwrap();
    let (_, v) = ir.inst(top, mid, "v", &[t]).unwrap();
    ir.add_output(top, "o1", 0, u[0]).unwrap();
    ir.add_output(top, "o2", 0, v[0]).unwrap();
    (ir, top, mid)
}

#[test]
fn an_inout_warning_of_a_kept_content_names_the_instance_where_the_pattern_matched() {
    let (ir, top, mid) = kept_parent();
    // The pattern names the second instance only; the warning does not name the first.
    let found = sc_synth::inline::find_shared_pins(
        &ir,
        top,
        &[mid],
        None,
        &patterns(&["v/g/io", "v/g/y"]),
        1 << 20,
    )
    .unwrap();
    let msgs: Vec<&str> = found.inouts.iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        msgs,
        ["the pin v/g/io of a constraint is an `inout` port bit: no buffer can keep it"]
    );
    // The bit named at `v` is a bit of the one content, which stands twice.
    assert_eq!(found.parents.len(), 1);
    assert_eq!(found.parents[0].module, mid);
    assert_eq!(found.parents[0].picks.len(), 1);
    assert_eq!(found.parents[0].copies, 2);
}

#[test]
fn a_planned_buffer_that_no_copy_takes_is_an_internal_error() {
    use craft_bit::flat::PinBuffer;
    use craft_core::id::LibCellId;
    use sc_synth::inline::{PinHold, copy_shared};
    let (ir, top, mid) = kept_parent();
    let leaf = ir
        .modules()
        .into_iter()
        .find(|&m| ir.module_name(m) == "leaf")
        .unwrap();
    let hold = PinHold {
        picks: &[],
        buffer: PinBuffer {
            cell: LibCellId::new(0),
            input: 0,
            output: 1,
        },
        wrong_side: false,
    };
    // `leaf` stays too, so the plan of `mid` has nothing to copy and the copy writes no `mid`.
    let e = copy_shared(&ir, top, &[mid, leaf], None, &[(mid, hold)], |_| {
        Ok((None, 0))
    })
    .unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1020");
    assert!(
        e.message
            .contains("planned for the module mid that the copy did not write"),
        "{}",
        e.message
    );
}
