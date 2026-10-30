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
use sc_synth::codes::{SYN0518, SYN0527, SYN0528, SYN0530, SYN0531, SYN0533};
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

// ---- hierarchy ---------------------------------------------------------------------------------

/// The inputs of the logic, `q` (as in `design_ir`) and `y`, which is `a & b` with `y_and`,
/// else `a ^ b`.
fn logic(ir: &mut WordIr, m: WModuleId, y_and: bool) -> (Vec<ValueId>, ValueId, ValueId) {
    let clk = input(ir, m, "clk", 1);
    let rst = input(ir, m, "rst", 1);
    let en = input(ir, m, "en", 1);
    let sel = input(ir, m, "sel", 1);
    let a = input(ir, m, "a", 4);
    let b = input(ir, m, "b", 4);
    let and = nary(ir, m, OpKind::And, &[a, b]);
    let xor = nary(ir, m, OpKind::Xor, &[a, b]);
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
    let d = value(ir, mx);
    let zero = {
        let bits = sc_word::Bits::from_u64(4, 0).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        value(ir, op)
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
    let q = value(ir, q);
    (
        vec![clk, rst, en, sel, a, b],
        q,
        if y_and { and } else { xor },
    )
}

/// `leaf` holds the logic and `top` instantiates it as `u` and has its own output
/// `z = a & b` with `z_and`, else `a ^ b`.
fn hier_ir(leaf_y_and: bool, top_z_and: bool) -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let (_, q, y) = logic(&mut ir, leaf, leaf_y_and);
    output(&mut ir, leaf, "q", q);
    output(&mut ir, leaf, "y", y);
    let top = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = [
        ("clk", 1),
        ("rst", 1),
        ("en", 1),
        ("sel", 1),
        ("a", 4),
        ("b", 4),
    ]
    .iter()
    .map(|(n, w)| input(&mut ir, top, n, *w))
    .collect();
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &ins,
            },
            None,
            None,
        )
        .unwrap();
    let rs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
    output(&mut ir, top, "q", rs[0]);
    output(&mut ir, top, "y", rs[1]);
    let kind = if top_z_and { OpKind::And } else { OpKind::Xor };
    let z = nary(&mut ir, top, kind, &[ins[4], ins[5]]);
    output(&mut ir, top, "z", z);
    ir
}

/// The same function as `hier_ir` in one module, with the same ports and no instance.
fn flat_ir(y_and: bool, z_and: bool) -> WordIr {
    let mut ir = WordIr::new();
    let top = ir.add_module("top").unwrap();
    let (ins, q, y) = logic(&mut ir, top, y_and);
    output(&mut ir, top, "q", q);
    output(&mut ir, top, "y", y);
    let kind = if z_and { OpKind::And } else { OpKind::Xor };
    let z = nary(&mut ir, top, kind, &[ins[4], ins[5]]);
    output(&mut ir, top, "z", z);
    ir
}

fn messages(errs: &[Diagnostic]) -> Vec<(String, String)> {
    errs.iter()
        .map(|d| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

#[test]
fn a_hierarchy_passes_with_both_modules_compared() {
    let ir = hier_ir(false, false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.modules, 2);
    assert_eq!(c.registers, 4);
}

#[test]
fn every_failing_module_is_reported() {
    // The netlist has `and` where the Word IR has `xor`, in the leaf and in the top.
    let db = mapped(&hier_ir(true, true));
    let snap = db.snapshot();
    let errs = check(&hier_ir(false, false), &snap.design, 200_000).unwrap_err();
    // One CHK0001 for each differing output bit, the leaf first.
    let mut modules: Vec<&str> = Vec::new();
    for e in &errs {
        assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
        assert_eq!(e.payload["pass"], "synth.check");
        let m = e.payload["module"].as_str().unwrap();
        assert!(
            e.message
                .starts_with(&format!("synth.check: module {m}: output `")),
            "{}",
            e.message
        );
        if modules.last() != Some(&m) {
            modules.push(m);
        }
    }
    assert_eq!(modules, ["leaf", "top"], "{errs:#?}");
}

#[test]
fn only_the_second_module_fails() {
    let db = mapped(&hier_ir(false, true));
    let snap = db.snapshot();
    let errs = check(&hier_ir(false, false), &snap.design, 200_000).unwrap_err();
    assert!(errs.len() > 1, "one CHK0001 for each output bit");
    for e in &errs {
        assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
        assert_eq!(e.payload["module"], "top");
    }
}

#[test]
fn warnings_of_an_earlier_module_survive_a_later_failure() {
    // Budget 0: the leaf (registers and a select) is undecided. The top fails by simulation.
    let db = mapped(&hier_ir(false, true));
    let snap = db.snapshot();
    let errs = check(&hier_ir(false, false), &snap.design, 0).unwrap_err();
    let m = messages(&errs);
    assert!(
        m.iter()
            .any(|(c, t)| c == "CHK0002" && t.starts_with("synth.check: module leaf: output `")),
        "{m:#?}"
    );
    assert!(
        m.iter()
            .any(|(c, t)| c == "CHK0001" && t.starts_with("synth.check: module top: ")),
        "{m:#?}"
    );
    assert_eq!(m.last().unwrap().0, "SYN0531");
}

#[test]
fn an_empty_word_ir_is_not_a_pass() {
    let db = mapped(&design_ir(false));
    let snap = db.snapshot();
    let errs = check(&WordIr::new(), &snap.design, 200_000).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(*errs[0].code(), SYN0533);
    assert_eq!(
        errs[0].message,
        "synth.check: the frozen Word IR has no module top, the top of the netlist, so nothing is compared"
    );
}

#[test]
fn a_word_ir_without_the_module_of_the_top_is_not_a_pass() {
    let mut other = WordIr::new();
    let m = other.add_module("other").unwrap();
    let a = input(&mut other, m, "a", 1);
    output(&mut other, m, "y", a);
    let db = mapped(&design_ir(false));
    let snap = db.snapshot();
    let errs = check(&other, &snap.design, 200_000).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0533, "{errs:?}");
}

/// Two leaves with the same ports and different logic, and a top that instantiates both.
fn swapped_ir(u_of_xor: bool) -> WordIr {
    let mut ir = WordIr::new();
    let mut leaves = Vec::new();
    for (name, kind) in [("leaf_xor", OpKind::Xor), ("leaf_and", OpKind::And)] {
        let m = ir.add_module(name).unwrap();
        let a = input(&mut ir, m, "a", 2);
        let b = input(&mut ir, m, "b", 2);
        let y = nary(&mut ir, m, kind, &[a, b]);
        output(&mut ir, m, "y", y);
        leaves.push(m);
    }
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let (first, second) = if u_of_xor {
        (leaves[0], leaves[1])
    } else {
        (leaves[1], leaves[0])
    };
    for (name, callee, out) in [("u", first, "yu"), ("v", second, "yv")] {
        let op = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee,
                    name,
                    args: &[a, b],
                },
                None,
                None,
            )
            .unwrap();
        let r = value(&ir, op);
        output(&mut ir, top, out, r);
    }
    ir
}

#[test]
fn an_instance_of_another_module_names_synth_check() {
    let db = mapped(&swapped_ir(false));
    let snap = db.snapshot();
    let errs = check(&swapped_ir(true), &snap.design, 200_000).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0527, "{errs:?}");
    assert_eq!(
        errs[0].message,
        "synth.check: module top: instance u is of module leaf_xor in the Word IR and of module leaf_and in the netlist"
    );
}

/// `y = a & b`, and with `extra` also `w = a | b`.
fn ports_ir(extra: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 1);
    let b = input(&mut ir, m, "b", 1);
    let y = nary(&mut ir, m, OpKind::And, &[a, b]);
    output(&mut ir, m, "y", y);
    if extra {
        let w = nary(&mut ir, m, OpKind::Or, &[a, b]);
        output(&mut ir, m, "w", w);
    }
    ir
}

#[test]
fn other_ports_name_synth_check() {
    let db = mapped(&ports_ir(false));
    let snap = db.snapshot();
    let errs = check(&ports_ir(true), &snap.design, 200_000).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0528, "{errs:?}");
    assert!(
        errs[0]
            .message
            .starts_with("synth.check: module top: the Word IR has "),
        "{}",
        errs[0].message
    );
}

/// One module `top` with the two leaves of `swapped_ir` written out, and no instance.
fn inline_ir() -> WordIr {
    let mut ir = WordIr::new();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a", 2);
    let b = input(&mut ir, top, "b", 2);
    let yu = nary(&mut ir, top, OpKind::Xor, &[a, b]);
    output(&mut ir, top, "yu", yu);
    let yv = nary(&mut ir, top, OpKind::And, &[a, b]);
    output(&mut ir, top, "yv", yv);
    ir
}

#[test]
fn modules_and_instances_the_word_ir_lacks_are_chk0101() {
    let db = mapped(&swapped_ir(true));
    let snap = db.snapshot();
    let errs = check(&inline_ir(), &snap.design, 200_000).unwrap_err();
    let m = messages(&errs);
    for leaf in ["leaf_xor", "leaf_and"] {
        assert!(
            m.contains(&(
                "CHK0101".to_owned(),
                format!("synth.check: module {leaf} of the netlist is not in the Word IR")
            )),
            "{m:#?}"
        );
    }
    assert!(
        m.iter().any(|(c, t)| c == "CHK0101"
            && t.starts_with("synth.check: module top: cut input ")
            && t.contains("of the second circuit has no partner in the first")),
        "{m:#?}"
    );
}

#[test]
fn modules_and_instances_the_netlist_lacks_are_chk0101() {
    let db = mapped(&inline_ir());
    let snap = db.snapshot();
    let errs = check(&swapped_ir(true), &snap.design, 200_000).unwrap_err();
    let m = messages(&errs);
    for leaf in ["leaf_xor", "leaf_and"] {
        assert!(
            m.contains(&(
                "CHK0101".to_owned(),
                format!("synth.check: module {leaf} of the Word IR is not in the netlist")
            )),
            "{m:#?}"
        );
    }
    assert!(
        m.iter().any(|(c, t)| c == "CHK0101"
            && t.starts_with("synth.check: module top: cut input ")
            && t.contains("of the first circuit has no partner in the second")),
        "{m:#?}"
    );
}
