//! A hand-built library and clock networks. No external files.
#![allow(clippy::unwrap_used, dead_code, reason = "test code")]

use std::sync::Arc;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{FootprintId, InstId, LayerId, LibCellId, ModuleId, NetId, PinId, PortId};
use craft_db::library::{
    ArcKind, ClockGate, DelayKind, FnVar, Footprint, Function, GateEdge, GateTest, Library, Master,
    MasterClass, MasterPin, Nldm, PinDirection, PinThresholds, PinUse, Sense, SeqKind, Sequential,
    Shape, Symmetry, TimingArc,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir, Txn};

fn pin(
    name: &str,
    dir: PinDirection,
    use_: PinUse,
    function: Option<Function>,
    x: i32,
) -> MasterPin {
    MasterPin {
        must_join_ports: Vec::new(),
        via_in_pin_only: false,
        name: name.into(),
        direction: dir,
        use_,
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
        shapes: vec![Shape {
            mask: None,
            layer: LayerId::new(0),
            rect: Rect {
                lo: Point { x, y: 0 },
                hi: Point { x: x + 2, y: 2 },
            },
        }],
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

fn arc(from: u16, to: u16, kind: ArcKind, sense: Sense) -> TimingArc {
    TimingArc {
        from,
        to,
        kind,
        sense,
        when: None,
        tables: Arc::new(Nldm::default()),
        fit: None,
        sdf: None,
    }
}

fn master(name: &str, pins: Vec<MasterPin>) -> Master {
    let mut pins = pins;
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    Master {
        fixed_mask: false,
        mask_shift: Vec::new(),
        name: name.into(),
        class: MasterClass::Core,
        size: Point { x: 10, y: 10 },
        site: None,
        symmetry: Symmetry::default(),
        area_um2: Some(1.0),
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

/// A repeater `A` to `X` (`bits` 0b10 a buffer, 0b01 an inverter), with its arc.
fn repeater(name: &str, bits: u64) -> Master {
    let mut m = master(
        name,
        vec![
            pin("A", PinDirection::Input, PinUse::Signal, None, 0),
            pin(
                "X",
                PinDirection::Output,
                PinUse::Signal,
                Some(table(&[0], bits)),
                6,
            ),
        ],
    );
    let sense = if bits == 0b10 {
        Sense::Positive
    } else {
        Sense::Negative
    };
    m.arcs = vec![arc(0, 1, ArcKind::Combinational, sense)];
    m
}

/// A multiplexer: `X` is `A1` where `S` is high, else `A0`.
fn mux(name: &str) -> Master {
    let mut m = master(
        name,
        vec![
            pin("A0", PinDirection::Input, PinUse::Signal, None, 0),
            pin("A1", PinDirection::Input, PinUse::Signal, None, 2),
            pin("S", PinDirection::Input, PinUse::Signal, None, 4),
            pin(
                "X",
                PinDirection::Output,
                PinUse::Signal,
                Some(table(&[0, 1, 2], 0b1100_1010)),
                6,
            ),
        ],
    );
    m.arcs = vec![
        arc(0, 3, ArcKind::Combinational, Sense::Positive),
        arc(1, 3, ArcKind::Combinational, Sense::Positive),
        arc(2, 3, ArcKind::Combinational, Sense::Non),
    ];
    m
}

/// A cell with two outputs: `CO` is `A` and `B`, `S` is `A` xor `B`.
fn half_adder() -> Master {
    let mut ha = master(
        "HA",
        vec![
            pin("A", PinDirection::Input, PinUse::Signal, None, 0),
            pin("B", PinDirection::Input, PinUse::Signal, None, 2),
            pin(
                "CO",
                PinDirection::Output,
                PinUse::Signal,
                Some(table(&[0, 1], 0b1000)),
                4,
            ),
            pin(
                "S",
                PinDirection::Output,
                PinUse::Signal,
                Some(table(&[0, 1], 0b0110)),
                6,
            ),
        ],
    );
    ha.arcs = [(0, 2), (1, 2), (0, 3), (1, 3)]
        .map(|(a, y)| arc(a, y, ArcKind::Combinational, Sense::Non))
        .to_vec();
    ha
}

/// The cells: `BUF`, `BUF2` (buffers), `INV` (inverter), `DFF` (`CLK`, `D`, `Q`), `ICG`
/// (`CLK`, `GATE`, `GCLK`), `AND2` (`A`, `B`, `X`), `MUX2`, `MUX2B` (`A0`, `A1`, `S`, `X`), `HA`
/// (`A`, `B`, `CO`, `S`).
fn cells() -> Vec<Master> {
    let mut dff = master(
        "DFF",
        vec![
            pin("CLK", PinDirection::Input, PinUse::Clock, None, 0),
            pin("D", PinDirection::Input, PinUse::Signal, None, 3),
            pin("Q", PinDirection::Output, PinUse::Signal, None, 6),
        ],
    );
    dff.seq = Some(Sequential {
        kind: SeqKind::Flop,
        clocked_on: Some(table(&[0], 0b10)),
        next_state: Some(table(&[1], 0b10)),
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
    });
    dff.arcs = vec![
        arc(0, 1, ArcKind::SetupRising, Sense::Non),
        arc(0, 2, ArcKind::RisingEdge, Sense::Non),
    ];
    let mut icg = master(
        "ICG",
        vec![
            pin("CLK", PinDirection::Input, PinUse::Clock, None, 0),
            pin("GATE", PinDirection::Input, PinUse::Signal, None, 3),
            pin("GCLK", PinDirection::Output, PinUse::Signal, None, 6),
        ],
    );
    icg.seq = Some(Sequential {
        kind: SeqKind::ClockGate,
        clocked_on: None,
        next_state: None,
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: Some(ClockGate {
            latch_based: true,
            edge: GateEdge::Rising,
            test: GateTest::Absent,
            observability: false,
            clock: 0,
            enable: 1,
            out: 2,
            test_pin: None,
            obs_pin: None,
        }),
        scan: None,
    });
    icg.arcs = vec![
        arc(0, 1, ArcKind::SetupRising, Sense::Non),
        arc(0, 2, ArcKind::Combinational, Sense::Positive),
    ];
    let mut and2 = master(
        "AND2",
        vec![
            pin("A", PinDirection::Input, PinUse::Signal, None, 0),
            pin("B", PinDirection::Input, PinUse::Signal, None, 3),
            pin(
                "X",
                PinDirection::Output,
                PinUse::Signal,
                Some(table(&[0, 1], 0b1000)),
                6,
            ),
        ],
    );
    and2.arcs = vec![
        arc(0, 2, ArcKind::Combinational, Sense::Positive),
        arc(1, 2, ArcKind::Combinational, Sense::Positive),
    ];
    let mut v = vec![
        mux("MUX2"),
        mux("MUX2B"),
        half_adder(),
        repeater("BUF", 0b10),
        repeater("BUF2", 0b10),
        repeater("INV", 0b01),
        dff,
        icg,
        and2,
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
        name: "ctree".into(),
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
        layers: ["m1", "via1", "m2"]
            .iter()
            .map(|n| craft_db::library::Layer {
                masks: None,
                name: (*n).into(),
                kind: if *n == "via1" {
                    craft_db::library::LayerKind::Cut
                } else {
                    craft_db::library::LayerKind::Routing
                },
                direction: None,
                pitch: Point { x: 10, y: 10 },
                offset: Point { x: 0, y: 0 },
                width: 2,
                r_kohm_per_um: None,
                c_ff_per_um: None,
                via_r_kohm: None,
            })
            .collect(),
        sites: Vec::new(),
        masters,
        families: Vec::new(),
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "ctree.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A design under construction: one top module with a clock port `clk` on net `clk`.
pub struct World {
    pub db: Db,
    pub top: ModuleId,
    pub clk_port: PortId,
    pub clk: NetId,
}

impl World {
    /// The design with the library and the clock port.
    pub fn new() -> World {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libset()).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let clk = t.add_net(craft_db::ROOT_SCOPE, "clk", top).unwrap();
        let clk_port = t.add_port(top, "clk", None, PortDir::Input).unwrap();
        t.connect_port(clk_port, Some(clk)).unwrap();
        let _ = t.commit("world");
        World {
            db,
            top,
            clk_port,
            clk,
        }
    }
}

/// Adds instance `name` of `cell` at (`x`, `y`) with its pins on the given nets.
pub fn cell(
    t: &mut Txn<'_>,
    top: ModuleId,
    name: &str,
    cellname: &str,
    pins: &[(&str, Option<NetId>)],
    at: (i32, i32),
) -> InstId {
    let c = t.design().libs.as_deref().unwrap().cell(cellname).unwrap();
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(c))
        .unwrap();
    for (p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, *n).unwrap();
    }
    t.place(
        i,
        Point { x: at.0, y: at.1 },
        Orient::N,
        PlaceStatus::Placed,
    )
    .unwrap();
    i
}

/// The pin `port` of `inst`.
pub fn pin_of(db: &Db, inst: InstId, port: &str) -> PinId {
    let d = db.snapshot().design;
    d.pins_of(inst)
        .into_iter()
        .find(|&p| db.name(*d.pins.port.get(p.raw())) == port)
        .unwrap()
}

/// The flat names of the cells of the design and their nets: a sorted text view.
pub fn view(db: &Db) -> Vec<String> {
    let d = db.snapshot().design;
    let v = craft_db::view::view(
        &d,
        craft_db::view::ViewOpts {
            sorted: true,
            connected_only: false,
        },
    );
    v.into_iter()
        .flat_map(|(m, l)| l.into_iter().map(move |x| format!("{m}: {x}")))
        .collect()
}
