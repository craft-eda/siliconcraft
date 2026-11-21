//! Tests of the builder and the edits.
#![allow(
    clippy::many_single_char_names,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use proptest::prelude::*;
use sc_core::id::{DpRegionId, LibCellId};

use crate::*;

fn lc(n: u32) -> LibCellId {
    LibCellId::new(n)
}

fn code(d: &sc_api::diag::Diagnostic) -> &str {
    d.code().as_str()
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

#[test]
fn codes_are_pinned() {
    let kinds = [
        (NodeKind::Const0, 0),
        (NodeKind::Input, 1),
        (NodeKind::And, 2),
        (NodeKind::Xor, 3),
        (NodeKind::Dff, 4),
        (NodeKind::Latch, 5),
        (NodeKind::ClockGate, 6),
        (NodeKind::CellOut, 7),
        (NodeKind::InstOut, 8),
    ];
    for (k, c) in kinds {
        assert_eq!(k.code(), c);
        assert_eq!(NodeKind::from_code(c), Some(k));
    }
    assert_eq!(NodeKind::ALL.len(), 9);
    assert_eq!(NodeKind::from_code(9), None);
    assert_eq!(NodeKind::from_code(255), None);

    let dirs = [
        (BitPortDir::In, 0),
        (BitPortDir::Out, 1),
        (BitPortDir::TriOut, 2),
        (BitPortDir::Inout, 3),
    ];
    for (d, c) in dirs {
        assert_eq!(d.code(), c);
        assert_eq!(BitPortDir::from_code(c), Some(d));
    }
    assert_eq!(BitPortDir::from_code(4), None);

    let cells = [
        (CellKind::FullAdder, 1, 3, 2),
        (CellKind::HalfAdder, 2, 2, 2),
        (CellKind::Compressor42, 3, 5, 3),
    ];
    for (k, c, i, o) in cells {
        assert_eq!(k.code(), c);
        assert_eq!(CellKind::from_code(c), Some(k));
        assert_eq!((k.input_count(), k.output_count()), (Some(i), Some(o)));
    }
    // A fixed cell has the pin counts it was built with.
    assert_eq!(CellKind::Fixed.code(), 4);
    assert_eq!(CellKind::from_code(4), Some(CellKind::Fixed));
    assert_eq!(CellKind::Fixed.input_count(), None);
    assert_eq!(CellKind::Fixed.output_count(), None);
    assert_eq!(CellKind::from_code(0), None);
    assert_eq!(CellKind::from_code(5), None);

    assert_eq!((ASYNC_SETS, SYNC_SETS), (1, 2));
    assert_eq!(NONE, u32::MAX);
    assert_eq!(MAX_NODES, (1 << 31) - 1);
}

#[test]
fn and_sorts_fanins() {
    let (mut ir, m, [a, b, _]) = base();
    assert!(a.raw() < b.raw());
    let y = ir.and(m, b, a, None).unwrap();
    assert_eq!(ir.node_kind(y.node()), NodeKind::And);
    assert_eq!(ir.fanins(y.node()), [a, b]);
    assert!(!y.is_compl());
    // No hashing: the same AND again is a new node.
    let z = ir.and(m, a, b, None).unwrap();
    assert_ne!(y.node(), z.node());
}

#[test]
fn xor_pushes_complement() {
    let (mut ir, m, [a, b, _]) = base();
    let x = ir.xor(m, a.not(), b, None).unwrap();
    assert!(x.is_compl());
    assert_eq!(ir.node_kind(x.node()), NodeKind::Xor);
    assert_eq!(ir.fanins(x.node()), [a, b]);
    let y = ir.xor(m, a.not(), b.not(), None).unwrap();
    assert!(!y.is_compl());
    assert_eq!(ir.fanins(y.node()), [a, b]);
}

#[test]
fn builder_checks_fanins() {
    let (mut ir, m, [a, b, _]) = base();
    let other = ir.add_module("other");
    let x = ir.add_input(other, "x", 0).unwrap();
    // Another module.
    assert_eq!(code(&ir.and(m, a, x, None).unwrap_err()), "BIT0101");
    // Out of range, and the NONE literal.
    let far = Lit::new(NodeId::new(999), false);
    assert_eq!(code(&ir.and(m, a, far, None).unwrap_err()), "BIT0101");
    assert_eq!(
        code(&ir.xor(m, a, Lit::from_raw(NONE), None).unwrap_err()),
        "BIT0101"
    );
    // The constant is in no module and is allowed everywhere.
    assert!(ir.and(m, a, Lit::TRUE, None).is_ok());
    // A dead node.
    let y = ir.and(m, a, b, None).unwrap();
    ir.kill_node(y.node()).unwrap();
    assert_eq!(code(&ir.and(m, y, a, None).unwrap_err()), "BIT0101");
    // A dead module.
    assert!(ir.and(BModuleId::new(9), a, b, None).is_err());
}

#[test]
fn cell_outputs_are_contiguous() {
    let (mut ir, m, [a, b, c]) = base();
    let (id, outs) = ir
        .cell(m, CellKind::FullAdder, lc(7), &[a, b, c], None)
        .unwrap();
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[1].node().raw(), outs[0].node().raw() + 1);
    for (pin, o) in outs.iter().enumerate() {
        assert!(!o.is_compl());
        assert_eq!(ir.node_kind(o.node()), NodeKind::CellOut);
        assert_eq!(
            *ir.nodes.fanin.get(o.node().raw()),
            [id.raw(), u32::try_from(pin).unwrap()]
        );
    }
    assert_eq!(ir.cell_inputs(id), vec![a, b, c]);
    assert_eq!(ir.cell_kind(id), CellKind::FullAdder);
    assert_eq!(ir.cell_libcell(id), lc(7));

    let d = ir.add_input(m, "d", 0).unwrap();
    let e = ir.add_input(m, "e", 0).unwrap();
    let (_, outs) = ir
        .cell(m, CellKind::Compressor42, lc(8), &[a, b, c, d, e], None)
        .unwrap();
    assert_eq!(outs.len(), 3);
    let n0 = outs[0].node().raw();
    assert_eq!(
        [outs[1].node().raw(), outs[2].node().raw()],
        [n0 + 1, n0 + 2]
    );
    let (_, outs) = ir
        .cell(m, CellKind::HalfAdder, lc(9), &[a, b], None)
        .unwrap();
    assert_eq!(outs.len(), 2);

    let before = ir.node_count();
    let err = ir
        .cell(m, CellKind::FullAdder, lc(7), &[a, b], None)
        .unwrap_err();
    assert_eq!(code(&err), "BIT0106");
    assert_eq!(ir.node_count(), before);
}

#[test]
fn dff_spec_is_stored() {
    let (mut ir, m, [clk, d, en]) = base();
    let rst = ir.add_input(m, "rst", 0).unwrap();
    let srst = ir.add_input(m, "srst", 0).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: Some(en),
        async_ctrl: Some((rst.not(), SetReset::Set)),
        sync_ctrl: Some((srst, SetReset::Reset)),
    };
    let (seq, q) = ir.dff(m, spec, "r", None).unwrap();
    assert_eq!(ir.node_kind(q.node()), NodeKind::Dff);
    assert_eq!(*ir.seqs.ctrl.get(seq.raw()), [clk.raw(), en.raw()]);
    assert_eq!(*ir.seqs.data.get(seq.raw()), d.raw());
    assert_eq!(*ir.seqs.async_.get(seq.raw()), rst.not().raw());
    assert_eq!(*ir.seqs.sync.get(seq.raw()), srst.raw());
    assert_eq!(*ir.seqs.flags.get(seq.raw()), 0b01);
    assert_eq!(*ir.nodes.fanin.get(q.node().raw()), [seq.raw(), 0]);
    let info = ir.seq_info(seq);
    assert_eq!(info.kind, NodeKind::Dff);
    assert_eq!(info.node, q.node());
    assert_eq!(info.clk, Some(clk));
    assert_eq!(info.en, Some(en));
    assert_eq!(info.async_ctrl, Some((rst.not(), SetReset::Set)));
    assert_eq!(info.sync_ctrl, Some((srst, SetReset::Reset)));

    // Optional fields are NONE, and a sync set sets bit 1.
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: Some((srst, SetReset::Set)),
    };
    let (s2, _) = ir.dff(m, spec, "r", None).unwrap();
    assert_eq!(*ir.seqs.ctrl.get(s2.raw()), [clk.raw(), NONE]);
    assert_eq!(*ir.seqs.async_.get(s2.raw()), NONE);
    assert_eq!(*ir.seqs.flags.get(s2.raw()), 0b10);

    // Latch and clock gate.
    let (l, q) = ir.latch(m, en, d, "l", None).unwrap();
    assert_eq!(ir.node_kind(q.node()), NodeKind::Latch);
    assert_eq!(*ir.seqs.ctrl.get(l.raw()), [en.raw(), NONE]);
    assert_eq!(ir.seq_info(l).clk, None);
    let te = ir.add_input(m, "te", 0).unwrap();
    let (g, q) = ir.clock_gate(m, clk, en, te, "g", None).unwrap();
    assert_eq!(ir.node_kind(q.node()), NodeKind::ClockGate);
    assert_eq!(*ir.seqs.ctrl.get(g.raw()), [clk.raw(), en.raw()]);
    assert_eq!(*ir.seqs.data.get(g.raw()), te.raw());
}

#[test]
fn set_seq_data_closes_feedback() {
    let (mut ir, m, [clk, _, _]) = base();
    let spec = DffSpec {
        clk,
        d: Lit::FALSE,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (seq, q) = ir.dff(m, spec, "r", None).unwrap();
    ir.set_seq_data(seq, q.not()).unwrap();
    assert_eq!(*ir.seqs.data.get(seq.raw()), q.not().raw());
    let (other, _) = {
        let o = ir.add_module("o");
        let x = ir.add_input(o, "x", 0).unwrap();
        (x, o)
    };
    assert_eq!(code(&ir.set_seq_data(seq, other).unwrap_err()), "BIT0101");
}

#[test]
fn node_limit_is_bit0002() {
    let (mut ir, m, [a, b, c]) = base();
    ir.set_max_nodes_for_test(ir.node_count() + 1);
    assert!(ir.and(m, a, b, None).is_ok());
    let n = ir.node_count();
    assert_eq!(code(&ir.and(m, a, c, None).unwrap_err()), "BIT0002");
    assert_eq!(code(&ir.add_input(m, "z", 0).unwrap_err()), "BIT0002");
    assert_eq!(ir.node_count(), n);

    // A cell with two outputs needs room for both; nothing is created otherwise.
    let (mut ir, m, [a, b, c]) = base();
    ir.set_max_nodes_for_test(ir.node_count() + 1);
    let err = ir
        .cell(m, CellKind::FullAdder, lc(1), &[a, b, c], None)
        .unwrap_err();
    assert_eq!(code(&err), "BIT0002");
    assert_eq!(ir.node_count(), 4);
    assert_eq!(ir.cell_count(), 0);
}

#[test]
fn tri_output_binds_cell() {
    let (mut ir, m, [en, data, _]) = base();
    let t = ir.add_tri_output(m, "pad", 3, en, data, lc(5)).unwrap();
    let ports = ir.ports_of(m);
    let p = *ports.last().unwrap();
    assert_eq!(*ir.ports.dir.get(p.raw()), BitPortDir::TriOut);
    assert_eq!(*ir.ports.driver.get(p.raw()), t.raw());
    assert_eq!(*ir.ports.bit.get(p.raw()), 3);
    assert_eq!(ir.str(BStrId::new(*ir.ports.name.get(p.raw()))), "pad");
    assert_eq!(ir.tri_en(t), en);
    assert_eq!(ir.tri_data(t), data);
    assert_eq!(ir.tri_cell(t), lc(5));
}

#[test]
fn inst_of_tri_module_is_bit0112() {
    let (mut ir, m, [en, _, _]) = base();
    let o = ir.add_module("o");
    let inner = ir.add_input(o, "x", 0).unwrap();
    ir.add_output(o, "y", 0, inner).unwrap();
    ir.add_tri_output(o, "t", 0, inner, inner, lc(5)).unwrap();
    assert_eq!(code(&ir.inst(m, o, "u", &[en]).unwrap_err()), "BIT0112");
    assert_eq!(ir.insts_of(m).len(), 0);
}

#[test]
fn tri_on_instantiated_module_is_bit0112() {
    let (mut ir, m, [en, data, _]) = base();
    let o = ir.add_module("o");
    let inner = ir.add_input(o, "x", 0).unwrap();
    let (i, _) = ir.inst(m, o, "u", &[en]).unwrap();
    let err = ir.add_tri_output(o, "t", 0, inner, inner, lc(5));
    assert_eq!(code(&err.unwrap_err()), "BIT0112");
    // Another module is not affected, and a killed instance frees its callee.
    assert!(ir.add_tri_output(m, "t", 0, en, data, lc(5)).is_ok());
    ir.kill_inst(i).unwrap();
    assert!(ir.add_tri_output(o, "t", 0, inner, inner, lc(5)).is_ok());
}

#[test]
fn port_on_instantiated_module_is_bit0107() {
    let (mut ir, m, [a, _, _]) = base();
    let o = ir.add_module("o");
    let x = ir.add_input(o, "x", 0).unwrap();
    let (i, _) = ir.inst(m, o, "u", &[a]).unwrap();
    assert_eq!(code(&ir.add_input(o, "z", 0).unwrap_err()), "BIT0107");
    assert_eq!(code(&ir.add_output(o, "y", 0, x).unwrap_err()), "BIT0107");
    assert_eq!(ir.ports_of(o).len(), 1);
    ir.kill_inst(i).unwrap();
    assert!(ir.add_input(o, "z", 0).is_ok());
    assert!(ir.add_output(o, "y", 0, x).is_ok());
}

#[test]
fn the_vector_mark_is_for_a_port_of_one_bit() {
    let (mut ir, m, [a, b, _]) = base();
    let px = ir.ports_of(m)[0];
    assert!(!ir.port_info(px).vector);
    ir.set_port_vector(px).unwrap();
    assert!(ir.port_info(px).vector);
    assert!(!ir.port_info(ir.ports_of(m)[1]).vector);
    let before = ir.clone();
    // A name with a second bit is a vector already.
    ir.add_input(m, "a", 1).unwrap();
    let e = ir.set_port_vector(px).unwrap_err();
    assert_eq!(code(&e), "BIT0104");
    assert!(e.message.contains("a[0]"), "{}", e.message);
    // Another bit than bit 0 takes no mark either.
    let hi = ir.ports_of(m)[3];
    assert_eq!(code(&ir.set_port_vector(hi).unwrap_err()), "BIT0104");
    assert!(!ir.content_eq(&before));
    // The mark is part of the content.
    let (mut one, m1, _) = base();
    let (other, _, _) = base();
    assert!(one.content_eq(&other));
    one.set_port_vector(one.ports_of(m1)[0]).unwrap();
    assert!(!one.content_eq(&other));
    let _ = (a, b);
}

#[test]
fn the_verifier_refuses_a_mark_on_a_port_of_two_bits() {
    let (mut ir, m, _) = base();
    ir.add_input(m, "a", 1).unwrap();
    // The builder refuses it; a damaged value is what the verifier sees.
    let first = ir.ports_of(m)[0];
    ir.ports.vector.set(first.raw(), 1);
    let report = verify(&ir, &sc_db::tables::DpRegionTable::default());
    let d = report
        .diags
        .iter()
        .find(|d| d.message.contains("has the vector mark"))
        .unwrap_or_else(|| panic!("{:?}", report.diags));
    assert_eq!(code(d), "BIT0104");
    assert!(d.message.contains("`a`"), "{}", d.message);
}

#[test]
fn port_bits_ascend() {
    let (mut ir, m, [a, b, _]) = base();
    // The inputs a, b, c are bit 0 of their own names.
    assert_eq!(code(&ir.add_input(m, "a", 0).unwrap_err()), "BIT0104");
    assert!(ir.add_input(m, "a", 1).is_ok());
    assert_eq!(code(&ir.add_input(m, "a", 1).unwrap_err()), "BIT0104");
    assert_eq!(code(&ir.add_input(m, "a", 0).unwrap_err()), "BIT0104");
    assert!(ir.add_output(m, "y", 4, a).is_ok());
    assert_eq!(code(&ir.add_output(m, "y", 4, b).unwrap_err()), "BIT0104");
    assert_eq!(code(&ir.add_output(m, "y", 3, b).unwrap_err()), "BIT0104");
    assert!(ir.add_output(m, "y", 5, b).is_ok());
    // Outputs and tri-state outputs share a class; inputs are another class.
    assert_eq!(
        code(&ir.add_tri_output(m, "y", 5, a, b, lc(0)).unwrap_err()),
        "BIT0104"
    );
    assert!(ir.add_tri_output(m, "y", 6, a, b, lc(0)).is_ok());
    assert!(ir.add_output(m, "a", 0, a).is_ok());
    // A refusal leaves no node and no port behind.
    let (nodes, ports) = (ir.node_count(), ir.ports_of(m).len());
    let _ = ir.add_input(m, "a", 0);
    assert_eq!((ir.node_count(), ir.ports_of(m).len()), (nodes, ports));
    // The other module has its own bits.
    let o = ir.add_module("o");
    assert!(ir.add_input(o, "a", 0).is_ok());
}

#[test]
fn self_inst_is_bit0111() {
    let (mut ir, m, _) = base();
    assert_eq!(code(&ir.inst(m, m, "u", &[]).unwrap_err()), "BIT0111");
}

#[test]
fn inst_checks_shape() {
    let (mut ir, m, [a, b, _]) = base();
    let leaf = ir.add_module("leaf");
    let x = ir.add_input(leaf, "x", 0).unwrap();
    let y = ir.add_input(leaf, "y", 0).unwrap();
    let s = ir.and(leaf, x, y, None).unwrap();
    ir.add_output(leaf, "s", 0, s).unwrap();
    ir.add_output(leaf, "t", 0, x).unwrap();
    let (i, outs) = ir.inst(m, leaf, "u0", &[a, b]).unwrap();
    assert_eq!(outs.len(), 2);
    for (k, o) in outs.iter().enumerate() {
        assert_eq!(ir.node_kind(o.node()), NodeKind::InstOut);
        assert_eq!(
            *ir.nodes.fanin.get(o.node().raw()),
            [i.raw(), u32::try_from(k).unwrap()]
        );
    }
    assert_eq!(ir.inst_inputs(i), vec![a, b]);
    assert_eq!(ir.inst_callee(i), leaf);
    assert_eq!(ir.str(ir.inst_name(i)), "u0");
    for bad in [
        ir.inst(m, leaf, "u1", &[a]),
        ir.inst(m, leaf, "u1", &[a, b, a]),
        ir.inst(m, BModuleId::new(77), "u1", &[a, b]),
    ] {
        assert_eq!(code(&bad.unwrap_err()), "BIT0107");
    }
    let far = Lit::new(NodeId::new(999), false);
    assert_eq!(
        code(&ir.inst(m, leaf, "u1", &[a, far]).unwrap_err()),
        "BIT0101"
    );
}

#[test]
fn kill_used_node_is_bit0001() {
    let (mut ir, m, [a, b, _]) = base();
    let y = ir.and(m, a, b, None).unwrap();
    let z = ir.xor(m, y, a, None).unwrap();
    assert_eq!(code(&ir.kill_node(y.node()).unwrap_err()), "BIT0001");
    ir.kill_node(z.node()).unwrap();
    ir.kill_node(y.node()).unwrap();
    assert_eq!(code(&ir.kill_node(y.node()).unwrap_err()), "DB0001");
    assert_eq!(code(&ir.kill_node(NodeId::new(0)).unwrap_err()), "BIT0003");
    // An output port keeps its driver alive.
    let w = ir.and(m, a, b, None).unwrap();
    ir.add_output(m, "o", 0, w.not()).unwrap();
    assert_eq!(code(&ir.kill_node(w.node()).unwrap_err()), "BIT0001");
    // The live nodes of the module: the three inputs and `w`.
    assert_eq!(ir.nodes_of(m).len(), 4);
}

#[test]
fn replace_uses_rewrites_every_use() {
    let (mut ir, m, [a, b, c]) = base();
    let y = ir.and(m, a, b, None).unwrap();
    let z = ir.and(m, y.not(), c, None).unwrap();
    let w = ir.xor(m, y, c, None).unwrap();
    let o = ir.add_output(m, "o", 0, y.not()).unwrap();
    let n = ir.replace_uses(y, c.not()).unwrap();
    assert_eq!(n, 3);
    // The use of `!y` becomes `c`, the use of `y` becomes `!c`.
    assert_eq!(ir.fanins(z.node()), [c, c]);
    let fx = ir.fanins(w.node());
    assert!(fx.contains(&c.not()) && fx.contains(&c));
    assert_eq!(*ir.ports.driver.get(o.raw()), c.raw());
    assert_eq!(ir.replace_uses(y, y).unwrap(), 0);
    // `y` is unused now.
    ir.kill_node(y.node()).unwrap();
    // Not valid: the same node with another polarity, a dead target, the constant.
    assert_eq!(code(&ir.replace_uses(a, a.not()).unwrap_err()), "BIT0101");
    assert_eq!(code(&ir.replace_uses(a, y).unwrap_err()), "BIT0101");
    assert_eq!(
        code(&ir.replace_uses(Lit::FALSE, a).unwrap_err()),
        "BIT0101"
    );
    // Another module.
    let o2 = ir.add_module("o2");
    let x = ir.add_input(o2, "x", 0).unwrap();
    assert_eq!(code(&ir.replace_uses(a, x).unwrap_err()), "BIT0101");
}

#[test]
fn replace_uses_skips_input_port_drivers() {
    let (mut ir, m, [a, b, _]) = base();
    let n = ir.replace_uses(a, b).unwrap();
    assert_eq!(n, 0);
    let p = ir.ports_of(m)[0];
    assert_eq!(*ir.ports.driver.get(p.raw()), a.raw());
}

#[test]
fn set_fanin_edits_one_operand() {
    let (mut ir, m, [a, b, c]) = base();
    let y = ir.and(m, a, b, None).unwrap();
    ir.set_fanin(y.node(), 1, c.not()).unwrap();
    assert_eq!(ir.fanins(y.node()), [a, c.not()]);
    assert_eq!(code(&ir.set_fanin(y.node(), 2, c).unwrap_err()), "BIT0101");
    assert_eq!(code(&ir.set_fanin(a.node(), 0, c).unwrap_err()), "BIT0101");
    assert_eq!(
        code(
            &ir.set_fanin(y.node(), 0, Lit::new(NodeId::new(500), false))
                .unwrap_err()
        ),
        "BIT0101"
    );
}

#[test]
fn set_fanin_keeps_fanins_sorted() {
    let (mut ir, m, [a, b, c]) = base();
    let y = ir.and(m, a, b, None).unwrap();
    ir.set_fanin(y.node(), 0, c).unwrap();
    assert_eq!(ir.fanins(y.node()), [b, c]);
    let x = ir.xor(m, a, b, None).unwrap();
    ir.set_fanin(x.node(), 0, c.not()).unwrap();
    assert_eq!(ir.fanins(x.node()), [b, c.not()]);
    ir.set_fanin(x.node(), 1, a).unwrap();
    assert_eq!(ir.fanins(x.node()), [a, b]);
}

#[test]
fn replace_uses_handles_both_operands_of_a_row() {
    let (mut ir, m, [a, b, _]) = base();
    let old = ir.and(m, a, b, None).unwrap();
    // `new` has a higher node number than `old`, so rewritten operands change order.
    let nn = ir.add_input(m, "n", 0).unwrap();
    assert!(nn.node() > old.node());
    let rows = [
        ir.and(m, old, old, None).unwrap(),
        ir.and(m, old, old.not(), None).unwrap(),
        ir.xor(m, old, old, None).unwrap(),
        ir.xor(m, old, old.not(), None).unwrap(),
    ];
    // The xor builder stores uncomplemented operands, so build complemented ones by edit.
    ir.set_fanin(rows[3].node(), 1, old.not()).unwrap();
    assert_eq!(ir.replace_uses(old, nn).unwrap(), 8);
    assert_eq!(ir.fanins(rows[0].node()), [nn, nn]);
    assert_eq!(ir.fanins(rows[1].node()), [nn, nn.not()]);
    assert_eq!(ir.fanins(rows[2].node()), [nn, nn]);
    assert_eq!(ir.fanins(rows[3].node()), [nn, nn.not()]);
    for n in ir.nodes_of(m) {
        if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
            assert!(ir.fanins(n).iter().all(|l| l.node() != old.node()));
        }
    }
    // With a complemented `new` as well.
    let (mut ir, m, [a, b, _]) = base();
    let old = ir.and(m, a, b, None).unwrap();
    let nn = ir.add_input(m, "n", 0).unwrap();
    let y = ir.and(m, old, old.not(), None).unwrap();
    assert_eq!(ir.replace_uses(old, nn.not()).unwrap(), 2);
    assert_eq!(ir.fanins(y.node()), [nn, nn.not()]);
}

/// Every row of the gates and the port drivers, to compare two edit orders.
fn dump(ir: &BitIr) -> Vec<(bool, [Lit; 2], u32)> {
    (0..ir.node_count())
        .map(|i| {
            let n = NodeId::new(i);
            let gate = matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
            (
                ir.is_alive(n),
                if gate { ir.fanins(n) } else { [Lit::FALSE; 2] },
                0,
            )
        })
        .chain((0..ir.ports.driver.len()).map(|p| (true, [Lit::FALSE; 2], *ir.ports.driver.get(p))))
        .collect()
}

/// Gates `g1..g3` that other gates, an output and each other read, and replacements for them.
fn many_base() -> (BitIr, BModuleId, [Lit; 3], [Lit; 3]) {
    let (mut ir, m, [a, b, c]) = base();
    let d = ir.add_input(m, "d", 0).unwrap();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.xor(m, b, c, None).unwrap();
    let g3 = ir.and(m, g1, g2.not(), None).unwrap();
    let n1 = ir.and(m, c, d, None).unwrap();
    let n2 = ir.and(m, a, d.not(), None).unwrap();
    let n3 = ir.and(m, n1, n2, None).unwrap();
    let u = ir.and(m, g1.not(), g3, None).unwrap();
    let _ = ir.xor(m, g2, g3, None).unwrap();
    ir.add_output(m, "o1", 0, u).unwrap();
    ir.add_output(m, "o2", 0, g3.not()).unwrap();
    ir.add_output(m, "o3", 0, g2).unwrap();
    (ir, m, [g1, g2, g3], [n1.not(), n2, n3])
}

#[test]
fn replace_uses_many_equals_the_sequence() {
    let (ir, _, olds, news) = many_base();
    let pairs: Vec<(Lit, Lit)> = olds.iter().copied().zip(news.iter().copied()).collect();
    let mut seq = ir.clone();
    let mut want = 0;
    for &(o, n) in &pairs {
        want += seq.replace_uses(o, n).unwrap();
    }
    let mut many = ir.clone();
    assert_eq!(many.replace_uses_many(&pairs).unwrap(), want);
    assert!(want >= 8);
    assert_eq!(dump(&many), dump(&seq));
    // A pair that maps a literal to itself changes nothing.
    let mut same = ir.clone();
    assert_eq!(same.replace_uses_many(&[(olds[0], olds[0])]).unwrap(), 0);
    assert_eq!(dump(&same), dump(&ir));
}

#[test]
fn replace_uses_many_refuses_what_it_cannot_do_in_one_pass() {
    let (mut ir, _, olds, news) = many_base();
    let before = dump(&ir);
    // A replacement that is another pair's old node would chain.
    let e = ir
        .replace_uses_many(&[(olds[0], olds[1]), (olds[1], news[0])])
        .unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    // The same old node twice.
    let e = ir
        .replace_uses_many(&[(olds[0], news[0]), (olds[0].not(), news[1])])
        .unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    // The same node with another polarity, and the constant.
    let e = ir
        .replace_uses_many(&[(olds[0], olds[0].not())])
        .unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    let e = ir.replace_uses_many(&[(Lit::FALSE, news[0])]).unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    assert_eq!(dump(&ir), before, "an error edits nothing");
}

#[test]
fn kill_unused_gates_equals_the_sequence() {
    let (mut ir, m, [a, b, c]) = base();
    // A chain nobody reads, a gate that an output reads and a gate that only a dead gate read.
    let y1 = ir.and(m, a, b, None).unwrap();
    let y2 = ir.and(m, y1, c, None).unwrap();
    let y3 = ir.xor(m, y2, y1, None).unwrap();
    let keep = ir.and(m, b, c, None).unwrap();
    let under = ir.and(m, keep, a, None).unwrap();
    let held = ir.and(m, y1, keep, None).unwrap();
    ir.add_output(m, "o", 0, held).unwrap();
    // Children before users, the order of a cone; `under` is read by nothing.
    let list: Vec<NodeId> = [keep, y1, y2, y3, under, held]
        .iter()
        .map(|l| l.node())
        .collect();
    let mut seq = ir.clone();
    let mut want = 0;
    for &n in list.iter().rev() {
        match seq.kill_node(n) {
            Ok(()) => want += 1,
            Err(d) => assert_eq!(code(&d), "BIT0001"),
        }
    }
    let mut many = ir.clone();
    assert_eq!(many.kill_unused_gates(&list).unwrap(), want);
    // `y3`, `y2` and `under` go; `y1`, `keep` and `held` stay because `held` is read.
    assert_eq!(want, 3);
    assert_eq!(dump(&many), dump(&seq));
    // A dead node in the list is an error as in `kill_node`.
    let e = many.kill_unused_gates(&[y3.node()]).unwrap_err();
    assert_eq!(code(&e), "DB0001");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn replace_uses_rewrites_each_operand_once(
        rows in proptest::collection::vec((0usize..16, any::<bool>(), 0usize..16, any::<bool>(), any::<bool>()), 1..12),
        old_at in 0usize..16,
        new_at in 0usize..16,
        new_neg in any::<bool>(),
    ) {
        let (mut ir, m, _) = base();
        let mut lits: Vec<Lit> = (1..4).map(|i| Lit::new(NodeId::new(i), false)).collect();
        let mut made = Vec::new();
        for (x, xn, y, yn, is_xor) in rows {
            let (p, q) = (lits[x % lits.len()], lits[y % lits.len()]);
            let (p, q) = (if xn { p.not() } else { p }, if yn { q.not() } else { q });
            let l = if is_xor { ir.xor(m, p, q, None) } else { ir.and(m, p, q, None) }.unwrap();
            made.push(l.node());
            lits.push(Lit::new(l.node(), false));
        }
        let old = lits[old_at % lits.len()];
        // Take `new` among the inputs, which no operand row owns and which cannot loop.
        let new = Lit::new(NodeId::new(1 + u32::try_from(new_at % 3).unwrap()), new_neg);
        prop_assume!(old.node() != new.node() && old.node().raw() != 0);
        let before: Vec<(NodeId, [Lit; 2])> = made.iter().map(|&n| (n, ir.fanins(n))).collect();
        let want_uses: usize = before.iter()
            .map(|(_, f)| f.iter().filter(|l| l.node() == old.node()).count())
            .sum();
        let n = ir.replace_uses(old, new).unwrap();
        prop_assert_eq!(n as usize, want_uses);
        for (node, f) in before {
            let mut want = f.map(|l| {
                if l.node() == old.node() {
                    Lit::from_raw(new.raw() ^ ((l.raw() ^ old.raw()) & 1))
                } else { l }
            });
            want.sort_unstable();
            prop_assert_eq!(ir.fanins(node), want);
        }
    }
}

#[test]
fn replace_uses_sorts_fanins() {
    let (mut ir, m, [a, b, c]) = base();
    let y = ir.and(m, a, b, None).unwrap();
    let z = ir.and(m, y, c, None).unwrap();
    assert_eq!(ir.fanins(z.node()), [c, y]);
    ir.replace_uses(y, a).unwrap();
    assert_eq!(ir.fanins(z.node()), [a, c]);
}

#[test]
fn replace_uses_skips_rows_owned_by_new() {
    let (mut ir, m, [a, b, c]) = base();
    let x = ir.and(m, a, b, None).unwrap();
    // A flop whose data is `x`: replacing `x` by the flop's own output keeps the data pin.
    let spec = DffSpec {
        clk: c,
        d: x,
        en: Some(x),
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (seq, q) = ir.dff(m, spec, "r", None).unwrap();
    let users = ir.and(m, x, c, None).unwrap();
    assert_eq!(ir.replace_uses(x, q).unwrap(), 1);
    assert_eq!(ir.seq_info(seq).data, x);
    assert_eq!(ir.seq_info(seq).en, Some(x));
    assert_eq!(ir.fanins(users.node()), [c, q]);

    // A cell whose input is `x2`, replaced by one of its outputs.
    let x2 = ir.and(m, a, c, None).unwrap();
    let (cell, outs) = ir
        .cell(m, CellKind::HalfAdder, lc(1), &[x2, b], None)
        .unwrap();
    assert_eq!(ir.replace_uses(x2, outs[0]).unwrap(), 0);
    assert_eq!(ir.cell_inputs(cell), vec![x2, b]);

    // An instance whose input is `x3`, replaced by one of its outputs.
    let x3 = ir.and(m, b, c, None).unwrap();
    let leaf = ir.add_module("leaf");
    let lx = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, lx).unwrap();
    let (inst, io) = ir.inst(m, leaf, "u", &[x3]).unwrap();
    assert_eq!(ir.replace_uses(x3, io[0]).unwrap(), 0);
    assert_eq!(ir.inst_inputs(inst), vec![x3]);
}

#[test]
fn kill_node_refuses_nodes_defined_by_other_rows() {
    let (mut ir, m, [a, b, c]) = base();
    let (_, outs) = ir
        .cell(m, CellKind::HalfAdder, lc(1), &[a, b], None)
        .unwrap();
    let leaf = ir.add_module("leaf");
    let lx = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, lx).unwrap();
    let (_, io) = ir.inst(m, leaf, "u", &[c]).unwrap();
    for l in [a, outs[0], io[0]] {
        let e = ir.kill_node(l.node()).unwrap_err();
        assert_eq!(code(&e), "BIT0005");
        assert!(
            e.message.contains("kill_cell") || e.message.contains("input"),
            "{}",
            e.message
        );
    }
    assert!(ir.is_alive(a.node()) && ir.is_alive(outs[0].node()));
}

#[test]
fn kill_cell_and_inst_remove_row_and_outputs() {
    let (mut ir, m, [a, b, c]) = base();
    let (cell, outs) = ir
        .cell(m, CellKind::HalfAdder, lc(1), &[a, b], None)
        .unwrap();
    let user = ir.and(m, outs[1], c, None).unwrap();
    assert_eq!(code(&ir.kill_cell(cell).unwrap_err()), "BIT0001");
    ir.kill_node(user.node()).unwrap();
    ir.kill_cell(cell).unwrap();
    assert!(outs.iter().all(|o| !ir.is_alive(o.node())));
    assert_eq!(ir.cells_of(m).len(), 0);
    assert_eq!(code(&ir.kill_cell(cell).unwrap_err()), "DB0001");
    assert_eq!(code(&ir.kill_cell(CellId::new(9)).unwrap_err()), "DB0002");

    let leaf = ir.add_module("leaf");
    let lx = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, lx).unwrap();
    let (inst, io) = ir.inst(m, leaf, "u", &[c]).unwrap();
    let port = ir.add_output(m, "o", 0, io[0]).unwrap();
    assert_eq!(code(&ir.kill_inst(inst).unwrap_err()), "BIT0001");
    ir.replace_uses(io[0], a).unwrap();
    assert_eq!(*ir.ports.driver.get(port.raw()), a.raw());
    ir.kill_inst(inst).unwrap();
    assert!(!ir.is_alive(io[0].node()));
    assert_eq!(ir.insts_of(m).len(), 0);
    assert_eq!(code(&ir.kill_inst(inst).unwrap_err()), "DB0001");
    assert_eq!(code(&ir.kill_inst(BInstId::new(9)).unwrap_err()), "DB0002");
}

fn plain_dff(ir: &mut BitIr, m: BModuleId, clk: Lit, name: &str) -> SeqId {
    let spec = DffSpec {
        clk,
        d: Lit::FALSE,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    ir.dff(m, spec, name, None).unwrap().0
}

#[test]
fn set_dff_controls_moves_a_flop_to_a_new_clock_and_enable() {
    let (mut ir, m, [clk, g, e]) = base();
    let spec = DffSpec {
        clk,
        d: e,
        en: None,
        async_ctrl: Some((g, SetReset::Reset)),
        sync_ctrl: Some((e, SetReset::Set)),
    };
    let (s, _) = ir.dff(m, spec, "q", None).unwrap();
    ir.set_dff_controls(&[(s, g, Some(e))]).unwrap();
    let info = ir.seq_info(s);
    assert_eq!(info.clk, Some(g));
    assert_eq!(info.en, Some(e));
    assert_eq!(info.data, e);
    assert_eq!(info.async_ctrl, Some((g, SetReset::Reset)));
    assert_eq!(info.sync_ctrl, Some((e, SetReset::Set)));
    ir.set_dff_controls(&[(s, clk, None)]).unwrap();
    let info = ir.seq_info(s);
    assert_eq!(info.clk, Some(clk));
    assert_eq!(info.en, None);
    assert_eq!(info.async_ctrl, Some((g, SetReset::Reset)));
}

#[test]
fn set_dff_controls_refuses_a_latch_with_bit0122_and_changes_nothing() {
    let (mut ir, m, [clk, g, e]) = base();
    let ok = plain_dff(&mut ir, m, clk, "ok");
    let (latch, _) = ir.latch(m, e, g, "l", None).unwrap();
    let err = ir
        .set_dff_controls(&[(ok, g, None), (latch, g, None)])
        .unwrap_err();
    assert_eq!(code(&err), "BIT0122");
    assert_eq!(err.message, format!("{latch} is a latch, not a flop"));
    assert_eq!(ir.seq_info(ok).clk, Some(clk));
}

#[test]
fn set_dff_controls_refuses_a_clock_gate_with_bit0122() {
    let (mut ir, m, [clk, g, e]) = base();
    let (cg, _) = ir.clock_gate(m, clk, e, Lit::FALSE, "cg", None).unwrap();
    let err = ir.set_dff_controls(&[(cg, g, None)]).unwrap_err();
    assert_eq!(code(&err), "BIT0122");
    assert_eq!(err.message, format!("{cg} is a clock gate, not a flop"));
}

#[test]
fn set_dff_controls_refuses_a_literal_of_another_module_with_bit0101() {
    let (mut ir, m, [clk, g, _]) = base();
    let s = plain_dff(&mut ir, m, clk, "r");
    let o = ir.add_module("o");
    let x = ir.add_input(o, "x", 0).unwrap();
    let err = ir
        .set_dff_controls(&[(s, g, None), (s, clk, Some(x))])
        .unwrap_err();
    assert_eq!(code(&err), "BIT0101");
    assert_eq!(ir.seq_info(s).clk, Some(clk));
    let err = ir.set_dff_controls(&[(s, x, None)]).unwrap_err();
    assert_eq!(code(&err), "BIT0101");
}

#[test]
fn set_dff_controls_refuses_a_deleted_flop_with_db0001() {
    let (mut ir, m, [clk, g, _]) = base();
    let s = plain_dff(&mut ir, m, clk, "r");
    let node = ir.seq_info(s).node;
    ir.kill_node(node).unwrap();
    assert_eq!(
        code(&ir.set_dff_controls(&[(s, g, None)]).unwrap_err()),
        "DB0001"
    );
}

#[test]
fn set_dff_controls_refuses_an_element_out_of_range_with_db0002() {
    let (mut ir, _, [_, g, _]) = base();
    let err = ir
        .set_dff_controls(&[(SeqId::new(9), g, None)])
        .unwrap_err();
    assert_eq!(code(&err), "DB0002");
}

#[test]
fn seq_count_and_seq_live_walk_the_elements_of_every_module() {
    let (mut ir, m, [clk, g, _]) = base();
    let a = plain_dff(&mut ir, m, clk, "a");
    let b = plain_dff(&mut ir, m, clk, "b");
    let o = ir.add_module("o");
    let x = ir.add_input(o, "x", 0).unwrap();
    let c = plain_dff(&mut ir, o, x, "c");
    let _ = g;
    assert_eq!(ir.seq_count(), 3);
    assert_eq!(ir.seq_live(a), Some((m, ir.seq_info(a).node)));
    assert_eq!(ir.seq_live(c), Some((o, ir.seq_info(c).node)));
    let node = ir.seq_info(b).node;
    ir.kill_node(node).unwrap();
    assert_eq!(ir.seq_count(), 3);
    assert_eq!(ir.seq_live(b), None);
}

#[test]
fn self_loop_dff_can_be_killed() {
    let (mut ir, m, [clk, _, _]) = base();
    let spec = DffSpec {
        clk,
        d: Lit::FALSE,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (seq, q) = ir.dff(m, spec, "r", None).unwrap();
    ir.set_seq_data(seq, q.not()).unwrap();
    ir.kill_node(q.node()).unwrap();
    assert!(!ir.is_alive(q.node()));
    // Another reader keeps it alive.
    let (seq, q) = ir.dff(m, spec, "r", None).unwrap();
    ir.set_seq_data(seq, q.not()).unwrap();
    let r = ir.and(m, q, clk, None).unwrap();
    assert_eq!(code(&ir.kill_node(q.node()).unwrap_err()), "BIT0001");
    ir.kill_node(r.node()).unwrap();
    ir.kill_node(q.node()).unwrap();
}

#[derive(Clone, Debug)]
enum Step {
    And(usize, usize, Option<u32>),
    Xor(usize, usize, Option<u32>),
    Dff(usize, usize, Option<u32>),
    Kill(usize),
    SetFanin(usize, usize, usize),
    Replace(usize, usize),
    Clear(u32),
    Merge(u32, u32),
}

fn step() -> impl Strategy<Value = Step> {
    let r = proptest::option::of(0u32..4);
    prop_oneof![
        (0usize..64, 0usize..64, r.clone()).prop_map(|(a, b, r)| Step::And(a, b, r)),
        (0usize..64, 0usize..64, r.clone()).prop_map(|(a, b, r)| Step::Xor(a, b, r)),
        (0usize..64, 0usize..64, r).prop_map(|(a, b, r)| Step::Dff(a, b, r)),
        (0usize..64).prop_map(Step::Kill),
        (0usize..64, 0usize..2, 0usize..64).prop_map(|(n, i, l)| Step::SetFanin(n, i, l)),
        (0usize..64, 0usize..64).prop_map(|(a, b)| Step::Replace(a, b)),
        (0u32..4).prop_map(Step::Clear),
        (0u32..4, 0u32..4).prop_map(|(a, b)| Step::Merge(a, b)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn dp_region_tags_change_only_by_clear_or_merge(
        steps in proptest::collection::vec(step(), 0..40),
    ) {
        let (mut ir, m, _) = base();
        let reg = |r: Option<u32>| r.map(DpRegionId::new);
        let mut model: Vec<Option<u32>> = vec![None; ir.node_count() as usize];
        let lit = |ir: &BitIr, i: usize, neg: bool| {
            let n = u32::try_from(i % ir.node_count() as usize).unwrap();
            Lit::new(NodeId::new(n), neg)
        };
        for s in steps {
            match s {
                Step::And(a, b, r) => {
                    let (a, b) = (lit(&ir, a, false), lit(&ir, b, true));
                    if ir.and(m, a, b, reg(r)).is_ok() { model.push(r); }
                }
                Step::Xor(a, b, r) => {
                    let (a, b) = (lit(&ir, a, true), lit(&ir, b, false));
                    if ir.xor(m, a, b, reg(r)).is_ok() { model.push(r); }
                }
                Step::Dff(a, b, r) => {
                    let spec = DffSpec {
                        clk: lit(&ir, a, false),
                        d: lit(&ir, b, false),
                        en: None,
                        async_ctrl: None,
                        sync_ctrl: None,
                    };
                    if ir.dff(m, spec, "r", reg(r)).is_ok() { model.push(r); }
                }
                Step::Kill(n) => {
                    let n = lit(&ir, n, false).node();
                    let _ = ir.kill_node(n);
                }
                Step::SetFanin(n, i, l) => {
                    let n = lit(&ir, n, false).node();
                    let l = lit(&ir, l, false);
                    let _ = ir.set_fanin(n, i, l);
                }
                Step::Replace(a, b) => {
                    let (a, b) = (lit(&ir, a, false), lit(&ir, b, true));
                    let _ = ir.replace_uses(a, b);
                }
                Step::Clear(r) => {
                    let n = ir.clear_dp_region(DpRegionId::new(r));
                    let want = model.iter().filter(|t| **t == Some(r)).count();
                    prop_assert_eq!(n as usize, want);
                    for t in &mut model { if *t == Some(r) { *t = None; } }
                }
                Step::Merge(into, from) => {
                    let n = ir.merge_dp_region(DpRegionId::new(into), DpRegionId::new(from));
                    let want = if into == from { 0 } else {
                        model.iter().filter(|t| **t == Some(from)).count()
                    };
                    prop_assert_eq!(n as usize, want);
                    if into != from {
                        for t in &mut model { if *t == Some(from) { *t = Some(into); } }
                    }
                }
            }
            for n in ir.nodes_of(m) {
                if matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor) {
                    let f = ir.fanins(n);
                    prop_assert!(f[0] <= f[1], "unsorted fanins at {n}");
                }
            }
            for (i, want) in model.iter().enumerate() {
                let got = ir.node_dp_region(NodeId::new(u32::try_from(i).unwrap()));
                prop_assert_eq!(got, reg(*want));
            }
        }
    }
}

#[test]
fn fixed_cell_keeps_master_pins() {
    let (mut ir, m, [a, b, c]) = base();
    let (id, outs) = ir
        .fixed_cell(m, lc(9), "u_cg", &[(5, a), (1, b), (2, c)], &[7, 3], None)
        .unwrap();
    assert_eq!(outs.len(), 2);
    assert_eq!(outs[1].node().raw(), outs[0].node().raw() + 1);
    for (pin, o) in outs.iter().enumerate() {
        assert_eq!(ir.node_kind(o.node()), NodeKind::CellOut);
        assert_eq!(
            *ir.nodes.fanin.get(o.node().raw()),
            [id.raw(), u32::try_from(pin).unwrap()]
        );
    }
    assert_eq!(ir.cell_kind(id), CellKind::Fixed);
    assert_eq!(ir.cell_libcell(id), lc(9));
    assert_eq!(ir.cell_inputs(id), vec![a, b, c]);
    assert_eq!(ir.cell_output_count(id), 2);
    assert_eq!(ir.cell_master_pins(id), (vec![5, 1, 2], vec![7, 3]));
    assert_eq!(ir.str(ir.cell_name(id)), "u_cg");
    // A second fixed cell starts after the first one's rows.
    let (id2, _) = ir
        .fixed_cell(m, lc(9), "u2", &[(0, a)], &[1], None)
        .unwrap();
    assert_eq!(ir.cell_master_pins(id2), (vec![0], vec![1]));
    assert_eq!(ir.cell_master_pins(id), (vec![5, 1, 2], vec![7, 3]));
    // A cell that is not fixed has no master pins.
    let (fa, _) = ir
        .cell(m, CellKind::FullAdder, lc(1), &[a, b, c], None)
        .unwrap();
    assert_eq!(ir.cell_master_pins(fa), (Vec::new(), Vec::new()));
    assert_eq!(ir.str(ir.cell_name(fa)), "");
    // `cell` does not take a fixed cell.
    let err = ir.cell(m, CellKind::Fixed, lc(1), &[a], None).unwrap_err();
    assert_eq!(code(&err), "BIT0106");
    assert!(err.message.contains("fixed_cell"), "{}", err.message);
    // A bad input literal changes nothing.
    let other = ir.add_module("o");
    let x = ir.add_input(other, "x", 0).unwrap();
    let (nodes, rows) = (ir.node_count(), ir.cells.master_pin.len());
    let err = ir
        .fixed_cell(m, lc(9), "bad", &[(0, x)], &[1], None)
        .unwrap_err();
    assert_eq!(code(&err), "BIT0101");
    assert_eq!((ir.node_count(), ir.cells.master_pin.len()), (nodes, rows));
    // A fixed cell with no output.
    let (sink, outs) = ir
        .fixed_cell(m, lc(9), "sink", &[(0, a)], &[], None)
        .unwrap();
    assert_eq!(outs.len(), 0);
    assert_eq!(ir.cell_master_pins(sink), (vec![0], Vec::new()));
}

#[test]
fn seq_names_are_stored() {
    let (mut ir, m, [clk, d, en]) = base();
    let spec = DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (s, _) = ir.dff(m, spec, "cnt[0]", None).unwrap();
    let (l, _) = ir.latch(m, en, d, "hold[3]", None).unwrap();
    let (g, _) = ir.clock_gate(m, clk, en, d, "icg", None).unwrap();
    assert_eq!(ir.str(ir.seq_name(s)), "cnt[0]");
    assert_eq!(ir.str(ir.seq_name(l)), "hold[3]");
    assert_eq!(ir.str(ir.seq_name(g)), "icg");
}

#[test]
fn resolve_placeholders_reaches_the_defining_row() {
    // A flop whose enable is its own complement: the placeholder of the enable is replaced by
    // `!q`, a literal of the row that reads it. `replace_uses` would skip that row.
    let (mut ir, m, [clk, d, _]) = base();
    let holder = ir.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: Some(holder),
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (seq, q) = ir.dff(m, spec, "q", None).unwrap();
    // A gate that reads the complemented placeholder.
    let g = ir.and(m, holder.not(), d, None).unwrap();
    ir.add_output(m, "g", 0, g).unwrap();
    let n = ir
        .resolve_placeholders(&[(holder.node(), q.not())])
        .unwrap();
    assert_eq!(n, 2);
    assert_eq!(ir.seq_info(seq).en, Some(q.not()));
    assert!(!ir.is_alive(holder.node()));
    // `!holder` became `q`; the fanins stay sorted.
    let [x, y] = ir.fanins(g.node());
    assert!(x <= y && (x == q || y == q));
}

#[test]
fn resolve_placeholders_since_reads_only_the_rows_after_the_mark() {
    // Module `old` is built first; module `new` has a placeholder with readers in every kind
    // of row, so a wrong start of any table of the scan misses one of them.
    let (mut ir, old, [a, b, _]) = base();
    let g_old = ir.and(old, a, b, None).unwrap();
    ir.add_output(old, "o", 0, g_old).unwrap();
    let total_before = ir.slot_count_from(BitMark::default());
    let mark = ir.mark();
    let new = ir.add_module("new");
    let x = ir.add_input(new, "x", 0).unwrap();
    let y = ir.add_input(new, "y", 0).unwrap();
    let holder = ir.and(new, Lit::TRUE, Lit::TRUE, None).unwrap();
    let r1 = ir.and(new, holder, x, None).unwrap();
    let r2 = ir.and(new, holder.not(), y, None).unwrap();
    ir.add_output(new, "r", 0, r1).unwrap();
    ir.add_output(new, "s", 0, r2).unwrap();
    let spec = DffSpec {
        clk: x,
        d: holder,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    };
    let (seq, _) = ir.dff(new, spec, "q", None).unwrap();
    let (cell, _) = ir
        .cell(new, CellKind::FullAdder, lc(7), &[x, y, holder], None)
        .unwrap();
    let (inst, _) = ir.inst(new, old, "u", &[x, y, holder]).unwrap();
    ir.add_tri_output(new, "t", 0, holder, y, lc(5)).unwrap();
    // The scan starts after the old module: it sees none of its slots and all of the new.
    let from_mark = ir.slot_count_from(mark);
    let all = ir.slot_count_from(BitMark::default());
    assert_eq!(all - from_mark, total_before);
    assert!(from_mark < all && from_mark > 0);
    // A placeholder in a module that is older than a later mark is refused.
    let e = ir
        .resolve_placeholders_since(ir.mark(), &[(holder.node(), x)])
        .unwrap_err();
    assert_eq!(code(&e), "BIT0114");
    // Nothing to resolve: nothing changes.
    assert_eq!(ir.resolve_placeholders_since(mark, &[]).unwrap(), 0);
    // The same result as the full scan: six uses replaced, the readers sorted.
    let mut full = ir.clone();
    let n = ir
        .resolve_placeholders_since(mark, &[(holder.node(), x.not())])
        .unwrap();
    let nf = full
        .resolve_placeholders(&[(holder.node(), x.not())])
        .unwrap();
    assert_eq!((n, nf), (6, 6));
    assert!(!ir.is_alive(holder.node()));
    assert_eq!(ir.fanins(r1.node()), full.fanins(r1.node()));
    assert_eq!(ir.fanins(r2.node()), full.fanins(r2.node()));
    assert_eq!(ir.seq_info(seq).data, x.not());
    assert_eq!(ir.cell_inputs(cell)[2], x.not());
    assert_eq!(ir.inst_inputs(inst)[2], x.not());
    assert!(ir.content_eq(&full));
}

#[test]
fn resolve_placeholders_since_refuses_a_placeholder_of_an_older_module() {
    // A placeholder made after the mark in a module from before it: a row before the mark
    // reads it, and the scan would skip that row and leave it reading a dead node.
    let (mut ir, old, [a, b, _]) = base();
    let g = ir.and(old, a, b, None).unwrap();
    ir.add_output(old, "o", 0, g).unwrap();
    let mark = ir.mark();
    let h = ir.and(old, Lit::TRUE, Lit::TRUE, None).unwrap();
    ir.set_fanin(g.node(), 0, h).unwrap();
    let before = ir.clone();
    let e = ir
        .resolve_placeholders_since(mark, &[(h.node(), a)])
        .unwrap_err();
    assert_eq!(code(&e), "BIT0114");
    assert!(ir.is_alive(h.node()));
    assert!(ir.content_eq(&before));
}

#[test]
fn resolve_placeholders_refuses_what_is_not_a_placeholder() {
    let (mut ir, m, [a, b, _]) = base();
    let gate = ir.and(m, a, b, None).unwrap();
    let e = ir.resolve_placeholders(&[(gate.node(), a)]).unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    assert!(e.message.contains("not a placeholder"), "{}", e.message);
    let h = ir.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
    let e = ir
        .resolve_placeholders(&[(h.node(), a), (h.node(), b)])
        .unwrap_err();
    assert!(e.message.contains("listed twice"), "{}", e.message);
    // Two placeholders that point at each other.
    let h2 = ir.and(m, Lit::TRUE, Lit::TRUE, None).unwrap();
    let e = ir
        .resolve_placeholders(&[(h.node(), h2), (h2.node(), h)])
        .unwrap_err();
    assert!(e.message.contains("cycle"), "{}", e.message);
    // Nothing changed.
    assert!(ir.is_alive(h.node()) && ir.is_alive(h2.node()));
    // A chain resolves to the end of it.
    let n = ir.and(m, h, a, None).unwrap();
    ir.resolve_placeholders(&[(h.node(), h2.not()), (h2.node(), b)])
        .unwrap();
    let [x, y] = ir.fanins(n.node());
    assert!([x, y].contains(&b.not()) && [x, y].contains(&a));
}

/// Every slot that holds a literal of the register, instance and tri-state rows, to compare two
/// edit orders next to `dump`.
fn pins(ir: &BitIr) -> Vec<u32> {
    let mut v = Vec::new();
    for s in 0..ir.seqs.node.len() {
        v.extend(ir.seqs.ctrl.get(s));
        v.push(*ir.seqs.data.get(s));
        v.push(*ir.seqs.async_.get(s));
        v.push(*ir.seqs.sync.get(s));
    }
    for i in 0..ir.insts.pin_lit.len() {
        v.push(*ir.insts.pin_lit.get(i));
    }
    for t in 0..ir.tris.en.len() {
        v.push(*ir.tris.en.get(t));
        v.push(*ir.tris.data.get(t));
    }
    v
}

fn same_as_sequence(ir: &BitIr, pairs: &[(Lit, Lit)]) -> u32 {
    let mut seq = ir.clone();
    let mut want = 0;
    for &(o, n) in pairs {
        want += seq.replace_uses(o, n).unwrap();
    }
    let mut many = ir.clone();
    assert_eq!(many.replace_uses_many(pairs).unwrap(), want);
    assert_eq!(dump(&many), dump(&seq));
    assert_eq!(pins(&many), pins(&seq));
    assert_ne!(pins(&many), pins(ir), "the pins changed");
    want
}

#[test]
fn replace_uses_many_leaves_the_row_that_defines_the_new_node_alone() {
    let (mut ir, m, [a, b, c]) = base();
    let old = ir.and(m, a, b, None).unwrap();
    // `new` reads `old`: its own operand is not a use to replace, or it would read itself.
    let new = ir.and(m, old, c, None).unwrap();
    let other = ir.and(m, old.not(), c, None).unwrap();
    ir.add_output(m, "o", 0, other).unwrap();
    let mut many = ir.clone();
    assert_eq!(many.replace_uses_many(&[(old, new)]).unwrap(), 1);
    assert!(many.fanins(new.node()).contains(&old));
    assert!(many.fanins(other.node()).contains(&new.not()));
    let mut seq = ir.clone();
    assert_eq!(seq.replace_uses(old, new).unwrap(), 1);
    assert_eq!(dump(&many), dump(&seq));
}

#[test]
fn replace_uses_many_leaves_the_control_of_the_register_that_defines_the_new_node() {
    let (mut ir, m, [clk, d, en]) = base();
    let old = ir.and(m, d, en, None).unwrap();
    let spec = DffSpec {
        clk,
        d,
        en: Some(old),
        async_ctrl: Some((old.not(), SetReset::Set)),
        sync_ctrl: Some((old, SetReset::Reset)),
    };
    let (_, q) = ir.dff(m, spec, "r", None).unwrap();
    // A second register reads `old` too, and `q` replaces it.
    let spec2 = DffSpec {
        clk,
        d: old,
        en: None,
        async_ctrl: Some((old, SetReset::Reset)),
        sync_ctrl: None,
    };
    ir.dff(m, spec2, "s", None).unwrap();
    let mut many = ir.clone();
    let mut seq = ir.clone();
    let n = many.replace_uses_many(&[(old, q)]).unwrap();
    assert_eq!(n, seq.replace_uses(old, q).unwrap());
    assert_eq!(n, 2, "only the second register changes (d and async)");
    assert_eq!(pins(&many), pins(&seq));
    assert_eq!(dump(&many), dump(&seq));
    // The first register still reads `old` in all three controls.
    assert_eq!(many.seqs.ctrl.get(0)[1], old.raw());
    assert_eq!(*many.seqs.async_.get(0), old.not().raw());
    assert_eq!(*many.seqs.sync.get(0), old.raw());
}

#[test]
fn replace_uses_many_reaches_register_controls_instance_pins_and_port_drivers() {
    let (mut ir, m, [clk, d, en]) = base();
    let sub = ir.add_module("sub");
    let x = ir.add_input(sub, "x", 0).unwrap();
    ir.add_output(sub, "o", 0, x.not()).unwrap();
    let g1 = ir.and(m, d, en, None).unwrap();
    let g2 = ir.xor(m, d, en, None).unwrap();
    let n1 = ir.and(m, clk, d, None).unwrap();
    let n2 = ir.and(m, clk, en, None).unwrap();
    let spec = DffSpec {
        clk,
        d: g1,
        en: Some(g2),
        async_ctrl: Some((g1.not(), SetReset::Set)),
        sync_ctrl: Some((g2, SetReset::Reset)),
    };
    let (_, q) = ir.dff(m, spec, "r", None).unwrap();
    let (_, outs) = ir.inst(m, sub, "u", &[g1]).unwrap();
    ir.add_output(m, "p", 0, g2.not()).unwrap();
    ir.add_output(m, "q", 0, q).unwrap();
    ir.add_output(m, "i", 0, outs[0]).unwrap();
    let n = same_as_sequence(&ir, &[(g1, n1), (g2, n2.not())]);
    assert_eq!(n, 6, "d, async, instance pin; en, sync, port driver");
}

#[test]
fn replace_uses_many_reaches_tri_state_pins() {
    let (mut ir, m, [a, b, c]) = base();
    let g1 = ir.and(m, a, b, None).unwrap();
    let g2 = ir.xor(m, b, c, None).unwrap();
    let n1 = ir.and(m, a, c, None).unwrap();
    let n2 = ir.and(m, b, c, None).unwrap();
    ir.add_tri_output(m, "pad", 0, g1, g2.not(), lc(5)).unwrap();
    let n = same_as_sequence(&ir, &[(g1, n1.not()), (g2, n2)]);
    assert_eq!(n, 2, "the enable and the data");
}

/// The per-module rows of `m` by a scan of every row of the design.
type Rows = (
    Vec<NodeId>,
    Vec<BPortId>,
    Vec<CellId>,
    Vec<BInstId>,
    Vec<TriId>,
);

fn scan_of(ir: &BitIr, m: BModuleId) -> Rows {
    let n = (0..ir.nodes.alive.len())
        .filter(|&i| *ir.nodes.alive.get(i) && *ir.nodes.module.get(i) == m.raw())
        .map(NodeId::new)
        .collect();
    let p = (0..ir.ports.module.len())
        .filter(|&i| *ir.ports.module.get(i) == m.raw())
        .map(BPortId::new)
        .collect();
    let c = (0..ir.cells.alive.len())
        .filter(|&i| *ir.cells.alive.get(i) && *ir.cells.module.get(i) == m.raw())
        .map(CellId::new)
        .collect();
    let i = (0..ir.insts.alive.len())
        .filter(|&i| *ir.insts.alive.get(i) && *ir.insts.module.get(i) == m.raw())
        .map(BInstId::new)
        .collect();
    let t = (0..ir.tris.alive.len())
        .filter(|&i| *ir.tris.alive.get(i) && *ir.tris.module.get(i) == m.raw())
        .map(TriId::new)
        .collect();
    (n, p, c, i, t)
}

fn query_of(ir: &BitIr, m: BModuleId) -> Rows {
    (
        ir.nodes_of(m),
        ir.ports_of(m),
        ir.cells_of(m),
        ir.insts_of(m),
        ir.tris_of(m),
    )
}

/// Every module's queries agree with a scan of the design, and so do those of the value
/// rebuilt from its tables, as the checkpoint loader rebuilds it.
fn assert_rows_agree(ir: &BitIr) {
    let loaded = BitIr::from_tables(
        ir.modules.clone(),
        ir.nodes.clone(),
        ir.ports.clone(),
        ir.seqs.clone(),
        ir.cells.clone(),
        ir.insts.clone(),
        ir.tris.clone(),
        ir.wires.clone(),
        ir.strings.clone(),
    );
    for m in ir.modules() {
        let want = scan_of(ir, m);
        assert_eq!(query_of(ir, m), want, "{m}");
        assert_eq!(query_of(&loaded, m), want, "{m} after a load");
    }
}

#[test]
fn reads_of_lists_the_logic_readers_and_counts_the_other_reads() {
    let (mut ir, m, [a, b, c]) = base();
    let (_, q) = ir.latch(m, a, b, "l", None).unwrap();
    let g = ir.and(m, c, q.not(), None).unwrap();
    let x = ir.xor(m, q, a, None).unwrap();
    ir.add_output(m, "y", 0, g).unwrap();
    ir.add_output(m, "z", 0, x).unwrap();
    ir.add_output(m, "w", 0, q).unwrap();
    let _ = ir.latch(m, q, c, "k", None).unwrap();
    // A dead reader does not count.
    let dead = ir.and(m, q, b, None).unwrap();
    ir.kill_node(dead.node()).unwrap();
    let r = ir.reads_of(&[g.node(), q.node(), b.node()]);
    // `g` is read by the port `y`.
    assert_eq!(r[0], (Vec::new(), 1));
    // `q`: the AND and the XOR, then the port `w` and the enable of latch `k`.
    assert_eq!(r[1], (vec![g.node(), x.node()], 2));
    // `b`: the data of latch `l`.
    assert_eq!(r[2], (Vec::new(), 1));
}

#[test]
fn per_module_rows_follow_appends_kills_and_loads() {
    // Rows of two modules are added in turns, so neither module is one run of IDs.
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let top = ir.add_module("top");
    let la = ir.add_input(leaf, "a", 0).unwrap();
    let ta = ir.add_input(top, "a", 0).unwrap();
    let lb = ir.add_input(leaf, "b", 0).unwrap();
    let tb = ir.add_input(top, "b", 0).unwrap();
    let lg = ir.and(leaf, la, lb, None).unwrap();
    let tg = ir.and(top, ta, tb, None).unwrap();
    ir.add_output(leaf, "y", 0, lg).unwrap();
    let (cell, _) = ir
        .cell(leaf, CellKind::FullAdder, lc(1), &[la, lb, lg], None)
        .unwrap();
    let (tcell, touts) = ir
        .cell(top, CellKind::FullAdder, lc(1), &[ta, tb, tg], None)
        .unwrap();
    ir.add_tri_output(top, "t", 0, ta, tg, lc(2)).unwrap();
    let (inst, iouts) = ir.inst(top, leaf, "u", &[ta, tb]).unwrap();
    let (inst2, _) = ir.inst(top, leaf, "v", &[tg, tb]).unwrap();
    let lx = ir.xor(leaf, lg, la, None).unwrap();
    let ty = ir.xor(top, iouts[0], touts[0], None).unwrap();
    ir.add_output(top, "y", 0, ty).unwrap();
    assert_rows_agree(&ir);
    assert_eq!(ir.cells_of(leaf), vec![cell]);
    assert_eq!(ir.insts_of(top), vec![inst, inst2]);
    // Kills: one node, a set, a cell, an instance.
    ir.kill_node(lx.node()).unwrap();
    assert_rows_agree(&ir);
    ir.kill_inst(inst2).unwrap();
    assert_rows_agree(&ir);
    ir.kill_cell(cell).unwrap();
    assert_rows_agree(&ir);
    let dead = ir.and(top, ta, tb.not(), None).unwrap();
    let dead2 = ir.and(top, dead, ta, None).unwrap();
    ir.kill_nodes(&[dead.node(), dead2.node()]).unwrap();
    assert_rows_agree(&ir);
    assert_eq!(ir.insts_of(top), vec![inst]);
    assert_eq!(ir.cells_of(leaf), Vec::<CellId>::new());
    assert_eq!(ir.cells_of(top), vec![tcell]);
    // A module added after the kills, and more rows for an old one.
    let late = ir.add_module("late");
    let z = ir.add_input(late, "z", 0).unwrap();
    ir.add_output(late, "z", 0, z).unwrap();
    ir.and(top, ta, tg, None).unwrap();
    assert_rows_agree(&ir);
}

#[test]
fn per_module_queries_visit_the_rows_of_their_module_only() {
    // A big module first, then a small one: the queries of the small one must not visit the
    // rows of the big one.
    let mut ir = BitIr::new();
    let big = ir.add_module("big");
    let a = ir.add_input(big, "a", 0).unwrap();
    let mut g = a;
    for k in 0..1000 {
        g = ir.and(big, g, a.not(), None).unwrap();
        ir.add_output(big, "o", k, g).unwrap();
    }
    for _ in 0..50 {
        ir.cell(big, CellKind::FullAdder, lc(1), &[a, g, a], None)
            .unwrap();
    }
    for k in 0..50 {
        ir.add_tri_output(big, "t", k, a, g, lc(2)).unwrap();
    }
    let small = ir.add_module("small");
    let x = ir.add_input(small, "x", 0).unwrap();
    let y = ir.add_input(small, "y", 0).unwrap();
    let z = ir.and(small, x, y, None).unwrap();
    ir.add_output(small, "z", 0, z).unwrap();
    ir.cell(small, CellKind::FullAdder, lc(1), &[x, y, z], None)
        .unwrap();
    ir.add_tri_output(small, "t", 0, x, z, lc(2)).unwrap();
    let leaf = ir.add_module("leaf");
    let la = ir.add_input(leaf, "a", 0).unwrap();
    ir.add_output(leaf, "a", 0, la).unwrap();
    ir.inst(small, leaf, "u", &[z]).unwrap();
    for _ in 0..50 {
        ir.inst(big, leaf, "u", &[a]).unwrap();
    }
    // The rows of `small`: 3 inputs and gates, 2 cell outputs, 1 instance output (nodes), 4
    // ports, 1 cell, 1 instance, 1 tri-state node.
    assert_eq!(ir.module_rows(small), 6 + 4 + 1 + 1 + 1);
    let before = crate::ir::rows_visited();
    let got = query_of(&ir, small);
    assert_eq!(crate::ir::rows_visited() - before, ir.module_rows(small));
    assert_eq!(got, scan_of(&ir, small));
    // The name key of a module visits its ports once.
    let before = crate::ir::rows_visited();
    let key = name_key(&ir, small);
    assert_eq!(crate::ir::rows_visited() - before, 4);
    assert_eq!(
        key(&CutPoint::Tri {
            tri: ir.tris_of(small)[0],
            pin: TriPin::En,
        })
        .as_deref(),
        Some("t[0]#tri_en")
    );
}

#[test]
fn set_dff_sync_sets_and_clears_the_synchronous_control_and_keeps_the_rest() {
    let (mut ir, m, [clk, g, e]) = base();
    let spec = DffSpec {
        clk,
        d: e,
        en: Some(g),
        async_ctrl: Some((g, SetReset::Set)),
        sync_ctrl: Some((e, SetReset::Set)),
    };
    let (s, _) = ir.dff(m, spec, "q", None).unwrap();
    ir.set_dff_sync(&[(s, Some((g, SetReset::Reset)))]).unwrap();
    let info = ir.seq_info(s);
    assert_eq!(info.sync_ctrl, Some((g, SetReset::Reset)));
    assert_eq!(info.async_ctrl, Some((g, SetReset::Set)));
    assert_eq!((info.clk, info.en, info.data), (Some(clk), Some(g), e));
    ir.set_dff_sync(&[(s, Some((e, SetReset::Set)))]).unwrap();
    assert_eq!(ir.seq_info(s).sync_ctrl, Some((e, SetReset::Set)));
    ir.set_dff_sync(&[(s, None)]).unwrap();
    let info = ir.seq_info(s);
    assert_eq!(info.sync_ctrl, None);
    assert_eq!(info.async_ctrl, Some((g, SetReset::Set)));
}

#[test]
fn set_dff_sync_refuses_a_latch_with_bit0122_and_changes_nothing() {
    let (mut ir, m, [clk, g, e]) = base();
    let ok = plain_dff(&mut ir, m, clk, "ok");
    let (latch, _) = ir.latch(m, e, g, "l", None).unwrap();
    let err = ir
        .set_dff_sync(&[(ok, Some((g, SetReset::Set))), (latch, None)])
        .unwrap_err();
    assert_eq!(code(&err), "BIT0122");
    assert_eq!(err.message, format!("{latch} is a latch, not a flop"));
    assert_eq!(ir.seq_info(ok).sync_ctrl, None);
    let (cg, _) = ir.clock_gate(m, clk, e, Lit::FALSE, "cg", None).unwrap();
    let err = ir.set_dff_sync(&[(cg, None)]).unwrap_err();
    assert_eq!(err.message, format!("{cg} is a clock gate, not a flop"));
}

#[test]
fn set_dff_sync_refuses_a_foreign_literal_a_deleted_and_a_missing_flop() {
    let (mut ir, m, [clk, g, _]) = base();
    let s = plain_dff(&mut ir, m, clk, "r");
    let o = ir.add_module("o");
    let x = ir.add_input(o, "x", 0).unwrap();
    let err = ir
        .set_dff_sync(&[(s, Some((g, SetReset::Set))), (s, Some((x, SetReset::Set)))])
        .unwrap_err();
    assert_eq!(code(&err), "BIT0101");
    assert_eq!(ir.seq_info(s).sync_ctrl, None);
    assert_eq!(
        code(&ir.set_dff_sync(&[(SeqId::new(99), None)]).unwrap_err()),
        "DB0002"
    );
    let node = ir.seq_info(s).node;
    ir.kill_node(node).unwrap();
    assert_eq!(code(&ir.set_dff_sync(&[(s, None)]).unwrap_err()), "DB0001");
}
