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

use craft_api::diag::Diagnostic;
use craft_bit::{BitIr, WireMember};
use craft_core::id::LibCellId;
use craft_core::names::NameLookup;
use craft_db::{DpRegionTable, LibSet};
use craft_word::{
    MemberOf, OpId, OpSpec, ValueId, VerifyOptions, WModuleId, WordIr, verify as word_verify,
};
use sc_synth::codes::SYN0128;
use sc_synth::{DontUse, LowerOpts, MatchLib, lower};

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

fn mem(of: MemberOf) -> craft_word::Member {
    craft_word::Member { of, lo: 0, hi: 1 }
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
    let zero = craft_word::Bits::zero(1);
    let placeholder = ir.add_op(top, OpSpec::Const(&zero), None, None).unwrap();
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
    let report = craft_bit::verify_with(&l.bit, &DpRegionTable::default(), Some(libs()));
    assert!(report.diags.is_empty(), "{:#?}", report.diags);
    l
}

fn bit_module(l: &sc_synth::Lowered, w: &WordIr, name: &str) -> craft_bit::BModuleId {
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
    assert_eq!(l.bit.port_info(port).dir, craft_bit::BitPortDir::Inout);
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
    assert_eq!(l.bit.node_kind(x), craft_bit::NodeKind::CellOut);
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
        // The copy of the tree into one module: the same wires, with `/` in the names.
        let flat = crate::common::fixture::inline_flat(&l.bit, btop).unwrap();
        let report = craft_bit::verify_with(&flat, &DpRegionTable::default(), Some(libs()));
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
    use craft_bit::{DffSpec, Lit};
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
    let report = craft_bit::verify_with(&l.bit, &DpRegionTable::default(), Some(libs()));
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
    sc_synth::specialise::propagate_port_constants(&mut l.bit, sc_synth::Fixed::tops(&[btop]))
        .unwrap();
    let after = (
        l.bit.wires_of(btop).len(),
        l.bit.wires_of(bit_module(&l, &w, "mid")).len(),
    );
    assert_eq!(before, after);
    let report = craft_bit::verify_with(&l.bit, &DpRegionTable::default(), Some(libs()));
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
    let e = crate::common::fixture::inline_flat(&ir, top).unwrap_err();
    assert_eq!(e.code().as_str(), "SYN1011");
}

/// The nets of the pins `inst.pin` of module `top` of the design, and of the port `name`.
fn net_of_pin(d: &craft_db::Design, inst: &str, pin: &str) -> Option<craft_core::id::NetId> {
    (0..d.pins.inst.len())
        .filter(|p| *d.pins.alive.get(*p))
        .find(|p| {
            let i = *d.pins.inst.get(*p);
            d.inst_name(i) == inst && d.name(*d.pins.port.get(*p)) == pin
        })
        .and_then(|p| *d.pins.net.get(p))
}

fn net_of_port(
    d: &craft_db::Design,
    name: &str,
) -> (craft_db::PortDir, Option<craft_core::id::NetId>) {
    let p = (0..d.ports.name.len())
        .find(|p| d.name(*d.ports.name.get(*p)) == name)
        .unwrap();
    (
        *d.ports.dir.get(p),
        d.ports.net_of(craft_core::id::PortId::new(p)),
    )
}

fn mapped(ir: &craft_bit::BitIr) -> craft_db::Db {
    let mut db = craft_db::Db::new();
    {
        let mut t = db.begin();
        t.set_libs(libs().clone()).unwrap();
        let _ = t.commit("libs");
    }
    let mut t = db.begin();
    sc_synth::map_design(
        ir,
        match_lib(),
        libs(),
        &sc_synth::MapOpts::default(),
        &mut t,
    )
    .unwrap_or_else(|d| panic!("{d:#?}"));
    let _ = t.commit("map");
    db
}

#[test]
fn the_netlist_has_one_net_for_each_wire() {
    let (w, _) = pads();
    let l = lowered(&w);
    let db = mapped(&l.bit);
    let snap = db.snapshot();
    let d = &snap.design;
    // The inout port is an inout port, and its net is the net of the wire: named like the port.
    let (dir, net) = net_of_port(d, "io");
    assert_eq!(dir, craft_db::PortDir::Inout);
    let net = net.unwrap();
    assert_eq!(d.net_name(net), "io");
    // The pad pin, the driver output and the load input are on that net, and the load is
    // not tied to the constant of its placeholder.
    assert_eq!(net_of_pin(d, "u_pad", "B"), Some(net));
    assert_eq!(net_of_pin(d, "u_drv", "X"), Some(net));
    assert_eq!(net_of_pin(d, "u_load", "A"), Some(net));
    // The other pins of the cells stay as they were: `A` of the pad is not on the wire.
    assert_ne!(net_of_pin(d, "u_pad", "A"), Some(net));
}

#[test]
fn a_wire_that_no_port_names_is_a_net_of_its_own_name() {
    // `mid` has the inout `p` and the pad pin `B` on one wire, named like the port; `top` joins
    // its inout `pad` to the instance, so each module has one net and one port.
    let (w, _) = two_levels();
    let l = lowered(&w);
    let db = mapped(&l.bit);
    let snap = db.snapshot();
    let d = &snap.design;
    let (dir, net) = net_of_port(d, "p");
    assert_eq!(dir, craft_db::PortDir::Inout);
    assert_eq!(d.net_name(net.unwrap().raw()), "p");
    assert_eq!(net_of_pin(d, "u", "B"), net);
    let (dir, net) = net_of_port(d, "pad");
    assert_eq!(dir, craft_db::PortDir::Inout);
    assert_eq!(net_of_pin(d, "m", "p"), net);
}

/// The wires of every module by module name, each member as text: the names of the ports, cells
/// and instances and the pins and outputs they use, not the row numbers, which differ between a
/// Bit IR and the one read back from its netlist.
fn wire_keys(
    ir: &craft_bit::BitIr,
) -> std::collections::BTreeMap<String, Vec<(String, Vec<String>)>> {
    use craft_bit::{NodeKind, WireMember};
    let port = |p: craft_bit::BPortId| {
        let i = ir.port_info(p);
        format!("{}[{}]", ir.str(i.name), i.bit)
    };
    ir.modules()
        .into_iter()
        .map(|m| {
            let wires = ir
                .wires_of(m)
                .into_iter()
                .map(|w| {
                    let members = w
                        .members
                        .iter()
                        .map(|mem| match *mem {
                            WireMember::Port(p) => format!("port {}", port(p)),
                            WireMember::CellPin { cell, pin } => {
                                format!("cellpin {} {pin}", ir.str(ir.cell_name(cell)))
                            }
                            WireMember::InstPin { inst, port: p } => {
                                format!("instpin {} {}", ir.str(ir.inst_name(inst)), port(p))
                            }
                            WireMember::Load { cell, input } => {
                                format!("load {} {input}", ir.str(ir.cell_name(cell)))
                            }
                            WireMember::Drive(n) => {
                                let [row, k] = ir.fanins(n).map(craft_bit::Lit::raw);
                                if ir.node_kind(n) == NodeKind::CellOut {
                                    let c = craft_bit::CellId::new(row);
                                    format!("drive {} {k}", ir.str(ir.cell_name(c)))
                                } else {
                                    let i = craft_bit::BInstId::new(row);
                                    format!("drive {} {k}", ir.str(ir.inst_name(i)))
                                }
                            }
                        })
                        .collect();
                    (w.name.to_owned(), members)
                })
                .collect();
            (ir.module_name(m).to_owned(), wires)
        })
        .collect()
}

#[test]
fn the_wires_of_the_netlist_are_read_back_as_the_wires_that_were_written() {
    for (w, _) in [pads(), two_levels()] {
        let l = lowered(&w);
        let db = mapped(&l.bit);
        let snap = db.snapshot();
        let d = &snap.design;
        let (back, _) =
            sc_synth::import(d, d.top.unwrap(), false).unwrap_or_else(|e| panic!("{e:#?}"));
        let want = wire_keys(&l.bit);
        assert!(want.values().any(|w| !w.is_empty()));
        assert_eq!(wire_keys(&back), want);
        // The ports agree too: the inout port bits of every module.
        for m in l.bit.modules() {
            let name = l.bit.module_name(m);
            let bm = back
                .modules()
                .into_iter()
                .find(|b| back.module_name(*b) == name)
                .unwrap();
            assert_eq!(back.inouts_of(bm).len(), l.bit.inouts_of(m).len(), "{name}");
        }
        let report = craft_bit::verify_with(&back, &DpRegionTable::default(), Some(libs()));
        assert!(report.diags.is_empty(), "{:#?}", report.diags);
    }
}

#[test]
fn the_verilog_of_a_pad_wire_declares_the_port_once_and_binds_every_pin_to_it() {
    let (w, _) = pads();
    let l = lowered(&w);
    let db = mapped(&l.bit);
    let snap = db.snapshot();
    let text = sc_io::verilog::write(&snap.design).unwrap();
    // The port is an `inout` port and the net of the wire is the port: no `wire io;`.
    assert!(text.contains("inout io;"), "{text}");
    assert!(!text.contains("wire io;"), "{text}");
    for bind in [".B(io)", ".X(io)", ".A(io)"] {
        assert!(text.contains(bind), "{bind} in\n{text}");
    }
}

#[test]
fn an_inout_port_of_one_bit_with_a_range_keeps_its_bit_to_the_netlist() {
    let (mut w, top) = pads();
    w.set_inout_vector(top, 0).unwrap();
    let l = lowered(&w);
    // The Bit IR port bit has the mark.
    let bt = bit_module(&l, &w, "top");
    let port = l.bit.inouts_of(bt)[0];
    assert!(l.bit.port_info(port).vector);
    let db = mapped(&l.bit);
    let text = sc_io::verilog::write(&db.snapshot().design).unwrap();
    assert!(text.contains("inout [0:0] io;"), "{text}");
    // The pins are on the net of the port bit, which the netlist names `io[0]`.
    assert!(text.contains("= io[0];"), "{text}");
    // Without the mark the port is the scalar `io`.
    let (w, _) = pads();
    let text = sc_io::verilog::write(&mapped(&lowered(&w).bit).snapshot().design).unwrap();
    assert!(
        text.contains("inout io;") && !text.contains("io[0]"),
        "{text}"
    );
}

// ----- the cost of the wires: one index for each module, no loop over the members for each member

/// `top` has `n` inout ports and, for each, a pad cell whose pad pin is on it.
fn many_pads(n: u32) -> (WordIr, WModuleId) {
    let mut ir = WordIr::new();
    let c = cell(&mut ir, "B");
    let top = ir.add_module("top").unwrap();
    let a = input(&mut ir, top, "a");
    for k in 0..n {
        let name = format!("io{k}");
        ir.add_inout(top, &name, 1).unwrap();
        let p = inst(&mut ir, top, c, &format!("u{k}"), a);
        ir.add_attach(
            top,
            &name,
            &[
                mem(MemberOf::Port { port: k }),
                mem(MemberOf::Pin { inst: p, pin: 0 }),
            ],
        )
        .unwrap();
    }
    (ir, top)
}

/// `leaf` has an inout of `n` bits that nothing uses; `top` passes an inout of `n` bits to it.
fn wide_pass_through(n: u32) -> (WordIr, WModuleId) {
    let wide = |of| craft_word::Member { of, lo: 0, hi: n };
    let mut ir = WordIr::new();
    let leaf = ir.add_module("leaf").unwrap();
    ir.add_inout(leaf, "p", n).unwrap();
    ir.add_attach(leaf, "p", &[wide(MemberOf::Port { port: 0 })])
        .unwrap();
    let top = ir.add_module("top").unwrap();
    ir.add_inout(top, "io", n).unwrap();
    let u = ir
        .add_op(
            top,
            OpSpec::Inst {
                callee: leaf,
                name: "u",
                args: &[],
            },
            None,
            None,
        )
        .unwrap();
    ir.add_attach(
        top,
        "io",
        &[
            wide(MemberOf::Port { port: 0 }),
            wide(MemberOf::Pin { inst: u, pin: 0 }),
        ],
    )
    .unwrap();
    (ir, top)
}

/// The rows that the wire passes looked at while `f` ran with the counters it is given (the
/// probes of the Bit IR, which the passes feed with every scan of a list for one member): the
/// work, which does not depend on the load of the machine.
fn work<T>(f: impl FnOnce(&craft_bit::Probes) -> T) -> (u64, T) {
    let probes = craft_bit::Probes::counting();
    let out = f(&probes);
    (probes.rows.get(), out)
}

/// The options of the lowering with the counters `p`.
fn counted(p: &craft_bit::Probes) -> LowerOpts {
    LowerOpts {
        probes: p.clone(),
        ..LowerOpts::default()
    }
}

/// The work at `n` and at `2n` bits: at most `per_bit` rows for each bit, and not more than
/// 2.2 times for twice the bits (a quadratic pass gives 4 times).
fn assert_linear(what: &str, n: u32, per_bit: u64, run: impl Fn(u32) -> u64) {
    let (small, big) = (run(n), run(2 * n));
    let n = u64::from(n);
    assert!(small > 0, "{what}: the pass counted no work");
    assert!(
        small <= per_bit * n && big <= per_bit * 2 * n,
        "{what}: {small} rows for {n} bits, {big} for {}",
        2 * n
    );
    assert!(
        big * 10 <= small * 22,
        "{what}: {small} rows for {n} bits but {big} for {}",
        2 * n
    );
}

#[test]
fn lowering_the_pins_of_a_wide_inout_costs_the_bits_not_their_square() {
    assert_linear("lower", 5_000, 4, |n| {
        let (w, _) = wide_pass_through(n);
        let (rows, l) = work(|p| lower(&w, libs(), match_lib(), &counted(p)).unwrap());
        assert!(l.bit.modules().len() >= 2);
        rows
    });
}

#[test]
fn lowering_many_pad_wires_costs_the_wires_not_their_square() {
    assert_linear("lower", 5_000, 4, |n| {
        let (w, _) = many_pads(n);
        work(|p| lower(&w, libs(), match_lib(), &counted(p)).unwrap()).0
    });
}

#[test]
fn mapping_many_pad_wires_costs_the_wires_not_their_square() {
    assert_linear("map", 5_000, 40, |n| {
        let (w, _) = many_pads(n);
        let mut l = lower(&w, libs(), match_lib(), &LowerOpts::default()).unwrap();
        work(|p| {
            l.bit.set_probes(p.clone());
            mapped(&l.bit)
        })
        .0
    });
}

#[test]
fn reading_many_pad_wires_back_costs_the_wires_not_their_square() {
    assert_linear("import", 5_000, 8, |n| {
        let (w, _) = many_pads(n);
        let l = lower(&w, libs(), match_lib(), &LowerOpts::default()).unwrap();
        let db = mapped(&l.bit);
        let snap = db.snapshot();
        let d = &snap.design;
        let (rows, (back, _)) =
            work(|p| sc_synth::import_counted(d, d.top.unwrap(), false, p.clone()).unwrap());
        assert_eq!(back.wires_of(back.modules()[0]).len(), n as usize);
        rows
    });
}
