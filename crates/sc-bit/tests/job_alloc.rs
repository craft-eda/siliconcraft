//! A job export costs by the job, not by the design. A counting allocator sums the bytes
//! requested by `export_job` and `splice_job` of one small cone alone and next to a module
//! of 200 000 nodes.

#![allow(clippy::unwrap_used, reason = "a test panics on failure")]

use sc_alloc_probe::Counting;
use sc_bit::BitIr;
use sc_bit::aiger::{JobSpec, export_job, splice_job};

#[global_allocator]
static ALLOC: Counting = Counting::new();

/// A module with a small cone `(a ^ b) & c` and, if `pad` is not zero, another module of a
/// long chain. Returns the design and the job.
fn design(pad: usize) -> (BitIr, JobSpec) {
    let mut ir = BitIr::new();
    if pad > 0 {
        let big = ir.add_module("big");
        let mut xor_out = ir.add_input(big, "x", 0).unwrap();
        let and_out = ir.add_input(big, "y", 0).unwrap();
        for _ in 0..pad {
            xor_out = ir.xor(big, xor_out, and_out, None).unwrap();
            xor_out = ir.and(big, xor_out, and_out.not(), None).unwrap();
        }
        ir.add_output(big, "o", 0, xor_out).unwrap();
    }
    let small = ir.add_module("small");
    let in_a = ir.add_input(small, "a", 0).unwrap();
    let in_b = ir.add_input(small, "b", 0).unwrap();
    let in_c = ir.add_input(small, "c", 0).unwrap();
    let xor_out = ir.xor(small, in_a, in_b, None).unwrap();
    let and_out = ir.and(small, xor_out, in_c, None).unwrap();
    ir.add_output(small, "y", 0, and_out).unwrap();
    let job = JobSpec {
        module: small,
        region: None,
        inputs: vec![in_a, in_b, in_c],
        outputs: vec![and_out],
    };
    (ir, job)
}

/// The bytes requested by one export and one splice of the job.
fn cost(pad: usize) -> usize {
    let (mut ir, job) = design(pad);
    ALLOC.reset();
    let (aig, _) = export_job(&ir, &job).unwrap();
    splice_job(&mut ir, &job, &aig).unwrap();
    ALLOC.total()
}

/// One test function, so that no other thread allocates while a job is measured.
#[test]
fn job_cost_does_not_follow_the_design() {
    let alone = cost(0);
    let padded = cost(100_000);
    assert!(
        padded < alone + 16 * 1024,
        "alone {alone} bytes, next to a large module {padded} bytes"
    );
}
