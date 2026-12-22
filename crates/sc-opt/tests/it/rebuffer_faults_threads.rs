//! The faults of `rebuffer` that a worker thread of the pass reads are armed on the thread of
//! the command and taken once there: with eight threads the cases still tell the faulted run
//! from the plain one.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::Path;

use crate::netlist_host::print_with;

/// The `RUN:` line, the netlist text and the directory of the case file `name` of
/// `tests/passes/rebuffer/`.
fn case(name: &str) -> (String, String, std::path::PathBuf) {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/rebuffer");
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

fn differs_at_eight_threads(name: &str, fault: &str) {
    let (run, input, dir) = case(name);
    let run = format!("{run} threads=8");
    let plain = print_with(&run, &input, name, &dir, None);
    let faulted = print_with(&run, &input, name, &dir, Some(fault));
    assert_ne!(plain, faulted, "{fault} changes nothing at 8 threads");
}

#[test]
fn the_keep_rule_fault_is_seen_at_eight_threads() {
    differs_at_eight_threads(
        "a_tree_that_is_already_good_is_kept.sn",
        "rebuffer.always_new",
    );
}

#[test]
fn the_dont_touch_fault_is_seen_at_eight_threads() {
    differs_at_eight_threads(
        "a_net_under_set_dont_touch_keeps_its_tree.sn",
        "rebuffer.dont_touch_ignored",
    );
}

#[test]
fn the_flat_wire_fault_is_seen_at_eight_threads() {
    differs_at_eight_threads(
        "the_dynamic_program_reads_the_wire_of_the_length_and_pins_of_its_net.sn",
        "rebuffer.flat_wire",
    );
}

#[test]
fn a_run_that_fails_after_its_second_level_gives_the_planner_error() {
    let name = "a_failed_level_takes_back_every_commit.sn";
    let (run, input, dir) = case(name);
    let faulted = print_with(
        &run,
        &input,
        name,
        &dir,
        Some("rebuffer.fail_after_second_level"),
    );
    assert!(faulted.starts_with("error OPT0100: "), "{faulted}");
}
