//! Why this file is Rust: it builds gated Bit IR by hand and runs `check_golden` on both sides, which is no pass on IR text.
//!
//! `check_golden` reads a gated clock as an enable of its flops, on both sides: a clock gate
//! that was added to the Bit IR after the lowering (the Word IR has the enable), an RTL gate in
//! latch form, and the chain of both. The gated Bit IR is built by hand: lower with the
//! controls kept on the flops, add the gate, move the flops.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "tests; the fixtures are long designs"
)]

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, Lit, NodeKind, SeqId};
use sc_db::Db;
use sc_kernel::Job;
use sc_synth::{
    Carriers, Checked, DatapathKnobs, LowerOpts, Lowered, check_golden, lower, map_design,
    propagate_port_constants,
};
use sc_word::{OpKind, OpSpec, Reset, ResetKind, ValueId, WModuleId, WordIr};

use crate::check::{input, nary, opts, output, value};
use crate::common::fixture::{libs, match_lib, new_db};

/// The inputs of the fixtures.
struct Ids {
    clk: ValueId,
    clk2: ValueId,
    en: ValueId,
    s: ValueId,
    x: ValueId,
}

fn zero4(ir: &mut WordIr, m: WModuleId) -> ValueId {
    let bits = sc_word::Bits::from_u64(4, 0).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    value(ir, op)
}

fn reg(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    (clk, d, en): (ValueId, ValueId, Option<ValueId>),
    rst: Option<ValueId>,
) -> ValueId {
    let reset = rst.map(|signal| Reset {
        kind: ResetKind::Async,
        signal,
        value: zero4(ir, m),
    });
    reg_with(ir, m, name, (clk, d, en), reset)
}

fn reg_with(
    ir: &mut WordIr,
    m: WModuleId,
    name: &str,
    (clk, d, en): (ValueId, ValueId, Option<ValueId>),
    reset: Option<Reset>,
) -> ValueId {
    let op = ir
        .add_op(
            m,
            OpSpec::Reg {
                name,
                clk,
                d,
                en,
                reset,
            },
            None,
            None,
        )
        .unwrap();
    value(ir, op)
}

fn inputs(ir: &mut WordIr, m: WModuleId) -> Ids {
    Ids {
        clk: input(ir, m, "clk", 1),
        clk2: input(ir, m, "clk2", 1),
        en: input(ir, m, "en", 1),
        s: input(ir, m, "s", 1),
        x: input(ir, m, "x", 1),
    }
}

/// `q[3:0]` on `clk` with the enable `en` and an asynchronous reset to 0.
fn plain_ir() -> (WordIr, Ids) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let id = inputs(&mut ir, m);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 4);
    let q = reg(&mut ir, m, "q[3:0]", (id.clk, d, Some(id.en)), Some(rst));
    output(&mut ir, m, "q", q);
    (ir, id)
}

/// `a[3:0]` with the enable `en` and `b[3:0]` with the enable `en & s`, both on `clk`.
fn implied_ir() -> (WordIr, Ids) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let id = inputs(&mut ir, m);
    let d = input(&mut ir, m, "d", 4);
    let both = nary(&mut ir, m, OpKind::And, &[id.en, id.s]);
    let a = reg(&mut ir, m, "a[3:0]", (id.clk, d, Some(id.en)), None);
    let b = reg(&mut ir, m, "b[3:0]", (id.clk, d, Some(both)), None);
    output(&mut ir, m, "a", a);
    output(&mut ir, m, "b", b);
    (ir, id)
}

/// A gate in latch form, `gclk = clk & latch(!clk, en)`, and `q[3:0]` on `gclk` (with the
/// enable `s` when `own`). With `out`, `gclk` is also the output `gclk_o`.
fn rtl_ir(own: bool, out: bool) -> (WordIr, Ids) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let id = inputs(&mut ir, m);
    let d = input(&mut ir, m, "d", 4);
    let nclk = nary(&mut ir, m, OpKind::Not, &[id.clk]);
    let l = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "cg",
                en: nclk,
                d: id.en,
            },
            None,
            None,
        )
        .unwrap();
    let l = value(&ir, l);
    let gclk = nary(&mut ir, m, OpKind::And, &[id.clk, l]);
    let q = reg(&mut ir, m, "q[3:0]", (gclk, d, own.then_some(id.s)), None);
    output(&mut ir, m, "q", q);
    if out {
        output(&mut ir, m, "gclk_o", gclk);
    }
    (ir, id)
}

fn lowered(ir: &WordIr) -> Lowered {
    lower(
        ir,
        libs(),
        match_lib(),
        &LowerOpts {
            carriers: Some(Carriers::all()),
            ..LowerOpts::default()
        },
    )
    .unwrap()
}

fn lit(l: &Lowered, v: ValueId) -> Lit {
    l.map.get(v).unwrap()[0]
}

/// The flops of the module with the enable each has, in node order.
fn flops(bit: &BitIr, m: BModuleId) -> Vec<(SeqId, Option<Lit>)> {
    bit.nodes_of(m)
        .into_iter()
        .filter(|&n| bit.node_kind(n) == NodeKind::Dff)
        .map(|n| {
            let s = bit.seq_of(n).unwrap();
            (s, bit.seq_info(s).en)
        })
        .collect()
}

/// A clock gate on `clk` with the enable `en`; each flop of `moved` runs on its output with the
/// enable that comes with it. Returns the gated clock.
fn gate(
    bit: &mut BitIr,
    m: BModuleId,
    (clk, en): (Lit, Lit),
    moved: &[(SeqId, Option<Lit>)],
) -> Lit {
    let (_, g) = bit.clock_gate(m, clk, en, Lit::FALSE, "icg", None).unwrap();
    let edits: Vec<_> = moved.iter().map(|&(s, e)| (s, g, e)).collect();
    bit.set_dff_controls(&edits).unwrap();
    g
}

/// The database holding the netlist of `bit`.
fn netlist(mut bit: BitIr) -> Db {
    propagate_port_constants(&mut bit, &[], &[]).unwrap();
    let mut db = new_db();
    let mut t = db.begin();
    let o = sc_synth::MapOpts {
        multi_output: false,
        ..sc_synth::MapOpts::default()
    };
    map_design(&bit, match_lib(), libs(), &o, &mut t).unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

fn verdict(ir: &WordIr, db: &Db) -> Result<Checked, Vec<Diagnostic>> {
    let snap = db.snapshot();
    check_golden(
        &ir.golden(),
        &snap.design,
        libs(),
        match_lib(),
        DatapathKnobs::default(),
        &opts(200_000),
        &Job::default(),
    )
}

/// The one error of a verdict that must be `CHK0001` naming `synth.check` and `q[0]`.
fn assert_differs(r: Result<Checked, Vec<Diagnostic>>, what: &str) {
    let Err(errs) = r else {
        panic!("the netlist differs from the Word IR, so the check must fail");
    };
    let e = &errs[0];
    assert_eq!(e.code().as_str(), "CHK0001", "{e:?}");
    assert!(
        e.message.starts_with("synth.check: module top: output `")
            && e.message.contains(what)
            && e.message.contains("differs; counterexample: "),
        "{}",
        e.message
    );
}

#[test]
fn a_gated_netlist_proves_against_the_word_ir() {
    let (ir, id) = plain_ir();
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let fl: Vec<_> = flops(&l.bit, m)
        .into_iter()
        .map(|(s, _)| (s, None))
        .collect();
    let pins = (lit(&l, id.clk), lit(&l, id.en));
    gate(&mut l.bit, m, pins, &fl);
    let c = verdict(&ir, &netlist(l.bit)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.registers, 4);
    assert_eq!(c.gated_registers, 4);
}

#[test]
fn a_gate_on_the_wrong_enable_is_chk0001() {
    let (ir, id) = plain_ir();
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let fl: Vec<_> = flops(&l.bit, m)
        .into_iter()
        .map(|(s, _)| (s, None))
        .collect();
    let pins = (lit(&l, id.clk), lit(&l, id.x));
    gate(&mut l.bit, m, pins, &fl);
    assert_differs(verdict(&ir, &netlist(l.bit)), "q[0]");
}

#[test]
fn a_gate_on_the_wrong_clock_root_is_chk0001() {
    let (ir, id) = plain_ir();
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let fl: Vec<_> = flops(&l.bit, m)
        .into_iter()
        .map(|(s, _)| (s, None))
        .collect();
    let pins = (lit(&l, id.clk2), lit(&l, id.en));
    gate(&mut l.bit, m, pins, &fl);
    assert_differs(verdict(&ir, &netlist(l.bit)), "q[0]");
}

#[test]
fn a_register_that_keeps_its_own_enable_behind_an_implied_gate_proves() {
    let (ir, id) = implied_ir();
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    // `a` has the enable of the gate, `b` keeps its own enable `en & s` behind it.
    let fl = flops(&l.bit, m);
    let moved: Vec<_> = fl
        .iter()
        .map(|&(s, e)| (s, (e != Some(lit(&l, id.en))).then_some(e).flatten()))
        .collect();
    assert_eq!(moved.iter().filter(|(_, e)| e.is_some()).count(), 4);
    let pins = (lit(&l, id.clk), lit(&l, id.en));
    gate(&mut l.bit, m, pins, &moved);
    let c = verdict(&ir, &netlist(l.bit)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.gated_registers), (8, 8));
}

#[test]
fn a_register_that_loses_its_own_enable_behind_an_implied_gate_is_chk0001() {
    let (ir, id) = implied_ir();
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let moved: Vec<_> = flops(&l.bit, m)
        .into_iter()
        .map(|(s, _)| (s, None))
        .collect();
    let pins = (lit(&l, id.clk), lit(&l, id.en));
    gate(&mut l.bit, m, pins, &moved);
    assert_differs(verdict(&ir, &netlist(l.bit)), "b[0]");
}

#[test]
fn an_rtl_gate_still_proves() {
    let (ir, _) = rtl_ir(false, false);
    let l = lowered(&ir);
    let c = verdict(&ir, &netlist(l.bit)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.gated_registers), (4, 4));
}

#[test]
fn a_chain_of_two_gates_proves() {
    // The RTL gate of `en`, and under it an inserted gate of `s`, which is the enable of `q`.
    let (ir, id) = rtl_ir(true, false);
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let fl = flops(&l.bit, m);
    let gclk = l.bit.seq_info(fl[0].0).clk.unwrap();
    let moved: Vec<_> = fl.iter().map(|&(s, _)| (s, None)).collect();
    let pins = (gclk, lit(&l, id.s));
    gate(&mut l.bit, m, pins, &moved);
    let c = verdict(&ir, &netlist(l.bit)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!((c.registers, c.gated_registers), (4, 4));
}

#[test]
fn a_chain_with_a_wrong_inner_enable_is_chk0001() {
    let (ir, id) = rtl_ir(true, false);
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let fl = flops(&l.bit, m);
    let gclk = l.bit.seq_info(fl[0].0).clk.unwrap();
    let moved: Vec<_> = fl.iter().map(|&(s, _)| (s, None)).collect();
    let pins = (gclk, lit(&l, id.x));
    gate(&mut l.bit, m, pins, &moved);
    assert_differs(verdict(&ir, &netlist(l.bit)), "q[0]");
}

#[test]
fn a_gate_whose_clock_is_also_an_output_stays_a_cut_point() {
    let (ir, _) = rtl_ir(false, true);
    let l = lowered(&ir);
    let c = verdict(&ir, &netlist(l.bit)).unwrap_or_else(|d| panic!("{d:#?}"));
    // The four flops and the latch `cg`, which the output keeps.
    assert_eq!((c.registers, c.gated_registers), (5, 4));
}

/// `q[3:0]` on `clk` with the enable `en` and a synchronous reset `rst` that wins over the
/// enable, to 0 or (with `ones`) to 15, which makes every bit a synchronous set.
fn sync_ir(ones: bool) -> (WordIr, Ids, ValueId) {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let id = inputs(&mut ir, m);
    let rst = input(&mut ir, m, "rst", 1);
    let d = input(&mut ir, m, "d", 4);
    let bits = sc_word::Bits::from_u64(4, if ones { 15 } else { 0 }).unwrap();
    let op = ir.add_op(m, OpSpec::Const(&bits), None, None).unwrap();
    let value_of_reset = value(&ir, op);
    let reset = Reset {
        kind: ResetKind::Sync,
        signal: rst,
        value: value_of_reset,
    };
    let q = reg_with(&mut ir, m, "q[3:0]", (id.clk, d, Some(id.en)), Some(reset));
    output(&mut ir, m, "q", q);
    (ir, id, rst)
}

/// The gate of the pass for a register whose synchronous reset wins over its enable: the gate
/// enable is `en | rst` (or only `en` for the mutant), and the flops keep the reset and lose the
/// enable.
fn sync_gated(ones: bool, with_reset_term: bool) -> (WordIr, Db) {
    let (ir, id, rst) = sync_ir(ones);
    let mut l = lowered(&ir);
    let m = l.bit.modules()[0];
    let fl = flops(&l.bit, m);
    let kind = if ones {
        sc_bit::SetReset::Set
    } else {
        sc_bit::SetReset::Reset
    };
    assert!(
        fl.iter()
            .all(|&(s, _)| l.bit.seq_info(s).sync_ctrl.map(|c| c.1) == Some(kind)),
        "the lowering keeps the reset as a synchronous control"
    );
    let moved: Vec<_> = fl.iter().map(|&(s, _)| (s, None)).collect();
    let (clk, en, r) = (lit(&l, id.clk), lit(&l, id.en), lit(&l, rst));
    let gate_en = if with_reset_term {
        l.bit.and(m, en.not(), r.not(), None).unwrap().not()
    } else {
        en
    };
    gate(&mut l.bit, m, (clk, gate_en), &moved);
    (ir, netlist(l.bit))
}

#[test]
fn a_reset_that_wins_over_the_enable_proves_behind_a_gate_of_en_or_rst() {
    for ones in [false, true] {
        let (ir, db) = sync_gated(ones, true);
        let c = verdict(&ir, &db).unwrap_or_else(|d| panic!("ones {ones}: {d:#?}"));
        assert_eq!((c.registers, c.gated_registers), (4, 4), "ones {ones}");
    }
}

#[test]
fn a_gate_on_en_only_loses_the_reset_and_is_chk0001() {
    for ones in [false, true] {
        let (ir, db) = sync_gated(ones, false);
        assert_differs(verdict(&ir, &db), "q[0]");
    }
}

#[test]
fn flops_on_a_complemented_gated_clock_are_compared_as_they_are_with_a_note() {
    let mut ir = WordIr::new();
    let m = ir.add_module("top").unwrap();
    let id = inputs(&mut ir, m);
    let d = input(&mut ir, m, "d", 4);
    let nclk = nary(&mut ir, m, OpKind::Not, &[id.clk]);
    let l = ir
        .add_op(
            m,
            OpSpec::Latch {
                name: "cg",
                en: nclk,
                d: id.en,
            },
            None,
            None,
        )
        .unwrap();
    let l = value(&ir, l);
    let gclk = nary(&mut ir, m, OpKind::And, &[id.clk, l]);
    let falling = nary(&mut ir, m, OpKind::Not, &[gclk]);
    let q = reg(&mut ir, m, "q[3:0]", (falling, d, None), None);
    output(&mut ir, m, "q", q);
    let bit = lowered(&ir).bit;
    let c = verdict(&ir, &netlist(bit)).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(c.gated_registers, 0);
    let notes: Vec<_> = c
        .notes
        .iter()
        .map(|n| (n.code().as_str(), n.message.as_str()))
        .collect();
    assert_eq!(
        notes,
        [
            (
                "SYN0544",
                "module top: 4 flops of the Word IR run on a gated clock that they read complemented, so their gate stays in the comparison and the clock is compared as it is; first q[0]"
            ),
            (
                "SYN0544",
                "module top: 4 flops of the netlist run on a gated clock that they read complemented, so their gate stays in the comparison and the clock is compared as it is; first q[0]"
            ),
        ]
    );
}
