//! A clone of the Bit IR shares everything: the input that `run_pass` keeps costs no memory
//! until the pass writes. A counting allocator sees the bytes a clone and a read-only use of
//! it allocate. Its own test binary because the allocator is process-wide state.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use craft_alloc_probe::Counting;
use craft_bit::{BModuleId, BitIr, DffSpec};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// A flat module with `n` named registers and `n` gates.
fn design(n: u32) -> BitIr {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let clk = ir.add_input(m, "clk", 0).unwrap();
    let mut prev = ir.add_input(m, "d", 0).unwrap();
    for i in 0..n {
        let a = ir.and(m, prev, clk, None).unwrap();
        let spec = DffSpec {
            clk,
            d: a,
            en: None,
            async_ctrl: None,
            sync_ctrl: None,
        };
        let (_, q) = ir.dff(m, spec, &format!("r{i}"), None).unwrap();
        prev = q;
    }
    ir.add_output(m, "q", 0, prev).unwrap();
    ir
}

#[test]
fn a_clone_allocates_nothing_and_a_write_lists_only_its_chunks() {
    let mut ir = design(100_000);
    ALLOC.reset();
    let since = ir.clone();
    assert_eq!(ALLOC.total(), 0, "the clone shares every table and map");
    assert_eq!(ir.changed_units(&since), Vec::<u32>::new());
    // A write after the clone lists only the chunks it wrote (the new rows of the nodes, the
    // ports and the string table), and the maps are copied for the writer on first use.
    let m = BModuleId::new(0);
    ir.add_input(m, "clk2", 0).unwrap();
    let names: Vec<&str> = ir
        .changed_units(&since)
        .into_iter()
        .map(craft_bit::column_name)
        .collect();
    for want in ["nodes.fanin", "ports.name", "strings"] {
        assert!(names.contains(&want), "{want} in {names:?}");
    }
    assert!(
        names
            .iter()
            .all(|n| n.starts_with("nodes.") || n.starts_with("ports.") || *n == "strings"),
        "{names:?}"
    );
}
