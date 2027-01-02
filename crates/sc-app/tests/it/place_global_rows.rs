//! The rows of global placement (needs `SC_SKY130_HD`): `place.global.iter` has the start as
//! iteration 0 and one row per iteration, each row carries the iteration limit and the stop
//! overflow of its run, and each way out of the loop has its own stop.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::float_cmp,
    reason = "test code"
)]

use std::sync::Arc;

use craft_api::knob::{KnobValue, Knobs as _};
use craft_api::progress::{Kind, StopClass, check_row, place_global_iter};
use craft_kernel::Ctx;
use sc_app::stream::{StreamEvent, StreamListener};
use serde_json::{Value, json};

use crate::common::StreamLog;
use crate::timing_driven::{generated, new_ctx, run, sclib, standard};

fn field(k: &Kind, name: &str) -> usize {
    k.fields.iter().position(|f| f.name == name).unwrap()
}

/// A floorplanned design of 1500 cells, with the defaults of every knob.
fn design(dir: &std::path::Path) -> (sc_app::Registry, Ctx) {
    let reg = standard();
    let mut c = new_ctx();
    for d in reg.knobs() {
        c.env.knobs.insert(d.name.clone(), d.default.clone());
    }
    let v = dir.join("d.v");
    std::fs::write(&v, generated::verilog(1500, 4242)).unwrap();
    let lib = sclib(&reg);
    run(
        &reg,
        "lib.load",
        &mut c,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    run(&reg, "io.read_verilog", &mut c, json!({"files": [v]})).unwrap();
    run(
        &reg,
        "floorplan.init",
        &mut c,
        json!({
            "utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
            "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"],
        }),
    )
    .unwrap();
    (reg, c)
}

/// One row of the log: iteration, limit, target and values.
type Row = (u32, Option<u32>, Option<f64>, Vec<f64>);

/// The rows and the stops of `place.global.iter` in the log, every row checked against the
/// kind and every stop against its table.
fn loop_of(log: &StreamLog) -> (Vec<Row>, Vec<String>) {
    let k = place_global_iter();
    let (mut rows, mut stops) = (Vec::new(), Vec::new());
    for e in log.events() {
        match e {
            StreamEvent::Row {
                kind,
                iter,
                limit,
                target,
                values,
                ..
            } if kind == k.name => {
                assert!(check_row(k, &values), "{values:?}");
                rows.push((iter, limit, target, values));
            }
            StreamEvent::Stop { kind, code, .. } if kind == k.name => {
                assert!(k.stops.iter().any(|s| s.code == code), "{code}");
                stops.push(code);
            }
            _ => {}
        }
    }
    (rows, stops)
}

/// Runs `place.global` with a live handle on `listeners`.
fn run_global(
    reg: &sc_app::Registry,
    c: &mut Ctx,
    listeners: Vec<Arc<dyn StreamListener>>,
) -> Result<Value, craft_api::diag::Diagnostic> {
    sc_app::trace::ensure_subscriber();
    let layer = sc_app::stream::RunLayer::register(sc_app::stream::next_run_id(), listeners);
    let m = reg.command("place.global").unwrap().meta();
    c.env.live = craft_api::live::Live::for_step(
        layer.id(),
        "g".to_owned(),
        "place.global",
        m.phases,
        m.optional_phases,
        m.progress,
    );
    let _s = c.env.live.step_span().entered();
    run(reg, "place.global", c, json!({"init": "center"}))
}

fn run_logged(reg: &sc_app::Registry, c: &mut Ctx) -> (Value, Arc<StreamLog>) {
    let log = Arc::new(StreamLog::default());
    let out = run_global(reg, c, vec![Arc::clone(&log) as Arc<dyn StreamListener>]).unwrap();
    (out, log)
}

#[test]
fn global_rows_match_their_kind_and_limit_is_set() {
    let k = place_global_iter();
    let (ov, hp, pen, step) = (
        field(k, "overflow"),
        field(k, "hpwl"),
        field(k, "density_penalty"),
        field(k, "step"),
    );
    // The table of the mockup: headline, labels, units, cadence and the live-only step.
    assert_eq!(k.headline, ["overflow", "hpwl"]);
    assert_eq!(
        k.fields.iter().map(|f| f.label).collect::<Vec<_>>(),
        ["overflow", "HPWL", "density pen.", "step"]
    );
    assert_eq!((k.fields[hp].shown_unit, k.fields[hp].decimals), ("mm", 2));
    assert!(k.fields[pen].sci && !k.fields[step].final_table);
    assert_eq!(k.cadence.every, 100);
    assert_eq!(k.target.map(|t| t.0), Some("overflow"));
    assert_eq!(k.detail, craft_api::progress::Detail::None);

    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    c.env
        .knobs
        .insert("place.global.max_iters".into(), KnobValue::Int(1500));
    let (out, log) = run_logged(&reg, &mut c);
    let (rows, stops) = loop_of(&log);
    assert_eq!(stops, ["overflow"], "{out}");
    assert_eq!(k.stops[0].class, StopClass::Reached);
    // Iteration 0 is the start, then one row per iteration with no gap.
    let iters = out["iters"].as_u64().unwrap();
    assert!(iters > 3, "{out}");
    assert_eq!(rows.len() as u64, iters + 1, "{iters}");
    for (i, r) in rows.iter().enumerate() {
        assert_eq!(u64::from(r.0), i as u64);
        assert_eq!(r.1, Some(1500), "limit of row {i}");
        assert_eq!(r.2, Some(0.1), "target of row {i}");
        assert!(r.3.iter().all(|v| v.is_finite()));
    }
    // The start: above the stop, a real wirelength and penalty factor, the first reference
    // step of `place.global.z_step` (10).
    let first = &rows[0].3;
    assert!(
        first[ov] > 0.1 && first[hp] > 0.0 && first[pen] > 0.0,
        "{first:?}"
    );
    assert_eq!(first[step], 10.0);
    // The last row is the result: its overflow is the output's, below the stop, and its
    // wirelength (um) is that of the committed positions, up to the rounding of positions.
    let last = &rows[rows.len() - 1].3;
    assert_eq!(last[ov], out["overflow"].as_f64().unwrap());
    assert!(last[ov] <= 0.1);
    let committed_um = out["hpwl_dbu"].as_f64().unwrap() / 1000.0;
    assert!(
        (last[hp] - committed_um).abs() < 0.02 * committed_um,
        "{} against {committed_um}",
        last[hp]
    );
    // The steplength of an iteration is a positive real number.
    assert!(rows[1..].iter().all(|r| r.3[step] > 0.0));
}

#[test]
fn the_rows_carry_the_stop_overflow_of_their_run() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    c.env
        .knobs
        .insert("place.global.overflow_stop".into(), KnobValue::Float(0.25));
    let (_, log) = run_logged(&reg, &mut c);
    let (rows, stops) = loop_of(&log);
    assert_eq!(stops, ["overflow"]);
    assert!(rows.len() > 2);
    assert!(rows.iter().all(|r| r.2 == Some(0.25)), "{rows:?}");
    let last = &rows[rows.len() - 1].3;
    assert!(last[0] <= 0.25);
}

#[test]
fn a_run_at_the_iteration_limit_stops_with_limit() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    c.env
        .knobs
        .insert("place.global.max_iters".into(), KnobValue::Int(5));
    let (out, log) = run_logged(&reg, &mut c);
    let (rows, stops) = loop_of(&log);
    assert_eq!(stops, ["limit"], "{out}");
    assert_eq!(
        rows.iter().map(|r| r.0).collect::<Vec<_>>(),
        [0, 1, 2, 3, 4, 5]
    );
    assert!(rows.iter().all(|r| r.1 == Some(5)));
    assert!(rows[5].3[0] > 0.1);
    let k = place_global_iter();
    let limit = k.stops.iter().find(|s| s.code == "limit").unwrap();
    assert_eq!(limit.class, StopClass::GaveUp);
}

#[test]
fn a_run_at_its_target_before_the_first_step_has_the_start_row_and_the_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    // The start overflow is below 1, so a stop at 1 is met at iteration 0.
    c.env
        .knobs
        .insert("place.global.overflow_stop".into(), KnobValue::Float(1.0));
    let (out, log) = run_logged(&reg, &mut c);
    let (rows, stops) = loop_of(&log);
    assert_eq!(out["iters"], json!(0));
    assert_eq!(stops, ["overflow"]);
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].0, 0);
    assert_eq!(rows[0].2, Some(1.0));
}

/// Cancels the job at the row of iteration `at`.
struct CancelAt {
    job: craft_kernel::Job,
    at: u32,
}

impl StreamListener for CancelAt {
    fn event(&self, e: &StreamEvent) {
        if let StreamEvent::Row { iter, .. } = e
            && *iter == self.at
        {
            self.job.cancel();
        }
    }
}

#[test]
fn a_run_that_fails_after_its_first_row_stops_with_failed() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    let log = Arc::new(StreamLog::default());
    let cancel = Arc::new(CancelAt {
        job: c.env.job.clone(),
        at: 3,
    });
    let r = run_global(
        &reg,
        &mut c,
        vec![
            Arc::clone(&log) as Arc<dyn StreamListener>,
            cancel as Arc<dyn StreamListener>,
        ],
    );
    assert!(r.is_err());
    let (rows, stops) = loop_of(&log);
    assert_eq!(stops, ["failed"]);
    assert_eq!(rows.last().map(|r| r.0), Some(3), "{rows:?}");
    let k = place_global_iter();
    let failed = k.stops.iter().find(|s| s.code == "failed").unwrap();
    assert_eq!(failed.class, StopClass::Failed);
}

#[test]
fn a_run_refused_before_the_loop_sends_no_row_and_no_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    c.env
        .knobs
        .insert("place.global.overflow_stop".into(), KnobValue::Float(2.0));
    let log = Arc::new(StreamLog::default());
    let r = run_global(
        &reg,
        &mut c,
        vec![Arc::clone(&log) as Arc<dyn StreamListener>],
    );
    assert!(r.is_err());
    let (rows, stops) = loop_of(&log);
    assert!(rows.is_empty() && stops.is_empty(), "{rows:?} {stops:?}");
}

#[test]
fn a_mixed_size_run_sends_the_rows_of_mgp_and_cgp_and_one_stop() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut c = crate::place_macros::floorplanned(&reg, dir.path(), 2, 0.3);
    let log = Arc::new(StreamLog::default());
    let out = run_global(
        &reg,
        &mut c,
        vec![Arc::clone(&log) as Arc<dyn StreamListener>],
    )
    .unwrap();
    assert!(out["macros"].as_u64().unwrap() > 0, "{out}");
    let (rows, stops) = loop_of(&log);
    assert_eq!(stops, ["overflow"], "{out}");
    // mGP stops at 0.1 and cGP at 0.07: the rows carry the stop of their phase, and the
    // iteration goes on from the first phase into the second with no repeat.
    assert_eq!(rows[0].0, 0);
    assert!(
        rows.windows(2).all(|w| w[1].0 > w[0].0),
        "{:?}",
        rows.iter().map(|r| r.0).collect::<Vec<_>>()
    );
    let targets: Vec<f64> = rows.iter().map(|r| r.2.unwrap()).collect();
    assert_eq!(targets[0], 0.1);
    assert_eq!(*targets.last().unwrap(), 0.07);
    assert!(targets.iter().all(|t| *t == 0.1 || *t == 0.07));
    // The first phase's rows end at its stop overflow.
    let mgp_last = rows.iter().rfind(|r| r.2 == Some(0.1)).unwrap();
    assert!(mgp_last.3[0] <= 0.1);
    assert!(rows.last().unwrap().3[0] <= 0.07);
    // cGP sends its start: the state after macro legalisation and the filler phase, at the
    // iteration after the `place.global.filler_iters` (20) filler iterations.
    let cgp_first = rows.iter().find(|r| r.2 == Some(0.07)).unwrap();
    assert_eq!(
        cgp_first.0,
        mgp_last.0 + 20,
        "{:?}",
        rows.iter().map(|r| r.0).collect::<Vec<_>>()
    );
}

#[test]
fn a_cgp_that_ends_at_its_start_sends_its_start_row() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut c = crate::place_macros::floorplanned(&reg, dir.path(), 2, 0.3);
    // Every overflow is at most 1, so cGP stops at its start.
    c.env.knobs.insert(
        "place.global.cgp_overflow_stop".into(),
        KnobValue::Float(1.0),
    );
    let log = Arc::new(StreamLog::default());
    let out = run_global(
        &reg,
        &mut c,
        vec![Arc::clone(&log) as Arc<dyn StreamListener>],
    )
    .unwrap();
    let (rows, stops) = loop_of(&log);
    assert_eq!(stops, ["overflow"], "{out}");
    let last = rows.last().unwrap();
    assert_eq!(
        last.2,
        Some(1.0),
        "the last row is cGP's start, not mGP's end"
    );
    assert_eq!(last.3[0], out["overflow"].as_f64().unwrap());
}

#[test]
fn a_trial_placement_inside_another_step_sends_no_row_and_no_stop() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design(dir.path());
    for d in sc_synth::WireTrialKnobs::defs() {
        c.env.knobs.insert(d.name, d.default);
    }
    for (name, v) in [
        ("synth.wire.site", "unithd"),
        ("synth.wire.io_layers_horizontal", "met3"),
        ("synth.wire.io_layers_vertical", "met2"),
    ] {
        c.env
            .knobs
            .insert(name.into(), KnobValue::List(vec![v.into()]));
    }
    let log = Arc::new(StreamLog::default());
    sc_app::trace::ensure_subscriber();
    let layer = sc_app::stream::RunLayer::register(
        sc_app::stream::next_run_id(),
        vec![Arc::clone(&log) as Arc<dyn StreamListener>],
    );
    let m = reg.command("place.trial").unwrap().meta();
    c.env.live = craft_api::live::Live::for_step(
        layer.id(),
        "t".to_owned(),
        "place.trial",
        m.phases,
        m.optional_phases,
        m.progress,
    );
    let _s = c.env.live.step_span().entered();
    let out = run(&reg, "place.trial", &mut c, json!({})).unwrap();
    assert!(out["iters"].as_u64().unwrap() > 0, "{out}");
    let (rows, stops) = loop_of(&log);
    assert!(rows.is_empty() && stops.is_empty(), "{rows:?} {stops:?}");
}
