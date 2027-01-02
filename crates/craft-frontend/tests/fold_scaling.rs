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

use craft_frontend::exchange::build::ExBuilder;
use craft_frontend::exchange::model::{BinOp, Exchange, VarKind};
use craft_frontend::lower::{LowerOptions, lower_counted};

/// The lowering of `ex` with the counters `probes` on its Word IR.
fn lower(ex: &Exchange, probes: &craft_word::Probes) -> craft_frontend::lower::Lowered {
    lower_counted(
        ex,
        &LowerOptions::defaults(),
        None,
        &[],
        &|| Ok(()),
        probes.clone(),
    )
    .unwrap()
}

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
    let probes = craft_word::Probes::counting();
    drop(lower(&ex, &probes));
    probes.rows.get()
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
    steps_of_the_signal_walk_grow_linearly_with_the_registers_of_a_module();
}

/// `n` copies of `always_comb begin r = d; if (valid) r[1:0] = ~d[1:0]; end`,
/// `assign stall = (r[3:2] == 2'b01) & x;`, `assign valid = x & ~stall;` and
/// `assign y = valid;`: each is a cycle set of the bit split whose merge mux asks for the
/// signal of its data bits.
fn fields(n: u32) -> Exchange {
    use craft_frontend::exchange::build::span;
    use craft_frontend::exchange::model::{Expr, UnaryOp};
    let mut b = ExBuilder::new();
    let (t1, t2, t4) = (
        b.bits(1, false, false),
        b.bits(2, false, false),
        b.bits(4, false, false),
    );
    let mut m = b.module("g");
    let d = m.input("d", t4);
    let x = m.input("x", t1);
    for i in 0..n {
        let y = m.output(&format!("y{i}"), t1);
        let r = m.var(&format!("r{i}"), VarKind::Variable, t4);
        let stall = m.var(&format!("stall{i}"), VarKind::Wire, t1);
        let valid = m.var(&format!("valid{i}"), VarKind::Wire, t1);
        let (lr, rd) = (m.refv(r), m.refv(d));
        let first = m.stmt_assign(lr, rd, false);
        let (lr, rd) = (m.refv(r), m.refv(d));
        let lhs = m.expr(Expr::Member {
            base: lr,
            lo: 0,
            width: 2,
            ty: t2,
            span: span(),
        });
        let src = m.expr(Expr::Member {
            base: rd,
            lo: 0,
            width: 2,
            ty: t2,
            span: span(),
        });
        let inv = m.unary(UnaryOp::Not, src);
        let write = m.stmt_assign(lhs, inv, false);
        let rv = m.refv(valid);
        let guarded = m.stmt_if(rv, write, None);
        let body = m.stmt_block(&[first, guarded]);
        m.proc_comb(body);
        let rr = m.refv(r);
        let hi = m.expr(Expr::Member {
            base: rr,
            lo: 2,
            width: 2,
            ty: t2,
            span: span(),
        });
        let one = m.konst(t2, "1");
        let is_one = m.binary(BinOp::Eq, hi, one);
        let rx = m.refv(x);
        let both = m.binary(BinOp::And, is_one, rx);
        let ls = m.refv(stall);
        m.assign(ls, both);
        let (rx, rs) = (m.refv(x), m.refv(stall));
        let ns = m.unary(UnaryOp::Not, rs);
        let v = m.binary(BinOp::And, rx, ns);
        let lv = m.refv(valid);
        m.assign(lv, v);
        let (ly, rv) = (m.refv(y), m.refv(valid));
        m.assign(ly, rv);
    }
    m.done();
    b.finish(&[0])
}

/// The steps of the signal walk that lowering `n` such registers makes.
fn steps(n: u32) -> u64 {
    let ex = fields(n);
    let probes = craft_word::Probes::counting();
    drop(lower(&ex, &probes));
    probes.root_steps.get()
}

fn steps_of_the_signal_walk_grow_linearly_with_the_registers_of_a_module() {
    let (small, large) = (steps(200), steps(800));
    assert!(small > 0, "nothing was walked");
    assert!(
        large <= small * 6,
        "{small} steps for 200 registers, {large} for 800"
    );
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
    let probes = craft_word::Probes::counting();
    drop(lower(&ex, &probes));
    probes.fold_pops.get()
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
