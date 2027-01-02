//! The rows of `route.global` and `route.detailed` on the 20-cell sky130 DEF (needs
//! `SC_SKY130_HD`): the last row, the output and the stop agree.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test code")]

use std::sync::Arc;

use craft_api::progress::{check_row, route_detailed_iter, route_global_iter};
use sc_app::stream::StreamEvent;
use serde_json::{Value, json};

use crate::common::{StreamLog, live_to};
use crate::route_detailed::placed;
use crate::timing_driven::{run, standard};

/// The rows (iteration, values) and the stops of the kind `name` in the log, in order.
/// The rows, the stops and the position of the last stop.
type Loop = (Vec<(u32, Vec<f64>)>, Vec<String>, usize);

fn loop_of(log: &StreamLog, name: &str) -> Loop {
    let (mut rows, mut stops) = (Vec::new(), Vec::new());
    let mut last_is_stop = 0;
    for (i, e) in log.events().into_iter().enumerate() {
        match e {
            StreamEvent::Row {
                kind, iter, values, ..
            } if kind == name => {
                rows.push((iter, values));
            }
            StreamEvent::Stop { kind, code, .. } if kind == name => {
                stops.push(code);
                last_is_stop = i;
            }
            _ => {}
        }
    }
    (rows, stops, last_is_stop)
}

fn run_with(
    reg: &sc_app::Registry,
    ctx: &mut craft_kernel::Ctx,
    command: &str,
    params: Value,
) -> (Value, Arc<StreamLog>) {
    let log = Arc::new(StreamLog::default());
    ctx.env.live = live_to(reg, "s", command, &log);
    let _s = ctx.env.live.step_span().entered();
    let out = run(reg, command, ctx, params).unwrap();
    (out, log)
}

#[test]
fn the_last_global_row_is_the_state_the_step_keeps() {
    let reg = standard();
    let mut ctx = placed();
    let (out, log) = run_with(
        &reg,
        &mut ctx,
        "route.global",
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    );
    let k = route_global_iter();
    let (rows, stops, _) = loop_of(&log, k.name);
    assert!(rows.iter().all(|r| check_row(k, &r.1)));
    assert_eq!(stops.len(), 1, "{stops:?}");
    // The first row is the estimate; the last is the kept iteration, in the unit of the
    // output (um): the DBU per um and the layers reach the rows right.
    let it = &out["iterations"];
    let kept = usize::try_from(out["kept_iteration"].as_u64().unwrap()).unwrap();
    assert_eq!(rows[0].0, 0);
    assert_eq!(rows[0].1[0], it[0]["overflow_um"].as_f64().unwrap());
    let last = &rows.last().unwrap().1;
    assert_eq!(last[0], it[kept]["overflow_um"].as_f64().unwrap());
    assert_eq!(last[1], it[kept]["demand_um"].as_f64().unwrap());
    assert_eq!(last[2], it[kept]["vias"].as_f64().unwrap());
    assert_eq!(k.fields[1].name, "demand");
}

#[test]
fn the_last_detailed_row_is_the_output_of_the_step() {
    last_detailed_row_is_the_output(true);
}

/// Without sets of access points the access vias sit in the fixed shapes while the repair
/// runs, so its via count leaves them out: the last row must still be the stored routes.
#[test]
fn the_last_detailed_row_has_the_access_vias_of_the_output() {
    last_detailed_row_is_the_output(false);
}

fn last_detailed_row_is_the_output(access_points: bool) {
    let reg = standard();
    let mut ctx = placed();
    ctx.env.knobs.insert(
        "route.detailed.access_points".to_owned(),
        craft_api::knob::KnobValue::Bool(access_points),
    );
    let _ = run(
        &reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let (out, log) = run_with(&reg, &mut ctx, "route.detailed", json!({}));
    let k = route_detailed_iter();
    let (rows, stops, stop_at) = loop_of(&log, k.name);
    assert!(rows.iter().all(|r| check_row(k, &r.1)));
    // With sets of points the first pass can end with no violation left, and then no repair row
    // follows; without them the repair runs at least one row.
    let min_rows = if access_points { 1 } else { 2 };
    assert!(rows.len() >= min_rows, "{rows:?}");
    assert_eq!(stops.len(), 1, "{stops:?}");
    // The stop is the last event of the loop, after every row.
    assert!(
        log.events()[stop_at + 1..]
            .iter()
            .all(|e| !matches!(e, StreamEvent::Row { kind, .. } if kind == k.name)),
        "a row after the stop"
    );
    // Iterations never fall.
    assert!(rows.windows(2).all(|w| w[1].0 >= w[0].0));
    // The last row is what the step stored and counted: the violations of the rule engine, the
    // wire (um) and the vias with their access vias.
    let last = &rows.last().unwrap().1;
    assert_eq!(last[1], out["violations"].as_f64().unwrap(), "{out}");
    assert_eq!(last[2..8].iter().sum::<f64>(), last[1]);
    assert_eq!(last[8], out["wire_dbu"].as_f64().unwrap() / 1000.0, "{out}");
    assert_eq!(last[9], out["vias"].as_f64().unwrap(), "{out}");
    assert_eq!(stops[0], out["stop"]["rule"].as_str().unwrap());
}

/// The design after `route.global`, with the access points of row 0 fixed (so the repair runs
/// after row 0) and `iterations` given when it is `Some`.
fn globally_routed(reg: &sc_app::Registry, iterations: Option<i64>) -> craft_kernel::Ctx {
    let mut ctx = placed();
    ctx.env.knobs.insert(
        "route.detailed.access_points".to_owned(),
        craft_api::knob::KnobValue::Bool(false),
    );
    if let Some(n) = iterations {
        ctx.env.knobs.insert(
            "route.detailed.iterations".to_owned(),
            craft_api::knob::KnobValue::Int(n),
        );
        ctx.env.knobs.mark_given("route.detailed.iterations");
    }
    let _ = run(
        reg,
        "route.global",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

#[test]
fn a_cancel_after_row_0_stores_and_reports_the_state_of_a_run_that_ends_at_row_0() {
    let reg = standard();
    // The run whose last row is row 0.
    let mut limit = globally_routed(&reg, Some(0));
    let (at_limit, _) = run_with(&reg, &mut limit, "route.detailed", json!({}));
    // The whole table, cancelled when the row of iteration 0 arrives.
    let mut ctx = globally_routed(&reg, None);
    let log = Arc::new(StreamLog::default());
    ctx.env.live = live_to(&reg, "s", "route.detailed", &log);
    log.cancel_on_first_row(ctx.env.job.clone());
    let out = {
        let _s = ctx.env.live.step_span().entered();
        run(&reg, "route.detailed", &mut ctx, json!({})).unwrap()
    };
    // The job of the step is the cancelled one again, so the session ends the run after it.
    assert!(ctx.env.job.is_cancelled());
    assert_eq!(out["stop"]["rule"], "cancelled", "{out}");
    assert_eq!(out["stop"]["iteration"], 0, "{out}");
    for f in ["violations", "wires", "vias", "wire_dbu", "opens"] {
        assert_eq!(out[f], at_limit[f], "{f}: {out} {at_limit}");
    }
    let (rows, stops, _) = loop_of(&log, route_detailed_iter().name);
    assert_eq!(stops, ["cancelled"]);
    assert_eq!(
        rows.last().unwrap().1[1],
        out["violations"].as_f64().unwrap()
    );
    let (diags, metrics) = ctx.env.events.take_sorted();
    let warned: Vec<&craft_api::diag::Diagnostic> = diags
        .iter()
        .map(|d| &d.2)
        .filter(|d| d.code().as_str() == "RTE0051")
        .collect();
    assert_eq!(warned.len(), 1, "{diags:?}");
    assert_eq!(warned[0].severity(), craft_api::diag::Severity::Warning);
    let kept = at_limit["violations_per_pass"]["1"].as_u64().unwrap();
    assert_eq!(
        warned[0].message,
        format!(
            "detailed route stopped at iteration 0 by a cancel; the best state (iteration 0, {kept} violations) is kept"
        )
    );
    // The stop of the limit is not raised for a cancel, and the step does not fail.
    assert!(diags.iter().all(|d| d.2.code().as_str() != "RTE0041"));
    assert!(diags.iter().all(|d| d.2.code().as_str() != "KRN0003"));
    // The metrics of the end are written as at the limit.
    assert!(
        metrics.iter().any(|m| m.name == "route.detailed.violations"
            && Some(m.value) == out["violations"].as_f64())
    );
    // The loops: the count of the routes kept, and the figures of each iteration.
    assert_eq!(out["loops"].as_u64(), Some(0));
    for name in [
        "route.detailed.loops",
        "route.detailed.repair.loops_cut",
        "route.detailed.repair.loops_kept",
    ] {
        assert!(
            metrics.iter().any(|m| m.name == name && m.value == 0.0),
            "{name}"
        );
    }
}
