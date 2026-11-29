//! What the rules of the pass `narrow` leave to Rust tests. Each rule has its positive and its
//! negative case as a text file under `tests/passes/narrow/` (`tests/passes.rs`), checked against
//! the reference evaluator, with a mutation of the rule that the case must see fail. What text
//! cannot say stays here: the array flag of a read (the text form does not carry it), the result
//! at any thread count, the runner with its self-check, and the facts-off switch. The analysis
//! rules are in `narrow_facts.rs`, the guarded divisions of the facts-off mode in `narrow.rs`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    reason = "tests; a, b are operands, s a select, w a width, k a narrow width"
)]

use sc_api::knob::Knobs as _;
use sc_kernel::Env;
use sc_pass::run_pass;
use sc_synth::{WidthReduce, NarrowCounts, SynthKnobs, WordRefinement, WordSubject, narrow};
use sc_word::{NarrowOpts, OpKind, OpSpec, Pred, WordIr};

use crate::common::word_oracle::{B, regions};
use crate::narrow_facts::module;

fn run(ir: &WordIr) -> (WordIr, NarrowCounts) {
    let opts = NarrowOpts {
        facts: true,
        ..NarrowOpts::default()
    };
    narrow(ir, opts).unwrap_or_else(|d| panic!("{d:#?}"))
}

#[test]
fn an_array_read_is_left_alone() {
    let mut b = B::new();
    let sel = b.input("t", 2);
    let (x, y) = (b.input("a", 4), b.input("b", 4));
    let r = b.op(OpSpec::OnehotMux { sel, data: &[x, y] });
    let op = b.ir.value_op(r);
    b.ir.set_array_read(op).unwrap();
    let s = b.slice(r, 0, 1);
    b.out("o", s);
    let (after, counts) = run(&b.ir);
    assert_eq!(counts.stats.total(), 0);
    let m = after.modules()[0];
    let read = after
        .ops_of(m)
        .into_iter()
        .find(|o| after.op_kind(*o) == OpKind::OnehotMux)
        .unwrap();
    assert!(after.is_array_read(read));
}

fn many_modules() -> WordIr {
    let mut ir = WordIr::new();
    for k in 0..12u32 {
        let m = ir.add_module(&format!("m{k}")).unwrap();
        let mut b = B { ir, m };
        let (x, y) = (b.input("a", 8), b.input("b", 8));
        for i in 0..(4 + 30 * k) {
            let s = b.n2(OpKind::Add, x, y);
            let p = b.n2(OpKind::Mul, s, y);
            let t = b.slice(p, 0, 3 + i % 4);
            let c = b.cmp(Pred::Ult, t, t);
            b.out(&format!("o{i}"), t);
            b.out(&format!("c{i}"), c);
        }
        ir = b.ir;
    }
    ir
}

#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let ir = many_modules();
    let one = sc_kernel::run_at(1, || run(&ir)).unwrap();
    assert!(one.1.stats.total() > 0);
    for threads in [8, 16] {
        let n = sc_kernel::run_at(threads, || run(&ir)).unwrap();
        assert_eq!(n.1, one.1, "{threads} threads");
        assert!(
            sc_word::text::structurally_equal(&n.0, &one.0),
            "{threads} threads"
        );
    }
}

#[test]
fn the_pass_runs_through_the_runner_and_its_self_check() {
    let ir = many_modules();
    let mut env = Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "width_reduce".into();
    env.seed = 1;
    let mut s = WordSubject {
        ir: ir.clone(),
        regions: regions(),
        onehot_conflicts: 1000,
    };
    let mut pass = WidthReduce::default();
    run_pass(&mut env, &mut pass, &mut s, &WordRefinement).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(pass.counts.stats.total() > 0);
    let (direct, counts) = run(&ir);
    assert_eq!(pass.counts, counts);
    assert!(sc_word::text::structurally_equal(&s.ir, &direct));
}

#[test]
fn the_facts_off_pass_only_narrows_guarded_divisions() {
    let (b, _, _) = module(4, &|b, o| {
        let r = b.n2(OpKind::Add, o.a, o.b);
        vec![b.slice(r, 0, 2)]
    })
    .unwrap();
    let opts = NarrowOpts::default();
    let (after, counts) = narrow(&b.ir, opts).unwrap();
    assert_eq!(counts.stats.total(), 0);
    assert!(sc_word::text::structurally_equal(&b.ir, &after));
}
