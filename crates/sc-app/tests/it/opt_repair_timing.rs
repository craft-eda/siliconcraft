//! `opt.repair_timing` on placed sky130 netlists (needs `SC_SKY130_HD`): the worst slack
//! improves by resizing the weak driver of a loaded net, a pass that makes hold worse is
//! undone, clock stages are never resized, a pass works on one endpoint, an endpoint without
//! gain is given up with its best state back, and the result is the same at 1, 8 and 16 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::type_complexity,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use sc_api::knob::KnobValue;
use sc_core::id::InstId;
use sc_core::names::NameLookup;
use sc_db::view::{ViewOpts, view};
use sc_db::{Design, MasterRef};
use sc_kernel::Ctx;
use serde_json::{Value, json};

use super::synth_check::{call, ctx, emitted, registry};

const BUF: &str = "sky130_fd_sc_hd__buf_1";
const NAND: &str = "sky130_fd_sc_hd__nand2_1";
const DFF: &str = "sky130_fd_sc_hd__dfxtp_1";

/// `d` (a `buf_1` behind input `a`) drives the data pins of `n` flops; flop `fs` drives the data
/// pins of `n` more; `x` (a `nand2_1` that takes the clock as data) drives a flop.
fn design(n: usize, full: bool) -> String {
    let mut v = String::from("module top (input clk, input a, output z);\n  wire w, ws, qs, wx;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    if full {
        writeln!(v, "  {DFF} fs (.CLK(clk), .D(w), .Q(ws));").unwrap();
        for i in 0..n {
            writeln!(
                v,
                "  wire r{i};\n  {DFF} g{i} (.CLK(clk), .D(ws), .Q(r{i}));"
            )
            .unwrap();
        }
        writeln!(v, "  {NAND} x (.A(clk), .B(a), .Y(wx));").unwrap();
        writeln!(v, "  {DFF} fx (.CLK(clk), .D(wx), .Q(z));").unwrap();
    } else {
        writeln!(v, "  assign z = 1'b0;").unwrap();
    }
    v.push_str("endmodule\n");
    v
}

fn sdc(period: f64, extra: &str) -> String {
    format!(
        "create_clock -name clk -period {period} [get_ports clk]\n\
         set_input_delay 1 -clock clk [get_ports a]\n\
         set_input_transition 0.02 [get_ports a]\n\
         set_output_delay 0.1 -clock clk [get_ports z]\n{extra}"
    )
}

fn knob(c: &mut Ctx, k: &str, v: KnobValue) {
    c.env.knobs.insert(k.to_owned(), v);
}

/// The moves of the pass loop alone: no split, no pin swap, no sizing of a flop. The tests of
/// the loop (its stops, rows and placement) read their numbers from resizes.
fn resizes_only(c: &mut Ctx) {
    for k in ["split_load", "swap_pins", "size_sequential"] {
        knob(c, &format!("opt.repair_timing.{k}"), KnobValue::Bool(false));
    }
}

/// The placed design.
fn start(
    dir: &Path,
    n: usize,
    period: f64,
    extra: &str,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    start_with(dir, n, period, extra, false)
}

fn start_with(
    dir: &Path,
    n: usize,
    period: f64,
    extra: &str,
    full: bool,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    start_v(dir, &design(n, full), &sdc(period, extra), true)
}

/// The placed design of the Verilog text `v` and the constraints `s`; `legal` runs
/// `place.legalize` after the global placement.
fn start_v(dir: &Path, v: &str, s: &str, legal: bool) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    start_u(dir, v, s, legal, 0.5)
}

/// `start_v` with the utilisation `util` of the floorplan.
fn start_u(
    dir: &Path,
    v: &str,
    s: &str,
    legal: bool,
    util: f64,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    knob(&mut c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(
        &mut c,
        "timing.delay_calc",
        KnobValue::Str("correlate".into()),
    );
    let (vf, sf) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(&vf, v).unwrap();
    std::fs::write(&sf, s).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [vf]})).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [sf]})).unwrap();
    crate::synth_check::stage(&reg, &mut c, "uniquify", json!({})).unwrap();
    call(
        &reg,
        &mut c,
        "floorplan.init",
        json!({"utilisation": util, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    call(&reg, &mut c, "place.global", json!({"init": "center"})).unwrap();
    if legal {
        call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
    }
    let _ = emitted(&mut c);
    (reg, c)
}

fn inst(d: &Design, name: &str) -> InstId {
    (0..d.insts.len())
        .map(InstId::new)
        .find(|&i| d.insts.is_alive(i) && d.name(*d.insts.name.get(i.raw())) == name)
        .unwrap()
}

fn cell(c: &Ctx, name: &str) -> String {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let MasterRef::LibCell(m) = *d.insts.master.get(inst(d, name).raw()) else {
        panic!("{name} is not a leaf cell");
    };
    d.libs.as_deref().unwrap().master(m).name.clone()
}

fn text(d: &Design) -> std::collections::BTreeMap<String, Vec<String>> {
    view(
        d,
        ViewOpts {
            sorted: true,
            connected_only: true,
        },
    )
}

fn run(reg: &sc_app::Registry, c: &mut Ctx, threads: usize, params: Value) -> Value {
    sc_kernel::run_at(threads, || call(reg, c, "opt.repair_timing", params))
        .unwrap()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
}

fn codes(c: &mut Ctx) -> Vec<String> {
    emitted(c)
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap()
}

/// The rows of a repair run: the stream log of the step and the output.
fn run_rows(
    reg: &std::sync::Arc<sc_app::Registry>,
    c: &mut Ctx,
    params: Value,
) -> (Value, std::sync::Arc<crate::common::StreamLog>) {
    let log = std::sync::Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(reg, "s", "opt.repair_timing", &log);
    let _s = c.env.live.step_span().entered();
    let out = run(reg, c, 1, params);
    (out, log)
}

/// Checks the rows of `kind` against the kind and the detail of each row against its bins;
/// returns the rows and the stop codes.
fn check_loop(
    log: &crate::common::StreamLog,
    kind: &'static sc_api::progress::Kind,
) -> (Vec<(u32, Vec<f64>)>, Vec<String>) {
    let (rows, stops, details) = log.loop_events(kind.name);
    assert!(!rows.is_empty(), "{}: no rows", kind.name);
    // The start is iteration 0, the rounds follow in order; only the last row may repeat the
    // iteration of the row before it (the figures after the placement).
    assert_eq!(rows[0].0, 0, "the first row is the start");
    for (i, w) in rows.windows(2).enumerate() {
        let repeat = w[1].0 == w[0].0;
        assert!(
            w[1].0 == w[0].0 + 1 || (repeat && i + 2 == rows.len()),
            "{rows:?}"
        );
    }
    for (_, values) in &rows {
        assert!(sc_api::progress::check_row(kind, values), "{values:?}");
    }
    let sc_api::progress::Detail::Histogram { labels, .. } = kind.detail else {
        panic!("the kind has a histogram");
    };
    // One detail per round and for the start; the repeated last row has none.
    let n = rows.len()
        - usize::from(
            rows[rows.len() - 1].0 == rows[rows.len().saturating_sub(2)].0 && rows.len() > 1,
        );
    assert_eq!(details.len(), n, "one detail per iteration");
    for ((di, dv), (ri, rv)) in details.iter().zip(&rows) {
        assert_eq!(di, ri);
        assert_eq!(dv.len(), labels.len());
        // Every endpoint is in a bin: the bins add up to the violators and the rest.
        let violators = rv[kind
            .fields
            .iter()
            .position(|f| f.name == "violators")
            .unwrap()];
        assert!(dv.iter().sum::<f64>() >= violators, "{dv:?} {violators}");
    }
    (rows, stops)
}

/// The rows of the loop are of the kind of the pass, pass `check_row`, and the loop ends with one
/// stop whose code names how it ended: met, no move or undone round, round limit; the hold
/// repair has its own kind.
#[test]
fn repair_rows_match_their_kind_and_stop_is_named() {
    use sc_api::progress::{
        timing_repair_hold_iter as hold_kind, timing_repair_iter as setup_kind,
    };
    let field =
        |k: &sc_api::progress::Kind, n: &str| k.fields.iter().position(|f| f.name == n).unwrap();
    let sk = setup_kind();
    // A run that ends with an undone round.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    let (out, log) = run_rows(&reg, &mut c, json!({}));
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["no_move"], "{out}");
    assert_eq!(rows.len(), out["rounds"].as_array().unwrap().len() + 1);
    // Row 0 is the start of the output.
    let base = &rows[0].1;
    assert_eq!(
        base[field(sk, "wns")],
        out["start"]["setup_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        base[field(sk, "tns")],
        out["start"]["setup_tns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        base[field(sk, "violators")],
        out["start"]["violating"].as_f64().unwrap()
    );
    assert_eq!(base[field(sk, "accepted")], 0.0);
    assert_ne!(
        base[field(sk, "wns")],
        rows[1].1[field(sk, "wns")],
        "the first round gained"
    );
    let first = &rows[1].1;
    assert!(first[field(sk, "accepted")] >= 1.0, "{first:?}");
    assert!(first[field(sk, "upsize")] >= 1.0, "{first:?}");
    assert_eq!(first[field(sk, "rejected")], 0.0);
    let last = &rows.last().unwrap().1;
    // The row shows the state after the round: ns, and the area of the design.
    let end = &out["end"];
    assert_eq!(
        last[field(sk, "wns")],
        end["setup_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        last[field(sk, "violators")],
        end["violating"].as_f64().unwrap()
    );
    assert!(last[field(sk, "area")] > 0.0);
    let (a0, a1) = (base[field(sk, "area")], last[field(sk, "area")]);
    // The area is the design's, and grows by at most what the kept rounds added.
    let added = out["area_delta_um2"].as_f64().unwrap();
    assert!(
        a0 > 0.0 && a1 >= a0 && a1 - a0 <= added + 1e-6,
        "{a0} {a1} {added}"
    );

    // A run that meets timing.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.3, "");
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    let (out, log) = run_rows(&reg, &mut c, json!({}));
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["met"], "{out}");
    assert_eq!(rows.last().unwrap().1[field(sk, "violators")], 0.0, "{out}");

    // A run that ends at the round limit.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    knob(&mut c, "opt.repair_timing.passes", KnobValue::Int(1));
    let (out, log) = run_rows(&reg, &mut c, json!({}));
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["limit"], "{out}");
    assert_eq!(rows.len(), 2, "the start and the round");
    assert_ne!(rows[0].1, rows[1].1, "the round changed the figures");
    let end = &out["end"];
    assert_eq!(
        rows[1].1[field(sk, "wns")],
        end["setup_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        rows[0].1[field(sk, "wns")],
        out["start"]["setup_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(log.loop_events(hold_kind().name).0.len(), 0);

    // A hold run: its own kind, and none of the setup kind.
    let dir = tempfile::tempdir().unwrap();
    let hold_sdc = "create_clock -name clk -period 10 [get_ports clk]\n\
         set_input_transition 0.02 [get_ports a]\n\
         set_input_delay -max 0.1 -clock clk [get_ports a]\n\
         set_input_delay -min -0.3 -clock clk [get_ports a]\n\
         set_output_delay 0.1 -clock clk [get_ports z]\n";
    let mut v = String::from("module top (input clk, input a, output z);\n  wire w;\n");
    v.push_str("  assign z = 1'b0;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..2 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let (reg, mut c) = start_v(dir.path(), &v, hold_sdc, true);
    let (out, log) = run_rows(&reg, &mut c, json!({"mode": "hold"}));
    let hk = hold_kind();
    let (rows, stops) = check_loop(&log, hk);
    assert_eq!(stops, ["met"], "{out}");
    assert_eq!(log.loop_events(sk.name).0.len(), 0);
    assert!(rows[1].1[field(hk, "buffer")] >= 1.0, "{rows:?}");
    assert_eq!(
        rows[1].1[field(hk, "accepted")],
        rows[1].1[field(hk, "buffer")]
            + rows[1].1[field(hk, "sized")]
            + rows[1].1[field(hk, "register")]
    );
    // Row 0 is the hold start and the last row the hold end of the output.
    assert_eq!(
        rows[0].1[field(hk, "wns")],
        out["start"]["hold_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        rows[0].1[field(hk, "tns")],
        out["start"]["hold_tns_ps"].as_f64().unwrap()
    );
    assert!(rows[0].1[field(hk, "wns")] < 0.0 && rows[0].1[field(hk, "violators")] >= 1.0);
    let last = &rows.last().unwrap().1;
    assert_eq!(
        last[field(hk, "wns")],
        out["end"]["hold_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        last[field(hk, "tns")],
        out["end"]["hold_tns_ps"].as_f64().unwrap()
    );
    assert_eq!(last[field(hk, "violators")], 0.0, "{out}");
}

/// A run of `v` as `stopped` does it, with the stream of its rows.
fn stopped_rows(
    v: &str,
    kn: &[(&str, KnobValue)],
) -> (Value, std::sync::Arc<crate::common::StreamLog>) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), v, &sdc(0.5, ""), true);
    resizes_only(&mut c);
    for (k, val) in kn {
        knob(&mut c, k, val.clone());
    }
    run_rows(&reg, &mut c, json!({}))
}

/// The stop of the setup loop when no stage has a candidate in the total phase. `stalled` is
/// not reached by a test design: it needs a kept round in the total phase that improves the worst
/// slack but not the total, and a kept round of that phase always improves the total (the
/// worst-slack phase ends by patience instead and the total phase goes on: `no_move` here).
#[test]
fn repair_rows_name_no_move() {
    let sk = sc_api::progress::timing_repair_iter();
    let (out, log) = stopped_rows(
        &stuck(120, 12),
        &[("opt.repair_timing.endpoint_patience", KnobValue::Int(1))],
    );
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["no_move"], "{out}");
    assert_eq!(rows.len(), out["rounds"].as_array().unwrap().len() + 1);
    let (out, log) = stopped_rows(&stuck(120, 0), &[]);
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["no_move"], "{out}");
    // The start and the row of the total phase, which moved nothing: the endpoint of the
    // worst-slack phase is given up without a row.
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert!(
        rows.iter()
            .all(|r| r.1[..2] == [0.0, 0.0] && r.1[6..] == [0.0, 0.0])
    );
}

/// The worst-slack phase puts the best state of its endpoint back at the end: the last row repeats
/// the iteration of the last pass with the figures and the area of the end, and the stop follows
/// it.
#[test]
fn a_placement_that_takes_rounds_back_ends_with_a_row_of_the_final_figures() {
    let sk = sc_api::progress::timing_repair_iter();
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.85);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
    // The passes of resizes alone; the first three gain and the fourth does not, so the endpoint
    // is given up after it and the state after the third comes back. A margin no pass reaches
    // keeps the undo of a pass that lost more than it predicted out of the way.
    knob(&mut c, "opt.repair_timing.passes", KnobValue::Int(4));
    knob(
        &mut c,
        "opt.repair_timing.setup_margin",
        KnobValue::Float(1.0e6),
    );
    knob(
        &mut c,
        "opt.repair_timing.endpoint_patience",
        KnobValue::Int(1),
    );
    knob(
        &mut c,
        "opt.repair_timing.split_load",
        KnobValue::Bool(false),
    );
    let (out, log) = run_rows(&reg, &mut c, json!({"legalize_changed": true}));
    // Passes were put back with the best state of their endpoint.
    assert_eq!(out["undone_rounds"], 1, "{out}");
    assert_eq!(out["placement_kept_rounds"], 3, "{out}");
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops.len(), 1, "{out}");
    let n = rows.len();
    assert_eq!(rows[n - 1].0, rows[n - 2].0, "{rows:?}");
    let last = &rows[n - 1].1;
    let field = |nm: &str| sk.fields.iter().position(|f| f.name == nm).unwrap();
    assert_eq!(
        last[field("wns")],
        out["end"]["setup_wns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        last[field("tns")],
        out["end"]["setup_tns_ps"].as_f64().unwrap()
    );
    assert_eq!(
        last[field("violators")],
        out["end"]["violating"].as_f64().unwrap()
    );
    assert_ne!(
        last[..6],
        rows[n - 2].1[..6],
        "the final figures differ from the last round"
    );
    let added = last[field("area")] - rows[0].1[field("area")];
    assert!(
        (added - out["area_delta_um2"].as_f64().unwrap()).abs() < 1e-6,
        "{added}"
    );
}

/// A hold run: with `max_rounds` 1 and a deficit of more than one round it stops at the round
/// limit, and with no setup room to pay for a buffer it stops for want of a move.
#[test]
fn hold_rows_name_limit_and_no_move() {
    let hk = sc_api::progress::timing_repair_hold_iter();
    let mut v = String::from("module top (input clk, input a, output z);\n  wire w;\n");
    v.push_str("  assign z = 1'b0;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..2 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let hold_sdc = |period: f64, max: f64, min: f64| {
        format!(
            "create_clock -name clk -period {period} [get_ports clk]\n\
             set_input_transition 0.02 [get_ports a]\n\
             set_input_delay -max {max} -clock clk [get_ports a]\n\
             set_input_delay -min {min} -clock clk [get_ports a]\n\
             set_output_delay 0.1 -clock clk [get_ports z]\n"
        )
    };
    // A deficit of 900 ps with only small buffers: more than one round.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, &hold_sdc(10.0, 0.1, -0.9), true);
    knob(
        &mut c,
        "synth.dont_use",
        KnobValue::List(
            [
                "*dly*",
                "*clkbuf*",
                "*buf_8",
                "*buf_16",
                "*clkdlybuf*",
                "*lpflow*",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
    );
    let (out, log) = run_rows(&reg, &mut c, json!({"mode": "hold", "max_rounds": 1}));
    let (rows, stops) = check_loop(&log, hk);
    assert_eq!(stops, ["limit"], "{out}");
    assert_eq!(rows.len(), 2, "{rows:?}");
    // No room in the setup slack: no buffer fits and no move is left.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, &hold_sdc(1.0, 0.8, -0.3), true);
    let (out, log) = run_rows(&reg, &mut c, json!({"mode": "hold"}));
    let (rows, stops) = check_loop(&log, hk);
    assert_eq!(stops, ["no_move"], "{out}");
    assert_eq!(
        rows.len(),
        2,
        "the start and the round with no move: {rows:?}"
    );
    assert_eq!(rows[0].1, rows[1].1, "nothing changed");
}

#[test]
fn the_worst_slack_improves_by_resizing_the_weak_driver() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    assert_eq!(cell(&c, "d"), BUF);
    let out = run(&reg, &mut c, 1, json!({}));
    eprintln!("{}", serde_json::to_string_pretty(&out).unwrap());
    assert!(f(&out["start"]["setup_wns_ps"]) < 0.0, "{out}");
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    assert_ne!(cell(&c, "d"), BUF);
    // The last round gains nothing: it is undone, and the design is as the round before left it.
    let rounds = out["rounds"].as_array().unwrap();
    let last = rounds.last().unwrap();
    assert!(last["moves"].as_u64().is_some(), "{out}");
    let kept: Vec<&Value> = rounds.iter().filter(|r| r["kept"] == true).collect();
    assert_eq!(out["end"], kept.last().unwrap()["after"], "{out}");
    assert!(out["area_delta_um2"].as_f64().unwrap() > 0.0, "{out}");
}

/// A round that speeds the loaded net up but makes the hold slack of its flops worse is undone,
/// and the same design without the hold margin keeps it.
#[test]
fn a_round_that_makes_hold_worse_is_undone() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(
        dir.path(),
        60,
        1.0,
        "set_clock_uncertainty -hold 1.7 [get_clocks clk]\n",
    );
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    let out = run(&reg, &mut c, 1, json!({}));
    eprintln!("{}", serde_json::to_string_pretty(&out).unwrap());
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0058".to_owned()), "{cs:?}");
    assert!(f(&out["start"]["hold_wns_ps"]) > 0.0, "{out}");
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert!(out["undone_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(cell(&c, "d"), BUF);
    assert_eq!(out["end"], out["start"], "{out}");
}

/// The stage of a gate that takes the clock as data is on the clock network: it is left alone.
#[test]
fn clock_stages_are_never_resized() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_with(dir.path(), 60, 0.3, "", true);
    let out = run(&reg, &mut c, 1, json!({}));
    eprintln!("{out}");
    // `x` takes the clock as data and is on a violating path.
    assert_eq!(cell(&c, "x"), NAND);
    assert!(out["left_out"]["clock"].as_u64().unwrap() >= 1, "{out}");
}

/// The flop `fs` drives 60 flop inputs and is on a violating path: with `size_sequential` off
/// its stage is counted and left alone.
#[test]
fn sequential_stages_are_left_alone_with_size_sequential_off() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_with(dir.path(), 60, 0.3, "", true);
    knob(
        &mut c,
        "opt.repair_timing.size_sequential",
        KnobValue::Bool(false),
    );
    let out = run(&reg, &mut c, 1, json!({}));
    eprintln!("{out}");
    assert_eq!(cell(&c, "fs"), DFF);
    assert!(
        out["left_out"]["sequential"].as_u64().unwrap() >= 1,
        "{out}"
    );
}

/// The first two passes improve the worst endpoint; the next two do not (the wire of the resized
/// cells costs more than the cell gains). With two passes of patience the endpoint is given up
/// (`OPT0115`) after the fourth pass and the state after the second comes back: both later
/// passes are taken back (`restored`), and the end figures are those of the second pass. With the
/// default patience the same state comes back at the end of the phase, without the note.
#[test]
fn an_endpoint_without_gain_for_patience_passes_gets_its_best_state_back() {
    let run_with = |patience: i64| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.85);
        resizes_only(&mut c);
        knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
        knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
        knob(&mut c, "opt.repair_timing.passes", KnobValue::Int(4));
        // A pass that loses more than it predicted is undone at once; a margin no pass reaches
        // leaves the put back of the best state to the patience, which this test is about.
        knob(
            &mut c,
            "opt.repair_timing.setup_margin",
            KnobValue::Float(1.0e6),
        );
        knob(
            &mut c,
            "opt.repair_timing.endpoint_patience",
            KnobValue::Int(patience),
        );
        let out = run(&reg, &mut c, 1, json!({}));
        let cs = codes(&mut c);
        (out, cs, text(&c.db.snapshot().design))
    };
    let (out, cs, netlist) = run_with(1);
    let rounds = out["rounds"].as_array().unwrap();
    assert_eq!(rounds.len(), 4, "{out}");
    let state: Vec<(bool, bool)> = rounds
        .iter()
        .map(|r| (r["kept"] == true, r["restored"] == true))
        .collect();
    assert_eq!(
        state,
        [(true, false), (true, false), (true, false), (false, true)],
        "{out}"
    );
    // The last pass did not gain: the total after it is worse than after the third.
    assert!(
        f(&rounds[3]["after"]["setup_tns_ps"]) < f(&rounds[2]["after"]["setup_tns_ps"]),
        "{out}"
    );
    assert_eq!(out["end"], rounds[2]["after"], "{out}");
    assert_eq!(out["kept_rounds"], 3, "{out}");
    assert_eq!(out["undone_rounds"], 1, "{out}");
    let given_up = cs.iter().filter(|c| *c == "OPT0115").count();
    assert_eq!(given_up, 1, "{cs:?}");
    // The default patience reaches the same design by the restore at the end of the phase.
    let (out50, _, netlist50) = run_with(50);
    assert_eq!(out50["end"], out["end"], "{out50}");
    assert_eq!(netlist50, netlist);
}

/// A pass of the worst-slack phase works on one endpoint, and the stages of its path are read
/// once, however many endpoints share them.
#[test]
fn a_pass_of_the_worst_slack_phase_works_on_one_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    knob(&mut c, "opt.repair_timing.passes", KnobValue::Int(1));
    let out = run(&reg, &mut c, 1, json!({}));
    let r = &out["rounds"][0];
    assert_eq!(r["stages"], 1, "{out}");
    assert_eq!(r["endpoints"], 1, "{out}");
}

/// With `legalize_changed` the resized cells are placed and the design is timed again.
#[test]
fn legalize_changed_places_the_resized_cells() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    let out = run(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    // The kept passes (upsizes and one split) place two cells.
    assert_eq!(out["legalized"]["cells"], 2, "{out}");
    assert!(out["after_placement"].is_object(), "{out}");
    assert_eq!(out["undone"], false, "{out}");
    assert!(out["placements_tried"].as_u64().unwrap() >= 1, "{out}");
    assert_ne!(cell(&c, "d"), BUF);
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0044".to_owned()), "{cs:?}");
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}

/// The same design at 1, 8 and 16 threads: output and netlist are equal.
#[test]
fn the_result_is_the_same_at_any_thread_count() {
    let mut runs = Vec::new();
    for threads in [1_usize, 8, 16] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start(dir.path(), 60, 1.0, "");
        knob(
            &mut c,
            "run.threads",
            KnobValue::Int(i64::try_from(threads).unwrap()),
        );
        let out = run(&reg, &mut c, threads, json!({}));
        runs.push((out, text(&c.db.snapshot().design)));
    }
    assert_eq!(runs[0], runs[1]);
    assert_eq!(runs[0], runs[2]);
}

/// `k` independent chains `a -> d<j> -> e<j> -> flops`, of 8 to 28 flops each: many stages on
/// many paths in every round, with different gains and areas.
fn chains(k: usize) -> String {
    let mut v = String::from("module top (input clk, input a, output z);\n  assign z = 1'b0;\n");
    for j in 0..k {
        let n = 8 + 4 * (j % 6);
        writeln!(
            v,
            "  wire w{j}, v{j};\n  {BUF} d{j} (.A(a), .X(w{j}));\n  {BUF} e{j} (.A(w{j}), .X(v{j}));"
        )
        .unwrap();
        // Half of the flops hang on the net of `d`, so both stages of a path have a candidate.
        for i in 0..n {
            let net = if i % 2 == 0 {
                format!("v{j}")
            } else {
                format!("w{j}")
            };
            writeln!(
                v,
                "  wire q{j}_{i};\n  {DFF} f{j}_{i} (.CLK(clk), .D({net}), .Q(q{j}_{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

/// A flop `fs` that drives `n` flops (a stage the repair leaves alone) and, when `nd > 0`, a
/// `buf_1` `d` behind `a` that drives `nd` flops.
fn stuck(n: usize, nd: usize) -> String {
    let mut v = String::from(
        "module top (input clk, input a, output z);\n  assign z = 1'b0;\n  wire ws;\n",
    );
    writeln!(v, "  {DFF} fs (.CLK(clk), .D(a), .Q(ws));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire r{i};\n  {DFF} g{i} (.CLK(clk), .D(ws), .Q(r{i}));"
        )
        .unwrap();
    }
    if nd > 0 {
        writeln!(v, "  wire w;\n  {BUF} d (.A(a), .X(w));").unwrap();
        for i in 0..nd {
            writeln!(
                v,
                "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

/// What a run says: the output, the netlist, the diagnostics and the metrics, in the order
/// the events give them.
type Said = (
    Value,
    std::collections::BTreeMap<String, Vec<String>>,
    Vec<String>,
    Vec<(Option<u32>, String, u64)>,
);

fn said(reg: &sc_app::Registry, c: &mut Ctx, threads: usize, params: Value) -> Said {
    let out = run(reg, c, threads, params);
    let (diags, metrics) = c.env.events.take_sorted();
    let diags = diags
        .into_iter()
        .map(|(_, _, d)| format!("{} {}", d.code().as_str(), d.message))
        .collect();
    let metrics = metrics
        .into_iter()
        .map(|m| (m.iter, m.name, m.value.to_bits()))
        .collect();
    (out, text(&c.db.snapshot().design), diags, metrics)
}

fn metric(m: &[(Option<u32>, String, u64)], round: Option<u32>, name: &str) -> f64 {
    let v: Vec<f64> = m
        .iter()
        .filter(|x| x.0 == round && x.1 == name)
        .map(|x| f64::from_bits(x.2))
        .collect();
    assert_eq!(v.len(), 1, "{name} of {round:?}: {v:?}");
    v[0]
}

/// Many stages in every round (16 chains of two resizable stages): the output, the netlist, the
/// diagnostics and the metrics are equal at 1, 8 and 16 threads, and the rounds do have many
/// stages and moves, so an order that follows the thread that finished first would show.
#[test]
fn many_stages_per_round_give_the_same_result_at_any_thread_count() {
    let mut runs: Vec<Said> = Vec::new();
    for threads in [1_usize, 8, 16] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(dir.path(), &chains(32), &sdc(0.5, ""), true);
        knob(
            &mut c,
            "run.threads",
            KnobValue::Int(i64::try_from(threads).unwrap()),
        );
        let mut r = said(&reg, &mut c, threads, json!({}));
        // The messages name the temporary directory of the constraints file.
        let d = dir.path().display().to_string();
        for m in &mut r.2 {
            *m = m.replace(&d, "<dir>");
        }
        runs.push(r);
    }
    let first = &runs[0].0["rounds"][0];
    // A pass of the worst-slack phase works on the path of one endpoint.
    assert!(first["stages"].as_u64().unwrap() >= 2, "{first}");
    assert!(first["moves"].as_u64().unwrap() >= 1, "{first}");
    eprintln!("ROUNDS {}", runs[0].0["rounds"]);
    assert!(runs[0].3.len() > 10);
    for r in &runs[1..] {
        assert_eq!(runs[0].0, r.0, "output");
        assert_eq!(runs[0].1, r.1, "netlist");
        assert_eq!(runs[0].2, r.2, "diagnostics");
        assert_eq!(runs[0].3, r.3, "metrics");
    }
}

/// With pin limits in the constraints, the index of the limits costs the pins that have a
/// limit in every round, on a small and on a large design alike.
#[test]
fn the_work_on_the_limits_follows_the_limited_pins_not_the_design() {
    let mut seen = Vec::new();
    for k in [2_usize, 24] {
        let dir = tempfile::tempdir().unwrap();
        let limits = "set_max_capacitance 500 [get_pins d0/A]\nset_max_fanout 90 [get_pins e0/A]\n";
        let (reg, mut c) = start_v(dir.path(), &chains(k), &sdc(0.5, limits), true);
        let (out, _, _, m) = said(&reg, &mut c, 1, json!({}));
        let rounds = out["rounds"].as_array().unwrap().len();
        assert!(rounds >= 2, "{out}");
        for r in 1..=u32::try_from(rounds).unwrap() {
            // A part of a halved batch of the total phase reads no stage and no limit pin.
            let pins = metric(&m, Some(r), "opt.repair_timing.limit_pins");
            assert!([0.0, 2.0].contains(&pins), "{pins}");
        }
        // The hierarchy index of the command is built once and patched by the commits.
        let builds: f64 = m
            .iter()
            .filter(|x| x.1 == "opt.repair_timing.hier.builds")
            .map(|x| f64::from_bits(x.2))
            .sum();
        // A pass that is put back (`restored`) may need one new build; without one it is 1.
        let restored = out["rounds"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|r| r["restored"] == true)
            .count();
        assert!(
            builds >= 1.0 && builds <= 1.0 + f64::from(u32::try_from(restored).unwrap()),
            "k {k}: {builds} builds, {restored} restored: {out}"
        );
        seen.push(metric(&m, Some(1), "opt.repair_timing.stages"));
    }
    // A pass of the worst-slack phase reads the path of one endpoint, so its stages do not grow
    // with the design; the work on the limits did not change either.
    assert_eq!(seen[1], seen[0], "{seen:?}");
}

/// An oversized `buf_16` `d` behind a weak `u` drives 4 flops: the repair makes `d` smaller
/// (less load on `u`). A later round would make it larger again (the smaller cell is slower),
/// but an instance changes its size in one direction only within a cycle, so it does not.
#[test]
fn an_instance_changes_its_size_in_one_direction_only_in_a_cycle() {
    let mut v = String::from(
        "module top (input clk, input a, output z);\n  assign z = 1'b0;\n  wire w, x;\n",
    );
    writeln!(
        v,
        "  {BUF} u (.A(a), .X(w));\n  sky130_fd_sc_hd__buf_16 d (.A(w), .X(x));"
    )
    .unwrap();
    for i in 0..4 {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(x), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, &sdc(0.3, ""), true);
    let out = run(&reg, &mut c, 1, json!({}));
    assert!(out["downsized"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["upsized"], 0, "{out}");
    assert_ne!(cell(&c, "d"), "sky130_fd_sc_hd__buf_16");
}

/// With `legalize_changed` a pass places the cells it resized before its judgement. In packed
/// rows with a heavy wire RC the placement moves cells and changes the figures; the end of the
/// command is the state the pass was judged on (its `after`), with no placement after the rounds
/// and nothing lost against them, and the design is legal.
#[test]
fn a_pass_is_judged_on_the_placement_it_keeps() {
    let (out, _, _, _) = prefix_run(1, 1);
    let r = &out["rounds"][0];
    assert_eq!(r["kept"], true, "{out}");
    let l = &out["legalized"];
    assert!(
        l["moved"].as_u64().unwrap() + l["neighbours_moved"].as_u64().unwrap() >= 1,
        "the placement of the pass moved cells: {out}"
    );
    assert_eq!(out["end"], r["after"], "{out}");
    assert_eq!(out["end"], out["after_placement"], "{out}");
    assert!(out["after_rounds"].is_null(), "{out}");
    assert!(out["placement_loss_wns_ps"].is_null(), "{out}");
    assert_eq!(out["placements_tried"], 1, "{out}");
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
}

/// A run of `v` with the knobs `kn`, the codes it gave and the output.
fn stopped(v: &str, kn: &[(&str, KnobValue)]) -> (Value, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), v, &sdc(0.5, ""), true);
    resizes_only(&mut c);
    for (k, val) in kn {
        knob(&mut c, k, val.clone());
    }
    let out = run(&reg, &mut c, 1, json!({}));
    let cs = codes(&mut c)
        .into_iter()
        .filter(|x| x.starts_with("OPT"))
        .collect();
    (out, cs)
}

#[test]
fn the_round_limit_ends_the_command_with_its_code() {
    let (out, cs) = stopped(
        &chains(4),
        &[("opt.repair_timing.passes", KnobValue::Int(1))],
    );
    assert_eq!(out["stop"], "round_limit", "{out}");
    assert_eq!(out["rounds"].as_array().unwrap().len(), 1, "{out}");
    assert_eq!(out["rounds"][0]["kept"], true, "{out}");
    assert_eq!(cs, ["OPT0110"]);
}

/// A kept round that improves the total but not the worst slack counts against the patience
/// (the flop `fs` keeps the worst slack): the worst-slack phase ends (`OPT0050`) and the total
/// phase goes on.
#[test]
fn rounds_without_a_gain_in_the_figure_end_the_phase_by_patience() {
    let (out, cs) = stopped(
        &stuck(120, 12),
        &[("opt.repair_timing.endpoint_patience", KnobValue::Int(1))],
    );
    let rounds = out["rounds"].as_array().unwrap();
    assert_eq!(rounds[0]["phase"], "wns", "{out}");
    assert_eq!(rounds[0]["kept"], true, "{out}");
    assert_eq!(
        rounds[0]["before"]["setup_wns_ps"],
        rounds[0]["after"]["setup_wns_ps"]
    );
    assert!(f(&rounds[0]["after"]["setup_tns_ps"]) > f(&rounds[0]["before"]["setup_tns_ps"]));
    assert_eq!(rounds.last().unwrap()["phase"], "tns", "{out}");
    assert!(cs.iter().any(|c| c == "OPT0115"), "{cs:?}");
    assert!(cs.iter().any(|c| c == "OPT0113"), "{cs:?}");
}

/// Only a stage the repair leaves alone violates: the endpoint is given up for want of a move
/// (`OPT0115`), the worst-slack phase ends (`OPT0113`), the total phase has no move (`OPT0112`)
/// and the command stops without a gain; the design is not changed.
#[test]
fn a_design_with_no_move_left_stops_with_the_note() {
    let (out, cs) = stopped(&stuck(120, 0), &[]);
    // One note per endpoint given up, then the end of the phase and the total phase.
    let tail: Vec<&str> = cs.iter().rev().take(2).map(String::as_str).collect();
    assert_eq!(tail, ["OPT0112", "OPT0113"], "{cs:?}");
    assert!(
        cs.len() >= 3 && cs[..cs.len() - 2].iter().all(|c| c == "OPT0115"),
        "{cs:?}"
    );
    assert_eq!(out["stop"], "no_gain", "{out}");
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert_eq!(out["upsized"], 0, "{out}");
    assert_eq!(out["end"], out["start"], "{out}");
    assert!(
        out["left_out"]["sequential"].as_u64().unwrap() >= 1,
        "{out}"
    );
}

/// The chains design at the utilisation `util`, with `legalize_changed` and the bound `bound`.
fn bounded(
    util: f64,
    bound: f64,
    threads: usize,
) -> (
    Value,
    Vec<String>,
    std::collections::BTreeMap<String, Vec<String>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, util);
    // The bound is on the moves of resized cells: no split.
    knob(
        &mut c,
        "opt.repair_timing.split_load",
        KnobValue::Bool(false),
    );
    knob(
        &mut c,
        "opt.repair_timing.max_move_um",
        KnobValue::Float(bound),
    );
    let (out, _, diags, _) = said(&reg, &mut c, threads, json!({"legalize_changed": true}));
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
    (out, diags, text(&c.db.snapshot().design))
}

/// In packed rows the placement of the resized cells moves their neighbours to make room, writes
/// those moves too and ends legal.
#[test]
fn a_resize_in_a_packed_row_moves_the_neighbours_and_ends_legal() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.7);
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
    let before = positions(&c);
    let out = run(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    let n = out["legalized"]["neighbours_moved"].as_u64().unwrap();
    assert!(n >= 1, "{out}");
    // Every neighbour that moved is written: the database differs from the start in at least
    // the changed cells and the neighbours.
    let after = positions(&c);
    let moved = before
        .iter()
        .filter(|(k, v)| after.get(*k) != Some(*v))
        .count() as u64;
    assert!(moved >= n, "{moved} {n} {out}");
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}

/// The library area of all leaf instances in um^2.
fn total_area(c: &Ctx) -> f64 {
    let snap = c.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i))
        .filter_map(|i| match *d.insts.master.get(i.raw()) {
            MasterRef::LibCell(m) => libs.master(m).area_um2,
            MasterRef::Module(_) => None,
        })
        .sum()
}

/// A pass whose placement moves a resized cell farther than `max_move_um` is undone (`OPT0118`);
/// the other passes stay, the counts and the area are those of the resizes that stay, and the
/// placement is legal.
#[test]
fn a_pass_that_moves_a_resized_cell_too_far_is_undone() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.5);
    let area_before = total_area(&c);
    knob(
        &mut c,
        "opt.repair_timing.max_move_um",
        KnobValue::Float(2.0),
    );
    let (out, _, diags, _) = said(&reg, &mut c, 1, json!({"legalize_changed": true}));
    let far: Vec<&String> = diags.iter().filter(|d| d.starts_with("OPT0118")).collect();
    assert!(!far.is_empty(), "{diags:?}");
    assert!(
        out["reverted"].as_u64().unwrap() >= far.len() as u64,
        "{out}"
    );
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["undone"], false, "{out}");
    let delta = total_area(&c) - area_before;
    assert!(
        (f(&out["area_delta_um2"]) - delta).abs() < 1e-6,
        "{out} {delta}"
    );
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}

/// A bound that every move fits changes nothing against no bound, and 0 is off.
#[test]
fn a_bound_that_every_move_fits_is_the_same_as_no_bound() {
    let (out, diags, _) = bounded(0.5, 1.0e6, 1);
    assert_eq!(out["reverted"], 0, "{out}");
    let (off, _, _) = bounded(0.5, 0.0, 1);
    assert_eq!(off, out);
    assert!(
        out["legalized"]["max_move_dbu"].as_i64().unwrap() > 0,
        "{out}"
    );
    assert!(diags.iter().all(|d| !d.starts_with("OPT0118")), "{diags:?}");
}

/// A bound of 1 dbu undoes every pass whose placement moves a resized cell: in the end no
/// resized cell has moved.
#[test]
fn a_tiny_bound_keeps_no_pass_that_moves_a_resized_cell() {
    let (out, diags, _) = bounded(0.5, 0.001, 1);
    assert!(out["reverted"].as_u64().unwrap() >= 1, "{out}");
    // A cell resized by an earlier pass can move as a neighbour of a later one (the bound is on
    // the cells of a pass), so a run with several cycles can end with a moved cell; against a run
    // that every move fits, fewer cells move.
    let (free, _, _) = bounded(0.5, 1.0e6, 1);
    assert!(
        out["legalized"]["moved"].as_u64() < free["legalized"]["moved"].as_u64(),
        "{out} {free}"
    );
    assert!(diags.iter().any(|d| d.starts_with("OPT0118")), "{diags:?}");
}

#[test]
fn the_undone_passes_are_the_same_at_1_and_8_threads() {
    let (a, da, ta) = bounded(0.5, 2.0, 1);
    let (b, db, tb) = bounded(0.5, 2.0, 8);
    assert_eq!(a, b);
    // The file name of the constraints is in a timer note.
    let opt = |d: Vec<String>| -> Vec<String> {
        d.into_iter().filter(|x| x.starts_with("OPT")).collect()
    };
    assert_eq!(opt(da), opt(db));
    assert_eq!(ta, tb);
}

/// The place of every placed leaf instance by name.
fn positions(c: &Ctx) -> std::collections::BTreeMap<String, (i32, i32)> {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .map(InstId::new)
        .filter(|&i| d.insts.is_alive(i))
        .map(|i| {
            (
                d.name(*d.insts.name.get(i.raw())).to_owned(),
                (*d.insts.x.get(i.raw()), *d.insts.y.get(i.raw())),
            )
        })
        .collect()
}

/// Two loaded `buf_1` drivers `d1` and `d2` behind inputs `a1` and `a2` (`n` flops each) and a
/// light `d3` behind `a3` (two flops).
fn hold_design(n: usize) -> String {
    let mut v = String::from(
        "module top (input clk, input a1, input a2, input a3, output z);\n  assign z = 1'b0;\n",
    );
    for (k, (a, m)) in [("a1", n), ("a2", n), ("a3", 2)].iter().enumerate() {
        let k = k + 1;
        writeln!(v, "  wire w{k};\n  {BUF} d{k} (.A({a}), .X(w{k}));").unwrap();
        for i in 0..*m {
            writeln!(
                v,
                "  wire q{k}_{i};\n  {DFF} f{k}_{i} (.CLK(clk), .D(w{k}), .Q(q{k}_{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

/// The constraints of `hold_design`: `a1` is the worst setup path with a large hold margin, `a2`
/// a less bad one whose hold slack is `min2` ns below the margin of `a1`'s, `a3` violates hold
/// from the start and has no setup problem.
fn hold_sdc(min2: f64, min3: f64) -> String {
    format!(
        "create_clock -name clk -period 1.0 [get_ports clk]\n\
         set_input_transition 0.02 [get_ports a*]\n\
         set_input_delay -max 0.9 -clock clk [get_ports a1]\n\
         set_input_delay -min 1.5 -clock clk [get_ports a1]\n\
         set_input_delay -max 0.8 -clock clk [get_ports a2]\n\
         set_input_delay -min {min2} -clock clk [get_ports a2]\n\
         set_input_delay -max 0.0 -clock clk [get_ports a3]\n\
         set_input_delay -min {min3} -clock clk [get_ports a3]\n\
         set_output_delay 0.1 -clock clk [get_ports z]\n"
    )
}

/// The run of `hold_design` with `a2` at the hold margin where its third round pushes the
/// hold slack of its flops below zero, and `a3` violating hold from the start.
fn hold_run(
    threads: usize,
) -> (
    Value,
    Vec<String>,
    std::collections::BTreeMap<String, Vec<String>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &hold_design(60), &hold_sdc(-0.3, -2.0), true);
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    knob(
        &mut c,
        "run.threads",
        KnobValue::Int(i64::try_from(threads).unwrap()),
    );
    let out = run(&reg, &mut c, threads, json!({}));
    let cs = codes(&mut c);
    (out, cs, text(&c.db.snapshot().design))
}

/// A round that pushes the hold slack of 60 endpoints below zero is undone, with its endpoints
/// in its row, and the rounds before it stay. The hold violation of `a3` is there from the start,
/// does not change and never blocks a round.
#[test]
fn only_the_round_that_harms_hold_endpoints_is_undone() {
    let (out, cs, _) = hold_run(1);
    assert!(f(&out["start"]["hold_wns_ps"]) < -1000.0, "{out}");
    let rounds = out["rounds"].as_array().unwrap();
    assert_eq!(
        out["kept_rounds"].as_u64().unwrap() as usize,
        rounds.iter().filter(|r| r["kept"] == true).count(),
        "{out}"
    );
    for r in rounds.iter().filter(|r| r["kept"] == true) {
        assert_eq!(r["hold_endpoints"], 0, "{out}");
        assert!(r["hold_worst_ps"].is_null(), "{out}");
    }
    let bad = rounds
        .iter()
        .find(|r| r["hold_endpoints"].as_u64() > Some(0))
        .unwrap();
    assert_eq!(bad["kept"], false, "{out}");
    assert_eq!(bad["hold_endpoints"], 60, "{out}");
    assert!(f(&bad["hold_worst_ps"]) < 0.0, "{out}");
    // The hold figure of the violation at the start is the same at the end.
    assert_eq!(
        out["end"]["hold_wns_ps"], out["start"]["hold_wns_ps"],
        "{out}"
    );
    let last_kept = rounds.iter().rfind(|r| r["kept"] == true).unwrap();
    assert_eq!(out["end"], last_kept["after"], "{out}");
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    assert!(cs.contains(&"OPT0058".to_owned()), "{cs:?}");
    assert!(!cs.contains(&"OPT0047".to_owned()), "{cs:?}");
}

/// The result, with the harmed endpoints, is the same at 1 and 8 threads.
#[test]
fn the_hold_judgement_is_the_same_at_1_and_8_threads() {
    let a = hold_run(1);
    let b = hold_run(8);
    assert_eq!(a, b);
}

/// A flop `fs` drives `w1`, which has `d` (a `buf_1` that drives `n` flops through `w2`) and `k`
/// flops `v<i>` on it. Making `d` stronger loads `fs` a little more (the `v` flops get later: their
/// hold slack improves) and speeds up the `f` flops behind `d` (their hold slack falls).
fn shared_design(n: usize, k: usize) -> String {
    let mut v = String::from("module top (input clk, input a1, output z);\n  assign z = 1'b0;\n");
    writeln!(
        v,
        "  wire w1, w2;\n  {DFF} fs (.CLK(clk), .D(a1), .Q(w1));\n  sky130_fd_sc_hd__buf_2 d (.A(w1), .X(w2));"
    )
    .unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w2), .Q(q{i}));"
        )
        .unwrap();
    }
    for i in 0..k {
        writeln!(
            v,
            "  wire r{i};\n  {DFF} v{i} (.CLK(clk), .D(w1), .Q(r{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The constraints of `shared_design` with a hold uncertainty of `hold` ns.
fn shared_sdc(hold: f64) -> String {
    format!(
        "create_clock -name clk -period 1.0 [get_ports clk]\n\
         set_input_transition 0.02 [get_ports a1]\n\
         set_input_delay -max 0.1 -clock clk [get_ports a1]\n\
         set_input_delay -min 1.0 -clock clk [get_ports a1]\n\
         set_clock_uncertainty -hold {hold} [get_clocks clk]\n\
         set_output_delay 0.1 -clock clk [get_ports z]\n"
    )
}

/// A round that improves the hold worst slack and the hold total negative slack (the violations on
/// `w1` get later) but pushes 60 endpoints that had slack below zero by less than a picosecond is
/// undone: only the per-endpoint rule sees it, the figures of the design are better.
#[test]
fn a_round_that_improves_the_hold_figures_but_harms_an_endpoint_is_undone() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &shared_design(60, 40), &shared_sdc(0.957), true);
    resizes_only(&mut c);
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    assert_eq!(cell(&c, "d"), "sky130_fd_sc_hd__buf_2");
    let out = run(&reg, &mut c, 1, json!({}));
    let cs = codes(&mut c);
    let r = &out["rounds"][0];
    // The hold figures of the whole design are better after the round ...
    assert!(
        f(&r["after"]["hold_wns_ps"]) > f(&r["before"]["hold_wns_ps"]),
        "{out}"
    );
    assert!(
        f(&r["after"]["hold_tns_ps"]) > f(&r["before"]["hold_tns_ps"]),
        "{out}"
    );
    assert!(
        f(&r["after"]["setup_wns_ps"]) > f(&r["before"]["setup_wns_ps"]),
        "{out}"
    );
    // ... but the round is undone for the endpoints it pushed below zero.
    assert_eq!(r["kept"], false, "{out}");
    assert_eq!(r["hold_endpoints"], 60, "{out}");
    assert!(
        f(&r["hold_worst_ps"]) < 0.0 && f(&r["hold_worst_ps"]) > -1.0,
        "{out}"
    );
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert_eq!(out["end"], out["start"], "{out}");
    assert_eq!(cell(&c, "d"), "sky130_fd_sc_hd__buf_2");
    assert!(cs.contains(&"OPT0058".to_owned()), "{cs:?}");
}

/// The passes of a run in packed rows with a heavy wire RC, where the placement of each pass
/// moves cells and changes the figures, and passes are put back with the best state of their
/// endpoint.
const PLACED_PASSES: i64 = 9;

/// The chains design in packed rows with a heavy wire RC, so that the placement of the cells the
/// passes resized matters for the figures: `rounds` limits the passes (0: the knob default).
fn prefix_run(
    rounds: i64,
    threads: usize,
) -> (
    Value,
    Vec<String>,
    std::collections::BTreeMap<String, Vec<String>>,
    std::collections::BTreeMap<String, (i32, i32)>,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.85);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
    if rounds > 0 {
        knob(&mut c, "opt.repair_timing.passes", KnobValue::Int(rounds));
    }
    let (out, _, diags, _) = said(&reg, &mut c, threads, json!({"legalize_changed": true}));
    let diags: Vec<String> = diags.into_iter().filter(|d| d.starts_with("OPT")).collect();
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
    (out, diags, text(&c.db.snapshot().design), positions(&c))
}

/// Every pass places its cells and the design is legal after the command: the state at the end
/// is the one the rows show last, and the passes are the same at 1 and 8 threads.
#[test]
fn the_passes_and_their_placement_are_the_same_at_1_and_8_threads() {
    let a = prefix_run(PLACED_PASSES, 1);
    assert!(a.0["placements_tried"].as_u64().unwrap() >= 1, "{}", a.0);
    assert_eq!(a, prefix_run(PLACED_PASSES, 8));
}

/// The design is not legal at the start: the note `OPT0119` says so once, and each pass places
/// its cells on free sites with no other cell moving.
#[test]
fn a_design_not_legal_at_the_start_moves_no_other_cell() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), false, 0.5);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.4));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.4));
    let (out, _, diags, _) = said(&reg, &mut c, 1, json!({"legalize_changed": true}));
    let notes = diags.iter().filter(|d| d.starts_with("OPT0119")).count();
    assert_eq!(notes, 1, "{diags:?}");
    assert!(out["kept_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["legalized"]["neighbours_moved"], 0, "{out}");
}

/// A launch flop `fa` drives pin A of the weak `x` (`nand2_1`, on the critical path to `n`
/// flops) and `side` drives pin B: a `buf_1` `u` (a cell) or the input port `b`.
fn side_design(n: usize, port: bool) -> String {
    let mut v = String::from("module top (input clk, input a, input b, output z);\n");
    v.push_str("  assign z = 1'b0;\n  wire qa, s, y;\n");
    writeln!(v, "  {DFF} fa (.CLK(clk), .D(a), .Q(qa));").unwrap();
    if port {
        writeln!(v, "  {NAND} x (.A(qa), .B(b), .Y(y));").unwrap();
    } else {
        writeln!(v, "  {BUF} u (.A(b), .X(s));").unwrap();
        writeln!(v, "  {NAND} x (.A(qa), .B(s), .Y(y));").unwrap();
    }
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} g{i} (.CLK(clk), .D(y), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// The repair of the weak `x` of `side_design` with the capacitance limit `limit_pf` on its side
/// net (the driver `u/X` or the port `b`); `None` is no limit but the library's.
fn side_run(port: bool, limit_pf: Option<f64>) -> (String, Value) {
    let dir = tempfile::tempdir().unwrap();
    let extra = match (limit_pf, port) {
        (None, _) => String::new(),
        (Some(l), true) => format!("set_max_capacitance {l} [get_ports b]\n"),
        (Some(l), false) => format!("set_max_capacitance {l} [get_pins u/X]\n"),
    };
    let extra = format!("set_input_delay 0.1 -clock clk [get_ports b]\n{extra}");
    let (reg, mut c) = start_v(dir.path(), &side_design(8, port), &sdc(0.3, &extra), true);
    let out = run(&reg, &mut c, 1, json!({}));
    (cell(&c, "x"), out)
}

/// A larger NAND would put 4.4 fF on pin B against the 5 fF limit of the net (4.5 at the share
/// of 0.9, with its wire): the net in front of a side pin is held to its limits, whether a cell or
/// an input port drives it.
#[test]
fn a_resize_does_not_overload_the_net_of_its_side_input() {
    for port in [false, true] {
        let (free, out) = side_run(port, None);
        assert_ne!(
            free, NAND,
            "port {port}: without the limit the weak NAND grows: {out}"
        );
        let (held, out) = side_run(port, Some(0.005));
        assert_eq!(
            held, NAND,
            "port {port}: the side net is near its limit: {out}"
        );
        assert_eq!(out["upsized"], 0, "port {port}: {out}");
    }
}

const BUF16: &str = "sky130_fd_sc_hd__buf_16";
const INV1: &str = "sky130_fd_sc_hd__inv_1";
const INV16: &str = "sky130_fd_sc_hd__inv_16";
const NAND4: &str = "sky130_fd_sc_hd__nand2_4";
const NOR4: &str = "sky130_fd_sc_hd__nor2_4";

/// The name of the net on pin `pin` of the instance `name`.
fn pin_net(ctx: &Ctx, name: &str, pin_name: &str) -> String {
    let snap = ctx.db.snapshot();
    let design = &snap.design;
    let owner = inst(design, name);
    let pin = design
        .pins_of(owner)
        .iter()
        .copied()
        .find(|&p| design.name(*design.pins.port.get(p.raw())) == pin_name)
        .unwrap();
    let net = design.pins.net.get(pin.raw()).unwrap();
    design.name(*design.nets.name.get(net.raw())).to_owned()
}

/// The number of live instances.
fn live_insts(c: &Ctx) -> usize {
    let snap = c.db.snapshot();
    let d = &snap.design;
    (0..d.insts.len())
        .filter(|&i| d.insts.is_alive(InstId::new(i)))
        .count()
}

/// `d` (the largest `buf_16`) drives `n` flops, which have slack, and the first of `k` inverters
/// that ends at a flop, which has not. Every identifier starts with `p`.
fn split_body(p: &str, n: usize, k: usize) -> String {
    let mut v = format!("  wire {p}w;\n  {BUF16} {p}d (.A(a), .X({p}w));\n");
    for i in 0..n {
        writeln!(
            v,
            "  wire {p}q{i};\n  {DFF} {p}f{i} (.CLK(clk), .D({p}w), .Q({p}q{i}));"
        )
        .unwrap();
    }
    let mut prev = format!("{p}w");
    for j in 0..k {
        writeln!(
            v,
            "  wire {p}c{j};\n  {INV1} {p}i{j} (.A({prev}), .Y({p}c{j}));"
        )
        .unwrap();
        prev = format!("{p}c{j}");
    }
    writeln!(
        v,
        "  wire {p}qc;\n  {DFF} {p}fc (.CLK(clk), .D({prev}), .Q({p}qc));"
    )
    .unwrap();
    v
}

/// A late signal (`a` through `k` inverters of the largest size) and an early one (`b`) meet at
/// `x` (a cell of the largest size), which drives `n` flops. `late_on_a` puts the late signal on
/// pin `A`, else on `B`. Every identifier starts with `p`.
fn swap_body(p: &str, cell: &str, k: usize, n: usize, late_on_a: bool) -> String {
    let mut v = format!("  wire {p}y;\n");
    let mut prev = String::from("a");
    for j in 0..k {
        writeln!(
            v,
            "  wire {p}c{j};\n  {INV16} {p}i{j} (.A({prev}), .Y({p}c{j}));"
        )
        .unwrap();
        prev = format!("{p}c{j}");
    }
    let (pa, pb) = if late_on_a {
        (prev.as_str(), "b")
    } else {
        ("b", prev.as_str())
    };
    writeln!(v, "  {cell} {p}x (.A({pa}), .B({pb}), .Y({p}y));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire {p}q{i};\n  {DFF} {p}f{i} (.CLK(clk), .D({p}y), .Q({p}q{i}));"
        )
        .unwrap();
    }
    v
}

/// The flop `fs` drives `n` flops and is on the violating paths. Every identifier starts with `p`.
fn flop_body(p: &str, n: usize) -> String {
    let mut v = format!("  wire {p}ws;\n  {DFF} {p}fs (.CLK(clk), .D(a), .Q({p}ws));\n");
    for i in 0..n {
        writeln!(
            v,
            "  wire {p}r{i};\n  {DFF} {p}g{i} (.CLK(clk), .D({p}ws), .Q({p}r{i}));"
        )
        .unwrap();
    }
    v
}

fn module_of(body: &str) -> String {
    format!(
        "module top (input clk, input a, input b, output z);\n  assign z = 1'b0;\n{body}endmodule\n"
    )
}

/// Two inputs: `a` arrives late, `b` at 0.
fn sdc2(period: f64) -> String {
    format!(
        "create_clock -name clk -period {period} [get_ports clk]\n\
         set_input_delay 1 -clock clk [get_ports a]\n\
         set_input_delay 0 -clock clk [get_ports b]\n\
         set_input_transition 0.02 [get_ports {{a b}}]\n\
         set_output_delay 0.1 -clock clk [get_ports z]\n"
    )
}

/// The driver `d` is the largest size, the chain after it is slow and its flops are far from
/// critical: a pass moves the 40 flops behind one new buffer, and the stage of the driver then
/// has two sinks. With the knob off nothing is added and the worst slack stays worse.
/// The mutation that leaves the last moved sink on the old net (`split_plan`) fails the check
/// of `f39`.
#[test]
fn split_load_moves_the_sinks_with_slack_behind_a_buffer() {
    let run_with = |split: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(
            dir.path(),
            &module_of(&split_body("", 40, 10)),
            &sdc2(0.3),
            true,
        );
        knob(
            &mut c,
            "opt.repair_timing.split_load",
            KnobValue::Bool(split),
        );
        let before = live_insts(&c);
        let out = run(&reg, &mut c, 1, json!({}));
        (out, c, before)
    };
    let (out, c, before) = run_with(true);
    assert!(out["split_loads"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(
        live_insts(&c),
        before + usize::try_from(out["split_loads"].as_u64().unwrap()).unwrap(),
        "{out}"
    );
    // The flops with slack share one net that the driver does not drive any more: its sinks are
    // the chain and the new buffer.
    let moved = pin_net(&c, "f0", "D");
    assert_ne!(moved, "w", "{out}");
    for i in 1..40 {
        assert_eq!(pin_net(&c, &format!("f{i}"), "D"), moved, "f{i}: {out}");
    }
    assert_eq!(pin_net(&c, "i0", "A"), "w");
    assert_eq!(pin_net(&c, "fc", "D"), "c9");
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    let (off, c_off, before_off) = run_with(false);
    assert_eq!(off["split_loads"], 0, "{off}");
    assert_eq!(live_insts(&c_off), before_off);
    assert_eq!(pin_net(&c_off, "f0", "D"), "w");
    // The split is what gains: without it the worst slack ends worse.
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&off["end"]["setup_wns_ps"]),
        "{out} {off}"
    );
}

/// `split_body` with a chain of the largest inverters.
fn split_only_body(n: usize, k: usize) -> String {
    split_body("", n, k).replace(INV1, INV16)
}

/// A run of the split design with `legalize_changed` at `threads` threads in rows at the
/// utilisation 0.7, pin swaps off and only the largest inverter and buffer usable, so that a
/// split is the one move; `hold` adds a hold uncertainty in ns. Returns the output, the
/// netlist, the `OPT` codes with their messages, the places, the live instances before and
/// after, and whether `place.check` found the end legal.
fn split_placed(
    threads: usize,
    hold: Option<f64>,
) -> (
    Value,
    std::collections::BTreeMap<String, Vec<String>>,
    Vec<String>,
    std::collections::BTreeMap<String, (i32, i32)>,
    usize,
    usize,
    bool,
) {
    let dir = tempfile::tempdir().unwrap();
    let mut s = sdc2(0.3);
    if let Some(h) = hold {
        writeln!(s, "set_clock_uncertainty -hold {h} [get_clocks clk]").unwrap();
    }
    let (reg, mut c) = start_u(
        dir.path(),
        &module_of(&split_only_body(40, 10)),
        &s,
        true,
        0.7,
    );
    knob(
        &mut c,
        "opt.repair_timing.swap_pins",
        KnobValue::Bool(false),
    );
    // Only the largest inverter and buffer are usable: no stage can be resized, so every move
    // is a split.
    knob(
        &mut c,
        "synth.dont_use",
        KnobValue::List(
            [
                "*__inv_1",
                "*__inv_2",
                "*__inv_4",
                "*__inv_6",
                "*__inv_8",
                "*__inv_12",
                "*__buf_1",
                "*__buf_2",
                "*__buf_4",
                "*__buf_6",
                "*__buf_8",
                "*__buf_12",
                "*clkinv*",
                "*clkbuf*",
                "*bufinv*",
                "*bufbuf*",
                "*dly*",
                "*lpflow*",
            ]
            .map(str::to_owned)
            .to_vec(),
        ),
    );
    let before = live_insts(&c);
    let (out, text, diags, _) = said(&reg, &mut c, threads, json!({"legalize_changed": true}));
    let after = live_insts(&c);
    let legal = call(&reg, &mut c, "place.check", json!({"require": "legal"})).is_ok();
    let opt = diags.into_iter().filter(|d| d.starts_with("OPT")).collect();
    (out, text, opt, positions(&c), before, after, legal)
}

/// With `legalize_changed` a split runs too: its buffer joins the placement model of the passes
/// and is placed with the cells of its pass, so the pass is judged on the placed buffer, the end
/// is legal with the buffer on a free site, and the self-check of the model against the design
/// after the passes (`OPT0117`) holds. The result is the same at 1 and 8 threads. A mutation that
/// leaves the buffers out of the cells a pass places fails the self-check (the buffer stays on
/// the place of the split, over its neighbours).
#[test]
fn a_split_in_a_placed_step_places_its_buffer_legal() {
    let (out, text, diags, places, before, after, legal) = split_placed(1, None);
    let splits = out["split_loads"].as_u64().unwrap();
    assert!(splits >= 1, "{out}");
    assert_eq!(after, before + usize::try_from(splits).unwrap(), "{out}");
    assert!(legal, "{out} {diags:?}");
    assert!(
        !diags
            .iter()
            .any(|d| d.starts_with("OPT0117") || d.starts_with("OPT0056")),
        "{diags:?}"
    );
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    // The pass placed the buffer: it is among the placed cells of the kept passes.
    assert!(
        out["legalized"]["cells"].as_u64().unwrap() >= splits,
        "{out}"
    );
    let (out8, text8, diags8, places8, _, after8, _) = split_placed(8, None);
    assert_eq!(out, out8);
    assert_eq!(text, text8);
    assert_eq!(diags, diags8);
    assert_eq!(places, places8);
    assert_eq!(after, after8);
}

/// A pass whose split harms a hold endpoint (the chain after the driver gets faster when the
/// flops leave its net, and every endpoint is below zero hold slack by the uncertainty) is
/// undone: the buffer leaves the netlist and the placement model, the command ends with the
/// model equal to the design (`OPT0117` holds) and legal, and no buffer is left. A mutation that
/// keeps the object of an undone buffer in the model fails the self-check of the command.
#[test]
fn an_undone_split_takes_its_buffer_out_of_the_model_and_the_netlist() {
    let (out, _, diags, _, before, after, legal) = split_placed(1, Some(3.0));
    // A pass with no resize (a split, as pin swaps are off) was undone for hold.
    assert!(
        diags
            .iter()
            .any(|d| d.starts_with("OPT0058") && d.contains("with 0 moves")),
        "{diags:?}"
    );
    assert_eq!(out["split_loads"], 0, "{out}");
    assert_eq!(after, before, "{out}");
    assert!(legal, "{out}");
    assert!(!diags.iter().any(|d| d.starts_with("OPT0117")), "{diags:?}");
}

/// The late signal sits on the slow pin of the cell and the pass trades the two nets, so that it
/// goes through the fast pin. Which pin is fast depends on the cell: `B` of a NAND is slow, `A`
/// of a NOR is. With the late signal on the fast pin nothing is traded. Everything else is the
/// largest size, so the swap is the only move of the first cycle; the edit passes the independent check of the
/// swap (`opt.repair_timing` runs `verify` on every edit).
#[test]
fn a_pin_swap_moves_the_path_to_the_faster_pin() {
    // (cell, late signal on A, swaps, the pin the late signal ends on)
    for (cell, late_on_a, swaps, fast) in [
        (NAND4, false, 1, "A"),
        (NAND4, true, 0, "A"),
        (NOR4, true, 1, "B"),
        (NOR4, false, 0, "B"),
    ] {
        let run_with = |swap: bool| {
            let dir = tempfile::tempdir().unwrap();
            let (reg, mut c) = start_v(
                dir.path(),
                &module_of(&swap_body("", cell, 6, 4, late_on_a)),
                &sdc2(0.5),
                true,
            );
            knob(&mut c, "opt.repair_timing.swap_pins", KnobValue::Bool(swap));
            let out = run(&reg, &mut c, 1, json!({}));
            (out, c)
        };
        let (out, c) = run_with(true);
        let (off, _) = run_with(false);
        assert_eq!(out["swapped_pins"], swaps, "{cell} {late_on_a}: {out}");
        assert_eq!(off["swapped_pins"], 0, "{off}");
        // The swap pays: the run with it ends no worse (a later cycle may resize too).
        assert!(
            f(&out["end"]["setup_wns_ps"]) >= f(&off["end"]["setup_wns_ps"]),
            "{out} {off}"
        );
        assert_eq!(pin_net(&c, "x", fast), "c5", "{cell} {late_on_a}");
        if swaps == 1 {
            assert!(
                f(&out["end"]["setup_wns_ps"]) > f(&off["end"]["setup_wns_ps"]) + 1.0,
                "{out} {off}"
            );
        } else {
            assert_eq!(out["end"], off["end"], "{out} {off}");
        }
    }
}

/// The flop `fs` drives 120 flops and is on the violating paths. With `size_sequential` (the
/// default) it gets a larger cell and the worst slack improves; with it off the flop keeps its
/// cell and the stage is counted as left out.
#[test]
fn a_flop_driver_is_resized_with_size_sequential() {
    let run_with = |on: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(
            dir.path(),
            &module_of(&flop_body("", 120)),
            &sdc2(0.5),
            true,
        );
        knob(
            &mut c,
            "opt.repair_timing.size_sequential",
            KnobValue::Bool(on),
        );
        let out = run(&reg, &mut c, 1, json!({}));
        (out, c)
    };
    let (out, c) = run_with(true);
    assert_ne!(cell(&c, "fs"), DFF, "{out}");
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
    let (off, c_off) = run_with(false);
    assert_eq!(cell(&c_off, "fs"), DFF, "{off}");
    assert_eq!(off["upsized"], 0, "{off}");
    assert!(
        off["left_out"]["sequential"].as_u64().unwrap() >= 1,
        "{off}"
    );
}

/// A design with every kind of move: a split, a pin swap, the resize of a flop and resizes of
/// gates. At 1, 8 and 16 threads the output, the netlist, the diagnostics and the metrics are
/// equal, and each kind of move was made.
#[test]
fn the_passes_are_the_same_at_1_and_8_threads_with_all_moves() {
    let body = format!(
        "{}{}{}",
        split_body("sp_", 40, 10),
        swap_body("sw_", NAND4, 6, 4, false),
        flop_body("st_", 60)
    );
    let mut runs: Vec<Said> = Vec::new();
    for threads in [1_usize, 8, 16] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(dir.path(), &module_of(&body), &sdc2(0.4), true);
        knob(
            &mut c,
            "run.threads",
            KnobValue::Int(i64::try_from(threads).unwrap()),
        );
        // The budget of the worst-slack phase is spent on the first path otherwise.
        knob(
            &mut c,
            "opt.repair_timing.stage_budget",
            KnobValue::Int(1000),
        );
        for k in ["swap_pins", "size_sequential"] {
            knob(
                &mut c,
                &format!("opt.repair_timing.{k}"),
                KnobValue::Bool(true),
            );
        }
        let mut r = said(&reg, &mut c, threads, json!({}));
        let d = dir.path().display().to_string();
        for m in &mut r.2 {
            *m = m.replace(&d, "<dir>");
        }
        runs.push(r);
    }
    let out = &runs[0].0;
    assert!(out["split_loads"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["swapped_pins"].as_u64().unwrap() >= 1, "{out}");
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    for r in &runs[1..] {
        assert_eq!(runs[0].0, r.0, "output");
        assert_eq!(runs[0].1, r.1, "netlist");
        assert_eq!(runs[0].2, r.2, "diagnostics");
        assert_eq!(runs[0].3, r.3, "metrics");
    }
}

/// The passes keep the endpoint of the worst-slack phase, the endpoints it gave up and the hold
/// endpoints by a key that survives a renumbering of the graph, not by the index of the endpoint.
/// With `timing.overflow_rebuild` and `timing.level_spare` 0 every pass that adds a buffer (a split) renumbers the graph in
/// place and the endpoint indices move; the passes, the output and the netlist are the same as
/// without it. The mutation that keys them by the index changes them.
#[test]
fn a_renumbering_of_the_graph_changes_no_pass() {
    let body = format!("{}{}", split_body("sp_", 40, 10), split_body("sq_", 30, 6));
    let run_with = |overflow: Option<f64>| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(dir.path(), &module_of(&body), &sdc2(0.3), true);
        knob(
            &mut c,
            "opt.repair_timing.stage_budget",
            KnobValue::Int(1000),
        );
        if let Some(o) = overflow {
            knob(&mut c, "timing.overflow_rebuild", KnobValue::Float(o));
            knob(&mut c, "timing.level_spare", KnobValue::Float(0.0));
        }
        let mut r = said(&reg, &mut c, 1, json!({}));
        let d = dir.path().display().to_string();
        for m in &mut r.2 {
            *m = m.replace(&d, "<dir>");
        }
        r
    };
    let plain = run_with(None);
    let every = run_with(Some(0.0));
    assert!(plain.0["split_loads"].as_u64().unwrap() >= 2, "{}", plain.0);
    let renumbers = |r: &Said| {
        r.3.iter()
            .filter(|m| m.1.starts_with("opt.repair_timing.") && m.1.ends_with(".renumbers"))
            .map(|m| f64::from_bits(m.2))
            .sum::<f64>()
    };
    assert!(renumbers(&every) >= 1.0, "no renumbering");
    assert_eq!(plain.0, every.0, "output");
    assert_eq!(plain.1, every.1, "netlist");
    assert_eq!(plain.2, every.2, "diagnostics");
}

/// The hierarchy index is built again only after the undo of a commit that added a buffer or
/// moved a pin: a later undo of a resize keeps it.
#[test]
fn the_undo_of_a_resize_keeps_the_hierarchy_index_after_a_split() {
    let body = format!(
        "{}{}",
        split_body("sp_", 40, 10),
        swap_body("sw_", NAND4, 6, 4, false)
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &module_of(&body), &sdc2(0.4), true);
    knob(
        &mut c,
        "opt.repair_timing.stage_budget",
        KnobValue::Int(1000),
    );
    let r = said(&reg, &mut c, 1, json!({}));
    let builds: f64 =
        r.3.iter()
            .filter(|m| m.1 == "opt.repair_timing.hier.builds")
            .map(|m| f64::from_bits(m.2))
            .sum();
    let undone = r.0["undone_rounds"].as_u64().unwrap();
    assert!(r.0["split_loads"].as_u64().unwrap() >= 1, "{}", r.0);
    assert!(undone >= 2, "{}", r.0);
    assert_eq!(builds, 1.0, "{undone} undone rounds");
}

/// As `swap_body` with the late signal on pin `B`, but the early signal reaches pin `A` through a
/// weak buffer that drives `loads` more flop pins, so its slew at pin `A` is large while the late
/// signal reaches `B` with a sharp one. Every identifier starts with `p`.
fn swap_body_weak(p: &str, cell: &str, k: usize, n: usize, loads: usize) -> String {
    // `b` is the port of the early signal: take it through `wb`.
    let body = swap_body(p, cell, k, n, false).replace(
        &format!("{cell} {p}x (.A(b), .B("),
        &format!("{cell} {p}x (.A({p}wb), .B("),
    );
    let mut weak = format!("  wire {p}wb;\n  {BUF} {p}wbuf (.A(b), .X({p}wb));\n");
    for i in 0..loads {
        writeln!(
            weak,
            "  wire {p}wq{i};\n  {DFF} {p}wf{i} (.CLK(clk), .D({p}wb), .Q({p}wq{i}));"
        )
        .unwrap();
    }
    weak + &body
}

/// The two inputs of a gate have different slews (the early one is slow). Each arc is read at the
/// slew of the net it will be on: the late signal on the slow pin goes to the fast pin at its own
/// sharp slew and gains, where reading the fast pin at the slow slew of the other net shows no
/// gain. The mutation that reads every arc at the slew of its own pin today finds no gain and
/// leaves the pins.
#[test]
fn a_swap_reads_each_arc_at_the_slew_of_the_net_it_will_be_on() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(
        dir.path(),
        &module_of(&swap_body_weak("", NAND4, 6, 4, 150)),
        &sdc2(0.5),
        true,
    );
    knob(&mut c, "opt.repair_timing.swap_pins", KnobValue::Bool(true));
    let out = run(&reg, &mut c, 1, json!({}));
    assert_eq!(out["swapped_pins"], 1, "{out}");
}

/// A pin swap is kept in a step with `legalize_changed` (it moves no cell), and the wirelength of
/// the output is that of the nets as the swap left them: a new placement model of the design
/// gives the same.
#[test]
fn a_swap_with_legalize_changed_is_kept_and_the_wirelength_reads_the_new_nets() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(
        dir.path(),
        &module_of(&swap_body("", NAND4, 6, 4, false)),
        &sdc2(0.5),
        true,
    );
    let out = run(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert_eq!(out["swapped_pins"], 1, "{out}");
    assert_eq!(pin_net(&c, "x", "A"), "c5");
    let snap = c.db.snapshot();
    let (m, _) = sc_place::PlaceModel::build(&snap, &sc_kernel::Job::new(None)).unwrap();
    let wire = sc_place::hpwl(&m, &m.objs.at, &m.objs.orient).dbu();
    assert_eq!(f(&out["legalized"]["hpwl_dbu"]), wire, "{out}");
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}

/// A placement moves no pin: the hierarchy index of the command is built once and goes on over
/// the placement commits of the passes, their undo and the put backs.
#[test]
fn the_placement_of_the_passes_builds_no_hierarchy_index() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.85);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
    // A split moves pins (its undo needs a new index): resizes alone.
    knob(
        &mut c,
        "opt.repair_timing.split_load",
        KnobValue::Bool(false),
    );
    let (out, _, _, metrics) = said(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["placements_tried"].as_u64().unwrap() >= 2, "{out}");
    assert!(out["undone_rounds"].as_u64().unwrap() >= 1, "{out}");
    let builds: f64 = metrics
        .iter()
        .filter(|m| m.1 == "opt.repair_timing.hier.builds")
        .map(|m| f64::from_bits(m.2))
        .sum();
    assert_eq!(builds, 1.0, "{out}");
}

/// The run of `design(60, false)` at `period` ns, no wires, resizes only, with the setup margin
/// `margin` ps (the knob default when `None`).
fn margin_run(period: f64, margin: Option<f64>) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, period, "");
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    resizes_only(&mut c);
    if let Some(m) = margin {
        knob(
            &mut c,
            "opt.repair_timing.setup_margin",
            KnobValue::Float(m),
        );
    }
    run(&reg, &mut c, 1, json!({}))
}

/// The stop rule is the margin: a design whose worst slack is above zero and below the default
/// margin still has endpoints below the margin, so the repair goes on and raises them; with the
/// margin 0 it stops at once. The default is the p95 of the deviation of our timer from the
/// judge near zero slack (see the design page).
#[test]
fn the_repair_goes_on_after_the_worst_slack_reaches_zero_until_the_margin() {
    // A period with a worst slack of 5 ps: the slack is the period less a constant here.
    let met = margin_run(3.0, Some(0.0));
    let w0 = f(&met["start"]["setup_wns_ps"]);
    assert!(w0 > 100.0, "{met}");
    let period = 3.0 - (w0 - 5.0) / 1000.0;
    let zero = margin_run(period, Some(0.0));
    assert!(
        (f(&zero["start"]["setup_wns_ps"]) - 5.0).abs() < 0.5,
        "{zero}"
    );
    assert_eq!(zero["stop"], "clean", "{zero}");
    assert_eq!(zero["upsized"], 0, "{zero}");
    let dflt = margin_run(period, None);
    assert!(
        f(&dflt["end"]["setup_wns_ps"]) > f(&dflt["start"]["setup_wns_ps"]),
        "the repair raises the slack above zero: {dflt}"
    );
    assert!(dflt["upsized"].as_u64().unwrap() >= 1, "{dflt}");
}

/// The command ends at a fixed point: when a cycle (the worst-slack phase and the total phase)
/// gains, another one starts with the phase state made new (`OPT0120`), so a second run of the
/// command on its own result gains nothing. With `stage_budget` 1 the worst-slack phase of a
/// cycle ends at its budget with most endpoints untried, so the first cycle ends short of the
/// fixed point.
#[test]
fn a_cycle_that_gains_is_followed_by_another_until_one_gains_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, 0.85);
    resizes_only(&mut c);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
    knob(&mut c, "opt.repair_timing.stage_budget", KnobValue::Int(1));
    let first = run(&reg, &mut c, 1, json!({}));
    let cs = codes(&mut c);
    let restarts = cs.iter().filter(|c| *c == "OPT0120").count();
    assert!(
        restarts >= 1,
        "a cycle that gained starts another: {cs:?} {first}"
    );
    assert!(
        f(&first["end"]["setup_tns_ps"]) > f(&first["start"]["setup_tns_ps"]),
        "{first}"
    );
    let second = run(&reg, &mut c, 1, json!({}));
    assert_eq!(second["end"], second["start"], "{second}");
    assert_eq!(second["kept_rounds"], 0, "{second}");
    assert_eq!(codes(&mut c).iter().filter(|c| *c == "OPT0120").count(), 0);
}

/// What the analysis manager did with `name`, zero for a type it never saw.
fn analysis(c: &Ctx, name: &str) -> sc_kernel::Stats {
    c.env
        .analyses
        .stats()
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, s)| s)
        .unwrap_or_default()
}

/// The setup mode leases one timer, one hierarchy index and, with `legalize_changed`, one
/// placement model of the passes, builds each once however many passes it runs, and keeps the
/// timer and the index (not the placement model, which is the history of the command) after it.
#[test]
fn the_setup_mode_leases_each_analysis_once_and_keeps_the_timer_and_the_index() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    let out = run(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["placements_tried"].as_u64().unwrap() >= 1, "{out}");
    for name in ["step_timers", "hier_state", "pass_placer"] {
        let s = analysis(&c, name);
        assert_eq!(s.builds, 1, "{name}: {s:?}");
    }
    assert_eq!(c.env.analyses.held(), ["step_timers", "hier_state"]);
}

/// The hold mode leases its timer and index the same way.
#[test]
fn the_hold_mode_leases_its_timer_and_index_once() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    run(&reg, &mut c, 1, json!({"mode": "hold"}));
    for name in ["step_timers", "hier_state"] {
        let s = analysis(&c, name);
        assert_eq!(s.builds, 1, "{name}: {s:?}");
    }
    assert_eq!(analysis(&c, "pass_placer").builds, 0);
    assert_eq!(c.env.analyses.held(), ["step_timers", "hier_state"]);
}
