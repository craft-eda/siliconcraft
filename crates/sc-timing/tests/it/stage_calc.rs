//! The stage calculation of a buffering pass: the bits of the estimates are pinned, a
//! `StageCalc` without a design gives the bits of the timer's, and the detail per edge and per
//! sink is the one the estimates are the maxima of (needs `SC_ASAP7`).
#![allow(
    clippy::unwrap_used,
    clippy::float_cmp,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    reason = "test code"
)]

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_core::id::LibCellId;
use sc_buffer::StageModel;
use sc_timing::delay::{DelayMode, PackedLib};
use sc_timing::para::WireCtx;
use sc_timing::stage::{StageCalc, StageDetail, StageEst, StageSink, StageWire};
use sc_timing::wire::unit_rc::UnitRc;
use sc_timing::{Timer, TimingKnobs};

use crate::layer_rc::{CLOCK, SIGNAL, explicit, timer_knobs, with_rc};

/// The timing knobs of mode `mode` with the Steiner wire model.
fn knobs(mode: &str) -> TimingKnobs {
    TimingKnobs {
        delay_calc: mode.to_owned(),
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    }
}

fn timer(mode: &str) -> Timer {
    let (t, _) = timer_knobs(with_rc(), false, &knobs(mode), &explicit()).unwrap();
    assert!(t.has_wire_model());
    t
}

/// The buffer cells of the library set, in ID order.
fn buffers(t: &Timer) -> Vec<LibCellId> {
    (0..with_rc().cell_count())
        .map(LibCellId::new)
        .filter(|&c| t.buffer_timing(sc_timing::Scenario(0), c).is_some())
        .collect()
}

fn dbu(um: f64) -> i32 {
    (um * f64::from(with_rc().dbu_per_micron())).round() as i32
}

fn sink(x: f64, y: f64, cap_ff: f64) -> StageSink {
    StageSink {
        at: Point {
            x: dbu(x),
            y: dbu(y),
        },
        cap_ff,
        pin: None,
    }
}

/// Sink sets of one, three and eight sinks around the origin of the stage.
fn sink_sets() -> Vec<Vec<StageSink>> {
    vec![
        vec![sink(12.0, 0.0, 0.6)],
        vec![
            sink(5.0, 3.0, 0.5),
            sink(-20.0, 4.0, 1.2),
            sink(40.0, -15.0, 2.0),
        ],
        (0..8)
            .map(|k| {
                let k = f64::from(k);
                sink(7.0 * k - 20.0, 3.0 * k * k - 30.0, 0.4 + 0.3 * k)
            })
            .collect(),
    ]
}

/// One query of a stage.
enum Query {
    /// A buffer, its sinks and its input slew.
    Buffer(LibCellId, Vec<StageSink>, f64),
    /// A driver cell, its output pin and its sinks.
    Driver(LibCellId, u16, Vec<StageSink>),
}

/// Each buffer with each sink set at three input slews, then the driver stage of the inverter
/// and of the register output with each sink set.
fn queries(t: &Timer) -> Vec<Query> {
    let mut q = Vec::new();
    for b in buffers(t) {
        for sinks in sink_sets() {
            for slew in [0.0, 20.0, 80.0] {
                q.push(Query::Buffer(b, sinks.clone(), slew));
            }
        }
    }
    for (cell, pin) in [("INVx1_ASAP7_75t_R", "Y"), ("DFFHQNx1_ASAP7_75t_R", "QN")] {
        let c = with_rc().cell(cell).unwrap();
        let p = with_rc()
            .master(c)
            .pins
            .iter()
            .position(|q| q.name == pin)
            .unwrap() as u16;
        for sinks in sink_sets() {
            q.push(Query::Driver(c, p, sinks));
        }
    }
    q
}

fn est_bits(e: StageEst) -> [u64; 3] {
    [
        e.load_ff.to_bits(),
        e.delay_ps.to_bits(),
        e.worst_slew_ps.to_bits(),
    ]
}

/// Every number of a detail as bits, in a fixed order (NaN compares by its bits too).
fn detail_bits(d: &StageDetail) -> Vec<u64> {
    let mut v = Vec::new();
    for i in 0..2 {
        v.extend([
            d.load_ff[i].to_bits(),
            d.delay_ps[i].to_bits(),
            d.out_slew_ps[i].to_bits(),
        ]);
        for s in &d.sink[i] {
            v.extend([s.delay_ps.to_bits(), s.slew_ps.to_bits()]);
        }
    }
    v
}

/// The bits of the estimates of the timer for every query, with the wire model and lumped.
fn estimate_bits(t: &Timer) -> Vec<u64> {
    let at = Point { x: 0, y: 0 };
    let mut out = Vec::new();
    for lumped in [false, true] {
        for q in queries(t) {
            let e = match &q {
                Query::Buffer(b, sinks, slew) => {
                    t.stage_estimate(sc_timing::Scenario(0), *b, at, sinks, *slew, lumped)
                }
                Query::Driver(c, p, sinks) => {
                    t.driver_stage_estimate(sc_timing::Scenario(0), *c, *p, at, sinks, lumped)
                }
            };
            out.extend(est_bits(e.unwrap()));
        }
    }
    out
}

/// The details of `calc` for every query.
fn details(t: &Timer, calc: &StageCalc<'_>) -> Vec<StageDetail> {
    let at = Point { x: 0, y: 0 };
    queries(t)
        .iter()
        .map(|q| match q {
            Query::Buffer(b, sinks, slew) => calc.stage_detail(*b, at, sinks, *slew),
            Query::Driver(c, p, sinks) => {
                calc.driver_stage_detail(*c, *p, sc_buffer::NO_DRIVER, at, sinks)
            }
        })
        .collect::<Result<_, _>>()
        .unwrap()
}

/// The hash of `bits` in hex.
fn digest(bits: &[u64]) -> String {
    let mut h = blake3::Hasher::new();
    for b in bits {
        h.update(&b.to_le_bytes());
    }
    h.finalize().to_hex().to_string()
}

#[test]
fn stage_estimates_keep_their_bits() {
    // `correlate` is pinned on the commit before `StageCalc` was taken out of the
    // timer: the extraction and `StageDetail` change no bit of an estimate. `gain` is pinned at
    // the tree threshold of the largest cell of the sizing family: a net is a tree only above
    // the target times that cell's gain unit (the one change of its bits).
    let want = [
        (
            "correlate",
            "bdc8194c04f5b2ee82279ec9573922570011d005f5db859b7bd642fd309725f1",
        ),
        (
            "gain",
            "adbdf500a11151b17d5bcb2d553e47912a28c051decb41cc95b9049a512ecb41",
        ),
    ];
    let mut got = Vec::new();
    for (mode, _) in want {
        let bits = estimate_bits(&timer(mode));
        assert!(bits.len() > 300, "{}", bits.len());
        got.push((mode, digest(&bits)));
    }
    assert_eq!(
        got,
        want.iter()
            .map(|&(m, d)| (m, d.to_owned()))
            .collect::<Vec<_>>()
    );
}

/// The bits of the estimate and of the worse edge of each sink (wire delay and slew) for every
/// query on the signal wire and on the clock wire.
fn sink_bits(t: &Timer) -> Vec<u64> {
    let mut out = Vec::new();
    for wire in [StageWire::Signal, StageWire::Clock] {
        let calc = t.stage_calc(sc_timing::Scenario(0), wire).unwrap();
        for d in details(t, &calc) {
            out.extend(est_bits(d.est()));
            let mut w = Vec::new();
            d.worst_sinks(&mut w);
            for s in w {
                out.extend([s.delay_ps.to_bits(), s.slew_ps.to_bits()]);
            }
        }
    }
    out
}

#[test]
fn the_worst_sinks_on_each_wire_keep_their_bits() {
    // Pinned with the per-sink queries of the timer that `stage_detail` replaced (the
    // estimate and the larger edge of each sink, on the signal and the clock wire).
    let want = [(
        "correlate",
        "6c10206c688fc882768898c0c57fe67caf77965ad067112d50980c72cb4af9bb",
    )];
    let got: Vec<(&str, String)> = want
        .iter()
        .map(|&(m, _)| (m, digest(&sink_bits(&timer(m)))))
        .collect();
    assert_eq!(
        got,
        want.iter()
            .map(|&(m, d)| (m, d.to_owned()))
            .collect::<Vec<_>>()
    );
}

/// The detour factors of the kit of the library, which the timer takes with the explicit RC.
fn kit_detour() -> std::sync::Arc<sc_timing::wire::detour::Detour> {
    let name = &with_rc().libs[0].library.name;
    let Some(d) = sc_timing::wire::c_table::CTable::detour_for_library(name).unwrap() else {
        panic!("the kit of `{name}` has no detour factors")
    };
    std::sync::Arc::new(d.clone())
}

/// A wire context made from the library and the explicit RC, as the timer makes its own.
fn ctx(clock_unit: Result<UnitRc, Diagnostic>) -> WireCtx {
    WireCtx {
        unit: UnitRc {
            h: SIGNAL,
            v: SIGNAL,
            via: sc_timing::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
        },
        clock_unit,
        clock_note: None,
        dbu_per_um: f64::from(with_rc().dbu_per_micron()),
        knobs: sc_timing::wire::steiner_knobs(&knobs("correlate")),
        c_table: None,
        detour: Some(kit_detour()),
        notes: Vec::new(),
        density: None,
        table: None,
    }
}

/// Both sides run the same `StageCalc`, so a change of its arithmetic passes here. The pinned
/// digests of this file guard the values.
#[test]
fn a_stage_calc_without_a_design_gives_the_bits_of_the_timer() {
    let (lib, _) = PackedLib::build(with_rc()).unwrap();
    let ctx = ctx(Ok(UnitRc {
        h: CLOCK,
        v: CLOCK,
        via: sc_timing::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    }));
    let t = timer("correlate");
    for wire in [StageWire::Lumped, StageWire::Signal, StageWire::Clock] {
        let ours = StageCalc::new(&lib, Some(&ctx), wire, DelayMode::Correlate)
            .unwrap()
            .with_timer_rules(true, 8);
        let theirs = t.stage_calc(sc_timing::Scenario(0), wire).unwrap();
        let ours_bits: Vec<Vec<u64>> = details(&t, &ours).iter().map(detail_bits).collect();
        let their_bits: Vec<Vec<u64>> = details(&t, &theirs).iter().map(detail_bits).collect();
        assert_eq!(ours_bits, their_bits, "{wire:?}");
        assert_eq!(
            StageModel::wire_rc(&ours),
            StageModel::wire_rc(&theirs),
            "{wire:?}"
        );
    }
}

/// The estimates are made from the detail, so a change of the arithmetic of both passes here. The
/// pinned digests of this file guard the values.
#[test]
fn the_estimates_are_the_maxima_of_the_detail() {
    let t = timer("correlate");
    let at = Point { x: 0, y: 0 };
    for lumped in [false, true] {
        let calc = t
            .stage_calc(sc_timing::Scenario(0), StageWire::of(lumped))
            .unwrap();
        for (q, d) in queries(&t).iter().zip(details(&t, &calc)) {
            let e = match q {
                Query::Buffer(b, sinks, slew) => {
                    t.stage_estimate(sc_timing::Scenario(0), *b, at, sinks, *slew, lumped)
                }
                Query::Driver(c, p, sinks) => {
                    t.driver_stage_estimate(sc_timing::Scenario(0), *c, *p, at, sinks, lumped)
                }
            }
            .unwrap();
            assert_eq!(est_bits(e), est_bits(d.est()));
            // The trait's estimates are the same.
            let m = match q {
                Query::Buffer(b, sinks, slew) => StageModel::estimate(&calc, *b, at, sinks, *slew),
                Query::Driver(c, p, sinks) => {
                    StageModel::estimate_driver(&calc, *c, *p, sc_buffer::NO_DRIVER, at, sinks)
                }
            }
            .unwrap();
            assert_eq!(est_bits(e), est_bits(m));
        }
    }
}

/// The first buffer of the library driving `sinks` from the origin at an input slew of 20 ps.
fn one(calc: &StageCalc<'_>, t: &Timer, sinks: &[StageSink]) -> StageDetail {
    calc.stage_detail(buffers(t)[0], Point { x: 0, y: 0 }, sinks, 20.0)
        .unwrap()
}

#[test]
fn the_detail_has_each_edge_and_the_wire_to_each_sink() {
    let t = timer("correlate");
    let signal = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Signal)
        .unwrap();
    let lumped = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Lumped)
        .unwrap();
    let near = [sink(10.0, 0.0, 1.0)];
    let far = [sink(150.0, 0.0, 1.0)];
    let (dn, df) = (one(&signal, &t, &near), one(&signal, &t, &far));
    // The edges are kept apart: a buffer rises and falls with different delays.
    assert_ne!(df.delay_ps[0], df.delay_ps[1]);
    for i in 0..2 {
        // The wire adds load, delay to the sink and slew at the sink, more for a longer wire.
        assert!(df.load_ff[i] > dn.load_ff[i] && dn.load_ff[i] > 1.0);
        assert!(df.delay_ps[i] > dn.delay_ps[i]);
        assert!(dn.sink[i][0].delay_ps > 0.0);
        assert!(df.sink[i][0].delay_ps > dn.sink[i][0].delay_ps);
        assert!(df.sink[i][0].slew_ps > df.out_slew_ps[i]);
    }
    // Lumped: the load is the pin, no wire delay, the sink has the output slew.
    let dl = one(&lumped, &t, &far);
    for i in 0..2 {
        assert_eq!(dl.load_ff[i], 1.0);
        assert_eq!(dl.sink[i][0].delay_ps, 0.0);
        assert_eq!(dl.sink[i][0].slew_ps, dl.out_slew_ps[i]);
    }
    // The clock wire has its own unit RC.
    let clock = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Clock)
        .unwrap();
    let dc = one(&clock, &t, &far);
    assert_ne!(dc.sink[0][0].delay_ps, df.sink[0][0].delay_ps);
    let per_dbu = |u: (f64, f64)| {
        let d = f64::from(with_rc().dbu_per_micron());
        (u.0 / d, u.1 / d)
    };
    assert_eq!(StageModel::wire_rc(&clock), per_dbu(CLOCK));
    assert_eq!(StageModel::wire_rc(&signal), per_dbu(SIGNAL));
    assert_eq!(StageModel::wire_rc(&lumped), (0.0, 0.0));
    // Per sink in the order of the sinks: the far sink of a pair is slower.
    let pair = one(&signal, &t, &[far[0], near[0]]);
    let mut w = Vec::new();
    pair.worst_sinks(&mut w);
    assert!(w[0].delay_ps > w[1].delay_ps, "{w:?}");
}

#[test]
fn a_clock_wire_without_a_clock_unit_rc_is_its_error() {
    let (lib, _) = PackedLib::build(with_rc()).unwrap();
    let e = Diagnostic::new(sc_timing::codes::LAYER_NO_RC, "no RC".to_owned());
    let c = ctx(Err(e));
    let err = StageCalc::new(&lib, Some(&c), StageWire::Clock, DelayMode::Correlate).unwrap_err();
    assert_eq!(err.code().as_str(), "TIM0403");
    assert_eq!(err.message, "no RC");
    // The other wires do not need it.
    assert!(StageCalc::new(&lib, Some(&c), StageWire::Signal, DelayMode::Correlate).is_ok());
}

#[test]
fn a_stage_of_a_cell_that_is_not_a_buffer_is_tim0606() {
    let t = timer("correlate");
    let inv = with_rc().cell("INVx1_ASAP7_75t_R").unwrap();
    let err = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Signal)
        .unwrap()
        .stage_detail(inv, Point { x: 0, y: 0 }, &[sink(5.0, 0.0, 1.0)], 0.0)
        .unwrap_err();
    assert_eq!(err.code().as_str(), "TIM0606");
}

/// The load axis of a buffer is the load axis of its delay tables: ascending, without repeats.
#[test]
fn the_load_axis_of_a_buffer_is_ascending_and_not_empty() {
    let t = timer("correlate");
    let calc = t
        .stage_calc(sc_timing::Scenario(0), StageWire::of(true))
        .unwrap();
    for b in buffers(&t) {
        let axis = StageModel::load_axis(&calc, b);
        assert!(axis.len() >= 2, "{b:?}");
        assert!(axis.windows(2).all(|w| w[0] < w[1]), "{axis:?}");
    }
    // A cell id outside the library has none.
    assert_eq!(
        StageModel::load_axis(&calc, LibCellId::new(u32::MAX - 1)),
        Vec::<f64>::new()
    );
}

/// The signal-wire calculation of `t`.
fn signal_calc(t: &Timer) -> StageCalc<'_> {
    t.stage_calc(sc_timing::Scenario(0), StageWire::Signal)
        .unwrap()
}

/// The ranking rule of a stage on a shared wire is the closed-form rule (a calculation with no
/// timer gives the same bits), which on a resistive wire differs from the timer's
/// rule; a stage that is not on a shared wire is the timer's rule, ranking or not.
#[test]
fn the_ranking_rule_is_the_closed_form_and_leaves_the_other_stages_alone() {
    let ceff = timer("correlate");
    let (lib, _) = PackedLib::build(with_rc()).unwrap();
    let wctx = ctx(Ok(UnitRc {
        h: CLOCK,
        v: CLOCK,
        via: sc_timing::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    }));
    let origin = Point { x: 0, y: 0 };
    let cell = buffers(&ceff)[0];
    let sinks = [sink(150.0, 0.0, 1.0), sink(260.0, 30.0, 2.0)];
    let plain = signal_calc(&ceff);
    let ranked = signal_calc(&ceff).with_ranking();
    let closed =
        StageCalc::new(&lib, Some(&wctx), StageWire::Signal, DelayMode::Correlate).unwrap();
    // Without the ranking no wire is shared.
    assert!(
        StageModel::stage_wire(&plain, origin, &sinks)
            .unwrap()
            .is_none()
    );
    let wire = StageModel::stage_wire(&ranked, origin, &sinks)
        .unwrap()
        .unwrap();
    let rank_on =
        StageModel::stage_detail_on(&ranked, Some(&wire), origin, cell, origin, &sinks, 30.0)
            .unwrap();
    let want = closed.stage_detail(cell, origin, &sinks, 30.0).unwrap();
    assert_eq!(detail_bits(&rank_on), detail_bits(&want));
    let timer_rule = plain.stage_detail(cell, origin, &sinks, 30.0).unwrap();
    assert_ne!(detail_bits(&timer_rule), detail_bits(&want));
    // Not on a shared wire: the rule of the timer, ranking or not.
    assert_eq!(
        detail_bits(&ranked.stage_detail(cell, origin, &sinks, 30.0).unwrap()),
        detail_bits(&timer_rule)
    );
}

/// A stage on a shared wire is the fresh stage at the place the wire was made for, bit for bit,
/// and at a pin a few microns off it is the same wire with a series segment: close to the fresh
/// stage of that pin and not equal to the stage at the original place.
#[test]
fn a_stage_on_a_shared_wire_is_the_fresh_stage_and_ranks_an_offset_pin_close_to_it() {
    let t = timer("correlate");
    let calc = t
        .stage_calc(sc_timing::Scenario(0), StageWire::Signal)
        .unwrap();
    // Without a ranking a stage shares no wire.
    assert!(
        StageModel::stage_wire(&calc, Point { x: 0, y: 0 }, &[sink(5.0, 0.0, 1.0)])
            .unwrap()
            .is_none()
    );
    let calc = calc.with_ranking();
    // The fresh stage of the ranking rule: the closed form of a calculation with no timer.
    let (lib, _) = PackedLib::build(with_rc()).unwrap();
    let wctx = ctx(Ok(UnitRc {
        h: CLOCK,
        v: CLOCK,
        via: sc_timing::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    }));
    let closed =
        StageCalc::new(&lib, Some(&wctx), StageWire::Signal, DelayMode::Correlate).unwrap();
    let origin = Point { x: 0, y: 0 };
    // The driver pin 3 um off, away from the sinks (which lie at x > 0): the wire grows by
    // the offset, which the series segment adds.
    let moved = Point { x: dbu(-3.0), y: 0 };
    let cell = buffers(&t)[0];
    let sinks = [
        sink(60.0, 0.0, 1.0),
        sink(90.0, 5.0, 2.0),
        sink(120.0, -4.0, 1.5),
    ];
    let wire = StageModel::stage_wire(&calc, origin, &sinks)
        .unwrap()
        .expect("a wired stage has a wire");
    for slew in [0.0, 20.0, 80.0] {
        let fresh = closed.stage_detail(cell, origin, &sinks, slew).unwrap();
        let on =
            StageModel::stage_detail_on(&calc, Some(&wire), origin, cell, origin, &sinks, slew)
                .unwrap();
        assert_eq!(detail_bits(&fresh), detail_bits(&on));
        let fresh_moved = closed.stage_detail(cell, moved, &sinks, slew).unwrap();
        let ranked =
            StageModel::stage_detail_on(&calc, Some(&wire), origin, cell, moved, &sinks, slew)
                .unwrap();
        for i in 0..2 {
            // It is not the stage at the original place: the segment adds load and delay.
            assert!(ranked.load_ff[i] > on.load_ff[i], "load {slew}");
            assert!(
                ranked.sink[i][0].delay_ps > on.sink[i][0].delay_ps,
                "wire {slew}"
            );
            // And it is near the fresh stage of the pin.
            let rel = (ranked.load_ff[i] - fresh_moved.load_ff[i]).abs() / fresh_moved.load_ff[i];
            assert!(rel < 0.02, "load {rel} at {slew}");
            assert!(
                (ranked.delay_ps[i] - fresh_moved.delay_ps[i]).abs() < 1.5,
                "delay {} against {} at {slew}",
                ranked.delay_ps[i],
                fresh_moved.delay_ps[i]
            );
            for k in 0..sinks.len() {
                let (a, b) = (ranked.sink[i][k], fresh_moved.sink[i][k]);
                assert!(
                    (a.delay_ps - b.delay_ps).abs() < 1.5 && (a.slew_ps - b.slew_ps).abs() < 3.0,
                    "sink {k}: {a:?} against {b:?} at {slew}"
                );
            }
        }
    }
}

/// The series segment of an offset pin is read over the box of its place (the buffer pin and the
/// sinks), so with a density term it carries the rise of the capacitance there: the load it adds
/// is larger than with the flat rate. The planning rate by length has no place and no term.
#[test]
fn the_series_wire_of_an_offset_pin_reads_the_density_over_its_place() {
    use craft_core::geom::Rect;
    use sc_timing::para::density::{DensityTerm, WireDensity, net_box};
    let origin = Point { x: 0, y: 0 };
    let moved = Point { x: dbu(-3.0), y: 0 };
    let sinks = [
        sink(60.0, 0.0, 1.0),
        sink(90.0, 5.0, 2.0),
        sink(120.0, -4.0, 1.5),
    ];
    let t = timer("correlate");
    let cell = buffers(&t)[0];
    let (lib, _) = PackedLib::build(with_rc()).unwrap();
    let flat = ctx(Ok(UnitRc {
        h: CLOCK,
        v: CLOCK,
        via: sc_timing::wire::unit_rc::NO_VIA,
        sink_c: 0.0,
    }));
    let mut dense = flat.clone();
    // One net over the whole place of the stage: the density there is above 0.
    let over = Rect::new(
        Point {
            x: dbu(-10.0),
            y: dbu(-10.0),
        },
        Point {
            x: dbu(130.0),
            y: dbu(10.0),
        },
    );
    dense.density = Some(DensityTerm {
        slope: 5.0,
        map: std::sync::Arc::new(
            WireDensity::build(&[Some(net_box(over))], 10.0, flat.dbu_per_um).unwrap(),
        ),
    });
    // The load the series segment adds, on the same shared wire.
    let growth = |c: &WireCtx| {
        let calc = StageCalc::new(&lib, Some(c), StageWire::Signal, DelayMode::Correlate)
            .unwrap()
            .with_ranking();
        let wire = StageModel::stage_wire(&calc, origin, &sinks)
            .unwrap()
            .expect("a wired stage has a wire");
        let at = |p| {
            StageModel::stage_detail_on(&calc, Some(&wire), origin, cell, p, &sinks, 20.0)
                .unwrap()
                .load_ff[0]
        };
        at(moved) - at(origin)
    };
    let (g_flat, g_dense) = (growth(&flat), growth(&dense));
    assert!(g_flat > 0.0);
    assert!(g_dense > g_flat * 1.05, "{g_dense} against {g_flat}");
    // The planning rate has no place: no term.
    let rate = |c: &WireCtx| {
        StageCalc::new(&lib, Some(c), StageWire::Signal, DelayMode::Correlate)
            .unwrap()
            .wire_rc_per_dbu_at(dbu(50.0).into(), 3)
            .unwrap()
    };
    assert_eq!(rate(&flat), rate(&dense));
}

/// The series segment of an offset pin takes the detour factor of the sink count of its stage:
/// with one factor for every sink count, that of three sinks, the stage of three sinks on a
/// shared wire has the same bits.
#[test]
fn an_offset_pin_takes_the_factor_of_the_sinks_of_its_stage() {
    let kit = kit_detour();
    assert_ne!(kit.factor(1).to_bits(), kit.factor(3).to_bits());
    let flat = sc_timing::WireKnobs {
        signal_detour_by_sinks: vec![format!("1:{}", kit.factor(3))],
        ..explicit()
    };
    let (flat_timer, _) = timer_knobs(with_rc(), false, &knobs("correlate"), &flat).unwrap();
    let t = timer("correlate");
    let origin = Point { x: 0, y: 0 };
    let moved = Point { x: dbu(-3.0), y: 0 };
    let cell = buffers(&t)[0];
    let sinks = [
        sink(60.0, 0.0, 1.0),
        sink(90.0, 5.0, 2.0),
        sink(120.0, -4.0, 1.5),
    ];
    let on = |t: &Timer| {
        let calc = signal_calc(t).with_ranking();
        let wire = StageModel::stage_wire(&calc, origin, &sinks)
            .unwrap()
            .expect("a wired stage has a wire");
        let d = StageModel::stage_detail_on(&calc, Some(&wire), origin, cell, moved, &sinks, 20.0);
        detail_bits(&d.unwrap())
    };
    assert_eq!(on(&t), on(&flat_timer));
}

/// The stage model of the placed buffering asks the calculation for the wire of a net: the rate
/// of its length and its sink count, which is not the flat rate. The fault hook of the pass
/// `rebuffer` gives the flat rate.
#[test]
fn the_placed_stage_reads_the_wire_of_the_length_and_the_sinks_of_a_net() {
    let mut t = timer("correlate");
    let g = t.drc_ready(sc_timing::Scenario(0)).unwrap();
    let ready = g.ready();
    let inputs = ready.driver_inputs();
    let placed = ready
        .timer()
        .placed_stage(sc_timing::Scenario(0), StageWire::Signal, &inputs)
        .unwrap();
    let calc = signal_calc(ready.timer());
    let flat = calc.wire_rc_per_dbu().unwrap();
    assert_eq!(StageModel::wire_rc(&placed), flat);
    for (len_um, sinks) in [(20.0, 1), (120.0, 3), (400.0, 20)] {
        let len = i64::from(dbu(len_um));
        let at = StageModel::wire_rc_at(&placed, len, sinks);
        assert_eq!(at, calc.wire_rc_per_dbu_at(len, sinks).unwrap());
        assert_ne!(at, flat, "{len_um} um, {sinks} sinks");
        assert_eq!(
            StageModel::wire_rc_at(&placed.with_flat_wire(), len, sinks),
            flat
        );
    }
    let len = i64::from(dbu(120.0));
    assert_ne!(
        StageModel::wire_rc_at(&placed, len, 1),
        StageModel::wire_rc_at(&placed, len, 3)
    );
}

/// The wire a plan reads for a net (`wire_rc_per_dbu_at`) is the wire the stage model times for
/// it: the detour factor of the sink count of the net and the capacitance of the table at its
/// detoured length, not the flat mean and not the factor of one sink.
#[test]
fn the_planned_wire_is_the_wire_the_stage_is_timed_with() {
    let (lib, _) = PackedLib::build(with_rc()).unwrap();
    let table = sc_timing::wire::c_table::CTable::parse(
        r#"{"library":"kit","rows":[
            {"anchor_um":10,"c_ff_per_um":0.10},
            {"anchor_um":1000,"c_ff_per_um":0.50}]}"#,
    )
    .unwrap();
    let wctx = WireCtx {
        c_table: Some(std::sync::Arc::new(table)),
        ..ctx(Ok(UnitRc {
            h: CLOCK,
            v: CLOCK,
            via: sc_timing::wire::unit_rc::NO_VIA,
            sink_c: 0.0,
        }))
    };
    let calc = StageCalc::new(&lib, Some(&wctx), StageWire::Signal, DelayMode::Correlate).unwrap();
    let t = timer("correlate");
    let b = buffers(&t)[0];
    let sink_cap = 0.5;
    for len_um in [20.0_f64, 100.0, 400.0] {
        let len = dbu(len_um);
        let est = calc
            .estimate(
                b,
                Point { x: 0, y: 0 },
                &[sink(len_um, 0.0, sink_cap)],
                20.0,
            )
            .unwrap();
        let timed_c = est.load_ff - sink_cap;
        let planned = calc.wire_rc_per_dbu_at(i64::from(len), 1).unwrap();
        assert!(
            (planned.1 * f64::from(len) - timed_c).abs() < 1e-9,
            "{len_um} um: planned {} against timed {timed_c}",
            planned.1 * f64::from(len)
        );
        // The flat mean of the old plan is another number.
        let flat = calc.wire_rc_per_dbu().unwrap();
        assert!(
            len_um < 100.0 || (flat.1 * f64::from(len) - timed_c).abs() > 0.05 * timed_c,
            "{len_um} um: the flat wire {} would plan the timed {timed_c}",
            flat.1 * f64::from(len)
        );
    }
    // A net of several sinks is planned with the factor of its sink count, as it is timed:
    // three sinks on a line, a Steiner tree of 120 um.
    let three = [
        sink(60.0, 0.0, sink_cap),
        sink(90.0, 0.0, sink_cap),
        sink(120.0, 0.0, sink_cap),
    ];
    let est = calc
        .estimate(b, Point { x: 0, y: 0 }, &three, 20.0)
        .unwrap();
    let timed_c = est.load_ff - 3.0 * sink_cap;
    let len = f64::from(dbu(120.0));
    let planned = calc.wire_rc_per_dbu_at(i64::from(dbu(120.0)), 3).unwrap();
    assert!(
        (planned.1 * len - timed_c).abs() < 1e-9,
        "three sinks: planned {} against timed {timed_c}",
        planned.1 * len
    );
    let one_sink = calc.wire_rc_per_dbu_at(i64::from(dbu(120.0)), 1).unwrap();
    assert!(
        (one_sink.1 * len - timed_c).abs() > 0.02 * timed_c,
        "three sinks: the rate of one sink {} would plan the timed {timed_c}",
        one_sink.1 * len
    );
    assert!(one_sink.0 < planned.0 && one_sink.1 < planned.1);
    let (short, long) = (
        calc.wire_rc_per_dbu_at(i64::from(dbu(20.0)), 1).unwrap().1,
        calc.wire_rc_per_dbu_at(i64::from(dbu(400.0)), 1).unwrap().1,
    );
    assert!(short < long);
    let last = calc.wire_rc_per_dbu_long().unwrap().1 * f64::from(dbu(1.0));
    // A wire that is no net yet takes the factor of one sink, in the calculation and in the
    // timer (whose signal wire is the explicit rate).
    let one = kit_detour().factor(1);
    assert!((last - 0.5 * one).abs() < 1e-12, "{last}");
    let planned = t.wire_rc_per_dbu_at(i64::from(dbu(20.0)), 1).unwrap();
    let per_um = f64::from(dbu(1.0));
    assert!(
        (planned.0 * per_um - SIGNAL.0 * one).abs() < 1e-12
            && (planned.1 * per_um - SIGNAL.1 * one).abs() < 1e-12,
        "{planned:?}"
    );
    let three = t.wire_rc_per_dbu_at(i64::from(dbu(20.0)), 3).unwrap();
    let f3 = kit_detour().factor(3);
    assert!(
        (three.0 * per_um - SIGNAL.0 * f3).abs() < 1e-12
            && (three.1 * per_um - SIGNAL.1 * f3).abs() < 1e-12,
        "{three:?}"
    );
    // The clock wire never reads the table or the factors.
    let clock = StageCalc::new(&lib, Some(&wctx), StageWire::Clock, DelayMode::Correlate).unwrap();
    assert_eq!(
        clock.wire_rc_per_dbu_at(i64::from(dbu(400.0)), 20),
        clock.wire_rc_per_dbu()
    );
}
