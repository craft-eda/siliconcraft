//! The wires through the synthesis passes: the lowering of the attach list of the Word IR, the
//! flat copy, the removal of unread rows, the propagation of port constants and the mapping.
//!
//! The library is the sky130 library with pin `B` of `and2_1` an inout pin (`A` is an input and
//! `X` the output), so each instance of the cell is a pad: `B` is its pad pin, `X` can drive a
//! wire, and `A` can be a load.

#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "tests; a, b, m, u are names of a small fixture"
)]

use std::sync::OnceLock;

use sc_api::diag::Diagnostic;
use sc_bit::{BitIr, WireMember};
use sc_core::id::LibCellId;
use sc_db::{DpRegionTable, LibSet};
use sc_synth::codes::{SYN0128, SYN0539};
use sc_synth::{DontUse, LowerOpts, MatchLib, lower};
use sc_word::{
    MemberOf, OpId, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, verify as word_verify,
};

use crate::common::fixture::libs_with_an_inout_pin;

const CELL: &str = "sky130_fd_sc_hd__and2_1";

fn libs() -> &'static LibSet {
    libs_with_an_inout_pin()
}

fn match_lib() -> &'static MatchLib {
    static M: OnceLock<MatchLib> = OnceLock::new();
    M.get_or_init(|| MatchLib::new(libs(), &DontUse::none()).unwrap())
}

fn val(ir: &WordIr, op: OpId) -> ValueId {
    ValueId::new(ir.op_results(op).start)
}

fn input(ir: &mut WordIr, m: WModuleId, name: &str) -> ValueId {
    let op = ir
        .add_op(m, OpSpec::Input { name, width: 1 }, None, None)
        .unwrap();
    val(ir, op)
}

/// The black box of the cell: input `A`, output `X`, inout `B` (named `inout` when the module
/// has a pin that the cell lacks).
fn cell(ir: &mut WordIr, inout: &str) -> WModuleId {
    let c = ir.add_library_module(CELL).unwrap();
    let a = input(ir, c, "A");
    ir.add_op(
        c,
        OpSpec::LibraryOutput {
            name: "X",
            width: 1,
            deps: &[a],
        },
        None,
        None,
    )
    .unwrap();
    ir.add_inout(c, inout, 1).unwrap();
    c
}

fn inst(ir: &mut WordIr, m: WModuleId, callee: WModuleId, name: &str, a: ValueId) -> OpId {
    ir.add_op(
        m,
        OpSpec::Inst {
            callee,
            name,
            args: &[a],
        },
        None,
        None,
    )
    .unwrap()
}

fn mem(of: MemberOf) -> sc_word::Member {
    sc_word::Member { of, lo: 0, hi: 1 }
}

/// `top` has the input `a`, the inout `io` and the cells `u_pad` (pad pin `B` on the wire),
/// `u_drv` (output `X` drives the wire) and `u_load` (input `A` is a load of the wire).
fn pads() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let c = cell(&mut ir, "B");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a");
    ir.add_inout(top, "io", 1).unwrap();
    let pad = inst(&mut ir, top, c, "u_pad", a);
    let drv = inst(&mut ir, top, c, "u_drv", a);
    let placeholder = ir
        .add_op(top, OpSpec::DontCare { width: 1 }, None, None)
        .unwrap();
    let dc = val(&ir, placeholder);
    let load = inst(&mut ir, top, c, "u_load", dc);
    ir.add_attach(
        top,
        "io",
        &[
            mem(MemberOf::Port { port: 0 }),
            mem(MemberOf::Pin { inst: pad, pin: 0 }),
            mem(MemberOf::Drive {
                inst: drv,
                result: 0,
            }),
            mem(MemberOf::Load { inst: load, pin: 0 }),
        ],
    )
    .unwrap();
    (ir, top)
}

/// `top` has the inout `pad`, which joins the inout `p` of an instance of `mid`; `mid` joins its
/// inout `p` to the pad pin of a cell.
fn two_levels() -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let c = cell(&mut ir, "B");
    let mid = ir.add_module("mid").unwrap();
    let a = input(&mut ir, mid, "a");
    ir.add_inout(mid, "p", 1).unwrap();
    let u = inst(&mut ir, mid, c, "u", a);
    ir.add_attach(
        mid,
        "p",
        &[
            mem(MemberOf::Port { port: 0 }),
            mem(MemberOf::Pin { inst: u, pin: 0 }),
        ],
    )
    .unwrap();
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a");
    ir.add_inout(top, "pad", 1).unwrap();
    let m = inst(&mut ir, top, mid, "m", a);
    ir.add_attach(
        top,
        "pad",
        &[
            mem(MemberOf::Port { port: 0 }),
            mem(MemberOf::Pin { inst: m, pin: 0 }),
        ],
    )
    .unwrap();
    (ir, top)
}

fn lowered(ir: &WordIr) -> sc_synth::Lowered {
    let report = word_verify(
        ir,
        &DpRegionTable::default(),
        &VerifyOptions::structural(100),
    );
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    let l =
        lower(ir, libs(), match_lib(), &LowerOpts::default()).unwrap_or_else(|d| panic!("{d:#?}"));
    let report = sc_bit::verify_with(&l.bit, &DpRegionTable::default(), Some(libs()));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    l
}

fn bit_module(l: &sc_synth::Lowered, w: &WordIr, name: &str) -> sc_bit::BModuleId {
    let wm = w
        .modules()
        .into_iter()
        .find(|m| w.module_name(*m) == name)
        .unwrap();
    l.map.module(wm).unwrap()
}

fn pin(name: &str) -> u16 {
    let c = libs().cell(CELL).unwrap();
    let m = libs().master(c);
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

#[test]
fn a_pass_through_to_a_pad_cell_is_the_wires_of_both_levels() {
    let (w, _) = two_levels();
    let l = lowered(&w);
    let (mid, top) = (bit_module(&l, &w, "mid"), bit_module(&l, &w, "top"));
    // `mid`: its inout port bit and the pad pin of the cell are one wire.
    let mw = l.bit.wires_of(mid);
    assert_eq!(mw.len(), 1);
    assert_eq!(mw[0].name, "p");
    let [WireMember::Port(p), WireMember::CellPin { pin: b, .. }] = mw[0].members[..] else {
        panic!("{:?}", mw[0].members);
    };
    assert_eq!(l.bit.str(l.bit.port_info(p).name), "p");
    assert_eq!(b, pin("B"));
    // `top`: its inout and the inout of the instance of `mid` are one wire.
    let tw = l.bit.wires_of(top);
    assert_eq!(tw.len(), 1);
    let [WireMember::Port(_), WireMember::InstPin { port, .. }] = tw[0].members[..] else {
        panic!("{:?}", tw[0].members);
    };
    assert_eq!(l.bit.port_info(port).dir, sc_bit::BitPortDir::Inout);
    // The inouts are no input or output of the instance: it has the one operand, `a`.
    assert_eq!(l.bit.ports_of(mid).len(), 1);
    assert_eq!(l.bit.inouts_of(mid).len(), 1);
}

#[test]
fn a_drive_and_a_load_are_members_of_the_wire_of_the_pad() {
    let (w, _) = pads();
    let l = lowered(&w);
    let top = bit_module(&l, &w, "top");
    let wires = l.bit.wires_of(top);
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0].name, "io");
    let [
        WireMember::Port(_),
        WireMember::CellPin { pin: b, .. },
        WireMember::Drive(x),
        WireMember::Load { input, .. },
    ] = wires[0].members[..]
    else {
        panic!("{:?}", wires[0].members);
    };
    assert_eq!(b, pin("B"));
    assert_eq!(l.bit.node_kind(x), sc_bit::NodeKind::CellOut);
    // `A` is the first input of the cell, and its operand is the constant placeholder.
    assert_eq!(input, 0);
}

/// The name of a master pin as the Word IR names the pin of a cell: `name[bit]`.
fn pin_name(lib: LibCellId, pin: u16) -> String {
    let n = &libs().master(lib).pins[usize::from(pin)].name;
    if n.contains('[') {
        n.clone()
    } else {
        format!("{n}[0]")
    }
}

#[test]
fn the_flat_wires_of_the_bit_ir_are_those_of_the_word_ir() {
    for (w, top) in [pads(), two_levels()] {
        let l = lowered(&w);
        let want = w.flat_wires(top);
        assert_ne!(want, Vec::<Vec<String>>::new());
        let btop = l.map.module(top).unwrap();
        // The tree itself.
        assert_eq!(l.bit.flat_wires(btop, &pin_name), want);
        // The copy of the tree into one module.
        let (flat, _) = sc_synth::inline::inline_flat(&l.bit, btop, &[]).unwrap();
        let report = sc_bit::verify_with(&flat, &DpRegionTable::default(), Some(libs()));
        assert!(report.diags.is_empty(), "{:#?}", report.diags);
        let ft = flat.modules()[0];
        let dotted: Vec<Vec<String>> = flat
            .flat_wires(ft, &pin_name)
            .into_iter()
            .map(|g| g.into_iter().map(|n| n.replace('/', ".")).collect())
            .collect();
        assert_eq!(dotted, want);
    }
}

#[test]
fn a_cell_that_lacks_the_inout_pin_is_syn0128_and_not_a_dropped_wire() {
    let mut ir = WordIr::new();
    let c = cell(&mut ir, "NOPE");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a");
    ir.add_inout(top, "io", 1).unwrap();
    let u = inst(&mut ir, top, c, "u", a);
    ir.add_attach(
        top,
        "io",
        &[
            mem(MemberOf::Port { port: 0 }),
            mem(MemberOf::Pin { inst: u, pin: 0 }),
        ],
    )
    .unwrap();
    let e: Vec<Diagnostic> = lower(&ir, libs(), match_lib(), &LowerOpts::default()).unwrap_err();
    let found = e
        .iter()
        .find(|d| d.code() == SYN0128)
        .unwrap_or_else(|| panic!("{e:#?}"));
    assert!(
        found
            .message
            .starts_with("module top: the wire \"io\" cannot be lowered"),
        "{}",
        found.message
    );
}

#[test]
fn remove_unread_keeps_the_wires() {
    use sc_bit::{DffSpec, Lit};
    let (w, _) = pads();
    let mut l = lowered(&w);
    let top = bit_module(&l, &w, "top");
    // An unread flop next to the pads: the sweep removes it and nothing of the wire.
    let a = l.bit.nodes_of(top)[0];
    let (_, q) = l
        .bit
        .dff(
            top,
            DffSpec {
                clk: Lit::new(a, false),
                d: Lit::new(a, false),
                en: None,
                async_ctrl: None,
                sync_ctrl: None,
            },
            "dead",
            None,
        )
        .unwrap();
    let unread = l.bit.unread_nodes().unwrap();
    assert!(unread.contains(&q.node()));
    l.bit.kill_nodes(&unread).unwrap();
    let wires = l.bit.wires_of(top);
    assert_eq!(wires.len(), 1);
    assert_eq!(wires[0].members.len(), 4);
    let report = sc_bit::verify_with(&l.bit, &DpRegionTable::default(), Some(libs()));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
}

#[test]
fn the_port_constants_pass_keeps_the_wires() {
    let (w, top) = two_levels();
    let mut l = lowered(&w);
    let btop = l.map.module(top).unwrap();
    let before = (
        l.bit.wires_of(btop).len(),
        l.bit.wires_of(bit_module(&l, &w, "mid")).len(),
    );
    sc_synth::specialise::propagate_port_constants(&mut l.bit, &[btop], &[]).unwrap();
    let after = (
        l.bit.wires_of(btop).len(),
        l.bit.wires_of(bit_module(&l, &w, "mid")).len(),
    );
    assert_eq!(before, after);
    let report = sc_bit::verify_with(&l.bit, &DpRegionTable::default(), Some(libs()));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
}

#[test]
fn the_flat_copy_refuses_a_wire_it_cannot_keep_with_its_own_code() {
    // The output of an instance of a module with a body drives the wire: the driver would be
    // the logic of the callee.
    let mut ir = BitIr::new();
    let mid = ir.add_module("mid");
    let a = ir.add_input(mid, "a", 0).unwrap();
    ir.add_output(mid, "y", 0, a).unwrap();
    let top = ir.add_module("top");
    let x = ir.add_input(top, "x", 0).unwrap();
    let io = ir.add_inout(top, "io", 0).unwrap();
    let (_, o) = ir.inst(top, mid, "m", &[x]).unwrap();
    ir.add_wire(
        top,
        "io",
        &[WireMember::Port(io), WireMember::Drive(o[0].node())],
    )
    .unwrap();
    let e = sc_synth::inline::inline_flat(&ir, top, &[]).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1011");
}

#[test]
fn the_map_keeps_the_wires_and_the_netlist_write_refuses_them() {
    let (w, _) = pads();
    let l = lowered(&w);
    let mut db = sc_db::Db::new();
    {
        let mut t = db.begin();
        t.set_libs(libs().clone()).unwrap();
        let _ = t.commit("libs");
    }
    let mut t = db.begin();
    let Err(e) = sc_synth::map_design(
        &l.bit,
        match_lib(),
        libs(),
        &sc_synth::MapOpts::default(),
        &mut t,
    ) else {
        panic!("the mapped netlist has no form for a wire");
    };
    let found = e
        .iter()
        .find(|d| d.code() == SYN0539)
        .unwrap_or_else(|| panic!("{e:#?}"));
    assert!(
        found
            .message
            .starts_with("module top has 1 inout port bits and 1 wires"),
        "{}",
        found.message
    );
}
