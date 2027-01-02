//! Tests of the timer on small hand-computed designs.
//!
//! The library has linear tables, so a bilinear lookup (and a linear extrapolation) gives the
//! formula exactly and every expected value is computed here from the formula, not from the
//! timer. Delay mode is `correlate`, the net model `lumped` and the wire `none`, unless a test
//! says otherwise.

#![allow(
    clippy::float_cmp,
    clippy::many_single_char_names,
    reason = "hand values and short names in numeric tests"
)]

use craft_api::diag::{Diagnostic, Severity};
use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{LayerId, LibCellId};
use craft_db::constraints::Constraints;
use craft_db::library::{
    ArcKind, DelayKind, Direction, FnVar, Function, Layer, LayerKind, MasterPin, Nldm, Sense,
    SeqKind, Sequential, Shape, Table, TableVar, Thresholds, TimingArc,
};
use craft_db::{Db, LibSet, MasterRef, PlaceStatus, PortDir, Snapshot};
use craft_kernel::Job;

use crate::codes::{
    ARC_MODEL_BAD, CHECK_KIND_MISSING, CLOCK_AT_DATA, CLOCK_MULTI_PULSE, CLOCK_NON_UNATE,
    CLOCK_WAVEFORM_BAD, GATING_NOT_CHECKED, INPUT_DELAY_DROPPED, NO_LAUNCH, UNCONSTRAINED,
    WIRE_NOT_PLACED,
};
use crate::delay::testlib::{a_y, library, master, pin, set};
use crate::knobs::{TimingKnobs, WireKnobs};
use crate::prop::tags::{Origin, Tag};
use crate::source::netlist::NetlistSource;
use crate::timer::Timer;
use crate::types::{El, Rf, Scenario};
use crate::wire::elmore::{RcTree, elmore};

pub(crate) const SC: Scenario = Scenario(0);

// The linear formulas of the library. `s` is the input slew, `c` the load.
pub(crate) fn inv_d(rise: bool, s: f64, c: f64) -> f64 {
    if rise {
        4.0 + 0.10 * s + 2.0 * c
    } else {
        6.0 + 0.12 * s + 2.5 * c
    }
}
pub(crate) fn inv_s(rise: bool, s: f64, c: f64) -> f64 {
    if rise {
        8.0 + 0.20 * s + 3.0 * c
    } else {
        9.0 + 0.25 * s + 3.5 * c
    }
}
pub(crate) fn ckq_d(rise: bool, s: f64, c: f64) -> f64 {
    if rise {
        30.0 + 0.05 * s + 4.0 * c
    } else {
        33.0 + 0.05 * s + 4.5 * c
    }
}
pub(crate) fn ckq_s(rise: bool, c: f64) -> f64 {
    if rise { 12.0 + 5.0 * c } else { 14.0 + 6.0 * c }
}
/// Setup of a rising or falling data edge, at the data slew `ds` and the clock slew `cs`.
pub(crate) fn setup(rise: bool, ds: f64, cs: f64) -> f64 {
    if rise {
        20.0 + 0.05 * ds + 0.1 * cs
    } else {
        25.0 + 0.06 * ds + 0.1 * cs
    }
}
pub(crate) fn hold(rise: bool, ds: f64) -> f64 {
    if rise {
        5.0 + 0.02 * ds
    } else {
        7.0 + 0.03 * ds
    }
}

const SLEW_AXIS: [f64; 3] = [0.0, 50.0, 200.0];
const LOAD_AXIS: [f64; 3] = [0.0, 5.0, 50.0];
const CON_AXIS_D: [f64; 3] = [10.0, 100.0, 400.0];
const CON_AXIS_C: [f64; 3] = [0.0, 50.0, 200.0];

fn grid(v1: TableVar, a1: &[f64], v2: TableVar, a2: &[f64], f: impl Fn(f64, f64) -> f64) -> Table {
    let mut values = Vec::new();
    for &x in a1 {
        for &y in a2 {
            values.push(f(x, y));
        }
    }
    Table {
        var_1: Some(v1),
        index_1: a1.to_vec(),
        var_2: Some(v2),
        index_2: a2.to_vec(),
        values,
    }
}

pub(crate) fn delay_table(f: impl Fn(f64, f64) -> f64) -> Table {
    grid(
        TableVar::InputSlewPs,
        &SLEW_AXIS,
        TableVar::LoadFf,
        &LOAD_AXIS,
        f,
    )
}

fn con_table(f: impl Fn(f64, f64) -> f64) -> Table {
    grid(
        TableVar::ConstrainedSlewPs,
        &CON_AXIS_D,
        TableVar::RelatedSlewPs,
        &CON_AXIS_C,
        f,
    )
}

fn arc(from: u16, to: u16, kind: ArcKind, sense: Sense, tables: Nldm) -> TimingArc {
    TimingArc {
        from,
        to,
        kind,
        sense,
        when: None,
        tables: std::sync::Arc::new(tables),
        fit: None,
        sdf: None,
    }
}

fn inv_tables() -> Nldm {
    Nldm {
        cell_rise: Some(delay_table(|s, c| inv_d(true, s, c))),
        cell_fall: Some(delay_table(|s, c| inv_d(false, s, c))),
        rise_transition: Some(delay_table(|s, c| inv_s(true, s, c))),
        fall_transition: Some(delay_table(|s, c| inv_s(false, s, c))),
        ..Nldm::default()
    }
}

fn ckq_tables() -> Nldm {
    Nldm {
        cell_rise: Some(delay_table(|s, c| ckq_d(true, s, c))),
        cell_fall: Some(delay_table(|s, c| ckq_d(false, s, c))),
        rise_transition: Some(delay_table(|_, c| ckq_s(true, c))),
        fall_transition: Some(delay_table(|_, c| ckq_s(false, c))),
        ..Nldm::default()
    }
}

fn setup_tables() -> Nldm {
    Nldm {
        rise_constraint: Some(con_table(|d, c| setup(true, d, c))),
        fall_constraint: Some(con_table(|d, c| setup(false, d, c))),
        ..Nldm::default()
    }
}

fn hold_tables() -> Nldm {
    Nldm {
        rise_constraint: Some(con_table(|d, _| hold(true, d))),
        fall_constraint: Some(con_table(|d, _| hold(false, d))),
        ..Nldm::default()
    }
}

/// A flop: `CK` (0), `D` (1), `Q` (2); the active edge of the clock is rising or falling.
fn flop(name: &str, falling: bool) -> craft_db::library::Master {
    flop_with(name, falling, true)
}

/// A flop with or without a hold check arc.
fn flop_with(name: &str, falling: bool, with_hold: bool) -> craft_db::library::Master {
    let (launch, s, h) = if falling {
        (
            ArcKind::FallingEdge,
            ArcKind::SetupFalling,
            ArcKind::HoldFalling,
        )
    } else {
        (
            ArcKind::RisingEdge,
            ArcKind::SetupRising,
            ArcKind::HoldRising,
        )
    };
    let mut arcs = vec![
        arc(0, 2, launch, Sense::Non, ckq_tables()),
        arc(0, 1, s, Sense::Non, setup_tables()),
    ];
    if with_hold {
        arcs.push(arc(0, 1, h, Sense::Non, hold_tables()));
    }
    let var = |p| Function::TruthTable {
        vars: vec![FnVar::Pin(p)],
        bits: 0b10,
    };
    let mut m = master(
        name,
        vec![
            pin(
                "CK",
                craft_db::library::PinDirection::Input,
                1.0,
                None,
                None,
            ),
            pin("D", craft_db::library::PinDirection::Input, 1.5, None, None),
            pin(
                "Q",
                craft_db::library::PinDirection::Output,
                0.0,
                None,
                None,
            ),
        ],
        arcs,
    );
    m.seq = Some(Sequential {
        kind: SeqKind::Flop,
        clocked_on: Some(var(0)),
        next_state: Some(var(1)),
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

/// An integrated clock gate: `CLK` (0), `GATE` (1), `GCLK` (2).
fn clock_gate() -> craft_db::library::Master {
    use craft_db::library::PinDirection::{Input, Output};
    let mut m = master(
        "ICG",
        vec![
            pin("CLK", Input, 1.0, None, None),
            pin("GATE", Input, 1.5, None, None),
            pin("GCLK", Output, 0.0, None, None),
        ],
        vec![
            arc(0, 2, ArcKind::Combinational, Sense::Positive, inv_tables()),
            arc(0, 1, ArcKind::SetupRising, Sense::Non, setup_tables()),
            arc(0, 1, ArcKind::HoldRising, Sense::Non, hold_tables()),
        ],
    );
    m.seq = Some(Sequential {
        kind: SeqKind::ClockGate,
        clocked_on: None,
        next_state: None,
        clear: None,
        preset: None,
        clocked_on_also: None,
        clear_preset_var1: None,
        clear_preset_var2: None,
        clock_gate: Some(craft_db::library::ClockGate {
            latch_based: true,
            edge: craft_db::library::GateEdge::Rising,
            test: craft_db::library::GateTest::Absent,
            observability: false,
            clock: 0,
            enable: 1,
            out: 2,
            test_pin: None,
            obs_pin: None,
        }),
        scan: None,
    });
    m
}

/// A tie cell: one output `HI` whose function is the constant 1, and no arc.
fn tie_hi() -> craft_db::library::Master {
    let mut hi = pin(
        "HI",
        craft_db::library::PinDirection::Output,
        0.0,
        None,
        None,
    );
    hi.function = Some(Function::TruthTable {
        vars: vec![],
        bits: 1,
    });
    master("TIEHI", vec![hi], vec![])
}

/// A tie cell: one output `LO` whose function is the constant 0, and no arc.
fn tie_lo() -> craft_db::library::Master {
    let mut lo = pin(
        "LO",
        craft_db::library::PinDirection::Output,
        0.0,
        None,
        None,
    );
    lo.function = Some(Function::TruthTable {
        vars: vec![],
        bits: 0,
    });
    master("TIELO", vec![lo], vec![])
}

/// The Liberty function of the output of a hand master that has one: `AND2`, `OR2` and `INV`.
fn with_function(m: &mut craft_db::library::Master) {
    let (bits, vars): (u64, Vec<FnVar>) = match m.name.as_str() {
        "AND2" => (0b1000, vec![FnVar::Pin(0), FnVar::Pin(1)]),
        "OR2" => (0b1110, vec![FnVar::Pin(0), FnVar::Pin(1)]),
        "INV" => (0b01, vec![FnVar::Pin(0)]),
        _ => return,
    };
    let out = m.pins.len() - 1;
    m.pins[out].function = Some(Function::TruthTable { vars, bits });
}

/// A flop with an asynchronous reset: `CK` (0), `D` (1), `Q` (2), `RB` (3), with a clear arc
/// from `RB` to `Q` (the clock-to-output tables), recovery and removal checks on `RB` and a
/// minimum pulse width check on `CK`, none of which the timer does.
fn flop_reset() -> craft_db::library::Master {
    use craft_db::library::PinDirection::{Input, Output};
    master(
        "DFFR",
        vec![
            pin("CK", Input, 1.0, None, None),
            pin("D", Input, 1.5, None, None),
            pin("Q", Output, 0.0, None, None),
            pin("RB", Input, 1.5, None, None),
        ],
        vec![
            arc(0, 2, ArcKind::RisingEdge, Sense::Non, ckq_tables()),
            arc(0, 1, ArcKind::SetupRising, Sense::Non, setup_tables()),
            arc(0, 1, ArcKind::HoldRising, Sense::Non, hold_tables()),
            arc(3, 2, ArcKind::Clear, Sense::Positive, ckq_tables()),
            arc(0, 3, ArcKind::RecoveryRising, Sense::Non, setup_tables()),
            arc(0, 3, ArcKind::RemovalRising, Sense::Non, hold_tables()),
            arc(0, 0, ArcKind::MinPulseWidth, Sense::Non, hold_tables()),
        ],
    )
}

/// A two-input gate `A`, `B`, `Y` with positive-unate arcs from both inputs.
fn gate2(name: &str) -> craft_db::library::Master {
    use craft_db::library::PinDirection::{Input, Output};
    master(
        name,
        vec![
            pin("A", Input, 2.0, None, None),
            pin("B", Input, 2.0, None, None),
            pin("Y", Output, 0.0, None, None),
        ],
        vec![
            arc(0, 2, ArcKind::Combinational, Sense::Positive, inv_tables()),
            arc(1, 2, ArcKind::Combinational, Sense::Positive, inv_tables()),
        ],
    )
}

/// A buffer that has a delay table for the rising output edge only.
fn rise_only() -> craft_db::library::Master {
    let tables = Nldm {
        cell_rise: Some(delay_table(|s, c| inv_d(true, s, c))),
        rise_transition: Some(delay_table(|s, c| inv_s(true, s, c))),
        ..Nldm::default()
    };
    master(
        "RO",
        a_y(2.0),
        vec![arc(0, 1, ArcKind::Combinational, Sense::Positive, tables)],
    )
}

/// A three-state buffer: `A` (0), `EN` (1), `Z` (2). `Z` follows `A` through a positive unate
/// arc; the enable arc has the clock-to-output tables (47 ps rising at slew 20 and load 4) and
/// the disable arc the inverter tables (14 ps), both from `EN` with no unateness.
fn tbuf() -> craft_db::library::Master {
    use craft_db::library::PinDirection::{Input, Output};
    let var = |p| Function::TruthTable {
        vars: vec![FnVar::Pin(p)],
        bits: 0b10,
    };
    let mut z = pin("Z", Output, 0.0, None, None);
    z.function = Some(var(0));
    z.three_state = Some(var(1));
    master(
        "TBUF",
        vec![
            pin("A", Input, 2.0, None, None),
            pin("EN", Input, 2.0, None, None),
            z,
        ],
        vec![
            arc(0, 2, ArcKind::Combinational, Sense::Positive, inv_tables()),
            arc(1, 2, ArcKind::ThreeStateEnable, Sense::Non, ckq_tables()),
            arc(1, 2, ArcKind::ThreeStateDisable, Sense::Non, inv_tables()),
        ],
    )
}

/// The cell of a pad: `A` (0) drives the bidirectional pin `IO` (1), and `IO` drives `Y` (2).
fn bidir() -> craft_db::library::Master {
    use craft_db::library::PinDirection::{Inout, Input, Output};
    master(
        "BIO",
        vec![
            pin("A", Input, 2.0, None, None),
            pin("IO", Inout, 2.0, None, None),
            pin("Y", Output, 0.0, None, None),
        ],
        vec![
            arc(0, 1, ArcKind::Combinational, Sense::Positive, inv_tables()),
            arc(1, 2, ArcKind::Combinational, Sense::Positive, inv_tables()),
        ],
    )
}

/// A latch: `D` (0), `G` (1), `Q` (2).
fn latch() -> craft_db::library::Master {
    latch_with("LAT", inv_tables())
}

/// The data-to-output delay of `LATF`: it falls with the input slew `s` (load `c`).
pub(crate) fn latf_d(rise: bool, s: f64, c: f64) -> f64 {
    if rise {
        40.0 - 0.5 * s + 2.0 * c
    } else {
        44.0 - 0.5 * s + 2.5 * c
    }
}

/// A latch `name` with the data-to-output tables `dq`.
fn latch_with(name: &str, dq: Nldm) -> craft_db::library::Master {
    use craft_db::library::PinDirection::{Input, Output};
    let var = |p| Function::TruthTable {
        vars: vec![FnVar::Pin(p)],
        bits: 0b10,
    };
    let mut m = master(
        name,
        vec![
            pin("D", Input, 1.5, None, None),
            pin("G", Input, 1.0, None, None),
            pin("Q", Output, 0.0, None, None),
        ],
        vec![
            arc(1, 2, ArcKind::RisingEdge, Sense::Non, ckq_tables()),
            arc(0, 2, ArcKind::Combinational, Sense::Positive, dq),
            arc(1, 0, ArcKind::SetupFalling, Sense::Non, setup_tables()),
            arc(1, 0, ArcKind::HoldFalling, Sense::Non, hold_tables()),
        ],
    );
    m.seq = Some(Sequential {
        kind: SeqKind::Latch,
        clocked_on: Some(var(1)),
        next_state: Some(var(0)),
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

fn shaped(mut p: MasterPin) -> MasterPin {
    p.shapes = vec![Shape {
        mask: None,
        layer: LayerId::new(0),
        rect: Rect::new(Point { x: 0, y: 0 }, Point { x: 0, y: 0 }),
    }];
    p
}

/// The library, in name order: `AND2`, `BIO` (a pad cell), `DFF`, `DFFN`, `DFFR` (recovery, removal and minimum
/// pulse width checks), `DFFS` (no hold arc), `ICG`, `INV`, `LAT`, `LATF` (a latch whose
/// data-to-output delay falls with the slew), `NU`, `OR2`, `RO` (rising output edge only),
/// `TBUF` (a three-state buffer), `TIEHI`, `TIELO`. `AND2`, `OR2` and `INV` have their Liberty function.
pub(crate) fn libs() -> LibSet {
    libs_with_estimated(&[])
}

/// [`libs`] with the masters `names` marked as abstract estimated views.
pub(crate) fn libs_with_estimated(names: &[&str]) -> LibSet {
    let inv = master(
        "INV",
        a_y(2.0),
        vec![arc(
            0,
            1,
            ArcKind::Combinational,
            Sense::Negative,
            inv_tables(),
        )],
    );
    let nu = master(
        "NU",
        a_y(2.0),
        vec![arc(0, 1, ArcKind::Combinational, Sense::Non, inv_tables())],
    );
    let mut l = library(
        "lib",
        DelayKind::Liberty,
        Thresholds::default(),
        vec![
            gate2("AND2"),
            bidir(),
            flop("DFF", false),
            flop("DFFN", true),
            flop_reset(),
            flop_with("DFFS", false, false),
            clock_gate(),
            inv,
            latch(),
            latch_with(
                "LATF",
                Nldm {
                    cell_rise: Some(delay_table(|s, c| latf_d(true, s, c))),
                    cell_fall: Some(delay_table(|s, c| latf_d(false, s, c))),
                    rise_transition: Some(delay_table(|s, c| inv_s(true, s, c))),
                    fall_transition: Some(delay_table(|s, c| inv_s(false, s, c))),
                    ..Nldm::default()
                },
            ),
            nu,
            gate2("OR2"),
            rise_only(),
            tbuf(),
            tie_hi(),
            tie_lo(),
        ],
    );
    for m in &mut l.masters {
        m.estimated = names.contains(&m.name.as_str());
        with_function(m);
    }
    // The flops' pins need shapes for the placed test.
    for m in &mut l.masters {
        for p in &mut m.pins {
            *p = shaped(p.clone());
        }
    }
    let routing = |name: &str, dir, r, c| Layer {
        masks: None,
        name: name.to_owned(),
        kind: LayerKind::Routing,
        direction: Some(dir),
        pitch: Point { x: 340, y: 340 },
        offset: Point { x: 0, y: 0 },
        width: 140,
        r_kohm_per_um: Some(r),
        c_ff_per_um: Some(c),
        via_r_kohm: None,
    };
    // `m0` holds the pins; the wires are on `m1` and `m2`. The cuts have no resistance, so
    // the wires have no via stack.
    let cut = |name: &str| Layer {
        kind: LayerKind::Cut,
        direction: None,
        r_kohm_per_um: None,
        c_ff_per_um: None,
        via_r_kohm: Some(0.0),
        ..routing(name, Direction::Vertical, 0.0, 0.0)
    };
    l.layers = vec![
        routing("m0", Direction::Vertical, 0.02, 0.2),
        cut("v0"),
        routing("m1", Direction::Horizontal, 0.01, 0.1),
        cut("v1"),
        routing("m2", Direction::Vertical, 0.02, 0.2),
    ];
    set(vec![l])
}

/// [`libs`] after `f` changed its library (design-rule limits in the tests).
pub(crate) fn libs_edit(f: impl FnOnce(&mut craft_db::library::Library)) -> LibSet {
    let mut s = libs();
    f(std::sync::Arc::make_mut(&mut s.libs[0].library));
    s
}

/// A design: instances `(name, cell, [(pin, net)])` and top ports `(name, direction, net)`.
pub(crate) type Insts<'a> = &'a [(&'a str, &'a str, &'a [(&'a str, &'a str)])];
pub(crate) type Ports<'a> = &'a [(&'a str, PortDir, &'a str)];

pub(crate) fn design(insts: Insts<'_>, ports: Ports<'_>) -> Snapshot {
    design_db(insts, ports).snapshot()
}

/// [`design`] with the masters `estimated` marked as abstract estimated views.
pub(crate) fn design_estimated(insts: Insts<'_>, ports: Ports<'_>, estimated: &[&str]) -> Snapshot {
    design_db_in(libs_with_estimated(estimated), insts, ports).snapshot()
}

/// [`design`] in its database, for the tests of incremental updates.
pub(crate) fn design_db(insts: Insts<'_>, ports: Ports<'_>) -> Db {
    design_db_in(libs(), insts, ports)
}

pub(crate) fn design_db_in(libs: LibSet, insts: Insts<'_>, ports: Ports<'_>) -> Db {
    let cells: Vec<(String, LibCellId)> = [
        "AND2", "BIO", "DFF", "DFFN", "DFFR", "DFFS", "ICG", "INV", "LAT", "LATF", "NU", "OR2",
        "RO", "TBUF", "TIEHI", "TIELO",
    ]
    .iter()
    .map(|n| ((*n).to_owned(), libs.cell(n).unwrap()))
    .collect();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut nets = std::collections::BTreeMap::new();
    let mut net = |t: &mut craft_db::Txn<'_>, n: &str| {
        *nets
            .entry(n.to_owned())
            .or_insert_with(|| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
    };
    for &(name, dir, n) in ports {
        let id = net(&mut t, n);
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(id)).unwrap();
    }
    for (i, &(name, cell, pins)) in insts.iter().enumerate() {
        let id = cells.iter().find(|c| c.0 == cell).unwrap().1;
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(id))
            .unwrap();
        for &(p, n) in pins {
            let nid = net(&mut t, n);
            let pin = t.add_pin(inst, p).unwrap();
            t.connect(pin, Some(nid)).unwrap();
        }
        // A row of cells, 10 um apart, for the tests that need positions.
        t.place(
            inst,
            Point {
                x: i32::try_from(i).unwrap() * 10_000,
                y: 0,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let _ = t.commit("design");
    db
}

pub(crate) fn parse(text: &str) -> Constraints {
    let mut c = Constraints::default();
    let (cmds, _) = sc_io::sdc::read(text.as_bytes(), "t.sdc")
        .unwrap_or_else(|d| panic!("the SDC does not read: {d:?}"));
    c.files.push("t.sdc".to_owned());
    c.cmds = cmds;
    c
}

pub(crate) fn knobs() -> TimingKnobs {
    TimingKnobs {
        delay_calc: "correlate".to_owned(),
        // The fixtures place cells and no I/O pins: no wires unless a test asks for them.
        wire: "none".to_owned(),
        ..TimingKnobs::default()
    }
}

pub(crate) fn timer_with(
    snap: &Snapshot,
    sdc: &str,
    k: &TimingKnobs,
) -> Result<(Timer, Vec<Diagnostic>), Diagnostic> {
    let src = NetlistSource::new(snap).unwrap();
    Timer::with_source(
        Box::new(src),
        &craft_db::DesignPlacement::new(snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(sdc),
        k,
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
}

pub(crate) fn timer(snap: &Snapshot, sdc: &str) -> (Timer, Vec<Diagnostic>) {
    timer_with(snap, sdc, &knobs()).unwrap_or_else(|d| panic!("{d:?}"))
}

pub(crate) fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-9, "{a} != {b}");
}

pub(crate) fn close2(a: [f64; 2], b: [f64; 2]) {
    close(a[0], b[0]);
    close(a[1], b[1]);
}

pub(crate) fn only(d: &[Diagnostic], code: &str) -> Diagnostic {
    let hits: Vec<_> = d.iter().filter(|d| d.code().as_str() == code).collect();
    assert_eq!(hits.len(), 1, "{code} in {d:#?}");
    hits[0].clone()
}

pub(crate) const HEAD: &str = "set_units -time ps -capacitance fF\n\
                    create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n";

/// `din -> ff1 -> inv -> ff2 -> dout`, one clock net.
pub(crate) fn reg_to_reg(ff2: &str) -> Snapshot {
    design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                ff2,
                &[("CK", "n_clk"), ("D", "n_q1b"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    )
}

pub(crate) const IO: &str = "set_input_delay 100 -clock clk [get_ports din]\n\
                  set_input_transition 20 [get_ports din]\n\
                  set_output_delay 50 -clock clk [get_ports dout]\n\
                  set_load 4 [get_ports dout]\n";

pub(crate) fn at(t: &mut Timer, name: &str) -> crate::types::VertexId {
    t.vertex(name).unwrap_or_else(|| panic!("no pin {name}"))
}

pub(crate) fn late(t: &mut Timer, name: &str) -> [f64; 2] {
    let v = at(t, name);
    let a = t.arrival(v, SC).unwrap();
    assert_eq!(a.len(), 1, "{name}: {a:?}");
    a[0].1[El::Late.idx()]
}

/// A net driven by a three-state buffer is timed: the data arc, the enable arc and the disable
/// arc are all delay arcs, and the late arrival at `Z` takes the larger of the two enable-side
/// delays, the early arrival the smaller.
#[test]
fn three_state_driver_net_is_timed() {
    let snap = design(
        &[(
            "u_tb",
            "TBUF",
            &[("A", "n_a"), ("EN", "n_en"), ("Z", "n_z")],
        )],
        &[
            ("din", PortDir::Input, "n_a"),
            ("en", PortDir::Input, "n_en"),
            ("dout", PortDir::Output, "n_z"),
        ],
    );
    // The data input is late for early timing only (500 min, 0 max); the enable is the other
    // way round (200 max, 0 min), so each side of `Z` is set by the enable-side arcs.
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 1000 -waveform {0 500}\n\
               set_input_delay -max 0 -clock clk [get_ports din]\n\
               set_input_delay -min 500 -clock clk [get_ports din]\n\
               set_input_delay -max 200 -clock clk [get_ports en]\n\
               set_input_delay -min 0 -clock clk [get_ports en]\n\
               set_input_transition 20 [get_ports {din en}]\n\
               set_output_delay 50 -clock clk [get_ports dout]\n\
               set_load 4 [get_ports dout]\n";
    let (mut t, d) = timer(&snap, sdc);
    assert!(d.iter().all(|x| x.severity() != Severity::Error), "{d:#?}");
    let z = at(&mut t, "u_tb/Z");
    let arr = t.arrival(z, SC).unwrap();
    assert_eq!(arr.len(), 1, "{arr:?}");
    let a = arr[0].1;
    // Late: the enable arc at slew 20 and load 4 after 200 ps. Early: the disable arc after 0
    // (the data path starts at 500 for early timing).
    close2(
        a[El::Late.idx()],
        [
            200.0 + ckq_d(true, 20.0, 4.0),
            200.0 + ckq_d(false, 20.0, 4.0),
        ],
    );
    close2(
        a[El::Early.idx()],
        [inv_d(true, 20.0, 4.0), inv_d(false, 20.0, 4.0)],
    );
    // The net arc to the port passes it on, and the output delay is checked: the setup slack
    // is the period less the output delay less the late arrival, for the worse edge.
    let out = at(&mut t, "dout");
    let slack = t.slack(out, SC, El::Late).unwrap().unwrap();
    close2(
        slack,
        [
            950.0 - (200.0 + ckq_d(true, 20.0, 4.0)),
            950.0 - (200.0 + ckq_d(false, 20.0, 4.0)),
        ],
    );
}

#[test]
fn inverter_chain_arrival_hand_value() {
    let snap = design(
        &[
            ("g1", "INV", &[("A", "n0"), ("Y", "n1")]),
            ("g2", "INV", &[("A", "n1"), ("Y", "n2")]),
            ("g3", "INV", &[("A", "n2"), ("Y", "n3")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("dout", PortDir::Output, "n3"),
        ],
    );
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n\
         set_output_delay 50 -clock clk [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    // Port: arrival 100 (edge time 0 plus the input delay), slew 20.
    let (r0, f0) = (100.0, 100.0);
    close2(late(&mut t, "din"), [r0, f0]);
    close2(late(&mut t, "g1/A"), [r0, f0]);
    // g1: an inverter, so a falling output comes from a rising input.
    let (c1, c2, c3) = (2.0, 2.0, 4.0);
    let s0 = 20.0;
    let (g1_fall, g1_rise) = (inv_d(false, s0, c1), inv_d(true, s0, c1));
    let (g1_fall_s, g1_rise_s) = (inv_s(false, s0, c1), inv_s(true, s0, c1));
    close2(late(&mut t, "g1/Y"), [r0 + g1_rise, f0 + g1_fall]);
    // g2: the falling input of g2 comes from the falling output of g1.
    let g2_rise = inv_d(true, g1_fall_s, c2);
    let g2_fall = inv_d(false, g1_rise_s, c2);
    let (a2r, a2f) = (r0 + g1_fall + g2_rise, f0 + g1_rise + g2_fall);
    close2(late(&mut t, "g2/Y"), [a2r, a2f]);
    let (s2r, s2f) = (inv_s(true, g1_fall_s, c2), inv_s(false, g1_rise_s, c2));
    let g3_rise = inv_d(true, s2f, c3);
    let g3_fall = inv_d(false, s2r, c3);
    close2(late(&mut t, "g3/Y"), [a2f + g3_rise, a2r + g3_fall]);
    close2(late(&mut t, "dout"), [a2f + g3_rise, a2r + g3_fall]);
    // The slews are per vertex.
    let v = at(&mut t, "g2/Y");
    let s = t.slew(v, SC).unwrap();
    close2(s[El::Late.idx()], [s2r, s2f]);
    close2(s[El::Early.idx()], [s2r, s2f]);
    // The output port: required = 1000 - 50, so the slack of the rise is 950 - arrival.
    let v = at(&mut t, "dout");
    let sl = t.slack(v, SC, El::Late).unwrap().unwrap();
    close2(sl, [950.0 - (a2f + g3_rise), 950.0 - (a2r + g3_fall)]);
}

/// The vertex of a pin or port by its database ID is the vertex of its flat name.
#[test]
fn pin_and_port_vertices_by_id_are_those_by_name() {
    use craft_core::names::NameLookup;
    let snap = design(
        &[
            ("g1", "INV", &[("A", "n0"), ("Y", "n1")]),
            ("g2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n0"),
            ("dout", PortDir::Output, "n2"),
        ],
    );
    let (t, _) = timer(&snap, HEAD);
    let d = &snap.design;
    let mut seen = 0;
    for p in 0..d.pins.len() {
        let id = craft_core::id::PinId::new(p);
        let name = format!(
            "{}/{}",
            d.inst_name(d.pins.inst.get(p).raw()),
            d.name(*d.pins.port.get(p))
        );
        let v = t.vertex(&name);
        assert!(v.is_some(), "{name}");
        assert_eq!(t.pin_vertex(id), v, "{name}");
        seen += 1;
    }
    assert_eq!(seen, 4);
    let mut ports = Vec::new();
    for p in 0..d.ports.len() {
        let name = d.port_names(p).0;
        let v = t
            .port_vertex(craft_core::id::PortId::new(p))
            .map(crate::types::VertexId);
        assert_eq!(v, t.vertex(&name), "{name}");
        ports.push(v.map(|v| t.name(v)));
    }
    assert_eq!(
        ports,
        [
            Some("clk".to_owned()),
            Some("din".to_owned()),
            Some("dout".to_owned())
        ]
    );
    // No pin of that ID: none, also for the first ID past the pins, which the source gives
    // the first port.
    let past = d.pins.len();
    assert_eq!(t.pin_vertex(craft_core::id::PinId::new(past)), None);
    assert_eq!(t.pin_vertex(craft_core::id::PinId::new(1_000)), None);
    assert_eq!(t.port_vertex(craft_core::id::PortId::new(1_000)), None);
}

/// The arrival times of `reg_to_reg` that the setup and hold tests share.
struct Hand {
    rise: f64,
    fall: f64,
    slew_rise: f64,
    slew_fall: f64,
}

fn hand() -> Hand {
    // ff1/Q: the clock-to-output arc has the inverter's input as its load.
    let (arr_r, arr_f) = (ckq_d(true, 0.0, 2.0), ckq_d(false, 0.0, 2.0));
    let (slw_r, slw_f) = (ckq_s(true, 2.0), ckq_s(false, 2.0));
    // The inverter drives the D pin of ff2 (1.5 fF).
    Hand {
        rise: arr_f + inv_d(true, slw_f, 1.5),
        fall: arr_r + inv_d(false, slw_r, 1.5),
        slew_rise: inv_s(true, slw_f, 1.5),
        slew_fall: inv_s(false, slw_r, 1.5),
    }
}

#[test]
fn reg_to_reg_setup_slack_hand_value() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let h = hand();
    let d2 = at(&mut t, "u_ff2/D");
    // Arrival and required at ff2/D; one launch tag (clk, rise at the source).
    let arr = t.arrival(d2, SC).unwrap();
    assert_eq!(arr.len(), 1);
    let tag = t
        .tags(crate::types::Scenario(0))
        .unwrap()
        .get(arr[0].0)
        .unwrap();
    assert_eq!((tag.clock.0, tag.edge), (0, Rf::Rise));
    close2(arr[0].1[El::Late.idx()], [h.rise, h.fall]);
    let req = t.required(d2, SC).unwrap();
    let want = [
        1000.0 - setup(true, h.slew_rise, 0.0),
        1000.0 - setup(false, h.slew_fall, 0.0),
    ];
    close2(req[0].1[El::Late.idx()], want);
    let slack = t.slack(d2, SC, El::Late).unwrap().unwrap();
    close2(slack, [want[0] - h.rise, want[1] - h.fall]);
    // ff1/D, from the input port: arrival 100, slew 20.
    let d1 = at(&mut t, "u_ff1/D");
    let slack = t.slack(d1, SC, El::Late).unwrap().unwrap();
    close2(
        slack,
        [
            1000.0 - setup(true, 20.0, 0.0) - 100.0,
            1000.0 - setup(false, 20.0, 0.0) - 100.0,
        ],
    );
    // dout: ff2/Q drives the port load of 4 fF; required = 1000 - 50.
    let dout = at(&mut t, "dout");
    let slack = t.slack(dout, SC, El::Late).unwrap().unwrap();
    close2(
        slack,
        [
            950.0 - ckq_d(true, 0.0, 4.0),
            950.0 - ckq_d(false, 0.0, 4.0),
        ],
    );
    // The required time flows back: ff1/Q's required is that of ff2/D minus the inverter delay.
    let q1 = at(&mut t, "u_ff1/Q");
    let sl = t.slack(q1, SC, El::Late).unwrap().unwrap();
    close2(sl, [want[1] - h.fall, want[0] - h.rise]);
}

#[test]
fn hold_slack_hand_value() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let h = hand();
    let d2 = at(&mut t, "u_ff2/D");
    // Same clock: the hold edge is the launch edge, so required = hold time.
    let slack = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close2(
        slack,
        [
            h.rise - hold(true, h.slew_rise),
            h.fall - hold(false, h.slew_fall),
        ],
    );
    let req = t.required(d2, SC).unwrap();
    close2(
        req[0].1[El::Early.idx()],
        [hold(true, h.slew_rise), hold(false, h.slew_fall)],
    );
    // The output hold: required = capture edge - output delay = -50.
    let dout = at(&mut t, "dout");
    let slack = t.slack(dout, SC, El::Early).unwrap().unwrap();
    close2(
        slack,
        [ckq_d(true, 0.0, 4.0) + 50.0, ckq_d(false, 0.0, 4.0) + 50.0],
    );
}

#[test]
fn falling_edge_flop_captures_on_fall() {
    let snap = reg_to_reg("DFFN");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let h = hand();
    let d2 = at(&mut t, "u_ff2/D");
    // Launched by the rising edge at 0, captured by the falling edge at 500.
    let slack = t.slack(d2, SC, El::Late).unwrap().unwrap();
    close2(
        slack,
        [
            500.0 - setup(true, h.slew_rise, 0.0) - h.rise,
            500.0 - setup(false, h.slew_fall, 0.0) - h.fall,
        ],
    );
    // Hold edge = setup edge - one period = -500.
    let slack = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close2(
        slack,
        [
            h.rise + 500.0 - hold(true, h.slew_rise),
            h.fall + 500.0 - hold(false, h.slew_fall),
        ],
    );
    // ff2 launches on the falling edge: its Q arrival starts at 500, and the tag says so.
    let q = at(&mut t, "u_ff2/Q");
    let arr = t.arrival(q, SC).unwrap();
    let tag = t
        .tags(crate::types::Scenario(0))
        .unwrap()
        .get(arr[0].0)
        .unwrap();
    assert_eq!(tag.edge, Rf::Fall);
    close2(
        arr[0].1[El::Late.idx()],
        [
            500.0 + ckq_d(true, 0.0, 4.0),
            500.0 + ckq_d(false, 0.0, 4.0),
        ],
    );
}

#[test]
fn inter_clock_uncertainty_overrides_simple() {
    let snap = reg_to_reg("DFF");
    let base = {
        let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
        let d2 = at(&mut t, "u_ff2/D");
        (
            t.slack(d2, SC, El::Late).unwrap().unwrap(),
            t.slack(d2, SC, El::Early).unwrap().unwrap(),
        )
    };
    let slacks = |extra: &str| {
        let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}{extra}"));
        let d2 = at(&mut t, "u_ff2/D");
        (
            t.slack(d2, SC, El::Late).unwrap().unwrap(),
            t.slack(d2, SC, El::Early).unwrap().unwrap(),
        )
    };
    // A simple uncertainty of 10: setup loses 10, hold loses 10.
    let (s, h) = slacks("set_clock_uncertainty 10 [get_clocks clk]\n");
    close2(s, [base.0[0] - 10.0, base.0[1] - 10.0]);
    close2(h, [base.1[0] - 10.0, base.1[1] - 10.0]);
    // An inter-clock setup uncertainty of 25 replaces the simple 10 for setup only.
    let (s, h) = slacks(
        "set_clock_uncertainty 10 [get_clocks clk]\n\
         set_clock_uncertainty -setup -from [get_clocks clk] -to [get_clocks clk] 25\n",
    );
    close2(s, [base.0[0] - 25.0, base.0[1] - 25.0]);
    close2(h, [base.1[0] - 10.0, base.1[1] - 10.0]);
}

#[test]
fn clock_latency_moves_the_launch_and_the_capture() {
    let snap = reg_to_reg("DFF");
    let (mut t0, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let d2 = at(&mut t0, "u_ff2/D");
    let base = (
        t0.slack(d2, SC, El::Late).unwrap().unwrap(),
        t0.slack(d2, SC, El::Early).unwrap().unwrap(),
    );
    // 20 ps of network latency on the launching clock pin only.
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{IO}set_clock_latency 20 [get_pins u_ff1/CK]\n"),
    );
    let d2 = at(&mut t, "u_ff2/D");
    let late_slack = t.slack(d2, SC, El::Late).unwrap().unwrap();
    let early_slack = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close2(late_slack, [base.0[0] - 20.0, base.0[1] - 20.0]);
    close2(early_slack, [base.1[0] + 20.0, base.1[1] + 20.0]);
    // A late-only latency on the capture pin moves the hold requirement and not the setup.
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{IO}set_clock_latency -late 30 [get_pins u_ff2/CK]\n"),
    );
    let d2 = at(&mut t, "u_ff2/D");
    close2(t.slack(d2, SC, El::Late).unwrap().unwrap(), base.0);
    let h = t.slack(d2, SC, El::Early).unwrap().unwrap();
    close2(h, [base.1[0] - 30.0, base.1[1] - 30.0]);
}

/// Two flops on clocks of periods 10 and 4 ps. From the slow clock (launch at 0 and 10) to the
/// fast one (capture edges at 0, 4, 8, 12, ...) the tightest pair is the launch at 10 and the
/// capture at 12: 2 ps. From the fast clock (launches at 0, 4, 8, 12, 16) to the slow one
/// (captures at 10 and 20) the tightest is the launch at 8 and the capture at 10: 2 ps.
#[test]
fn two_clocks_setup_edge_over_common_period() {
    let snap = design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_a"), ("D", "n_q2"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_b"), ("D", "n_q1b"), ("Q", "n_q2")],
            ),
        ],
        &[
            ("clka", PortDir::Input, "n_a"),
            ("clkb", PortDir::Input, "n_b"),
        ],
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name a -period 10 -waveform {0 5} [get_ports clka]\n\
               create_clock -name b -period 4 -waveform {0 2} [get_ports clkb]\n";
    let (mut t, _) = timer(&snap, sdc);
    let h = hand_two();
    // ff1 (a) -> ff2 (b): required = 2 - setup.
    let d2 = at(&mut t, "u_ff2/D");
    let req = t.required(d2, SC).unwrap();
    close2(
        req[0].1[El::Late.idx()],
        [2.0 - setup(true, h.0, 0.0), 2.0 - setup(false, h.1, 0.0)],
    );
    // The hold relation of the slow-to-fast pair: the widest gap is 4 (launch 0, capture 4),
    // so the hold gap is 4 - 4 = 0.
    close2(
        req[0].1[El::Early.idx()],
        [hold(true, h.0), hold(false, h.1)],
    );
    // ff2 (b) -> ff1 (a): the launch at 8 is captured at 10.
    let d1 = at(&mut t, "u_ff1/D");
    let req = t.required(d1, SC).unwrap();
    // ff2/Q drives the D pin of ff1 (1.5 fF) only through the net `n_q2`: its slew is that of
    // the clock-to-output arc at the load of ff1/D plus the inverter-less direct net.
    let qs = (ckq_s(true, 1.5), ckq_s(false, 1.5));
    close2(
        req[0].1[El::Late.idx()],
        [2.0 - setup(true, qs.0, 0.0), 2.0 - setup(false, qs.1, 0.0)],
    );
}

/// The data slews at ff2/D of `two_clocks_setup_edge_over_common_period`.
fn hand_two() -> (f64, f64) {
    let h = hand();
    (h.slew_rise, h.slew_fall)
}

#[test]
fn unclocked_register_is_unconstrained_note() {
    // ff2's clock comes from a port with no clock defined.
    let snap = design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_stray"), ("D", "n_q1"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("stray", PortDir::Input, "n_stray"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{IO}"));
    let d = only(&diags, UNCONSTRAINED.as_str());
    assert_eq!(d.severity(), Severity::Note);
    assert_eq!(
        d.message,
        "1 endpoints have no capture clock and are not timed; first: `u_ff2/D`"
    );
    // The endpoint has no slack, and neither WNS nor TNS sees it.
    let v = at(&mut t, "u_ff2/D");
    assert_eq!(t.slack(v, SC, El::Late).unwrap(), None);
    // dout has an output delay but no launch reaches it: its own note, after the update.
    let n = only(t.notes().unwrap(), NO_LAUNCH.as_str());
    assert_eq!(
        n.message,
        "1 endpoints have a capture clock and no launch reaches them; first: `dout`"
    );
    let names: Vec<String> = t
        .endpoints()
        .iter()
        .enumerate()
        .filter(|(i, _)| t.is_constrained(*i))
        .map(|(_, e)| t.name(e.vertex))
        .collect();
    assert_eq!(names, ["u_ff1/D", "dout"]);
    // ff1/D is the only endpoint with a slack: WNS and TNS come from it alone.
    let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
    let v1 = at(&mut t, "u_ff1/D");
    let s1 = t.slack(v1, SC, El::Late).unwrap().unwrap();
    close(w.unwrap(), s1[0].min(s1[1]));
    assert_eq!(tns, 0.0);
}

#[test]
fn a_negative_slack_enters_wns_and_tns_once() {
    let snap = reg_to_reg("DFF");
    // A clock so fast that ff2/D and dout fail setup.
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 60 -waveform {0 30} [get_ports clk]\n\
               set_output_delay 20 -clock clk [get_ports dout]\n\
               set_load 4 [get_ports dout]\n";
    let (mut t, _) = timer(&snap, sdc);
    let d2 = at(&mut t, "u_ff2/D");
    let s2 = t.slack(d2, SC, El::Late).unwrap().unwrap();
    let dout = at(&mut t, "dout");
    let so = t.slack(dout, SC, El::Late).unwrap().unwrap();
    assert!(
        s2[0].min(s2[1]) < 0.0 && so[0].min(so[1]) < 0.0,
        "{s2:?} {so:?}"
    );
    let (w, tns) = t.wns_tns(SC, El::Late).unwrap();
    close(w.unwrap(), s2[0].min(s2[1]).min(so[0].min(so[1])));
    // ff1/D has no input delay here, so no launch reaches it: it adds nothing.
    // The total is a fixed-point sum at 2^-20 ps, so it is within 1e-6 ps of the exact one.
    assert!(
        (tns - (s2[0].min(s2[1]) + so[0].min(so[1]))).abs() < 1e-6,
        "{tns}"
    );
}

#[test]
fn clock_through_inverter_flips_polarity() {
    // The clock reaches ff1 through an inverter: a rising edge at the flop is a falling edge at
    // the source.
    let snap = design(
        &[
            ("u_cinv", "INV", &[("A", "n_clk"), ("Y", "n_ckb")]),
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_ckb"), ("D", "n_d"), ("Q", "n_q1")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q1"),
        ],
    );
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{IO}"));
    assert!(
        diags
            .iter()
            .all(|d| d.code().as_str() != CLOCK_NON_UNATE.as_str()),
        "{diags:?}"
    );
    let ck = at(&mut t, "u_ff1/CK");
    assert_eq!(
        t.clock_net().pins_at(ck),
        &[(ck, crate::types::ClockId(0), Rf::Fall)]
    );
    // The inverter is part of the clock network, so it carries no data arrival.
    let y = at(&mut t, "u_cinv/Y");
    assert!(t.clock_net().is_member(y));
    // It reports the ideal clock arrival: a rising edge at the pin is a falling edge at the
    // source, at 500, and the falling edge at the pin is the rising edge at 0.
    let arr = t.arrival(y, SC).unwrap();
    assert_eq!(arr.len(), 2);
    let tags = t.tags(crate::types::Scenario(0)).unwrap().clone();
    let edge = |i: usize| tags.get(arr[i].0).unwrap().edge;
    assert_eq!((edge(0), edge(1)), (Rf::Rise, Rf::Fall));
    close(arr[0].1[El::Late.idx()][1], 0.0);
    close(arr[1].1[El::Late.idx()][0], 500.0);
    // The flop launches on the falling edge of the source, at 500.
    let q = at(&mut t, "u_ff1/Q");
    let arr = t.arrival(q, SC).unwrap();
    assert_eq!(arr.len(), 1);
    let tag = t
        .tags(crate::types::Scenario(0))
        .unwrap()
        .get(arr[0].0)
        .unwrap();
    assert_eq!(tag.edge, Rf::Fall);
    close2(
        arr[0].1[El::Late.idx()],
        [
            500.0 + ckq_d(true, 0.0, 4.0),
            500.0 + ckq_d(false, 0.0, 4.0),
        ],
    );
    // And it captures on the falling source edge: the next one after the launch at 500 is
    // 1500, so the setup relation is a full period; the input launched at the rising edge
    // 0 is captured at 500.
    let d = at(&mut t, "u_ff1/D");
    let slack = t.slack(d, SC, El::Late).unwrap().unwrap();
    close2(
        slack,
        [
            500.0 - setup(true, 20.0, 0.0) - 100.0,
            500.0 - setup(false, 20.0, 0.0) - 100.0,
        ],
    );
}

#[test]
fn clock_reaching_data_pin_is_tim0274() {
    // The clock net also feeds the D pin of ff2.
    let snap = design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_clk"), ("Q", "n_q2")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q2"),
        ],
    );
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{IO}"));
    let d = only(&diags, CLOCK_AT_DATA.as_str());
    assert_eq!(d.severity(), Severity::Warning);
    assert_eq!(
        d.message,
        "clock `clk` stops at pin `u_ff2/D`, which is not a clock pin and leads to no clock \
         pin; the clock is timed as data from there"
    );
    // From there the clock is data: it launches at its ideal arrival, 0 for the rising edge and
    // 500 for the falling edge, and has slew 0.
    let d = at(&mut t, "u_ff2/D");
    let arr = t.arrival(d, SC).unwrap();
    let edges: Vec<(Rf, f64)> = arr
        .iter()
        .map(|(id, a)| {
            let tag = t.tags(crate::types::Scenario(0)).unwrap().get(*id).unwrap();
            let rf = tag.edge;
            (rf, a[El::Late.idx()][rf.idx()])
        })
        .collect();
    assert_eq!(edges, [(Rf::Rise, 0.0), (Rf::Fall, 500.0)]);
    // The pin stays a data pin, outside the network.
    let v = at(&mut t, "u_ff2/D");
    assert!(!t.clock_net().is_member(v));
    // The clock pins are in the network.
    let ck = at(&mut t, "u_ff2/CK");
    assert!(t.clock_net().is_member(ck));
    assert_eq!(t.clock_net().pins_at(ck).len(), 1);
}

#[test]
fn clock_through_a_non_unate_arc_has_both_polarities() {
    let snap = design(
        &[
            ("u_nu", "NU", &[("A", "n_clk"), ("Y", "n_ckx")]),
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_ckx"), ("D", "n_d"), ("Q", "n_q1")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q1"),
        ],
    );
    let (mut t, diags) = timer(&snap, &format!("{HEAD}{IO}"));
    let d = only(&diags, CLOCK_NON_UNATE.as_str());
    assert_eq!(d.severity(), Severity::Note);
    assert_eq!(
        d.message,
        "1 clock arcs are not unate, so their output pins see both edges of the clock as \
         rising and falling edges; first: `u_nu/Y`"
    );
    let ck = at(&mut t, "u_ff1/CK");
    let c = crate::types::ClockId(0);
    assert_eq!(
        t.clock_net().pins_at(ck),
        &[(ck, c, Rf::Rise), (ck, c, Rf::Fall)]
    );
    // Launches from both source edges: two tags at Q.
    let q = at(&mut t, "u_ff1/Q");
    let arr = t.arrival(q, SC).unwrap();
    let edges: Vec<Rf> = arr
        .iter()
        .map(|(id, _)| {
            t.tags(crate::types::Scenario(0))
                .unwrap()
                .get(*id)
                .unwrap()
                .edge
        })
        .collect();
    assert_eq!(edges, [Rf::Rise, Rf::Fall]);
}

/// The arrival at `pin` for each tag: the edge of the tag and the late arrival at that edge.
fn arrivals_of(t: &mut Timer, pin: &str) -> Vec<(Rf, f64)> {
    let v = at(t, pin);
    let arr = t.arrival(v, SC).unwrap();
    arr.iter()
        .map(|(id, a)| {
            let rf = t
                .tags(crate::types::Scenario(0))
                .unwrap()
                .get(*id)
                .unwrap()
                .edge;
            (rf, a[El::Late.idx()][rf.idx()])
        })
        .collect()
}

/// A propagated clock through a non-unate arc has the edge that `set_sense` forces at the
/// pin: with `-positive` the rising edge at the clock pin is the rising edge of the source,
/// with `-negative` it is the falling edge of the source (500 ps later in this waveform), and
/// without either both are there.
#[test]
fn a_propagated_clock_through_a_non_unate_arc_follows_the_polarity_of_set_sense() {
    let snap = design(
        &[
            ("u_nu", "NU", &[("A", "n_clk"), ("Y", "n_ckx")]),
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_ckx"), ("D", "n_d"), ("Q", "n_q1")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q1"),
        ],
    );
    let run = |sense: &str| {
        let sdc = format!("{HEAD}{IO}set_propagated_clock [get_clocks clk]\n{sense}");
        let (mut t, _) = timer(&snap, &sdc);
        let ck = at(&mut t, "u_ff1/CK");
        let pins = t.clock_net().pins_at(ck).to_vec();
        (pins, arrivals_of(&mut t, "u_ff1/Q"))
    };
    let c = crate::types::ClockId(0);
    let (pins, both) = run("");
    assert_eq!(
        pins.iter().map(|p| p.2).collect::<Vec<_>>(),
        [Rf::Rise, Rf::Fall]
    );
    assert_eq!(both.len(), 2, "{both:?}");
    let (pins, pos) = run("set_sense -positive [get_pins u_ff1/CK]\n");
    let ck = pins[0].0;
    assert_eq!(pins, [(ck, c, Rf::Rise)]);
    let (pins, neg) = run("set_sense -negative [get_pins u_ff1/CK]\n");
    assert_eq!(pins, [(ck, c, Rf::Fall)]);
    // One launch each, and the two differ by the half period: the clock the flop sees rising
    // is the rising source clock, or the falling one.
    assert_eq!(pos.len(), 1, "{pos:?}");
    assert_eq!(neg.len(), 1, "{neg:?}");
    assert_eq!((pos[0].0, neg[0].0), (Rf::Rise, Rf::Fall));
    // The flop is slower to launch a falling clock edge by a few ps: the launch of the
    // source's falling edge is 500 ps plus that later.
    assert!(
        (neg[0].1 - pos[0].1 - 500.0).abs() < 10.0 && neg[0].1 - pos[0].1 > 500.0,
        "positive {pos:?}, negative {neg:?}"
    );
}

/// The reader refuses a period of 0, but a constraint set built in memory can hold one; the
/// timer refuses it too, and a waveform that is not in order.
#[test]
fn a_clock_with_a_bad_period_or_waveform_is_tim0277() {
    use craft_db::constraints::Cmd;
    let snap = reg_to_reg("DFF");
    let run = |period: f64, waveform: Vec<f64>| {
        let mut cons = parse(HEAD);
        for k in &mut cons.cmds {
            if let Cmd::CreateClock {
                period: p,
                waveform: w,
                ..
            } = &mut k.cmd
            {
                *p = period;
                *w = Some(waveform.clone());
            }
        }
        let src = NetlistSource::new(&snap).unwrap();
        Timer::with_source(
            Box::new(src),
            &craft_db::DesignPlacement::new(&snap),
            &mut crate::para::Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &cons,
            &knobs(),
            &WireKnobs::default(),
            None,
            &Job::new(None),
        )
        .err()
        .unwrap()
    };
    let e = run(0.0, vec![0.0, 1.0]);
    assert_eq!(*e.code(), CLOCK_WAVEFORM_BAD);
    assert_eq!(
        e.message,
        "clock `clk`: its period is 0 ps, not a positive number"
    );
    let e = run(10.0, vec![5.0, 2.0]);
    assert_eq!(*e.code(), CLOCK_WAVEFORM_BAD);
    assert_eq!(
        e.message,
        "clock `clk`: its waveform edges are not in strictly increasing order"
    );
    let e = run(10.0, vec![1.0, 2.0, 3.0]);
    assert_eq!(
        e.message,
        "clock `clk`: its waveform has 3 edges, not a positive even number"
    );
}

#[test]
fn a_scenario_other_than_zero_is_refused() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let v = at(&mut t, "u_ff1/Q");
    let e = t.slack(v, Scenario(1), El::Late).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0001");
    assert_eq!(
        e.message,
        "scenario 1 does not exist; the timer has scenario 0 only"
    );
}

#[test]
fn each_level_of_each_pass_charges_the_job() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let n = u64::try_from(t.graph().live()).unwrap();
    assert!(t.graph().vertices() > t.graph().live(), "no spare slots");
    // The forward and the backward pass charge every vertex once, and no spare slot.
    let ok = Job::new(Some(2 * n));
    t.update_full(&ok).unwrap();
    assert_eq!(ok.progress().done, 2 * n);
    let short = Job::new(Some(2 * n - 1));
    let e = t.update_full(&short).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0002");
}

#[test]
fn tag_ids_of_two_clocks_independent_of_threads() {
    // Two clocks and ports that launch from both: several tags per vertex.
    let snap = design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_a"), ("D", "n_d"), ("Q", "n_q1")],
            ),
            ("u_inv", "INV", &[("A", "n_q1"), ("Y", "n_q1b")]),
            (
                "u_ff2",
                "DFFN",
                &[("CK", "n_b"), ("D", "n_q1b"), ("Q", "n_o")],
            ),
        ],
        &[
            ("clka", PortDir::Input, "n_a"),
            ("clkb", PortDir::Input, "n_b"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_o"),
        ],
    );
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name a -period 10 -waveform {0 5} [get_ports clka]\n\
               create_clock -name b -period 4 -waveform {0 2} [get_ports clkb]\n\
               set_input_delay 1 -clock a [get_ports din]\n\
               set_input_delay 2 -clock b -add_delay [get_ports din]\n\
               set_input_delay 3 -clock b -clock_fall -add_delay [get_ports din]\n\
               set_input_transition 20 [get_ports din]\n\
               set_output_delay 1 -clock a [get_ports dout]\n\
               set_load 4 [get_ports dout]\n";
    let run = |threads| {
        craft_kernel::run_at(threads, || {
            let (mut t, _) = timer(&snap, sdc);
            t.update_full(&Job::new(None)).unwrap();
            let tags: Vec<Tag> = (0..t.tags(crate::types::Scenario(0)).unwrap().len())
                .map(|i| {
                    t.tags(crate::types::Scenario(0))
                        .unwrap()
                        .get(crate::types::TagId(u32::try_from(i).unwrap()))
                        .unwrap()
                })
                .collect();
            let mut bits = Vec::new();
            for v in 0..t.graph().vertices() {
                let v = crate::types::VertexId(u32::try_from(v).unwrap());
                for (id, a) in t.arrival(v, SC).unwrap() {
                    bits.push(u64::from(id.0));
                    bits.extend(a.iter().flatten().map(|x| x.to_bits()));
                }
                for (id, a) in t.required(v, SC).unwrap() {
                    bits.push(u64::from(id.0));
                    bits.extend(a.iter().flatten().map(|x| x.to_bits()));
                }
            }
            (tags, bits)
        })
        .unwrap()
    };
    let one = run(1);
    // Four tags that start inside the design (the rising and falling edge of each of the two
    // clocks) and three that start at the input port (the rising edge of `a` and both edges of
    // `b`).
    assert_eq!(one.0.len(), 7, "{:?}", one.0);
    assert_eq!(
        one.0.iter().filter(|t| t.from == Origin::Port).count(),
        3,
        "{:?}",
        one.0
    );
    assert_eq!(run(8), one);
    assert_eq!(run(16), one);
}

/// Two gates of the synthetic Bookshelf library, `din -> g1 -> g2 -> dout`, unit delay 7.5 ps.
fn bookshelf_snapshot() -> Snapshot {
    use craft_db::library::PinDirection;
    use sc_libbuild::{
        SyntheticKind, SyntheticKnobs, SyntheticMaster, SyntheticPin, SyntheticSource,
        build_synthetic,
    };
    let src = SyntheticSource {
        name: "bs".to_owned(),
        site: (1.0, 1.0),
        masters: vec![SyntheticMaster {
            name: "G".to_owned(),
            size: (2.0, 1.0),
            kind: SyntheticKind::Movable,
            pins: vec![
                SyntheticPin {
                    name: "A".to_owned(),
                    offset: (0.0, 0.0),
                    direction: PinDirection::Input,
                },
                SyntheticPin {
                    name: "Y".to_owned(),
                    offset: (0.5, 0.0),
                    direction: PinDirection::Output,
                },
            ],
        }],
    };
    let built = build_synthetic(
        &src,
        &[],
        &SyntheticKnobs {
            scale: 1000,
            unit_delay_ps: 7.5,
        },
        "test",
    )
    .unwrap();
    assert_eq!(built.library.delay, DelayKind::Unit { delay_ps: 7.5 });
    let libs = LibSet::from_libraries(
        "tt",
        vec![craft_db::LoadedLib {
            path: "bs".to_owned(),
            digest: [0; 32],
            library: std::sync::Arc::new(built.library),
        }],
    )
    .unwrap();
    let g = libs.cell("G").unwrap();
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let nets: Vec<_> = ["n0", "n1", "n2", "nclk"]
        .iter()
        .map(|n| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
        .collect();
    for (name, dir, net) in [
        ("din", PortDir::Input, nets[0]),
        ("dout", PortDir::Output, nets[2]),
        ("clk", PortDir::Input, nets[3]),
    ] {
        let p = t.add_port(top, name, None, dir).unwrap();
        t.connect_port(p, Some(net)).unwrap();
    }
    for (name, a, y) in [("g1", nets[0], nets[1]), ("g2", nets[1], nets[2])] {
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(g))
            .unwrap();
        for (p, n) in [("A", a), ("Y", y)] {
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(n)).unwrap();
        }
    }
    let _ = t.commit("bs");
    db.snapshot()
}

/// A chain through the synthetic Bookshelf library: unit delay, slew 0.
#[test]
fn correlate_mode_runs_on_synthetic_bookshelf_library() {
    let snap = bookshelf_snapshot();
    let k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        ..TimingKnobs::default()
    };
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 100 -waveform {0 50} [get_ports clk]\n\
               set_input_delay 10 -clock clk [get_ports din]\n\
               set_input_transition 5 [get_ports din]\n\
               set_output_delay 20 -clock clk [get_ports dout]\n\
               set_load 1 [get_ports dout]\n";
    let (mut tm, diags) = timer_with(&snap, sdc, &k).unwrap();
    let v = at(&mut tm, "dout");
    // Two gates of 7.5 ps after the input delay of 10; both edges, since the arcs are non-unate.
    let arr = tm.arrival(v, SC).unwrap();
    close2(arr[0].1[El::Late.idx()], [25.0, 25.0]);
    close2(arr[0].1[El::Early.idx()], [25.0, 25.0]);
    close2(
        tm.slack(v, SC, El::Late).unwrap().unwrap(),
        [100.0 - 20.0 - 25.0; 2],
    );
    // The slew of a unit-delay library is 0 behind the first gate.
    let y1 = at(&mut tm, "g1/Y");
    assert_eq!(tm.slew(y1, SC).unwrap(), [[0.0; 2]; 2]);
    assert!(
        diags.iter().all(|d| d.severity() != Severity::Error),
        "{diags:?}"
    );
}

/// The lumped rule of a stage calculation with no timer, against the hand values of
/// `steiner_wire_adds_delay_and_an_unplaced_design_is_refused`.
#[expect(
    clippy::cast_possible_truncation,
    reason = "10 um in database units is a small whole number"
)]
fn lumped_stage_by_hand(t: &Timer) {
    // The lumped rule of a stage calculation with no timer, by hand. `n_a` joins ff1/Q and
    // inv1/A, 10 um apart on the horizontal layer (0.01 kOhm and 0.1 fF per um): R = 0.1
    // kOhm, wire C = 1 fF split over the two ends, so the pin of the inverter (2 fF) sees
    // 2.5 fF behind the resistor: Elmore delay 0.25 ps. The driver sees 3 fF in all. The
    // sink waveform of a lumped net is a one-pole response (50 percent input threshold; 20
    // and 80 percent slew thresholds).
    let libs = libs();
    let (lib, _) = crate::delay::PackedLib::build(&libs).unwrap();
    let calc = crate::stage::StageCalc::new(
        &lib,
        t.wire_ctx.as_ref(),
        crate::stage::StageWire::Signal,
        crate::delay::DelayMode::Correlate,
    )
    .unwrap();
    let ff = libs.cell("DFF").unwrap();
    let pin =
        |n: &str| u16::try_from(lib.pins_of(ff).iter().position(|p| p.name == n).unwrap()).unwrap();
    let dbu = t.wire_ctx.as_ref().unwrap().dbu_per_um;
    let sinks = [sc_buffer::StageSink {
        at: craft_core::geom::Point {
            x: (10.0 * dbu).round() as i32,
            y: 0,
        },
        cap_ff: 2.0,
        pin: None,
    }];
    let d = calc
        .driver_arc_detail(
            ff,
            pin("Q"),
            sc_buffer::NO_DRIVER,
            craft_core::geom::Point { x: 0, y: 0 },
            &sinks,
            pin("CK"),
            [0.0; 2],
        )
        .unwrap();
    let elmore = 0.25;
    let wire_delay = elmore * 2.0_f64.ln();
    let wire_slew = elmore * 4.0_f64.ln();
    for (i, rise) in [true, false].into_iter().enumerate() {
        close(d.load_ff[i], 3.0);
        close(d.delay_ps[i], ckq_d(rise, 0.0, 3.0));
        close(d.sink[i][0].delay_ps, wire_delay);
        close(d.sink[i][0].slew_ps, ckq_s(rise, 3.0) + wire_slew);
    }
}

/// With `timing.wire = steiner` the wire adds delay and load; a design that is not placed is
/// `TIM0404`.
#[test]
fn steiner_wire_adds_delay_and_an_unplaced_design_is_refused() {
    // A loop of two flops through an inverter each, placed 10 um apart.
    let snap = design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    );
    let sdc = HEAD.to_owned();
    let none = {
        let (mut t, _) = timer(&snap, &sdc);
        let v = at(&mut t, "u_ff2/D");
        t.slack(v, SC, El::Late).unwrap().unwrap()
    };
    {
        let k = TimingKnobs {
            wire: "steiner".to_owned(),
            ..knobs()
        };
        let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
        let v = at(&mut t, "u_ff2/D");
        let s = t.slack(v, SC, El::Late).unwrap().unwrap();
        assert!(
            s[0] < none[0] && s[1] < none[1],
            "wire made it faster: {s:?} against {none:?}"
        );
        lumped_stage_by_hand(&t);
    }
    // The same slacks at 1, 8 and 16 threads.
    let bits = |threads| {
        craft_kernel::run_at(threads, || {
            let k = TimingKnobs {
                wire: "steiner".to_owned(),
                ..knobs()
            };
            let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
            let v = at(&mut t, "u_ff2/D");
            let s = t.slack(v, SC, El::Late).unwrap().unwrap();
            [s[0].to_bits(), s[1].to_bits()]
        })
        .unwrap()
    };
    assert_eq!(bits(8), bits(1));
    assert_eq!(bits(16), bits(1));
    // The same design with no placement.
    let unplaced = {
        let mut db = Db::new();
        let mut t = db.begin();
        let libs = libs();
        let ids: Vec<LibCellId> = ["DFF", "INV"]
            .iter()
            .map(|n| libs.cell(n).unwrap())
            .collect();
        t.set_libs(libs).unwrap();
        let top = t.add_module("top");
        t.set_top(Some(top)).unwrap();
        let i = t
            .add_inst(craft_db::ROOT_SCOPE, "u", top, MasterRef::LibCell(ids[1]))
            .unwrap();
        for (p, n) in [("A", "n1"), ("Y", "n2")] {
            let net = t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap();
            let pin = t.add_pin(i, p).unwrap();
            t.connect(pin, Some(net)).unwrap();
        }
        let _ = t.commit("unplaced");
        db.snapshot()
    };
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let e = timer_with(&unplaced, "", &k).err().unwrap();
    assert_eq!(*e.code(), WIRE_NOT_PLACED);
}

/// `Timer::net_parasitics` gives the trees the timer times: the same pins, the unit RC of the
/// layers, the wire capacitance only, and with the pin capacitances added the Elmore delays
/// of the wire model bit for bit. Clock nets have none, and without wires there are none.
#[test]
fn net_parasitics_are_the_trees_the_timer_times() {
    let snap = design(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    );
    let (t, _) = timer(&snap, HEAD);
    let at = craft_db::DesignPlacement::new(&snap);
    assert!(t.net_parasitics(&at).unwrap().is_none());
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let (t, _) = timer_with(&snap, HEAD, &k).unwrap();
    let p = t.net_parasitics(&at).unwrap().unwrap();
    assert_eq!(p.unit.h, (0.01, 0.1));
    let mut names: Vec<String> = p.nets.iter().map(|n| t.net_name(n.net)).collect();
    assert!(
        p.nets.windows(2).all(|w| w[0].net < w[1].net),
        "in net order"
    );
    names.sort();
    assert_eq!(
        names,
        ["n_a", "n_b", "n_c", "n_d"],
        "the clock net has no wires"
    );
    let wire = t.wire.as_ref().unwrap();
    for n in &p.nets {
        let pins: Vec<String> = n.pins.iter().map(|&v| t.name(v)).collect();
        assert_eq!(pins.len(), 2, "{pins:?}");
        // One edge of the Manhattan length of the two pins: 0.01 kOhm and 0.1 fF per um, the
        // wire C half at each end, no pin capacitance.
        let (a, b) = (
            t.location(n.pins[0], &at).unwrap(),
            t.location(n.pins[1], &at).unwrap(),
        );
        let um = f64::from((a.x - b.x).abs() + (a.y - b.y).abs()) / p.dbu_per_um;
        assert!(um > 0.0, "{pins:?}");
        assert_eq!(n.rc.pin_c, [0.0, 0.0]);
        assert_eq!(n.rc.c[0].to_bits(), n.rc.c[1].to_bits());
        assert!((n.rc.c[0] - 0.05 * um).abs() < 1e-12, "{pins:?} {:?}", n.rc);
        assert!((n.rc.r[1] - 0.01 * um).abs() < 1e-12, "{pins:?} {:?}", n.rc);
        // With the pin capacitances of each edge the Elmore delays are those of the model.
        for rf in Rf::ALL {
            let mut caps = vec![0.0];
            for &s in &n.pins[1..] {
                let i = &t.info[s.0 as usize];
                caps.push(t.sv[0].lib.pin_cap_ff(i.cell.unwrap(), i.pin, rf));
            }
            let rc = RcTree::build(&n.tree, &p.unit, p.dbu_per_um, &caps);
            let d = elmore(&rc);
            let model = wire.nets[n.net as usize].as_ref().unwrap();
            assert_eq!(
                d[rc.node[1] as usize].to_bits(),
                model.elmore(rf)[0].to_bits(),
                "{pins:?} {rf:?}"
            );
        }
    }
}

/// A source whose cells are lines in gain.
struct LineSource(NetlistSource);

impl crate::source::TimingSource for LineSource {
    fn input(
        &self,
        lib: &crate::delay::PackedLib,
        job: &Job,
    ) -> Result<crate::source::GraphInput, Diagnostic> {
        let mut input = self.0.input(lib, job)?;
        for c in &mut input.cells {
            c.model = crate::source::CellModel::Arcs(vec![(
                0,
                1,
                crate::delay::ArcModel::Line {
                    p_ps: 1.0,
                    g_ps: 1.0,
                },
            )]);
        }
        Ok(input)
    }

    fn objects(&self) -> &dyn crate::source::ObjectIndex {
        self.0.objects()
    }

    fn names(&self) -> &dyn crate::source::Names {
        self.0.names()
    }

    fn location(&self, pin: crate::source::SrcPin, at: &crate::para::Placed<'_>) -> Option<Point> {
        self.0.location(pin, at)
    }
}

#[test]
fn a_cell_arc_given_as_a_line_in_gain_is_tim0109() {
    let snap = design(
        &[
            ("g1", "INV", &[("A", "n0"), ("Y", "n1")]),
            ("g2", "INV", &[("A", "n1"), ("Y", "n2")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    );
    let src = LineSource(NetlistSource::new(&snap).unwrap());
    let e = Timer::with_source(
        Box::new(src),
        &craft_db::DesignPlacement::new(&snap),
        &mut crate::para::Estimator::new(),
        snap.design.libs.as_deref().unwrap(),
        &parse(HEAD),
        &knobs(),
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), ARC_MODEL_BAD);
    assert_eq!(
        e.message,
        "2 cell arcs are lines in gain, which have no input capacitance"
    );
}

#[test]
fn a_clock_with_more_than_two_edges_is_tim0278() {
    let snap = reg_to_reg("DFF");
    let e = timer_with(
        &snap,
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 10 -waveform {0 2 5 7} [get_ports clk]\n",
        &knobs(),
    )
    .err()
    .unwrap();
    assert_eq!(*e.code(), CLOCK_MULTI_PULSE);
    assert_eq!(
        e.message,
        "clock `clk`: its waveform has 4 edges; the timer supports one rising and one falling \
         edge per period"
    );
}

/// `AND2(clk, en) -> OR2(., d2) -> flop D`: the gates lead to no clock pin, so the clock stops
/// being a clock at the gate input and goes on as data from its ideal arrival, and the paths
/// from `en` and `d2` are timed. No pin gates a clock (`TIM0514`).
#[test]
fn a_clock_through_a_gate_is_data_behind_it() {
    let snap = design(
        &[
            (
                "u_and",
                "AND2",
                &[("A", "n_clk"), ("B", "n_en"), ("Y", "n_g")],
            ),
            ("u_or", "OR2", &[("A", "n_g"), ("B", "n_d2"), ("Y", "n_dd")]),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_dd"), ("Q", "n_q")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("en", PortDir::Input, "n_en"),
            ("d2", PortDir::Input, "n_d2"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports {{en d2}}]\n\
         set_input_transition 20 [get_ports {{en d2}}]\n\
         set_output_delay 50 -clock clk [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    );
    let (mut t, diags) = timer(&snap, &sdc);
    let d = only(&diags, CLOCK_AT_DATA.as_str());
    assert_eq!(
        d.message,
        "clock `clk` stops at pin `u_and/A`, which is not a clock pin and leads to no clock \
         pin; the clock is timed as data from there"
    );
    assert!(!codes_of(&diags).contains(&"TIM0514"), "{diags:#?}");
    for p in ["u_and/A", "u_and/Y", "u_or/Y"] {
        let v = at(&mut t, p);
        assert!(!t.clock_net().is_member(v), "{p}");
    }
    // AND2/Y: the clock, which is data behind the gate, has a tag of its own for each edge
    // (it starts inside the design), and the enable (100, slew 20) has one that starts at a
    // port.
    let y = at(&mut t, "u_and/Y");
    let arr = t.arrival(y, SC).unwrap();
    assert_eq!(arr.len(), 3);
    let tags = t.tags(crate::types::Scenario(0)).unwrap().clone();
    let find = |edge: Rf, from: Origin| {
        arr.iter()
            .find(|(id, _)| {
                let tag = tags.get(*id).unwrap();
                tag.edge == edge && tag.from == from
            })
            .unwrap()
            .1
    };
    let port = find(Rf::Rise, Origin::Port);
    let rise = find(Rf::Rise, Origin::Internal);
    let fall = find(Rf::Fall, Origin::Internal);
    close2(
        port[El::Late.idx()],
        [
            100.0 + inv_d(true, 20.0, 2.0),
            100.0 + inv_d(false, 20.0, 2.0),
        ],
    );
    close(rise[El::Late.idx()][0], inv_d(true, 0.0, 2.0));
    assert!(rise[El::Late.idx()][1].is_nan());
    close(fall[El::Late.idx()][1], 500.0 + inv_d(false, 0.0, 2.0));
    assert!(fall[El::Late.idx()][0].is_nan());
    // The data input of the OR gate is timed too, through to the flop.
    close2(late(&mut t, "u_or/B"), [100.0, 100.0]);
    let dd = at(&mut t, "u_or/Y");
    assert_eq!(t.arrival(dd, SC).unwrap().len(), 3);
    let d = at(&mut t, "u_ff/D");
    assert!(t.slack(d, SC, El::Late).unwrap().is_some());
}

fn codes_of(d: &[Diagnostic]) -> Vec<&str> {
    d.iter().map(|d| d.code().as_str()).collect()
}

/// A clock gate built from a latch and an and gate (`INV(clk) -> LAT/G`, `en -> LAT/D`,
/// `AND2(clk, LAT/Q) -> u_ff/CK`): the clock reaches the flop through the and gate, so the
/// flop is timed, and the latch output gates the clock (`TIM0514`).
#[test]
fn a_clock_through_a_latch_and_gate_reaches_the_flop() {
    let snap = design(
        &[
            ("u_inv", "INV", &[("A", "n_clk"), ("Y", "n_clkb")]),
            (
                "u_lat",
                "LAT",
                &[("D", "n_en"), ("G", "n_clkb"), ("Q", "n_enl")],
            ),
            (
                "u_and",
                "AND2",
                &[("A", "n_clk"), ("B", "n_enl"), ("Y", "n_gclk")],
            ),
            (
                "u_ff",
                "DFF",
                &[("CK", "n_gclk"), ("D", "n_din"), ("Q", "n_q")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("en", PortDir::Input, "n_en"),
            ("din", PortDir::Input, "n_din"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports {{en din}}]\n\
         set_output_delay 50 -clock clk [get_ports dout]\n"
    );
    let (mut t, diags) = timer(&snap, &sdc);
    assert!(
        diags
            .iter()
            .all(|d| d.code() != CLOCK_AT_DATA && d.code() != UNCONSTRAINED),
        "{diags:#?}"
    );
    let g = only(&diags, GATING_NOT_CHECKED.as_str());
    assert_eq!(g.severity(), Severity::Note);
    assert_eq!(
        g.message,
        "1 pins gate a clock in a cell that is not a clock gate; their clock gating checks \
         are not done (#848), so they are not checked; first: `u_and/B`"
    );
    let a = at(&mut t, "u_and/A");
    assert!(t.clock_net().is_member(a));
    let ck = at(&mut t, "u_ff/CK");
    assert_eq!(
        t.clock_net().pins_at(ck),
        [(ck, crate::types::ClockId(0), Rf::Rise)]
    );
    let gclk = at(&mut t, "u_and/Y");
    assert!(
        t.values(crate::types::Scenario(0))
            .unwrap()
            .slots(gclk.0 as usize)
            .is_empty()
    );
    // The flop captures `din` at 1000 and launches into `dout`.
    let d = at(&mut t, "u_ff/D");
    let s = t.slack(d, SC, El::Late).unwrap().unwrap();
    close2(
        s,
        [
            1000.0 - setup(true, 0.0, 0.0) - 100.0,
            1000.0 - setup(false, 0.0, 0.0) - 100.0,
        ],
    );
    let o = at(&mut t, "dout");
    assert!(t.slack(o, SC, El::Late).unwrap().is_some());
}

/// A clock forwarded to an output port with an output delay is checked there: the clock is data
/// from the port, launched at its ideal arrival.
#[test]
fn a_forwarded_clock_is_checked_at_the_output_port() {
    let snap = design(
        &[],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("clkout", PortDir::Output, "n_clk"),
        ],
    );
    let sdc = format!(
        "{HEAD}set_output_delay 50 -clock clk [get_ports clkout]\nset_load 1 [get_ports clkout]\n"
    );
    let (mut t, diags) = timer(&snap, &sdc);
    // The port is a stop of the clock, not a warning.
    assert!(
        diags
            .iter()
            .all(|d| d.code().as_str() != CLOCK_AT_DATA.as_str()),
        "{diags:?}"
    );
    let v = at(&mut t, "clkout");
    // Setup: the rising edge (tag rise) at 0 against 1000 - 50; the falling edge (tag fall) at
    // 500 against its next rising capture edge, 1000, less 50.
    close2(t.slack(v, SC, El::Late).unwrap().unwrap(), [950.0, 450.0]);
    // Hold: the rising edge against -50; the falling edge at 500 against the rising edge at 0
    // (the hold edge of the setup edge at 1000 is 0) less 50.
    close2(t.slack(v, SC, El::Early).unwrap().unwrap(), [50.0, 550.0]);
    assert!(t.endpoints().iter().any(|e| e.vertex == v));
}

#[test]
fn an_endpoint_with_a_maximum_output_delay_only_has_no_hold_check() {
    let snap = reg_to_reg("DFF");
    let sdc = "set_units -time ps -capacitance fF\n\
               create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n\
               set_input_delay 100 -clock clk [get_ports din]\n\
               set_input_transition 20 [get_ports din]\n\
               set_output_delay 50 -clock clk -max [get_ports dout]\n\
               set_load 4 [get_ports dout]\n";
    let (mut t, _) = timer(&snap, sdc);
    let v = at(&mut t, "dout");
    assert!(t.slack(v, SC, El::Late).unwrap().is_some());
    assert_eq!(t.slack(v, SC, El::Early).unwrap(), None);
    let n = only(t.notes().unwrap(), CHECK_KIND_MISSING.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(n.message, "1 endpoints have no hold check; first: `dout`");
}

#[test]
fn a_register_with_a_setup_arc_and_no_hold_arc_has_no_hold_check() {
    let snap = reg_to_reg("DFFS");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let d2 = at(&mut t, "u_ff2/D");
    assert!(t.slack(d2, SC, El::Late).unwrap().is_some());
    assert_eq!(t.slack(d2, SC, El::Early).unwrap(), None);
    let n = only(t.notes().unwrap(), CHECK_KIND_MISSING.as_str());
    assert_eq!(
        n.message,
        "1 endpoints have no hold check; first: `u_ff2/D`"
    );
}

/// A grain near `i64::MAX` makes the backward pass cut by `grain * 4`, which must not overflow.
#[test]
fn a_huge_grain_does_not_overflow() {
    let snap = reg_to_reg("DFF");
    let sdc = format!("{HEAD}{IO}");
    let (mut base, _) = timer(&snap, &sdc);
    let d2 = at(&mut base, "u_ff2/D");
    let want = base.slack(d2, SC, El::Late).unwrap().unwrap();
    let k = TimingKnobs {
        grain: i64::MAX,
        ..knobs()
    };
    let (mut t, _) = timer_with(&snap, &sdc, &k).unwrap();
    let got = t.slack(d2, SC, El::Late).unwrap().unwrap();
    assert_eq!(
        [got[0].to_bits(), got[1].to_bits()],
        [want[0].to_bits(), want[1].to_bits()]
    );
}

/// A register clock pin reports the ideal arrival of its clock: the edge time plus latency, at
/// the pin edge that the source edge makes.
#[test]
fn a_clock_pin_has_its_ideal_arrival() {
    let snap = reg_to_reg("DFF");
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{IO}set_clock_latency 20 [get_pins u_ff1/CK]\n"),
    );
    let ck = at(&mut t, "u_ff1/CK");
    let arr = t.arrival(ck, SC).unwrap();
    assert_eq!(arr.len(), 2);
    let (rise, fall) = (arr[0].1, arr[1].1);
    assert_eq!(
        t.tags(crate::types::Scenario(0))
            .unwrap()
            .get(arr[0].0)
            .unwrap()
            .edge,
        Rf::Rise
    );
    assert_eq!(
        t.tags(crate::types::Scenario(0))
            .unwrap()
            .get(arr[1].0)
            .unwrap()
            .edge,
        Rf::Fall
    );
    for el in El::ALL {
        close(rise[el.idx()][0], 20.0);
        assert!(rise[el.idx()][1].is_nan());
        close(fall[el.idx()][1], 520.0);
        assert!(fall[el.idx()][0].is_nan());
    }
    // Without latency: the edge times.
    let ck2 = at(&mut t, "u_ff2/CK");
    let arr = t.arrival(ck2, SC).unwrap();
    close(arr[0].1[El::Late.idx()][0], 0.0);
    close(arr[1].1[El::Early.idx()][1], 500.0);
}

/// An input delay on an edge for which the driving cell has no delay table is dropped, and the
/// timer says so. On the other edge the port gets the incremental delay of the driving cell
/// due to the port load (Bhasker and Chadha, *Static Timing Analysis for Nanometer Designs*,
/// Springer 2009, section 7.7.1, p. 213), read as its delay at the load of the port minus its
/// delay at load 0 (our reading).
#[test]
fn an_input_delay_without_a_driving_table_is_reported() {
    let snap = reg_to_reg("DFF");
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk [get_ports din]\n\
         set_driving_cell -lib_cell RO -input_transition_rise 20 -input_transition_fall 20 \
         [get_ports din]\n\
         set_output_delay 50 -clock clk [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let din = at(&mut t, "din");
    let arr = t.arrival(din, SC).unwrap();
    close(
        arr[0].1[El::Late.idx()][0],
        100.0 + inv_d(true, 20.0, 1.5) - inv_d(true, 20.0, 0.0),
    );
    // The slew is that of the driving cell at the load.
    close(
        t.slew(din, SC).unwrap()[El::Late.idx()][0],
        inv_s(true, 20.0, 1.5),
    );
    assert!(arr[0].1[El::Late.idx()][1].is_nan());
    let n = only(t.notes().unwrap(), INPUT_DELAY_DROPPED.as_str());
    assert_eq!(n.severity(), Severity::Warning);
    assert_eq!(
        n.message,
        "1 input ports have an input delay for an edge on which the driving cell has no delay \
         table; the delay is dropped; first: `din`"
    );
}

/// The arrival of the input port `din` and the required time of the output port `dout` of
/// `reg_to_reg`, late, for a clock `clk` of period 1000 with 10 ps of source latency and 20 ps of
/// network latency, an input delay of 100 ps and an output delay of 50 ps, both written with
/// `opts`. `extra` follows the clock commands.
fn port_times(opts: &str, extra: &str) -> (f64, f64) {
    let snap = reg_to_reg("DFF");
    let sdc = format!(
        "{HEAD}set_clock_latency -source 10 [get_clocks clk]\n\
         set_clock_latency 20 [get_clocks clk]\n{extra}\
         set_input_delay 100 -clock clk {opts} [get_ports din]\n\
         set_input_transition 20 [get_ports din]\n\
         set_output_delay 50 -clock clk {opts} [get_ports dout]\n\
         set_load 4 [get_ports dout]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let din = at(&mut t, "din");
    let dout = at(&mut t, "dout");
    let arr = t.arrival(din, SC).unwrap();
    let req = t.required(dout, SC).unwrap();
    assert_eq!((arr.len(), req.len()), (1, 1), "{arr:?} {req:?}");
    (
        arr[0].1[El::Late.idx()][Rf::Rise.idx()],
        req[0].1[El::Late.idx()][Rf::Rise.idx()],
    )
}

/// An ideal clock adds its source latency and its network latency to an I/O delay, unless the
/// delay includes it (`-source_latency_included`, `-network_latency_included`). The reference
/// timer gives the same times (`tests/it/io_latency.rs`).
#[test]
fn ideal_clock_latency_in_io_delays_follows_the_inclusion_flags() {
    let cases = [
        ("", 130.0, 1000.0 + 30.0 - 50.0),
        ("-source_latency_included", 120.0, 1000.0 + 20.0 - 50.0),
        ("-network_latency_included", 110.0, 1000.0 + 10.0 - 50.0),
        (
            "-source_latency_included -network_latency_included",
            100.0,
            1000.0 - 50.0,
        ),
    ];
    for (opts, arrival, required) in cases {
        let (a, r) = port_times(opts, "");
        close(a, arrival);
        close(r, required);
    }
}

/// A propagated clock adds its source latency only at ports: its network latency of the
/// constraints is ignored there. A virtual clock is never propagated and keeps its latency.
#[test]
fn propagated_and_virtual_clocks_at_ports() {
    let (a, r) = port_times("", "set_propagated_clock [get_clocks clk]\n");
    close(a, 110.0);
    close(r, 1000.0 + 10.0 - 50.0);
    let (a, r) = port_times(
        "-network_latency_included",
        "set_propagated_clock [get_clocks clk]\n",
    );
    close(a, 110.0);
    close(r, 1000.0 + 10.0 - 50.0);
    let (a, r) = port_times(
        "-source_latency_included",
        "set_propagated_clock [get_clocks clk]\n",
    );
    close(a, 100.0);
    close(r, 1000.0 - 50.0);
    // The delays refer to the virtual clock `v`, which is propagated by the same command.
    let snap = reg_to_reg("DFF");
    let sdc = format!(
        "{HEAD}create_clock -name v -period 1000 -waveform {{0 500}}\n\
         set_clock_latency -source 10 [get_clocks v]\n\
         set_clock_latency 20 [get_clocks v]\n\
         set_propagated_clock [get_clocks v]\n\
         set_input_delay 100 -clock v [get_ports din]\n\
         set_output_delay 50 -clock v [get_ports dout]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let din = at(&mut t, "din");
    let dout = at(&mut t, "dout");
    close(t.arrival(din, SC).unwrap()[0].1[El::Late.idx()][0], 130.0);
    close(
        t.required(dout, SC).unwrap()[0].1[El::Late.idx()][0],
        1000.0 + 30.0 - 50.0,
    );
}

/// The latency of `Cmd::SetIoLatency` replaces the network latency of a clock at ports, also
/// of a propagated clock; it does not move the clock pins.
#[test]
fn io_latency_replaces_the_network_latency_at_ports() {
    use craft_db::constraints::{Cmd, Constraint, ObjSpec, SrcSpan};
    let snap = reg_to_reg("DFF");
    for propagated in [false, true] {
        let prop = if propagated {
            "set_propagated_clock [get_clocks clk]\n"
        } else {
            ""
        };
        let sdc = format!(
            "{HEAD}set_clock_latency -source 10 [get_clocks clk]\n\
             set_clock_latency 20 [get_clocks clk]\n{prop}\
             set_input_delay 100 -clock clk [get_ports din]\n\
             set_output_delay 50 -clock clk [get_ports dout]\n"
        );
        let mut c = parse(&sdc);
        c.cmds.push(Constraint {
            file: 0,
            at: SrcSpan { start: 0, end: 0 },
            cmd: Cmd::SetIoLatency {
                value: 40.0,
                clock: ObjSpec::Name {
                    text: "clk".to_owned(),
                    at: SrcSpan { start: 0, end: 0 },
                },
            },
        });
        let src = NetlistSource::new(&snap).unwrap();
        let (mut t, _) = Timer::with_source(
            Box::new(src),
            &craft_db::DesignPlacement::new(&snap),
            &mut crate::para::Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &c,
            &knobs(),
            &WireKnobs::default(),
            None,
            &Job::new(None),
        )
        .unwrap();
        let din = at(&mut t, "din");
        let dout = at(&mut t, "dout");
        close(
            t.arrival(din, SC).unwrap()[0].1[El::Late.idx()][0],
            10.0 + 40.0 + 100.0,
        );
        close(
            t.required(dout, SC).unwrap()[0].1[El::Late.idx()][0],
            1000.0 + 10.0 + 40.0 - 50.0,
        );
    }
}

/// With `-reference_pin` the delay counts from the clock arrival at the pin: the source latency
/// plus the propagated delay to the pin, or, where the clock is ideal, the source latency (and
/// for an output delay the latency of the constraints at the pin).
#[test]
fn reference_pin_counts_from_the_clock_arrival_at_the_pin() {
    let snap = reg_to_reg("DFF");
    let sdc = |prop: &str| {
        format!(
            "{HEAD}set_clock_latency -source 10 [get_clocks clk]\n\
             set_clock_latency 20 [get_pins u_ff1/CK]\n{prop}\
             set_input_delay 100 -clock clk -reference_pin [get_pins u_ff1/CK] [get_ports din]\n\
             set_output_delay 50 -clock clk -reference_pin [get_pins u_ff1/CK] [get_ports dout]\n"
        )
    };
    let (mut t, _) = timer(&snap, &sdc(""));
    let din = at(&mut t, "din");
    let dout = at(&mut t, "dout");
    close(t.arrival(din, SC).unwrap()[0].1[El::Late.idx()][0], 110.0);
    close(
        t.required(dout, SC).unwrap()[0].1[El::Late.idx()][0],
        1000.0 + 30.0 - 50.0,
    );
    // Propagated: the clock pin has the arrival of the pre-pass, source latency included.
    let (mut t, _) = timer(&snap, &sdc("set_propagated_clock [get_clocks clk]\n"));
    let ck = at(&mut t, "u_ff1/CK");
    let at_pin = t.arrival(ck, SC).unwrap()[0].1[El::Late.idx()][0];
    close(at_pin, 10.0);
    let din = at(&mut t, "din");
    close(
        t.arrival(din, SC).unwrap()[0].1[El::Late.idx()][0],
        at_pin + 100.0,
    );
}

/// A reference pin needs a clock with a source, and one object.
#[test]
fn reference_pin_errors() {
    let snap = reg_to_reg("DFF");
    let sdc = format!(
        "{HEAD}create_clock -name v -period 1000\n\
         set_input_delay 100 -clock v -reference_pin [get_pins u_ff1/CK] [get_ports din]\n"
    );
    let e = timer_with(&snap, &sdc, &knobs()).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0224");
    let sdc = format!(
        "{HEAD}set_input_delay 100 -clock clk -reference_pin [get_pins u_ff*/CK] [get_ports din]\n"
    );
    let e = timer_with(&snap, &sdc, &knobs()).err().unwrap();
    assert!(
        e.message.contains("names 2 objects") || e.message.contains("TIM0225"),
        "{e:?}"
    );
}

/// A clock gate that is the only clocked cell: its clock pin and its gated clock output report
/// the ideal arrival of the clock, though no register launches anything.
#[test]
fn a_clock_gate_pin_and_its_output_have_the_ideal_clock_arrival() {
    let snap = design(
        &[(
            "u_g",
            "ICG",
            &[("CLK", "n_clk"), ("GATE", "n_en"), ("GCLK", "n_gclk")],
        )],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("en", PortDir::Input, "n_en"),
        ],
    );
    let (mut t, _) = timer(&snap, HEAD);
    for pin in ["u_g/CLK", "u_g/GCLK", "clk"] {
        let v = at(&mut t, pin);
        let arr = t.arrival(v, SC).unwrap();
        assert_eq!(arr.len(), 2, "{pin}");
        assert_eq!(
            t.tags(crate::types::Scenario(0))
                .unwrap()
                .get(arr[0].0)
                .unwrap()
                .edge,
            Rf::Rise,
            "{pin}"
        );
        close(arr[0].1[El::Late.idx()][0], 0.0);
        close(arr[1].1[El::Early.idx()][1], 500.0);
    }
    // The enable pin is the endpoint of the clock gate.
    assert_eq!(t.endpoints()[0].kind, crate::checks::EndKind::IcgEnable);
}

/// The output of a clock buffer reports the clock arrival with the latency of the pin.
#[test]
fn a_clock_buffer_output_has_the_ideal_clock_arrival() {
    let snap = design(
        &[
            ("u_b1", "INV", &[("A", "n_clk"), ("Y", "n_c1")]),
            ("u_b2", "INV", &[("A", "n_c1"), ("Y", "n_c2")]),
            ("u_ff", "DFF", &[("CK", "n_c2"), ("D", "n_d"), ("Q", "n_q")]),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q"),
        ],
    );
    let (mut t, _) = timer(
        &snap,
        &format!("{HEAD}{IO}set_clock_latency 7 [get_pins u_b1/Y]\n"),
    );
    // Two inverters: the polarity at u_b1/Y is inverted and at u_b2/Y the same as the source.
    let y1 = at(&mut t, "u_b1/Y");
    let arr = t.arrival(y1, SC).unwrap();
    assert_eq!(arr.len(), 2);
    // Rising at the pin = falling at the source (500) plus the latency 7.
    close(arr[1].1[El::Late.idx()][0], 507.0);
    close(arr[0].1[El::Late.idx()][1], 7.0);
    let y2 = at(&mut t, "u_b2/Y");
    let arr = t.arrival(y2, SC).unwrap();
    close(arr[0].1[El::Late.idx()][0], 0.0);
}

/// A waveform whose second edge is at the end of the period leaves no low pulse. The reader
/// refuses these too; the timer refuses a constraint set built in memory.
#[test]
fn a_waveform_that_does_not_fit_the_period_is_tim0277() {
    use craft_db::constraints::Cmd;
    let snap = reg_to_reg("DFF");
    for wave in [[0.0, 1000.0], [200.0, 1300.0]] {
        let mut cons = parse(HEAD);
        for k in &mut cons.cmds {
            if let Cmd::CreateClock { waveform, .. } = &mut k.cmd {
                *waveform = Some(wave.to_vec());
            }
        }
        let src = NetlistSource::new(&snap).unwrap();
        let e = Timer::with_source(
            Box::new(src),
            &craft_db::DesignPlacement::new(&snap),
            &mut crate::para::Estimator::new(),
            snap.design.libs.as_deref().unwrap(),
            &cons,
            &knobs(),
            &WireKnobs::default(),
            None,
            &Job::new(None),
        )
        .err()
        .unwrap();
        assert_eq!(*e.code(), CLOCK_WAVEFORM_BAD, "{wave:?}");
        assert_eq!(
            e.message,
            "clock `clk`: its waveform does not fit one period: the last edge is at or beyond \
             the first edge plus the period, so one pulse has no width"
        );
    }
}

/// 3.333 ns and 10 ns meet 1 ps apart at the closest; the pair is reported by the timer.
#[test]
fn clocks_with_a_very_long_common_period_are_reported_by_the_timer() {
    let snap = reg_to_reg("DFF");
    let (_, diags) = timer(
        &snap,
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 10000 -waveform {0 5000} [get_ports clk]\n\
         create_clock -name slow -period 3333 -waveform {0 1666} [get_ports din]\n",
    );
    let n = only(&diags, crate::codes::COMMON_PERIOD_LONG.as_str());
    assert_eq!(n.severity(), Severity::Note);
    assert_eq!(
        n.message,
        "clocks `clk` and `slow` have a common period of 33330000 ps, more than 1000 times \
         the larger period; their closest edges are 1 ps apart"
    );
}

/// The overlay of the placed `db`: every live instance at its committed place, no I/O pins.
fn overlay_of(db: &Db) -> craft_db::PlacementOverlay {
    let snap = db.snapshot();
    let d = &snap.design;
    let die = craft_core::geom::Rect {
        lo: Point { x: 0, y: 0 },
        hi: Point { x: 1, y: 1 },
    };
    let mut ov = craft_db::PlacementOverlay::new(
        die,
        die,
        Vec::new(),
        Vec::new(),
        d.insts.len() as usize,
        d.generation,
    );
    for i in 0..d.insts.len() {
        ov.place(
            craft_core::id::InstId::new(i),
            Point {
                x: *d.insts.x.get(i),
                y: *d.insts.y.get(i),
            },
            *d.insts.orient.get(i),
        );
    }
    ov
}

/// The design with every instance unplaced.
fn unplaced_copy(db: &mut Db) -> Snapshot {
    let mut t = db.begin();
    for i in 0..t.design().insts.len() {
        t.place(
            craft_core::id::InstId::new(i),
            Point { x: 0, y: 0 },
            Orient::N,
            PlaceStatus::Unplaced,
        )
        .unwrap();
    }
    let _ = t.commit("unplace");
    db.snapshot()
}

/// A timer on an overlay gives the bits of a timer on the same positions committed, on a design
/// that has no `placed` fact (it would be `TIM0404`), and the design does not change.
#[test]
fn an_overlay_times_like_the_committed_placement() {
    let mut db = design_db(
        &[
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_b"), ("Q", "n_a")],
            ),
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            (
                "u_ff2",
                "DFF",
                &[("CK", "n_clk"), ("D", "n_c"), ("Q", "n_d")],
            ),
            ("u_inv2", "INV", &[("A", "n_d"), ("Y", "n_b")]),
        ],
        &[("clk", PortDir::Input, "n_clk")],
    );
    let placed = db.snapshot();
    let ov = std::sync::Arc::new(overlay_of(&db));
    let sdc = HEAD.to_owned();
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let want = {
        let (mut t, _) = timer_with(&placed, &sdc, &k).unwrap();
        let v = at(&mut t, "u_ff2/D");
        t.slack(v, SC, El::Late).unwrap().unwrap()
    };
    let bare = unplaced_copy(&mut db);
    // The generation is the same: placing does not compact.
    assert_eq!(bare.design.generation, ov.generation());
    let e = timer_with(&bare, &sdc, &k).err().unwrap();
    assert_eq!(*e.code(), WIRE_NOT_PLACED);
    let epoch = bare.epoch;
    let src = NetlistSource::new(&bare).unwrap();
    let (mut t, _) = Timer::with_source(
        Box::new(src),
        &*ov,
        &mut crate::para::Estimator::new(),
        bare.design.libs.as_deref().unwrap(),
        &parse(&sdc),
        &k,
        &WireKnobs::default(),
        None,
        &Job::new(None),
    )
    .unwrap();
    let v = at(&mut t, "u_ff2/D");
    let got = t.slack(v, SC, El::Late).unwrap().unwrap();
    assert_eq!(
        [got[0].to_bits(), got[1].to_bits()],
        [want[0].to_bits(), want[1].to_bits()]
    );
    assert_eq!(db.snapshot().epoch, epoch, "nothing was committed");
    assert!(
        (0..bare.design.insts.len())
            .all(|i| *bare.design.insts.status.get(i) == PlaceStatus::Unplaced),
        "no instance became placed"
    );
}

/// An overlay without a place for an instance leaves its pins without a location (`TIM0401`),
/// and an overlay of another generation is `TIM0411`.
#[test]
fn an_overlay_must_cover_the_pins_and_belong_to_the_design() {
    let mut db = design_db(
        &[
            ("u_inv1", "INV", &[("A", "n_a"), ("Y", "n_c")]),
            ("u_inv2", "INV", &[("A", "n_c"), ("Y", "n_a")]),
        ],
        &[],
    );
    let ov = overlay_of(&db);
    let ov = {
        let snap = db.snapshot();
        let d = &snap.design;
        let mut o = craft_db::PlacementOverlay::new(
            ov.die(),
            ov.core(),
            Vec::new(),
            Vec::new(),
            d.insts.len() as usize,
            d.generation,
        );
        o.place(
            craft_core::id::InstId::new(0),
            Point { x: 0, y: 0 },
            Orient::N,
        );
        o
    };
    let bare = unplaced_copy(&mut db);
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..knobs()
    };
    let job = Job::new(None);
    let make = |ov: craft_db::PlacementOverlay| {
        Timer::new_placed(
            &bare,
            &ov,
            &mut crate::para::Estimator::new(),
            &k,
            &WireKnobs::default(),
            None,
            &job,
        )
    };
    let e = make(ov.clone()).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0401", "{}", e.message);
    let stale = {
        let snap = db.snapshot();
        craft_db::PlacementOverlay::new(
            ov.die(),
            ov.core(),
            Vec::new(),
            Vec::new(),
            snap.design.insts.len() as usize,
            snap.design.generation + 1,
        )
    };
    let e = make(stale).err().unwrap();
    assert_eq!(e.code().as_str(), "TIM0411");
    assert!(
        e.message.contains("placement was made for generation 1;")
            && e.message.contains("the design is at generation 0"),
        "{}",
        e.message
    );
}

/// The clock reaches `u_ff1` through an inverter, as in `clock_through_inverter_flips_polarity`.
fn inverted_clock() -> Snapshot {
    design(
        &[
            ("u_cinv", "INV", &[("A", "n_clk"), ("Y", "n_ckb")]),
            (
                "u_ff1",
                "DFF",
                &[("CK", "n_ckb"), ("D", "n_d"), ("Q", "n_q1")],
            ),
        ],
        &[
            ("clk", PortDir::Input, "n_clk"),
            ("din", PortDir::Input, "n_d"),
            ("dout", PortDir::Output, "n_q1"),
        ],
    )
}

/// `set_sense -positive` and `-negative` give the clock the polarity at the pin, whatever the
/// cells before it do.
#[test]
fn set_sense_gives_the_clock_a_polarity_at_the_pin() {
    let snap = inverted_clock();
    let polarity = |sense: &str| {
        let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}{sense}"));
        let ck = at(&mut t, "u_ff1/CK");
        t.clock_net().pins_at(ck).to_vec()
    };
    let ck = |t: &mut Timer| at(t, "u_ff1/CK");
    let (mut t, _) = timer(&snap, &format!("{HEAD}{IO}"));
    let ck = ck(&mut t);
    // The inverter makes it a falling clock.
    assert_eq!(polarity(""), [(ck, crate::types::ClockId(0), Rf::Fall)]);
    // `-positive` makes the clock rising at the pin; `-negative` agrees with the inverter.
    assert_eq!(
        polarity("set_sense -positive [get_pins u_ff1/CK]\n"),
        [(ck, crate::types::ClockId(0), Rf::Rise)]
    );
    assert_eq!(
        polarity("set_sense -negative [get_pins u_ff1/CK]\n"),
        [(ck, crate::types::ClockId(0), Rf::Fall)]
    );
    // Another name of the same command, and a clock that is not the one: no effect.
    assert_eq!(
        polarity("set_clock_sense -positive [get_pins u_ff1/CK]\n"),
        [(ck, crate::types::ClockId(0), Rf::Rise)]
    );
    let two = format!(
        "{HEAD}{IO}create_clock -name other -period 1000 [get_ports din]\n\
         set_sense -positive -clocks other [get_pins u_ff1/CK]\n"
    );
    let (mut t, _) = timer(&snap, &two);
    let ck = at(&mut t, "u_ff1/CK");
    assert_eq!(
        t.clock_net().pins_at(ck),
        &[(ck, crate::types::ClockId(0), Rf::Fall)]
    );
}

/// `set_sense -stop_propagation` ends the clock at the pin: it is reached and goes no
/// further.
#[test]
fn set_sense_stop_propagation_ends_the_clock_at_the_pin() {
    let snap = inverted_clock();
    let sdc = format!("{HEAD}{IO}set_sense -stop_propagation [get_pins u_cinv/Y]\n");
    let (mut t, _) = timer(&snap, &sdc);
    let y = at(&mut t, "u_cinv/Y");
    let ck = at(&mut t, "u_ff1/CK");
    assert!(t.clock_net().is_member(y));
    assert_eq!(t.clock_net().pins_at(ck), []);
    // Only the clock named by `-clocks` stops there.
    let sdc = format!(
        "{HEAD}{IO}create_clock -name other -period 1000 [get_ports din]\n\
         set_sense -stop_propagation -clocks other [get_pins u_cinv/Y]\n"
    );
    let (mut t, _) = timer(&snap, &sdc);
    let ck = at(&mut t, "u_ff1/CK");
    assert_eq!(
        t.clock_net().pins_at(ck),
        &[(ck, crate::types::ClockId(0), Rf::Fall)]
    );
}
