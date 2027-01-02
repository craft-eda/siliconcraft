//! A hand-built library and designs. No external files, no `sc-synth` flow.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    dead_code,
    reason = "test code"
)]

use std::sync::Arc;

use craft_core::geom::Point;
use craft_core::id::{FootprintId, InstId, LibCellId, ModuleId, NetId, PinId, PortId};
use craft_db::library::{
    DelayKind, FnVar, Footprint, Function, Library, Master, MasterClass, MasterPin, PinDirection,
    PinThresholds, PinUse, SeqKind, Sequential, Symmetry,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PortDir, Txn};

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
/// - `AND2`: `A`, `B` to `X`. `ANDN2`: `A` and not `B`.
/// - `HA2`: `A`, `B` to `SUM` and `COUT`.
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
        // A half adder: two outputs, both symmetric in `A` and `B`.
        master(
            "HA2",
            4.0,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("COUT", PinDirection::Output, Some(table(&[0, 1], 0b1000))),
                pin("SUM", PinDirection::Output, Some(table(&[0, 1], 0b0110))),
            ],
        ),
        // `A` and not `B`: the two pins are not interchangeable.
        master(
            "ANDN2",
            2.0,
            vec![
                pin("A", PinDirection::Input, None),
                pin("B", PinDirection::Input, None),
                pin("X", PinDirection::Output, Some(table(&[0, 1], 0b0010))),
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

/// A design under construction.
pub struct World {
    pub db: Db,
    pub libs: LibSet,
}

impl World {
    pub fn new() -> World {
        let libs = libset();
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libs.clone()).unwrap();
        let _ = t.commit("libs");
        World { db, libs }
    }
}

/// An instance of a library cell with its pins on nets.
pub fn inst(
    libs: &LibSet,
    t: &mut Txn<'_>,
    module: ModuleId,
    name: &str,
    cell_name: &str,
    pins: &[(&str, NetId)],
) -> InstId {
    // The cell lies in the scope of the module whose flat path its name starts with.
    let (scope, local) = scope_of_name(t, module, name);
    let i = t
        .add_inst(
            scope,
            local,
            module,
            MasterRef::LibCell(cell(libs, cell_name)),
        )
        .unwrap();
    for &(p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    i
}

/// The scope of `module` whose path is the longest prefix of the flat `name` and the rest of the
/// name, the root and the whole name when there is none: a test builds a design by flat names.
pub fn scope_of_name<'n>(
    t: &Txn<'_>,
    module: ModuleId,
    name: &'n str,
) -> (craft_core::id::ScopeId, &'n str) {
    let d = t.design();
    craft_core::hier_name::scopes(name)
        .find_map(|(prefix, local)| {
            (0..d.scopes.len())
                .map(|i| craft_core::id::ScopeId::new(i + 1))
                .find(|&s| {
                    d.scopes.owner_of(s) == Some(module)
                        && d.scopes
                            .path_of(s)
                            .is_some_and(|p| craft_core::names::NameLookup::name(d, p) == prefix)
                })
                .map(|s| (s, local))
        })
        .unwrap_or((craft_core::id::ScopeId::ROOT, name))
}

/// An instance of a module with its ports on nets.
pub fn sub(
    t: &mut Txn<'_>,
    parent: ModuleId,
    name: &str,
    m: ModuleId,
    pins: &[(&str, NetId)],
) -> InstId {
    let i = t
        .add_inst(craft_db::ROOT_SCOPE, name, parent, MasterRef::Module(m))
        .unwrap();
    for &(p, n) in pins {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(n)).unwrap();
    }
    i
}

/// A port of `m` bound to `net`.
pub fn port(t: &mut Txn<'_>, m: ModuleId, name: &str, dir: PortDir, net: NetId) -> PortId {
    let p = t.add_port(m, name, None, dir).unwrap();
    t.connect_port(p, Some(net)).unwrap();
    p
}

/// The pin of `inst` named `name`.
pub fn pin_of(d: &craft_db::Design, inst: InstId, name: &str) -> PinId {
    use craft_core::names::NameLookup;
    d.pins_of(inst)
        .into_iter()
        .find(|&p| d.name(*d.pins.port.get(p.raw())) == name)
        .unwrap()
}

/// The point used where a position does not matter.
pub fn origin() -> Point {
    Point { x: 0, y: 0 }
}

/// A flat design: the driver `g7` (`INV1`) drives net `a` in `top`; three sinks (`INV1`, pin `A`)
/// read it.
pub struct Flat {
    pub w: World,
    pub top: ModuleId,
    pub input: NetId,
    pub a: NetId,
    pub drv: InstId,
    pub sinks: [InstId; 3],
    /// An unrelated net, driven by `d2`.
    pub other: NetId,
    pub d2: InstId,
    /// A buffer `BUF1` that is already in the design.
    pub bx: InstId,
    /// A net in another module.
    pub foreign: NetId,
    /// A net with two drivers `e1` and `e2` and the sink `sb`.
    pub bus: NetId,
    pub e1: InstId,
    pub sb: InstId,
}

pub fn flat() -> Flat {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let input = t.add_net(craft_db::ROOT_SCOPE, "in", top).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let drv = inst(
        &w.libs,
        &mut t,
        top,
        "g7",
        "INV1",
        &[("A", input), ("Y", a)],
    );
    let sinks =
        [0, 1, 2].map(|i| inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]));
    let other = t.add_net(craft_db::ROOT_SCOPE, "other", top).unwrap();
    let d2 = inst(
        &w.libs,
        &mut t,
        top,
        "d2",
        "INV1",
        &[("A", input), ("Y", other)],
    );
    let bout = t.add_net(craft_db::ROOT_SCOPE, "bout", top).unwrap();
    let bx = inst(
        &w.libs,
        &mut t,
        top,
        "bx",
        "BUF1",
        &[("A", input), ("X", bout)],
    );
    let bus = t.add_net(craft_db::ROOT_SCOPE, "bus", top).unwrap();
    let e1 = inst(
        &w.libs,
        &mut t,
        top,
        "e1",
        "INV1",
        &[("A", input), ("Y", bus)],
    );
    inst(
        &w.libs,
        &mut t,
        top,
        "e2",
        "INV1",
        &[("A", input), ("Y", bus)],
    );
    let sb = inst(&w.libs, &mut t, top, "sb", "INV1", &[("A", bus)]);
    let elsewhere = t.add_module("elsewhere");
    let foreign = t
        .add_net(craft_db::ROOT_SCOPE, "foreign", elsewhere)
        .unwrap();
    let _ = t.commit("flat");
    Flat {
        w,
        top,
        input,
        a,
        drv,
        sinks,
        other,
        d2,
        bx,
        foreign,
        bus,
        e1,
        sb,
    }
}

/// The upward case: the driver `y` is in `m1` and drives `n1`, which is bound to the output port
/// `q`; `top` has net `a` with three sinks and the instance `c1` of `m1`.
pub struct Up {
    pub w: World,
    pub top: ModuleId,
    pub m1: ModuleId,
    pub a: NetId,
    pub n1: NetId,
    pub q: PortId,
    pub y: InstId,
    pub local: InstId,
    pub sinks: [InstId; 3],
    pub c1: InstId,
    /// An unrelated net of `m1`, driven by `dx`.
    pub x: NetId,
    pub dx: InstId,
}

pub fn up() -> Up {
    let mut w = World::new();
    let mut t = w.db.begin();
    let top = t.add_module("top");
    let m1 = t.add_module("m1");
    t.set_top(Some(top)).unwrap();
    let a = t.add_net(craft_db::ROOT_SCOPE, "a", top).unwrap();
    let n1 = t.add_net(craft_db::ROOT_SCOPE, "n1", m1).unwrap();
    let q = port(&mut t, m1, "q", PortDir::Output, n1);
    let y = inst(&w.libs, &mut t, m1, "y", "INV1", &[("Y", n1)]);
    let local = inst(&w.libs, &mut t, m1, "local", "INV1", &[("A", n1)]);
    let sinks =
        [0, 1, 2].map(|i| inst(&w.libs, &mut t, top, &format!("s{i}"), "INV1", &[("A", a)]));
    let c1 = sub(&mut t, top, "c1", m1, &[("q", a)]);
    let x = t.add_net(craft_db::ROOT_SCOPE, "x", m1).unwrap();
    let dx = inst(&w.libs, &mut t, m1, "dx", "INV1", &[("Y", x)]);
    let _ = t.commit("up");
    Up {
        w,
        top,
        m1,
        a,
        n1,
        q,
        y,
        local,
        sinks,
        c1,
        x,
        dx,
    }
}
