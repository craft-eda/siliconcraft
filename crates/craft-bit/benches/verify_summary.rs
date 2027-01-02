//! Verifying a module with many inputs and outputs must not cost inputs times nodes.
//!
//! The callee has `w` inputs and `w` outputs. All inputs feed one XOR chain `t`, and output
//! `i` is `t & x_i`, so every output cone holds the whole chain. A top module instantiates
//! the callee, which makes the verifier summarise it.
#![allow(clippy::unwrap_used)] // A bench may unwrap, like a test.

use craft_bit::{BitIr, verify};
use craft_db::DpRegionTable;
use divan::Bencher;

fn main() {
    divan::main();
}

fn build(w: u32) -> BitIr {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let xs: Vec<_> = (0..w)
        .map(|i| ir.add_input(leaf, "x", i).unwrap())
        .collect();
    let mut t = xs[0];
    for &x in &xs[1..] {
        t = ir.xor(leaf, t, x, None).unwrap();
    }
    for (i, &x) in (0..).zip(&xs) {
        let o = ir.and(leaf, t, x, None).unwrap();
        ir.add_output(leaf, "y", i, o).unwrap();
    }
    let top = ir.add_module("top");
    let ins: Vec<_> = (0..w).map(|i| ir.add_input(top, "a", i).unwrap()).collect();
    let (_, outs) = ir.inst(top, leaf, "u", &ins).unwrap();
    for (i, &o) in (0..).zip(&outs) {
        ir.add_output(top, "b", i, o).unwrap();
    }
    ir
}

#[divan::bench(args = [1000, 2000, 4000], sample_count = 10)]
fn verify_wide(bencher: Bencher, w: u32) {
    let ir = build(w);
    let regions = DpRegionTable::default();
    assert!(verify(&ir, &regions).is_ok());
    bencher.bench_local(|| verify(&ir, &regions));
}
