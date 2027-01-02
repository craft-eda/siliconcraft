//! The loop check of the flat copy reads the combinational arcs of fixed cells from the library:
//! a cell with no arc from an input to an output (a memory with a registered read) does not
//! close a loop, a cell with an arc does, and a cell with no library data keeps every output
//! reading every input.

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId};
use craft_db::library::{
    ArcKind, DelayKind, FnVar, Footprint, Function, Library, Master, MasterBus, MasterClass,
    MasterPin, PinDirection, PinThresholds, PinUse, Sense, SeqKind, Sequential, Symmetry,
    TimingArc,
};
use craft_db::{LibSet, LoadedLib};

use crate::ReadsAll;
use crate::flat::{FlatError, FlatPlan, FlatRefusal, Serial, cells_without_arcs};
use crate::*;

fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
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
        antenna: craft_db::library::PinAntenna::default(),
        internal: Vec::new(),
        supply: None,
        related: craft_db::library::RelatedPins::default(),
        power_down: None,
        low_power: craft_db::library::PinLowPower::default(),
        pulse: craft_db::library::PinPulse::default(),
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
        fixed_mask: false,
        mask_shift: Vec::new(),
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
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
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
/// - `MEMBUS`: bus `q[1:0]` with clock-edge arcs only and constant pin `TIE` (`1`).
/// - `RAM`: `Q` has a clocked arc only.
/// - `LATCH`: pins `D`, `Q` (the state of a latch).
/// - `STUB`: no Liberty data.
/// - `NOARCS`: Liberty data, no function and no arc.
/// - `MULTI`: pins `A`, `B`, `CLK`, `Q0`, `Q1`; `Q0` has a clocked arc, `Q1` a combinational one.
/// - `PADBUS`: sky130 pad shape with `bus(DM)`, `TIE_HI_ESD` (`1`), `TIE_LO_ESD` (`0`), `IN`
///   (`PAD & !INP_DIS`), and `PAD` (`inout`, `OUT` enabled by `OE_N`).
/// - `PADLIKE`: pins `A`, `B`, `IN` (function of `PAD`), `PAD` (bidirectional, function of `A`).
/// - `PADREAL`: pins `IN` (function of `PAD` and `INP_DIS`), `INP_DIS`, `OUT`, `PAD` (bidirectional,
///   no function).
/// - `OUTARC`: pins `A`, `B`, `CON` (function `!A`), `SN` (function of `B`, and an arc from
///   `CON`, an output pin).
/// - `PINANDNOARCS`: pins `A`, `B`, `Y` (`function: A & Z`), `Z` (output with no function or
///   arcs -> `NoArcs`): tests that a definite input (`A`) is not erased by a `NoArcs` `via` edge.
const NAMES: [&str; 12] = [
    "COMB",
    "LATCH",
    "MEMBUS",
    "MULTI",
    "NOARCS",
    "OUTARC",
    "PADBUS",
    "PADLIKE",
    "PADREAL",
    "PINANDNOARCS",
    "RAM",
    "STUB",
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

/// A cell with a clocked output bus `q[1:0]` and a constant output `TIE` (`1`).
fn mem_bus() -> Master {
    let mut m = master_of(
        "MEMBUS",
        true,
        vec![
            pin("CLK", PinDirection::Input, None),
            pin("D", PinDirection::Input, None),
            pin("TIE", PinDirection::Output, Some(func(&[], 1))),
            pin("q[0]", PinDirection::Output, None),
            pin("q[1]", PinDirection::Output, None),
        ],
        vec![
            arc(0, 3, ArcKind::RisingEdge),
            arc(0, 4, ArcKind::RisingEdge),
        ],
    );
    m.buses.push(MasterBus {
        name: "q".into(),
        pins: vec![4, 3],
    });
    m
}

/// Sky130 digital pad shape: input `bus(DM)`, constant `TIE_HI_ESD`/`TIE_LO_ESD` with no arcs,
/// `PAD` (`inout`) driven by `OUT` and `OE_N`, and `IN` (`PAD & !INP_DIS`) with arcs from `PAD`
/// and `INP_DIS`.
fn pad_bus() -> Master {
    let mut pad = pin("PAD", PinDirection::Inout, Some(func(&[7], 0b10)));
    pad.three_state = Some(func(&[6], 0b10));
    let mut m = master_of(
        "PADBUS",
        true,
        vec![
            pin("DM[0]", PinDirection::Input, None),    // 0
            pin("DM[1]", PinDirection::Input, None),    // 1
            pin("DM[2]", PinDirection::Input, None),    // 2
            pin("ENABLE_H", PinDirection::Input, None), // 3
            pin("IN", PinDirection::Output, Some(func(&[8, 5], 0b0010))), // 4
            pin("INP_DIS", PinDirection::Input, None),  // 5
            pin("OE_N", PinDirection::Input, None),     // 6
            pin("OUT", PinDirection::Input, None),      // 7
            pad,                                        // 8
            pin("TIE_HI_ESD", PinDirection::Output, Some(func(&[], 1))), // 9
            pin("TIE_LO_ESD", PinDirection::Output, Some(func(&[], 0))), // 10
        ],
        vec![
            arc(5, 4, ArcKind::Combinational),
            arc(8, 4, ArcKind::Combinational),
            arc(7, 8, ArcKind::Combinational),
            arc(6, 8, ArcKind::ThreeStateEnable),
        ],
    );
    m.buses.push(MasterBus {
        name: "DM".into(),
        pins: vec![2, 1, 0],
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
        mem_bus(),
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
        pad_bus(),
        pad_like(),
        pad_real(),
        master_of(
            "PINANDNOARCS",
            true,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("Y", PinDirection::Output, Some(func(&[0, 3], 0b1000))),
                pin("Z", PinDirection::Output, None),
            ],
            Vec::new(),
        ),
        master("RAM", true, None, vec![arc(1, 2, ArcKind::RisingEdge)]),
        master("STUB", false, None, Vec::new()),
    ];
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "arcs".into(),
        dbu_per_micron: 1000,
        manufacturing_grid: 5,
        delay: DelayKind::Liberty,
        ref_slew: None,
        thresholds: craft_db::library::Thresholds::default(),
        design_rules: craft_db::library::DesignRules::default(),
        wire_loads: craft_db::library::WireLoads::default(),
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
fn a_liberty_cell_with_no_arcs_cuts_the_copy_and_warns_instead_of_erroring() {
    let set = libs();
    let cell = id(&set, "NOARCS");
    for (ir, top, who) in [
        {
            let (ir, top) = across_ports(cell);
            (ir, top, "instance u1 output 0")
        },
        {
            let (ir, top) = in_module(cell, &[0, 1], &[2], 0, 0);
            (ir, top, "ram output 0 (fixed cell)")
        },
    ] {
        // The flat copy does not stall: the un-arced black box is cut in ordering and inlining.
        let flat = plan(&ir, top, Some(&set)).unwrap();
        assert_eq!(flat.modules().len(), 1);
        // The verifier emits a warning (BIT0128), never BIT0103 error.
        let rep = crate::verify::verify_with(&ir, &craft_db::DpRegionTable::default(), Some(&set));
        assert!(
            rep.diags
                .iter()
                .all(|d| d.severity() != craft_api::diag::Severity::Error),
            "{:?}",
            rep.diags
        );
        let warns: Vec<_> = rep
            .diags
            .iter()
            .filter(|d| d.code().as_str() == "BIT0128")
            .collect();
        assert_eq!(warns.len(), 1, "{:?}", rep.diags);
        assert!(warns[0].message.contains(who), "{}", warns[0].message);
    }
}

#[test]
fn a_module_with_both_a_comb_loop_and_noarcs_loop_separates_error_and_warning() {
    let set = libs();
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let a = ir.add_input(top, "a", 0).unwrap();
    let b = ir.add_input(top, "b", 0).unwrap();
    let (c_comb, q_comb) = ir
        .fixed_cell(top, id(&set, "COMB"), "comb", &[(0, a), (1, b)], &[2], None)
        .unwrap();
    let g_comb = ir.and(top, a, q_comb[0], None).unwrap();
    let s_comb = ir.cells.pins.get(c_comb.raw())[0];
    ir.cells.pin_lit.set(s_comb, g_comb.raw());
    let (c_na, q_na) = ir
        .fixed_cell(top, id(&set, "NOARCS"), "na", &[(0, a), (1, b)], &[2], None)
        .unwrap();
    let g_na = ir.and(top, b, q_na[0], None).unwrap();
    let s_na = ir.cells.pins.get(c_na.raw())[0];
    ir.cells.pin_lit.set(s_na, g_na.raw());
    ir.add_output(top, "y0", 0, q_comb[0]).unwrap();
    ir.add_output(top, "y1", 0, q_na[0]).unwrap();
    let rep = crate::verify::verify_with(&ir, &craft_db::DpRegionTable::default(), Some(&set));
    let errs: Vec<_> = rep
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "BIT0103")
        .collect();
    let warns: Vec<_> = rep
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "BIT0128")
        .collect();
    assert_ne!(errs.len(), 0, "{:?}", rep.diags);
    assert!(
        errs.iter()
            .all(|d| d.message.contains("comb") && !d.message.contains("na")),
        "{errs:?}"
    );
    assert_eq!(warns.len(), 1, "{:?}", rep.diags);
    assert!(
        warns[0].message.contains("na output 0"),
        "{}",
        warns[0].message
    );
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
fn a_bidirectional_pin_does_not_close_a_loop_back_into_its_cell() {
    let set = libs();
    let cell = id(&set, "PADLIKE");
    // `IN` is `PAD` and `PAD` is driven by `A` (inout): OpenSTA `sta_bidirect_inst_paths_enabled = false`
    // cuts the instance self-path A -> PAD -> IN, so neither A nor B makes a loop.
    let (ir, top) = in_module(cell, &[0, 1], &[2], 0, 0);
    plan(&ir, top, Some(&set)).unwrap();
    assert!(
        crate::verify::verify_with(&ir, &craft_db::DpRegionTable::default(), Some(&set)).is_ok()
    );
    let (ir, top) = in_module(cell, &[0, 1], &[2], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
}

#[test]
fn a_pad_cell_with_input_bus_constant_ties_and_bidir_pad_has_no_false_loop() {
    let set = libs();
    let pad_cell = id(&set, "PADBUS");
    // Ties TIE_HI_ESD (out 1) -> ENABLE_H (in 3) and IN (out 0) -> OUT/OE_N: neither loops.
    let mut ir = BitIr::new();
    let top = ir.add_module("top");
    let in_a = ir.add_input(top, "a", 0).unwrap();
    let in_b = ir.add_input(top, "b", 0).unwrap();
    let (fixed, outs) = ir
        .fixed_cell(
            top,
            pad_cell,
            "u_pad",
            &[
                (0, in_a),
                (1, in_a),
                (2, in_a),
                (3, in_a),
                (5, in_b),
                (6, in_a),
                (7, in_a),
            ],
            &[4, 9, 10],
            None,
        )
        .unwrap();
    let g_tie = ir.and(top, in_a, outs[1], None).unwrap();
    let g_out = ir.and(top, in_a, outs[0], None).unwrap();
    let g_oe = ir.and(top, in_b, outs[0], None).unwrap();
    let start = ir.cells.pins.get(fixed.raw())[0];
    ir.cells.pin_lit.set(start + 3, g_tie.raw());
    ir.cells.pin_lit.set(start + 5, g_oe.raw());
    ir.cells.pin_lit.set(start + 6, g_out.raw());
    for (k, lit) in outs.iter().enumerate() {
        ir.add_output(top, &format!("y{k}"), 0, *lit).unwrap();
    }
    assert!(
        crate::verify::verify_with(&ir, &craft_db::DpRegionTable::default(), Some(&set)).is_ok()
    );
    let flat_plan = FlatPlan::new_with(&ir, top, &Serial, Some(&set), &[]).unwrap();
    assert_eq!(flat_plan.cells_without_arcs(), []);
    flat_plan.build(&Serial, None).unwrap();
    // Feeding IN back into INP_DIS (pin 5, an input of IN) IS still a loop.
    let (ir, top) = in_module(pad_cell, &[0, 1, 2, 3, 5, 6, 7], &[4, 9, 10], 5, 0);
    let msg = refused(plan(&ir, top, Some(&set)));
    assert!(msg.contains("output 0 of the fixed cell ram"), "{msg}");
}

#[test]
fn a_cell_with_a_clocked_output_bus_and_constant_pin_has_no_loop() {
    let set = libs();
    let cell = id(&set, "MEMBUS");
    let (ir, top) = in_module(cell, &[0, 1], &[2, 3, 4], 1, 0);
    plan(&ir, top, Some(&set)).unwrap();
    let (ir, top) = in_module(cell, &[0, 1], &[2, 3, 4], 1, 1);
    plan(&ir, top, Some(&set)).unwrap();
    let (ir, top) = plain(cell, &[0, 1], &[2, 3, 4]);
    assert_eq!(cells_without_arcs(&ir, top, Some(&set)), []);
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
    crate::verify::verify_with(ir, &craft_db::DpRegionTable::default(), Some(set))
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
    let cases: [Case; 11] = [
        ("COMB", &[0, 1], &[2], None),
        ("MEMBUS", &[0, 1], &[2, 3, 4], None),
        ("RAM", &[0, 1], &[2], None),
        ("OUTARC", &[0, 1], &[2, 3], None),
        ("LATCH", &[0], &[1], Some(ReadsAll::Transparent)),
        ("STUB", &[0, 1], &[2], Some(ReadsAll::NoLiberty)),
        ("NOARCS", &[0, 1], &[2], Some(ReadsAll::NoArcs)),
        // One output of the cell is enough, and `Q1` has a combinational arc and no function.
        ("MULTI", &[0, 1, 2], &[3, 4], Some(ReadsAll::NotClockOnly)),
        ("PADBUS", &[0, 1, 2, 3, 5, 6, 7], &[4, 9, 10], None),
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

#[test]
fn no_arc_loop_warnings_lists_only_cycles_through_un_arced_outputs() {
    let set = libs();
    let (na_across, _) = across_ports(id(&set, "NOARCS"));
    let w_across = crate::no_arc_loop_warnings(&na_across, Some(&set));
    assert_eq!(w_across.len(), 1, "{w_across:?}");
    assert_eq!(w_across[0].code(), crate::BIT0128);
    assert!(
        w_across[0].message.contains("instance u1 output 0"),
        "{}",
        w_across[0].message
    );

    let (na_local, _) = in_module(id(&set, "NOARCS"), &[0, 1], &[2], 0, 0);
    let w_local = crate::no_arc_loop_warnings(&na_local, Some(&set));
    assert_eq!(w_local.len(), 1, "{w_local:?}");
    assert_eq!(w_local[0].code(), crate::BIT0128);
    assert!(
        w_local[0].message.contains("ram output 0 (fixed cell)"),
        "{}",
        w_local[0].message
    );

    // Without a library set `NoData` cells are definite errors, not `BIT0128` warnings.
    assert_eq!(crate::no_arc_loop_warnings(&na_local, None), []);

    // Cells with known combinational or clocked dependencies never emit `BIT0128`.
    let (comb, _) = in_module(id(&set, "COMB"), &[0, 1], &[2], 0, 0);
    assert_eq!(crate::no_arc_loop_warnings(&comb, Some(&set)), []);
    let (ram, _) = across_ports(id(&set, "RAM"));
    assert_eq!(crate::no_arc_loop_warnings(&ram, Some(&set)), []);
    let (na_plain, _) = plain(id(&set, "NOARCS"), &[0, 1], &[2]);
    assert_eq!(crate::no_arc_loop_warnings(&na_plain, Some(&set)), []);
}

#[test]
fn an_output_combining_a_definite_input_and_a_no_arcs_pin_still_errors_on_its_input() {
    let set = libs();
    let cell = id(&set, "PINANDNOARCS");
    // `Y = A & Z`, where `Z` is `NoArcs`. Feedback `Y -> A` is a definite loop (`BIT0103` /
    // `FlatRefusal::Loop`); feedback `Y -> B` is cut in definite checks and warns as `BIT0128`.
    let (ir_a, top_a) = in_module(cell, &[0, 1], &[2, 3], 0, 0);
    let msg = refused(plan(&ir_a, top_a, Some(&set)));
    assert!(msg.contains("output 0 of the fixed cell ram"), "{msg}");
    let rep_a = crate::verify::verify_with(&ir_a, &craft_db::DpRegionTable::default(), Some(&set));
    assert!(
        rep_a.diags.iter().any(|d| d.code().as_str() == "BIT0103"),
        "{:?}",
        rep_a.diags
    );

    let (ir_b, top_b) = in_module(cell, &[0, 1], &[2, 3], 1, 0);
    assert_eq!(plan(&ir_b, top_b, Some(&set)).unwrap().modules().len(), 1);
    let rep_b = crate::verify::verify_with(&ir_b, &craft_db::DpRegionTable::default(), Some(&set));
    assert!(
        rep_b
            .diags
            .iter()
            .all(|d| d.severity() != craft_api::diag::Severity::Error),
        "{:?}",
        rep_b.diags
    );
    let warns: Vec<_> = rep_b
        .diags
        .iter()
        .filter(|d| d.code().as_str() == "BIT0128")
        .collect();
    assert_eq!(warns.len(), 1, "{:?}", rep_b.diags);
    assert_eq!(
        cells_without_arcs(&ir_b, top_b, Some(&set)),
        vec![(cell, 1, vec![ReadsAll::NoArcs])]
    );
}

#[test]
fn a_no_arcs_cycle_sharing_a_node_with_a_definite_cycle_still_warns() {
    let set = libs();
    let mut ir = BitIr::new();
    let m = ir.add_module("top");
    let x = ir.add_input(m, "x", 0).unwrap();
    let y = ir.add_input(m, "y", 0).unwrap();
    let (c_comb, q_comb) = ir
        .fixed_cell(m, id(&set, "COMB"), "comb", &[(0, x), (1, y)], &[2], None)
        .unwrap();
    let mid = ir.and(m, x, q_comb[0], None).unwrap();
    let (_, q_na) = ir
        .fixed_cell(m, id(&set, "NOARCS"), "na", &[(0, mid), (1, y)], &[2], None)
        .unwrap();
    let d = ir.and(m, mid, q_na[0], None).unwrap();
    let s_comb = ir.cells.pins.get(c_comb.raw())[0];
    ir.cells.pin_lit.set(s_comb, d.raw());
    ir.add_output(m, "out", 0, d).unwrap();
    // Definite cycle `q_comb -> d -> mid -> q_comb` closes with `mid` popped (`color = 2`)
    // before `d -> q_na -> mid`; both `BIT0103` and `BIT0128` must still be reported.
    let rep = crate::verify::verify_with(&ir, &craft_db::DpRegionTable::default(), Some(&set));
    assert!(
        rep.diags.iter().any(|d| d.code().as_str() == "BIT0103"),
        "{:?}",
        rep.diags
    );
    assert!(
        rep.diags.iter().any(|d| d.code().as_str() == "BIT0128"),
        "{:?}",
        rep.diags
    );
    let warns = crate::no_arc_loop_warnings(&ir, Some(&set));
    assert_eq!(warns.len(), 1, "{warns:?}");
    assert_eq!(warns[0].code(), crate::BIT0128);
}
