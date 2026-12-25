//! Tests of the library cells of the Word IR: pin directions from the text and library clock
//! gates from the Liberty cells.

#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    reason = "test code: a failed unwrap is the failure"
)]

use sc_equiv_model::cells::{CellInfo, CellLib, GatePins};
use sc_equiv_model::ir::{CellTarget, Dir, InstTarget, Module};
use sc_equiv_word::{Verified, read_text, to_model, to_model_with};

const ICG_LIB: &str = "library \"ICG\" {\n  %0 = input \"CLK\" : i1\n  %1 = input \"EN\" : i1\n  \
                       %2 = input \"TE\" : i1\n  %3 = output \"GCLK\" %0 : i1\n}\n";

fn lib() -> CellLib {
    let pin = |n: &str, d: Dir| (n.to_owned(), d);
    CellLib::from_cells(vec![
        CellInfo {
            name: "ICG".to_owned(),
            pins: vec![
                pin("CLK", Dir::In),
                pin("EN", Dir::In),
                pin("TE", Dir::In),
                pin("GCLK", Dir::Out),
            ],
            inouts: Vec::new(),
            clock_gate: Some(GatePins {
                clock: "CLK".to_owned(),
                enable: "EN".to_owned(),
                test: Some("TE".to_owned()),
                out: "GCLK".to_owned(),
            }),
        },
        CellInfo {
            name: "ICG_NT".to_owned(),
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
    ])
}

fn top_with(cell_text: &str, inst: &str) -> String {
    format!(
        "sc.word 1\n{cell_text}module \"top\" {{\n  %0 = input \"clk\" : i1\n  \
         %1 = input \"en\" : i1\n  %2 = input \"te\" : i1\n  %3 = input \"d\" : i1\n  \
         {inst}\n  %5 = reg \"q\" %4, %3 : i1\n  output \"q\" %5\n}}\n"
    )
}

fn parse(text: &str) -> sc_word::WordIr {
    read_text(text, "t.wir").unwrap().0
}

fn top(v: &Verified) -> &Module {
    &v.model().modules[v.model().top.index()]
}

fn dirs(m: &Module) -> Vec<(String, Dir)> {
    m.insts[0]
        .conns
        .iter()
        .map(|c| (c.port.clone(), c.dir))
        .collect()
}

#[test]
fn word_library_module_pins_used() {
    // The directions of a cell come from the ports of its library module: an `input` is a
    // pin into the cell, an `output` a pin out of it, whatever a library says.
    let text = top_with(ICG_LIB, "%4 = inst \"ICG\" \"g0\" (%0, %1, %2) : i1");
    let v = to_model(&parse(&text), "top").unwrap();
    let t = top(&v);
    assert!(t.clock_gates.is_empty());
    let InstTarget::Cell(c) = &t.insts[0].target else {
        panic!("a cell")
    };
    assert_eq!(&*c.name, "ICG");
    assert_eq!(
        dirs(t),
        vec![
            ("CLK".to_owned(), Dir::In),
            ("EN".to_owned(), Dir::In),
            ("TE".to_owned(), Dir::In),
            ("GCLK".to_owned(), Dir::Out),
        ]
    );
    // A library without the cell leaves it a plain cell with the same pins.
    let v = to_model_with(&parse(&text), "top", &CellLib::default()).unwrap();
    assert!(top(&v).clock_gates.is_empty());
}

#[test]
fn word_clock_gate_cell_becomes_enable() {
    let text = top_with(ICG_LIB, "%4 = inst \"ICG\" \"g0\" (%0, %1, %2) : i1");
    let v = to_model_with(&parse(&text), "top", &lib()).unwrap();
    let t = top(&v);
    assert_eq!(t.clock_gates.len(), 1);
    let g = &t.clock_gates[0];
    let port = |n: &str| {
        t.ports
            .iter()
            .find(|p| p.name.to_string() == n)
            .unwrap()
            .sig
    };
    assert_eq!((g.clk, g.en, g.te), (port("clk"), port("en"), port("te")));
    // The register is clocked by the gated clock.
    assert_eq!(t.regs[0].clk, g.gclk);
    // No output pin is left besides the gated clock, so no cell instance stays: the gate node
    // is the whole cell.
    assert!(t.insts.is_empty(), "{:?}", t.insts);
}

#[test]
fn word_clock_gate_without_test_pin_ties_te_to_zero() {
    let cell = "library \"ICG_NT\" {\n  %0 = input \"CLK\" : i1\n  %1 = input \"GATE\" : i1\n  \
                %2 = output \"GCLK\" %0 : i1\n}\n";
    let text = top_with(cell, "%4 = inst \"ICG_NT\" \"g0\" (%0, %1) : i1");
    let v = to_model_with(&parse(&text), "top", &lib()).unwrap();
    let t = top(&v);
    let g = &t.clock_gates[0];
    let konst = t
        .nodes
        .iter()
        .find(|n| n.out == g.te)
        .expect("te is driven by a node");
    assert!(
        matches!(&konst.op, sc_equiv_model::ir::Op::Const(b) if b.bits().iter().all(|x| *x == sc_equiv_model::ir::Bit4::Zero)),
        "{konst:?}"
    );
    assert!(t.insts.is_empty(), "{:?}", t.insts);
}

#[test]
fn word_gate_without_pins_is_eqv0214() {
    // The library module of the text lacks the enable pin that the library marks.
    let cell = "library \"ICG\" {\n  %0 = input \"CLK\" : i1\n  %1 = input \"TE\" : i1\n  \
                %2 = output \"GCLK\" %0 : i1\n}\n";
    let text = top_with(cell, "%4 = inst \"ICG\" \"g0\" (%0, %1) : i1");
    let d = to_model_with(&parse(&text), "top", &lib()).unwrap_err();
    assert_eq!(d.len(), 1, "{d:?}");
    assert_eq!(d[0].code().as_str(), "EQV0214");
    assert!(
        d[0].message.contains("`g0`") && d[0].message.contains("does not bind its enable pin `EN`"),
        "{d:?}"
    );
    // The clock pin written as an output is refused the same way.
    let cell = "library \"ICG\" {\n  %0 = input \"EN\" : i1\n  %1 = input \"TE\" : i1\n  \
                %2 = output \"CLK\" %0 : i1\n  %3 = output \"GCLK\" %0 : i1\n}\n";
    let text = top_with(cell, "%4, %6 = inst \"ICG\" \"g0\" (%1, %2) : i1, i1");
    let d = to_model_with(&parse(&text), "top", &lib()).unwrap_err();
    assert_eq!(d[0].code().as_str(), "EQV0214", "{d:?}");
    assert!(d[0].message.contains("clock pin `CLK`"), "{d:?}");
}

#[test]
fn a_cell_of_the_library_has_the_clock_pins_of_the_library() {
    let ram = "library \"RAM\" {\n  %0 = input \"clk\" : i1\n  %1 = input \"en\" : i1\n  \
               %2 = output \"q\" %0 : i1\n}\n";
    let text = top_with(ram, "%4 = inst \"RAM\" \"m\" (%0, %1) : i1");
    let target = |lib: &CellLib| {
        let v = to_model_with(&parse(&text), "top", lib).unwrap();
        let InstTarget::Cell(c) = &top(&v).insts[0].target else {
            panic!("a cell")
        };
        c.clone()
    };
    // Without the cell in the library the text says what the output reads, and names no clock pin.
    let own = target(&CellLib::default());
    assert!(own.clock_pins.is_empty());
    assert_eq!(own.deps.unwrap()["q"], ["clk"]);
    // The target of the library is the one that the RTL and a netlist have.
    let mut want = CellTarget::new("RAM");
    want.clock_pins = std::sync::Arc::from(["clk".to_owned()]);
    let lib = |t: &CellTarget| CellLib::default().with_targets([t.clone()]);
    let got = target(&lib(&want));
    assert_eq!(&*got.clock_pins, ["clk"]);
    assert_eq!(got.deps.unwrap()["q"], ["clk"]);
    let want = want.with_dep("q", &[]);
    assert_eq!(target(&lib(&want)), want);
}
