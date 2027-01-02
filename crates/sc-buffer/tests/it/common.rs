//! A hand-built library. No external files.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{FootprintId, LibCellId};
use craft_db::library::{
    DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection,
    PinThresholds, PinUse, SeqKind, Sequential, Symmetry,
};
use craft_db::{LibSet, LoadedLib};

fn pin(name: &str, dir: PinDirection, function: Option<Function>) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_: PinUse::Signal,
        cap_ff: if dir == PinDirection::Input { 1.0 } else { 0.0 },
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

fn table(vars: &[u16], bits: u64) -> Function {
    Function::TruthTable {
        vars: vars.iter().map(|&v| FnVar::Pin(v)).collect(),
        bits,
    }
}

fn master(name: &str, area: f64, pins: Vec<MasterPin>) -> Master {
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 1, y: 1 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(area),
        dont_use: false,
        special: Vec::new(),
        has_liberty: true,
        liberty_footprint: None,
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
    }
}

/// A one-input cell `A` to `X` with the truth table `bits` over `A`.
fn gate1(name: &str, area: f64, out: &str, bits: u64) -> Master {
    let mut m = master(
        name,
        area,
        vec![
            pin("A", PinDirection::Input, None),
            pin(out, PinDirection::Output, Some(table(&[0], bits))),
        ],
    );
    // The combinational arc of a buffer (positive) or an inverter (negative), as a library has.
    m.arcs.push(craft_db::library::TimingArc {
        from: 0,
        to: 1,
        kind: craft_db::library::ArcKind::Combinational,
        sense: if bits & 0b11 == 0b10 {
            craft_db::library::Sense::Positive
        } else {
            craft_db::library::Sense::Negative
        },
        when: None,
        tables: Arc::default(),
        fit: None,
        sdf: None,
    });
    m
}

/// The cells of the test library:
/// - `BUF1`, `BUF2`: buffers `A` to `X`.
/// - `BUF1SEQ`: pins and functions of `BUF1` with sequential behaviour.
/// - `BUFXOR`: pins of `BUF1`, an inverter function.
/// - `INV1`, `INV2`: inverters `A` to `Y`. Used as drivers and sinks.
/// - `AND2`: `A`, `B` to `X`.
/// - `BLK1`, `BLK2`: blocks with the same ports, no function.
/// - `TRI`: a cell with a bidirectional pin `IO`.
fn cells() -> Vec<Master> {
    let mut buf1seq = gate1("BUF1SEQ", 2.0, "X", 0b10);
    buf1seq.seq = Some(Sequential {
        kind: SeqKind::Latch,
        clocked_on: Some(table(&[0], 0b10)),
        next_state: Some(table(&[0], 0b10)),
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
    });
    let mut v = vec![
        gate1("BUF1", 2.0, "X", 0b10),
        gate1("BUF2", 3.0, "X", 0b10),
        buf1seq,
        gate1("BUFXOR", 2.0, "X", 0b01),
        gate1("INV1", 1.0, "Y", 0b01),
        gate1("INV2", 1.5, "Y", 0b01),
        master(
            "AND2",
            2.0,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("X", PinDirection::Output, Some(table(&[0, 1], 0b1000))),
            ],
        ),
        {
            let mut m = gate1("BUFTRI", 2.0, "X", 0b10);
            m.pins[1].three_state = Some(table(&[0], 0b01));
            m
        },
        // Two blocks with the same ports and no function: they must not pass for each other.
        {
            let mut m = master(
                "BLK1",
                4.0,
                vec![
                    pin("A", PinDirection::Input, None),
                    pin("Y", PinDirection::Output, None),
                ],
            );
            m.class = MasterClass::Block;
            m
        },
        {
            let mut m = master(
                "BLK2",
                8.0,
                vec![
                    pin("A", PinDirection::Input, None),
                    pin("Y", PinDirection::Output, None),
                ],
            );
            m.class = MasterClass::Block;
            m
        },
        master(
            "TRI",
            2.0,
            vec![
                pin("A", PinDirection::Input, None),
                pin("IO", PinDirection::Inout, None),
            ],
        ),
    ];
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// The library set of the tests.
pub fn libset() -> LibSet {
    let masters = cells();
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
        route: craft_db::library::RouteRules::default(),
        name: "opt".into(),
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
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "opt.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A cell of the test library.
pub fn cell(libs: &LibSet, name: &str) -> LibCellId {
    libs.cell(name).unwrap()
}
