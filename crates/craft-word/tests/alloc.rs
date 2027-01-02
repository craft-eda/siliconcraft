//! The verifier checks the name of a register by counting, so a register of the largest width
//! costs no allocation per bit. A counting allocator records the largest single allocation.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use craft_alloc_probe::Counting;
use craft_db::DpRegionTable;
use craft_word::{MAX_WIDTH, OpSpec, ValueId, VerifyOptions, WordIr, verify};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// A module with a register of `MAX_WIDTH` bits called `name`.
fn register(name: &str) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let val = |ir: &WordIr, op| ValueId::new(ir.op_results(op).start);
    let clk = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "clk",
                width: 1,
            },
            None,
            None,
        )
        .unwrap();
    let d = ir
        .add_op(
            m,
            OpSpec::Input {
                name: "d",
                width: MAX_WIDTH,
            },
            None,
            None,
        )
        .unwrap();
    let (clk, d) = (val(&ir, clk), val(&ir, d));
    let reg = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let q = val(&ir, reg);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "o",
            value: q,
        },
        None,
        None,
    )
    .unwrap();
    ir
}

/// The codes of the verifier and the largest single allocation of the call.
fn check(ir: &WordIr) -> (Vec<String>, usize) {
    let table = DpRegionTable::default();
    ALLOC.reset();
    let report = verify(ir, &table, &VerifyOptions::structural(1000));
    let largest = ALLOC.largest();
    let codes = report
        .diags
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect();
    (codes, largest)
}

#[test]
fn a_register_of_the_largest_width_verifies_without_a_name_per_bit() {
    const MIB: usize = 1 << 20;
    assert_eq!(MAX_WIDTH, 1 << 24);
    let (codes, largest) = check(&register(&format!("q[{}:0]", MAX_WIDTH - 1)));
    assert!(codes.is_empty(), "{codes:?}");
    assert!(largest < MIB, "largest allocation {largest}");
    // A name that is one bit short is refused, also without a list of the bits.
    let (codes, largest) = check(&register(&format!("q[{}:0]", MAX_WIDTH - 2)));
    assert_eq!(codes, ["WRD0121"]);
    assert!(largest < MIB, "largest allocation {largest}");
}
