//! BO1: the `Strash` pass on the Bit IR: duplicated gates merge, the result is equal at its cut
//! points, a job with nothing to gain is left alone, a region border stays, and the result does
//! not depend on the thread count.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; literals read best as a, b, m"
)]

use sc_bit::{BModuleId, BitIr, NodeKind};
use sc_core::id::DpRegionId;
use sc_db::DpRegionTable;
use sc_kernel::{Env, run_at};
use sc_pass::run_pass;
use sc_synth::rewrite::RewriteRefinement;
use sc_synth::{BitSubject, Strash, SynthKnobs};

fn env() -> Env {
    let mut env = Env::default();
    for d in SynthKnobs::defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "strash".into();
    env.seed = 1;
    env
}

fn subject(ir: BitIr) -> BitSubject {
    BitSubject {
        ir,
        regions: DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    }
}

fn gates(ir: &BitIr, m: BModuleId) -> usize {
    ir.nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .count()
}

/// `o0` and `o1` are `(a & b) & c`, built twice; with a region the copies are in region 0.
fn duplicated(region: Option<DpRegionId>) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let c = ir.add_input(m, "c", 0).unwrap();
    let x1 = ir.and(m, a, b, region).unwrap();
    let x2 = ir.and(m, a, b, region).unwrap();
    let y1 = ir.and(m, x1, c, region).unwrap();
    let y2 = ir.and(m, x2, c, region).unwrap();
    ir.add_output(m, "o0", 0, y1).unwrap();
    ir.add_output(m, "o1", 0, y2).unwrap();
    (ir, m)
}

fn run(ir: &BitIr) -> (BitSubject, Strash) {
    let mut s = subject(ir.clone());
    let mut pass = Strash::default();
    run_pass(&mut env(), &mut pass, &mut s, &RewriteRefinement).unwrap();
    (s, pass)
}

#[test]
fn duplicated_gates_are_merged_and_the_check_passes() {
    let (ir, m) = duplicated(None);
    let (s, pass) = run(&ir);
    assert_eq!(gates(&ir, m), 4);
    assert_eq!(gates(&s.ir, m), 2);
    assert_eq!(pass.report.jobs, 1);
    assert_eq!(pass.report.changed, 1);
    assert_eq!(pass.report.ands_before, 4);
    assert_eq!(pass.report.ands_after, 2);
}

#[test]
fn a_hashed_module_is_a_fixed_point() {
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let a = ir.add_input(m, "a", 0).unwrap();
    let b = ir.add_input(m, "b", 0).unwrap();
    let g = ir.and(m, a, b, None).unwrap();
    let x = ir.xor(m, g, a, None).unwrap();
    ir.add_output(m, "o", 0, x).unwrap();
    let (s, pass) = run(&ir);
    assert_eq!(pass.report.changed, 0);
    assert_eq!(gates(&s.ir, m), 2);
}

#[test]
fn a_region_is_a_border_the_copies_in_it_still_merge_inside() {
    let (ir, m) = duplicated(Some(DpRegionId::new(0)));
    let (s, pass) = run(&ir);
    assert_eq!(pass.report.changed, 1);
    assert_eq!(gates(&s.ir, m), 2);
}

#[test]
fn the_result_does_not_depend_on_the_thread_count() {
    let (ir, _) = duplicated(None);
    let one = run_at(1, || run(&ir).0.ir).unwrap();
    for threads in [8, 16] {
        let n = run_at(threads, || run(&ir).0.ir).unwrap();
        assert!(one.content_eq(&n), "{threads} threads");
    }
}
