#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]
//! Tests of the boundary pins of the flat copy: a port bit that a constraint names stays a buffer.

use crate::flat::{FlatError, FlatPlan, FlatRefusal, PinBuffer, PinPick, Serial};
use crate::*;
use craft_core::id::LibCellId;

const BUF: PinBuffer = PinBuffer {
    cell: LibCellId::new(7),
    input: 0,
    output: 1,
};

/// `leaf(a, b)` has `y = a & b` and `z = a`; `top(x1, x2)` has the instances `u` and `v` of it
/// and the outputs `o1 = u.y`, `o2 = u.z`, `o3 = v.y`.
fn design() -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let y = ir.and(leaf, a, b, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    ir.add_output(leaf, "z", 0, a).unwrap();
    let top = ir.add_module("top");
    let x1 = ir.add_input(top, "x1", 0).unwrap();
    let x2 = ir.add_input(top, "x2", 0).unwrap();
    let (_, u) = ir.inst(top, leaf, "u", &[x1, x2]).unwrap();
    let (_, v) = ir.inst(top, leaf, "v", &[x1, x2]).unwrap();
    ir.add_output(top, "o1", 0, u[0]).unwrap();
    ir.add_output(top, "o2", 0, u[1]).unwrap();
    ir.add_output(top, "o3", 0, v[0]).unwrap();
    (ir, top)
}

fn pins_of(plan: &FlatPlan<'_>, want: &[&str]) -> Vec<PinPick> {
    let m = plan
        .pin_matches(&Serial, &|_| true, &|t| want.contains(&t))
        .unwrap();
    assert_eq!(m.inouts, Vec::new());
    m.picks
}

/// The driver literal of the output port `name` of the flat module.
fn out_driver(ir: &BitIr, name: &str) -> Lit {
    let m = ir.modules()[0];
    let p = ir
        .ports_of(m)
        .into_iter()
        .find(|&p| ir.str(ir.port_info(p).name) == name)
        .unwrap();
    Lit::from_raw(ir.port_info(p).driver)
}

/// The fixed cell that drives `l`, with its name.
fn cell_of(ir: &BitIr, l: Lit) -> Option<(CellId, String)> {
    (ir.node_kind(l.node()) == NodeKind::CellOut).then(|| {
        let c = CellId::new(ir.fanins(l.node())[0].raw());
        (c, ir.str(ir.cell_name(c)).to_owned())
    })
}

#[test]
fn a_named_output_gets_a_buffer_and_an_unnamed_one_does_not() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let picks = pins_of(&plan, &["u/y"]);
    assert_eq!(picks.len(), 1);
    let plan = plan.hold_pins(&picks, BUF, None).unwrap();
    let flat = plan.build(&Serial, None).unwrap();
    assert!(
        verify(&flat, &craft_db::DpRegionTable::default()).is_ok(),
        "{:?}",
        verify(&flat, &craft_db::DpRegionTable::default()).diags
    );
    // o1 reads the buffer of u/y, whose input is the AND of the inputs.
    let (c, name) = cell_of(&flat, out_driver(&flat, "o1")).expect("o1 is a buffer");
    assert_eq!(name, "u/y$pin");
    let inner = flat.cell_inputs(c)[0];
    assert_eq!(flat.node_kind(inner.node()), NodeKind::And);
    // The same output of the other instance and the other output of this one are not kept.
    assert_eq!(
        flat.node_kind(out_driver(&flat, "o3").node()),
        NodeKind::And
    );
    assert_eq!(
        flat.node_kind(out_driver(&flat, "o2").node()),
        NodeKind::Input
    );
    assert_eq!(flat.cells_of(flat.modules()[0]).len(), 1);
    // The table names the cell by scope, port, bit and direction.
    let row = flat.pin_cell_of(c).unwrap();
    assert_eq!((row.scope, row.bit, row.output), (1, 0, true));
    assert_eq!(flat.pin_cell_port(row), "y");
    assert_eq!(flat.cell_origin(c), 1);
}

#[test]
fn an_input_bit_is_a_buffer_in_front_of_the_logic_of_the_scope() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let picks = pins_of(&plan, &["u/a"]);
    assert_eq!(picks.len(), 1);
    let flat = plan
        .hold_pins(&picks, BUF, None)
        .unwrap()
        .build(&Serial, None)
        .unwrap();
    assert!(
        verify(&flat, &craft_db::DpRegionTable::default()).is_ok(),
        "{:?}",
        verify(&flat, &craft_db::DpRegionTable::default()).diags
    );
    // o2 = u.z = u.a is the buffer, driven by the input x1 of the top.
    let (c, name) = cell_of(&flat, out_driver(&flat, "o2")).expect("o2 is a buffer");
    assert_eq!(name, "u/a$pin");
    assert_eq!(
        flat.node_kind(flat.cell_inputs(c)[0].node()),
        NodeKind::Input
    );
    // o1 = u.a & u.b reads the buffer, and v reads x1 directly.
    let and = out_driver(&flat, "o1");
    assert!(
        flat.fanins(and.node())
            .iter()
            .any(|l| l.node() == out_driver(&flat, "o2").node())
    );
    let row = flat.pin_cell_of(c).unwrap();
    assert!(!row.output);
    let v = flat.fanins(out_driver(&flat, "o3").node());
    assert!(
        v.iter()
            .all(|l| flat.node_kind(l.node()) == NodeKind::Input)
    );
}

#[test]
fn a_wildcard_keeps_exactly_its_matches() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    // Every pin of `v` and no pin of `u`.
    let picks = pins_of(&plan, &["v/a", "v/b", "v/y", "v/z"]);
    assert_eq!(picks.len(), 4);
    let flat = plan
        .hold_pins(&picks, BUF, None)
        .unwrap()
        .build(&Serial, None)
        .unwrap();
    let mut names: Vec<String> = flat
        .cells_of(flat.modules()[0])
        .into_iter()
        .map(|c| flat.str(flat.cell_name(c)).to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["v/a$pin", "v/b$pin", "v/y$pin", "v/z$pin"]);
    assert_eq!(flat.pin_cell_count(), 4);
}

#[test]
fn a_build_with_pins_is_the_same_at_any_block_size() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let picks = pins_of(&plan, &["u/y", "u/a", "v/b"]);
    let plan = plan.hold_pins(&picks, BUF, None).unwrap();
    let one = plan.build_blocks(&Serial, None, 1).unwrap();
    let big = plan.build_blocks(&Serial, None, 64).unwrap();
    assert!(one.content_eq(&big));
}

#[test]
fn a_pick_with_no_binding_is_refused() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let mut picks = pins_of(&plan, &["u/y"]);
    // The top has no occurrence below it to bind to.
    picks[0].occ = 0;
    let e = plan.hold_pins(&picks, BUF, None).err().unwrap();
    assert!(
        matches!(e, FlatError::Refused(FlatRefusal::Pin, _)),
        "{e:?}"
    );
}

#[test]
fn no_pins_is_the_copy_without_pins() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let without = plan.build(&Serial, None).unwrap();
    let held = FlatPlan::new(&ir, top, &Serial)
        .unwrap()
        .hold_pins(&[], BUF, None)
        .unwrap()
        .build(&Serial, None)
        .unwrap();
    assert!(without.content_eq(&held));
    assert_eq!(held.pin_cell_count(), 0);
}

#[test]
fn a_pin_cell_row_whose_cell_is_gone_or_whose_scope_is_not_the_cell_scope_is_bit0129() {
    let (ir, top) = design();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let picks = pins_of(&plan, &["u/y"]);
    let mut flat = plan
        .hold_pins(&picks, BUF, None)
        .unwrap()
        .build(&Serial, None)
        .unwrap();
    let dp = craft_db::DpRegionTable::default();
    assert!(verify(&flat, &dp).is_ok());
    let m = flat.modules()[0];
    let c = flat.cells_of(m)[0];
    // A scope the module does not have.
    let mut bad = flat.clone();
    bad.add_pin_cell(c, 9, "y", Some(0), true);
    let codes: Vec<_> = verify(&bad, &dp)
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    assert_eq!(codes, ["BIT0129"], "{codes:?}");
    // A scope the module has, but not the scope of the cell (it is in scope 1).
    let mut bad = flat.clone();
    bad.add_pin_cell(c, 2, "y", Some(0), true);
    let msgs: Vec<_> = verify(&bad, &dp)
        .diags
        .iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect();
    assert_eq!(msgs.len(), 1, "{msgs:?}");
    assert_eq!(msgs[0].0, "BIT0129");
    assert!(
        msgs[0].1.contains("y[0]") && msgs[0].1.contains("says scope 2"),
        "{msgs:?}"
    );
    // A cell that was removed.
    let x = flat.add_input(m, "x", 0).unwrap();
    let (ghost, _) = flat
        .fixed_cell(m, LibCellId::new(7), "ghost$pin", &[(0, x)], &[1], None)
        .unwrap();
    flat.add_pin_cell(ghost, 0, "g", Some(0), true);
    assert!(verify(&flat, &dp).is_ok());
    flat.kill_cell(ghost).unwrap();
    let diags = verify(&flat, &dp).diags;
    assert!(
        diags
            .iter()
            .any(|d| d.code().as_str() == "BIT0129" && d.message.contains("ghost$pin")),
        "{diags:?}"
    );
}

#[test]
fn an_inout_bit_that_a_pattern_matches_is_listed_apart() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_output(leaf, "y", 0, a).unwrap();
    ir.add_inout(leaf, "io", 0).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let (_, u) = ir.inst(top, leaf, "u", &[x]).unwrap();
    ir.add_output(top, "o", 0, u[0]).unwrap();
    let plan = FlatPlan::new(&ir, top, &Serial).unwrap();
    let m = plan
        .pin_matches(&Serial, &|_| true, &|t| t == "u/io" || t == "u/y")
        .unwrap();
    assert_eq!(m.picks.len(), 1, "{m:?}");
    assert_eq!(m.inouts.len(), 1, "{m:?}");
    assert_eq!(plan.pin_label(&m.inouts[0]), "u/io");
    assert_eq!(plan.pin_label(&m.picks[0]), "u/y");
}

/// The table of the pin cells is part of the digest of a module: two modules that differ only in
/// the port a pin cell holds are not the same body.
#[test]
fn the_digest_of_a_module_reads_the_table_of_its_pin_cells() {
    let build = |port: &str, output: bool| {
        let mut ir = BitIr::new();
        let m = ir.add_module("m");
        let x = ir.add_input(m, "x", 0).unwrap();
        let (c, o) = ir
            .fixed_cell(m, LibCellId::new(7), "u/p$pin", &[(0, x)], &[1], None)
            .unwrap();
        ir.add_output(m, "o", 0, o[0]).unwrap();
        ir.add_pin_cell(c, 0, port, Some(0), output);
        ir
    };
    let dp = craft_db::DpRegionTable::default();
    let digest = |ir: &BitIr| ir.module_digests(&Serial, &dp).body[0];
    let a = build("y", true);
    assert_eq!(digest(&a), digest(&build("y", true)));
    assert_ne!(digest(&a), digest(&build("z", true)));
    assert_ne!(digest(&a), digest(&build("y", false)));
}

/// An input bit of the module that its instance has no pin for cannot be bound: the plan refuses
/// the copy before a buffer is made (the refusal of the buffer itself is the second line of
/// defence for a pick that was made on another plan).
#[test]
fn an_instance_with_fewer_pins_than_inputs_is_refused_before_a_buffer_is_made() {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let a = ir.add_input(leaf, "a", 0).unwrap();
    let b = ir.add_input(leaf, "b", 0).unwrap();
    let y = ir.and(leaf, a, b, None).unwrap();
    ir.add_output(leaf, "y", 0, y).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    ir.raw_inst(top, leaf, "u", &[x], 1);
    let Err(e) = FlatPlan::new(&ir, top, &Serial) else {
        panic!("the plan was made")
    };
    assert!(matches!(e, FlatError::Refused(..)), "{e:?}");
}
