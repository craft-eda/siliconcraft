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
use sc_equiv_model::cells::{CellInfo, CellLib, GatePins};
use sc_equiv_model::ir::{Bit4, Dir, InstTarget, Model, Op};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::codes::{EQV0115, EQV0116, EQV0148, EQV0149, EQV0150};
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
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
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
    // The instance keeps its name and the enable pin; the clock and gated clock pins are the
    // gate's.
    assert_eq!(t.insts.len(), 1);
    let i = &t.insts[0];
    assert_eq!(i.name, "g0");
    assert!(matches!(&i.target, InstTarget::Cell(c) if &*c.name == "sky130_fd_sc_hd__dlclkp_1"));
    let pins: Vec<(&str, Dir)> = i.conns.iter().map(|c| (c.port.as_str(), c.dir)).collect();
    assert_eq!(pins, [("GATE", Dir::In)]);
    assert_eq!(i.conns[0].sig, g.en);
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
