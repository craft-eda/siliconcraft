//! Tests of `BitIr::kill_nodes`.
#![allow(
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "literals and ids read best as a, b, c, m, n"
)]

use crate::*;

fn code(d: &sc_api::diag::Diagnostic) -> &str {
    d.code().as_str()
}

fn base() -> (BitIr, BModuleId, [Lit; 3]) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    (ir, m, [a, b, c])
}

fn spec(clk: Lit, d: Lit) -> DffSpec {
    DffSpec {
        clk,
        d,
        en: None,
        async_ctrl: None,
        sync_ctrl: None,
    }
}

#[test]
fn removes_a_cycle_of_registers_in_one_call() {
    let (mut ir, m, [clk, a, _]) = base();
    let (s0, q0) = ir.dff(m, spec(clk, Lit::FALSE), "r0", None).unwrap();
    let (s1, q1) = ir.dff(m, spec(clk, Lit::FALSE), "r1", None).unwrap();
    let x = ir.xor(m, q1, a, None).unwrap();
    ir.set_seq_data(s0, x).unwrap();
    ir.set_seq_data(s1, q0).unwrap();
    // One at a time each register has a user in the other one.
    assert_eq!(code(&ir.kill_node(q0.node()).unwrap_err()), "BIT0001");
    assert_eq!(code(&ir.kill_node(q1.node()).unwrap_err()), "BIT0001");
    let before = ir.clone();
    // The XOR feeds only r0, but it is not in the set: a user remains and nothing changes.
    let e = ir.kill_nodes(&[q0.node(), q1.node()]).unwrap_err();
    assert_eq!(code(&e), "BIT0001");
    assert!(e.message.contains("still has users"), "{}", e.message);
    assert!(ir.content_eq(&before));
    ir.kill_nodes(&[q0.node(), q1.node(), x.node()]).unwrap();
    assert!(!ir.is_alive(q0.node()) && !ir.is_alive(q1.node()) && !ir.is_alive(x.node()));
    assert!(ir.is_alive(a.node()));
}

#[test]
fn keeps_a_node_that_a_live_row_reads() {
    let (mut ir, m, [clk, a, _]) = base();
    let (_, q) = ir.dff(m, spec(clk, a), "r", None).unwrap();
    let (_, q2) = ir.dff(m, spec(clk, q), "s", None).unwrap();
    ir.add_output(m, "o", 0, q2).unwrap();
    let e = ir.kill_nodes(&[q.node()]).unwrap_err();
    assert_eq!(code(&e), "BIT0001");
    assert!(e.message.contains(&q.node().to_string()), "{}", e.message);
    assert!(ir.is_alive(q.node()));
}

#[test]
fn refuses_what_it_cannot_remove() {
    let (mut ir, m, [clk, a, _]) = base();
    let (_, q) = ir.dff(m, spec(clk, a), "r", None).unwrap();
    assert_eq!(code(&ir.kill_nodes(&[a.node()]).unwrap_err()), "BIT0005");
    assert_eq!(
        code(&ir.kill_nodes(&[NodeId::new(0)]).unwrap_err()),
        "BIT0003"
    );
    assert_eq!(
        code(&ir.kill_nodes(&[NodeId::new(999)]).unwrap_err()),
        "DB0002"
    );
    assert_eq!(
        code(&ir.kill_nodes(&[q.node(), q.node()]).unwrap_err()),
        "BIT0004"
    );
    assert!(ir.is_alive(q.node()));
    ir.kill_nodes(&[q.node()]).unwrap();
    assert_eq!(code(&ir.kill_nodes(&[q.node()]).unwrap_err()), "DB0001");
}

#[test]
fn a_literal_of_a_node_that_does_not_exist_is_bit0101_and_changes_nothing() {
    let (mut ir, m, [clk, a, b]) = base();
    let (_, q) = ir.dff(m, spec(clk, a), "r", None).unwrap();
    let g = ir.and(m, q, b, None).unwrap();
    ir.add_output(m, "o", 0, g).unwrap();
    // The gate reads a literal far past the last node, as a damaged value could.
    ir.nodes.fanin.set(g.node().raw(), [1 << 20, q.raw()]);
    let before = ir.clone();
    let e = ir.unread_nodes().unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    assert!(e.message.contains("does not exist"), "{}", e.message);
    let e = ir.kill_nodes(&[q.node()]).unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    assert!(e.message.contains("does not exist"), "{}", e.message);
    let e = ir
        .unread_nodes_with_roots(&[NodeId::new(1 << 20)])
        .unwrap_err();
    assert_eq!(code(&e), "BIT0101");
    assert!(ir.content_eq(&before));
}

#[test]
fn roots_keep_what_they_read() {
    let (mut ir, m, [clk, a, b]) = base();
    let g = ir.and(m, a, b, None).unwrap();
    let (_, q) = ir.dff(m, spec(clk, g), "kept", None).unwrap();
    assert_eq!(ir.unread_nodes().unwrap(), [g.node(), q.node()]);
    assert_eq!(ir.unread_nodes_with_roots(&[q.node()]).unwrap(), []);
}

#[test]
fn unread_nodes_follow_reads_to_a_fixed_point() {
    let (mut ir, m, [clk, a, b]) = base();
    // live: read by an output through an AND.
    let (_, live_q) = ir.dff(m, spec(clk, a), "live", None).unwrap();
    let y = ir.and(m, live_q, b, None).unwrap();
    ir.add_output(m, "o", 0, y).unwrap();
    // self: a register that only reads itself.
    let (s_self, q_self) = ir.dff(m, spec(clk, Lit::FALSE), "self", None).unwrap();
    ir.set_seq_data(s_self, q_self).unwrap();
    // chain: `head` reads `tail`, nothing reads `head`.
    let (_, tail) = ir.dff(m, spec(clk, a), "tail", None).unwrap();
    let (_, head) = ir.dff(m, spec(clk, tail), "head", None).unwrap();
    // The logic that feeds only the chain is unread too.
    let dead_and = ir.and(m, a, b, None).unwrap();
    let (_, gated) = ir.dff(m, spec(clk, dead_and), "gated", None).unwrap();
    let unread = ir.unread_nodes().unwrap();
    let want = [
        q_self.node(),
        tail.node(),
        head.node(),
        dead_and.node(),
        gated.node(),
    ];
    assert_eq!(unread, want);
    assert!(!unread.contains(&live_q.node()) && !unread.contains(&y.node()));
    ir.kill_nodes(&unread).unwrap();
    assert!(ir.unread_nodes().unwrap().is_empty());
}

#[test]
fn a_clock_or_an_enable_is_a_read() {
    let (mut ir, m, [a, b, c]) = base();
    let (_, gate) = ir.clock_gate(m, a, b, Lit::FALSE, "cg", None).unwrap();
    let (_, q) = ir
        .dff(
            m,
            DffSpec {
                clk: gate,
                d: c,
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "r",
            None,
        )
        .unwrap();
    // Nothing reads `r`: it goes, and then the clock gate that only clocked it.
    assert_eq!(ir.unread_nodes().unwrap(), [gate.node(), q.node()]);
    ir.add_output(m, "o", 0, q).unwrap();
    assert!(ir.unread_nodes().unwrap().is_empty());
}

#[test]
fn ports_instances_and_cells_are_reads() {
    let (mut ir, m, [clk, a, b]) = base();
    let leaf = ir.add_module("leaf");
    let lx = ir.add_input(leaf, "x", 0).unwrap();
    ir.add_output(leaf, "y", 0, lx).unwrap();
    let (_, q_inst) = ir.dff(m, spec(clk, a), "to_inst", None).unwrap();
    let (_, q_cell) = ir.dff(m, spec(clk, b), "to_cell", None).unwrap();
    // The callee does not matter: an instance input is a read.
    ir.inst(m, leaf, "u", &[q_inst]).unwrap();
    ir.fixed_cell(
        m,
        sc_core::id::LibCellId::new(3),
        "c",
        &[(0, q_cell)],
        &[1],
        None,
    )
    .unwrap();
    assert!(ir.unread_nodes().unwrap().is_empty());
}
