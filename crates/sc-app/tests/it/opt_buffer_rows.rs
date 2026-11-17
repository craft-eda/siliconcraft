//! The rows of the buffering loop (needs `SC_SKY130_HD`): `buffer.iter` has the design as found
//! (iteration 0), one row for the stale trees and the tree phase, one row per repair round, the
//! figures are those of the output, the moves are a group, and each way out of the loop has its
//! own stop.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    clippy::assert_is_empty,
    reason = "test code"
)]

use std::sync::Arc;

use sc_api::knob::KnobValue;
use sc_api::progress::{Detail, Kind, StopClass, buffer_iter, check_row};
use sc_db::InstOrigin;
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::opt_buffer::{BUF, INV, setup_with};
use super::opt_repair::{
    NOR4, area_of, cell_of, heavy, hopeless, knob, overloaded, port_overloaded,
};
use super::opt_repair_design as design;
use super::synth_check::call;
use crate::common::StreamLog;

fn field(k: &Kind, name: &str) -> usize {
    k.fields.iter().position(|f| f.name == name).unwrap()
}

/// Runs `id` with a live handle; returns the output and the log.
fn run_rows(reg: &Arc<sc_app::Registry>, c: &mut Ctx, id: &str) -> (Value, Arc<StreamLog>) {
    let log = Arc::new(StreamLog::default());
    c.env.live = crate::common::live_to(reg, "s", id, &log);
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
        .filter(|&i| snap.design.insts.is_alive(sc_core::id::InstId::new(i)))
        .map(|i| match *snap.design.insts.master.get(i) {
            sc_db::MasterRef::LibCell(m) => libs.master(m).area_um2.unwrap_or(0.0),
            sc_db::MasterRef::Module(_) => 0.0,
        })
        .sum()
}

fn drv(v: &Value) -> f64 {
    ["transition", "capacitance", "fanout"]
        .iter()
        .map(|c| v[c].as_f64().unwrap())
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

    // One upsize fixes the net: the start row, round 1 (the tree phase has nothing to do and no row)
    // and the stop `clean`.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &overloaded(), 1000, "");
    let area0 = area_of(&c, INV) + 20.0 * area_of(&c, "sky130_fd_sc_hd__inv_4");
    let (out, log) = run_rows(&reg, &mut c, "opt.buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    assert_eq!(rows.len(), 2, "{rows:?}");
    let r = &out["repair"];
    // The baseline: iteration 0, the first check, no move.
    assert_eq!(rows[0].0, 0);
    assert_eq!(rows[0].1[dv], drv(&r["start"]));
    assert!(rows[0].1[dv] >= 1.0);
    assert!((rows[0].1[ar] - area0).abs() < 1e-6, "{rows:?} {area0}");
    for i in [nets, bufs, resize, buffer, port] {
        assert_eq!(rows[0].1[i], 0.0);
    }
    // The tree phase has no net at the threshold: it has no row, round 1 is iteration 1 (the
    // upsizes of the output, the violations left, the area of the new cell).
    assert_eq!(rows[1].0, 1, "{rows:?}");
    assert_eq!(rows[1].1[field(k, "tree")], 0.0);
    assert_eq!(rows[1].1[resize], r["upsized"].as_f64().unwrap());
    assert_eq!(rows[1].1[nets], rows[1].1[resize]);
    assert_eq!(rows[1].1[buffer] + rows[1].1[port], 0.0);
    assert_eq!(rows[1].1[bufs], 0.0);
    assert_eq!(rows[1].1[dv], drv(&r["left"]));
    assert_eq!(rows[1].1[dv], 0.0);
    let now = cell_of(&c, "d");
    let want = area0 + area_of(&c, &now) - area_of(&c, INV);
    assert!((rows[1].1[ar] - want).abs() < 1e-6, "{rows:?} {want}");
    // No row repeats the baseline as a zero row of moves.
    assert!(rows[1].1[resize] > 0.0, "{rows:?}");

    // A round with a tree: the nets and buffers of the output, in the group.
    let v = format!(
        "module top (input clk, input a);\n  wire n1, w, oe;\n  {INV} p (.A(a), .Y(n1));\n  \
         {INV} d (.A(n1), .Y(w));\n  {INV} e (.A(n1), .Y(oe));\n{}endmodule\n",
        heavy("w", "", 20)
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &v,
        1000,
        "set_max_capacitance 0.0055 [get_pins p/Y]\n",
    );
    let (out, log) = run_rows(&reg, &mut c, "opt.buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    let iters: Vec<u32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(iters, [0, 1, 2], "{rows:?}");
    assert_eq!(rows[1].1[resize], 1.0, "{rows:?}");
    assert_eq!(rows[2].1[buffer], 1.0, "{rows:?}");
    assert_eq!(
        rows[2].1[bufs],
        out["repair"]["rounds"][1]["buffers"].as_f64().unwrap()
    );
    assert!(rows[2].1[bufs] >= 1.0);
    assert_eq!(rows[2].1[nets], 1.0);
    // The resize made its net clean; the violation moved to the input net.
    assert_eq!(rows[1].1[nets], 1.0);
    assert_eq!(rows[1].1[dv], 1.0, "the violation moved to the input net");
    assert_eq!(rows[2].1[dv], 0.0);
    // The buffers add their area to the design.
    let added = out["repair"]["buffer_area_um2"].as_f64().unwrap();
    assert!(
        added > 0.0 && rows[2].1[ar] > rows[1].1[ar] + added - 1e-6,
        "{rows:?} {added}"
    );

    // No move is left: the violations stay in the last row and the stop says so.
    let (v, sdc) = hopeless();
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    knob(&mut c, "opt.buffer.rounds", KnobValue::Int(40));
    let (out, log) = run_rows(&reg, &mut c, "opt.buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["no_move"], "{out}");
    assert_eq!(
        rows.len(),
        out["repair"]["rounds"].as_array().unwrap().len() + 1,
        "{rows:?}"
    );
    assert_eq!(rows.last().unwrap().1[dv], drv(&out["repair"]["left"]));
    assert!(rows.last().unwrap().1[dv] >= 1.0);

    // The round limit.
    let dir = tempfile::tempdir().unwrap();
    let (v, sdc) = hopeless();
    let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
    knob(&mut c, "opt.buffer.rounds", KnobValue::Int(1));
    let (out, log) = run_rows(&reg, &mut c, "opt.buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["limit"], "{out}");
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!(rows[1].1[dv], drv(&out["repair"]["left"]));
}

/// A net at the tree threshold gets a tree before the rounds: iteration 0 has the figures of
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
    let (out, log) = run_rows(&reg, &mut c, "opt.buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    assert!(out["nets_buffered"].as_u64().unwrap() >= 1, "{out}");
    let iters: Vec<u32> = rows.iter().map(|r| r.0).collect();
    assert_eq!(iters[..2], [0, 1], "{rows:?}");
    // Row 0: the check before any edit, the area before any edit, no move.
    assert_eq!(rows[0].1[dv], drv(&out["drc_before"]), "{rows:?}");
    assert!(rows[0].1[dv] >= 1.0, "{rows:?}");
    assert!((rows[0].1[ar] - area0).abs() < 1e-6, "{rows:?} {area0}");
    for i in [nets, bufs, tree, removed, buffer] {
        assert_eq!(rows[0].1[i], 0.0);
    }
    // Row 1: the tree phase.
    assert_eq!(rows[1].1[tree], out["nets_buffered"].as_f64().unwrap());
    assert_eq!(rows[1].1[bufs], out["buffers"].as_f64().unwrap());
    assert_eq!(rows[1].1[removed], 0.0);
    assert_eq!(rows[1].1[dv], drv(&out["drc_trees"]));
    let added = out["buffer_area_um2"].as_f64().unwrap();
    assert!(added > 0.0);
    assert!((rows[1].1[ar] - area0 - added).abs() < 1e-6, "{rows:?}");
    if rows[1].1[dv] == 0.0 {
        assert_eq!(rows[1].1[nets], rows[1].1[tree]);
    }
    // The last row: the design after the command.
    let last = rows.last().unwrap();
    assert!((last.1[ar] - total_area(&c)).abs() < 1e-6, "{rows:?}");
    assert_eq!(last.1[dv], drv(&out["drc_after"]));
}

/// An input port over its limit gets one buffer in a round: the move is `port`.
#[test]
fn a_port_buffer_is_a_port_move() {
    let k = buffer_iter();
    let (nets, bufs, dv) = (field(k, "nets_fixed"), field(k, "buffers"), field(k, "drv"));
    let (buffer, port) = (field(k, "buffer"), field(k, "port"));
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = setup_with(
        dir.path(),
        &port_overloaded(),
        1000,
        &format!("set_driving_cell -lib_cell {NOR4} -from_pin A -pin Y [get_ports rst]\n"),
    );
    let (out, log) = run_rows(&reg, &mut c, "opt.buffer");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    let r = rows.iter().find(|r| r.1[port] > 0.0).expect("a port row");
    assert_eq!(r.1[port], 1.0, "{rows:?}");
    assert_eq!(r.1[buffer], 0.0);
    assert_eq!(r.1[bufs], out["repair"]["buffers"].as_f64().unwrap());
    assert_eq!(r.1[nets], 1.0);
    assert_eq!(r.1[dv], 0.0);
}

/// The recovery of `opt.repair_design` takes a buffer out after the last round: one more row
/// with the iteration of the last round and the area without the buffer, then the stop.
#[test]
fn the_end_row_has_the_area_after_the_recovery() {
    let k = buffer_iter();
    let (nets, bufs, ar) = (
        field(k, "nets_fixed"),
        field(k, "buffers"),
        field(k, "area"),
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = design::start(dir.path(), 1);
    call(&reg, &mut c, "opt.buffer", json!({})).unwrap();
    call(&reg, &mut c, "opt.remove_buffers", json!({})).unwrap();
    let kk = design::inst(&c.db.snapshot().design, "k");
    let mut t = c.db.begin();
    t.set_inst_origin(kk, InstOrigin::Repair).unwrap();
    let _ = t.commit("mark k");
    design::place(&reg, &mut c);
    let (out, log) = run_rows(&reg, &mut c, "opt.repair_design");
    assert_eq!(out["recovery"]["removed"], 1, "{out}");
    let (rows, stops) = check(&log);
    assert_eq!(stops, ["clean"], "{out}");
    let n = rows.len();
    assert!(n >= 2, "{rows:?}");
    let (last, end) = (&rows[n - 2], &rows[n - 1]);
    assert_eq!(last.0, end.0, "the end row repeats the last iteration");
    assert_eq!(end.0 as usize, n - 2);
    // The end row keeps the counts of the round it replaces.
    assert_ne!(last.1[nets], 0.0, "the last round fixed nets: {rows:?}");
    assert_eq!(end.1[nets], last.1[nets]);
    assert_eq!(end.1[bufs], last.1[bufs]);
    assert_eq!(end.1[4..], last.1[4..]);
    let drop_by = last.1[ar] - end.1[ar];
    assert!((drop_by - area_of(&c, BUF)).abs() < 1e-6, "{rows:?}");
    // The last row of the loop has the violations of the output.
    assert_eq!(end.1[field(k, "drv")], drv(&out["drc_after"]));
    // The area of the end row is that of the design.
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let total: f64 = (0..snap.design.insts.len())
        .filter(|&i| snap.design.insts.is_alive(sc_core::id::InstId::new(i)))
        .map(|i| match *snap.design.insts.master.get(i) {
            sc_db::MasterRef::LibCell(m) => libs.master(m).area_um2.unwrap_or(0.0),
            sc_db::MasterRef::Module(_) => 0.0,
        })
        .sum();
    assert!((end.1[ar] - total).abs() < 1e-6, "{} {total}", end.1[ar]);
}

/// A run that fails after its first row says `failed`.
#[test]
fn a_run_that_fails_in_the_loop_stops_with_failed() {
    let v = format!(
        "module top (input clk, input a);\n  wire n1, w, oe;\n  {INV} p (.A(a), .Y(n1));\n  \
         {INV} d (.A(n1), .Y(w));\n  {INV} e (.A(n1), .Y(oe));\n{}endmodule\n",
        heavy("w", "", 20)
    );
    let sdc = "set_max_capacitance 0.0055 [get_pins p/Y]\n";
    let mut budget = 10_i64;
    let mut hit = false;
    while budget < 400_000_000 && !hit {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = setup_with(dir.path(), &v, 1000, sdc);
        c.env.job = sc_kernel::Job::new(Some(u64::try_from(budget).unwrap()));
        let log = Arc::new(StreamLog::default());
        c.env.live = crate::common::live_to(&reg, "s", "opt.buffer", &log);
        let _s = c.env.live.step_span().entered();
        let r = call(&reg, &mut c, "opt.buffer", json!({}));
        let (rows, stops, _) = log.loop_events(buffer_iter().name);
        match r {
            Ok(_) => {
                assert_eq!(stops, ["clean"]);
                break;
            }
            Err(_) if rows.is_empty() => assert!(stops.is_empty(), "{stops:?}"),
            Err(_) => {
                assert_eq!(stops, ["failed"], "{rows:?}");
                assert_eq!(rows[0].0, 0);
                hit = true;
            }
        }
        budget += budget / 8 + 1;
    }
    assert!(hit, "no budget stopped the run in the loop (last {budget})");
}
