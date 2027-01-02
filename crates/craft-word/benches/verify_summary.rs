//! Verifying a module with many inputs and outputs must not cost inputs times ops.
//!
//! The callee has `w` inputs and `w` outputs. All inputs feed one XOR chain `t`, and output
//! `i` is `t & x_i`, so every output cone holds the whole chain. A top module instantiates
//! the callee, which makes the verifier summarise it.
#![allow(clippy::unwrap_used)] // A bench may unwrap, like a test.

use craft_db::DpRegionTable;
use craft_word::{OpId, OpKind, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, verify};
use divan::Bencher;

fn main() {
    divan::main();
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn inputs(ir: &mut WordIr, m: WModuleId, prefix: &str, w: u32) -> Vec<ValueId> {
    (0..w)
        .map(|i| {
            let name = format!("{prefix}{i}");
            let spec = OpSpec::Input {
                name: &name,
                width: 8,
            };
            let op = ir.add_op(m, spec, None, None).unwrap();
            value(ir, op)
        })
        .collect()
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, a: ValueId, b: ValueId) -> ValueId {
    let spec = OpSpec::Nary {
        kind,
        args: &[a, b],
    };
    let op = ir.add_op(m, spec, None, None).unwrap();
    value(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, value: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value }, None, None)
        .unwrap();
}

fn build(w: u32) -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let xs = inputs(&mut ir, leaf, "x", w);
    let mut t = xs[0];
    for &x in &xs[1..] {
        t = nary(&mut ir, leaf, OpKind::Xor, t, x);
    }
    for (i, &x) in xs.iter().enumerate() {
        let o = nary(&mut ir, leaf, OpKind::And, t, x);
        output(&mut ir, leaf, &format!("y{i}"), o);
    }
    let top = ir.add_module("top").unwrap();
    let ins = inputs(&mut ir, top, "a", w);
    let spec = OpSpec::Inst {
        callee: leaf,
        name: "u",
        args: &ins,
    };
    let inst = ir.add_op(top, spec, None, None).unwrap();
    for (i, v) in ir.op_results(inst).enumerate() {
        output(&mut ir, top, &format!("b{i}"), ValueId::new(v));
    }
    ir
}

#[divan::bench(args = [1000, 2000, 4000], sample_count = 10)]
fn verify_wide(bencher: Bencher, w: u32) {
    let ir = build(w);
    let regions = DpRegionTable::default();
    let opts = VerifyOptions::structural(1000);
    assert!(verify(&ir, &regions, &opts).is_ok());
    bencher.bench_local(|| verify(&ir, &regions, &opts));
}
