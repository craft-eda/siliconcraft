//! Tests of the verifier. Broken values are made by writing the tables directly.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use std::collections::BTreeMap;

use craft_core::id::{DpRegionId, LibCellId, NameId};
use craft_db::DpRegionTable;
use proptest::prelude::*;

use crate::*;

fn lc(n: u32) -> LibCellId {
    LibCellId::new(n)
}

pub(crate) fn regions(n: u32) -> DpRegionTable {
    let mut t = DpRegionTable::default();
    for _ in 0..n {
        t.name.push(NameId::new(0));
        t.alive.push(true);
    }
    t
}

fn codes(ir: &BitIr) -> Vec<String> {
    verify(ir, &regions(4))
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn assert_only(ir: &BitIr, code: &str) {
    let r = verify(ir, &regions(4));
    assert!(!r.diags.is_empty(), "expected {code}, got nothing");
    for d in &r.diags {
        assert_eq!(d.code().as_str(), code, "{}", d.message);
    }
}

fn assert_ok(ir: &BitIr) {
    let r = verify(ir, &regions(4));
    assert!(r.is_ok(), "{:?}", r.diags);
}

/// A module with three inputs.
fn base() -> (BitIr, BModuleId, [Lit; 3]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    (ir, m, [a, b, c])
}

fn dff_spec(clk: Lit, d: Lit) -> DffSpec {
    DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    }
}

/// A module `leaf` with input `x` and output `y`, which is `x` when `through` and else 0.
fn leaf(ir: &mut BitIr, through: bool) -> BModuleId {
    let l = ir.add_module("leaf");
    let x = ir.add_input(l, "x", 0).unwrap();
    ir.add_output(l, "y", 0, if through { x } else { Lit::FALSE })
        .unwrap();
    l
}

#[test]
fn empty_ir_verifies() {
    assert_ok(&BitIr::new());
}

#[test]
fn verify_accepts_every_kind() {
    let (mut ir, m, [a, b, c]) = base();
    let g = ir.and(m, a, b.not(), None).unwrap();
    let x = ir.xor(m, g, c.not(), None).unwrap();
    let (s, q) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.set_seq_data(s, x).unwrap();
    let (_, l) = ir.latch(m, a, q, "l", None).unwrap();
    let (_, cg) = ir.clock_gate(m, a, b, c, "g", None).unwrap();
    let (_, outs) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    let l2 = leaf(&mut ir, true);
    let (_, io) = ir.inst(m, l2, "u", &[l]).unwrap();
    ir.add_output(m, "o", 0, outs[0]).unwrap();
    ir.add_output(m, "o", 1, io[0]).unwrap();
    ir.add_output(m, "o", 2, cg).unwrap();
    ir.add_tri_output(m, "t", 0, a, b, lc(1)).unwrap();
    assert_ok(&ir);
}

#[test]
fn node_zero_shape_is_bit0113() {
    let (mut ir, _, _) = base();
    ir.nodes.kind.set(0, NodeKind::Input);
    assert_only(&ir, "BIT0113");
    let (mut ir, _, _) = base();
    ir.nodes.alive.set(0, false);
    assert_only(&ir, "BIT0113");
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    ir.nodes.kind.set(g.node().raw(), NodeKind::Const0);
    assert_only(&ir, "BIT0113");
}

#[test]
fn and_fanins_unsorted_is_bit0102() {
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    let f = *ir.nodes.fanin.get(g.node().raw());
    ir.nodes.fanin.set(g.node().raw(), [f[1], f[0]]);
    assert_only(&ir, "BIT0102");
}

#[test]
fn xor_complemented_fanin_is_accepted() {
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(g.node(), 0, a.not()).unwrap();
    assert_ok(&ir);
}

#[test]
fn xor_unsorted_fanins_is_bit0102() {
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.xor(m, a, b, None).unwrap();
    let f = *ir.nodes.fanin.get(g.node().raw());
    ir.nodes.fanin.set(g.node().raw(), [f[1], f[0]]);
    assert_only(&ir, "BIT0102");
}

#[test]
fn other_kinds_have_no_second_fanin_value() {
    let (mut ir, m, [a, b, _]) = base();
    let (_, q) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.nodes.fanin.set(q.node().raw(), [0, 5]);
    assert_only(&ir, "BIT0102");
    let (mut ir, _, [a, _, _]) = base();
    ir.nodes.fanin.set(a.node().raw(), [0, 1]);
    assert_only(&ir, "BIT0102");
}

#[test]
fn fanin_other_module_is_bit0101() {
    let (mut ir, m, [a, b, _]) = base();
    let m2 = ir.add_module("other");
    let x = ir.add_input(m2, "x", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    ir.nodes.fanin.set(g.node().raw(), [a.raw(), x.raw()]);
    assert_only(&ir, "BIT0101");
}

#[test]
fn fanin_dead_or_missing_is_bit0101() {
    let (mut ir, m, [a, b, c]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    ir.and(m, g, c, None).unwrap();
    ir.nodes.alive.set(g.node().raw(), false);
    assert_only(&ir, "BIT0101");
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    ir.nodes.fanin.set(g.node().raw(), [a.raw(), 9000 << 1]);
    assert_only(&ir, "BIT0101");
}

#[test]
fn every_slot_checks_its_literals() {
    let (mut ir, m, [a, b, _]) = base();
    let m2 = ir.add_module("other");
    let x = ir.add_input(m2, "x", 0).unwrap();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.seqs.data.set(s.raw(), x.raw());
    assert_only(&ir, "BIT0101");
    let (mut ir, m, [a, b, _]) = base();
    ir.cell(m, CellKind::HalfAdder, lc(0), &[a, b], None)
        .unwrap();
    let m2 = ir.add_module("other");
    let x = ir.add_input(m2, "x", 0).unwrap();
    ir.cells.pin_lit.set(0, x.raw());
    assert_only(&ir, "BIT0101");
    let (mut ir, m, [a, _, _]) = base();
    let p = ir.add_output(m, "y", 0, a).unwrap();
    ir.ports.driver.set(p.raw(), 9000 << 1);
    assert_only(&ir, "BIT0101");
    let (mut ir, m, [a, b, _]) = base();
    let t = ir.add_tri_output(m, "t", 0, a, b, lc(0)).unwrap();
    ir.tris.en.set(t.raw(), 9000 << 1);
    assert_only(&ir, "BIT0101");
}

#[test]
fn comb_cycle_is_bit0103() {
    let (mut ir, m, [a, b, c]) = base();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.and(m, g1, c, None).unwrap();
    ir.set_fanin(g1.node(), 0, g2).unwrap();
    assert_only(&ir, "BIT0103");
    assert_eq!(codes(&ir).len(), 1);
}

#[test]
fn dff_breaks_cycle() {
    let (mut ir, m, [a, b, _]) = base();
    let (s, q) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    let g = ir.and(m, q, a, None).unwrap();
    ir.set_seq_data(s, g).unwrap();
    assert_ok(&ir);
    // The clock and the controls are cut too.
    let (s2, q2) = ir.dff(m, dff_spec(a, b), "r2", None).unwrap();
    let g2 = ir.xor(m, q2, a, None).unwrap();
    ir.seqs.ctrl.set(s2.raw(), [g2.raw(), g2.raw()]);
    ir.seqs.async_.set(s2.raw(), g2.raw());
    ir.seqs.sync.set(s2.raw(), g2.raw());
    assert_ok(&ir);
}

#[test]
fn latch_cycle_allowed() {
    let (mut ir, m, [a, b, c]) = base();
    let (s, q) = ir.latch(m, a, b, "l", None).unwrap();
    let g = ir.and(m, q, c, None).unwrap();
    ir.set_seq_data(s, g).unwrap();
    assert_ok(&ir);
    ir.seqs.ctrl.set(s.raw(), [g.raw(), NONE]);
    assert_ok(&ir);
}

#[test]
fn clock_gate_enable_cuts_cycle() {
    let (mut ir, m, [a, b, c]) = base();
    let (s, q) = ir.clock_gate(m, a, b, c, "g", None).unwrap();
    let g = ir.and(m, q, a, None).unwrap();
    // The enable and the test enable are cut.
    ir.seqs.ctrl.set(s.raw(), [a.raw(), g.raw()]);
    ir.seqs.data.set(s.raw(), g.raw());
    assert_ok(&ir);
    // The clock input is combinational.
    ir.seqs.ctrl.set(s.raw(), [g.raw(), b.raw()]);
    assert_only(&ir, "BIT0103");
}

#[test]
fn cell_cycle_is_bit0103() {
    let (mut ir, m, [a, b, c]) = base();
    let (cell, outs) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    let g = ir.and(m, outs[0], a, None).unwrap();
    let [start, _] = *ir.cells.pins.get(cell.raw());
    ir.cells.pin_lit.set(start, g.raw());
    assert_only(&ir, "BIT0103");
    assert_eq!(codes(&ir).len(), 1);
}

#[test]
fn inst_summary_cycle_is_bit0103() {
    let (mut ir, m, [a, _, _]) = base();
    let l = leaf(&mut ir, true);
    let (i, outs) = ir.inst(m, l, "u", &[a]).unwrap();
    let g = ir.and(m, outs[0], a, None).unwrap();
    let [start, _] = *ir.insts.pins.get(i.raw());
    ir.insts.pin_lit.set(start, g.raw());
    assert_only(&ir, "BIT0103");
}

#[test]
fn inst_summary_without_dependency_is_not_a_cycle() {
    let (mut ir, m, [a, _, _]) = base();
    let l = leaf(&mut ir, false);
    let (i, outs) = ir.inst(m, l, "u", &[a]).unwrap();
    let g = ir.and(m, outs[0], a, None).unwrap();
    let [start, _] = *ir.insts.pins.get(i.raw());
    ir.insts.pin_lit.set(start, g.raw());
    assert_ok(&ir);
}

#[test]
fn inst_summary_is_transitive_through_levels() {
    let mut ir = BitIr::new();
    let l = leaf(&mut ir, true);
    let mid = ir.add_module("mid");
    let x = ir.add_input(mid, "x", 0).unwrap();
    let (_, o) = ir.inst(mid, l, "u", &[x]).unwrap();
    ir.add_output(mid, "y", 0, o[0]).unwrap();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let (i, outs) = ir.inst(top, mid, "v", &[a]).unwrap();
    let g = ir.and(top, outs[0], a, None).unwrap();
    let [start, _] = *ir.insts.pins.get(i.raw());
    ir.insts.pin_lit.set(start, g.raw());
    assert_only(&ir, "BIT0103");
}

#[test]
fn duplicate_output_bit_is_bit0104() {
    let (mut ir, m, [a, b, _]) = base();
    ir.add_output(m, "y", 0, a).unwrap();
    let p = ir.add_output(m, "y", 1, b).unwrap();
    assert_ok(&ir);
    ir.ports.bit.set(p.raw(), 0);
    assert_only(&ir, "BIT0104");
    // Not ascending.
    let (mut ir, m, [a, b, _]) = base();
    let p = ir.add_output(m, "y", 0, a).unwrap();
    ir.add_output(m, "y", 1, b).unwrap();
    ir.ports.bit.set(p.raw(), 5);
    assert_only(&ir, "BIT0104");
    // Other names and the input class are apart.
    let (mut ir, m, [a, b, _]) = base();
    ir.add_output(m, "y", 0, a).unwrap();
    ir.add_output(m, "z", 0, b).unwrap();
    ir.add_output(m, "y", 1, b).unwrap();
    ir.add_output(m, "a", 0, b).unwrap();
    assert_ok(&ir);
}

#[test]
fn input_port_back_reference_is_bit0104() {
    let (mut ir, _, [_, b, _]) = base();
    // The driver of port a names node b.
    ir.ports.driver.set(0, b.raw());
    assert_only(&ir, "BIT0104");
    let (mut ir, _, [a, _, _]) = base();
    // The node of a names port 1.
    ir.nodes.fanin.set(a.node().raw(), [1, 0]);
    assert_only(&ir, "BIT0104");
    let (mut ir, _, [a, _, _]) = base();
    ir.ports.driver.set(0, a.not().raw());
    assert_only(&ir, "BIT0104");
}

#[test]
fn seq_backpointer_mismatch_is_bit0105() {
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.seqs.node.set(s.raw(), a.node().raw());
    assert_only(&ir, "BIT0105");
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.seqs.kind.set(s.raw(), NodeKind::Latch);
    assert_only(&ir, "BIT0105");
    let (mut ir, m, [a, b, _]) = base();
    let (_, q) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.nodes.fanin.set(q.node().raw(), [7, 0]);
    assert_only(&ir, "BIT0105");
}

#[test]
fn dff_without_clock_is_bit0105() {
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.seqs.ctrl.set(s.raw(), [NONE, NONE]);
    assert_only(&ir, "BIT0105");
}

#[test]
fn seq_required_slots_are_bit0105() {
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.latch(m, a, b, "l", None).unwrap();
    ir.seqs.ctrl.set(s.raw(), [NONE, NONE]);
    assert_only(&ir, "BIT0105");
    let (mut ir, m, [a, b, c]) = base();
    let (s, _) = ir.clock_gate(m, a, b, c, "g", None).unwrap();
    ir.seqs.ctrl.set(s.raw(), [a.raw(), NONE]);
    assert_only(&ir, "BIT0105");
    let (mut ir, m, [a, b, c]) = base();
    let (s, _) = ir.clock_gate(m, a, b, c, "g", None).unwrap();
    ir.seqs.data.set(s.raw(), NONE);
    assert_only(&ir, "BIT0105");
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.seqs.data.set(s.raw(), NONE);
    assert_only(&ir, "BIT0105");
    // A latch with a flop slot.
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.latch(m, a, b, "l", None).unwrap();
    ir.seqs.async_.set(s.raw(), a.raw());
    assert_only(&ir, "BIT0105");
    // A set flag without a control.
    let (mut ir, m, [a, b, _]) = base();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.seqs.flags.set(s.raw(), ASYNC_SETS);
    assert_only(&ir, "BIT0105");
}

#[test]
fn cell_missing_output_is_bit0106() {
    let (mut ir, m, [a, b, c]) = base();
    let (_, outs) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    ir.nodes.alive.set(outs[1].node().raw(), false);
    assert_only(&ir, "BIT0106");
}

#[test]
fn cell_shape_is_bit0106() {
    let (mut ir, m, [a, b, c]) = base();
    let (cell, _) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    let [start, _] = *ir.cells.pins.get(cell.raw());
    ir.cells.pins.set(cell.raw(), [start, 2]);
    assert_only(&ir, "BIT0106");
    let (mut ir, m, [a, b, c]) = base();
    let (_, outs) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    // Two outputs on pin 0.
    ir.nodes.fanin.set(outs[1].node().raw(), [0, 0]);
    assert_only(&ir, "BIT0106");
    let (mut ir, m, [a, b, c]) = base();
    let (cell, _) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    ir.cells.kind.set(cell.raw(), CellKind::HalfAdder);
    assert_only(&ir, "BIT0106");
}

#[test]
fn inst_port_mismatch_is_bit0107() {
    let (mut ir, m, [a, _, _]) = base();
    let l = leaf(&mut ir, true);
    let (i, _) = ir.inst(m, l, "u", &[a]).unwrap();
    // The callee becomes a module with two input ports and one output port.
    let wide = ir.add_module("wide");
    let x = ir.add_input(wide, "x", 0).unwrap();
    ir.add_input(wide, "y", 0).unwrap();
    ir.add_output(wide, "o", 0, x).unwrap();
    ir.insts.callee.set(i.raw(), wide.raw());
    assert_only(&ir, "BIT0107");
    let (mut ir, m, [a, _, _]) = base();
    let l = leaf(&mut ir, true);
    let (i, _) = ir.inst(m, l, "u", &[a]).unwrap();
    ir.insts.callee.set(i.raw(), 99);
    assert_only(&ir, "BIT0107");
    let (mut ir, m, [a, _, _]) = base();
    let l = leaf(&mut ir, true);
    let (_, outs) = ir.inst(m, l, "u", &[a]).unwrap();
    ir.nodes.alive.set(outs[0].node().raw(), false);
    assert_only(&ir, "BIT0107");
}

#[test]
fn dead_dp_region_is_bit0108() {
    let (mut ir, m, [a, b, _]) = base();
    ir.and(m, a, b, Some(DpRegionId::new(9))).unwrap();
    assert_only(&ir, "BIT0108");
    let (mut ir, m, [a, b, _]) = base();
    ir.and(m, a, b, Some(DpRegionId::new(1))).unwrap();
    let mut t = regions(4);
    assert!(verify(&ir, &t).is_ok());
    t.alive.set(1, false);
    let r = verify(&ir, &t);
    assert_eq!(r.diags.len(), 1);
    assert_eq!(r.diags[0].code().as_str(), "BIT0108");
    // A dead row keeps its tag without a diagnostic.
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.and(m, a, b, Some(DpRegionId::new(1))).unwrap();
    ir.kill_node(g.node()).unwrap();
    assert!(verify(&ir, &t).is_ok());
}

#[test]
fn dead_row_region_out_of_range_is_bit0108() {
    // A dead row must still load, so its tag stays in range.
    let (mut ir, m, [a, b, _]) = base();
    let g = ir.and(m, a, b, Some(DpRegionId::new(9))).unwrap();
    ir.kill_node(g.node()).unwrap();
    assert_only(&ir, "BIT0108");
    let (mut ir, m, [a, b, _]) = base();
    let (cell, _) = ir
        .cell(
            m,
            CellKind::HalfAdder,
            lc(0),
            &[a, b],
            Some(DpRegionId::new(9)),
        )
        .unwrap();
    ir.kill_cell(cell).unwrap();
    assert_only(&ir, "BIT0108");
}

#[test]
fn region_faults_are_reported_once_per_region() {
    let (mut ir, m, [a, b, c]) = base();
    let bad = Some(DpRegionId::new(9));
    for l in [a, b, c] {
        ir.and(m, l, l, bad).unwrap();
    }
    assert_eq!(codes(&ir), ["BIT0108"]);
    // Several modules on one region: one report for the region, not one per row.
    let (mut ir, m, [a, b, c]) = base();
    let m2 = ir.add_module("other");
    let x = ir.add_input(m2, "x", 0).unwrap();
    let r = Some(DpRegionId::new(0));
    ir.and(m, a, b, r).unwrap();
    for _ in 0..3 {
        ir.and(m2, x, x, r).unwrap();
    }
    ir.and(m, c, c, r).unwrap();
    assert_eq!(codes(&ir), ["BIT0108"]);
}

#[test]
fn cell_dp_region_is_checked() {
    let (mut ir, m, [a, b, c]) = base();
    ir.cell(
        m,
        CellKind::FullAdder,
        lc(0),
        &[a, b, c],
        Some(DpRegionId::new(8)),
    )
    .unwrap();
    assert!(codes(&ir).iter().all(|c| c == "BIT0108"));
    assert_ne!(codes(&ir).len(), 0);
}

#[test]
fn dp_region_across_modules_is_bit0108() {
    let (mut ir, m, [a, b, _]) = base();
    let r = Some(DpRegionId::new(0));
    ir.and(m, a, b, r).unwrap();
    let m2 = ir.add_module("other");
    let x = ir.add_input(m2, "x", 0).unwrap();
    assert_ok(&ir);
    ir.and(m2, x, x, r).unwrap();
    assert_only(&ir, "BIT0108");
    assert_eq!(codes(&ir).len(), 1);
}

#[test]
fn cell_outputs_out_of_order_is_bit0109() {
    let (mut ir, m, [a, b, c]) = base();
    let (cell, outs) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    ir.nodes.fanin.set(outs[0].node().raw(), [cell.raw(), 1]);
    ir.nodes.fanin.set(outs[1].node().raw(), [cell.raw(), 0]);
    assert_only(&ir, "BIT0109");
}

#[test]
fn cell_outputs_not_contiguous_is_bit0109() {
    let (mut ir, m, [a, b, c]) = base();
    let (_, outs) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    // Another node between the outputs: swap the second output with a later AND.
    let g = ir.and(m, a, b, None).unwrap();
    let f = *ir.nodes.fanin.get(outs[1].node().raw());
    ir.nodes.kind.set(g.node().raw(), NodeKind::CellOut);
    ir.nodes.fanin.set(g.node().raw(), f);
    ir.nodes.kind.set(outs[1].node().raw(), NodeKind::And);
    ir.nodes.fanin.set(outs[1].node().raw(), [a.raw(), b.raw()]);
    // The cell now has outputs at nodes 4 and 6 with node 5 an AND in between.
    assert_only(&ir, "BIT0109");
}

#[test]
fn inst_outputs_out_of_order_is_bit0109() {
    let mut ir = BitIr::new();
    let l = ir.add_module("leaf");
    let x = ir.add_input(l, "x", 0).unwrap();
    ir.add_output(l, "y", 0, x).unwrap();
    ir.add_output(l, "y", 1, x).unwrap();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let (i, outs) = ir.inst(m, l, "u", &[a]).unwrap();
    ir.nodes.fanin.set(outs[0].node().raw(), [i.raw(), 1]);
    ir.nodes.fanin.set(outs[1].node().raw(), [i.raw(), 0]);
    assert_only(&ir, "BIT0109");
}

#[test]
fn tri_row_mismatch_is_bit0110() {
    let (mut ir, m, [a, b, _]) = base();
    let t = ir.add_tri_output(m, "t", 0, a, b, lc(0)).unwrap();
    assert_ok(&ir);
    ir.tris.alive.set(t.raw(), false);
    assert_only(&ir, "BIT0110");
    // Two ports on one row.
    let (mut ir, m, [a, b, _]) = base();
    let t = ir.add_tri_output(m, "t", 0, a, b, lc(0)).unwrap();
    ir.add_tri_output(m, "t", 1, a, b, lc(0)).unwrap();
    ir.ports.driver.set(ir.ports.driver.len() - 1, t.raw());
    assert_only(&ir, "BIT0110");
    // A port that names a row that does not exist.
    let (mut ir, m, [a, b, _]) = base();
    ir.add_tri_output(m, "t", 0, a, b, lc(0)).unwrap();
    ir.ports.driver.set(ir.ports.driver.len() - 1, 5);
    assert_only(&ir, "BIT0110");
    // A row in another module than its port.
    let (mut ir, m, [a, b, _]) = base();
    ir.add_tri_output(m, "t", 0, a, b, lc(0)).unwrap();
    let m2 = ir.add_module("other");
    ir.ports.module.set(ir.ports.module.len() - 1, m2.raw());
    assert_only(&ir, "BIT0110");
}

#[test]
fn instantiated_tri_port_is_bit0112() {
    let (mut ir, m, [a, _, _]) = base();
    // A module with one input and no outputs, instantiated, then swapped for a module with
    // the same ports and a tri-state port.
    let plain = ir.add_module("plain");
    ir.add_input(plain, "x", 0).unwrap();
    let (i, _) = ir.inst(m, plain, "u", &[a]).unwrap();
    let l = ir.add_module("leaf");
    let x = ir.add_input(l, "x", 0).unwrap();
    ir.add_tri_output(l, "t", 0, x, x, lc(0)).unwrap();
    ir.insts.callee.set(i.raw(), l.raw());
    assert_only(&ir, "BIT0112");
    assert_eq!(codes(&ir).len(), 1);
}

#[test]
fn recursive_hierarchy_is_bit0111() {
    let mut ir = BitIr::new();
    let m0 = ir.add_module("a");
    let m1 = ir.add_module("b");
    ir.inst(m0, m1, "u", &[]).unwrap();
    assert_ok(&ir);
    ir.inst(m1, m0, "v", &[]).unwrap();
    assert_only(&ir, "BIT0111");
    assert_eq!(codes(&ir).len(), 1);
    // A module that instantiates itself.
    let mut ir = BitIr::new();
    let m0 = ir.add_module("a");
    let m1 = ir.add_module("b");
    let (i, _) = ir.inst(m0, m1, "u", &[]).unwrap();
    ir.insts.callee.set(i.raw(), m0.raw());
    assert_only(&ir, "BIT0111");
}

#[test]
fn diagnostics_are_sorted() {
    let (mut ir, m, [a, b, c]) = base();
    // Created first, but reported last: a bad region tag (BIT0108) on node 4.
    ir.and(m, a, b, Some(DpRegionId::new(9))).unwrap();
    // Two unsorted ANDs (BIT0102) on nodes 5 and 6, and a bad fanin (BIT0101) on node 7.
    let g5 = ir.and(m, a, c, None).unwrap();
    let g6 = ir.and(m, b, c, None).unwrap();
    let g7 = ir.and(m, a, b, None).unwrap();
    for g in [g6, g5] {
        let f = *ir.nodes.fanin.get(g.node().raw());
        ir.nodes.fanin.set(g.node().raw(), [f[1], f[0]]);
    }
    ir.nodes.fanin.set(g7.node().raw(), [a.raw(), 9000 << 1]);
    let r = verify(&ir, &regions(4));
    let got: Vec<(&str, &str)> = r
        .diags
        .iter()
        .map(|d| {
            (
                d.code().as_str(),
                d.message.split([':', ' ']).next().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(
        got,
        [
            ("BIT0101", "bnode#7"),
            ("BIT0102", "bnode#5"),
            ("BIT0102", "bnode#6"),
            ("BIT0108", "dp_region#9"),
        ]
    );
}

#[test]
fn diagnostics_are_sorted_by_kind_then_id() {
    let (mut ir, m, [a, b, _]) = base();
    ir.add_output(m, "y", 0, a).unwrap();
    let p = ir.add_output(m, "y", 1, b).unwrap();
    // A duplicate bit on port 4, and the node of input a naming port 1.
    ir.ports.bit.set(p.raw(), 0);
    ir.nodes.fanin.set(a.node().raw(), [1, 0]);
    let r = verify(&ir, &regions(4));
    let got: Vec<&str> = r
        .diags
        .iter()
        .map(|d| d.message.split(':').next().unwrap_or_default())
        .collect();
    // Nodes come before ports, whatever their IDs.
    assert_eq!(got, ["bnode#1", "bport#0", "bport#4"]);
}

#[test]
fn verifier_survives_out_of_range_values() {
    let (mut ir, m, [a, b, c]) = base();
    let (s, _) = ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    ir.cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    let l = leaf(&mut ir, true);
    ir.inst(m, l, "u", &[a]).unwrap();
    ir.add_tri_output(m, "t", 0, a, b, lc(0)).unwrap();
    ir.add_output(m, "y", 0, a).unwrap();
    // Out-of-range values in every slot.
    ir.seqs.node.set(s.raw(), 1 << 30);
    ir.cells.pins.set(0, [1 << 30, 3]);
    ir.insts.pins.set(0, [1 << 30, 1]);
    ir.insts.callee.set(0, 1 << 30);
    ir.insts.module.set(0, 1 << 30);
    ir.tris.module.set(0, 1 << 30);
    ir.ports.module.set(0, 1 << 30);
    ir.ports.name.set(1, 1 << 30);
    ir.nodes.module.set(a.node().raw(), 1 << 30);
    assert!(!verify(&ir, &regions(4)).is_ok());
}

// ---- the builder's normal output always verifies ----

#[derive(Clone, Debug)]
pub(crate) enum Op {
    Input,
    And(usize, usize, bool, bool, Option<u8>),
    Xor(usize, usize, bool, bool, Option<u8>),
    Dff(usize, usize, usize, u8, Option<u8>),
    Latch(usize, usize),
    Gate(usize, usize, usize),
    SetData(usize, usize),
    Cell(u8, [usize; 5], Option<u8>),
    Output(u8, usize),
    Tri(u8, usize, usize),
    Kill(usize),
    KillCell(usize),
    KillInst(usize),
    Inst([usize; 4]),
    Replace(usize, usize, bool),
    SetFanin(usize, usize, usize, bool),
}

pub(crate) fn op() -> impl Strategy<Value = Op> {
    let r = proptest::option::of(0u8..2);
    let ix = 0usize..64;
    prop_oneof![
        Just(Op::Input),
        (
            ix.clone(),
            ix.clone(),
            any::<bool>(),
            any::<bool>(),
            r.clone()
        )
            .prop_map(|(a, b, x, y, r)| Op::And(a, b, x, y, r)),
        (
            ix.clone(),
            ix.clone(),
            any::<bool>(),
            any::<bool>(),
            r.clone()
        )
            .prop_map(|(a, b, x, y, r)| Op::Xor(a, b, x, y, r)),
        (ix.clone(), ix.clone(), ix.clone(), 0u8..8, r.clone())
            .prop_map(|(a, b, c, k, r)| Op::Dff(a, b, c, k, r)),
        (ix.clone(), ix.clone()).prop_map(|(a, b)| Op::Latch(a, b)),
        (ix.clone(), ix.clone(), ix.clone()).prop_map(|(a, b, c)| Op::Gate(a, b, c)),
        (ix.clone(), ix.clone()).prop_map(|(a, b)| Op::SetData(a, b)),
        (
            0u8..4,
            [ix.clone(), ix.clone(), ix.clone(), ix.clone(), ix.clone()],
            r
        )
            .prop_map(|(k, v, r)| Op::Cell(k, v, r)),
        (0u8..3, ix.clone()).prop_map(|(n, a)| Op::Output(n, a)),
        (0u8..3, ix.clone(), ix.clone()).prop_map(|(n, a, b)| Op::Tri(n, a, b)),
        ix.clone().prop_map(Op::Kill),
        ix.clone().prop_map(Op::KillCell),
        ix.clone().prop_map(Op::KillInst),
        [ix.clone(), ix.clone(), ix.clone(), ix.clone()].prop_map(Op::Inst),
        (ix.clone(), ix.clone(), any::<bool>()).prop_map(|(a, b, n)| Op::Replace(a, b, n)),
        (ix.clone(), 0usize..2, ix, any::<bool>())
            .prop_map(|(n, i, l, c)| Op::SetFanin(n, i, l, c)),
    ]
}

pub(crate) struct Run {
    m: BModuleId,
    /// The module an `inst` op instantiates, when allowed.
    callee: Option<BModuleId>,
    /// The first region tag of this module.
    region_base: u32,
    /// Allows tri-state ports (the module is never instantiated).
    tri: bool,
    bits: BTreeMap<String, u32>,
    seqs: Vec<SeqId>,
}

impl Run {
    fn next_bit(&mut self, name: &str) -> u32 {
        let b = self.bits.entry(name.to_owned()).or_insert(0);
        *b += 1;
        *b - 1
    }

    fn lit(&self, ir: &BitIr, i: usize, neg: bool) -> Lit {
        let mut c = vec![Lit::FALSE];
        c.extend(ir.nodes_of(self.m).into_iter().map(|n| Lit::new(n, false)));
        let l = c[i % c.len()];
        if neg { l.not() } else { l }
    }

    fn tag(&self, r: Option<u8>) -> Option<DpRegionId> {
        r.map(|r| DpRegionId::new(self.region_base + u32::from(r)))
    }

    #[allow(clippy::too_many_lines, reason = "one arm per operation")]
    fn apply(&mut self, ir: &mut BitIr, op: &Op) {
        let m = self.m;
        match *op {
            Op::Input => {
                let bit = self.next_bit("in");
                ir.add_input(m, "in", bit).unwrap();
            }
            Op::And(a, b, x, y, r) => {
                let (a, b) = (self.lit(ir, a, x), self.lit(ir, b, y));
                ir.and(m, a, b, self.tag(r)).unwrap();
            }
            Op::Xor(a, b, x, y, r) => {
                let (a, b) = (self.lit(ir, a, x), self.lit(ir, b, y));
                ir.xor(m, a, b, self.tag(r)).unwrap();
            }
            Op::Dff(a, b, c, k, r) => {
                let (clk, d, e) = (
                    self.lit(ir, a, false),
                    self.lit(ir, b, false),
                    self.lit(ir, c, true),
                );
                let spec = DffSpec {
                    clk,
                    d,
                    en: (k & 1 != 0).then_some(e),
                    async_ctrl: (k & 2 != 0).then_some((e, SetReset::Set)),
                    sync_ctrl: (k & 4 != 0).then_some((d, SetReset::Reset)),
                };
                let name = format!("s{}", self.seqs.len());
                let (s, _) = ir.dff(m, spec, &name, self.tag(r)).unwrap();
                self.seqs.push(s);
            }
            Op::Latch(a, b) => {
                let (a, b) = (self.lit(ir, a, false), self.lit(ir, b, true));
                let name = format!("s{}", self.seqs.len());
                let (s, _) = ir.latch(m, a, b, &name, None).unwrap();
                self.seqs.push(s);
            }
            Op::Gate(a, b, c) => {
                let (a, b, c) = (
                    self.lit(ir, a, false),
                    self.lit(ir, b, false),
                    self.lit(ir, c, false),
                );
                let name = format!("s{}", self.seqs.len());
                let (s, _) = ir.clock_gate(m, a, b, c, &name, None).unwrap();
                self.seqs.push(s);
            }
            Op::SetData(s, d) => {
                if !self.seqs.is_empty() {
                    let s = self.seqs[s % self.seqs.len()];
                    let d = self.lit(ir, d, true);
                    // A killed element refuses.
                    let _ = ir.set_seq_data(s, d);
                }
            }
            Op::Cell(k, v, r) => {
                if k == 3 {
                    // A fixed cell: two inputs on master pins 4 and 1, outputs on 7 and 2.
                    let pins = [
                        (4, self.lit(ir, v[0], false)),
                        (1, self.lit(ir, v[1], true)),
                    ];
                    let name = format!("f{}", ir.cell_count());
                    ir.fixed_cell(m, LibCellId::new(0), &name, &pins, &[7, 2], self.tag(r))
                        .unwrap();
                    return;
                }
                let kind = [
                    CellKind::FullAdder,
                    CellKind::HalfAdder,
                    CellKind::Compressor42,
                ][usize::from(k)];
                let n_in = kind.input_count().unwrap() as usize;
                let ins: Vec<Lit> = (0..n_in).map(|i| self.lit(ir, v[i], false)).collect();
                ir.cell(m, kind, LibCellId::new(0), &ins, self.tag(r))
                    .unwrap();
            }
            Op::Output(n, a) => {
                let name = format!("y{n}");
                let bit = self.next_bit(&name);
                let d = self.lit(ir, a, false);
                ir.add_output(m, &name, bit, d).unwrap();
            }
            Op::Tri(n, a, b) => {
                if self.tri {
                    let name = format!("t{n}");
                    let bit = self.next_bit(&name);
                    let (en, d) = (self.lit(ir, a, false), self.lit(ir, b, false));
                    ir.add_tri_output(m, &name, bit, en, d, LibCellId::new(1))
                        .unwrap();
                }
            }
            Op::Kill(n) => {
                let ns = ir.nodes_of(m);
                if !ns.is_empty() {
                    let _ = ir.kill_node(ns[n % ns.len()]);
                }
            }
            Op::KillCell(n) => {
                let cs = ir.cells_of(m);
                if !cs.is_empty() {
                    let _ = ir.kill_cell(cs[n % cs.len()]);
                }
            }
            Op::KillInst(n) => {
                let is = ir.insts_of(m);
                if !is.is_empty() {
                    let _ = ir.kill_inst(is[n % is.len()]);
                }
            }
            // Edits keep every edge from a lower to a higher node ID, so they never make a
            // loop through logic.
            Op::Replace(a, b, neg) => {
                let old = self.lit(ir, a, false);
                let new = self.lit(ir, b, neg);
                if old.node().raw() != 0 && new.node() < old.node() {
                    let _ = ir.replace_uses(old, new);
                }
            }
            Op::SetFanin(n, i, l, neg) => {
                let gates: Vec<NodeId> = ir
                    .nodes_of(m)
                    .into_iter()
                    .filter(|&g| matches!(ir.node_kind(g), NodeKind::And | NodeKind::Xor))
                    .collect();
                if !gates.is_empty() {
                    let g = gates[n % gates.len()];
                    let l = self.lit(ir, l, neg);
                    if l.node() < g {
                        ir.set_fanin(g, i, l).unwrap();
                    }
                }
            }
            Op::Inst(v) => {
                if let Some(callee) = self.callee {
                    let n_in = ir
                        .ports_of(callee)
                        .into_iter()
                        .filter(|p| *ir.ports.dir.get(p.raw()) == BitPortDir::In)
                        .count();
                    let ins: Vec<Lit> = (0..n_in)
                        .map(|i| self.lit(ir, v[i % 4] + i, false))
                        .collect();
                    let name = format!("u{}", ir.insts.alive.len());
                    ir.inst(m, callee, &name, &ins).unwrap();
                }
            }
        }
    }
}

/// A Bit IR of two modules built from the operations: the callee `leaf` and the caller `top`,
/// which is never instantiated and so may have tri-state ports. The regions 0 and 1 tag the
/// first module, 2 and 3 the second.
pub(crate) fn generated(ops0: &[Op], ops1: &[Op]) -> BitIr {
    let mut ir = BitIr::new();
    let m0 = ir.add_module("leaf");
    let m1 = ir.add_module("top");
    let new_run = |m, callee, region_base, tri| Run {
        m,
        callee,
        region_base,
        tri,
        bits: BTreeMap::new(),
        seqs: Vec::new(),
    };
    // The callee is built first and is never a tri-state module.
    let mut r0 = new_run(m0, None, 0, false);
    for o in ops0 {
        r0.apply(&mut ir, o);
    }
    let mut r1 = new_run(m1, Some(m0), 2, true);
    for o in ops1 {
        r1.apply(&mut ir, o);
    }
    ir
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn verify_accepts_builder_output(
        ops0 in proptest::collection::vec(op(), 0..30),
        ops1 in proptest::collection::vec(op(), 0..40),
    ) {
        let ir = generated(&ops0, &ops1);
        let r = verify(&ir, &regions(4));
        prop_assert!(r.is_ok(), "{:?}", r.diags.iter().map(|d| (d.code().as_str(), d.message.clone())).collect::<Vec<_>>());
    }
}

fn fixed_base() -> (BitIr, BModuleId, CellId, Vec<Lit>) {
    let (mut ir, m, [a, b, c]) = base();
    let (cell, outs) = ir
        .fixed_cell(m, lc(2), "u_cg", &[(5, a), (1, b), (2, c)], &[7, 3], None)
        .unwrap();
    (ir, m, cell, outs)
}

#[test]
fn fixed_cell_verifies() {
    let (ir, ..) = fixed_base();
    assert_ok(&ir);
}

#[test]
fn fixed_cell_pin_rows_checked() {
    // A row too many in the pool.
    let (mut ir, ..) = fixed_base();
    ir.cells.master_pin.push(9);
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0402");
    assert!(
        r.diags[0]
            .message
            .contains("own 5 master pin rows, but the pool has 6"),
        "{}",
        r.diags[0].message
    );
    // A pool too short for the rows the cell owns.
    let (mut ir, ..) = fixed_base();
    let mut short = craft_db::Column::new();
    for k in 0..4 {
        short.push(*ir.cells.master_pin.get(k));
    }
    ir.cells.master_pin = short;
    assert_only(&ir, "BIT0402");
    // The output count disagrees with the rows, so the rows no longer fit.
    let (mut ir, _, cell, _) = fixed_base();
    ir.cells.n_out.set(cell.raw(), 3);
    let r = verify(&ir, &regions(4));
    assert!(
        r.diags.iter().any(|d| d.code().as_str() == "BIT0402"
            && d.message
                .contains("own 6 master pin rows, but the pool has 5")),
        "{:?}",
        r.diags
    );
    // The input count disagrees with the rows.
    let (mut ir, _, cell, _) = fixed_base();
    let [start, _] = *ir.cells.pins.get(cell.raw());
    ir.cells.pins.set(cell.raw(), [start, 2]);
    assert_only(&ir, "BIT0402");
    // The derived start is wrong.
    let (mut ir, _, cell, _) = fixed_base();
    ir.cells.master_start.set(cell.raw(), 1);
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags[0].code().as_str(), "BIT0402");
    assert!(
        r.diags[0].message.contains("do not start where"),
        "{}",
        r.diags[0].message
    );
}

#[test]
fn fixed_cell_names_are_bit0404() {
    // An empty name.
    let (mut ir, m, [a, ..]) = base();
    ir.fixed_cell(m, lc(2), "", &[(0, a)], &[1], None).unwrap();
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0404");
    assert!(
        r.diags[0].message.contains("has no name"),
        "{}",
        r.diags[0].message
    );
    // Two fixed cells, or a fixed cell and an instance, with one name.
    let (mut ir, m, [a, ..]) = base();
    ir.fixed_cell(m, lc(2), "u", &[(0, a)], &[1], None).unwrap();
    ir.fixed_cell(m, lc(2), "u", &[(0, a)], &[1], None).unwrap();
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0404");
    assert!(
        r.diags[0]
            .message
            .contains("`u` is also the name of bcell#0"),
        "{}",
        r.diags[0].message
    );
    let (mut ir, m, [a, ..]) = base();
    let l = leaf(&mut ir, true);
    ir.fixed_cell(m, lc(2), "u", &[(0, a)], &[1], None).unwrap();
    ir.inst(m, l, "u", &[a]).unwrap();
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert!(
        r.diags[0]
            .message
            .contains("`u` is also the name of bcell#0"),
        "{}",
        r.diags[0].message
    );
    // The same name in another module is fine, and so is a killed cell.
    let (mut ir, m, [a, ..]) = base();
    let (dead, _) = ir.fixed_cell(m, lc(2), "u", &[(0, a)], &[1], None).unwrap();
    ir.kill_cell(dead).unwrap();
    ir.fixed_cell(m, lc(2), "u", &[(0, a)], &[1], None).unwrap();
    let n = ir.add_module("n");
    let x = ir.add_input(n, "x", 0).unwrap();
    ir.fixed_cell(n, lc(2), "u", &[(0, x)], &[1], None).unwrap();
    assert_ok(&ir);
}

#[test]
fn fixed_cell_master_pins_are_distinct_bit0405() {
    let (mut ir, m, [a, b, _]) = base();
    ir.fixed_cell(m, lc(2), "ok", &[(0, a), (1, b)], &[2, 3], None)
        .unwrap();
    assert_ok(&ir);
    // Two inputs on one pin.
    ir.fixed_cell(m, lc(2), "twice", &[(4, a), (4, b)], &[5], None)
        .unwrap();
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0405");
    assert!(
        r.diags[0].message.contains("master pin 4 is used twice"),
        "{}",
        r.diags[0].message
    );
    // An output on the pin of an input.
    let (mut ir, m, [a, ..]) = base();
    ir.fixed_cell(m, lc(2), "x", &[(7, a)], &[7], None).unwrap();
    assert_only(&ir, "BIT0405");
}

#[test]
fn fixed_cell_output_nodes_follow_n_out() {
    // A fixed cell with a missing output node has the shape fault of every cell.
    let (mut ir, _, _, outs) = fixed_base();
    ir.nodes.alive.set(outs[1].node().raw(), false);
    assert_only(&ir, "BIT0106");
    // A cell that is not fixed must keep the output count of its kind.
    let (mut ir, m, [a, b, c]) = base();
    let (cell, _) = ir
        .cell(m, CellKind::FullAdder, lc(0), &[a, b, c], None)
        .unwrap();
    ir.cells.n_out.set(cell.raw(), 3);
    let r = verify(&ir, &regions(4));
    assert!(
        r.diags.iter().any(|d| d.code().as_str() == "BIT0106"
            && d.message.contains("3 output pins, a FullAdder cell has 2")),
        "{:?}",
        r.diags
    );
}

#[test]
fn duplicate_seq_name_is_bit0403() {
    let (mut ir, m, [a, b, c]) = base();
    ir.dff(m, dff_spec(a, b), "r[0]", None).unwrap();
    ir.latch(m, a, c, "r[0]", None).unwrap();
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0403");
    assert!(
        r.diags[0].message.contains("`r[0]` is also the name of"),
        "{}",
        r.diags[0].message
    );
    // The same name in another module is fine; on a dead element it is fine too.
    let (mut ir, m, [a, b, c]) = base();
    ir.dff(m, dff_spec(a, b), "r", None).unwrap();
    let n = ir.add_module("n");
    let x = ir.add_input(n, "x", 0).unwrap();
    ir.latch(n, x, x, "r", None).unwrap();
    assert_ok(&ir);
    let (_, q) = ir.clock_gate(m, a, b, c, "r", None).unwrap();
    assert_only(&ir, "BIT0403");
    ir.kill_node(q.node()).unwrap();
    assert_ok(&ir);
}

#[test]
fn missing_seq_name_is_bit0403() {
    let (mut ir, m, [a, b, _]) = base();
    ir.dff(m, dff_spec(a, b), "", None).unwrap();
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0403");
    assert!(
        r.diags[0].message.contains("has no name"),
        "{}",
        r.diags[0].message
    );
}

#[test]
fn arith_ports_of_a_dead_region_are_bit0123_and_of_a_foreign_node_bit0122() {
    use craft_db::Role;
    // Boundary literals of a region the table does not have.
    let (mut ir, m, [a, _, _]) = base();
    ir.set_arith_ports(m, DpRegionId::new(9), vec![(Role::A(0), a)]);
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0124");
    assert!(
        r.diags[0].message.contains("is not a live region"),
        "{}",
        r.diags[0].message
    );
    // A literal on a node of another module.
    let (mut ir, m, _) = base();
    let n = ir.add_module("n");
    let x = ir.add_input(n, "x", 0).unwrap();
    ir.set_arith_ports(m, DpRegionId::new(1), vec![(Role::Sum(0), x)]);
    let r = verify(&ir, &regions(4));
    assert_eq!(r.diags.len(), 1, "{:?}", r.diags);
    assert_eq!(r.diags[0].code().as_str(), "BIT0123");
    assert!(
        r.diags[0].message.contains("which is not a node of module"),
        "{}",
        r.diags[0].message
    );
    // A live region with a literal of its own module verifies.
    let (mut ir, m, [a, _, _]) = base();
    ir.set_arith_ports(m, DpRegionId::new(1), vec![(Role::A(0), a)]);
    assert_ok(&ir);
}
