//! The fingerprint of the netlist that a SAIF annotation keeps, on a design large enough to cut
//! into several chunks.

#![allow(clippy::unwrap_used, reason = "test code")]

use std::fmt::Write as _;

use craft_core::id::InstId;
use sc_power::annotation::{DesignNets, fingerprint};

use crate::common;

/// A chain of `n` inverters.
fn chain(n: usize) -> String {
    let mut v = String::from("module top(input a, output y);\n");
    for i in 0..n {
        writeln!(v, "wire n{i};").unwrap();
    }
    for i in 0..n {
        let a = if i == 0 {
            "a".to_owned()
        } else {
            format!("n{}", i - 1)
        };
        let y = if i + 1 == n {
            "y".to_owned()
        } else {
            format!("n{i}")
        };
        writeln!(v, "sky130_fd_sc_hd__inv_1 u{i} (.A({a}), .Y({y}));").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

fn fp(d: &craft_db::Design) -> String {
    fingerprint(d, &DesignNets::of(d).unwrap())
}

/// The first 700 instances go (4200 pin rows, more than one chunk of 4096): the live pins sit
/// at other rows after `Db::compact`, and the fingerprint is the same, as the netlist is.
#[test]
fn a_compaction_does_not_change_the_fingerprint() {
    let text = chain(1500);
    let (netlist, _) = craft_verilog::read::read(text.as_bytes(), "t.v").unwrap();
    let mut db = craft_db::Db::new();
    let mut t = db.begin();
    t.set_libs(common::sky130().clone()).unwrap();
    sc_io::verilog::load(&[netlist], Some("top"), &mut t).unwrap();
    let _ = t.commit("load");
    let mut t = db.begin();
    for i in 0..700 {
        t.delete_inst(InstId::new(i)).unwrap();
    }
    let _ = t.commit("delete");
    let before = fp(&db.snapshot().design);
    let rows = db.snapshot().design.pins.len();
    db.compact().unwrap();
    let after = db.snapshot().design;
    assert!(
        after.pins.len() < rows,
        "rows {rows} then {}",
        after.pins.len()
    );
    assert_eq!(fp(&after), before);
    // The same at any thread count.
    let one = craft_kernel::run_at(1, || fp(&after)).unwrap();
    let eight = craft_kernel::run_at(8, || fp(&after)).unwrap();
    assert_eq!(one, eight);
    assert_eq!(one, before);
}
