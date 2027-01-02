//! The rows of the buffering loop (needs `SC_SKY130_HD`): `buffer.iter` has the design as found
//! (iteration 0), one row for the stale trees and the tree phase, one row for the repair, the
//! figures are those of the output, the moves are a group, and each way out of the loop has its
//! own stop.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_precision_loss,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use std::sync::Arc;

use craft_api::progress::{Detail, Kind, StopClass, buffer_iter, check_row};
use craft_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{INV, setup_with};
use super::opt_repair::{area_of, cell_of, hopeless, overloaded, total};
use super::synth_check::call;
use crate::common::StreamLog;

fn field(k: &Kind, name: &str) -> usize {
    k.fields.iter().position(|f| f.name == name).unwrap()
}

/// Runs `id` with a live handle; returns the output and the log.
fn run_rows(reg: &Arc<sc_app::Registry>, c: &mut Ctx, id: &str) -> (Value, Arc<StreamLog>) {
    let log = Arc::new(StreamLog::default());
    c.env.live = crate::common::live_to(
        reg,
        "s",
        if id == "buffer" { "synthesize" } else { id },
        &log,
    );
    let _s = c.env.live.step_span().entered();
    let out = call(reg, c, id, json!({})).unwrap();
    (out, log)
}

type Rows = Vec<(u32, Vec<f64>)>;

/// The rows and the stops of the log, checked against the kind: every row fits, a detail comes
/// with every row but an end row, and the stops are of the kind.
fn check(log: &StreamLog) -> (Rows, Vec<String>) {
    let k = buffer_iter();
    let (rows, stops, details) = log.loop_events(k.name);
    assert!(!rows.is_empty());
    for (_, v) in &rows {
        assert!(check_row(k, v), "{v:?}");
    }
    let Detail::Bars {
        labels: Some(labels),
        ..
    } = k.detail
    else {
        panic!("bars with fixed labels");
    };
    for (i, v) in &details {
        assert_eq!(v.len(), labels.len());
        let row = rows.iter().find(|r| r.0 == *i).unwrap();
        for (j, l) in labels.iter().enumerate() {
            assert_eq!(v[j], row.1[field(k, l)], "{l}");
        }
    }
    for s in &stops {
        assert!(k.stops.iter().any(|x| x.code == s), "{s}");
    }
    (rows, stops)
}

/// The cell area of the design in um^2.
fn total_area(c: &Ctx) -> f64 {
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    (0..snap.design.insts.len())
        .filter(|&i| snap.design.insts.is_alive(craft_core::id::InstId::new(i)))
        .map(|i| match *snap.design.insts.master.get(i) {
            craft_db::MasterRef::LibCell(m) => libs.master(m).area_um2.unwrap_or(0.0),
            craft_db::MasterRef::Module(_) => 0.0,
        })
        .sum()
}

#[test]
fn buffer_rows_match_their_kind() {
    let k = buffer_iter();
    let (nets, bufs, dv, ar) = (
        field(k, "nets_fixed"),
        field(k, "buffers"),
        field(k, "drv"),
        field(k, "area"),
    );
    let (resize, buffer, port) = (field(k, "resize"), field(k, "buffer"), field(k, "port"));
    assert_eq!(k.fields[resize].group, Some("moves"));
    assert_eq!(k.fields[port].group, Some("moves"));
    assert_eq!(k.fields[field(k, "tree")].group, Some("moves"));
    assert_eq!(k.fields[field(k, "removed")].group, Some("moves"));
    assert_eq!(k.fields[dv].label, "DRV");
    assert_eq!(k.stops[0].class, StopClass::Reached);

    // The repair makes its edits: the start row, one row of the repair (the tree phase has
    // nothing to do and no row) and the stop `clean`.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 1000, "");
    let area0 = area_of(&c, INV) + 20.0 * area_of(&c, "sky130_fd_sc_hd__inv_4");
    let (out, log) = run_rows(&reg, &mut c, "buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    assert_eq!(rows.len(), 2, "{rows:?}");
    let r = &out["repair"];
    // The baseline: iteration 0, the first check, no move.
    assert_eq!(rows[0].0, 0);
    assert_eq!(rows[0].1[dv], total(&r["start"]) as f64);
    assert!(rows[0].1[dv] >= 1.0);
    assert!((rows[0].1[ar] - area0).abs() < 1e-6, "{rows:?} {area0}");
    for i in [nets, bufs, resize, buffer, port] {
        assert_eq!(rows[0].1[i], 0.0);
    }
    // The repair is iteration 1: its resizes and buffers, the violations left, the area.
    assert_eq!(rows[1].0, 1, "{rows:?}");
    assert_eq!(rows[1].1[field(k, "tree")], 0.0);
    assert_eq!(rows[1].1[resize], r["upsized"].as_f64().unwrap());
    assert_eq!(rows[1].1[bufs], r["buffers"].as_f64().unwrap());
    assert_eq!(rows[1].1[dv], total(&r["left"]) as f64);
    assert_eq!(rows[1].1[dv], 0.0);
    let _ = cell_of(&c, "d");
    assert!((rows[1].1[ar] - total_area(&c)).abs() < 1e-6, "{rows:?}");

    // No move is left: the violations stay in the last row and the stop says so.
    let (v, sdc) = hopeless();
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    let (out, log) = run_rows(&reg, &mut c, "buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["no_move"], "{out}");
    assert_eq!(
        rows.last().unwrap().1[dv],
        total(&out["repair"]["left"]) as f64
    );
    assert!(rows.last().unwrap().1[dv] >= 1.0);
}

/// A net at the tree threshold gets a tree before the repair: iteration 0 has the figures of
/// the design as found (the check before the trees, the area before the command), iteration 1
/// the tree phase (its nets, buffers, violations and area), the last row the design after.
#[test]
fn the_tree_phase_is_its_own_row_after_the_figures_as_found() {
    let k = buffer_iter();
    let (nets, bufs, dv, ar) = (
        field(k, "nets_fixed"),
        field(k, "buffers"),
        field(k, "drv"),
        field(k, "area"),
    );
    let (tree, removed, buffer) = (field(k, "tree"), field(k, "removed"), field(k, "buffer"));
    let dir = tempfile::tempdir().unwrap();
    // 20 sinks on `w`: at the threshold of 10.
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 10, "");
    let area0 = total_area(&c);
    let (out, log) = run_rows(&reg, &mut c, "buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    assert!(out["nets_buffered"].as_u64().unwrap() >= 1, "{out}");
    let iters: Vec<u32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(iters[..2], [0, 1], "{rows:?}");
    // Row 0: the check before any edit, the area before any edit, no move.
    assert_eq!(rows[0].1[dv], total(&out["drc_before"]) as f64, "{rows:?}");
    assert!(rows[0].1[dv] >= 1.0, "{rows:?}");
    assert!((rows[0].1[ar] - area0).abs() < 1e-6, "{rows:?} {area0}");
    for i in [nets, bufs, tree, removed, buffer] {
        assert_eq!(rows[0].1[i], 0.0);
    }
    // Row 1: the tree phase.
    assert_eq!(rows[1].1[tree], out["nets_buffered"].as_f64().unwrap());
    assert_eq!(rows[1].1[bufs], out["buffers"].as_f64().unwrap());
    assert_eq!(rows[1].1[removed], 0.0);
    assert_eq!(rows[1].1[dv], total(&out["drc_trees"]) as f64);
    let added = out["buffer_area_um2"].as_f64().unwrap();
    assert!(added > 0.0);
    assert!((rows[1].1[ar] - area0 - added).abs() < 1e-6, "{rows:?}");
    if rows[1].1[dv] == 0.0 {
        assert_eq!(rows[1].1[nets], rows[1].1[tree]);
    }
    // The last row: the design after the command.
    let last = rows.last().unwrap();
    assert!((last.1[ar] - total_area(&c)).abs() < 1e-6, "{rows:?}");
    assert_eq!(last.1[dv], total(&out["drc_after"]) as f64);
}

/// A run that fails after its first row says `failed`.
#[test]
fn a_run_that_fails_in_the_loop_stops_with_failed() {
    let v = overloaded();
    let sdc = "";
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    // The run is cancelled when its first row arrives, so it stops in the loop, at the next
    // charge of the timer (the work of the timer is on the meter, which the budget of the step
    // does not count, but the meter sees a cancel).
    let log = Arc::new(StreamLog::default());
    log.cancel_on_first_row(c.env.job.clone());
    c.env.live = crate::common::live_to(&reg, "s", "synthesize", &log);
    let _s = c.env.live.step_span().entered();
    let e = call(&reg, &mut c, "buffer", json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "KRN0003", "{}", e.message);
    let (rows, stops, _) = log.loop_events(buffer_iter().name);
    assert_eq!(stops, ["failed"], "{rows:?}");
    assert_eq!(rows[0].0, 0);
}
