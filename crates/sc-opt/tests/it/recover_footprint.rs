//! The area recovery in a step that keeps the placement legal (`legalize`): it places no cell,
//! so the placement after it is legal only when every step fits the footprint of its cell. The
//! library of the cases has members of less area that are wider, taller and on another supply
//! rail. Each case starts legal and must end legal; with the footprint rule off
//! (`recover.any_footprint`) the checker of `sc-place` names the overlap, the rail and the rows.
#![allow(clippy::unwrap_used, reason = "tests")]

use std::path::{Path, PathBuf};

use sc_place::CheckReport;
use sc_place::codes::{ORIENTATION, OUTSIDE_ROWS, OVERLAP, RAIL};

use crate::netlist_host::legality_after;

const FAULT: &str = "recover.any_footprint";

fn dir() -> PathBuf {
    Path::new(&std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("tests/passes/recover_area")
}

/// The `RUN:` line and the input of the case `name`: the lines that are no directive.
fn case(name: &str) -> (String, String) {
    let text = std::fs::read_to_string(dir().join(name)).unwrap();
    let run = text
        .lines()
        .find_map(|l| l.strip_prefix("# RUN: "))
        .unwrap()
        .to_owned();
    let mut input = String::new();
    for l in text.lines().filter(|l| !l.starts_with("# ")) {
        input.push_str(l);
        input.push('\n');
    }
    (run, input)
}

/// The legality of the placement before the pass, after it, and after it with the fault.
fn reports(name: &str) -> (CheckReport, CheckReport, CheckReport) {
    let (run, input) = case(name);
    let at = |run: &str, fault| legality_after(run, &input, name, &dir(), fault);
    (at("", None), at(&run, None), at(&run, Some(FAULT)))
}

/// The two objects of an overlap, `a and b`, in name order.
fn pair(overlap: &str) -> Vec<&str> {
    let mut p: Vec<&str> = overlap.split(" and ").collect();
    p.sort_unstable();
    p
}

#[test]
fn a_wider_member_of_less_area_would_overlap_the_next_cell() {
    let (before, after, faulty) =
        reports("a_step_that_keeps_the_placement_legal_passes_over_a_wider_member_of_less_area.sn");
    assert!(before.is_legal(), "{}", before.summary());
    assert!(after.is_legal(), "{}", after.summary());
    // `d` became the wider cell where it stood and now reaches into `n`; nothing else is wrong.
    let v = faulty.get(&OVERLAP).expect("an overlap");
    assert_eq!(v.count, 1, "{}", faulty.summary());
    assert_eq!(pair(&v.first[0]), ["d", "n"]);
    assert_eq!(faulty.violations.len(), 1, "{}", faulty.summary());
}

#[test]
fn a_taller_member_of_less_area_would_overlap_the_row_above_and_miss_its_rail() {
    let (before, after, faulty) =
        reports("a_step_that_keeps_the_placement_legal_takes_no_taller_member_of_less_area.sn");
    assert!(before.is_legal(), "{}", before.summary());
    assert!(after.is_legal(), "{}", after.summary());
    // `i` became a cell of two rows on a flipped row: it covers `u` in the row above and its
    // lower rail is not that of its row.
    let v = faulty.get(&OVERLAP).expect("an overlap");
    assert_eq!(v.count, 1, "{}", faulty.summary());
    assert_eq!(pair(&v.first[0]), ["i", "u"]);
    let r = faulty.get(&RAIL).expect("a rail violation");
    assert_eq!(r.count, 1, "{}", faulty.summary());
    assert!(
        r.first[0].starts_with("i starts on the row at y 2720 (FS)"),
        "{}",
        r.first[0]
    );
    assert!(faulty.get(&OUTSIDE_ROWS).is_none(), "{}", faulty.summary());
    assert!(faulty.get(&ORIENTATION).is_none(), "{}", faulty.summary());
}

#[test]
fn a_member_of_the_other_supply_rail_would_start_on_the_wrong_row() {
    let (before, after, faulty) =
        reports("a_step_that_keeps_the_placement_legal_takes_no_member_of_another_supply_rail.sn");
    assert!(before.is_legal(), "{}", before.summary());
    assert!(after.is_legal(), "{}", after.summary());
    // The same width and height, power where the ground was: only the rail is wrong.
    let r = faulty.get(&RAIL).expect("a rail violation");
    assert_eq!(r.count, 1, "{}", faulty.summary());
    assert!(
        r.first[0].starts_with("g starts on the row at y 0 (N)"),
        "{}",
        r.first[0]
    );
    assert_eq!(faulty.violations.len(), 1, "{}", faulty.summary());
}
