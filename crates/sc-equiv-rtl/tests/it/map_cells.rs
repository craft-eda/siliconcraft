#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! Library cell instances on the recorded worker output (`tests/ast/cells_*.json`, written by
//! `cargo xtask equiv record` from `tests/rtl/cells_*.sv`).

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{BlackBoxEntry, CellInfo, CellLib, GatePins};
use sc_equiv_model::ir::{Bit4, Dir, Model, Op};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0115, EQV0116, EQV0148, EQV0149, EQV0150, EQV0195};
use sc_equiv_rtl::json::read;

type J = serde_json::Value;

fn augment(v: &mut J) {
    match v {
        J::Object(o) => {
            match o.get("kind").and_then(J::as_str) {
                Some("PredefinedIntegerType") => {
                    o.insert("isSigned".into(), J::Bool(true));
                }
                Some("Conversion") => {
                    o.insert("conversionKind".into(), J::from("Propagated"));
                }
                _ => {}
            }
            o.values_mut().for_each(augment);
        }
        J::Array(a) => a.iter_mut().for_each(augment),
        _ => {}
    }
}

fn bytes(name: &str) -> Vec<u8> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    let mut v: J = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    augment(&mut v);
    serde_json::to_vec(&v).unwrap()
}

fn map(name: &str, lib: Option<&CellLib>) -> Result<Model, Vec<Diagnostic>> {
    let (ast, _) = read(&bytes(name)).unwrap();
    sc_equiv_rtl::map::map(&ast, name, lib, &Rules::exact())
}

fn pin(n: &str, d: Dir) -> (String, Dir) {
    (n.to_owned(), d)
}

fn lib() -> CellLib {
    CellLib::from_cells(vec![
        CellInfo {
            name: "sky130_fd_sc_hd__dlclkp_1".to_owned(),
            pins: vec![
                pin("CLK", Dir::In),
                pin("GATE", Dir::In),
                pin("GCLK", Dir::Out),
            ],
            inouts: Vec::new(),
            clock_gate: Some(GatePins {
                clock: "CLK".to_owned(),
                enable: "GATE".to_owned(),
                test: None,
                out: "GCLK".to_owned(),
            }),
        },
        CellInfo {
            name: "sky130_fd_sc_hd__inv_1".to_owned(),
            pins: vec![pin("A", Dir::In), pin("Y", Dir::Out)],
            inouts: Vec::new(),
            clock_gate: None,
        },
    ])
}

fn only(d: Vec<Diagnostic>) -> Diagnostic {
    assert_eq!(d.len(), 1, "{d:?}");
    d.into_iter().next().unwrap()
}

#[test]
fn rtl_clock_gate_cell_becomes_enable() {
    let m = map("cells_gate", Some(&lib())).unwrap_or_else(|d| panic!("{d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{d:?}"));
    let t = &m.modules[m.top.index()];
    assert_eq!(t.clock_gates.len(), 1);
    let g = &t.clock_gates[0];
    // No test pin: the test enable is the constant 0.
    let te = t
        .nodes
        .iter()
        .find(|n| n.out == g.te)
        .expect("a node makes the test enable");
    match &te.op {
        Op::Const(b) => assert_eq!(b.bits(), &[Bit4::Zero]),
        other => panic!("{other:?}"),
    }
    // The enable is the gate's; the cell has no output pin besides the gated clock, so no
    // cell instance stays.
    let en = t
        .ports
        .iter()
        .find(|p| p.name.to_string() == "en")
        .unwrap()
        .sig;
    assert_eq!(g.en, en);
    assert!(t.insts.is_empty(), "{:?}", t.insts);
}

#[test]
fn plain_cell_takes_directions_from_liberty() {
    let m = map("cells_inv", Some(&lib())).unwrap_or_else(|d| panic!("{d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{d:?}"));
    let t = &m.modules[m.top.index()];
    assert!(t.clock_gates.is_empty());
    let pins: Vec<(&str, Dir)> = t.insts[0]
        .conns
        .iter()
        .map(|c| (c.port.as_str(), c.dir))
        .collect();
    assert_eq!(pins, [("A", Dir::In), ("Y", Dir::Out)]);
}

#[test]
fn library_cell_without_liberty_is_eqv0115() {
    let d = only(map("cells_inv", None).unwrap_err());
    assert_eq!(*d.code(), EQV0115);
    assert!(
        d.message.contains("sky130_fd_sc_hd__inv_1"),
        "{}",
        d.message
    );
    let d = only(map("cells_inv", Some(&CellLib::default())).unwrap_err());
    assert_eq!(*d.code(), EQV0115);
}

#[test]
fn unknown_module_not_in_liberty_is_eqv0116() {
    let only_gate = CellLib::from_cells(vec![
        lib().get("sky130_fd_sc_hd__dlclkp_1").unwrap().clone(),
    ]);
    let d = only(map("cells_inv", Some(&only_gate)).unwrap_err());
    assert_eq!(*d.code(), EQV0116);
    assert!(
        d.message.contains("sky130_fd_sc_hd__inv_1"),
        "{}",
        d.message
    );
}

#[test]
fn pin_the_library_lacks_is_eqv0147() {
    let l = CellLib::from_cells(vec![CellInfo {
        name: "sky130_fd_sc_hd__inv_1".to_owned(),
        pins: vec![pin("A", Dir::In)],
        inouts: Vec::new(),
        clock_gate: None,
    }]);
    let d = only(map("cells_inv", Some(&l)).unwrap_err());
    assert_eq!(*d.code(), EQV0148);
    assert!(d.message.contains("`Y`"), "{}", d.message);
}

#[test]
fn gate_without_enable_connection_is_eqv0148() {
    // The library's enable pin is not the one the instance binds.
    let mut cells = lib().cells().to_vec();
    let g = cells[0].clock_gate.as_mut().unwrap();
    g.enable = "OTHER".to_owned();
    cells[0].pins.push(pin("OTHER", Dir::In));
    let d = only(map("cells_gate", Some(&CellLib::from_cells(cells))).unwrap_err());
    assert_eq!(*d.code(), EQV0149);
    assert!(d.message.contains("`OTHER`"), "{}", d.message);
}

#[test]
fn pin_connected_twice_is_eqv0149() {
    for case in ["cells_dup", "cells_gate_dup"] {
        let d = only(map(case, Some(&lib())).unwrap_err());
        assert_eq!(*d.code(), EQV0150, "{case}");
        let pin = if case == "cells_dup" { "`A`" } else { "`CLK`" };
        assert!(d.message.contains(pin), "{}", d.message);
        assert!(d.message.contains("more than once"), "{}", d.message);
    }
}

fn mem_lib(entries: Vec<BlackBoxEntry>) -> CellLib {
    let cell = |name: &str| CellInfo {
        name: name.to_owned(),
        pins: vec![
            pin("clk", Dir::In),
            pin("en", Dir::In),
            pin("d", Dir::In),
            pin("q", Dir::Out),
        ],
        inouts: Vec::new(),
        clock_gate: None,
    };
    CellLib::from_cells(vec![cell("MEM8"), cell("MEM4")]).with_black_boxes(entries)
}

fn mem_entry(n: &str, cell: &str) -> BlackBoxEntry {
    BlackBoxEntry {
        module: "net_bbmem_ram".to_owned(),
        parameters: vec![("N".to_owned(), n.to_owned())],
        ignore: vec!["Sim".to_owned()],
        cell: cell.to_owned(),
    }
}

/// The entries of `net_bbmem`: the memory of 8 bits is `MEM8`, that of 4 bits `MEM4`.
fn mem_entries() -> Vec<BlackBoxEntry> {
    vec![mem_entry("32'd8", "MEM8"), mem_entry("32'd4", "MEM4")]
}

#[test]
fn a_black_box_of_the_gold_rtl_is_its_cell() {
    let m = map("net_bbmem", Some(&mem_lib(mem_entries()))).unwrap_or_else(|d| panic!("{d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{d:?}"));
    let t = &m.modules[m.top.index()];
    let cells: Vec<(&str, &str)> = t
        .insts
        .iter()
        .map(|i| match &i.target {
            sc_equiv_model::ir::InstTarget::Cell(c) => (i.name.as_flat(), &*c.name),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(cells, [("wide", "MEM8"), ("narrow", "MEM4")]);
    // No module of the memory is mapped: the cells are in the top.
    assert_eq!(m.modules.len(), 1);
    for inst in &t.insts {
        let pins: Vec<&str> = inst.conns.iter().map(|c| c.port.as_str()).collect();
        assert_eq!(pins, ["clk", "en", "d", "q"], "{}", inst.name.as_flat());
    }
    // The input of `narrow` is the low half of `d_i`; the clock is the port itself.
    let d = t.insts[1].conns[2].sig;
    let node = t
        .nodes
        .iter()
        .find(|n| n.out == d)
        .expect("a node makes the slice");
    assert!(
        matches!(node.op, Op::Slice { lo: 0, width: 4 }),
        "{:?}",
        node.op
    );
    assert_eq!(t.insts[0].conns[0].sig, t.insts[1].conns[0].sig);
}

#[test]
fn a_black_box_instance_needs_exactly_one_entry() {
    let d = only(
        map(
            "net_bbmem",
            Some(&mem_lib(vec![mem_entry("32'd4", "MEM4")])),
        )
        .unwrap_err(),
    );
    assert_eq!(*d.code(), EQV0195);
    assert!(
        d.message.contains("instance `wide` of `net_bbmem_ram`"),
        "{}",
        d.message
    );
    assert!(d.message.contains("N=32'd8"), "{}", d.message);
    let twice = vec![
        mem_entry("32'd8", "MEM8"),
        mem_entry("32'd8", "MEM8"),
        mem_entry("32'd4", "MEM4"),
    ];
    let d = only(map("net_bbmem", Some(&mem_lib(twice))).unwrap_err());
    assert_eq!(*d.code(), EQV0195);
    assert!(
        d.message.contains("2 black-box entries match"),
        "{}",
        d.message
    );
}

/// The cell target of `MEM8` with its clock pin, as the run reads it from the Liberty file.
fn mem8_with_clock() -> sc_equiv_model::ir::CellTarget {
    let mut t = sc_equiv_model::ir::CellTarget::new("MEM8");
    t.clock_pins = std::sync::Arc::from(vec!["clk".to_owned()]);
    t
}

#[test]
fn a_library_cell_instance_of_the_rtl_has_the_clock_pins_of_the_library() {
    let lib = mem_lib(Vec::new()).with_targets([mem8_with_clock()]);
    let m = map("net_bbcell", Some(&lib)).unwrap_or_else(|d| panic!("{d:?}"));
    let t = &m.modules[m.top.index()];
    let sc_equiv_model::ir::InstTarget::Cell(c) = &t.insts[0].target else {
        panic!("{:?}", t.insts[0].target)
    };
    assert_eq!(&*c.clock_pins, ["clk".to_owned()]);
}

#[test]
fn a_black_box_inout_port_on_a_net_that_is_no_inout_port_is_refused() {
    let entry = BlackBoxEntry {
        module: "net_bbinout_ram".to_owned(),
        parameters: vec![("N".to_owned(), "32'd4".to_owned())],
        ignore: Vec::new(),
        cell: "MEM4".to_owned(),
    };
    let d = only(map("net_bbinout", Some(&mem_lib(vec![entry]))).unwrap_err());
    assert_eq!(*d.code(), sc_equiv_rtl::codes::EQV0198);
    assert!(
        d.message
            .contains("the connection takes bits of inout ports and other bits"),
        "{}",
        d.message
    );
}
