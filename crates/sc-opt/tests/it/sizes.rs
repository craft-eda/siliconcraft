//! The strictly larger cells that can stand for a cell.
#![allow(clippy::unwrap_used, reason = "test code")]

use sc_core::id::LibCellId;
use sc_opt::Sizes;
use sc_synth::DontUse;

use crate::common::{cell, libset};

fn names(libs: &sc_db::LibSet, ids: impl Iterator<Item = LibCellId>) -> Vec<String> {
    ids.map(|i| libs.master(i).name.clone()).collect()
}

fn dont_use(pattern: &str) -> DontUse {
    let mut k = sc_api::knob::KnobValues::new();
    k.insert(
        "synth.dont_use".to_owned(),
        sc_api::knob::KnobValue::List(vec![pattern.to_owned()]),
    );
    DontUse::from_knobs(&k).unwrap()
}

#[test]
fn only_strictly_larger_cells_of_the_same_function_and_pin_map() {
    let libs = libset();
    let s = Sizes::new(&libs, &DontUse::none());
    assert_eq!(names(&libs, s.larger(cell(&libs, "INV1"))), ["INV2"]);
    // The largest has none, and a cell is never larger than itself.
    assert!(s.larger(cell(&libs, "INV2")).next().is_none());
    assert!(s.larger(cell(&libs, "BUF2")).next().is_none());
    // `BUFXOR` has the pins of `BUF1` and another function, `BUF1SEQ` is sequential and
    // `BUFTRI` is three-state: none of them stands for `BUF1`.
    assert_eq!(names(&libs, s.larger(cell(&libs, "BUF1"))), ["BUF2"]);
    assert!(s.larger(cell(&libs, "AND2")).next().is_none());
}

#[test]
fn a_dont_use_pattern_removes_a_target_but_not_the_cell_that_is_replaced() {
    let libs = libset();
    let s = Sizes::new(&libs, &dont_use("BUF2"));
    assert!(s.larger(cell(&libs, "BUF1")).next().is_none());
    // The cell that matches the pattern still has larger members to go to.
    let s = Sizes::new(&libs, &dont_use("INV1"));
    assert_eq!(names(&libs, s.larger(cell(&libs, "INV1"))), ["INV2"]);
}

#[test]
fn blocks_without_a_function_do_not_stand_for_each_other() {
    let libs = libset();
    let s = Sizes::new(&libs, &DontUse::none());
    assert!(s.larger(cell(&libs, "BLK1")).next().is_none());
}
