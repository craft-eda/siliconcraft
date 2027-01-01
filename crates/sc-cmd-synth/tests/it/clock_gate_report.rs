//! `synth.report_clock_gating` on a hand-built netlist and the record of the stage `clock_gating`.
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; t, m, n, d read best as one letter"
)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sc_api::command::{ErasedCommand, Registry};
use sc_api::knob::{KnobDef, KnobValue};
use sc_core::geom::{Orient, Point};
use sc_core::id::{FootprintId, InstId, LibCellId, ModuleId, NetId};
use sc_db::library::{
    ClockGate, DelayKind, FnVar, Footprint, Function, GateEdge, GateTest, Library, Master,
    MasterClass, MasterPin, PinDirection, PinUse, SeqKind, Sequential, Symmetry,
};
use sc_db::{Db, LibSet, LoadedLib, MasterRef, PlaceStatus, PortDir};
use sc_kernel::Ctx;
use sc_synth::{ClassCount, ClockGateRecord, GateClass, GateReport};
use serde_json::{Value, json};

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
        thresholds: sc_db::library::PinThresholds::default(),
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
        frame: sc_db::library::MasterFrame::default(),
        leakage_nw: None,
        leakage_states: Vec::new(),
        low_power: sc_db::library::MasterLowPower::default(),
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

/// A buffer `A Y` with its timing arc, so that a clock passes it.
fn buffer() -> Master {
    let f = Function::TruthTable {
        vars: vec![FnVar::Pin(0)],
        bits: 0b10,
    };
    let pins = vec![
        pin("A", PinDirection::Input, PinUse::Signal, None),
        pin("Y", PinDirection::Output, PinUse::Signal, Some(f)),
    ];
    let mut m = master("buf_1", pins, None);
    m.arcs.push(sc_db::library::TimingArc {
        from: 0,
        to: 1,
        kind: sc_db::library::ArcKind::Combinational,
        sense: sc_db::library::Sense::Positive,
        when: None,
        tables: Arc::new(sc_db::library::Nldm::default()),
        fit: None,
        sdf: None,
    });
    m
}

/// A black box `A Y Z`: two outputs and no arc, so no clock passes it.
fn black_box() -> Master {
    let pins = vec![
        pin("A", PinDirection::Input, PinUse::Signal, None),
        pin("Y", PinDirection::Output, PinUse::Signal, None),
        pin("Z", PinDirection::Output, PinUse::Signal, None),
    ];
    master("bb_1", pins, None)
}

fn libset() -> LibSet {
    let mut masters = vec![
        flop("dff_1", 0b10),
        flop("dffn_1", 0b01),
        icg(),
        buffer(),
        black_box(),
    ];
    masters.sort_by(|a, b| a.name.cmp(&b.name));
    let members = (0..masters.len())
        .map(|i| LibCellId::new(u32::try_from(i).unwrap()))
        .collect();
    let library = Library {
        route: sc_db::library::RouteRules::default(),
        name: "gating".into(),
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
        fixed_mask: false,
        mask_shift: Vec::new(),
        rcx_rules: None,
        rc_model: None,
        extra: sc_db::library::LibraryExtra::default(),
    };
    LibSet::from_libraries(
        "tt",
        vec![LoadedLib {
            path: "gating.sclib".into(),
            digest: [0; 32],
            library: Arc::new(library),
        }],
    )
    .unwrap()
}

/// A top module with the input ports `clk`, `en1`, `en2` and `d`, each on a net of its name.
struct World {
    db: Db,
    top: ModuleId,
}

impl World {
    fn new() -> World {
        let mut db = Db::new();
        let mut t = db.begin();
        t.set_libs(libset()).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        for n in ["clk", "en1", "en2", "d"] {
            let net = t.add_net(sc_db::ROOT_SCOPE, n, top).unwrap();
            let p = t.add_port(top, n, None, PortDir::Input).unwrap();
            t.connect_port(p, Some(net)).unwrap();
        }
        let _ = t.commit("world");
        World { db, top }
    }

    fn net(&mut self, name: &str) -> NetId {
        let mut t = self.db.begin();
        let n = t.add_net(sc_db::ROOT_SCOPE, name, self.top).unwrap();
        let _ = t.commit("net");
        n
    }

    fn named(&self, name: &str) -> NetId {
        let d = self.db.snapshot().design;
        (0..d.nets.len())
            .map(NetId::new)
            .find(|&n| d.nets.is_alive(n) && d.net_name(n) == name)
            .unwrap()
    }

    fn cell(&mut self, name: &str, master: &str, pins: &[(&str, &str)]) -> InstId {
        let nets: Vec<(String, NetId)> = pins
            .iter()
            .map(|(p, n)| ((*p).to_owned(), self.named(n)))
            .collect();
        let mut t = self.db.begin();
        let c = t.design().libs.as_deref().unwrap().cell(master).unwrap();
        let i = t
            .add_inst(sc_db::ROOT_SCOPE, name, self.top, MasterRef::LibCell(c))
            .unwrap();
        for (p, n) in &nets {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(*n)).unwrap();
        }
        t.place(i, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
            .unwrap();
        let _ = t.commit("cell");
        i
    }

    fn flops(&mut self, prefix: &str, master: &str, clock: &str, n: usize) {
        for i in 0..n {
            let q = format!("{prefix}_q{i}");
            self.net(&q);
            self.cell(
                &format!("{prefix}{i}"),
                master,
                &[("CLK", clock), ("D", "d"), ("Q", &q)],
            );
        }
    }
}

#[derive(Default)]
struct Collect {
    commands: BTreeMap<&'static str, Box<dyn ErasedCommand<Ctx>>>,
    knobs: Vec<KnobDef>,
}

impl Registry<Ctx> for Collect {
    fn enter(&mut self, _: &'static str) {}

    fn add(&mut self, cmd: Box<dyn ErasedCommand<Ctx>>) {
        self.commands.insert(cmd.meta().id, cmd);
    }

    fn add_knobs(&mut self, defs: Vec<KnobDef>) {
        self.knobs.extend(defs);
    }

    fn add_codes(&mut self, _: &[sc_api::diag::CodeInfo]) {}
}

/// The record of a run of the stage: `no_enable` bits and `falling_edge` bits in module `top`.
fn record(no_enable: u64, falling_edge: u64) -> ClockGateRecord {
    let count = |bits| ClassCount {
        bits,
        first: Vec::new(),
    };
    let report = GateReport {
        classes: vec![(
            "top".to_owned(),
            BTreeMap::from([
                (GateClass::Grouped, count(12)),
                (GateClass::NoEnable, count(no_enable)),
                (GateClass::FallingEdge, count(falling_edge)),
            ]),
        )],
        ..GateReport::default()
    };
    ClockGateRecord::of_report(&report)
}

/// Runs `synth.report_clock_gating` on the design of `w` with the record `rec` of the stage.
fn run(
    mut w: World,
    rec: Option<ClockGateRecord>,
) -> (Ctx, Result<Value, sc_api::diag::Diagnostic>) {
    if let Some(rec) = rec {
        let mut t = w.db.begin();
        t.set_extension(Arc::new(rec)).unwrap();
        let _ = t.commit("record");
    }
    run_db(w.db)
}

/// Runs `synth.report_clock_gating` on `db`.
fn run_db(db: Db) -> (Ctx, Result<Value, sc_api::diag::Diagnostic>) {
    use sc_api::knob::Knobs as _;
    let mut reg = Collect::default();
    sc_cmd_synth::register(&mut reg);
    reg.knobs.extend(sc_sat::SatKnobs::defs());
    let mut ctx = Ctx::new(db);
    for d in &reg.knobs {
        ctx.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    ctx.env
        .knobs
        .insert("run.self_check".to_owned(), KnobValue::Bool(true));
    let out = reg.commands["synth.report_clock_gating"].run_json(&mut ctx, json!({}));
    (ctx, out)
}

/// Eight flops behind the gate `g1`, four behind the gate `g2` that `g1` clocks, three flops on
/// the clock itself and one on its falling edge.
fn design() -> World {
    let mut w = World::new();
    w.net("gclk1");
    w.net("gclk2");
    w.cell(
        "g1",
        "icg_1",
        &[("CLK", "clk"), ("GATE", "en1"), ("GCLK", "gclk1")],
    );
    w.cell(
        "g2",
        "icg_1",
        &[("CLK", "gclk1"), ("GATE", "en2"), ("GCLK", "gclk2")],
    );
    w.flops("a", "dff_1", "gclk1", 8);
    w.flops("b", "dff_1", "gclk2", 4);
    w.flops("c", "dff_1", "clk", 3);
    w.flops("n", "dffn_1", "clk", 1);
    w
}

#[test]
fn the_report_counts_gated_bits_levels_and_reasons() {
    let (mut ctx, out) = run(design(), Some(record(3, 1)));
    let out = out.unwrap();
    assert_eq!(out["flop_bits"], 16, "{out}");
    assert_eq!(out["gated_bits"], 12, "{out}");
    assert_eq!(out["gated_share"], 0.75, "{out}");
    assert_eq!(out["gates"], 2, "{out}");
    assert_eq!(out["max_level"], 2, "{out}");
    assert_eq!(out["levels"], json!({"1": 8, "2": 4}), "{out}");
    assert_eq!(
        out["flops_per_gate"],
        json!({"min": 4, "median": 6.0, "max": 8}),
        "{out}"
    );
    assert_eq!(out["reasons_recorded"], true, "{out}");
    assert_eq!(
        out["ungated_reasons"],
        json!([
            {"name": "no_enable", "bits": 3},
            {"name": "falling_edge", "bits": 1}
        ]),
        "{out}"
    );
    assert_eq!(out["not_traced_bits"], 0, "{out}");
    let (_, metrics) = ctx.env.events.take_sorted();
    let got: Vec<(&str, f64)> = metrics.iter().map(|m| (m.name.as_str(), m.value)).collect();
    for want in [
        ("synth.report_clock_gating.flop_bits", 16.0),
        ("synth.report_clock_gating.gated_share", 0.75),
        ("synth.report_clock_gating.max_level", 2.0),
        ("synth.report_clock_gating.levels.1", 8.0),
        ("synth.report_clock_gating.levels.2", 4.0),
        ("synth.report_clock_gating.flops_per_gate_median", 6.0),
    ] {
        assert!(got.contains(&want), "{want:?} not in {got:?}");
    }
}

#[test]
fn the_hold_classes_are_in_the_record_and_the_report() {
    let count = |bits| ClassCount {
        bits,
        first: Vec::new(),
    };
    let report = GateReport {
        classes: vec![(
            "top".to_owned(),
            BTreeMap::from([
                (GateClass::Grouped, count(12)),
                (GateClass::HoldSkipped, count(1)),
                (GateClass::HoldUndecided, count(2)),
                (GateClass::NoHold, count(3)),
            ]),
        )],
        ..GateReport::default()
    };
    let rec = ClockGateRecord::of_report(&report);
    assert_eq!(rec.total(GateClass::HoldSkipped), 1);
    assert_eq!(rec.total(GateClass::HoldUndecided), 2);
    assert_eq!(rec.total(GateClass::NoHold), 3);
    assert_eq!(
        rec.rows(),
        vec![
            ("top".to_owned(), GateClass::Grouped, 12),
            ("top".to_owned(), GateClass::HoldSkipped, 1),
            ("top".to_owned(), GateClass::HoldUndecided, 2),
            ("top".to_owned(), GateClass::NoHold, 3),
        ]
    );
    let (_, out) = run(design(), Some(rec));
    let out = out.unwrap();
    assert_eq!(
        out["ungated_reasons"],
        json!([
            {"name": "hold_skipped", "bits": 1},
            {"name": "hold_undecided", "bits": 2},
            {"name": "no_hold", "bits": 3}
        ]),
        "{out}"
    );
}

#[test]
fn without_the_record_the_reasons_are_left_out_and_said_so() {
    let (_, out) = run(design(), None);
    let out = out.unwrap();
    assert_eq!(out["reasons_recorded"], false, "{out}");
    assert_eq!(out["ungated_reasons"], json!([]), "{out}");
    assert_eq!(out["gated_bits"], 12, "{out}");
}

fn diags_of(ctx: &mut Ctx, code: &str) -> Vec<String> {
    let (diags, _) = ctx.env.events.take_sorted();
    diags
        .into_iter()
        .map(|(_, _, d)| d)
        .filter(|d| d.code().as_str() == code)
        .map(|d| d.message.clone())
        .collect()
}

/// The module `name` with the ports `clk` and `d` and `flops` flops on `clk`; returns its id.
fn leaf_module(t: &mut sc_db::Txn<'_>, name: &str, flops: usize) -> ModuleId {
    let m = t.add_module(name);
    for n in ["clk", "d"] {
        let net = t.add_net(sc_db::ROOT_SCOPE, n, m).unwrap();
        let p = t.add_port(m, n, None, PortDir::Input).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    add_flops(t, m, "f", "dff_1", "clk", flops);
    m
}

fn net_of(t: &sc_db::Txn<'_>, m: ModuleId, name: &str) -> NetId {
    let d = t.design();
    (0..d.nets.len())
        .map(NetId::new)
        .find(|&n| d.nets.is_alive(n) && *d.nets.parent.get(n.raw()) == m && d.net_name(n) == name)
        .unwrap()
}

fn add_flops(
    t: &mut sc_db::Txn<'_>,
    m: ModuleId,
    prefix: &str,
    master: &str,
    clock: &str,
    n: usize,
) {
    let c = t.design().libs.as_deref().unwrap().cell(master).unwrap();
    let clk = net_of(t, m, clock);
    let d = net_of(t, m, "d");
    for i in 0..n {
        let q = t
            .add_net(sc_db::ROOT_SCOPE, &format!("{prefix}_q{i}"), m)
            .unwrap();
        let inst = t
            .add_inst(
                sc_db::ROOT_SCOPE,
                &format!("{prefix}{i}"),
                m,
                MasterRef::LibCell(c),
            )
            .unwrap();
        for (p, net) in [("CLK", clk), ("D", d), ("Q", q)] {
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        t.place(inst, Point { x: 0, y: 0 }, Orient::N, PlaceStatus::Unplaced)
            .unwrap();
    }
}

/// An instance `name` of `module` in `parent`, its `clk` and `d` on the nets of those names.
fn add_module_inst(t: &mut sc_db::Txn<'_>, parent: ModuleId, name: &str, module: ModuleId) {
    let clk = net_of(t, parent, "clk");
    let d = net_of(t, parent, "d");
    let i = t
        .add_inst(sc_db::ROOT_SCOPE, name, parent, MasterRef::Module(module))
        .unwrap();
    for (p, net) in [("clk", clk), ("d", d)] {
        let pin = t.add_pin(i, p).unwrap();
        t.connect(pin, Some(net)).unwrap();
    }
}

#[test]
fn a_shared_module_is_not_traced_and_leaves_the_share_denominator() {
    let mut w = World::new();
    w.net("gclk1");
    w.cell(
        "g1",
        "icg_1",
        &[("CLK", "clk"), ("GATE", "en1"), ("GCLK", "gclk1")],
    );
    w.flops("a", "dff_1", "gclk1", 3);
    let mut t = w.db.begin();
    let sub = leaf_module(&mut t, "sub", 2);
    add_module_inst(&mut t, w.top, "u1", sub);
    add_module_inst(&mut t, w.top, "u2", sub);
    let _ = t.commit("sub");
    let (mut ctx, out) = run(w, None);
    let out = out.unwrap();
    // Three gated flops of the top and the two of `sub`, which has two instances.
    assert_eq!(out["flop_bits"], 5, "{out}");
    assert_eq!(out["unanalysed_bits"], 2, "{out}");
    assert_eq!(out["gated_bits"], 3, "{out}");
    assert_eq!(out["gated_share"], 1.0, "{out}");
    assert_eq!(
        diags_of(&mut ctx, "APP1476"),
        [
            "2 flop bits are in modules that several instances share, or below one, and are not traced"
        ]
    );
}

#[test]
fn a_module_below_a_shared_module_is_not_traced_either() {
    let mut w = World::new();
    let mut t = w.db.begin();
    let leaf = leaf_module(&mut t, "leaf", 2);
    let mid = leaf_module(&mut t, "mid", 1);
    add_module_inst(&mut t, mid, "l", leaf);
    add_module_inst(&mut t, w.top, "m1", mid);
    add_module_inst(&mut t, w.top, "m2", mid);
    let _ = t.commit("hier");
    w.flops("c", "dff_1", "clk", 1);
    let (mut ctx, out) = run(w, None);
    let out = out.unwrap();
    // `leaf` has one instance but lies below `mid`, which has two: its two flops and the one of
    // `mid` are not traced, the one of the top is.
    assert_eq!(out["flop_bits"], 4, "{out}");
    assert_eq!(out["unanalysed_bits"], 3, "{out}");
    assert_eq!(out["not_traced_bits"], 0, "{out}");
    assert_eq!(diags_of(&mut ctx, "APP1476").len(), 1);
}

#[test]
fn a_design_without_a_top_is_app1475() {
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libset()).unwrap();
    let _ = t.commit("libs");
    let (_, out) = run_db(db);
    let e = out.unwrap_err();
    assert_eq!(e.code().as_str(), "APP1475");
    assert_eq!(e.message, "the design has no top module");
}

#[test]
fn a_design_without_a_library_set_is_app1477() {
    let (_, out) = run_db(Db::new());
    let e = out.unwrap_err();
    assert_eq!(e.code().as_str(), "APP1477");
    assert_eq!(
        e.message,
        "the design holds no library set: run `lib.load` first"
    );
}

/// Flops over the size of a chunk, behind two gates in two modules of different shape.
fn big() -> World {
    let mut w = World::new();
    w.net("gclk1");
    w.cell(
        "g1",
        "icg_1",
        &[("CLK", "clk"), ("GATE", "en1"), ("GCLK", "gclk1")],
    );
    let mut t = w.db.begin();
    add_flops(&mut t, w.top, "a", "dff_1", "gclk1", 2600);
    add_flops(&mut t, w.top, "c", "dff_1", "clk", 2500);
    add_flops(&mut t, w.top, "n", "dffn_1", "clk", 7);
    let _ = t.commit("flops");
    w
}

#[test]
fn the_report_of_a_flat_design_is_the_same_at_one_and_eight_threads() {
    let at = |threads| sc_kernel::run_at(threads, || run(big(), None).1.unwrap()).unwrap();
    let one = at(1);
    assert_eq!(one["flop_bits"], 5107, "{one}");
    assert_eq!(one["gated_bits"], 2600, "{one}");
    assert_eq!(one["levels"], json!({"1": 2600}), "{one}");
    assert_eq!(
        one["flops_per_gate"],
        json!({"min": 2600, "median": 2600.0, "max": 2600}),
        "{one}"
    );
    assert_eq!(one, at(8));
}

// The clock roots of the constraints.

use sc_db::constraints::{Cmd, Constraint, ObjSpec, Query, QueryKind, SrcSpan};

/// A `create_clock` on the objects of `kind` named `names`, as a stored command.
fn clock_on(name: &str, kind: QueryKind, names: &[&str]) -> Constraint {
    let at = SrcSpan { start: 0, end: 0 };
    let q = Query::plain(kind, names.iter().map(|n| (*n).to_owned()).collect(), at);
    Constraint {
        file: 0,
        at,
        cmd: Cmd::CreateClock {
            name: Some(name.to_owned()),
            period: 10.0,
            waveform: None,
            sources: vec![ObjSpec::Query(q)],
            add: false,
        },
    }
}

fn pins_clock(name: &str, pins: &[&str]) -> Constraint {
    clock_on(name, QueryKind::Pins, pins)
}

/// Stores `cmds` as a file `file` of `mode`.
fn constrain(w: &mut World, file: &str, mode: &str, cmds: Vec<Constraint>) {
    let mut t = w.db.begin();
    t.add_constraints(file, mode, cmds).unwrap();
    let _ = t.commit("sdc");
}

/// `clk` through the gate `g1` and the buffer `b1` to two flops, a black box `bb` on `clk` with
/// a flop on each of its outputs.
fn rooted() -> World {
    let mut w = World::new();
    for n in ["gclk1", "n1", "ya", "za"] {
        w.net(n);
    }
    w.cell(
        "g1",
        "icg_1",
        &[("CLK", "clk"), ("GATE", "en1"), ("GCLK", "gclk1")],
    );
    w.cell("b1", "buf_1", &[("A", "gclk1"), ("Y", "n1")]);
    w.flops("a", "dff_1", "n1", 2);
    w.cell("bb", "bb_1", &[("A", "clk"), ("Y", "ya"), ("Z", "za")]);
    w.flops("y", "dff_1", "ya", 1);
    w.flops("z", "dff_1", "za", 1);
    w
}

fn ok(w: World) -> (Ctx, Value) {
    let (ctx, out) = run(w, None);
    (ctx, out.unwrap())
}

#[test]
fn a_clock_on_a_pin_buffer_ends_the_trace_there() {
    // Without a constraint on a pin the trace goes up to the port and counts the gate.
    let mut w = rooted();
    constrain(
        &mut w,
        "a.sdc",
        "default",
        vec![clock_on("c", QueryKind::Ports, &["clk"])],
    );
    let (_, out) = ok(w);
    assert_eq!(out["clock_roots"], 0, "{out}");
    assert_eq!(out["gated_bits"], 2, "{out}");
    // With the clock on the output pin of `b1` the gate above it is not on the clock.
    let mut w = rooted();
    constrain(&mut w, "a.sdc", "default", vec![pins_clock("c", &["b1/Y"])]);
    let (_, out) = ok(w);
    assert_eq!(out["clock_roots"], 1, "{out}");
    assert_eq!(out["gated_bits"], 0, "{out}");
    assert_eq!(out["gates"], 0, "{out}");
}

#[test]
fn a_clock_on_a_black_box_output_roots_that_pin_only() {
    let mut w = rooted();
    constrain(&mut w, "a.sdc", "default", vec![pins_clock("c", &["bb/Y"])]);
    let (_, out) = ok(w);
    assert_eq!(out["clock_roots"], 1, "{out}");
    // The flop on `bb/Y` is traced; the flop on `bb/Z` is not.
    assert_eq!(out["not_traced_bits"], 1, "{out}");
    // The other flops still reach `clk` through the gate and the buffer.
    assert_eq!(out["gated_bits"], 2, "{out}");
    // Without the constraint neither black box output is a root.
    let (_, out) = ok(rooted());
    assert_eq!(out["not_traced_bits"], 2, "{out}");
}

#[test]
fn the_clocks_of_two_modes_are_all_roots() {
    let mut w = rooted();
    constrain(&mut w, "a.sdc", "m1", vec![pins_clock("c1", &["b1/Y"])]);
    constrain(&mut w, "b.sdc", "m2", vec![pins_clock("c2", &["bb/Y"])]);
    let (_, out) = ok(w);
    assert_eq!(out["clock_roots"], 2, "{out}");
    assert_eq!(out["gated_bits"], 0, "{out}");
    assert_eq!(out["not_traced_bits"], 1, "{out}");
}

/// A block `sub` (`in` -> `ib` -> `m` -> `ob` -> `out`, a flop `fi` on `m`) as the instance `blk`
/// of `top`, behind the gate `g1`, and a flop `fa` of the top on the output of `blk`.
fn block() -> World {
    let mut w = World::new();
    w.net("gclk1");
    w.net("bclk");
    w.cell(
        "g1",
        "icg_1",
        &[("CLK", "clk"), ("GATE", "en1"), ("GCLK", "gclk1")],
    );
    w.flops("a", "dff_1", "bclk", 1);
    let mut t = w.db.begin();
    let sub = t.add_module("sub");
    for (n, dir) in [
        ("in", PortDir::Input),
        ("out", PortDir::Output),
        ("d", PortDir::Input),
    ] {
        let net = t.add_net(sc_db::ROOT_SCOPE, n, sub).unwrap();
        let p = t.add_port(sub, n, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    let m = t.add_net(sc_db::ROOT_SCOPE, "m", sub).unwrap();
    let c = t.design().libs.as_deref().unwrap().cell("buf_1").unwrap();
    for (name, a, y) in [("ib", "in", m), ("ob", "m", net_of(&t, sub, "out"))] {
        let a = if a == "in" { net_of(&t, sub, "in") } else { m };
        let i = t
            .add_inst(sc_db::ROOT_SCOPE, name, sub, MasterRef::LibCell(c))
            .unwrap();
        for (p, net) in [("A", a), ("Y", y)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
    }
    add_flops(&mut t, sub, "fi", "dff_1", "m", 1);
    let blk = t
        .add_inst(sc_db::ROOT_SCOPE, "blk", w.top, MasterRef::Module(sub))
        .unwrap();
    for (p, n) in [("in", "gclk1"), ("out", "bclk"), ("d", "d")] {
        let net = net_of(&t, w.top, n);
        let pin = t.add_pin(blk, p).unwrap();
        t.connect(pin, Some(net)).unwrap();
    }
    let _ = t.commit("block");
    w
}

#[test]
fn a_clock_on_a_block_pin_roots_the_crossing_and_not_the_pins_behind_it() {
    // No pin constraint: both flops reach `clk` through the gate.
    let (_, out) = ok(block());
    assert_eq!(out["flop_bits"], 2, "{out}");
    assert_eq!(out["gated_bits"], 2, "{out}");
    // On the input pin of the block: the gate above it is not on either clock.
    let mut w = block();
    constrain(
        &mut w,
        "a.sdc",
        "default",
        vec![pins_clock("c", &["blk/in"])],
    );
    let (mut ctx, out) = ok(w);
    // The input pins behind `blk/in` are not sources of their own: no note names them.
    assert_eq!(diags_of(&mut ctx, "APP1479"), Vec::<String>::new());
    assert_eq!(out["clock_roots"], 1, "{out}");
    assert_eq!(out["gated_bits"], 0, "{out}");
    assert_eq!(out["not_traced_bits"], 0, "{out}");
    // On the output pin: the flop outside it is rooted there, the flop inside the block, whose
    // clock never crosses that pin, still goes up through the gate.
    let mut w = block();
    constrain(
        &mut w,
        "a.sdc",
        "default",
        vec![pins_clock("c", &["blk/out"])],
    );
    let (_, out) = ok(w);
    assert_eq!(out["clock_roots"], 1, "{out}");
    assert_eq!(out["gated_bits"], 1, "{out}");
    assert_eq!(out["levels"], json!({"1": 1}), "{out}");
}

/// The design of `rooted` with two instances of a module, so that no flat netlist source exists.
fn shared() -> World {
    let mut w = rooted();
    let mut t = w.db.begin();
    let sub = leaf_module(&mut t, "sub", 1);
    add_module_inst(&mut t, w.top, "u1", sub);
    add_module_inst(&mut t, w.top, "u2", sub);
    let _ = t.commit("sub");
    w
}

#[test]
fn a_design_with_only_port_clocks_builds_no_source() {
    // A module with two instances has no flat netlist source (`DB0225`): the report only
    // succeeds when it builds none.
    let mut w = shared();
    constrain(
        &mut w,
        "a.sdc",
        "default",
        vec![clock_on("c", QueryKind::Ports, &["clk"])],
    );
    let (mut ctx, out) = ok(w);
    assert_eq!(out["clock_roots"], 0, "{out}");
    assert_eq!(out["unanalysed_bits"], 1, "{out}");
    assert_eq!(diags_of(&mut ctx, "APP1476").len(), 1);
    assert_eq!(diags_of(&mut ctx, "APP1480"), Vec::<String>::new());
}

#[test]
fn a_clock_on_a_pin_of_a_design_with_shared_modules_leaves_every_flop_unanalysed() {
    let mut w = shared();
    constrain(&mut w, "a.sdc", "default", vec![pins_clock("c", &["b1/Y"])]);
    let (mut ctx, out) = ok(w);
    // `rooted` has 4 flops and `sub` one, shared by two instances: 5 flop bits, none traced and
    // none in the denominator; no fallback to the top ports.
    assert_eq!(out["flop_bits"], 5, "{out}");
    assert_eq!(out["unanalysed_bits"], 5, "{out}");
    assert_eq!(out["gated_bits"], 0, "{out}");
    assert_eq!(out["gated_share"], 0.0, "{out}");
    assert_eq!(out["not_traced_bits"], 0, "{out}");
    assert_eq!(out["clock_roots"], 0, "{out}");
    let w = diags_of(&mut ctx, "APP1480");
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].starts_with("5 flop bits are not traced"), "{w:?}");
    // The shared-module warning is not raised on top of it.
    assert_eq!(diags_of(&mut ctx, "APP1476"), Vec::<String>::new());
}

#[test]
fn a_source_of_the_wrong_kind_fails_the_report_with_the_error_of_the_timer() {
    let mut w = rooted();
    constrain(
        &mut w,
        "a.sdc",
        "default",
        vec![clock_on("c", QueryKind::Cells, &["b1"])],
    );
    let (_, out) = run(w, None);
    let e = out.unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0216", "{}", e.message);
}

#[test]
fn a_typo_in_a_pin_name_fails_the_report_and_never_falls_back_to_ports() {
    let mut w = rooted();
    constrain(&mut w, "a.sdc", "m1", vec![pins_clock("c", &["b1/Yy"])]);
    let (mut ctx, out) = run(w, None);
    let e = out.unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0201", "{}", e.message);
    assert!(e.message.contains("b1/Yy"), "{}", e.message);
    // No note stands in for the error.
    assert_eq!(diags_of(&mut ctx, "APP1479"), Vec::<String>::new());
}

#[test]
fn a_source_on_an_output_port_is_a_note_and_no_root() {
    let mut w = rooted();
    {
        let mut t = w.db.begin();
        let n = t.add_net(sc_db::ROOT_SCOPE, "qout", w.top).unwrap();
        let p = t.add_port(w.top, "q", None, PortDir::Output).unwrap();
        t.connect_port(p, Some(n)).unwrap();
        let _ = t.commit("q");
    }
    constrain(
        &mut w,
        "a.sdc",
        "default",
        vec![
            pins_clock("c", &["b1/Y"]),
            clock_on("d", QueryKind::Ports, &["q"]),
        ],
    );
    let (mut ctx, out) = run(w, None);
    let out = out.unwrap();
    assert_eq!(out["clock_roots"], 1, "{out}");
    let notes = diags_of(&mut ctx, "APP1479");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("`q` is not an input port"), "{notes:?}");
}

#[test]
fn a_source_on_an_input_pin_is_a_note_and_no_root() {
    let mut w = rooted();
    constrain(&mut w, "a.sdc", "default", vec![pins_clock("c", &["b1/A"])]);
    let (mut ctx, out) = run(w, None);
    let out = out.unwrap();
    assert_eq!(out["clock_roots"], 0, "{out}");
    let notes = diags_of(&mut ctx, "APP1479");
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("`b1/A`"), "{notes:?}");
}
