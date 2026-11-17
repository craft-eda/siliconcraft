//! The loop check of the flat copy reads the combinational arcs of fixed cells from the library:
//! a cell with no arc from an input to an output (a memory with a registered read) does not
//! close a loop, a cell with an arc does, and a cell with no library data keeps every output
//! reading every input.

use std::sync::Arc;

use sc_core::geom::Point;
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    ArcKind, DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin,
    PinDirection, PinThresholds, PinUse, Sense, Symmetry, TimingArc,
};
use sc_db::{LibSet, LoadedLib};

use crate::flat::{FlatError, FlatPlan, FlatRefusal, Serial, cells_without_arcs};
use crate::*;

fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: 1.0,
        rise_cap_ff: None,
        fall_cap_ff: None,
        max_transition_ps: None,
        max_cap_ff: None,
        max_fanout: None,
        fanout_load: None,
        function,
        three_state: None,
        thresholds: PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: sc_db::library::PinAntenna::default(),
    }
}

/// The function of the pins `vars`, as a truth table (the table does not matter here).
fn func(vars: &[u16], bits: u64) -> Function {
    Function::TruthTable {
        vars: vars.iter().map(|&v| FnVar::Pin(v)).collect(),
        bits,
    }
}

fn arc(from: u16, to: u16, kind: ArcKind) -> TimingArc {
    TimingArc {
        from,
        to,
        kind,
        sense: Sense::Positive,
        when: None,
        tables: Arc::default(),
        fit: None,
    }
}

fn master_of(name: &str, has_liberty: bool, pins: Vec<MasterPin>, arcs: Vec<TimingArc>) -> Master {
    Master {
        name: name.into(),
        class: MasterClass::Block,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
        dont_use: false,
        special: Vec::new(),
        has_liberty,
        liberty_footprint: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs,
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
    }
}

/// A cell with the pins `A`, `CLK`, `Q` (indices 0, 1, 2).
fn master(name: &str, has_liberty: bool, q: Option<Function>, arcs: Vec<TimingArc>) -> Master {
    master_of(
        name,
        has_liberty,
        vec![
            pin("A", PinDirection::Input, None),
            pin("CLK", PinDirection::Input, None),
            pin("Q", PinDirection::Output, q),
        ],
        arcs,
    )
}

/// The cells of the test library, by name:
/// - `COMB`: `Q` has the function of `A`.
/// - `RAM`: `Q` has a clocked arc only.
/// - `STUB`: no Liberty data.
/// - `NOARCS`: Liberty data, no function and no arc.
/// - `MULTI`: pins `A`, `B`, `CLK`, `Q0`, `Q1`; `Q0` has a clocked arc, `Q1` a combinational one.
/// - `PADLIKE`: pins `A`, `B`, `IN` (function of `PAD` and `A`), `PAD` (bidirectional).
/// - `OUTARC`: pins `A`, `B`, `CON` (function `!A`), `SN` (function of `B`, and an arc from
///   `CON`, an output pin).
const NAMES: [&str; 7] = [
    "COMB", "MULTI", "NOARCS", "OUTARC", "PADLIKE", "RAM", "STUB",
];

fn libs() -> LibSet {
    let masters = vec![
        master(
            "COMB",
            true,
            Some(func(&[0], 0b10)),
            vec![arc(0, 2, ArcKind::Combinational)],
        ),
        master_of(
            "MULTI",
            true,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("CLK", PinDirection::Input, None),
                pin("Q0", PinDirection::Output, None),
                pin("Q1", PinDirection::Output, None),
            ],
            vec![
                arc(2, 3, ArcKind::RisingEdge),
                arc(0, 4, ArcKind::Combinational),
            ],
        ),
        master("NOARCS", true, None, Vec::new()),
        master_of(
            "OUTARC",
            true,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("CON", PinDirection::Output, Some(func(&[0], 0b01))),
                pin("SN", PinDirection::Output, Some(func(&[1], 0b10))),
            ],
            vec![arc(2, 3, ArcKind::Combinational)],
        ),
        master_of(
            "PADLIKE",
            true,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("IN", PinDirection::Output, Some(func(&[3, 0], 0b1000))),
                pin("PAD", PinDirection::Inout, None),
            ],
            Vec::new(),
        ),
        master("RAM", true, None, vec![arc(1, 2, ArcKind::RisingEdge)]),
        master("STUB", false, None, Vec::new()),
    ];
    let library = Library {
        route: sc_db::library::RouteRules::default(),
        name: "arcs".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: sc_db::library::Thresholds::default(),
        design_rules: sc_db::library::DesignRules::default(),
        wire_loads: sc_db::library::WireLoads::default(),
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint {
            members: (0..NAMES.len() as u32).map(LibCellId::new).collect(),
        }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "arcs.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

fn id(set: &LibSet, name: &str) -> LibCellId {
    set.cell(name).unwrap()
}

/// `leaf(i)` has `o = cell(i)` for the fixed cell `ram`; the top ties `o` of the instance `u1`
/// back to its input through an AND gate: the loop runs across the ports of the instance.
fn across_ports(cell: LibCellId) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let leaf = ir.add_module("leaf");
    let i = ir.add_input(leaf, "i", 0).unwrap();
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let (_, q) = ir
        .fixed_cell(leaf, cell, "ram", &[(0, i), (1, clk)], &[2], None)
        .unwrap();
    ir.add_output(leaf, "o", 0, q[0]).unwrap();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let c = ir.add_input(top, "c", 0).unwrap();
    let (u1, o) = ir.inst(top, leaf, "u1", &[Lit::TRUE, c]).unwrap();
    let g = ir.and(top, a, o[0], None).unwrap();
    ir.set_inst_input(u1, 0, g).unwrap();
    ir.add_output(top, "y", 0, o[0]).unwrap();
    (ir, top)
}

/// One module whose fixed cell `ram` has the input pins `ins` (master pin indices, each tied to
/// its own input port) and the output pins `outs`. The input pin `fb` reads an AND gate of the
/// port `a` and the output `out` (an index into `outs`): the loop closes through that pin.
fn in_module(
    cell: LibCellId,
    ins: &[u16],
    outs: &[u16],
    fb: u16,
    out: usize,
) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let pins: Vec<(u16, Lit)> = ins
        .iter()
        .map(|&p| (p, ir.add_input(top, &format!("i{p}"), 0).unwrap()))
        .collect();
    let (c, q) = ir.fixed_cell(top, cell, "ram", &pins, outs, None).unwrap();
    let g = ir.and(top, a, q[out], None).unwrap();
    let at = ins.iter().position(|&p| p == fb).unwrap() as u32;
    let start = ir.cells.pins.get(c.raw())[0];
    ir.cells.pin_lit.set(start + at, g.raw());
    for (k, l) in q.iter().enumerate() {
        ir.add_output(top, &format!("y{k}"), 0, *l).unwrap();
    }
    (ir, top)
}

fn plan(ir: &BitIr, top: BModuleId, libs: Option<&LibSet>) -> Result<BitIr, FlatError> {
    FlatPlan::new_with(ir, top, &Serial, libs).and_then(|p| p.build(&Serial, None))
}

fn refused(r: Result<BitIr, FlatError>) -> String {
    match r {
        Err(FlatError::Refused(FlatRefusal::Loop, m)) => m,
        Err(FlatError::Refused(k, m)) => panic!("{k:?}: {m}"),
        Err(FlatError::Build(d)) => panic!("a builder error: {}", d.message),
        Ok(_) => panic!("the copy was not refused"),
    }
}

#[test]
fn a_cell_with_no_combinational_arc_does_not_close_a_loop_across_ports() {
    let set = libs();
    let (ir, top) = across_ports(id(&set, "RAM"));
    let flat = plan(&ir, top, Some(&set)).unwrap();
    assert_eq!(flat.modules().len(), 1);
}

#[test]
fn a_cell_with_a_combinational_function_closes_a_loop_across_ports_and_is_named() {
    let set = libs();
    let (ir, top) = across_ports(id(&set, "COMB"));
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("across the ports of the instances"), "{m}");
    assert!(
        m.contains("through the cell u1/ram"),
        "the cell and its path: {m}"
    );
    assert!(m.contains("u1/ram output 0 (fixed cell)"), "{m}");
    assert!(m.contains(" -> "), "a path of nodes: {m}");
    assert!(
        !m.contains("Fixed") && !m.contains("And"),
        "names, not debug text: {m}"
    );
}

#[test]
fn a_cell_without_library_data_keeps_every_output_reading_every_input() {
    let set = libs();
    let (ir, top) = across_ports(id(&set, "STUB"));
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("u1/ram"), "{m}");
    // No library set at all is the same.
    let (ir, top) = across_ports(LibCellId::new(0));
    refused(plan(&ir, top, None));
}

#[test]
fn a_liberty_cell_with_no_arc_at_all_reads_every_input() {
    let set = libs();
    let cell = id(&set, "NOARCS");
    let (ir, top) = across_ports(cell);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("u1/ram"), "{m}");
}

#[test]
fn a_cell_with_no_combinational_arc_does_not_close_a_loop_in_a_module() {
    let set = libs();
    let (ir, top) = in_module(id(&set, "RAM"), &[0, 1], &[2], 0, 0);
    plan(&ir, top, Some(&set)).unwrap();
}

#[test]
fn a_cell_with_a_function_closes_a_loop_in_a_module_through_its_pins_only() {
    let set = libs();
    let comb = id(&set, "COMB");
    let (ir, top) = in_module(comb, &[0, 1], &[2], 0, 0);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("module top without an instance"), "{m}");
    assert!(
        m.contains("output 0 of the fixed cell ram"),
        "the cell: {m}"
    );
    assert!(m.contains(" -> "), "a path of nodes: {m}");
    // The function reads `A` only: a loop through `CLK` is none.
    let (ir, top) = in_module(comb, &[0, 1], &[2], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
}

#[test]
fn each_output_of_a_cell_has_its_own_inputs() {
    let set = libs();
    let multi = id(&set, "MULTI");
    // `Q0` has a clocked arc only: a loop through it, to `B`, is none.
    let (ir, top) = in_module(multi, &[0, 1, 2], &[3, 4], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
    // `Q1` has no function and no clocked-only timing: it reads every input, `B` too.
    let (ir, top) = in_module(multi, &[0, 1, 2], &[3, 4], 1, 1);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("output 1 of the fixed cell ram"), "{m}");
}

#[test]
fn an_arc_from_an_output_pin_reads_what_that_output_reads() {
    let set = libs();
    let cell = id(&set, "OUTARC");
    // `SN` is a function of `B` and has an arc from `CON`, the function of `A`: a loop from
    // `SN` back to `A` is a loop.
    let (ir, top) = in_module(cell, &[0, 1], &[2, 3], 0, 1);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("output 1 of the fixed cell ram"), "{m}");
    // `CON` alone reads `A` only: a loop from `CON` back to `B` is none.
    let (ir, top) = in_module(cell, &[0, 1], &[2, 3], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
}

#[test]
fn a_function_over_a_bidirectional_pin_reads_the_input_pins_of_the_function_only() {
    let set = libs();
    let cell = id(&set, "PADLIKE");
    // `IN` is `PAD & A`: a loop through `A` is one, a loop through `B` is none.
    let (ir, top) = in_module(cell, &[0, 1], &[2], 0, 0);
    refused(plan(&ir, top, Some(&set)));
    let (ir, top) = in_module(cell, &[0, 1], &[2], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
    let (ir, top) = plain(cell, &[0, 1], &[2]);
    assert!(cells_without_arcs(&ir, top, Some(&set)).is_empty());
}

/// One fixed cell of `cell` with no feedback.
fn plain(cell: LibCellId, ins: &[u16], outs: &[u16]) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let pins: Vec<(u16, Lit)> = ins
        .iter()
        .map(|&p| (p, ir.add_input(top, &format!("i{p}"), 0).unwrap()))
        .collect();
    let (_, q) = ir.fixed_cell(top, cell, "ram", &pins, outs, None).unwrap();
    for (k, l) in q.iter().enumerate() {
        ir.add_output(top, &format!("y{k}"), 0, *l).unwrap();
    }
    (ir, top)
}

#[test]
fn the_cells_that_fall_back_to_every_input_are_listed_with_their_count() {
    let set = libs();
    let cases: [(&str, &[u16], &[u16], bool); 6] = [
        ("COMB", &[0, 1], &[2], false),
        ("RAM", &[0, 1], &[2], false),
        ("OUTARC", &[0, 1], &[2, 3], false),
        ("STUB", &[0, 1], &[2], true),
        ("NOARCS", &[0, 1], &[2], true),
        // One output of the cell is enough.
        ("MULTI", &[0, 1, 2], &[3, 4], true),
    ];
    for (name, ins, outs, listed) in cases {
        let cell = id(&set, name);
        let (ir, top) = plain(cell, ins, outs);
        let p = FlatPlan::new_with(&ir, top, &Serial, Some(&set)).unwrap();
        let want = if listed { vec![(cell, 1)] } else { Vec::new() };
        assert_eq!(p.cells_without_arcs(), want, "{name}");
        assert_eq!(cells_without_arcs(&ir, top, Some(&set)), want, "{name}");
    }
    // Only the output that the design uses counts: `MULTI` with `Q0` alone is known.
    let multi = id(&set, "MULTI");
    let (ir, top) = plain(multi, &[0, 1, 2], &[3]);
    assert!(cells_without_arcs(&ir, top, Some(&set)).is_empty());
    // Without a library set every fixed cell is listed.
    let ram = id(&set, "RAM");
    let (ir, top) = plain(ram, &[0, 1], &[2]);
    let p = FlatPlan::new_with(&ir, top, &Serial, None).unwrap();
    assert_eq!(p.cells_without_arcs(), vec![(ram, 1)]);
}
