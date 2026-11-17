//! The loop check of the flat copy reads the combinational arcs of fixed cells from the library:
//! a cell with no arc from an input to an output (a memory with a registered read) does not
//! close a loop, a cell with an arc does, and a cell with no library data keeps every output
//! reading every input.

use std::sync::Arc;

use sc_core::geom::Point;
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    ArcKind, DelayKind, Footprint, Library, Master, MasterClass, MasterPin, PinDirection,
    PinThresholds, PinUse, Sense, Symmetry, TimingArc,
};
use sc_db::{LibSet, LoadedLib};

use crate::flat::{FlatError, FlatPlan, FlatRefusal, Serial};
use crate::*;

fn pin(name: &str, dir: PinDirection) -> MasterPin {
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
        function: None,
        three_state: None,
        thresholds: PinThresholds::default(),
        shapes: Vec::new(),
        pad: None,
        antenna: sc_db::library::PinAntenna::default(),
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

/// A cell with the pins `A`, `CLK`, `Q` (indices 0, 1, 2) and the given arcs.
fn master(name: &str, has_liberty: bool, arcs: Vec<TimingArc>) -> Master {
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
        pins: vec![
            pin("A", PinDirection::Input),
            pin("CLK", PinDirection::Input),
            pin("Q", PinDirection::Output),
        ],
        obstructions: Vec::new(),
        seq: None,
        arcs,
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
    }
}

/// `COMB` (arc `A` to `Q`), `RAM` (clocked arc `CLK` to `Q` only) and `STUB` (no Liberty
/// data), sorted by name.
fn libs() -> (LibSet, LibCellId, LibCellId, LibCellId) {
    let masters = vec![
        master("COMB", true, vec![arc(0, 2, ArcKind::Combinational)]),
        master("RAM", true, vec![arc(1, 2, ArcKind::RisingEdge)]),
        master("STUB", false, Vec::new()),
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
            members: (0..3).map(LibCellId::new).collect(),
        }],
    };
    let set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "arcs.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap();
    let id = |n: &str| set.cell(n).unwrap();
    let (c, r, s) = (id("COMB"), id("RAM"), id("STUB"));
    (set, c, r, s)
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

/// One module whose fixed cell `ram` reads an AND gate of its own output.
fn in_module(cell: LibCellId) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let (c, q) = ir
        .fixed_cell(top, cell, "ram", &[(0, Lit::TRUE), (1, clk)], &[2], None)
        .unwrap();
    let g = ir.and(top, a, q[0], None).unwrap();
    let start = ir.cells.pins.get(c.raw())[0];
    ir.cells.pin_lit.set(start, g.raw());
    ir.add_output(top, "y", 0, q[0]).unwrap();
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
    let (set, _, ram, _) = libs();
    let (ir, top) = across_ports(ram);
    let flat = plan(&ir, top, Some(&set)).unwrap();
    assert_eq!(flat.modules().len(), 1);
}

#[test]
fn a_cell_with_a_combinational_arc_closes_a_loop_across_ports_and_is_named() {
    let (set, comb, _, _) = libs();
    let (ir, top) = across_ports(comb);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("across the ports of the instances"), "{m}");
    assert!(m.contains("u1/ram"), "the cell and its path: {m}");
    assert!(m.contains("->"), "a path of nodes: {m}");
}

#[test]
fn a_cell_without_library_data_keeps_every_output_reading_every_input() {
    let (set, _, _, stub) = libs();
    let (ir, top) = across_ports(stub);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("u1/ram"), "{m}");
    // No library set at all is the same.
    let (ir, top) = across_ports(LibCellId::new(0));
    refused(plan(&ir, top, None));
}

#[test]
fn a_cell_with_no_combinational_arc_does_not_close_a_loop_in_a_module() {
    let (set, _, ram, _) = libs();
    let (ir, top) = in_module(ram);
    plan(&ir, top, Some(&set)).unwrap();
}

#[test]
fn a_cell_with_a_combinational_arc_closes_a_loop_in_a_module_and_is_named() {
    let (set, comb, _, _) = libs();
    let (ir, top) = in_module(comb);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("module top without an instance"), "{m}");
    assert!(m.contains("ram"), "the cell: {m}");
    assert!(m.contains("->"), "a path of nodes: {m}");
}

/// One fixed cell of `cell` with no feedback.
fn plain(cell: LibCellId) -> (BitIr, BModuleId) {
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let clk = ir.add_input(top, "clk", 0).unwrap();
    let (_, q) = ir
        .fixed_cell(top, cell, "ram", &[(0, a), (1, clk)], &[2], None)
        .unwrap();
    ir.add_output(top, "y", 0, q[0]).unwrap();
    (ir, top)
}

#[test]
fn the_cells_without_arc_data_are_listed_with_their_count() {
    let (set, comb, ram, stub) = libs();
    for (cell, listed) in [(comb, false), (ram, false), (stub, true)] {
        let (ir, top) = plain(cell);
        let p = FlatPlan::new_with(&ir, top, &Serial, Some(&set)).unwrap();
        let want = if listed { vec![(cell, 1)] } else { Vec::new() };
        assert_eq!(p.cells_without_arcs(), want);
    }
    // Without a library set every fixed cell is listed.
    let (ir, top) = plain(ram);
    let p = FlatPlan::new_with(&ir, top, &Serial, None).unwrap();
    assert_eq!(p.cells_without_arcs(), vec![(ram, 1)]);
}
