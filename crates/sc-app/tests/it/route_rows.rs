//! The rows of `route.global` and `route.detailed` on the 20-cell sky130 DEF (needs
//! `SC_SKY130_HD`): the last row, the output and the stop agree.

#![allow(clippy::unwrap_used, clippy::float_cmp, reason = "test code")]

use std::sync::Arc;

use sc_api::progress::{check_row, route_detailed_iter, route_global_iter};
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
    ctx: &mut sc_kernel::Ctx,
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
        sc_api::knob::KnobValue::Bool(access_points),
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
