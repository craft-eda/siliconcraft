//! The memory that lowering requests against the number of modules.
//!
//! A pass that sizes a table by the whole design for each module (readers per value, an op
//! index) requests memory that grows with modules times design size. The test lowers a design
//! of 50 modules and one of 200 and bounds the bytes requested: linear is 4 times, quadratic
//! is 16 times. One test function, so that no other thread allocates while it measures.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; operands a, b and y"
)]

use sc_alloc_probe::Counting;
use sc_frontend::exchange::build::ExBuilder;
use sc_frontend::exchange::model::{BinOp, Exchange, VarKind};
use sc_frontend::lower::{LowerOptions, lower};

#[global_allocator]
static ALLOC: Counting = Counting::new();

const OPTS: LowerOptions = LowerOptions {
    array_warn_bits: u64::MAX,
    unroll_limit: 1 << 20,
    array_marks: false,
    array_min_rows: 16,
};

/// A top that instantiates `n` modules of different definitions, each with a combinational
/// procedure `t = a + b; y = t & a;`.
fn design(n: u32) -> Exchange {
    let mut b = ExBuilder::new();
    let ty = b.bits(8, false, false);
    let mut defs = Vec::new();
    for k in 0..n {
        let mut m = b.module(&format!("leaf{k}"));
        let a = m.input("a", ty);
        let bb = m.input("b", ty);
        let y = m.output("y", ty);
        let t = m.var("t", VarKind::Variable, ty);
        let (lt, ra, rb) = (m.refv(t), m.refv(a), m.refv(bb));
        let sum = m.binary(BinOp::Add, ra, rb);
        let s0 = m.stmt_assign(lt, sum, false);
        let (ly, rt, ra2) = (m.refv(y), m.refv(t), m.refv(a));
        let and = m.binary(BinOp::And, rt, ra2);
        let s1 = m.stmt_assign(ly, and, false);
        let body = m.stmt_block(&[s0, s1]);
        m.proc_comb(body);
        defs.push(m.done());
    }
    let mut top = b.module("top");
    let a = top.input("a", ty);
    let bb = top.input("b", ty);
    let outs: Vec<u32> = (0..n).map(|k| top.output(&format!("y{k}"), ty)).collect();
    for (k, (def, y)) in defs.iter().zip(&outs).enumerate() {
        let (ra, rb, ry) = (top.refv(a), top.refv(bb), top.refv(*y));
        top.inst(&format!("u{k}"), *def, &[Some(ra), Some(rb), Some(ry)]);
    }
    top.done();
    b.finish(&[n])
}

/// The bytes that lowering `n` modules requests.
fn bytes(n: u32) -> usize {
    let ex = design(n);
    ALLOC.reset();
    let l = lower(&ex, &OPTS, None).unwrap();
    let total = ALLOC.total();
    drop(l);
    total
}

#[test]
fn requested_bytes_grow_with_the_number_of_modules() {
    let (small, large) = (bytes(100), bytes(800));
    assert!(small > 0, "nothing was requested");
    assert!(
        large <= small * 11,
        "{small} bytes for 100 modules, {large} for 800"
    );
}
