//! The same table read written as a `case` with constant labels and as `r[idx]` is one netlist:
//! both carry the array mark, so both open one array region and give the same Bit IR through the
//! stage `lower`. The frontend part starts from the exchange that the worker recorded for the
//! `SystemVerilog` case.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "test code: the fixtures are valid"
)]

use std::collections::BTreeMap;

use sc_bit::{BIT, BitIr};
use sc_db::{ArithKind, Design};
use sc_frontend::exchange::read;
use sc_frontend::lower::{LowerOptions, anchor_undefs, lower};
use serde_json::json;

/// The design after the stages `lower` and `dce` of the recorded case.
fn lowered(case: &str) -> Design {
    let path = format!(
        "{}/../sc-frontend/tests/exchange/{case}.json",
        crate::manifest_dir()
    );
    let ex = read(&std::fs::read(&path).unwrap()).unwrap();
    let mut ir = lower(&ex, &LowerOptions::defaults(), None).unwrap().ir;
    anchor_undefs(&mut ir);
    let reg = crate::synth_check::registry();
    let mut c = crate::synth_expand_array_get::ctx(&reg, ir);
    crate::synth_check::stage(&reg, &mut c, "lower", json!({})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "dce", json!({})).unwrap();
    c.db.snapshot().design
}

/// The array regions of the design and the count of each kind of node of the top.
fn shape(d: &Design) -> (usize, BTreeMap<String, usize>) {
    let regions = (0..d.dp_regions.record.len())
        .filter(|i| {
            d.dp_regions
                .record
                .get(*i)
                .is_some_and(|r| r.kind == ArithKind::ArrayRead)
        })
        .count();
    let bit = d.ext::<BitIr>(&BIT).unwrap();
    let top = bit.modules()[0];
    let mut kinds = BTreeMap::new();
    for n in bit.nodes_of(top) {
        *kinds.entry(format!("{:?}", bit.node_kind(n))).or_insert(0) += 1;
    }
    (regions, kinds)
}

#[test]
fn a_case_table_and_an_array_read_are_one_netlist() {
    let (case_regions, case_nodes) = shape(&lowered("table_read_case"));
    let (array_regions, array_nodes) = shape(&lowered("table_read_array"));
    assert_eq!(
        case_regions, array_regions,
        "{case_nodes:?} {array_nodes:?}"
    );
    assert!(array_regions >= 1);
    assert_eq!(case_nodes, array_nodes);
}
