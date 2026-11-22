//! A hand-built library with sky130 style cells and netlists made from it. No external files.
#![allow(dead_code)]

use std::sync::Arc;

use sc_core::geom::{Orient, Point};
use sc_core::id::{FootprintId, InstId, LibCellId, ModuleId, NetId, PinId, PortId};
use sc_db::library::{
    ArcKind, ClockGate, DelayKind, FnVar, Footprint, Function, GateEdge, GateTest, Library, Master,
    MasterClass, MasterPin, Nldm, PinDirection, PinThresholds, PinUse, ScanRoles, ScanSource,
    Sense, SeqKind, Sequential, Symmetry, TimingArc,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir, Txn};

fn pin(name: &str, dir: PinDirection, use_: PinUse, function: Option<Function>) -> MasterPin {
    MasterPin {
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

fn input(name: &str) -> MasterPin {
    pin(name, PinDirection::Input, PinUse::Signal, None)
}

fn clock(name: &str) -> MasterPin {
    pin(name, PinDirection::Input, PinUse::Clock, None)
}

fn output(name: &str, f: Option<Function>) -> MasterPin {
    pin(name, PinDirection::Output, PinUse::Signal, f)
}

fn table(vars: &[u16], bits: u64) -> Function {
    Function::TruthTable {
        vars: vars.iter().map(|&v| FnVar::Pin(v)).collect(),
        bits,
    }
}

/// The stored value: a function of the state variable alone.
fn state() -> Function {
    Function::TruthTable {
        vars: vec![FnVar::State(0)],
        bits: 0b10,
    }
}

fn arc(from: u16, to: u16, sense: Sense) -> TimingArc {
    TimingArc {
        from,
        to,
        kind: ArcKind::Combinational,
        sense,
        when: None,
        tables: Arc::new(Nldm::default()),
        fit: None,
        sdf: None,
    }
}

fn master(name: &str, mut pins: Vec<MasterPin>) -> Master {
    pins.sort_by(|a, b| a.name.cmp(&b.name));
    Master {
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
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq: None,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: sc_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: sc_db::library::MasterLowPower::default(),
    }
}

fn seq(kind: SeqKind) -> Sequential {
    Sequential {
        kind,
        clocked_on: None,
        next_state: None,
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: None,
        scan: None,
    }
}

/// The index of pin `name` in a master with sorted pins.
fn ix(m: &Master, name: &str) -> u16 {
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

fn gate2(name: &str, bits: u64) -> Master {
    let mut m = master(
        name,
        vec![
            input("A"),
            input("B"),
            output("X", Some(table(&[0, 1], bits))),
        ],
    );
    m.arcs = vec![arc(0, 2, Sense::Positive), arc(1, 2, Sense::Positive)];
    m
}

fn repeater(name: &str, bits: u64) -> Master {
    let mut m = master(name, vec![input("A"), output("X", Some(table(&[0], bits)))]);
    m.arcs = vec![arc(
        0,
        1,
        if bits == 0b10 {
            Sense::Positive
        } else {
            Sense::Negative
        },
    )];
    m
}

/// The cells: `buf_1`, `inv_1`, `and2_1`, `or2_1`, `dfxtp_1` (CLK D Q), `dfrtp_1` (with
/// RESET_B), `sdfxtp_1` (scan flop: SCD, SCE), `dlxtp_1` (latch), `dlclkp_1` (clock gate with
/// no test pin), `sdlclkp_1` (clock gate with the test pin SCE), `ram_1` (a macro).
fn cells() -> Vec<Master> {
    let mut dff = master(
        "dfxtp_1",
        vec![clock("CLK"), input("D"), output("Q", Some(state()))],
    );
    let mut s = seq(SeqKind::Flop);
    s.clocked_on = Some(table(&[0], 0b10));
    s.next_state = Some(table(&[ix(&dff, "D")], 0b10));
    dff.seq = Some(s);

    // A flop whose output says nothing about the state: the pin that shows it is not known.
    let mut dfu = master("dfu_1", vec![clock("CLK"), input("D"), output("Q", None)]);
    let mut s = seq(SeqKind::Flop);
    s.clocked_on = Some(table(&[0], 0b10));
    s.next_state = Some(table(&[ix(&dfu, "D")], 0b10));
    dfu.seq = Some(s);

    let mut dfr = master(
        "dfrtp_1",
        vec![
            clock("CLK"),
            input("D"),
            input("RESET_B"),
            output("Q", Some(state())),
        ],
    );
    let mut s = seq(SeqKind::Flop);
    s.clocked_on = Some(table(&[ix(&dfr, "CLK")], 0b10));
    s.next_state = Some(table(&[ix(&dfr, "D")], 0b10));
    s.clear = Some(table(&[ix(&dfr, "RESET_B")], 0b01));
    dfr.seq = Some(s);

    let mut sdf = master(
        "sdfxtp_1",
        vec![
            clock("CLK"),
            input("D"),
            input("SCD"),
            input("SCE"),
            output("Q", None),
        ],
    );
    let mut s = seq(SeqKind::Flop);
    s.clocked_on = Some(table(&[ix(&sdf, "CLK")], 0b10));
    let (d, scd, sce) = (ix(&sdf, "D"), ix(&sdf, "SCD"), ix(&sdf, "SCE"));
    // (D & !SCE) | (SCD & SCE) over the variables D, SCD, SCE.
    let mut bits = 0u64;
    for row in 0..8u64 {
        let (vd, vs, ve) = (row & 1, row >> 1 & 1, row >> 2 & 1);
        if (vd == 1 && ve == 0) || (vs == 1 && ve == 1) {
            bits |= 1 << row;
        }
    }
    s.next_state = Some(table(&[d, scd, sce], bits));
    s.scan = Some(ScanRoles {
        scan_in: scd,
        scan_enable: sce,
        enable_active_high: true,
        scan_out: ix(&sdf, "Q"),
        inverted: false,
        functional_next_state: table(&[d], 0b10),
        source: ScanSource::TestCell,
    });
    sdf.seq = Some(s);
    // The same flop with another drive: a resize within the scan family.
    let mut sdf2 = sdf.clone();
    sdf2.name = "sdfxtp_2".into();

    // A scan flop that has only the complement output: a chain through it inverts.
    let mut sdn = master(
        "sdfqn_1",
        vec![
            clock("CLK"),
            input("D"),
            input("SCD"),
            input("SCE"),
            output("QN", None),
        ],
    );
    let mut s = seq(SeqKind::Flop);
    s.clocked_on = Some(table(&[ix(&sdn, "CLK")], 0b10));
    let (d, scd, sce) = (ix(&sdn, "D"), ix(&sdn, "SCD"), ix(&sdn, "SCE"));
    s.next_state = Some(table(&[d, scd, sce], bits));
    s.scan = Some(ScanRoles {
        scan_in: scd,
        scan_enable: sce,
        enable_active_high: true,
        scan_out: ix(&sdn, "QN"),
        inverted: true,
        functional_next_state: table(&[d], 0b10),
        source: ScanSource::TestCell,
    });
    sdn.seq = Some(s);

    // The falling-edge twin of the scan flop.
    let mut sdf_n = master(
        "sdfxtn_1",
        vec![
            clock("CLK"),
            input("D"),
            input("SCD"),
            input("SCE"),
            output("Q", None),
        ],
    );
    let mut s = seq(SeqKind::Flop);
    s.clocked_on = Some(table(&[ix(&sdf_n, "CLK")], 0b01));
    let (d, scd, sce) = (ix(&sdf_n, "D"), ix(&sdf_n, "SCD"), ix(&sdf_n, "SCE"));
    s.next_state = Some(table(&[d, scd, sce], bits));
    s.scan = Some(ScanRoles {
        scan_in: scd,
        scan_enable: sce,
        enable_active_high: true,
        scan_out: ix(&sdf_n, "Q"),
        inverted: false,
        functional_next_state: table(&[d], 0b10),
        source: ScanSource::TestCell,
    });
    sdf_n.seq = Some(s);

    // A multiplexer: X = S ? A1 : A0.
    let mut mux = master(
        "mux2_1",
        vec![input("A0"), input("A1"), input("S"), output("X", None)],
    );
    let mut mb = 0u64;
    for row in 0..8u64 {
        let want = if row >> 2 & 1 == 1 {
            row >> 1 & 1
        } else {
            row & 1
        };
        mb |= want << row;
    }
    let (a0, a1, sel) = (ix(&mux, "A0"), ix(&mux, "A1"), ix(&mux, "S"));
    let xo = ix(&mux, "X");
    mux.pins[usize::from(xo)].function = Some(table(&[a0, a1, sel], mb));

    let mut lat = master(
        "dlxtp_1",
        vec![input("D"), input("GATE"), output("Q", None)],
    );
    let mut s = seq(SeqKind::Latch);
    s.clocked_on = Some(table(&[ix(&lat, "GATE")], 0b10));
    s.next_state = Some(table(&[ix(&lat, "D")], 0b10));
    lat.seq = Some(s);

    let mut icg = master(
        "dlclkp_1",
        vec![clock("CLK"), input("GATE"), output("GCLK", None)],
    );
    let mut s = seq(SeqKind::ClockGate);
    s.clock_gate = Some(ClockGate {
        latch_based: true,
        edge: GateEdge::Rising,
        test: GateTest::Absent,
        observability: false,
        clock: ix(&icg, "CLK"),
        enable: ix(&icg, "GATE"),
        out: ix(&icg, "GCLK"),
        test_pin: None,
        obs_pin: None,
    });
    icg.seq = Some(s);

    let mut sicg = master(
        "sdlclkp_1",
        vec![
            clock("CLK"),
            input("GATE"),
            input("SCE"),
            output("GCLK", None),
        ],
    );
    let mut s = seq(SeqKind::ClockGate);
    s.clock_gate = Some(ClockGate {
        latch_based: true,
        edge: GateEdge::Rising,
        test: GateTest::BeforeLatch,
        observability: false,
        clock: ix(&sicg, "CLK"),
        enable: ix(&sicg, "GATE"),
        out: ix(&sicg, "GCLK"),
        test_pin: Some(ix(&sicg, "SCE")),
        obs_pin: None,
    });
    sicg.seq = Some(s);

    let mut ram = master("ram_1", vec![clock("CLK"), input("A"), output("Q", None)]);
    ram.class = MasterClass::Block;

    let mut v = vec![
        repeater("buf_1", 0b10),
        repeater("inv_1", 0b01),
        gate2("and2_1", 0b1000),
        gate2("or2_1", 0b1110),
        dff,
        dfu,
        dfr,
        sdf,
        sdf2,
        sdn,
        sdf_n,
        mux,
        lat,
        icg,
        sicg,
        ram,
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
        route: sc_db::library::RouteRules::default(),
        name: "dft".into(),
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
        footprints: vec![Footprint { members }],
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "dft.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A design under construction: one top module with the input ports `clk`, `scan_en`,
/// `test_mode`, `rst_n` and `d`, each on a net of the same name.
pub struct World {
    pub db: Db,
    pub top: ModuleId,
}

pub const PORTS: [&str; 5] = ["clk", "scan_en", "test_mode", "rst_n", "d"];

impl World {
    pub fn new() -> World {
        World::with(&PORTS)
    }

    /// A world whose top module has the input ports `ports`.
    pub fn with(ports: &[&str]) -> World {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libset()).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        for n in ports {
            let net = t.add_net(n, top).unwrap();
            let p = t.add_port(top, n, None, PortDir::Input).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let _ = t.commit("world");
        World { db, top }
    }

    pub fn net(&self, name: &str) -> NetId {
        let d = self.db.snapshot().design;
        (0..d.nets.len())
            .map(NetId::new)
            .find(|&n| d.nets.is_alive(n) && self.db.name(*d.nets.name.get(n.raw())) == name)
            .unwrap()
    }

    pub fn port(&self, name: &str) -> PortId {
        let d = self.db.snapshot().design;
        PortId::new(
            (0..d.ports.len())
                .find(|&p| self.db.name(*d.ports.name.get(p)) == name)
                .unwrap(),
        )
    }

    /// Adds nets by name.
    pub fn nets(&mut self, names: &[&str]) {
        let mut t = self.db.begin();
        for n in names {
            t.add_net(n, self.top).unwrap();
        }
        let _ = t.commit("nets");
    }

    /// Adds `name` of `cell` to the top module; each pin is `(pin, net name)`.
    pub fn cell(&mut self, name: &str, cellname: &str, pins: &[(&str, &str)]) -> InstId {
        let nets: Vec<(&str, NetId)> = pins.iter().map(|(p, n)| (*p, self.net(n))).collect();
        let mut t = self.db.begin();
        let i = add_cell(&mut t, self.top, name, cellname, &nets);
        let _ = t.commit("cell");
        i
    }

    /// The pin `port` of `inst`.
    pub fn pin(&self, inst: InstId, port: &str) -> PinId {
        pin_of(&self.db, inst, port)
    }
}

pub fn add_cell(
    t: &mut Txn<'_>,
    module: ModuleId,
    name: &str,
    cellname: &str,
    pins: &[(&str, NetId)],
) -> InstId {
    let c = t.design().libs.as_deref().unwrap().cell(cellname).unwrap();
    let i = t.add_inst(name, module, MasterRef::LibCell(c)).unwrap();
    for (p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(*n)).unwrap();
    }
    t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
        .unwrap();
    i
}

pub fn pin_of(db: &Db, inst: InstId, port: &str) -> PinId {
    let d = db.snapshot().design;
    d.pins_of(inst)
        .into_iter()
        .find(|&p| db.name(*d.pins.port.get(p.raw())) == port)
        .unwrap()
}

/// A record with one chain `chain0` through `cells` (D to Q of each), the scan enable and test
/// mode ports of the world and `rst_n` held.
pub fn record(w: &World, cells: &[InstId]) -> sc_dft::ScanRecord {
    use sc_dft::{Chain, ChainCell, DomainKey, Edge, ModeValues, ScanEnd, ScanRecord, TestPorts};
    ScanRecord {
        ports: TestPorts {
            scan_enable: w.port("scan_en"),
            gated: false,
            test_mode: Some(w.port("test_mode")),
            held: vec![(
                w.port("rst_n"),
                ModeValues {
                    functional: None,
                    shift: true,
                    capture: None,
                },
            )],
        },
        chains: vec![Chain {
            name: "chain0".into(),
            domain: DomainKey {
                clock: w.port("clk"),
                edge: Edge::Rising,
            },
            partition: "p0".into(),
            scan_in: ScanEnd::Port(w.port("d")),
            scan_out: ScanEnd::Port(w.port("d")),
            cells: cells
                .iter()
                .map(|&c| ChainCell {
                    inst: c,
                    si: w.pin(c, "D"),
                    so: w.pin(c, "Q"),
                    inverted: false,
                    fixed: false,
                })
                .collect(),
        }],
        inserted: Vec::new(),
    }
}

pub fn set_record(w: &mut World, rec: sc_dft::ScanRecord) {
    let mut t = w.db.begin();
    t.set_extension(Arc::new(rec)).unwrap();
    let _ = t.commit("record");
    assert!(sc_dft::ScanRecord::of(&w.db.snapshot().design).is_some());
}

/// Three flops in a row, `ff0` to `ff2`, and a record through them.
pub fn three(w: &mut World) -> Vec<InstId> {
    w.nets(&["q0", "q1", "q2"]);
    let f0 = w.cell("ff0", "dfxtp_1", &[("CLK", "clk"), ("D", "d"), ("Q", "q0")]);
    let f1 = w.cell(
        "ff1",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "q0"), ("Q", "q1")],
    );
    let f2 = w.cell(
        "ff2",
        "dfxtp_1",
        &[("CLK", "clk"), ("D", "q1"), ("Q", "q2")],
    );
    let cells = vec![f0, f1, f2];
    let rec = record(w, &cells);
    set_record(w, rec);
    cells
}
