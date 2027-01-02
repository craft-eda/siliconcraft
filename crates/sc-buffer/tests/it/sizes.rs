//! The strictly larger cells that can stand for a cell.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::id::LibCellId;
use sc_buffer::Sizes;

use crate::common::{cell, libset};

fn names(libs: &craft_db::LibSet, ids: impl Iterator<Item = LibCellId>) -> Vec<String> {
    ids.map(|i| libs.master(i).name.clone()).collect()
}

/// A name filter that excludes the one name `excluded`.
fn only(excluded: &str) -> impl Fn(&str) -> bool + '_ {
    move |n| n == excluded
}

/// A name filter that excludes nothing.
fn none(_: &str) -> bool {
    false
}

#[test]
fn only_strictly_larger_cells_of_the_same_function_and_pin_map() {
    let libs = libset();
    let s = Sizes::new(&libs, none);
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
fn an_excluded_name_removes_a_target_but_not_the_cell_that_is_replaced() {
    let libs = libset();
    let s = Sizes::new(&libs, only("BUF2"));
    assert!(s.larger(cell(&libs, "BUF1")).next().is_none());
    // The excluded cell still has larger members to go to.
    let s = Sizes::new(&libs, only("INV1"));
    assert_eq!(names(&libs, s.larger(cell(&libs, "INV1"))), ["INV2"]);
}

#[test]
fn blocks_without_a_function_do_not_stand_for_each_other() {
    let libs = libset();
    let s = Sizes::new(&libs, none);
    assert!(s.larger(cell(&libs, "BLK1")).next().is_none());
}

#[test]
fn smaller_cells_are_strictly_smaller_nearest_first() {
    let libs = libset();
    let s = Sizes::new(&libs, none);
    assert_eq!(names(&libs, s.smaller(cell(&libs, "INV2"))), ["INV1"]);
    assert_eq!(names(&libs, s.smaller(cell(&libs, "BUF2"))), ["BUF1"]);
    // The smallest has none, and a cell is never smaller than itself.
    assert!(s.smaller(cell(&libs, "INV1")).next().is_none());
    assert!(s.smaller(cell(&libs, "BUF1")).next().is_none());
    assert!(s.smaller(cell(&libs, "AND2")).next().is_none());
    assert!(s.smaller(cell(&libs, "BLK1")).next().is_none());
}

#[test]
fn the_group_lists_every_usable_member_by_area() {
    let libs = libset();
    let s = Sizes::new(&libs, none);
    let g = |s: &Sizes, n: &str| names(&libs, s.group(cell(&libs, n)).iter().map(|g| g.1));
    assert_eq!(g(&s, "INV2"), ["INV1", "INV2"]);
    assert_eq!(g(&s, "INV1"), ["INV1", "INV2"]);
    // A cell that is excluded is no member; the group is still the one of its family.
    let s = Sizes::new(&libs, only("INV2"));
    assert_eq!(g(&s, "INV2"), ["INV1"]);
    // A cell in no group has an empty list.
    assert_eq!(g(&s, "BLK1"), Vec::<String>::new());
}

#[test]
fn an_excluded_name_is_no_smaller_target() {
    let libs = libset();
    let s = Sizes::new(&libs, only("BUF1"));
    assert!(s.smaller(cell(&libs, "BUF2")).next().is_none());
    // Larger and smaller are mirror images over the same group.
    let s = Sizes::new(&libs, none);
    for n in ["INV1", "INV2", "BUF1", "BUF2"] {
        let c = cell(&libs, n);
        for l in s.larger(c) {
            assert!(s.smaller(l).any(|x| x == c), "{n}");
        }
    }
}
