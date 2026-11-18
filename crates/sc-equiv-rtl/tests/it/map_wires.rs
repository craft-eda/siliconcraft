#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::pedantic,
    reason = "tests"
)]

//! The wires of the gold RTL: the `inout` ports and the `inout` pins of library cells on the
//! recorded worker output (`tests/ast/wires_*.json`, from `tests/rtl/wires_*.sv`).

use std::path::PathBuf;

use sc_api::diag::Diagnostic;
use sc_equiv_model::cells::{CellInfo, CellLib};
use sc_equiv_model::ir::{Dir, Model, WireMember as M};
use sc_equiv_model::rules::Rules;
use sc_equiv_model::verify::verify;
use sc_equiv_rtl::json::read;

fn map(name: &str) -> Result<Model, Vec<Diagnostic>> {
    let p = PathBuf::from(crate::manifest_dir())
        .join("tests/ast")
        .join(format!("{name}.json"));
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    augment(&mut v);
    let (ast, _) = read(&serde_json::to_vec(&v).unwrap()).unwrap();
    sc_equiv_rtl::map::map(&ast, name, Some(&lib()), &Rules::exact())
}

fn augment(v: &mut serde_json::Value) {
    use serde_json::Value as J;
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

fn pin(n: &str, d: Dir) -> (String, Dir) {
    (n.to_owned(), d)
}

fn cell(name: &str, pins: Vec<(String, Dir)>, inouts: &[&str]) -> CellInfo {
    CellInfo {
        name: name.to_owned(),
        pins,
        inouts: inouts.iter().map(|s| (*s).to_owned()).collect(),
        clock_gate: None,
    }
}

fn lib() -> CellLib {
    CellLib::from_cells(vec![
        cell("PADC", vec![pin("I", Dir::In)], &["PAD"]),
        cell("DRVC", vec![pin("O", Dir::Out)], &[]),
        cell("LOADC", vec![pin("A", Dir::In), pin("Y", Dir::Out)], &[]),
        cell("TWOC", vec![pin("A", Dir::In), pin("Y", Dir::Out)], &[]),
    ])
}

fn code_of(r: Result<Model, Vec<Diagnostic>>) -> (String, String) {
    let d = r.expect_err("a refusal");
    (d[0].code().as_str().to_owned(), d[0].message.clone())
}

#[test]
fn the_pad_ring_has_one_wire_for_each_bit_with_ports_pins_driver_and_load() {
    let m = map("wires_pads").unwrap_or_else(|d| panic!("{d:?}"));
    verify(&m).unwrap_or_else(|d| panic!("{d:?}"));
    let ring = m
        .modules
        .iter()
        .position(|x| x.name == "wires_pads_ring")
        .unwrap();
    let top = m
        .modules
        .iter()
        .position(|x| x.name == "wires_pads")
        .unwrap();
    let r = &m.modules[ring];
    let at = |n: &str| {
        u32::try_from(r.insts.iter().position(|i| i.name.as_flat() == n).unwrap()).unwrap()
    };
    let w = &m.wires[&u32::try_from(ring).unwrap()];
    assert_eq!(w.len(), 2);
    let mut b0 = w[0].members.clone();
    b0.sort();
    let mut want0 = vec![
        M::Port {
            name: "a".into(),
            bit: 0,
        },
        M::Pin {
            inst: at("pad0"),
            pin: "PAD".into(),
            bit: 0,
        },
        M::Drive {
            inst: at("drv"),
            pin: "O".into(),
            bit: 0,
        },
        M::Load {
            inst: at("ld0"),
            pin: "A".into(),
            bit: 0,
        },
    ];
    want0.sort();
    assert_eq!(b0, want0);
    let mut b1 = w[1].members.clone();
    b1.sort();
    let mut want1 = vec![
        M::Port {
            name: "a".into(),
            bit: 1,
        },
        M::Pin {
            inst: at("pad1"),
            pin: "PAD".into(),
            bit: 0,
        },
        M::Load {
            inst: at("ld1"),
            pin: "A".into(),
            bit: 0,
        },
    ];
    want1.sort();
    assert_eq!(b1, want1);
    // The top: the two bits of `p` go to the instance `r`, and `spare` is a wire of its own.
    let t = &m.wires[&u32::try_from(top).unwrap()];
    assert_eq!(t.len(), 3);
    assert!(t.iter().any(|w| w.members.len() == 1
        && w.members[0]
            == M::Port {
                name: "spare".into(),
                bit: 0
            }));
    // The load is cut, the driver stays a connection, the inout pin is none.
    let conns = |n: &str| -> Vec<String> {
        r.insts
            .iter()
            .find(|i| i.name.as_flat() == n)
            .unwrap()
            .conns
            .iter()
            .map(|c| c.port.clone())
            .collect()
    };
    assert_eq!(conns("ld0"), vec!["Y".to_owned()]);
    assert_eq!(conns("ld1"), vec!["Y".to_owned()]);
    assert_eq!(conns("drv"), vec!["O".to_owned()]);
    assert_eq!(conns("pad0"), vec!["I".to_owned()]);
    // An inout port is no port of the model.
    assert!(r.ports.iter().all(|p| p.name.to_string() != "a"));
}

#[test]
fn logic_on_an_inout_port_is_eqv0197() {
    let (code, msg) = code_of(map("wires_logic"));
    assert_eq!(code, "EQV0197");
    assert!(msg.contains("`p` is an inout port"), "{msg}");
}

#[test]
fn a_load_pin_with_wire_and_logic_bits_is_eqv0198() {
    let (code, msg) = code_of(map("wires_mixed"));
    assert_eq!(code, "EQV0198");
    assert!(msg.contains("instance `two` of `TWOC`, pin `A`"), "{msg}");
    assert!(
        msg.contains("takes bits of inout ports and other bits"),
        "{msg}"
    );
}

#[test]
fn an_inout_pin_on_a_local_net_is_eqv0198() {
    let (code, msg) = code_of(map("wires_local"));
    assert_eq!(code, "EQV0198");
    assert!(msg.contains("instance `pad` of `PADC`, pin `PAD`"), "{msg}");
}
