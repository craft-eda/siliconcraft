//! The critical band of the remap rounds does not move with the clock period: the case of the
//! pass tests whose six cones all fail by far gets the same netlist at other periods, and with
//! the band read from the worst slack (the fault) it does not.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::Path;

use crate::netlist_host::print_with;

const CASE: &str = "the_band_is_a_share_of_the_worst_path_delay_not_of_the_worst_slack.sn";

/// The netlist the remap leaves for the case at the clock period `period` (in ns, as the case
/// writes it), without the constraint line of the period and the notes, which name slacks.
fn netlist_at(period: &str, fault: Option<&str>) -> String {
    let root = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let dir = Path::new(&root).join("tests/passes/remap_timing");
    let text = std::fs::read_to_string(dir.join(CASE)).unwrap();
    let run = text
        .lines()
        .find_map(|l| l.strip_prefix("# RUN: "))
        .unwrap()
        .to_owned();
    let at_case = "-period 0.05 ";
    assert!(text.contains(at_case));
    let mut input = text
        .lines()
        .filter(|l| !l.starts_with("# "))
        .map(|l| l.replace(at_case, &format!("-period {period} ")))
        .collect::<Vec<_>>()
        .join("\n");
    input.push('\n');
    let printed = print_with(&run, &input, CASE, &dir, fault);
    assert!(printed.contains(&format!("-period {period} ")), "{printed}");
    printed
        .lines()
        .filter(|l| !l.starts_with("// diag") && !l.starts_with("sdc create_clock"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The slacks of the case are -30.0 to -25.25 ps at 0.05 ns on paths of 67 ps, so every cone
/// fails by far at each of these periods and the band (2.0 ps, three cones a round) is the
/// same: one netlist, with every cone remapped.
#[test]
fn a_design_that_fails_by_far_is_remapped_the_same_at_any_period() {
    let at = netlist_at("0.05", None);
    assert!(!at.contains("sky130_fd_sc_hd__inv_1 g"), "{at}");
    for period in ["0.049", "0.048", "0.047", "0.04"] {
        assert_eq!(netlist_at(period, None), at, "the netlist at {period} ns");
    }
}

/// With the band a share of the worst slack the period moves its edge: at 0.05 ns it is
/// 0.9 ps and takes one cone a round, at 0.047 ns it is 0.99 ps and takes two in the first
/// round, so the four rounds leave another number of cones as they were.
#[test]
fn a_band_of_the_worst_slack_gives_another_netlist_at_another_period() {
    let fault = Some("remap.band_of_slack");
    assert_ne!(netlist_at("0.05", fault), netlist_at("0.047", fault));
}
