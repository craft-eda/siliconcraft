//! The output of `repair_design` is the same at any thread count: cases of the pass tests run at
//! one and at four threads and print the same netlist, placement and notes.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::Path;

use crate::netlist_host::print_at;

/// The `RUN:` line, the netlist text and the directory of the case file `name` of
/// `tests/passes/repair_design/`.
fn case(name: &str) -> (String, String, std::path::PathBuf) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/repair_design");
    let text = std::fs::read_to_string(dir.join(name)).unwrap();
    let run = text
        .lines()
        .find_map(|l| l.strip_prefix("# RUN: "))
        .unwrap()
        .to_owned();
    let mut input = text
        .lines()
        .filter(|l| !l.starts_with("# "))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    (run, input, dir)
}

fn same_at_one_and_four(name: &str, repaired: &str) {
    let (run, input, dir) = case(name);
    let one = print_at(&format!("{run} threads=1"), &input, name, &dir);
    let four = print_at(&format!("{run} threads=4"), &input, name, &dir);
    assert!(one.contains(repaired), "{one}");
    assert_eq!(one, four);
}

#[test]
fn a_long_wire_is_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four("a_long_wire_gets_repeaters.sn", "repaired 1 nets");
}

#[test]
fn fanout_regions_are_made_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "a_fanout_over_the_limit_gets_region_repeaters.sn",
        "buffers, 0 resizes",
    );
}

#[test]
fn levels_with_a_resize_are_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "a_violating_input_slew_is_clamped_for_its_driver.sn",
        "over 2 levels",
    );
}

#[test]
fn a_level_of_independent_drivers_is_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "a_level_of_independent_drivers_is_repaired.sn",
        "repaired 16 nets over 1 levels",
    );
}

#[test]
fn nets_across_modules_are_repaired_the_same_at_one_and_four_threads() {
    same_at_one_and_four(
        "loads_shared_between_buffers_get_a_new_input_port.sn",
        "2 buffers, 0 resizes; left: 0 nets with a load in another module",
    );
}
