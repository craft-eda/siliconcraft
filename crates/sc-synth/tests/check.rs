//! `check_golden`: the mapped netlist against the Bit IR lowered from the frozen Word IR.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    dead_code,
    reason = "tests; the fixtures are long designs"
)]

use sc_api::diag::Diagnostic;
use sc_check::CheckOpts;
use sc_core::id::InstId;
use sc_db::{Db, Design, MasterRef};
use sc_kernel::Job;
use sc_sat::Budget;
use sc_synth::codes::{SYN0518, SYN0530, SYN0531};
use sc_synth::{Checked, DatapathKnobs, LowerOpts, MapOpts, check_golden, lower, map_design};
use sc_word::{OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

mod common;

use common::fixture::{cell, libs, match_lib, new_db};

fn opts(conflicts: u64) -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(conflicts),
        seed: 7,
    }
}

fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

/// `q <= sel ? (a & b) : (a ^ b)` on `clk` with an enable and an asynchronous reset to 0, and
/// `y = a ^ b`. With `extra`, one more register `r` that holds `en`.
fn design_ir(extra: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let rst = input(&mut ir, m, "rst", 1);
    let en = input(&mut ir, m, "en", 1);
    let sel = input(&mut ir, m, "sel", 1);
    let a = input(&mut ir, m, "a", 4);
    let b = input(&mut ir, m, "b", 4);
    let and = nary(&mut ir, m, OpKind::And, &[a, b]);
    let xor = nary(&mut ir, m, OpKind::Xor, &[a, b]);
    let mx = ir
        .add_op(
            m,
            OpSpec::Mux {
                sel,
                t: and,
                f: xor,
            },
            None,
            None,
        )
        .unwrap();
    let d = value(&ir, mx);
    let zero = {
        let bits = sc_word::Bits::from_u64(4, 0).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let q = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "q[3:0]",
                clk,
                d,
                en: Some(en),
                reset: Some(Reset {
                    kind: ResetKind::Async,
                    signal: rst,
                    value: zero,
                }),
            },
            None,
            None,
        )
        .unwrap();
    let q = value(&ir, q);
    output(&mut ir, m, "q", q);
    output(&mut ir, m, "y", xor);
    if extra {
        let r = ir
            .add_op(
                m,
                OpSpec::Reg {
                    name: "r",
                    clk,
                    d: en,
                    en: None,
                    reset: None,
                },
                None,
                None,
            )
            .unwrap();
        let _ = value(&ir, r);
    }
    ir
}

/// The database holding the netlist that `ir` maps to.
fn mapped(ir: &WordIr) -> Db {
    let l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    map_design(&l.bit, match_lib(), libs(), &MapOpts::default(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

fn check(golden: &WordIr, d: &Design, conflicts: u64) -> Result<Checked, Vec<Diagnostic>> {
    check_golden(
        &golden.golden(),
        d,
        libs(),
        match_lib(),
        DatapathKnobs::default(),
        &opts(conflicts),
        &Job::default(),
    )
}

#[test]
fn the_mapped_netlist_equals_the_frozen_word_ir() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.modules, 1);
    assert_eq!(c.registers, 4);
    // q (4) and y (4) as ports, and the data, clock and asynchronous reset pin of 4 flops.
    assert_eq!(c.outputs, 4 + 4 + 3 * 4);
    assert!(c.nodes > 0);
}

#[test]
fn an_edited_netlist_is_chk0001_naming_synth_check() {
    let ir = design_ir(false);
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    // The first two-input gate gets the cell of the dual function.
    let other = |n: &str| match n {
        "sky130_fd_sc_hd__and2_1" => Some("or2_1"),
        "sky130_fd_sc_hd__or2_1" => Some("and2_1"),
        "sky130_fd_sc_hd__nand2_1" => Some("nor2_1"),
        "sky130_fd_sc_hd__nor2_1" => Some("nand2_1"),
        "sky130_fd_sc_hd__nand3_1" => Some("nor3_1"),
        "sky130_fd_sc_hd__nor3_1" => Some("nand3_1"),
        _ => None,
    };
    let (inst, new) = (0..d.insts.len())
        .find_map(|i| {
            let MasterRef::LibCell(c) = *d.insts.master.get(i) else {
                return None;
            };
            let to = other(&libs().master(c).name)?;
            Some((InstId::new(i), cell(to)))
        })
        .expect("a gate with a dual");
    t.set_master(inst, MasterRef::LibCell(new)).unwrap();
    let _ = t.commit("edit");
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    let e = &errs[0];
    assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
    assert!(
        e.message.starts_with("synth.check: module top: output `")
            && e.message.contains("differs; counterexample: "),
        "{}",
        e.message
    );
    assert_eq!(e.payload["pass"], "synth.check");
    assert_eq!(e.payload["module"], "top");
}

#[test]
fn a_register_only_the_netlist_has_is_syn0530() {
    let db = mapped(&design_ir(true));
    let snap = db.snapshot();
    let errs = check(&design_ir(false), &snap.design, 200_000).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(*errs[0].code(), SYN0530);
    assert_eq!(
        errs[0].message,
        "synth.check: module top: register `r` of the netlist has no partner in the Word IR"
    );
}

#[test]
fn a_register_only_the_word_ir_has_is_syn0530() {
    let db = mapped(&design_ir(false));
    let snap = db.snapshot();
    let errs = check(&design_ir(true), &snap.design, 200_000).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(*errs[0].code(), SYN0530);
    assert_eq!(
        errs[0].message,
        "synth.check: module top: register `r` of the Word IR has no partner in the netlist"
    );
}

#[test]
fn an_undecided_output_is_reported_and_is_not_a_pass() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 0).unwrap_err();
    let last = errs.last().unwrap();
    assert_eq!(*last.code(), SYN0531, "{errs:?}");
    let n = errs.len() - 1;
    assert!(n > 0);
    for w in &errs[..n] {
        assert_eq!(w.code().as_str(), "CHK0002", "{w:?}");
        assert!(
            w.message.starts_with("synth.check: module top: output `")
                && w.message
                    .ends_with("is undecided within the conflict budget"),
            "{}",
            w.message
        );
    }
    assert_eq!(
        last.message,
        format!(
            "synth.check: {n} outputs are not decided within the conflict budget, so the netlist is not shown equal to the Word IR; raise `sat.inproc_conflicts`"
        )
    );
}

#[test]
fn a_design_without_a_top_is_syn0518() {
    let db = new_db();
    let snap = db.snapshot();
    let errs = check(&design_ir(false), &snap.design, 200_000).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0518, "{errs:?}");
}

#[test]
fn the_answer_does_not_depend_on_the_run() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let a = check(&ir, &snap.design, 200_000).unwrap();
    let b = check(&ir, &snap.design, 200_000).unwrap();
    assert_eq!(a, b);
}
