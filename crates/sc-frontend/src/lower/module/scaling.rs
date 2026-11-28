//! The work of the module passes against the number of modules.
//!
//! A design of N small modules is lowered at N and 4N. The passes of one module (`resolve`,
//! `split_cycles`, `remove_dead_ops`, the removal of merged tri-state ops) must cost the size
//! of that module, so the op rows that the Word IR visits grow 4 times for 4 times the modules.
//! A pass that scans the whole design for each module visits 16 times as many rows. The count
//! is a work unit, not a time, so the test is deterministic.

#![allow(
    clippy::many_single_char_names,
    reason = "operands a, b and y of the generated modules"
)]

use super::super::{LowerOptions, lower_counted};
use crate::exchange::build::ExBuilder;
use crate::exchange::model::{BinOp, Exchange};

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
        let t = m.var("t", crate::exchange::model::VarKind::Variable, ty);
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

/// The op rows that the Word IR visits while lowering `n` modules.
fn rows(n: u32) -> u64 {
    let ex = design(n);
    let probes = sc_word::Probes::counting();
    lower_counted(&ex, &OPTS, None, &[], &|| Ok(()), probes.clone())
        .unwrap_or_else(|d| panic!("{d:#?}"));
    probes.rows.get()
}

#[test]
fn rows_visited_grow_with_the_number_of_modules() {
    let (small, large) = (rows(50), rows(200));
    assert!(small > 0, "the passes visited no rows");
    // Linear is 4; a scan of the design per module is 16.
    assert!(
        large <= small * 5,
        "{small} rows for 50 modules, {large} for 200"
    );
}
