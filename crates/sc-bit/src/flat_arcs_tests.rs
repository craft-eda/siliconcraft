//! The loop check of the flat copy reads the combinational arcs of fixed cells from the library:
//! a cell with no arc from an input to an output (a memory with a registered read) does not
//! close a loop, a cell with an arc does, and a cell with no library data keeps every output
//! reading every input.

use std::sync::Arc;

use sc_core::geom::Point;
use sc_core::id::{FootprintId, LibCellId};
use sc_db::library::{
    ArcKind, DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin,
    PinDirection, PinThresholds, PinUse, Sense, SeqKind, Sequential, Symmetry, TimingArc,
};
use sc_db::{LibSet, LoadedLib};

use crate::ReadsAll;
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
        internal: Vec::new(),
        supply: None,
        related: sc_db::library::RelatedPins::default(),
        power_down: None,
        low_power: sc_db::library::PinLowPower::default(),
        pulse: sc_db::library::PinPulse::default(),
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
        sdf: None,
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
        vt_class: None,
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
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: sc_db::library::MasterLowPower::default(),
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
/// - `LATCH`: pins `D`, `Q` (the state of a latch).
/// - `STUB`: no Liberty data.
/// - `NOARCS`: Liberty data, no function and no arc.
/// - `MULTI`: pins `A`, `B`, `CLK`, `Q0`, `Q1`; `Q0` has a clocked arc, `Q1` a combinational one.
/// - `PADLIKE`: pins `A`, `B`, `IN` (function of `PAD`), `PAD` (bidirectional, function of `A`).
/// - `PADREAL`: pins `IN` (function of `PAD` and `INP_DIS`), `INP_DIS`, `OUT`, `PAD` (bidirectional,
///   no function).
/// - `OUTARC`: pins `A`, `B`, `CON` (function `!A`), `SN` (function of `B`, and an arc from
///   `CON`, an output pin).
const NAMES: [&str; 9] = [
    "COMB", "LATCH", "MULTI", "NOARCS", "OUTARC", "PADLIKE", "PADREAL", "RAM", "STUB",
];

/// A latch: `Q` is its state, read as transparent.
fn latch_master() -> Master {
    let mut m = master_of(
        "LATCH",
        true,
        vec![
            pin("D", PinDirection::Input, None),
            pin(
                "Q",
                PinDirection::Output,
                Some(Function::TruthTable {
                    vars: vec![FnVar::State(0)],
                    bits: 0b10,
                }),
            ),
        ],
        Vec::new(),
    );
    m.seq = Some(Sequential {
        kind: SeqKind::Latch,
        clocked_on: Some(func(&[0], 0b10)),
        next_state: Some(func(&[0], 0b10)),
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
    });
    m
}

/// `IN` is `PAD`, which the cell drives from `A`.
fn pad_like() -> Master {
    master_of(
        "PADLIKE",
        true,
        vec![
            pin("A", PinDirection::Input, None),
            pin("B", PinDirection::Input, None),
            pin("IN", PinDirection::Output, Some(func(&[3], 0b10))),
            pin("PAD", PinDirection::Inout, Some(func(&[0], 0b10))),
        ],
        Vec::new(),
    )
}

/// The pad of the sky130 I/O ring: `IN` is `PAD & !INP_DIS`, `PAD` has no function.
fn pad_real() -> Master {
    master_of(
        "PADREAL",
        true,
        vec![
            pin("IN", PinDirection::Output, Some(func(&[3, 1], 0b0010))),
            pin("INP_DIS", PinDirection::Input, None),
            pin("OUT", PinDirection::Input, None),
            pin("PAD", PinDirection::Inout, None),
        ],
        Vec::new(),
    )
}

fn libs() -> LibSet {
    let masters = vec![
        master(
            "COMB",
            true,
            Some(func(&[0], 0b10)),
            vec![arc(0, 2, ArcKind::Combinational)],
        ),
        latch_master(),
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
        pad_like(),
        pad_real(),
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
        nom_voltage_v: None,
        operating_conditions: Vec::new(),
        default_operating_conditions: None,
        source_units: None,
        inputs: Vec::new(),
        layers: Vec::new(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint {
            members: (0..u32::try_from(NAMES.len()).unwrap())
                .map(LibCellId::new)
                .collect(),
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
    let din = ir.add_input(leaf, "i", 0).unwrap();
    let clk = ir.add_input(leaf, "clk", 0).unwrap();
    let (_, q) = ir
        .fixed_cell(leaf, cell, "ram", &[(0, din), (1, clk)], &[2], None)
        .unwrap();
    ir.add_output(leaf, "o", 0, q[0]).unwrap();
    let top = ir.add_module("top");
    let port_a = ir.add_input(top, "a", 0).unwrap();
    let port_c = ir.add_input(top, "c", 0).unwrap();
    let (u1, outs) = ir.inst(top, leaf, "u1", &[Lit::TRUE, port_c]).unwrap();
    let gate = ir.and(top, port_a, outs[0], None).unwrap();
    ir.set_inst_input(u1, 0, gate).unwrap();
    ir.add_output(top, "y", 0, outs[0]).unwrap();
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
    let at = u32::try_from(ins.iter().position(|&p| p == fb).unwrap()).unwrap();
    let start = ir.cells.pins.get(c.raw())[0];
    ir.cells.pin_lit.set(start + at, g.raw());
    for (k, l) in q.iter().enumerate() {
        ir.add_output(top, &format!("y{k}"), 0, *l).unwrap();
    }
    (ir, top)
}

fn plan(ir: &BitIr, top: BModuleId, libs: Option<&LibSet>) -> Result<BitIr, FlatError> {
    FlatPlan::new_with(ir, top, &Serial, libs, &[]).and_then(|p| p.build(&Serial, None))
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
fn a_bidirectional_pin_reads_through_its_function_like_an_output() {
    let set = libs();
    let cell = id(&set, "PADLIKE");
    // `IN` is `PAD` and the cell drives `PAD` from `A`: A -> PAD -> IN is a path, B is none.
    let (ir, top) = in_module(cell, &[0, 1], &[2], 0, 0);
    let m = refused(plan(&ir, top, Some(&set)));
    assert!(m.contains("output 0 of the fixed cell ram"), "{m}");
    let (ir, top) = in_module(cell, &[0, 1], &[2], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
}

#[test]
fn the_pad_of_the_io_ring_is_no_false_loop_when_pad_has_no_path_back() {
    let set = libs();
    let cell = id(&set, "PADREAL");
    // `IN = PAD & !INP_DIS`: a loop through `INP_DIS` is one, a loop through `OUT` is none.
    let (ir, top) = in_module(cell, &[1, 2], &[0], 1, 0);
    refused(plan(&ir, top, Some(&set)));
    let (ir, top) = in_module(cell, &[1, 2], &[0], 2, 0);
    plan(&ir, top, Some(&set)).unwrap();
    let (ir, top) = plain(cell, &[1, 2], &[0]);
    assert_eq!(
        cells_without_arcs(&ir, top, Some(&set)).len(),
        0,
        "MULTI with Q0 alone"
    );
}

fn loop_reports(ir: &BitIr, set: &LibSet) -> Vec<String> {
    crate::verify::verify_with(ir, &sc_db::DpRegionTable::default(), Some(set))
        .diags
        .into_iter()
        .filter(|d| d.code().as_str() == "BIT0103")
        .map(|d| d.message)
        .collect()
}

#[test]
fn a_loop_through_a_cell_in_a_module_is_named_with_its_nodes() {
    let set = libs();
    let (ir, top) = in_module(id(&set, "COMB"), &[0, 1], &[2], 0, 0);
    let _ = top;
    let msgs = loop_reports(&ir, &set);
    assert_ne!(msgs.len(), 0, "no loop was reported");
    for m in &msgs {
        assert!(
            m.contains("it is on a loop through logic in module top: "),
            "{m}"
        );
        assert!(m.contains("ram output 0 (fixed cell)"), "{m}");
        assert!(m.contains("(and)"), "{m}");
        assert!(m.contains(" -> "), "{m}");
    }
}

#[test]
fn a_loop_through_an_instance_is_named_with_the_instance() {
    let set = libs();
    let (ir, _) = across_ports(id(&set, "COMB"));
    let msgs = loop_reports(&ir, &set);
    assert_ne!(msgs.len(), 0, "no loop was reported");
    for m in &msgs {
        assert!(m.contains("in module top: "), "{m}");
        assert!(m.contains("instance u1 output 0"), "{m}");
        assert!(m.contains("(and)"), "{m}");
    }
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

/// A cell name, its input pins, its output pins and the reason it reads every input.
type Case<'a> = (&'a str, &'a [u16], &'a [u16], Option<ReadsAll>);

#[test]
fn the_cells_that_fall_back_to_every_input_are_listed_with_their_count_and_reasons() {
    let set = libs();
    let cases: [Case; 9] = [
        ("COMB", &[0, 1], &[2], None),
        ("RAM", &[0, 1], &[2], None),
        ("OUTARC", &[0, 1], &[2, 3], None),
        ("LATCH", &[0], &[1], Some(ReadsAll::Transparent)),
        ("STUB", &[0, 1], &[2], Some(ReadsAll::NoLiberty)),
        ("NOARCS", &[0, 1], &[2], Some(ReadsAll::NoArcs)),
        // One output of the cell is enough, and `Q1` has a combinational arc and no function.
        ("MULTI", &[0, 1, 2], &[3, 4], Some(ReadsAll::NotClockOnly)),
        ("PADLIKE", &[0, 1], &[2], None),
        ("PADREAL", &[1, 2], &[0], None),
    ];
    for (name, ins, outs, why) in cases {
        let cell = id(&set, name);
        let (ir, top) = plain(cell, ins, outs);
        let p = FlatPlan::new_with(&ir, top, &Serial, Some(&set), &[]).unwrap();
        let want: Vec<_> = why.into_iter().map(|w| (cell, 1, vec![w])).collect();
        assert_eq!(p.cells_without_arcs(), want, "{name}");
        assert_eq!(cells_without_arcs(&ir, top, Some(&set)), want, "{name}");
    }
    // Only the output that the design uses counts: `MULTI` with `Q0` alone is known.
    let multi = id(&set, "MULTI");
    let (ir, top) = plain(multi, &[0, 1, 2], &[3]);
    assert_eq!(
        cells_without_arcs(&ir, top, Some(&set)).len(),
        0,
        "MULTI with Q0 alone"
    );
    // Without a library set every fixed cell is listed.
    let ram = id(&set, "RAM");
    let (ir, top) = plain(ram, &[0, 1], &[2]);
    let p = FlatPlan::new_with(&ir, top, &Serial, None, &[]).unwrap();
    assert_eq!(
        p.cells_without_arcs(),
        vec![(ram, 1, vec![ReadsAll::NoData])]
    );
}

#[test]
fn the_reason_of_a_latch_is_not_that_it_has_no_function() {
    let set = libs();
    let (ir, top) = plain(id(&set, "LATCH"), &[0], &[1]);
    let l = cells_without_arcs(&ir, top, Some(&set));
    assert_eq!(l.len(), 1);
    let text: Vec<&str> = l[0].2.iter().map(|w| w.reason()).collect();
    assert_eq!(
        text,
        ["its function reads the state of a latch or clock gate, which is read as transparent"]
    );
    let (ir, top) = plain(id(&set, "NOARCS"), &[0, 1], &[2]);
    let l = cells_without_arcs(&ir, top, Some(&set));
    let text: Vec<&str> = l[0].2.iter().map(|w| w.reason()).collect();
    assert_eq!(text, ["the output has no function and no timing arcs"]);
}
