//! The clock tracer on a hand-built netlist: a clock gate whose enable is constant 0.
#![allow(clippy::unwrap_used, reason = "tests")]

mod function;
mod roots;

use std::sync::Arc;

use craft_core::geom::{Orient, Point};
use craft_core::id::{FootprintId, LibCellId, PortId};
use craft_db::library::{
    ClockGate, DelayKind, FnVar, Footprint, Function, GateEdge, GateTest, Library, Master,
    MasterClass, MasterPin, PinDirection, PinUse, SeqKind, Sequential, Symmetry,
};
use craft_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_netlist_logic::model::Model;
use sc_netlist_logic::propagate::propagate;
use sc_netlist_logic::trace::{Kind, Traced, Tracer};
use sc_netlist_logic::value::V3;

fn pin(name: &str, dir: PinDirection, use_: PinUse, function: Option<Function>) -> MasterPin {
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
        thresholds: craft_db::library::PinThresholds::default(),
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

fn master(name: &str, mut pins: Vec<MasterPin>, seq: Option<Sequential>) -> Master {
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
        vt_class: None,
        estimated: false,
        buses: Vec::new(),
        pins,
        obstructions: Vec::new(),
        seq,
        arcs: Vec::new(),
        family: None,
        footprint: FootprintId::new(0),
        io: None,
        frame: craft_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: craft_db::library::MasterLowPower::default(),
        fixed_mask: false,
        mask_shift: Vec::new(),
    }
}

fn ix(m: &Master, name: &str) -> u16 {
    u16::try_from(m.pins.iter().position(|p| p.name == name).unwrap()).unwrap()
}

fn sequential(kind: SeqKind) -> Sequential {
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

/// A flop `CLK D Q`, rising (`clock_bits` 0b10) or falling (0b01).
fn flop(name: &str, clock_bits: u64) -> Master {
    let state = Function::TruthTable {
        vars: vec![FnVar::State(0)],
        bits: 0b10,
    };
    let pins = vec![
        pin("CLK", PinDirection::Input, PinUse::Clock, None),
        pin("D", PinDirection::Input, PinUse::Signal, None),
        pin("Q", PinDirection::Output, PinUse::Signal, Some(state)),
    ];
    let mut m = master(name, pins, None);
    let mut s = sequential(SeqKind::Flop);
    s.clocked_on = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(ix(&m, "CLK"))],
        bits: clock_bits,
    });
    s.next_state = Some(Function::TruthTable {
        vars: vec![FnVar::Pin(ix(&m, "D"))],
        bits: 0b10,
    });
    m.seq = Some(s);
    m
}

/// A clock gate `CLK GATE GCLK` with no test pin.
fn icg() -> Master {
    let pins = vec![
        pin("CLK", PinDirection::Input, PinUse::Clock, None),
        pin("GATE", PinDirection::Input, PinUse::Signal, None),
        pin("GCLK", PinDirection::Output, PinUse::Signal, None),
    ];
    let mut m = master("icg_1", pins, None);
    let mut s = sequential(SeqKind::ClockGate);
    s.clock_gate = Some(ClockGate {
        latch_based: true,
        edge: GateEdge::Rising,
        test: GateTest::Absent,
        observability: false,
        clock: ix(&m, "CLK"),
        enable: ix(&m, "GATE"),
        out: ix(&m, "GCLK"),
        test_pin: None,
        obs_pin: None,
    });
    m.seq = Some(s);
    m
}

/// A buffer or an inverter `A Y` with its timing arc, so that a clock passes it.
fn repeater(name: &str, inverts: bool) -> Master {
    let f = Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: if inverts { 0b01 } else { 0b10 },
    };
    let pins = vec![
        pin("A", PinDirection::Input, PinUse::Signal, None),
        pin("Y", PinDirection::Output, PinUse::Signal, Some(f)),
    ];
    let mut m = master(name, pins, None);
    m.arcs.push(craft_db::library::TimingArc {
        from: 0,
        to: 1,
        kind: craft_db::library::ArcKind::Combinational,
        sense: if inverts {
            craft_db::library::Sense::Negative
        } else {
            craft_db::library::Sense::Positive
        },
        when: None,
        tables: Arc::new(craft_db::library::Nldm::default()),
        fit: None,
        sdf: None,
    });
    m
}

/// A cell `A0.. Y` with a valid placeholder function; `libset` replaces it with one the reader
/// would refuse.
fn unreadable(name: &str, n: usize) -> Master {
    let mut pins: Vec<MasterPin> = (0..n)
        .map(|i| pin(&format!("A{i}"), PinDirection::Input, PinUse::Signal, None))
        .collect();
    let f = Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b10,
    };
    pins.push(pin("Y", PinDirection::Output, PinUse::Signal, Some(f)));
    master(name, pins, None)
}

fn libset() -> LibSet {
    let mut masters = vec![
        flop("dff_1", 0b10),
        icg(),
        repeater("buf_1", false),
        repeater("inv_1", true),
        unreadable("aig_bad_1", 1),
        unreadable("tt_wide_1", 7),
    ];
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        route: craft_db::library::RouteRules::default(),
        name: "gating".into(),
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
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: craft_db::library::LibraryExtra::default(),
    };
    let mut set = LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "gating.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap();
    // In memory, past the check of the reader: an AIG literal naming a node the function does not
    // have, and a table of seven variables.
    let lib = Arc::get_mut(&mut set.libs[0].library).unwrap();
    for m in &mut lib.masters {
        let vars: Vec<FnVar> = (0..m.pins.len() - 1)
            .map(|i| FnVar::Pin(u16::try_from(i).unwrap()))
            .collect();
        let y = m.pins.iter_mut().find(|p| p.name == "Y");
        match (m.name.as_str(), y) {
            ("aig_bad_1", Some(y)) => {
                y.function = Some(Function::Aig(craft_db::library::Aig {
                    vars,
                    ands: Vec::new(),
                    output: 10,
                }));
            }
            ("tt_wide_1", Some(y)) => {
                y.function = Some(Function::TruthTable {
                    vars,
                    bits: u64::MAX,
                });
            }
            _ => {}
        }
    }
    set
}

/// `clk` through the gate `g` (enable `en`) to the flop `f`; returns the database and the port
/// `en`.
fn world() -> (Db, craft_core::id::ModuleId, PortId) {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut en_port = None;
    for n in ["clk", "en", "d"] {
        let net = t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
        let p = t.add_port(top, n, None, PortDir::Input).unwrap();
        t.connect_port(p, Some(net)).unwrap();
        if n == "en" {
            en_port = Some(p);
        }
    }
    let net = |t: &mut craft_db::Txn<'_>, n: &str| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
    let gclk = net(&mut t, "gclk");
    let q = net(&mut t, "q");
    let named = |t: &craft_db::Txn<'_>, name: &str| {
        let d = t.design();
        (0..d.nets.len())
            .map(craft_core::id::NetId::new)
            .find(|&n| d.nets.is_alive(n) && d.net_name(n) == name)
            .unwrap()
    };
    let (clk, en, dd) = (named(&t, "clk"), named(&t, "en"), named(&t, "d"));
    for (name, master, pins) in [
        (
            "g",
            "icg_1",
            vec![("CLK", clk), ("GATE", en), ("GCLK", gclk)],
        ),
        ("f", "dff_1", vec![("CLK", gclk), ("D", dd), ("Q", q)]),
    ] {
        let c = t.design().libs.as_deref().unwrap().cell(master).unwrap();
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(c))
            .unwrap();
        for (p, n) in pins {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
            .unwrap();
    }
    let _ = t.commit("world");
    (db, top, en_port.unwrap())
}

#[test]
fn a_gate_with_a_constant_zero_enable_stops_a_clock_and_is_followed_in_the_working_design() {
    let (db, top, en) = world();
    let snap = db.snapshot();
    let d = &snap.design;
    let m = Model::new(d, d.libs.as_deref().unwrap(), top).unwrap();
    let vals = propagate(&m, &[(en, false)]).unwrap();
    let flop = m.mods[0]
        .insts
        .iter()
        .copied()
        .find(|&i| m.master(i).is_some_and(|x| x.name == "dff_1"))
        .unwrap();
    let master = m.master(flop).unwrap();
    let clk_pin = usize::from(
        sc_netlist_logic::trace::clock_edge(
            master.seq.as_ref().unwrap().clocked_on.as_ref().unwrap(),
        )
        .unwrap()
        .0,
    );
    let net = m
        .pin_map(flop, master)
        .get(clk_pin)
        .copied()
        .flatten()
        .and_then(|p| m.pin_net(p))
        .unwrap();
    let mut t = Tracer::new(&m, &vals, 1000);
    // A shift clock does not pass a gate that stays closed.
    let stopped = t.trace(Kind::Clock, 0, net).unwrap();
    assert!(
        matches!(&stopped, Traced::Stop(why) if why.contains("a clock gate with no test enable that is not open in shift")),
        "{stopped:?}"
    );
    // The working design follows the gate whatever its enable and names it.
    let through = t.trace(Kind::ClockThroughGates, 0, net).unwrap();
    assert!(
        matches!(
            through,
            Traced::Port {
                inverted: false,
                ..
            }
        ),
        "{through:?}"
    );
    assert_eq!(t.gates.len(), 1);
}

/// The cell `master` with its inputs on ports and its output on the net `y`; returns the
/// database and the top module.
fn lone(master: &str, n: usize) -> (Db, craft_core::id::ModuleId) {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let cell = t.design().libs.as_deref().unwrap().cell(master).unwrap();
    let inst = t
        .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(cell))
        .unwrap();
    let mut pins: Vec<String> = (0..n).map(|k| format!("A{k}")).collect();
    pins.push("Y".into());
    for name in pins {
        let net = t.add_net(craft_db::ROOT_SCOPE, &name, top).unwrap();
        let pin = t.add_pin(inst, &name).unwrap();
        t.connect(pin, Some(net)).unwrap();
        if name != "Y" {
            let port = t.add_port(top, &name, None, PortDir::Input).unwrap();
            t.connect_port(port, Some(net)).unwrap();
        }
    }
    t.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
        .unwrap();
    let _ = t.commit("lone");
    (db, top)
}

/// The value `refine` gives the output of `master` with `n` free inputs and the nets it lists
/// as undecided.
fn refined(master: &str, n: usize) -> (V3, Vec<String>) {
    let (db, top) = lone(master, n);
    let snap = db.snapshot();
    let design = &snap.design;
    let m = Model::new(design, design.libs.as_deref().unwrap(), top).unwrap();
    let vals = propagate(&m, &[]).unwrap();
    let y = (0..design.nets.len())
        .map(craft_core::id::NetId::new)
        .find(|&x| design.nets.is_alive(x) && design.net_name(x) == "Y")
        .and_then(|x| m.mods[0].net_ix(x))
        .unwrap();
    let mut tracer = Tracer::new(&m, &vals, 1000);
    let val = tracer.refine(0, y).unwrap();
    (val, tracer.undecided.clone())
}

#[test]
fn an_aig_literal_naming_a_missing_node_leaves_the_net_undecided_and_asserts_no_constant() {
    let (v, undecided) = refined("aig_bad_1", 1);
    assert_eq!(v, V3::X);
    assert_eq!(undecided, ["Y"]);
}

#[test]
fn a_truth_table_of_seven_variables_leaves_the_net_undecided() {
    let (v, undecided) = refined("tt_wide_1", 7);
    assert_eq!(v, V3::X);
    assert_eq!(undecided, ["Y"]);
}
