//! Tests of the change units of the Bit IR.

use craft_db::{Extension, unit_parts};

use crate::*;

/// Two chunks of node rows: 70 000 inputs.
fn big() -> (BitIr, BModuleId, Vec<Lit>) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let ins: Vec<Lit> = (0..70_000)
        .map(|i| ir.add_input(m, &format!("i{i}"), 0).unwrap())
        .collect();
    (ir, m, ins)
}

fn names(units: &[u32]) -> Vec<(&'static str, usize)> {
    units
        .iter()
        .map(|&u| (column_name(u), unit_parts(u).1))
        .collect()
}

#[test]
fn a_clone_has_no_units() {
    let (ir, _, _) = big();
    assert_eq!(ir.changed_units(&ir.clone()), Vec::<u32>::new());
}

#[test]
fn an_edit_lists_the_columns_and_chunks_it_wrote_and_no_other() {
    let (mut ir, m, ins) = big();
    let since = ir.clone();
    // A new node in chunk 1 of the node columns.
    let g = ir.and(m, ins[0], ins[1], None).unwrap();
    let units = names(&ir.changed_units(&since));
    for col in [
        "nodes.alive",
        "nodes.fanin",
        "nodes.kind",
        "nodes.module",
        "nodes.dp_region",
        "nodes.origin",
    ] {
        assert!(units.contains(&(col, 1)), "{col} chunk 1 in {units:?}");
        assert!(!units.contains(&(col, 0)), "{col} chunk 0 in {units:?}");
    }
    assert!(
        units.iter().all(|(c, _)| c.starts_with("nodes.")),
        "{units:?}"
    );
    // A kill of that node writes only the liveness of chunk 1.
    let since = ir.clone();
    ir.kill_nodes(&[g.node()]).unwrap();
    assert_eq!(names(&ir.changed_units(&since)), vec![("nodes.alive", 1)]);
}

#[test]
fn the_arithmetic_mark_is_one_unit() {
    let (mut ir, m, ins) = big();
    let since = ir.clone();
    assert!(!ir.changed_units(&since).contains(&ARITH_UNIT));
    ir.set_arith_ports(
        m,
        craft_core::id::DpRegionId::new(0),
        vec![(craft_db::Role::A(0), ins[0])],
    );
    assert_eq!(ir.changed_units(&since), vec![ARITH_UNIT]);
    assert_eq!(column_name(ARITH_UNIT), "arith");
}

#[test]
fn the_extension_names_the_same_units() {
    let (mut ir, m, ins) = big();
    let since = ir.clone();
    ir.and(m, ins[0], ins[1], None).unwrap();
    let units = ir.changed_units(&since);
    assert_ne!(units, Vec::<u32>::new());
    assert_eq!(Extension::changed_units(&ir, &since), Some(units));
}

#[test]
fn every_column_has_a_name() {
    let n = COLUMNS.len();
    for c in 0..n {
        assert_ne!(
            column_name(u32::try_from(c).unwrap() << 16),
            "?",
            "column {c}"
        );
    }
    assert_eq!(column_name(u32::try_from(n).unwrap() << 16), "?");
}
