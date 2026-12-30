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

/// As [`map`], from the file as it is.
fn map_as_recorded(name: &str, lib: &CellLib) -> Result<Model, Vec<Diagnostic>> {
    let p = PathBuf::from(crate::manifest_dir()).join(format!("tests/ast/{name}.json"));
    let (ast, _) = read(&std::fs::read(p).unwrap()).unwrap();
    sc_equiv_rtl::map::map(&ast, name, Some(lib), &Rules::exact())
}

/// The parameters of the modules `net_bbtype_ram` as `elaborate` lists them in its error (`RTL0266`) for this file,
/// with the instances that have them.
const TYPES: [(&str, &str); 10] = [
    ("logic", "plain"),
    ("net_bbtype_pkg::cfg_t", "pkg twice"),
    ("net_bbtype.pair_t", "local_struct"),
    ("net_bbtype.own_t", "local_alias"),
    ("logic signed[0:3]", "up"),
    ("bit[0:0][3:0]", "two"),
    ("net_bbtype_pkg::cfg_t[0:0]", "of_struct"),
    ("byte unsigned", "builtin"),
    ("net_bbtype_pkg::e_t", "enumerated"),
    ("net_bbtype_pass.own_t", "u"),
];

fn type_entry(cfg: &str, cell: String) -> BlackBoxEntry {
    let of = |n: &str, v: &str| (n.to_owned(), v.to_owned());
    BlackBoxEntry {
        module: "net_bbtype_ram".to_owned(),
        parameters: vec![
            of("N", "32'd4"),
            of("cfg_t", cfg),
            of("data_t", "logic[3:0]"),
        ],
        ignore: Vec::new(),
        cell,
    }
}

fn type_lib(cells: usize, entries: Vec<BlackBoxEntry>) -> CellLib {
    let cell = |k: usize| CellInfo {
        name: format!("T{k}"),
        pins: vec![pin("cfg", Dir::In), pin("d", Dir::In), pin("q", Dir::Out)],
        inouts: Vec::new(),
        clock_gate: None,
    };
    CellLib::from_cells((0..cells).map(cell).collect()).with_black_boxes(entries)
}

/// A type parameter is a parameter that an entry lists, with the type as slang prints it.
#[test]
fn an_entry_lists_the_types_of_the_type_parameters() {
    let entries = || -> Vec<BlackBoxEntry> {
        let with = TYPES.iter().enumerate();
        with.map(|(k, (t, _))| type_entry(t, format!("T{k}")))
            .collect()
    };
    let m = map_as_recorded("net_bbtype", &type_lib(TYPES.len(), entries()))
        .unwrap_or_else(|d| panic!("{d:?}"));
    let mut got: Vec<(String, String)> = m
        .modules
        .iter()
        .flat_map(|t| &t.insts)
        .filter_map(|i| match &i.target {
            sc_equiv_model::ir::InstTarget::Cell(c) => {
                Some((i.name.as_flat().to_owned(), c.name.to_string()))
            }
            _ => None,
        })
        .collect();
    got.sort();
    let mut want: Vec<(String, String)> = (TYPES.iter().enumerate())
        .flat_map(|(k, (_, insts))| {
            insts
                .split(' ')
                .map(move |i| (i.to_owned(), format!("T{k}")))
        })
        .collect();
    want.sort();
    assert_eq!(got, want);
    // Another type, and an entry that leaves the type parameters out, match nothing.
    for change in [0, 1] {
        let mut wrong = entries();
        if change == 0 {
            wrong[0].parameters[1].1 = "bit".to_owned();
        } else {
            wrong[0].parameters.truncate(1);
        }
        let d = only(map_as_recorded("net_bbtype", &type_lib(TYPES.len(), wrong)).unwrap_err());
        assert_eq!(*d.code(), EQV0195);
        assert!(
            d.message.contains(
                "instance `plain` of `net_bbtype_ram`: black-box entries name the module, but none \
                 matches its parameters: N=32'd4, cfg_t=logic, data_t=logic[3:0]"
            ),
            "{}",
            d.message
        );
    }
}

/// The mapping does not write the text of a type without a name, so no entry can list it.
#[test]
fn a_type_without_a_name_matches_only_an_entry_that_ignores_it() {
    let entry = |parameters: Vec<(String, String)>, ignore: &[&str]| BlackBoxEntry {
        module: "net_bbtype_anon_ram".to_owned(),
        parameters,
        ignore: ignore.iter().map(|s| (*s).to_owned()).collect(),
        cell: "T0".to_owned(),
    };
    let run = |e: BlackBoxEntry| map_as_recorded("net_bbtype_anon", &type_lib(1, vec![e]));
    assert!(run(entry(Vec::new(), &["cfg_t"])).is_ok());
    let text = "struct packed{logic a;logic b;}".to_owned();
    for parameters in [Vec::new(), vec![("cfg_t".to_owned(), text)]] {
        let d = only(run(entry(parameters, &[])).unwrap_err());
        assert_eq!(*d.code(), EQV0195);
        let want = "cfg_t: a type without a name, which only `ignore` can take";
        assert!(d.message.contains(want), "{}", d.message);
    }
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
