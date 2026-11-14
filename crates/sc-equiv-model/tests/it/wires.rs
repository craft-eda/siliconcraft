//! Tests of the structural check of the wires: flattening through the modules and comparing the
//! sets of leaves. The models have no logic; only instances and wires matter.

#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::assert_is_empty,
    clippy::disallowed_methods,
    reason = "test code: a failed unwrap is the failure; the cost test bounds the wall time"
)]

use std::collections::BTreeMap;

use sc_equiv_model::codes::{EQV0350, EQV0351, EQV0352};
use sc_equiv_model::ir::{
    CellTarget, Inst, InstTarget, Model, Module, ModuleId, Wire, WireMember as M,
};
use sc_equiv_model::wires::{LeafRole, compare, flat_wires};

fn module(name: &str, insts: Vec<Inst>) -> Module {
    Module {
        name: name.to_owned(),
        ports: Vec::new(),
        sigs: Vec::new(),
        nodes: Vec::new(),
        regs: Vec::new(),
        latches: Vec::new(),
        clock_gates: Vec::new(),
        insts,
    }
}

fn cell(name: &str, cell: &str) -> Inst {
    Inst {
        name: name.to_owned(),
        target: InstTarget::Cell(CellTarget::new(cell)),
        conns: Vec::new(),
    }
}

fn sub(name: &str, m: u32) -> Inst {
    Inst {
        name: name.to_owned(),
        target: InstTarget::Module(ModuleId(m)),
        conns: Vec::new(),
    }
}

fn port(name: &str) -> M {
    M::Port {
        name: name.to_owned(),
        bit: 0,
    }
}

fn pin(inst: u32, p: &str) -> M {
    M::Pin {
        inst,
        pin: p.to_owned(),
        bit: 0,
    }
}

fn drive(inst: u32, p: &str) -> M {
    M::Drive {
        inst,
        pin: p.to_owned(),
        bit: 0,
    }
}

fn load(inst: u32, p: &str) -> M {
    M::Load {
        inst,
        pin: p.to_owned(),
        bit: 0,
    }
}

fn model(modules: Vec<Module>, wires: Vec<(u32, Vec<Vec<M>>)>) -> Model {
    Model {
        modules,
        top: ModuleId(0),
        side_conditions: Vec::new(),
        wires: wires
            .into_iter()
            .map(|(k, ws)| (k, ws.into_iter().map(|members| Wire { members }).collect()))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// A pad: the top port `p` goes through the module `ring` (module 1, port `a`) to the cell pin
/// `pad.PAD`; the cell output `pad.C` is read inside `ring` by the cell `buf`.
fn pads(pad_pin: &str) -> Model {
    model(
        vec![
            module("top", vec![sub("ring", 1)]),
            module("ring", vec![cell("pad", "PAD"), cell("buf", "BUF")]),
        ],
        vec![
            (0, vec![vec![port("p"), pin(0, "a")]]),
            (
                1,
                vec![vec![
                    port("a"),
                    pin(0, pad_pin),
                    drive(0, "C"),
                    load(1, "A"),
                ]],
            ),
        ],
    )
}

#[test]
fn a_wire_flattens_through_the_module_to_its_leaves() {
    let w = flat_wires(&pads("PAD")).unwrap();
    assert_eq!(w.len(), 1);
    let roles: Vec<(Vec<String>, String, LeafRole)> = w[0]
        .iter()
        .map(|l| (l.path.clone(), l.pin.clone(), l.role))
        .collect();
    assert_eq!(
        roles,
        vec![
            (Vec::new(), "p".to_owned(), LeafRole::Top),
            (
                vec!["ring".to_owned(), "buf".to_owned()],
                "A".to_owned(),
                LeafRole::Load
            ),
            (
                vec!["ring".to_owned(), "pad".to_owned()],
                "C".to_owned(),
                LeafRole::Drive
            ),
            (
                vec!["ring".to_owned(), "pad".to_owned()],
                "PAD".to_owned(),
                LeafRole::Pin
            ),
        ]
    );
}

#[test]
fn equal_wires_with_other_signal_names_agree() {
    // The same wire with the members in another order and an extra module level.
    let other = model(
        vec![
            module("top", vec![sub("ring", 1)]),
            module("ring", vec![cell("pad", "PAD"), cell("buf", "BUF")]),
        ],
        vec![
            (0, vec![vec![pin(0, "a"), port("p")]]),
            (
                1,
                vec![vec![load(1, "A"), drive(0, "C"), pin(0, "PAD"), port("a")]],
            ),
        ],
    );
    let c = compare(&pads("PAD"), &other).unwrap();
    assert_eq!((c.wires, c.leaves), (1, 4));
}

#[test]
fn a_swapped_pad_pin_is_a_difference_naming_the_leaves() {
    let e = compare(&pads("PAD"), &pads("PAD2")).unwrap_err();
    assert_eq!(*e.code(), EQV0350);
    assert_eq!(
        e.message,
        "the wire of `p[0] (inout port of the top)` differs: gold has ring/pad.PAD[0] (inout pin) \
         that impl has not; impl has ring/pad.PAD2[0] (inout pin) that gold has not"
    );
}

#[test]
fn a_wire_missing_on_one_side_is_a_difference() {
    let none = model(
        vec![
            module("top", vec![sub("ring", 1)]),
            module("ring", vec![cell("pad", "PAD"), cell("buf", "BUF")]),
        ],
        vec![],
    );
    let e = compare(&pads("PAD"), &none).unwrap_err();
    assert_eq!(*e.code(), EQV0350);
    assert!(
        e.message.contains("impl has none that gold has not"),
        "{}",
        e.message
    );
    let e = compare(&none, &pads("PAD")).unwrap_err();
    assert!(
        e.message.contains("gold has none that impl has not"),
        "{}",
        e.message
    );
}

#[test]
fn a_load_moved_to_another_instance_is_a_difference() {
    let mut other = pads("PAD");
    other.wires.get_mut(&1).unwrap()[0].members[3] = load(0, "A");
    let e = compare(&pads("PAD"), &other).unwrap_err();
    assert_eq!(*e.code(), EQV0350);
    assert!(e.message.contains("ring/buf.A[0] (load)"), "{}", e.message);
    assert!(e.message.contains("ring/pad.A[0] (load)"), "{}", e.message);
}

#[test]
fn two_instances_of_a_module_make_two_wires() {
    // The module `ring` is instantiated twice: each instance has its own pad wire.
    let m = model(
        vec![
            module("top", vec![sub("r0", 1), sub("r1", 1)]),
            module("ring", vec![cell("pad", "PAD")]),
        ],
        vec![
            (
                0,
                vec![vec![port("p0"), pin(0, "a")], vec![port("p1"), pin(1, "a")]],
            ),
            (1, vec![vec![port("a"), pin(0, "PAD")]]),
        ],
    );
    let w = flat_wires(&m).unwrap();
    assert_eq!(w.len(), 2);
    assert_eq!(w[0].len(), 2);
    assert_eq!(w[0][1].path, vec!["r0".to_owned(), "pad".to_owned()]);
    assert_eq!(w[1][1].path, vec!["r1".to_owned(), "pad".to_owned()]);
}

#[test]
fn a_wire_that_names_a_missing_instance_is_malformed() {
    let m = model(
        vec![module("top", vec![])],
        vec![(0, vec![vec![port("p"), pin(3, "PAD")]])],
    );
    let e = flat_wires(&m).unwrap_err();
    assert_eq!(*e.code(), EQV0351);
    assert!(e.message.contains("module `top`"), "{}", e.message);
    let m = model(vec![module("top", vec![])], vec![(0, vec![vec![]])]);
    assert_eq!(*flat_wires(&m).unwrap_err().code(), EQV0351);
}

#[test]
fn a_load_on_a_module_instance_is_malformed() {
    let m = model(
        vec![module("top", vec![sub("s", 1)]), module("s", vec![])],
        vec![(0, vec![vec![port("p"), load(0, "a")]])],
    );
    assert_eq!(*flat_wires(&m).unwrap_err().code(), EQV0351);
}

#[test]
fn a_module_with_no_wire_below_it_is_not_entered() {
    // Module 1 is instantiated but has an out-of-range child: it would fail if entered.
    let m = model(
        vec![
            module("top", vec![sub("s", 1)]),
            module("s", vec![cell("c", "X")]),
        ],
        vec![],
    );
    assert!(flat_wires(&m).unwrap().is_empty());
}

#[test]
fn two_parents_of_the_same_module_keep_their_children_apart() {
    // `top` has two `mid`, each has one `ring` at the same position, each ring has a pad: the
    // two pads are two leaves with their own paths, not one.
    let m = model(
        vec![
            module("top", vec![sub("m0", 1), sub("m1", 1)]),
            module("mid", vec![sub("ring", 2)]),
            module("ring", vec![cell("pad", "PAD")]),
        ],
        vec![
            (
                0,
                vec![vec![port("p0"), pin(0, "a")], vec![port("p1"), pin(1, "a")]],
            ),
            (1, vec![vec![port("a"), pin(0, "a")]]),
            (2, vec![vec![port("a"), pin(0, "PAD")]]),
        ],
    );
    let w = flat_wires(&m).unwrap();
    assert_eq!(w.len(), 2);
    let paths: Vec<Vec<String>> = w.iter().map(|g| g[1].path.clone()).collect();
    assert_eq!(
        paths,
        vec![
            vec!["m0".to_owned(), "ring".to_owned(), "pad".to_owned()],
            vec!["m1".to_owned(), "ring".to_owned(), "pad".to_owned()],
        ]
    );
}

#[test]
fn the_difference_is_found_from_either_side_with_the_same_leaves_named() {
    // The same difference with the sides swapped: the first wire in sort order is the other
    // side's, and the message names each leaf under the side that has it.
    let e = compare(&pads("PAD2"), &pads("PAD")).unwrap_err();
    assert_eq!(*e.code(), EQV0350);
    assert_eq!(
        e.message,
        "the wire of `p[0] (inout port of the top)` differs: gold has ring/pad.PAD2[0] (inout pin) \
         that impl has not; impl has ring/pad.PAD[0] (inout pin) that gold has not"
    );
}

#[test]
fn the_role_of_a_leaf_is_part_of_the_wire() {
    // The same pin as a load on one side and as an inout pin on the other.
    let mut other = pads("PAD");
    other.wires.get_mut(&1).unwrap()[0].members[3] = pin(1, "A");
    let e = compare(&pads("PAD"), &other).unwrap_err();
    assert_eq!(*e.code(), EQV0350);
    assert!(
        e.message.contains("ring/buf.A[0] (load)")
            && e.message.contains("ring/buf.A[0] (inout pin)"),
        "{}",
        e.message
    );
}

/// A chain of `depth` modules, each with one instance of the next and a bus of `width` bits
/// that goes through all of them to a pad cell at the end.
fn bus_chain(depth: u32, width: u32) -> Model {
    let mut modules = Vec::new();
    let mut wires = Vec::new();
    for d in 0..depth {
        modules.push(module(&format!("m{d}"), vec![sub("next", d + 1)]));
        wires.push((
            d,
            (0..width)
                .map(|k| {
                    vec![
                        M::Port {
                            name: "a".into(),
                            bit: k,
                        },
                        M::Pin {
                            inst: 0,
                            pin: "a".into(),
                            bit: k,
                        },
                    ]
                })
                .collect::<Vec<_>>(),
        ));
    }
    modules.push(module("leaf", vec![cell("pad", "PAD")]));
    wires.push((
        depth,
        (0..width)
            .map(|k| {
                vec![
                    M::Port {
                        name: "a".into(),
                        bit: k,
                    },
                    M::Pin {
                        inst: 0,
                        pin: "PAD".into(),
                        bit: k,
                    },
                ]
            })
            .collect::<Vec<_>>(),
    ));
    model(modules, wires)
}

#[test]
fn each_occurrence_is_walked_once_whatever_the_width_and_the_depth() {
    // A walk of a child for each bit of the bus costs width^depth: this is 16^7 visits.
    let m = bus_chain(7, 16);
    let start = std::time::Instant::now();
    let w = flat_wires(&m).unwrap();
    assert_eq!(w.len(), 16);
    assert!(w.iter().all(|g| g.len() == 2));
    assert!(
        start.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn a_callee_below_its_caller_in_the_list_is_found_live() {
    // Module 0 is the top and instantiates module 2 before module 1; the wire is in module 1.
    let m = model(
        vec![
            module("top", vec![sub("x", 2)]),
            module("leaf", vec![cell("pad", "PAD")]),
            module("mid", vec![sub("y", 1)]),
        ],
        vec![
            (1, vec![vec![port("a"), pin(0, "PAD")]]),
            (2, vec![vec![port("a"), pin(0, "a")]]),
            (0, vec![vec![port("p"), pin(0, "a")]]),
        ],
    );
    let w = flat_wires(&m).unwrap();
    assert_eq!(w.len(), 1);
    assert_eq!(w[0].len(), 2);
}

#[test]
fn two_drivers_that_a_parent_joins_are_refused_by_the_check() {
    // `top` joins the wire of two instances of `child`, each with a driver cell.
    let m = model(
        vec![
            module("top", vec![sub("a", 1), sub("b", 1)]),
            module("child", vec![cell("d", "DRV")]),
        ],
        vec![
            (0, vec![vec![port("io"), pin(0, "p"), pin(1, "p")]]),
            (1, vec![vec![port("p"), drive(0, "o")]]),
        ],
    );
    let e = compare(&m, &m).unwrap_err();
    assert_eq!(*e.code(), EQV0352, "{e:?}");
    assert_eq!(
        e.message,
        "a wire of the gold design has 2 drivers: a/d.o[0] (driver), b/d.o[0] (driver)"
    );
    let e = compare(&pads("PAD"), &m).unwrap_err();
    assert_eq!(*e.code(), EQV0352, "{e:?}");
    assert!(
        e.message
            .starts_with("a wire of the impl design has 2 drivers"),
        "{}",
        e.message
    );
}
