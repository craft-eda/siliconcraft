//! The table of pass names: spelling, case and the type name.

use sc_pass::names::{
    PASS_NAMES, RENAMED_KNOBS, banned_spelling, camel, is_pass_name, is_snake, renamed_knob,
};

#[test]
fn every_name_is_lower_snake_case_in_us_spelling() {
    for id in PASS_NAMES {
        assert!(is_snake(id), "`{id}` is not lower snake case");
        assert_eq!(banned_spelling(id), None, "`{id}` is not US spelling");
    }
}

#[test]
fn names_are_unique() {
    let mut sorted = PASS_NAMES.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    assert_eq!(sorted.len(), PASS_NAMES.len());
}

#[test]
fn the_type_name_is_the_camel_form() {
    assert_eq!(camel("ff_extract"), "FfExtract");
    assert_eq!(camel("gvn"), "Gvn");
    assert_eq!(camel("seq_constprop"), "SeqConstprop");
    assert_eq!(camel("canonicalize"), "Canonicalize");
    assert_eq!(camel("clock_gating"), "ClockGating");
}

#[test]
fn the_checks_can_fail() {
    assert!(!is_snake("Canonicalize"));
    assert!(!is_snake("a__b"));
    assert!(!is_snake("_a"));
    assert_eq!(banned_spelling("canonicalise"), Some("canonicalis"));
    assert_eq!(banned_spelling("optimisation"), Some("optimis"));
    assert!(!is_pass_name("canonicalise"));
    assert!(is_pass_name("canonicalize"));
}

#[test]
fn old_knob_names_point_to_the_new_one() {
    for (old, new) in RENAMED_KNOBS {
        assert_eq!(renamed_knob(old).as_deref(), Some(*new));
    }
    assert_eq!(
        renamed_knob("synth.clock_gate.min_width").as_deref(),
        Some("synth.clock_gating.min_width")
    );
    assert_eq!(renamed_knob("synth.clock_gates"), None);
    assert_eq!(renamed_knob("synth.map.x"), None);
}

#[test]
fn an_old_id_gets_a_hint_with_the_new_one() {
    use sc_pass::names::{RENAMED_IDS, renamed_hint};
    assert_eq!(renamed_hint("rtl.read"), " (renamed to `read`)");
    assert_eq!(renamed_hint("narrow"), " (renamed to `width_reduce`)");
    assert_eq!(renamed_hint("gvn"), "");
    for (_, new) in RENAMED_IDS {
        assert_eq!(renamed_hint(new), "", "{new} is renamed again");
    }
}
