//! `WordSubject::holds_kinds`: the answer the runner reads to skip a pass with nothing to do.

#![allow(clippy::unwrap_used, reason = "tests")]

use craft_db::DpRegionTable;
use craft_kernel::run_at;
use craft_pass::Subject;
use craft_word::{OpKind, OpSpec, ValueId, WordIr};
use sc_synth::WordSubject;

fn subject(ir: WordIr) -> WordSubject {
    WordSubject {
        ir,
        regions: DpRegionTable::default(),
        onehot_conflicts: 1000,
    }
}

fn input(ir: &mut WordIr, m: craft_word::WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    ValueId::new(ir.op_results(op).start)
}

/// `top` has an input, an `and` and an output; `lib` is a library module with an input and an
/// output, so the kinds `input` and `output` are there twice.
fn small() -> WordIr {
    let mut ir = WordIr::new();
    let lib = ir.add_library_module("lib").unwrap();
    let pin = input(&mut ir, lib, "I", 1);
    ir.add_op(
        lib,
        OpSpec::LibraryOutput {
            name: "O",
            width: 1,
            deps: &[pin],
        },
        None,
        None,
    )
    .unwrap();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 4);
    let and = ir
        .add_op(
            m,
            OpSpec::Nary {
                kind: OpKind::And,
                args: &[a, a],
            },
            None,
            None,
        )
        .unwrap();
    let y = ValueId::new(ir.op_results(and).start);
    ir.add_op(
        m,
        OpSpec::Output {
            name: "y",
            value: y,
        },
        None,
        None,
    )
    .unwrap();
    ir
}

#[test]
fn a_subject_holds_the_kinds_of_its_live_ops_and_no_other() {
    let s = subject(small());
    assert!(s.holds_kinds(&["and"]));
    assert!(s.holds_kinds(&["array_get", "and"]));
    assert!(!s.holds_kinds(&["array_get", "undef"]));
    assert!(!s.holds_kinds(&[]));
}

#[test]
fn a_name_that_is_no_op_kind_never_skips_the_pass() {
    // The pass runs rather than being skipped for a misspelt name (`sc-app` refuses the name in
    // a `PassMeta`, `APP0057`), whatever else is listed.
    let s = subject(small());
    assert!(s.holds_kinds(&["no_such_op"]));
    assert!(s.holds_kinds(&["array_gett"]));
    assert!(s.holds_kinds(&["word.and"]));
    assert!(s.holds_kinds(&["undef", "no_such_op"]));
}

#[test]
fn a_library_module_does_not_count() {
    // A design of a library
    // module and an empty top holds no `input` and no `output`.
    let mut ir = WordIr::new();
    let lib = ir.add_library_module("lib").unwrap();
    let pin = input(&mut ir, lib, "I", 1);
    ir.add_op(
        lib,
        OpSpec::LibraryOutput {
            name: "O",
            width: 1,
            deps: &[pin],
        },
        None,
        None,
    )
    .unwrap();
    ir.add_module("top").unwrap();
    let s = subject(ir);
    assert!(!s.holds_kinds(&["input"]));
    assert!(!s.holds_kinds(&["output"]));
    // The same kinds in `small`, whose top has them, are held.
    assert!(subject(small()).holds_kinds(&["input", "output"]));
}

#[test]
fn a_killed_op_does_not_count() {
    let mut ir = small();
    let m = ir.modules()[1];
    let u = ir
        .add_op(m, OpSpec::Undef { width: 2 }, None, None)
        .unwrap();
    assert!(subject(ir.clone()).holds_kinds(&["undef"]));
    ir.kill_ops(&[u]).unwrap();
    assert!(!subject(ir).holds_kinds(&["undef"]));
}

#[test]
fn the_answer_is_the_same_at_one_thread_and_at_many() {
    // A design of many modules, the kind in the last one only, and one with none.
    let build = |with: bool| {
        let mut ir = WordIr::new();
        for i in 0..40 {
            let m = ir.add_module(&format!("m{i}")).unwrap();
            input(&mut ir, m, "a", 1);
            if with && i == 39 {
                ir.add_op(m, OpSpec::Undef { width: 1 }, None, None)
                    .unwrap();
            }
        }
        subject(ir)
    };
    let (with, without) = (build(true), build(false));
    for threads in [1, 2, 8] {
        let got = run_at(threads, || {
            (
                with.holds_kinds(&["undef"]),
                without.holds_kinds(&["undef"]),
            )
        })
        .unwrap();
        assert_eq!(got, (true, false), "{threads} threads");
    }
}
