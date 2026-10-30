//! The work of folding the users of a tie-off against the number of users: the rows that the
//! IR visits and the pops of the worklist.
//!
//! `kill_ops` reads every row of its module, so a fold that kills one op per call reads
//! rows in proportion to folds times ops. The test lowers a module with `n` ops that read a
//! tied-off wire and bounds the rows that the IR visits: linear is 4 times for 4 times the
//! users, quadratic is 16 times. One test function, so that no other thread moves the
//! counter while it measures.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; operands a, b and y"
)]

use sc_frontend::exchange::build::ExBuilder;
use sc_frontend::exchange::model::{BinOp, Exchange, VarKind};
use sc_frontend::lower::{LowerOptions, lower};

/// `wire t; assign t = 1'b0;` and `n` outputs `y_k = t & a`.
fn design(n: u32) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("g");
    let a = m.input("a", t1);
    let t = m.var("t", VarKind::Wire, t1);
    let (lt, k) = (m.refv(t), m.konst(t1, "0"));
    m.assign(lt, k);
    for i in 0..n {
        let y = m.output(&format!("y{i}"), t1);
        let (rt, ra) = (m.refv(t), m.refv(a));
        let and = m.binary(BinOp::And, rt, ra);
        let ly = m.refv(y);
        m.assign(ly, and);
    }
    m.done();
    b.finish(&[0])
}

/// The rows that the IR visits while lowering `n` users.
fn rows(n: u32) -> u64 {
    let ex = design(n);
    let before = sc_word::ir::rows_visited();
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap();
    let rows = sc_word::ir::rows_visited() - before;
    drop(l);
    rows
}

#[test]
fn rows_visited_grow_linearly_with_the_users_of_a_tie_off() {
    let (small, large) = (rows(500), rows(2000));
    assert!(small > 0, "nothing was visited");
    assert!(
        large <= small * 6,
        "{small} rows for 500 users, {large} for 2000"
    );
    pops_of_the_worklist_grow_linearly_with_a_chain_of_folded_muxes();
}

/// `wire tie; assign tie = 1'b1;` and a chain `d[i] = tie ? d[i-1] : q[i]` of `n` muxes, the
/// assignments written in descending order when `descending`.
fn chain(n: u32, descending: bool) -> Exchange {
    let mut b = ExBuilder::new();
    let t1 = b.bits(1, false, false);
    let mut m = b.module("g");
    let q: Vec<u32> = (0..=n).map(|i| m.input(&format!("q{i}"), t1)).collect();
    let y = m.output("y", t1);
    let tie = m.var("tie", VarKind::Wire, t1);
    let (lt, k) = (m.refv(tie), m.konst(t1, "1"));
    m.assign(lt, k);
    let d: Vec<u32> = (0..=n)
        .map(|i| m.var(&format!("d{i}"), VarKind::Wire, t1))
        .collect();
    let (l0, r0) = (m.refv(d[0]), m.refv(q[0]));
    m.assign(l0, r0);
    let order: Vec<u32> = if descending {
        (1..=n).rev().collect()
    } else {
        (1..=n).collect()
    };
    for i in order {
        let (rt, rp, rq) = (
            m.refv(tie),
            m.refv(d[i as usize - 1]),
            m.refv(q[i as usize]),
        );
        let c = m.cond(rt, rp, rq);
        let l = m.refv(d[i as usize]);
        m.assign(l, c);
    }
    let (ly, rl) = (m.refv(y), m.refv(d[n as usize]));
    m.assign(ly, rl);
    m.done();
    b.finish(&[0])
}

/// The pops of the worklist that lowering the chain of `n` muxes makes.
fn pops(n: u32, descending: bool) -> u64 {
    let ex = chain(n, descending);
    let before = sc_frontend::lower::refold_pops();
    let l = lower(&ex, &LowerOptions::defaults(), None).unwrap();
    let pops = sc_frontend::lower::refold_pops() - before;
    drop(l);
    pops
}

fn pops_of_the_worklist_grow_linearly_with_a_chain_of_folded_muxes() {
    for descending in [false, true] {
        let (small, large) = (pops(500, descending), pops(2000, descending));
        assert!(small > 0, "nothing was popped");
        assert!(
            large <= small * 6,
            "descending {descending}: {small} pops for 500 muxes, {large} for 2000"
        );
    }
}
