//! `check_golden`: the mapped netlist against the Bit IR lowered from the frozen Word IR.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    dead_code,
    reason = "tests; the fixtures are long designs"
)]

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, Lit};
use craft_core::id::InstId;
use craft_db::{Db, Design, MasterRef};
use craft_kernel::Job;
use craft_pass::run_pass;
use craft_sat::Budget;
use craft_word::{OpId, OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};
use sc_check::CheckOpts;
use sc_synth::codes::{SYN0518, SYN0527, SYN0528, SYN0530, SYN0533, SYN0543};
use sc_synth::map::units::UNIT_COST;
use sc_synth::{
    BitRefinement, BitSubject, Checked, Dce, LitNets, LowerOpts, MapOpts, check_golden,
    check_golden_inlined, check_golden_with, check_netlist, lower, map_design,
    propagate_port_constants,
};

use crate::common;

use common::fixture::{cell, libs, match_lib, new_db};

pub(crate) fn opts(conflicts: u64) -> CheckOpts {
    CheckOpts {
        sim_words: 4,
        budget: Budget::conflicts(conflicts),
        escalation: 0,
        members: 1,
        local: false,
        seed: 7,
    }
}

pub(crate) fn value(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

pub(crate) fn input(ir: &mut WordIr, m: WModuleId, name: &str, width: u32) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width }, None, None)
        .unwrap();
    value(ir, op)
}

pub(crate) fn output(ir: &mut WordIr, m: WModuleId, name: &str, v: ValueId) {
    ir.add_op(m, OpSpec::Output { name, value: v }, None, None)
        .unwrap();
}

pub(crate) fn nary(ir: &mut WordIr, m: WModuleId, kind: OpKind, args: &[ValueId]) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Nary { kind, args }, None, None)
        .unwrap();
    value(ir, op)
}

/// `q <= sel ? (a & b) : (a ^ b)` on `clk` with an enable and an asynchronous reset to 0, and
/// `y = a ^ b`. With `extra`, one more register `r` that holds `en`.
pub(crate) fn design_ir(extra: bool) -> WordIr {
    design_ir_x(u8::from(extra))
}

/// `design_ir` with `extra` 0 (nothing more), 1 (the register `r`, which nothing reads), 2 (`r`
/// read by the output `r_o`) 3 (`r` and `s`, `s` reads `r`, nothing reads `s`) or 4 (no register, `r_o` is `en`).
fn design_ir_x(extra: u8) -> WordIr {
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
        let bits = craft_word::Bits::from_u64(4, 0).unwrap();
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
    if extra == 4 {
        output(&mut ir, m, "r_o", en);
    }
    if (1..=3).contains(&extra) {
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
        let r = value(&ir, r);
        if extra == 2 {
            output(&mut ir, m, "r_o", r);
        }
        if extra == 3 {
            let s = ir
                .add_op(
                    m,
                    OpSpec::Reg {
                        name: "s",
                        clk,
                        d: r,
                        en: None,
                        reset: None,
                    },
                    None,
                    None,
                )
                .unwrap();
            let _ = value(&ir, s);
        }
    }
    ir
}

/// The options of these tests: the cells they look for are one-output cells, so no groups.
fn no_groups() -> MapOpts {
    MapOpts {
        multi_output: false,
        ..MapOpts::default()
    }
}

/// The database holding the netlist that `ir` maps to.
pub(crate) fn mapped(ir: &WordIr) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    // As the stage `lower` does: what the parents tell the modules is in the Bit IR that is mapped.
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[])).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    map_design(&l.bit, match_lib(), libs(), &no_groups(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

/// [`mapped`] without the propagation across the boundaries: a parent that reads every output
/// pin of a callee as a free signal, as the comparison of a module does.
fn mapped_unpropagated(ir: &WordIr) -> Db {
    let l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    map_design(&l.bit, match_lib(), libs(), &no_groups(), &mut t)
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
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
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

/// A sum of five 32-bit addends is one counter tree in the netlist; the golden side lowers the
/// same tree after its proof (no `SYN0132`) and the check passes.
#[test]
fn a_fused_sum_is_checked_against_its_proved_golden_tree() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..5)
        .map(|i| input(&mut ir, m, &format!("i{i}"), 32))
        .collect();
    let y = nary(&mut ir, m, OpKind::Add, &ins);
    output(&mut ir, m, "y", y);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(
        c.trees,
        sc_synth::TreeCounts {
            proved: 1,
            macc_proved_walk: 1,
            ..sc_synth::TreeCounts::default()
        }
    );
    assert_eq!(c.unproved, 0);
    assert_eq!(c.notes.len(), 0, "{:?}", c.notes);
}

/// A wrong sum in the netlist (a gate of its counter tree has the cell of the dual function) is
/// found by the main check against the proved golden tree, with `CHK0001`: the proof of the
/// golden side never refutes, and does not need to.
#[test]
fn a_wrong_netlist_sum_is_chk0001_against_the_proved_golden_tree() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..5)
        .map(|i| input(&mut ir, m, &format!("i{i}"), 8))
        .collect();
    let y = nary(&mut ir, m, OpKind::Add, &ins);
    output(&mut ir, m, "y", y);
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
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
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{:?}", errs[0]);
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
    // `r` is read by an output, so the netlist cannot have dropped it.
    let db = mapped(&design_ir_x(4));
    let snap = db.snapshot();
    let errs = check(&design_ir_x(2), &snap.design, 200_000).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(*errs[0].code(), SYN0530);
    assert_eq!(
        errs[0].message,
        "synth.check: module top: register `r` of the Word IR has no partner in the netlist"
    );
}

#[test]
fn a_word_ir_register_that_nothing_reads_needs_no_partner() {
    let db = mapped(&design_ir(false));
    let snap = db.snapshot();
    let c = check(&design_ir_x(1), &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.registers, 4);
    assert_eq!(c.unread, 1);
    // The same outputs as without the register: nothing of it is compared.
    assert_eq!(c.outputs, 4 + 4 + 3 * 4);
}

#[test]
fn registers_that_only_other_unread_registers_read_need_no_partner() {
    let db = mapped(&design_ir(false));
    let snap = db.snapshot();
    let c = check(&design_ir_x(3), &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unread, 2);
}

#[test]
fn an_unread_register_that_the_netlist_keeps_is_paired_as_before() {
    let ir = design_ir_x(1);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (5, 0));
}

#[test]
fn only_the_unread_registers_without_a_partner_are_left_out() {
    // The netlist keeps `r` but not `s`, which reads it: `s` is left out, `r` is paired.
    let db = mapped(&design_ir_x(1));
    let snap = db.snapshot();
    let c = check(&design_ir_x(3), &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (5, 1));
}

#[test]
fn an_undecided_output_is_a_warning_and_a_count_and_not_a_failure() {
    let ir = design_ir(false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 0).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(c.unproved > 0 && c.unproved <= c.outputs, "{c:?}");
    let last = c.notes.last().unwrap();
    assert_eq!(*last.code(), SYN0543, "{:?}", c.notes);
    let n = c.notes.len() - 1;
    assert_eq!(n as u64, c.unproved);
    for w in &c.notes[..n] {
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
            "synth.check: {n} of {} outputs are not proved equal to the Word IR within the budgets (`sat.inproc_conflicts`, `check.escalation_conflicts`), and none differs on the patterns; the netlist is used",
            c.outputs
        )
    );
    // With a budget every output is proved: no count, no warning.
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0);
    assert!(c.notes.iter().all(|d| d.code().as_str() != "CHK0002"));
}

/// The netlist that `ir` maps to, the Bit IR it was mapped from and the literal table.
fn mapped_with_table(ir: &WordIr) -> (Db, BitIr, LitNets) {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[])).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    let out = map_design(&l.bit, match_lib(), libs(), &no_groups(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    (db, l.bit, out.stats.lit_nets)
}

fn check_hinted(
    golden: &WordIr,
    d: &Design,
    conflicts: u64,
    subject: (&BitIr, &LitNets),
) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_with(
        &golden.golden(),
        d,
        (libs(), match_lib()),
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
        Some(subject),
        &opts(conflicts),
        &Job::default(),
        &|_, _| {},
    )
}

#[test]
fn the_hints_of_the_mapping_decide_what_the_budget_leaves_open() {
    // The design of `an_undecided_output_is_reported_and_is_not_a_pass`, with no conflict
    // allowed: the lowered Word IR matches the Bit IR the mapper covered node for node, so each
    // cell output is asked first against its node and proved by its truth table.
    let ir = design_ir(false);
    let (db, bit, table) = mapped_with_table(&ir);
    let snap = db.snapshot();
    let open = check(&ir, &snap.design, 0).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(open.unproved > 0, "{open:?}");
    let hinted =
        check_hinted(&ir, &snap.design, 0, (&bit, &table)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(hinted.unproved, 0, "{hinted:?}");
}

#[test]
fn a_wrong_table_never_passes_a_wrong_netlist() {
    // A rotated table (each net hinted with the literal of the next one) on the right netlist
    // still passes; with one gate of the dual function, the true table (now a wrong hint for
    // that gate) and the rotated one both give `CHK0001`.
    let ir = design_ir(false);
    let (mut db, bit, table) = mapped_with_table(&ir);
    let mut rotated = table.clone();
    for m in &mut rotated.modules {
        let lits: Vec<Lit> = m.nets.iter().map(|e| e.0).collect();
        for (k, e) in m.nets.iter_mut().enumerate() {
            e.0 = lits[(k + 1) % lits.len()];
        }
    }
    let snap = db.snapshot();
    check_hinted(&ir, &snap.design, 200_000, (&bit, &rotated)).unwrap_or_else(|d| panic!("{d:#?}"));
    let mut t = db.begin();
    let d = t.design();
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
    for tab in [&table, &rotated] {
        let errs = check_hinted(&ir, &snap.design, 200_000, (&bit, tab)).unwrap_err();
        assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
    }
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
        let bits = craft_word::Bits::from_u64(4, 0).unwrap();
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
pub(crate) fn hier_ir(leaf_y_and: bool, top_z_and: bool) -> WordIr {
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

pub(crate) fn messages(errs: &[Diagnostic]) -> Vec<(String, String)> {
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

/// The modules are checked in parallel, and the report is the one of the serial order at any
/// pool size: for `synth.check` every failing module, the leaf first; for the self-check of
/// The stage `map` the lowest failing module only.
#[test]
fn the_report_does_not_depend_on_the_thread_count() {
    let db = mapped(&hier_ir(true, true));
    let snap = db.snapshot();
    let golden = hier_ir(false, false);
    let bit = lower(&golden, libs(), match_lib(), &LowerOpts::default())
        .unwrap()
        .bit;
    let run = || {
        let checked = check(&golden, &snap.design, 200_000).unwrap_err();
        let mapped =
            check_netlist(&bit, &snap.design, &opts(200_000), &Job::default()).unwrap_err();
        (messages(&checked), messages(&mapped))
    };
    let first = craft_kernel::pool(1).unwrap().install(run);
    // Every failing module, the leaf first.
    let modules: Vec<bool> = first
        .0
        .iter()
        .map(|(_, m)| m.starts_with("synth.check: module top:"))
        .collect();
    let switch = modules.iter().position(|top| *top).unwrap();
    assert!(
        switch > 0 && modules[switch..].iter().all(|top| *top),
        "{first:#?}"
    );
    assert!(
        first
            .1
            .iter()
            .all(|(c, m)| c == "CHK0001" && m.starts_with("stage `map`: module leaf: output `")),
        "{first:#?}"
    );
    for threads in [2, 8] {
        assert_eq!(
            craft_kernel::pool(threads).unwrap().install(run),
            first,
            "{threads} threads"
        );
    }
}

/// With a work budget the checks share it in module order, as one after the other: the
/// verdict is the same at any pool size, and a budget too small for the check is `KRN0002`.
#[test]
fn a_work_budget_gives_the_same_verdict_at_any_thread_count() {
    let ir = hier_ir(false, false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let bit = lower(&ir, libs(), match_lib(), &LowerOpts::default())
        .unwrap()
        .bit;
    let (bit, design) = (&bit, &snap.design);
    let run = |budget: u64| {
        move || {
            check_netlist(bit, design, &opts(200_000), &Job::new(Some(budget)))
                .map(|c| c.unproved)
                .map_err(|e| messages(&e))
        }
    };
    let tight = craft_kernel::pool(1).unwrap().install(run(1));
    assert!(
        tight
            .as_ref()
            .is_err_and(|e| e.iter().any(|(c, _)| c == "KRN0002")),
        "{tight:?}"
    );
    for threads in [2, 8] {
        let pool = craft_kernel::pool(threads).unwrap();
        assert_eq!(pool.install(run(1)), tight, "{threads} threads");
        assert_eq!(pool.install(run(u64::MAX / 2)), Ok(0), "{threads} threads");
    }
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
    // A failure carries no summary of the open outputs: the failure is what the step reports.
    assert!(m.iter().all(|(c, _)| c != "SYN0543"), "{m:#?}");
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

fn reg(ir: &mut WordIr, m: WModuleId, name: &str, clk: ValueId, d: ValueId) -> ValueId {
    let op = ir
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
    value(ir, op)
}

/// `leaf` outputs `y = en` and has the registers named in `leaf_regs`; each one's data is the
/// register before it, the first one's is `en`. `top` instantiates it as `u`, outputs `y`, and
/// has the register `t` (data `en`) when `top_reg`. Nothing reads any register.
fn cancel_ir(leaf_regs: &[&str], top_reg: bool) -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let clk = input(&mut ir, leaf, "clk", 1);
    let en = input(&mut ir, leaf, "en", 1);
    let mut d = en;
    for name in leaf_regs {
        d = reg(&mut ir, leaf, name, clk, d);
    }
    output(&mut ir, leaf, "y", en);
    let top = ir.add_module("top").unwrap();
    let tclk = input(&mut ir, top, "clk", 1);
    let ten = input(&mut ir, top, "en", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[tclk, ten],
            },
            None,
            None,
        )
        .unwrap();
    let y = ir.op_results(u).next().map(ValueId::new).unwrap();
    output(&mut ir, top, "y", y);
    if top_reg {
        reg(&mut ir, top, "t", tclk, ten);
    }
    ir
}

#[test]
fn a_module_whose_unread_set_cannot_go_together_does_not_hold_back_the_others() {
    // Word IR: leaf has `r` and `s` (`s` reads `r`), top has `t`; nothing reads any of them.
    // The netlist has `s` and no `r` and no `t`. In `leaf`, `r` has no partner and `s`, which
    // stays, reads it, so the module drops nothing and `r` is `SYN0530`; `t` in `top` is
    // dropped without a word.
    let golden = cancel_ir(&["r", "s"], true);
    let db = mapped(&cancel_ir(&["s"], false));
    let snap = db.snapshot();
    let errs = check(&golden, &snap.design, 200_000).unwrap_err();
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert_eq!(*errs[0].code(), SYN0530);
    assert_eq!(
        errs[0].message,
        "synth.check: module leaf: register `r` of the Word IR has no partner in the netlist"
    );
}

/// `y = x`; the register `b` (data `x & y_in`) and, with `with_a`, the register `a` (data
/// `x`). Nothing reads either.
fn kept_ir(with_a: bool) -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let x = input(&mut ir, m, "x", 1);
    let z = input(&mut ir, m, "z", 1);
    if with_a {
        reg(&mut ir, m, "a", clk, x);
    }
    let g = nary(&mut ir, m, OpKind::And, &[x, z]);
    reg(&mut ir, m, "b", clk, g);
    output(&mut ir, m, "y", x);
    ir
}

#[test]
fn a_gate_that_only_a_kept_unread_register_reads_stays_with_it() {
    // The Word IR has the unread `a` and `b`; the netlist keeps `b` and drops `a`. The gate
    // `x & z` is read by `b` only, and `b` stays: it must not keep the module from dropping `a`.
    let db = mapped(&kept_ir(false));
    let snap = db.snapshot();
    let c = check(&kept_ir(true), &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (1, 1));
}

#[test]
fn unread_registers_are_dropped_in_every_module() {
    let golden = cancel_ir(&["r"], true);
    let db = mapped(&cancel_ir(&[], false));
    let snap = db.snapshot();
    let c = check(&golden, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

// ---- punched ports (the stage `buffer`) -------------------------------------------------------------

#[derive(Clone, Copy)]
enum How {
    /// The new port copies port `y[0]` of the leaf; the top reads it where it read `y[0]`.
    OfY,
    /// The new port copies port `q[0]`; the top reads it where it read `y[0]`.
    OfQ,
    /// The new port copies an input of the leaf.
    OfInput,
}

fn module_named(d: &Design, name: &str) -> craft_core::id::ModuleId {
    use craft_core::names::NameLookup;
    (0..d.modules.len())
        .map(craft_core::id::ModuleId::new)
        .find(|&m| d.modules.is_alive(m) && d.name(*d.modules.name.get(m.raw())) == name)
        .unwrap()
}

fn port_named(
    d: &Design,
    module: craft_core::id::ModuleId,
    name: &str,
    bit: Option<i32>,
) -> craft_core::id::PortId {
    use craft_core::names::NameLookup;
    (0..d.ports.len())
        .map(craft_core::id::PortId::new)
        .find(|&p| {
            d.ports.is_alive(p)
                && *d.ports.module.get(p.raw()) == module
                && d.name(*d.ports.name.get(p.raw())) == name
                && d.ports.bit_of(p) == bit
        })
        .unwrap()
}

/// The hierarchical design of `hier_ir`, with a port punched on `leaf` as `how` says.
fn punched(how: How) -> (WordIr, Db) {
    let ir = hier_ir(false, false);
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let (leaf, top) = (module_named(d, "leaf"), module_named(d, "top"));
    let src_port = match how {
        How::OfY => port_named(d, leaf, "y", Some(0)),
        How::OfQ => port_named(d, leaf, "q", Some(0)),
        How::OfInput => port_named(d, leaf, "a", Some(0)),
    };
    let src = d.ports.net_of(src_port).unwrap();
    let u = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == "u")
        .unwrap();
    let top_y = port_named(d, top, "y", Some(0));
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", leaf).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g90000",
            leaf,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(leaf, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let pin = t.add_pin(u, "sc_hfn0").unwrap();
    t.connect(pin, Some(b)).unwrap();
    t.connect_port(top_y, Some(b)).unwrap();
    let _ = t.commit("punch");
    (ir, db)
}

#[test]
fn a_punched_port_that_copies_a_port_passes_the_check() {
    let (ir, db) = punched(How::OfY);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.modules, 2);
}

#[test]
fn a_punched_port_that_copies_another_port_fails_the_check() {
    let (ir, db) = punched(How::OfQ);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
    assert_eq!(errs[0].payload["module"], "top");
}

/// What the second output `y2` of the leaf of `hier_twin_ir` is.
#[derive(Clone, Copy, Debug)]
enum Twin {
    /// `y`: the two ports carry one signal.
    Same,
    /// `!y`: the same node, the other polarity.
    Not,
    /// `a & b`: another signal.
    Other,
    /// `y & (y | a)`: the signal of `y` on other gates.
    Absorbed,
}

/// `hier_ir` with a second output `y2` of the leaf, read by the output `y2` of the top.
fn hier_twin_ir_of(twin: Twin) -> WordIr {
    hier_twin_ir_reading(twin, false)
}

/// `hier_twin_ir_of`; with `top_reads_y` the output `y2` of the top reads the pin `y`.
fn hier_twin_ir_reading(twin: Twin, top_reads_y: bool) -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let (ins, q, y) = logic(&mut ir, leaf, false);
    output(&mut ir, leaf, "q", q);
    output(&mut ir, leaf, "y", y);
    let y2 = match twin {
        Twin::Same => y,
        Twin::Not => nary(&mut ir, leaf, OpKind::Not, &[y]),
        Twin::Other => nary(&mut ir, leaf, OpKind::And, &[ins[4], ins[5]]),
        Twin::Absorbed => {
            let or = nary(&mut ir, leaf, OpKind::Or, &[y, ins[4]]);
            nary(&mut ir, leaf, OpKind::And, &[y, or])
        }
    };
    output(&mut ir, leaf, "y2", y2);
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
    output(&mut ir, top, "y2", if top_reads_y { rs[1] } else { rs[2] });
    ir
}

fn hier_twin_ir() -> WordIr {
    hier_twin_ir_of(Twin::Same)
}

/// Two ports of the leaf carry one signal; one new port copies `y[0]` and the top reads it where
/// it read `y[0]` and `y2[0]`.
fn punched_twins() -> (WordIr, Db) {
    let ir = hier_twin_ir();
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let (leaf, top) = (module_named(d, "leaf"), module_named(d, "top"));
    let src = d.ports.net_of(port_named(d, leaf, "y", Some(0))).unwrap();
    let u = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == "u")
        .unwrap();
    let top_y = port_named(d, top, "y", Some(0));
    let top_y2 = port_named(d, top, "y2", Some(0));
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", leaf).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g90000",
            leaf,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(leaf, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let pin = t.add_pin(u, "sc_hfn0").unwrap();
    t.connect(pin, Some(b)).unwrap();
    t.connect_port(top_y, Some(b)).unwrap();
    t.connect_port(top_y2, Some(b)).unwrap();
    let _ = t.commit("punch");
    (ir, db)
}

/// The loads behind two ports of one module that carry one signal join on the net of one new
/// port: the instance outputs are one signal in both circuits.
#[test]
fn a_punched_port_that_joins_the_loads_of_two_ports_passes_the_check() {
    let (ir, db) = punched_twins();
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.modules, 2);
}

/// A top `top` with an instance `u` of `mid`, which passes the outputs of its instance `u` of
/// `leaf` on. The leaf drives `y` and `y2` as `twin` says, so what the ports `y` and `y2` of
/// `mid` have in common comes through the instance in it; its port `z` is `y2 & a`. With `callers_first` the modules have the
/// order top, mid, leaf, otherwise leaf, mid, top. With `twice` the top has a second instance
/// `v` of `mid`.
fn twins_through_ir(twin: Twin, callers_first: bool, twice: bool) -> WordIr {
    let mut ir = WordIr::new();
    let names = if callers_first {
        ["top", "mid", "leaf"]
    } else {
        ["leaf", "mid", "top"]
    };
    let made: BTreeMap<&str, WModuleId> = names
        .iter()
        .map(|n| (*n, ir.add_module(n).unwrap()))
        .collect();
    let (leaf, mid, top) = (made["leaf"], made["mid"], made["top"]);
    let (ins, q, y) = logic(&mut ir, leaf, false);
    let y2 = match twin {
        Twin::Same => y,
        // `y ^ ((a & b) ^ ((a | b) & !(a ^ b)))`: the last term is 0, by logic that no
        // local rule sees.
        Twin::Absorbed => {
            let (a, b) = (ins[4], ins[5]);
            let and = nary(&mut ir, leaf, OpKind::And, &[a, b]);
            let or = nary(&mut ir, leaf, OpKind::Or, &[a, b]);
            let xor = nary(&mut ir, leaf, OpKind::Xor, &[a, b]);
            let same = nary(&mut ir, leaf, OpKind::Not, &[xor]);
            let both = nary(&mut ir, leaf, OpKind::And, &[or, same]);
            let zero = nary(&mut ir, leaf, OpKind::Xor, &[and, both]);
            nary(&mut ir, leaf, OpKind::Xor, &[y, zero])
        }
        Twin::Not | Twin::Other => unreachable!("not used here"),
    };
    for (name, v) in [("q", q), ("y", y), ("y2", y2)] {
        output(&mut ir, leaf, name, v);
    }
    let second: &[&str] = if twice { &["u", "v"] } else { &["u"] };
    for (m, callee, insts) in [(mid, leaf, &["u"][..]), (top, mid, second)] {
        let args: Vec<ValueId> = [
            ("clk", 1),
            ("rst", 1),
            ("en", 1),
            ("sel", 1),
            ("a", 4),
            ("b", 4),
        ]
        .iter()
        .map(|(n, w)| input(&mut ir, m, n, *w))
        .collect();
        for (k, name) in insts.iter().enumerate() {
            let mut args = args.clone();
            if k == 1 {
                args.swap(4, 5);
            }
            let spec = OpSpec::Inst {
                callee,
                name,
                args: &args,
            };
            let u = ir.add_op(m, spec, None, None).unwrap();
            let rs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
            let z = (m == mid).then(|| nary(&mut ir, m, OpKind::And, &[rs[2], args[4]]));
            let rs = rs.into_iter().chain(z);
            for (port, r) in ["q", "y", "y2", "z"].iter().zip(rs) {
                let port = if k == 0 {
                    (*port).to_owned()
                } else {
                    format!("{port}_{name}")
                };
                output(&mut ir, m, &port, r);
            }
        }
    }
    ir
}

/// Gives the module `module` a port `sc_hfn0` that copies its port `y[0]`, and lets the top read
/// the pin of it on the instance `inst` at its outputs `y[0]` and `y2[0]`.
fn punch_twins(db: &mut Db, module: &str, inst: &str) {
    let mut t = db.begin();
    let d = t.design();
    let (on, top) = (module_named(d, module), module_named(d, "top"));
    let src = d.ports.net_of(port_named(d, on, "y", Some(0))).unwrap();
    let u = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| {
            d.insts.is_alive(i) && d.inst_name(i) == inst && *d.insts.parent.get(i.raw()) == top
        })
        .unwrap();
    let reads = ["y", "y2"].map(|n| port_named(d, top, n, Some(0)));
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", on).unwrap();
    let buf = MasterRef::LibCell(cell("buf_1"));
    let g = t.add_inst(craft_db::ROOT_SCOPE, "g90000", on, buf).unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(on, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let pin = t.add_pin(u, "sc_hfn0").unwrap();
    t.connect(pin, Some(b)).unwrap();
    for port in reads {
        t.connect_port(port, Some(b)).unwrap();
    }
    let _ = t.commit("punch");
}

/// The verdict does not depend on the order of the modules: two ports that are one signal only
/// through the instance in their own module are one signal for the module above as well, also
/// when that one comes first. With `Twin::Absorbed` only the netlist of the leaf says that the
/// ports are one signal.
#[test]
fn the_join_of_equal_outputs_does_not_depend_on_the_order_of_the_modules() {
    for twin in [Twin::Same, Twin::Absorbed] {
        for callers_first in [false, true] {
            let ir = twins_through_ir(twin, callers_first, false);
            let mut db = mapped_unpropagated(&ir);
            let mut t = db.begin();
            let d = t.design();
            let leaf = module_named(d, "leaf");
            let y = d.ports.net_of(port_named(d, leaf, "y", Some(0))).unwrap();
            let y2 = port_named(d, leaf, "y2", Some(0));
            t.connect_port(y2, Some(y)).unwrap();
            let _ = t.commit("merge the ports");
            punch_twins(&mut db, "mid", "u");
            let snap = db.snapshot();
            let c = check(&ir, &snap.design, 200_000)
                .unwrap_or_else(|d| panic!("{twin:?}, callers first: {callers_first}: {d:#?}"));
            assert_eq!(c.modules, 3);
            assert_eq!(c.unproved, 0);
        }
    }
}

/// One module of the Word IR is compared with two of the netlist, `mid` and its copy `mid_1`. Only
/// the leaf behind the copy drives its ports `y` and `y2` from one net; both are joined alike, so
/// the netlist, which is right, passes.
#[test]
fn a_class_of_one_copy_is_joined_in_every_copy() {
    let ir = twins_through_ir(Twin::Absorbed, false, true);
    let mut db = mapped_unpropagated(&ir);
    let mut t = db.begin();
    assert_eq!(craft_db::uniquify(&mut t).unwrap(), 2);
    let _ = t.commit("uniquify");
    let mut t = db.begin();
    let d = t.design();
    let (mid, leaf) = (module_named(d, "mid_1"), module_named(d, "leaf_1"));
    let y = d.ports.net_of(port_named(d, leaf, "y", Some(0))).unwrap();
    let y2 = port_named(d, leaf, "y2", Some(0));
    let q = port_named(d, mid, "q", Some(0));
    let q_net = d.ports.net_of(q).unwrap();
    // The optimiser merged the two ports of the leaf behind the copy.
    t.connect_port(y2, Some(y)).unwrap();
    // A buffer in the copy, so that it is checked on its own.
    let net = t.add_net(craft_db::ROOT_SCOPE, "buffered", mid).unwrap();
    let buf = MasterRef::LibCell(cell("buf_1"));
    let g = t
        .add_inst(craft_db::ROOT_SCOPE, "g90000", mid, buf)
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(q_net)).unwrap();
    t.connect(px, Some(net)).unwrap();
    t.connect_port(q, Some(net)).unwrap();
    let _ = t.commit("edit the copies");
    let snap = db.snapshot();
    let (ix, origins) = (
        sc_synth::ModIndex::new(&snap.design),
        sc_synth::copy_origins(&snap.design),
    );
    for (copy, origin) in [("leaf_1", "leaf"), ("mid_1", "mid")] {
        let (c, o) = (
            module_named(&snap.design, copy),
            module_named(&snap.design, origin),
        );
        let same = sc_synth::same_structure(&snap.design, &ix, &origins, c, o);
        assert!(same.is_err(), "{copy} is checked with {origin}");
    }
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    // `top`, `mid`, `leaf` and the two copies on their own.
    assert_eq!(c.modules, 5);
    assert_eq!(c.unproved, 0);
}

/// Two ports of the leaf carry one signal in the netlist (the optimiser merged their logic) and
/// two nodes in the Word IR (`y2 = y & (y | a)` is `y` on other gates). One new port copies
/// `y[0]` and the top reads it where it read `y[0]` and `y2[0]`: the loads join on the signal
/// that the netlist module carries on both ports, which its own check proves equal to both.
#[test]
fn a_punched_port_that_joins_ports_merged_by_the_netlist_passes_the_check() {
    let ir = hier_twin_ir_of(Twin::Absorbed);
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let (leaf, top) = (module_named(d, "leaf"), module_named(d, "top"));
    let src = d.ports.net_of(port_named(d, leaf, "y", Some(0))).unwrap();
    let leaf_y2 = port_named(d, leaf, "y2", Some(0));
    let u = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == "u")
        .unwrap();
    let top_y = port_named(d, top, "y", Some(0));
    let top_y2 = port_named(d, top, "y2", Some(0));
    // The leaf drives `y2[0]` from the net of `y[0]`.
    t.connect_port(leaf_y2, Some(src)).unwrap();
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", leaf).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g90000",
            leaf,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(leaf, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let pin = t.add_pin(u, "sc_hfn0").unwrap();
    t.connect(pin, Some(b)).unwrap();
    t.connect_port(top_y, Some(b)).unwrap();
    t.connect_port(top_y2, Some(b)).unwrap();
    let _ = t.commit("punch");
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.modules, 2);
}

/// The join is not a way to pass: the same edit with the loads of `q[0]` is a difference.
#[test]
fn joining_the_loads_of_ports_that_differ_fails_the_check() {
    let ir = hier_twin_ir();
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let (leaf, top) = (module_named(d, "leaf"), module_named(d, "top"));
    let src = d.ports.net_of(port_named(d, leaf, "y", Some(0))).unwrap();
    let u = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == "u")
        .unwrap();
    let top_y = port_named(d, top, "y", Some(0));
    let top_q = port_named(d, top, "q", Some(0));
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", leaf).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g90000",
            leaf,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(leaf, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let pin = t.add_pin(u, "sc_hfn0").unwrap();
    t.connect(pin, Some(b)).unwrap();
    t.connect_port(top_y, Some(b)).unwrap();
    t.connect_port(top_q, Some(b)).unwrap();
    let _ = t.commit("punch");
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
    assert_eq!(errs[0].payload["module"], "top");
}

/// The netlist merges `y2[0]` into `y[0]` although the Word IR drives them from different
/// signals (`y2 = a & b`): the top passes only through the join, so the failure is the leaf's.
#[test]
fn joining_ports_that_the_netlist_merges_wrongly_fails_the_check_of_the_leaf() {
    let ir = hier_twin_ir_of(Twin::Other);
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let (leaf, top) = (module_named(d, "leaf"), module_named(d, "top"));
    let src = d.ports.net_of(port_named(d, leaf, "y", Some(0))).unwrap();
    let leaf_y2 = port_named(d, leaf, "y2", Some(0));
    let u = (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == "u")
        .unwrap();
    let top_y = port_named(d, top, "y", Some(0));
    let top_y2 = port_named(d, top, "y2", Some(0));
    t.connect_port(leaf_y2, Some(src)).unwrap();
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", leaf).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g90000",
            leaf,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(leaf, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let b = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let pin = t.add_pin(u, "sc_hfn0").unwrap();
    t.connect(pin, Some(b)).unwrap();
    t.connect_port(top_y, Some(b)).unwrap();
    t.connect_port(top_y2, Some(b)).unwrap();
    let _ = t.commit("punch");
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert!(
        errs.iter().all(|e| e.code().as_str() == "CHK0001"),
        "{errs:?}"
    );
    let modules: Vec<_> = errs.iter().map(|e| e.payload["module"].clone()).collect();
    assert_eq!(modules, ["leaf"], "{errs:?}");
}

#[test]
fn an_extra_port_that_copies_no_port_is_syn0528() {
    let (ir, db) = punched(How::OfInput);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0528, "{errs:?}");
}

#[test]
fn an_extra_top_port_that_copies_a_port_is_syn0528() {
    use craft_core::names::NameLookup;
    let ir = hier_ir(false, false);
    let mut db = mapped(&ir);
    let mut t = db.begin();
    let d = t.design();
    let top = module_named(d, "top");
    let src = d.ports.net_of(port_named(d, top, "z", Some(0))).unwrap();
    let m = t.add_net(craft_db::ROOT_SCOPE, "sc_hfn0", top).unwrap();
    let g = t
        .add_inst(
            craft_db::ROOT_SCOPE,
            "g90000",
            top,
            MasterRef::LibCell(cell("buf_1")),
        )
        .unwrap();
    let (pa, px) = (t.add_pin(g, "A").unwrap(), t.add_pin(g, "X").unwrap());
    t.connect(pa, Some(src)).unwrap();
    t.connect(px, Some(m)).unwrap();
    let q = t
        .add_port(top, "sc_hfn0", None, craft_db::PortDir::Output)
        .unwrap();
    t.connect_port(q, Some(m)).unwrap();
    let _ = t.commit("top port");
    let snap = db.snapshot();
    let _ = snap.design.name(*snap.design.ports.name.get(q.raw()));
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert_eq!(*errs[0].code(), SYN0528, "{errs:?}");
}

/// Ports that carry a signal and its complement are not one signal: nothing is joined, and the
/// netlist, which reads two pins, passes. A join keyed by the node and not the literal would
/// read `y2` as `y`.
#[test]
fn ports_of_opposite_polarity_are_not_joined() {
    let ir = hier_twin_ir_of(Twin::Not);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.modules, 2);
}

/// The join does not hide a wrong module: the module behind the instance has another `y2` than
/// the Word IR, and the failure is that module's.
#[test]
fn a_wrong_port_of_the_module_behind_the_join_fails_in_that_module() {
    let db = mapped(&hier_twin_ir_of(Twin::Other));
    let snap = db.snapshot();
    let errs = check(&hier_twin_ir_of(Twin::Same), &snap.design, 200_000).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
    assert_eq!(errs[0].payload["module"], "leaf", "{errs:?}");
}

/// The join is by literal: the top of the netlist reads `y` where the Word IR reads `y2 = !y`,
/// and that is a difference of the top. Joining by node would make both sides read `y`.
#[test]
fn a_top_that_reads_the_pin_of_the_opposite_polarity_fails() {
    let db = mapped(&hier_twin_ir_reading(Twin::Not, true));
    let snap = db.snapshot();
    let errs = check(&hier_twin_ir_of(Twin::Not), &snap.design, 200_000).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{errs:?}");
    assert_eq!(errs[0].payload["module"], "top", "{errs:?}");
}

// ---- copies changed apart ----------------------------------------------------------------------

/// `leaf` (the logic of `design_ir`) instantiated twice in `top`, as `u0` on `a`, `b` and `u1`
/// on `b`, `a`; the top has the outputs of both.
fn two_leaves_ir() -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let (_, q, y) = logic(&mut ir, leaf, false);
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
    let mut swapped = ins.clone();
    swapped.swap(4, 5);
    for (name, args) in [("u0", &ins), ("u1", &swapped)] {
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name,
                    args,
                },
                None,
                None,
            )
            .unwrap();
        let rs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
        output(&mut ir, top, &format!("q_{name}"), rs[0]);
        output(&mut ir, top, &format!("y_{name}"), rs[1]);
    }
    ir
}

/// How `copied` changes the copy `leaf_1` that the `uniquify` stage of `synthesize` makes for `u1`.
#[derive(Clone, Copy)]
enum CopyEdit {
    /// The two inputs of an XNOR gate swap: the same function on another structure.
    SwapInputs,
    /// A NAND3 gate gets the NOR3 cell: the copy is wrong.
    Dual,
}

/// `two_leaves_ir` mapped with its literal table, uniquified (the copy `leaf_1` is `u1`'s) and
/// the copy edited as `edit` says, so that it no longer has the structure of `leaf`; and the
/// edited gate.
fn copied(edit: CopyEdit) -> (WordIr, Db, BitIr, LitNets, InstId) {
    let ir = two_leaves_ir();
    let (db, bit, table, gate) = copied_of(&ir, edit, 1);
    (ir, db, bit, table, gate)
}

/// [`copied`] for the netlist that `ir` maps to: `leaf` is instantiated twice and its copy
/// `leaf_1` is edited. `copies` is the number of copies that the `uniquify` stage of `synthesize` makes.
fn copied_of(ir: &WordIr, edit: CopyEdit, copies: u32) -> (Db, BitIr, LitNets, InstId) {
    use craft_core::names::NameLookup;
    let (mut db, bit, table) = mapped_with_table(ir);
    let mut t = db.begin();
    assert_eq!(craft_db::uniquify(&mut t).unwrap(), copies);
    let _ = t.commit("uniquify");
    let mut t = db.begin();
    let d = t.design();
    let copy = module_named(d, "leaf_1");
    let target = match edit {
        CopyEdit::SwapInputs => "sky130_fd_sc_hd__xnor2_1",
        CopyEdit::Dual => "sky130_fd_sc_hd__nand3_1",
    };
    let in_copy: Vec<InstId> = (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i) && *d.insts.parent.get(i.raw()) == copy)
        .collect();
    let master = |i: InstId| match *d.insts.master.get(i.raw()) {
        MasterRef::LibCell(c) => libs().master(c).name.clone(),
        MasterRef::Module(m) => format!("module {}", m.raw()),
    };
    let gate = in_copy
        .iter()
        .copied()
        .find(|&i| master(i) == target)
        .unwrap_or_else(|| {
            let all: Vec<String> = in_copy.iter().map(|&i| master(i)).collect();
            panic!("no {target} in the copy: {all:?}")
        });
    match edit {
        CopyEdit::SwapInputs => {
            let pin = |name: &str| {
                d.pins_of(gate)
                    .into_iter()
                    .find(|&p| d.name(*d.pins.port.get(p.raw())) == name)
                    .unwrap()
            };
            let (pa, pb) = (pin("A"), pin("B"));
            let (na, nb) = (*d.pins.net.get(pa.raw()), *d.pins.net.get(pb.raw()));
            assert_ne!(na, nb);
            t.connect(pa, nb).unwrap();
            t.connect(pb, na).unwrap();
        }
        CopyEdit::Dual => t
            .set_master(gate, MasterRef::LibCell(cell("nor3_1")))
            .unwrap(),
    }
    let _ = t.commit("edit the copy");
    let snap = db.snapshot();
    let d = &snap.design;
    let origins = sc_synth::copy_origins(d);
    let leaf = module_named(d, "leaf");
    let copy = module_named(d, "leaf_1");
    assert_eq!(origins.get(&copy.raw()), Some(&leaf));
    let ix = sc_synth::ModIndex::new(d);
    assert!(sc_synth::same_structure(d, &ix, &origins, copy, leaf).is_err());
    (db, bit, table, gate)
}

#[test]
fn the_hints_of_a_copy_changed_apart_are_read_by_name() {
    // No conflict allowed: without hints the copy, checked on its own against the module of
    // `leaf`, leaves outputs open (as `the_hints_of_the_mapping_decide_what_the_budget_leaves_open`
    // shows for one module); the table of the origin, read by net name in the copy, decides
    // them.
    let (ir, db, bit, table, _) = copied(CopyEdit::SwapInputs);
    let snap = db.snapshot();
    let open = check(&ir, &snap.design, 0).unwrap_or_else(|d| panic!("{d:#?}"));
    assert!(
        open.notes.iter().any(|e| e.code().as_str() == "CHK0002"
            && e.message
                .starts_with("synth.check: module leaf_1: output `")),
        "{:?}",
        open.notes
    );
    let c = check_hinted(&ir, &snap.design, 0, (&bit, &table)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unproved, 0, "{:?}", c.notes);
    // `top`, `leaf` and the copy `leaf_1` on its own.
    assert_eq!(c.modules, 3);
}

#[test]
fn a_wrong_copy_still_fails_with_the_hints_read_by_name() {
    // The table read by name hints the copy's gate with the node of the origin's gate; the
    // copy computes another function there, so the hint is refuted and the output differs.
    use craft_core::names::NameLookup;
    let (ir, db, bit, table, gate) = copied(CopyEdit::Dual);
    let snap = db.snapshot();
    // The output net of the wrong gate has a hint: the table of `leaf` read by name in the copy.
    let d = &snap.design;
    let y = d
        .pins_of(gate)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == "Y")
        .and_then(|p| *d.pins.net.get(p.raw()))
        .unwrap();
    let leaf = module_named(d, "leaf");
    let entry = table.modules.iter().find(|e| e.module == leaf).unwrap();
    let ix = sc_synth::ModIndex::new(d);
    let by_name = sc_synth::copy_nets_by_name(d, &ix, entry, module_named(d, "leaf_1"));
    assert!(by_name.iter().any(|&(_, n)| n == y), "{by_name:?}");
    let errs = check_hinted(&ir, &snap.design, 200_000, (&bit, &table)).unwrap_err();
    let e = &errs[0];
    assert_eq!(e.code().as_str(), "CHK0001", "{errs:?}");
    assert!(
        e.message
            .starts_with("synth.check: module leaf_1: output `")
            && e.message.contains("differs; counterexample: "),
        "{}",
        e.message
    );
    assert_eq!(e.payload["module"], "leaf_1");
}

/// `two_leaves_ir` where each `leaf` also feeds its register `p` (data `en`; none without
/// `regs`, where `en` itself is fed) to the input `d` of an instance `k` of `sub`. `sub` holds
/// a register `c` of `d` (none without `regs`: a feed-through) that it outputs as `y`, and
/// nothing reads `k.y`. So `p`, `c` and the input pin `k.d` are dead.
fn dead_pin_leaves_ir(regs: bool) -> WordIr {
    let mut ir = WordIr::new();
    let sub = ir.add_module("sub").unwrap();
    let sclk = input(&mut ir, sub, "clk", 1);
    let sd = input(&mut ir, sub, "d", 1);
    let sy = if regs {
        reg(&mut ir, sub, "c", sclk, sd)
    } else {
        sd
    };
    output(&mut ir, sub, "y", sy);
    let leaf = ir.add_module("leaf").unwrap();
    let (ins, q, y) = logic(&mut ir, leaf, false);
    let feed = if regs {
        reg(&mut ir, leaf, "p", ins[0], ins[2])
    } else {
        ins[2]
    };
    ir.add_op(
        leaf,
        OpSpec::Inst {
            callee: sub,
            name: "k",
            args: &[ins[0], feed],
        },
        None,
        None,
    )
    .unwrap();
    output(&mut ir, leaf, "q", q);
    output(&mut ir, leaf, "y", y);
    let top = ir.add_module("top").unwrap();
    let tins: Vec<ValueId> = [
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
    for name in ["u0", "u1"] {
        let u = ir
            .add_op(
                top,
                OpSpec::Inst {
                    callee: leaf,
                    name,
                    args: &tins,
                },
                None,
                None,
            )
            .unwrap();
        let rs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
        output(&mut ir, top, &format!("q_{name}"), rs[0]);
        output(&mut ir, top, &format!("y_{name}"), rs[1]);
    }
    ir
}

#[test]
fn a_copy_changed_apart_has_the_dead_pins_of_its_origin() {
    // The Word IR has the registers `p` and `c`, which nothing reads, so the pin `k.d` is
    // dead. The netlist has neither and feeds `en` to `k.d`. The check ties the pin to 0 on
    // both sides in `leaf`, and in `leaf_1`, which is checked on its own against `leaf` because
    // its structure differs.
    let (db, ..) = copied_of(&dead_pin_leaves_ir(false), CopyEdit::SwapInputs, 2);
    let snap = db.snapshot();
    let c = check(&dead_pin_leaves_ir(true), &snap.design, 200_000)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.unread, 2, "p of leaf and c of sub");
}

// ---- unread across the instance tree ----------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum Use {
    /// The parent register reads the child output: a loop across the boundary.
    Loop,
    /// The child output is not read.
    Dangling,
    /// The top output reads the child output.
    Read,
}

/// `leaf(clk, d) -> y` with `y = c` and `c <= d` (with `regs`; else `y = d`), instantiated as
/// `u` by `top(clk, x) -> o`. With `regs` the parent register `p` feeds `u.d` (else `x` does).
/// `how` says who reads `u.y`; `o` is `x` unless `Use::Read`.
fn tree_ir(regs: bool, how: Use) -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let lclk = input(&mut ir, leaf, "clk", 1);
    let ld = input(&mut ir, leaf, "d", 1);
    let y = if regs {
        reg(&mut ir, leaf, "c", lclk, ld)
    } else {
        ld
    };
    output(&mut ir, leaf, "y", y);
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let x = input(&mut ir, top, "x", 1);
    let p_op = regs.then(|| {
        ir.add_op(
            top,
            OpSpec::Reg {
                name: "p",
                clk,
                d: x,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap()
    });
    let feed = p_op.map_or(x, |op| value(&ir, op));
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[clk, feed],
            },
            None,
            None,
        )
        .unwrap();
    let uy = ir.op_results(u).next().map(ValueId::new).unwrap();
    if let (Some(op), Use::Loop) = (p_op, how) {
        ir.set_reg_controls(op, uy, None, None).unwrap();
    }
    output(&mut ir, top, "o", if how == Use::Read { uy } else { x });
    ir
}

#[test]
fn a_loop_across_a_boundary_is_found_unread() {
    // parent register -> child input -> child register -> child output -> parent register,
    // and nothing outside reads it: both registers go, and `leaf.y` and `u.d` are not compared.
    let db = mapped(&tree_ir(false, Use::Loop));
    let snap = db.snapshot();
    let c = check(&tree_ir(true, Use::Loop), &snap.design, 200_000)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

#[test]
fn a_register_read_only_by_an_unread_register_across_a_boundary_is_found_unread() {
    let db = mapped(&tree_ir(false, Use::Dangling));
    let snap = db.snapshot();
    let c = check(&tree_ir(true, Use::Dangling), &snap.design, 200_000)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

#[test]
fn a_register_read_through_a_child_is_never_killed() {
    // The top output reads `u.y`, so `c` and `p` are read. A netlist without them is wrong.
    let db = mapped(&tree_ir(false, Use::Read));
    let snap = db.snapshot();
    let errs = check(&tree_ir(true, Use::Read), &snap.design, 200_000).unwrap_err();
    assert!(errs.iter().all(|e| *e.code() == SYN0530), "{errs:?}");
    let msgs: Vec<&str> = errs.iter().map(|e| e.message.as_str()).collect();
    assert!(
        msgs.contains(
            &"synth.check: module leaf: register `c` of the Word IR has no partner in the netlist"
        ),
        "{msgs:?}"
    );
}

#[test]
fn the_kept_registers_of_the_netlist_are_paired_across_a_boundary() {
    // The netlist keeps both registers of the loop: nothing is dropped, both are paired.
    let ir = tree_ir(true, Use::Loop);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (2, 0));
}

/// `leaf(clk, d) -> y1, y2` with `y1 = c1`, `y2 = c2` and `c1, c2 <= d` (with `regs`; else both
/// are `d`), instantiated as `u` by `top(clk, x) -> o`. `o = x` when `reads` is false, else
/// `o = x ^ u.y1 ^ u.y2`.
fn two_outputs_ir(regs: bool, reads: bool) -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let lclk = input(&mut ir, leaf, "clk", 1);
    let ld = input(&mut ir, leaf, "d", 1);
    let (y1, y2) = if regs {
        (
            reg(&mut ir, leaf, "c1", lclk, ld),
            reg(&mut ir, leaf, "c2", lclk, ld),
        )
    } else {
        (ld, ld)
    };
    output(&mut ir, leaf, "y1", y1);
    output(&mut ir, leaf, "y2", y2);
    let top = ir.add_module("top").unwrap();
    let clk = input(&mut ir, top, "clk", 1);
    let x = input(&mut ir, top, "x", 1);
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[clk, x],
            },
            None,
            None,
        )
        .unwrap();
    let outs: Vec<ValueId> = ir.op_results(u).map(ValueId::new).collect();
    let o = if reads {
        let a = nary(&mut ir, top, OpKind::Xor, &[x, outs[0]]);
        nary(&mut ir, top, OpKind::Xor, &[a, outs[1]])
    } else {
        x
    };
    output(&mut ir, top, "o", o);
    ir
}

#[test]
fn two_unread_outputs_of_a_child_are_not_joined_with_each_other() {
    // Both outputs of `leaf` are dead in the Word IR. The netlist parent reads both and xors
    // them with `x`; if the two dead ports were one signal that would cancel and pass.
    let db = mapped_unpropagated(&two_outputs_ir(false, true));
    let snap = db.snapshot();
    let errs = check(&two_outputs_ir(true, false), &snap.design, 200_000).unwrap_err();
    assert!(
        errs.iter()
            .any(|e| e.code().as_str() == "CHK0001" && e.message.contains("module top")),
        "{errs:?}"
    );
}

#[test]
fn two_unread_outputs_of_a_child_cost_nothing_when_the_netlist_ignores_them_too() {
    let db = mapped(&two_outputs_ir(false, false));
    let snap = db.snapshot();
    let c = check(&two_outputs_ir(true, false), &snap.design, 200_000)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

// ---- the pass and the check agree ---------------------------------------------------------------

/// The netlist of the flow the stage `lower` (with the propagation), the stage `dce`,
/// The stage `map`: the Bit IR is lowered from `ir` itself.
fn mapped_after_removal(ir: &WordIr) -> Db {
    mapped_after_removal_keeping(ir, &[])
}

/// [`mapped_after_removal`] with the modules named `kept` as keep boundaries.
fn mapped_after_removal_keeping(ir: &WordIr, kept: &[&str]) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let kept: Vec<_> = l
        .bit
        .modules()
        .into_iter()
        .filter(|&m| kept.contains(&l.bit.module_name(m)))
        .collect();
    propagate_port_constants(&mut l.bit, sc_synth::Fixed::new(&[], &kept)).unwrap();
    let mut s = BitSubject {
        ir: l.bit,
        regions: craft_db::DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept,
    };
    let mut env = craft_kernel::Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    run_pass(&mut env, &mut Dce::default(), &mut s, &BitRefinement)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let mut db = new_db();
    let mut t = db.begin();
    map_design(&s.ir, match_lib(), libs(), &no_groups(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

/// [`mapped_after_removal`] with every input bit of the modules named `pinned` kept out of the
/// propagation (the port bits a constraint names).
fn mapped_after_removal_with_pins(ir: &WordIr, pinned: &[&str]) -> Db {
    let mut l = lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap();
    let mut pins = sc_synth::PinKeep::new();
    for m in l.bit.modules() {
        if pinned.contains(&l.bit.module_name(m)) {
            let n = l
                .bit
                .ports_of(m)
                .into_iter()
                .filter(|&p| l.bit.port_info(p).dir == craft_bit::BitPortDir::In)
                .count();
            pins.extend((0..n).map(|k| (m, false, k)));
        }
    }
    sc_synth::propagate_port_constants_keeping(&mut l.bit, sc_synth::Fixed::tops(&[]), &[], &pins)
        .unwrap();
    let mut s = BitSubject {
        ir: l.bit,
        regions: craft_db::DpRegionTable::default(),
        libs: None,
        tops: Vec::new(),
        kept: Vec::new(),
    };
    let mut env = craft_kernel::Env::default();
    for d in sc_synth::dev_knob_defs() {
        env.knobs.insert(d.name, d.default);
    }
    env.step = "sweep".into();
    run_pass(&mut env, &mut Dce::default(), &mut s, &BitRefinement)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let mut db = new_db();
    let mut t = db.begin();
    map_design(&s.ir, match_lib(), libs(), &no_groups(), &mut t)
        .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

#[test]
fn the_netlist_without_a_loop_across_a_boundary_passes_the_check() {
    let ir = tree_ir(true, Use::Loop);
    let db = mapped_after_removal(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

#[test]
fn the_netlist_without_a_register_that_only_a_dead_child_input_reads_passes_the_check() {
    // The child is a feed-through, so only the parent register is dropped.
    let ir = tree_ir(true, Use::Dangling);
    let db = mapped_after_removal(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

#[test]
fn a_register_that_the_top_reads_through_a_child_is_kept_by_the_pass() {
    let ir = tree_ir(true, Use::Read);
    let db = mapped_after_removal(&ir);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (2, 0));
}

#[test]
fn a_netlist_that_dropped_a_register_the_top_reads_is_still_syn0530() {
    // The pass would keep both registers; a netlist from a design without them is wrong.
    let db = mapped(&tree_ir(false, Use::Read));
    let snap = db.snapshot();
    let errs = check(&tree_ir(true, Use::Read), &snap.design, 200_000).unwrap_err();
    assert!(errs.iter().all(|e| *e.code() == SYN0530), "{errs:?}");
}

/// The design of `db` with the definition `module` marked as a block (`design.block`).
fn block(db: &mut Db, module: &str) {
    let mut t = db.begin();
    craft_db::set_block(&mut t, module).unwrap();
    let _ = t.commit("keep");
}

/// Records the keep boundaries `names` of `ir` as the ones the stage `lower` applied.
fn apply_kept(db: &mut Db, ir: &WordIr, names: &[&str]) {
    let ids: Vec<u32> = ir
        .modules()
        .into_iter()
        .filter(|&m| names.contains(&ir.module_name(m)))
        .map(craft_word::WModuleId::raw)
        .collect();
    let mut t = db.begin();
    t.set_extension(std::sync::Arc::new(
        sc_synth::Tops::new(&[]).with_applied(&ids),
    ))
    .unwrap();
    let _ = t.commit("applied");
}

#[test]
fn the_check_reads_the_block_boundary_the_pass_applied() {
    // Without the boundary the pass drops both registers of the loop (see above). With `leaf`
    // kept, the pass keeps them, and the check, which reads what the lowering applied,
    // expects them.
    let ir = tree_ir(true, Use::Dangling);
    let mut db = mapped_after_removal_keeping(&ir, &["leaf"]);
    apply_kept(&mut db, &ir, &["leaf"]);
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (2, 0));
}

/// Records the modules `names` of `ir` as applied boundaries with a port bit that a constraint
/// names, so the walk of unread nodes does not cross them.
fn apply_sealed(db: &mut Db, ir: &WordIr, names: &[&str]) {
    let ids: Vec<u32> = ir
        .modules()
        .into_iter()
        .filter(|&m| names.contains(&ir.module_name(m)))
        .map(craft_word::WModuleId::raw)
        .collect();
    // The first four input bits of each module (the modules here have no more).
    let pins: Vec<(u32, u32)> = ids
        .iter()
        .flat_map(|&m| (0..4).map(move |k| (m, k * 2)))
        .collect();
    let mut t = db.begin();
    t.set_extension(std::sync::Arc::new(
        sc_synth::Tops::new(&[]).with_applied(&ids).with_pins(&pins),
    ))
    .unwrap();
    let _ = t.commit("applied");
}

#[test]
fn a_netlist_that_dropped_registers_behind_a_sealed_boundary_is_syn0530() {
    let ir = tree_ir(true, Use::Dangling);
    let mut db = mapped_after_removal(&ir);
    apply_sealed(&mut db, &ir, &["leaf"]);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert!(errs.iter().any(|e| *e.code() == SYN0530), "{errs:?}");
}

#[test]
fn a_netlist_that_dropped_registers_behind_an_applied_boundary_is_syn0530() {
    // A block is a fixed boundary: the walk of unread nodes does not cross it, so the check
    // expects the registers behind its unread output.
    let ir = tree_ir(true, Use::Dangling);
    let mut db = mapped_after_removal(&ir);
    apply_kept(&mut db, &ir, &["leaf"]);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert!(errs.iter().any(|e| *e.code() == SYN0530), "{errs:?}");
}

#[test]
fn a_keep_set_after_the_netlist_does_not_change_the_check() {
    // `design.block` after the stage `map`: the netlist was made without the boundary, and the
    // check reads the boundaries the lowering applied, so it still passes.
    let ir = tree_ir(true, Use::Dangling);
    let mut db = mapped_after_removal(&ir);
    block(&mut db, "leaf");
    let snap = db.snapshot();
    let c = check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.unread), (0, 2));
}

/// `leaf(a, b)`: `y = a & b`; `top(x)`: `o = u.y` with `u(x, 0)`.
fn tied_ir() -> WordIr {
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    let a = input(&mut ir, leaf, "a", 1);
    let b = input(&mut ir, leaf, "b", 1);
    let y = nary(&mut ir, leaf, OpKind::And, &[a, b]);
    output(&mut ir, leaf, "y", y);
    let top = ir.add_module("top").unwrap();
    let x = input(&mut ir, top, "x", 1);
    let zero = {
        let bits = craft_word::Bits::from_u64(1, 0).unwrap();
        let op = ir.add_op(top, OpSpec::Const(&bits), None, None).unwrap();
        value(&ir, op)
    };
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[x, zero],
            },
            None,
            None,
        )
        .unwrap();
    let r = ir.op_results(u).next().map(ValueId::new).unwrap();
    output(&mut ir, top, "o", r);
    ir
}

#[test]
fn the_check_propagates_no_fact_across_an_applied_boundary_as_the_lowering_does() {
    let ir = tied_ir();
    // Made with the boundary: nothing crosses the leaf, and the check reads the same record.
    let mut db = mapped_after_removal_keeping(&ir, &["leaf"]);
    apply_kept(&mut db, &ir, &["leaf"]);
    let snap = db.snapshot();
    check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    // A check that does not know the boundary folds the leaf and differs in it.
    let db = mapped_after_removal_keeping(&ir, &["leaf"]);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("leaf")), "{errs:?}");
    // With no boundary on either side the leaf folds on both.
    let db = mapped_after_removal(&ir);
    let snap = db.snapshot();
    check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
}

#[test]
fn a_named_pin_keeps_a_constant_out_of_the_module_in_the_check_too() {
    // The pass made the netlist with the pin kept (the leaf keeps its gate); the check reads the
    // pin from the record and does not fold the leaf either.
    let ir = tied_ir();
    let mut db = mapped_after_removal_with_pins(&ir, &["leaf"]);
    apply_sealed(&mut db, &ir, &["leaf"]);
    let snap = db.snapshot();
    check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    // A check that knows neither the pin nor a boundary folds the leaf and differs in it.
    let db = mapped_after_removal_with_pins(&ir, &["leaf"]);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert!(errs.iter().any(|e| e.message.contains("leaf")), "{errs:?}");
}

fn check_flat(golden: &WordIr, d: &Design) -> Result<Checked, Vec<Diagnostic>> {
    check_golden_inlined(
        &golden.golden(),
        d,
        (libs(), match_lib()),
        &LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default()),
        None,
        (&opts(200_000), UNIT_COST, None),
        &Job::default(),
        &|_, _| {},
    )
}

#[test]
fn flat_check_of_a_netlist_with_instances_is_syn1117_naming_the_count() {
    let ir = hier_ir(false, false);
    let db = mapped(&ir);
    let snap = db.snapshot();
    let errs = check_flat(&ir, &snap.design).unwrap_err();
    assert_eq!(
        messages(&errs),
        [(
            "SYN1117".to_owned(),
            "synth.check: the design has no block and the check compares one module, but the \
             netlist has 2 modules: lower the design before the check"
                .to_owned()
        )]
    );
}

/// A fault of `csa_merge` (a sign of a term flipped) in the netlist side is `CHK0001`: the golden
/// side runs the pass on the Word IR it takes as the truth and proves each root against it, so a
/// fault of the shared pass is not in both sides unseen.
#[test]
fn a_wrong_csa_merge_on_the_netlist_side_is_chk0001() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..4)
        .map(|i| input(&mut ir, m, &format!("i{i}"), 8))
        .collect();
    let t = nary(&mut ir, m, OpKind::Sub, &[ins[0], ins[1]]);
    let t = nary(&mut ir, m, OpKind::Add, &[t, ins[2]]);
    let y = nary(&mut ir, m, OpKind::Add, &[t, ins[3]]);
    output(&mut ir, m, "y", y);
    let good = sc_synth::csa_merge(&ir, &sc_synth::CsaCfg::default())
        .unwrap()
        .0;
    let db = mapped(&good);
    let snap = db.snapshot();
    check(&ir, &snap.design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    let bad = sc_synth::csa_merge(
        &ir,
        &sc_synth::CsaCfg {
            fault: Some(sc_synth::CsaFault::SignFlip),
            ..sc_synth::CsaCfg::default()
        },
    )
    .unwrap()
    .0;
    let db = mapped(&bad);
    let snap = db.snapshot();
    let errs = check(&ir, &snap.design, 200_000).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{:?}", errs[0]);
}

/// The same fault of `csa_merge` on both sides: the netlist is built from the faulted merge and
/// the golden side runs the pass with the same fault. The golden side does not trust it (its
/// walk does not prove the root, which is excluded and kept as the ops it was), so the check
/// still says `CHK0001`. Mutation: a golden side that keeps the unproved merge passes.
#[test]
fn the_same_csa_merge_fault_on_both_sides_is_chk0001() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let ins: Vec<ValueId> = (0..4)
        .map(|i| input(&mut ir, m, &format!("i{i}"), 8))
        .collect();
    let t = nary(&mut ir, m, OpKind::Sub, &[ins[0], ins[1]]);
    let t = nary(&mut ir, m, OpKind::Add, &[t, ins[2]]);
    let y = nary(&mut ir, m, OpKind::Add, &[t, ins[3]]);
    output(&mut ir, m, "y", y);
    let fault = Some(sc_synth::CsaFault::SignFlip);
    let bad = sc_synth::csa_merge(
        &ir,
        &sc_synth::CsaCfg {
            fault,
            ..sc_synth::CsaCfg::default()
        },
    )
    .unwrap()
    .0;
    let db = mapped(&bad);
    let snap = db.snapshot();
    let mut golden_opts = LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default());
    golden_opts.csa_fault = fault;
    let errs = check_golden_with(
        &ir.golden(),
        &snap.design,
        (libs(), match_lib()),
        &golden_opts,
        None,
        &opts(200_000),
        &Job::default(),
        &|_, _| {},
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{:?}", errs[0]);
}

/// `zext(a + b + 2) + c + d` with `a` and `b` of 3 bits and the sum at 4 bits: the integer value
/// reaches 16, so the extension is not exact and stays an operand. A join on a bound that is one
/// too large is the netlist side of a wrong merge.
fn reaching_sum() -> WordIr {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let a = input(&mut ir, m, "a", 3);
    let b = input(&mut ir, m, "b", 3);
    let c = input(&mut ir, m, "c", 8);
    let d = input(&mut ir, m, "d", 8);
    let ext = |ir: &mut WordIr, x: ValueId, w: u32| {
        let op = ir
            .add_op(
                m,
                OpSpec::Ext {
                    kind: OpKind::Zext,
                    a: x,
                    width: w,
                },
                None,
                None,
            )
            .unwrap();
        ir.op_results(op).next().map(ValueId::new).unwrap()
    };
    let (za, zb) = (ext(&mut ir, a, 4), ext(&mut ir, b, 4));
    let two = {
        let bits = craft_word::Bits::from_u64(4, 2).unwrap();
        let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
        ir.op_results(op).next().map(ValueId::new).unwrap()
    };
    let s = nary(&mut ir, m, OpKind::Add, &[za, zb]);
    let s = nary(&mut ir, m, OpKind::Add, &[s, two]);
    let z = ext(&mut ir, s, 8);
    let t = nary(&mut ir, m, OpKind::Add, &[z, c]);
    let y = nary(&mut ir, m, OpKind::Add, &[t, d]);
    output(&mut ir, m, "y", y);
    ir
}

/// An extension that the pass joins on an exact bound passes the check: the golden side proves
/// the joined root with its own bound. A join on a bound one too large, made on the netlist side
/// only, is `CHK0001`: the golden side does not take the join (its bound refuses it), so it
/// keeps the extension an operand and the two functions differ at `a = b = 7`.
#[test]
fn a_wrong_join_on_the_netlist_side_is_chk0001() {
    let ir = reaching_sum();
    let good = sc_synth::csa_merge(&ir, &sc_synth::CsaCfg::default())
        .unwrap()
        .0;
    let db = mapped(&good);
    check(&ir, &db.snapshot().design, 200_000).unwrap_or_else(|d| panic!("{d:#?}"));
    let (bad, ev) = sc_synth::csa_merge(
        &ir,
        &sc_synth::CsaCfg {
            fault: Some(sc_synth::CsaFault::BoundOffByOne),
            ..sc_synth::CsaCfg::default()
        },
    )
    .unwrap();
    assert_eq!(ev.joined, 1);
    let db = mapped(&bad);
    let errs = check(&ir, &db.snapshot().design, 200_000).unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{:?}", errs[0]);
}

/// The same wrong join on both sides: the golden side runs the pass with the fault, its walk
/// does not prove the joined root (its bound is its own), the root is excluded and rebuilt from
/// the snapshot, so the check still says `CHK0001`.
#[test]
fn the_same_wrong_join_on_both_sides_is_chk0001() {
    let ir = reaching_sum();
    let fault = Some(sc_synth::CsaFault::BoundOffByOne);
    let bad = sc_synth::csa_merge(
        &ir,
        &sc_synth::CsaCfg {
            fault,
            ..sc_synth::CsaCfg::default()
        },
    )
    .unwrap()
    .0;
    let db = mapped(&bad);
    let snap = db.snapshot();
    let mut golden_opts = LowerOpts::for_golden(sc_synth::lower::prove::TreeProof::default());
    golden_opts.csa_fault = fault;
    let errs = check_golden_with(
        &ir.golden(),
        &snap.design,
        (libs(), match_lib()),
        &golden_opts,
        None,
        &opts(200_000),
        &Job::default(),
        &|_, _| {},
    )
    .unwrap_err();
    assert_eq!(errs[0].code().as_str(), "CHK0001", "{:?}", errs[0]);
}

#[test]
fn synth_check_pairs_clashed_vector_registers() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let clk = input(&mut ir, m, "clk", 1);
    let e = input(&mut ir, m, "e", 1);
    let d = input(&mut ir, m, "d", 2);
    let ee = nary(&mut ir, m, OpKind::Concat, &[e, e]);
    let d_xor = nary(&mut ir, m, OpKind::Xor, &[d, ee]);
    let state_op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "state[1:0]",
                clk,
                d,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let state_reg_op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name: "state_reg[1:0]",
                clk,
                d: d_xor,
                en: None,
                reset: None,
            },
            None,
            None,
        )
        .unwrap();
    let s = value(&ir, state_op);
    let sr = value(&ir, state_reg_op);
    let q1 = nary(&mut ir, m, OpKind::And, &[s, ee]);
    let q2 = nary(&mut ir, m, OpKind::And, &[sr, ee]);
    output(&mut ir, m, "q1", q1);
    output(&mut ir, m, "q2", q2);

    let db = mapped(&ir);
    let c = check(&ir, &db.snapshot().design, 200_000).unwrap_or_else(|e| panic!("{e:#?}"));
    assert_eq!(c.registers, 4);
}
