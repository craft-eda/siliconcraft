//! The stage model against the timer on generated stage nets (needs `SC_SKY130_HD`): the nets of
//! `craft_testdata::stage_nets`, placed, in the timer of the corpus flow (`correlate`, the Steiner
//! wire, the effective capacitance, the wire RC of the sky130 platform). The stage of each net
//! through `StageCalc` is compared with what the timer has per edge, term by term. The model is
//! not the timer's everywhere yet, so the test asserts the gap of each term: `EXPECTED` is the gap,
//! and a step that closes one changes its row.
#![allow(
    clippy::unwrap_used,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    clippy::type_complexity,
    reason = "test code"
)]

use std::collections::BTreeMap;
use std::fmt::Write as _;

use craft_core::geom::{Orient, Point, Rect};
use craft_core::id::{NetId, PortId};
use craft_db::{Db, MasterRef, PlaceStatus, PortDir};
use craft_kernel::Job;
use craft_testdata::stage_nets::{DriverKind, StageNet, design, sdc};
use sc_timing::stage::{StageDetail, StageWire};
use sc_timing::{El, Scenario, Timer, TimingKnobs, WireKnobs};

use crate::common::{sdc as read_sdc, sky130};

/// The signal wire of the sky130 platform (`setRC.tcl`, met1), kOhm and fF per um.
pub(crate) const WIRE_R: f64 = 1.20565E-03;
pub(crate) const WIRE_C: f64 = 1.72375E-01;

/// The design of `nets` with its constraints.
pub(crate) fn build(nets: &[StageNet]) -> (Db, BTreeMap<String, NetId>) {
    build_with(nets, false)
}

/// The constraints that make the early slews at the driver inputs half of the late ones, so the
/// two sides of the timer differ on every net.
fn early_slews(nets: &[StageNet]) -> String {
    let mut t = String::new();
    for n in nets {
        let half = f64::from(n.in_slew_ps) / 2000.0;
        if n.kind == DriverKind::Flop {
            let _ = writeln!(
                t,
                "set_clock_transition -min {half:.4} [get_clocks ck{}]",
                n.in_slew_ps
            );
        } else {
            let _ = writeln!(
                t,
                "set_input_transition -min {half:.4} [get_ports {}]",
                n.in_port()
            );
        }
    }
    t
}

/// [`build`] with the early slews at the inputs half of the late ones when `split`.
pub(crate) fn build_with(nets: &[StageNet], split: bool) -> (Db, BTreeMap<String, NetId>) {
    let libs = sky130();
    let d = design(nets);
    let mut db = Db::new();
    let mut t = db.begin();
    t.set_libs(libs.clone()).unwrap();
    let top = t.add_module("top");
    t.set_top(Some(top)).unwrap();
    let mut net_ids: BTreeMap<String, NetId> = BTreeMap::new();
    let mut net = |t: &mut craft_db::Txn<'_>, n: &str| {
        *net_ids
            .entry(n.to_owned())
            .or_insert_with(|| t.add_net(craft_db::ROOT_SCOPE, n, top).unwrap())
    };
    for p in &d.ports {
        let id = net(&mut t, &p.net);
        let port = t.add_port(top, &p.name, None, PortDir::Input).unwrap();
        t.connect_port(port, Some(id)).unwrap();
        let pin = t.add_io_pin(port).unwrap();
        t.set_io_pin_shape(
            pin,
            None,
            Rect::new(Point { x: -70, y: 0 }, Point { x: 70, y: 140 }),
        )
        .unwrap();
        t.place_io_pin(
            pin,
            Point {
                x: p.at.0,
                y: p.at.1,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
    }
    let mut insts = BTreeMap::new();
    for i in &d.insts {
        let cell = libs.cell(i.cell).unwrap();
        let inst = t
            .add_inst(craft_db::ROOT_SCOPE, &i.name, top, MasterRef::LibCell(cell))
            .unwrap();
        t.place(
            inst,
            Point {
                x: i.at.0,
                y: i.at.1,
            },
            Orient::N,
            PlaceStatus::Placed,
        )
        .unwrap();
        insts.insert(i.name.clone(), inst);
    }
    for c in &d.conns {
        let id = net(&mut t, &c.net);
        let pin = t.add_pin(insts[&c.inst], c.pin).unwrap();
        t.connect(pin, Some(id)).unwrap();
    }
    let text = if split {
        sdc(nets) + &early_slews(nets)
    } else {
        sdc(nets)
    };
    t.add_constraints("stage.sdc", "default", read_sdc(&text, "stage.sdc"))
        .unwrap();
    let _ = t.commit("stage nets");
    (db, net_ids)
}

/// The timer of the corpus flow on `db`: `correlate`, the Steiner wire, the effective
/// capacitance.
pub(crate) fn timer(db: &Db) -> Timer {
    timer_bounded(db, None)
}

/// [`timer`] with an estimator that gives a net of `bound` sinks or more the strip bound of its
/// wire (`Estimator::bounded`), as the stage `buffer` judges.
pub(crate) fn timer_bounded(db: &Db, bound: Option<u32>) -> Timer {
    let k = TimingKnobs {
        delay_calc: "correlate".to_owned(),
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    };
    let w = WireKnobs {
        signal_r_kohm_per_um: WIRE_R,
        signal_c_ff_per_um: WIRE_C,
        ..WireKnobs::default()
    };
    let snap = db.snapshot();
    let at = craft_db::DesignPlacement::of(db.id(), &snap);
    let mut para = bound.map_or_else(sc_timing::Estimator::new, sc_timing::Estimator::bounded);
    let (mut t, _) = Timer::from_db(db, &at, &mut para, &k, &w, &Job::new(None)).unwrap();
    t.update(&Job::new(None)).unwrap();
    crate::put_para(para);
    t
}

/// One edge pair of values `[rise, fall]`.
pub(crate) type Rise2 = [f64; 2];

/// What a stage gives, per edge: the delay and slew at the driver output, the wire delay and
/// the slew at each sink.
#[derive(Clone, Debug)]
pub(crate) struct Terms {
    pub delay: Rise2,
    pub slew: Rise2,
    pub wire: Vec<Rise2>,
    pub sink_slew: Vec<Rise2>,
}

/// The timer's terms of net `n` on the side `el`: the arrivals and slews of its pins.
pub(crate) fn timer_terms_on(t: &mut Timer, n: &StageNet, el: El) -> Terms {
    let sc = Scenario(0);
    let late = el.idx();
    let arr = |t: &mut Timer, name: &str| -> [f64; 2] {
        let v = t.vertex(name).unwrap_or_else(|| panic!("no pin {name}"));
        let tags = t.arrival(v, sc).unwrap();
        assert_eq!(tags.len(), 1, "{name}: {tags:?}");
        tags[0].1[late]
    };
    let slew = |t: &mut Timer, name: &str| -> [f64; 2] {
        let v = t.vertex(name).unwrap();
        t.slew(v, sc).unwrap()[late]
    };
    let drv = n.driver_name();
    let out = if matches!(n.kind, DriverKind::Port | DriverKind::PortCell) {
        n.in_port()
    } else {
        format!("{drv}/{}", n.out_pin)
    };
    let a_out = arr(t, &out);
    let delay = match n.kind {
        DriverKind::Port | DriverKind::PortCell | DriverKind::Flop => a_out,
        k => {
            let a_in = arr(t, &format!("{drv}/{}", n.in_pin));
            if matches!(k, DriverKind::Buf) {
                [a_out[0] - a_in[0], a_out[1] - a_in[1]]
            } else {
                // Inverting: the output rise follows the input fall.
                [a_out[0] - a_in[1], a_out[1] - a_in[0]]
            }
        }
    };
    let mut wire = Vec::new();
    let mut sink_slew = Vec::new();
    for (j, s) in n.sinks.iter().enumerate() {
        let name = format!("{}/{}", n.sink_name(j), s.pin);
        let a = arr(t, &name);
        wire.push([a[0] - a_out[0], a[1] - a_out[1]]);
        sink_slew.push(slew(t, &name));
    }
    Terms {
        delay,
        slew: slew(t, &out),
        wire,
        sink_slew,
    }
}

/// The terms of the stage detail `d`.
pub(crate) fn detail_terms(d: &StageDetail) -> Terms {
    Terms {
        delay: d.delay_ps,
        slew: d.out_slew_ps,
        wire: (0..d.sink[0].len())
            .map(|k| [d.sink[0][k].delay_ps, d.sink[1][k].delay_ps])
            .collect(),
        sink_slew: (0..d.sink[0].len())
            .map(|k| [d.sink[0][k].slew_ps, d.sink[1][k].slew_ps])
            .collect(),
    }
}

/// The stage of net `n` as the buffering and repair steps ask for it on the side `el`:
/// `driver_stage_detail` of the driver cell with the input slews of the timer, or
/// `port_stage_detail_on` of a port; with the tree of the stage made once and passed to the call
/// when `on_tree`.
pub(crate) fn caller_terms_in(
    t: &mut Timer,
    db: &Db,
    ids: &BTreeMap<String, NetId>,
    n: &StageNet,
    on_tree: bool,
    el: El,
) -> Terms {
    let sc = Scenario(0);
    let snap = db.snapshot();
    let placement = craft_db::DesignPlacement::of(db.id(), &snap);
    let design_net = ids[&n.out_net()];
    let flat = t.flat_net(design_net).unwrap();
    let guard = t.drc_ready(sc).unwrap();
    let ready = guard.ready();
    let st = ready.net_stage(flat, &placement).unwrap();
    let inputs = ready.driver_inputs();
    let detail = if let Some((pin, cell, out_pin)) = st.driver {
        let calc = guard
            .stage_calc(sc, StageWire::Signal)
            .unwrap()
            .with_inputs(&inputs)
            .on_side(el);
        let v = guard.pin_vertex(pin).unwrap();
        if on_tree {
            let tree = calc.stage_tree(st.at.unwrap(), &st.sinks).unwrap();
            calc.driver_stage_detail_on(&tree, cell, out_pin, v.0, st.at.unwrap(), &st.sinks)
                .unwrap()
        } else {
            calc.driver_stage_detail(cell, out_pin, v.0, st.at.unwrap(), &st.sinks)
                .unwrap()
        }
    } else {
        let port: PortId = guard.net_driver_port(flat).unwrap();
        guard
            .port_stage_detail_on(sc, port, st.at.unwrap(), &st.sinks, false, el)
            .unwrap()
            .unwrap()
    };
    detail_terms(&detail)
}

/// The largest absolute difference of the stage model and the timer, per term and kind of
/// driver, over the nets, edges and sinks of `nets`: `(term, kind) -> ps`.
pub(crate) fn gaps(nets: &[StageNet]) -> BTreeMap<(&'static str, DriverKind), f64> {
    gaps_on(nets, None, El::Late)
}

/// [`gaps`] against a timer whose estimator has the terminal bound `bound`.
pub(crate) fn gaps_bounded(
    nets: &[StageNet],
    bound: Option<u32>,
) -> BTreeMap<(&'static str, DriverKind), f64> {
    gaps_on(nets, bound, El::Late)
}

/// [`gaps_bounded`] on the side `el`.
pub(crate) fn gaps_on(
    nets: &[StageNet],
    bound: Option<u32>,
    el: El,
) -> BTreeMap<(&'static str, DriverKind), f64> {
    let (db, ids) = build_with(nets, el == El::Early);
    let mut t = timer_bounded(&db, bound);
    let mut out: BTreeMap<(&'static str, DriverKind), f64> = BTreeMap::new();
    for n in nets {
        let a = timer_terms_on(&mut t, n, el);
        let b = caller_terms_in(&mut t, &db, &ids, n, false, el);
        let mut put = |term: &'static str, x: f64, y: f64| {
            let g = out.entry((term, n.kind)).or_insert(0.0);
            *g = g.max((x - y).abs());
        };
        for rf in 0..2 {
            put("delay", a.delay[rf], b.delay[rf]);
            put("slew", a.slew[rf], b.slew[rf]);
            for k in 0..a.wire.len() {
                put("wire", a.wire[k][rf], b.wire[k][rf]);
                put("sink_slew", a.sink_slew[k][rf], b.sink_slew[k][rf]);
            }
        }
    }
    out
}

/// The gap of each term and kind of driver on [`craft_testdata::stage_nets::subset`] on the code
/// that gives it, in ps: the divergences that remain of the plan (`plan-net-delay-model`); 0 is equality with the
/// timer. A step that closes a divergence changes its rows to 0; one that moves a row by more
/// than its tolerance fails here until the row is updated.
const EXPECTED: &[(&str, DriverKind, f64)] = &[
    ("delay", DriverKind::Buf, 0.0),
    ("delay", DriverKind::Inv, 0.0),
    ("delay", DriverKind::Nand2, 0.0),
    ("delay", DriverKind::Flop, 0.0),
    ("delay", DriverKind::Port, 0.0),
    ("delay", DriverKind::PortCell, 0.0),
    ("sink_slew", DriverKind::Buf, 0.0),
    ("sink_slew", DriverKind::Inv, 0.0),
    ("sink_slew", DriverKind::Nand2, 0.0),
    ("sink_slew", DriverKind::Flop, 0.0),
    ("sink_slew", DriverKind::Port, 0.0),
    ("sink_slew", DriverKind::PortCell, 0.0),
    ("slew", DriverKind::Buf, 0.0),
    ("slew", DriverKind::Inv, 0.0),
    ("slew", DriverKind::Nand2, 0.0),
    ("slew", DriverKind::Flop, 0.0),
    ("slew", DriverKind::Port, 0.0),
    ("slew", DriverKind::PortCell, 0.0),
    ("wire", DriverKind::Buf, 0.0),
    ("wire", DriverKind::Inv, 0.0),
    ("wire", DriverKind::Nand2, 0.0),
    ("wire", DriverKind::Flop, 0.0),
    ("wire", DriverKind::Port, 0.0),
    ("wire", DriverKind::PortCell, 0.0),
];

/// The tolerance of a row: 2 percent and 0.01 ps (the subset and the library are fixed, the
/// numbers are deterministic); a row of 0 is equality up to rounding of the last bit.
fn agrees(got: f64, want: f64) -> bool {
    if want == 0.0 {
        return got.abs() <= 1e-9;
    }
    (got - want).abs() <= 0.02 * want.abs() + 0.01
}

#[test]
fn the_stage_model_has_the_gaps_to_the_timer_that_the_plan_lists() {
    let got = gaps(&craft_testdata::stage_nets::subset());
    let mut bad = Vec::new();
    for (term, kind, want) in EXPECTED {
        let g = got.get(&(*term, *kind)).copied().unwrap_or(f64::NAN);
        if !agrees(g, *want) {
            bad.push(format!("{term} {kind:?}: {g:.4} ps, expected {want}"));
        }
    }
    for ((term, kind), g) in &got {
        if !EXPECTED.iter().any(|(t, k, _)| t == term && k == kind) {
            bad.push(format!("{term} {kind:?}: {g:.4} ps has no row"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Prints the rows of `EXPECTED`.
#[test]
#[ignore = "prints the table of EXPECTED"]
fn print_the_gaps() {
    for ((term, kind), g) in gaps(&craft_testdata::stage_nets::subset()) {
        println!("    (\"{term}\", DriverKind::{kind:?}, {g:.4}),");
    }
}

/// One tree of a stage serves every driver cell at its output pin place: the detail on the tree
/// is the detail of the call that builds its own, bit for bit (a port net has no driver cell and
/// takes no tree).
#[test]
fn a_stage_on_its_tree_equals_the_stage_that_builds_its_own() {
    let nets = craft_testdata::stage_nets::subset();
    let (db, ids) = build(&nets);
    let mut t = timer(&db);
    let bits = |x: &Terms| -> Vec<u64> {
        let mut v: Vec<f64> = x.delay.iter().chain(&x.slew).copied().collect();
        v.extend(x.wire.iter().flatten());
        v.extend(x.sink_slew.iter().flatten());
        v.iter().map(|f| f.to_bits()).collect()
    };
    let mut checked = 0;
    for n in &nets {
        let own = caller_terms_in(&mut t, &db, &ids, n, false, El::Late);
        let shared = caller_terms_in(&mut t, &db, &ids, n, true, El::Late);
        assert_eq!(bits(&own), bits(&shared), "{}", n.out_net());
        checked += 1;
    }
    assert!(checked > 20, "{checked} nets");
}

/// A stage of as many sinks as the terminal bound of the estimator has the strip bound of its
/// wire, as the timed net has: no term differs from the timer, on the nets at the bound and the
/// ones below it.
#[test]
fn a_stage_at_the_strip_bound_equals_the_timer() {
    let nets = craft_testdata::stage_nets::subset();
    assert!(
        nets.iter().any(|n| n.sinks.len() >= 8),
        "no net at the bound"
    );
    assert!(
        nets.iter().any(|n| n.sinks.len() < 8),
        "no net below the bound"
    );
    let got = gaps_bounded(&nets, Some(8));
    let bad: Vec<String> = got
        .iter()
        .filter(|(_, g)| **g > 1e-9)
        .map(|((t, k), g)| format!("{t} {k:?}: {g:.4} ps"))
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The early side: the stage on `El::Early` has the timer's early arrivals, slews and wire
/// delays on every term, for the drivers and the ports of the generated nets, with early input
/// slews at half the late ones (`early_slews`), so the sides differ.
#[test]
fn the_early_stage_equals_the_timer() {
    let got = gaps_on(&craft_testdata::stage_nets::subset(), None, El::Early);
    assert!(!got.is_empty());
    let bad: Vec<String> = got
        .iter()
        .filter(|(_, g)| **g > 1e-9)
        .map(|((t, k), g)| format!("{t} {k:?}: {g:.4} ps"))
        .collect();
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// The stage of net `n` as a caller that knows the input slew of each edge asks for it:
/// `arc_stage_detail` of the arcs of the driver cell from its input pin, at the late slews of the
/// timer at that pin, or `ideal_stage_detail` of a port without a driving cell at the slews of
/// the timer at the port. `None` for a port with a driving cell.
fn per_edge_terms(
    t: &mut Timer,
    db: &Db,
    ids: &BTreeMap<String, NetId>,
    n: &StageNet,
) -> Option<Terms> {
    let sc = Scenario(0);
    let libs = sky130();
    let input = match n.kind {
        DriverKind::PortCell => return None,
        DriverKind::Port => n.in_port(),
        _ => format!("{}/{}", n.driver_name(), n.in_pin),
    };
    let v = t.vertex(&input).unwrap();
    let in_slew = if n.kind == DriverKind::Flop {
        // The clock pin of a flop: the transition of its ideal clock, as the clock-to-output
        // arc reads it.
        let job = Job::new(None);
        let at = t.clock_latency_at(sc, &[v], &job).unwrap();
        assert_eq!(at[0].len(), 1, "{input}");
        at[0][0].slew[El::Late.idx()]
    } else {
        t.slew(v, sc).unwrap()[El::Late.idx()]
    };
    let snap = db.snapshot();
    let placement = craft_db::DesignPlacement::of(db.id(), &snap);
    let flat = t.flat_net(ids[&n.out_net()]).unwrap();
    let guard = t.drc_ready(sc).unwrap();
    let st = guard.ready().net_stage(flat, &placement).unwrap();
    let calc = guard.stage_calc(sc, StageWire::Signal).unwrap();
    let at = st.at.unwrap();
    let d = if n.kind == DriverKind::Port {
        calc.ideal_stage_detail(at, &st.sinks, in_slew).unwrap()
    } else {
        let cell = libs.cell(n.cell).unwrap();
        let pins = &libs.master(cell).pins;
        let pin =
            |name: &str| u16::try_from(pins.iter().position(|p| p.name == name).unwrap()).unwrap();
        calc.arc_stage_detail(cell, pin(n.in_pin), pin(n.out_pin), at, &st.sinks, in_slew)
            .unwrap()
    };
    Some(detail_terms(&d))
}

/// A stage timed from the slew of each input edge is the timer's, term by term and on both
/// edges, for every kind of driver of the generated nets but a port with a driving cell: the
/// arcs of a cell from one input pin, and an ideal driver for a port without a driving cell.
#[test]
fn a_stage_from_the_slew_of_each_edge_equals_the_timer() {
    let nets = craft_testdata::stage_nets::subset();
    let (db, ids) = build(&nets);
    let mut t = timer(&db);
    let mut worst = 0.0_f64;
    let mut kinds = std::collections::BTreeSet::new();
    for n in &nets {
        let Some(b) = per_edge_terms(&mut t, &db, &ids, n) else {
            continue;
        };
        let a = timer_terms_on(&mut t, n, El::Late);
        kinds.insert(format!("{:?}", n.kind));
        for rf in 0..2 {
            let mut d = vec![
                (a.delay[rf] - b.delay[rf]).abs(),
                (a.slew[rf] - b.slew[rf]).abs(),
            ];
            for k in 0..a.wire.len() {
                d.push((a.wire[k][rf] - b.wire[k][rf]).abs());
                d.push((a.sink_slew[k][rf] - b.sink_slew[k][rf]).abs());
            }
            for x in d {
                assert!(x.is_finite(), "{}: {a:?} {b:?}", n.out_net());
                worst = worst.max(x);
            }
        }
    }
    assert_eq!(kinds.len(), 5, "{kinds:?}");
    assert!(worst <= 1e-9, "largest difference {worst} ps");
}

/// A clock gate driving a lumped stage: per edge its delay and output slew are the Liberty table
/// of its arc at the slew of the same edge at its input (positive unate), so the delay moves
/// with that slew, and the edges differ as the table does.
#[test]
fn the_arcs_of_a_stage_read_the_slew_of_each_edge() {
    use sc_timing::delay::{DelayMode, PackedLib, calc};
    use sc_timing::stage::{StageCalc, StageSink};
    use sc_timing::types::Rf;
    let libs = sky130();
    let (lib, _) = PackedLib::build(libs).unwrap();
    let cell = libs.cell("sky130_fd_sc_hd__dlclkp_1").unwrap();
    let pins = &libs.master(cell).pins;
    let pin =
        |name: &str| u16::try_from(pins.iter().position(|p| p.name == name).unwrap()).unwrap();
    let (from, to) = (pin("CLK"), pin("GCLK"));
    let s = StageCalc::lumped(&lib, DelayMode::Correlate);
    let at = Point { x: 0, y: 0 };
    let load = 20.0;
    let sinks = [StageSink {
        at,
        cap_ff: load,
        pin: None,
    }];
    let table = |rf: Rf, slew: f64| {
        lib.arcs_of(cell)
            .iter()
            .filter(|a| a.from_pin == from && a.to_pin == to)
            .filter_map(|a| calc(DelayMode::Correlate).arc(&lib, a, slew, load, rf))
            .fold((f64::NEG_INFINITY, f64::NEG_INFINITY), |b, o| {
                (b.0.max(o.delay), b.1.max(o.slew))
            })
    };
    let a = s
        .arc_stage_detail(cell, from, to, at, &sinks, [50.0, 300.0])
        .unwrap();
    let b = s
        .arc_stage_detail(cell, from, to, at, &sinks, [300.0, 50.0])
        .unwrap();
    for (d, slews) in [(&a, [50.0, 300.0]), (&b, [300.0, 50.0])] {
        for rf in Rf::ALL {
            let (delay, slew) = table(rf, slews[rf.idx()]);
            assert_eq!(d.delay_ps[rf.idx()], delay, "{rf:?} {slews:?}");
            assert_eq!(d.out_slew_ps[rf.idx()], slew, "{rf:?} {slews:?}");
        }
    }
    let rise = Rf::Rise.idx();
    assert!(
        b.delay_ps[rise] - a.delay_ps[rise] > 20.0,
        "{} {}",
        a.delay_ps[rise],
        b.delay_ps[rise]
    );
    assert_ne!(a.delay_ps[rise], a.delay_ps[Rf::Fall.idx()]);
}
