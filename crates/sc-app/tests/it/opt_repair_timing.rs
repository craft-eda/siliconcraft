//! The phases `setup` and `hold` of `optimize` on placed sky130 netlists (needs `SC_SKY130_HD`): the worst slack
//! improves by resizing the weak driver of a loaded net, a pin swap and a split are made where
//! they win, clock stages are never resized, each round is judged on the best state of the step
//! (kept, stayed on or taken back), and the result is the same at 1, 8 and 16 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::type_complexity,
    clippy::many_single_char_names,
    reason = "test code"
)]

use std::fmt::Write as _;
use std::path::Path;

use craft_api::knob::KnobValue;
use craft_core::id::InstId;
use craft_core::names::NameLookup;
use craft_db::view::{ViewOpts, view};
use craft_db::{Design, MasterRef};
use craft_kernel::Ctx;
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

/// The placed design.
pub(super) fn start(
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
    let (reg, mut c) = start_default(dir, v, s, legal, util);
    // The cases are about the search alone: the band sizing that runs before it by default,
    // the round of the joint sizing that follows it by default and the setup sizing that can
    // follow it are off.
    knob(&mut c, "opt.sizing.band", KnobValue::Bool(false));
    knob(&mut c, "opt.sizing.joint", KnobValue::Bool(false));
    knob(&mut c, "opt.sizing.enabled", KnobValue::Bool(false));
    (reg, c)
}

/// `start_u` with the setup sizing after the search on (`opt.sizing.enabled`) and the band
/// sizing before it and the round of the joint sizing after it off: the cases of the setup
/// sizing.
fn start_sized(
    dir: &Path,
    v: &str,
    s: &str,
    legal: bool,
    util: f64,
) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
    let (reg, mut c) = start_default(dir, v, s, legal, util);
    knob(&mut c, "opt.sizing.band", KnobValue::Bool(false));
    knob(&mut c, "opt.sizing.joint", KnobValue::Bool(false));
    knob(&mut c, "opt.sizing.enabled", KnobValue::Bool(true));
    (reg, c)
}

/// `start_u` with every knob of `optimize` at its default, the band sizing included.
fn start_default(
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
    // The cases test the other rules of the search on small designs whose endpoints lie far
    // above a stuck worst slack: the critical window is set wide, so the search works on them.
    knob(
        &mut c,
        "opt.repair_timing.crit_window_pct",
        KnobValue::Float(1.0e6),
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
    // The cases are pinned at the packed placement of the density 1.
    c.env.knobs.insert(
        "place.global.target_density".to_owned(),
        craft_api::knob::KnobValue::Float(1.0),
    );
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
        .find(|&i| d.insts.is_alive(i) && d.inst_name(i) == name)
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

/// The phase a run asks for: the one in `phases`, else `setup`.
fn phase_of(params: &Value) -> String {
    params["phases"][0].as_str().unwrap_or("setup").to_owned()
}

/// Runs `optimize` with `params` (`phases` defaults to the phase `setup`; the phase `hold` takes
/// `hold_max_rounds`) and returns the report of the one phase.
fn run(reg: &sc_app::Registry, c: &mut Ctx, threads: usize, params: Value) -> Value {
    let phase = phase_of(&params);
    let mut params = params;
    params["phases"] = json!([phase]);
    // These tests judge the search, not the placement of its cells: the cells stay where they
    // are unless a test asks (`legalize_changed` not given follows the legality of the design).
    if params.get("legalize_changed").is_none() {
        params["legalize_changed"] = json!(false);
    }
    let out = craft_kernel::run_at(threads, || call(reg, c, "optimize", params))
        .unwrap()
        .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    out["phases"][0][phase.as_str()].clone()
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

/// 1 when the last row repeats the iteration of the row before it (the figures of the best state
/// the step went back to), else 0.
fn repeated(rows: &[(u32, Vec<f64>)]) -> usize {
    usize::from(rows.len() > 1 && rows[rows.len() - 1].0 == rows[rows.len() - 2].0)
}

/// The rows of a repair run: the stream log of the step and the output.
fn run_rows(
    reg: &std::sync::Arc<sc_app::Registry>,
    c: &mut Ctx,
    params: Value,
) -> (Value, std::sync::Arc<crate::common::StreamLog>) {
    let log = std::sync::Arc::new(crate::common::StreamLog::default());
    c.env.live = crate::common::live_to(reg, "s", "optimize", &log);
    let _s = c.env.live.step_span().entered();
    let out = run(reg, c, 1, params);
    (out, log)
}

/// Checks the rows of `kind` against the kind and the detail of each row against its bins;
/// returns the rows and the stop codes.
fn check_loop(
    log: &crate::common::StreamLog,
    kind: &'static craft_api::progress::Kind,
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
        assert!(craft_api::progress::check_row(kind, values), "{values:?}");
    }
    let craft_api::progress::Detail::Histogram { labels, .. } = kind.detail else {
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
    use craft_api::progress::{
        timing_repair_hold_iter as hold_kind, timing_repair_iter as setup_kind,
    };
    let field =
        |k: &craft_api::progress::Kind, n: &str| k.fields.iter().position(|f| f.name == n).unwrap();
    let sk = setup_kind();
    // A run that ends with an undone round.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    let (out, log) = run_rows(&reg, &mut c, json!({}));
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["no_move"], "{out}");
    // The start, a row for each round and, when the step went back to its best state, the row
    // of that state.
    assert_eq!(
        rows.len(),
        out["rounds"].as_array().unwrap().len() + 1 + repeated(&rows),
        "{out}"
    );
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
    let (out, log) = run_rows(&reg, &mut c, json!({"phases": ["hold"]}));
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
    let sk = craft_api::progress::timing_repair_iter();
    let (out, log) = stopped_rows(&stuck(120, 12), &[]);
    let (rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["no_move"], "{out}");
    assert_eq!(
        rows.len(),
        out["rounds"].as_array().unwrap().len() + 1 + repeated(&rows),
        "{out}"
    );
    let (out, log) = stopped_rows(&stuck(120, 0), &[]);
    let (_rows, stops) = check_loop(&log, sk);
    assert_eq!(stops, ["no_move"], "{out}");
    // No driver has a move: every endpoint is one `no_move` pass and the design is as it was.
    let rounds = out["rounds"].as_array().unwrap();
    assert!(
        !rounds.is_empty() && rounds.iter().all(|r| r["verdict"] == "no_move"),
        "{out}"
    );
    assert_eq!(
        out["end"]["setup_wns_ps"], out["start"]["setup_wns_ps"],
        "{out}"
    );
}

/// A hold run: with `max_rounds` 1 and a deficit of more than one round it stops at the round
/// limit, and with no setup room to pay for a buffer it stops for want of a move.
#[test]
fn hold_rows_name_limit_and_no_move() {
    let hk = craft_api::progress::timing_repair_hold_iter();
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
    let (out, log) = run_rows(
        &reg,
        &mut c,
        json!({"phases": ["hold"], "hold_max_rounds": 1}),
    );
    let (rows, stops) = check_loop(&log, hk);
    assert_eq!(stops, ["limit"], "{out}");
    assert_eq!(rows.len(), 2, "{rows:?}");
    // No room in the setup slack: no buffer fits and no move is left.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, &hold_sdc(1.0, 0.8, -0.3), true);
    let (out, log) = run_rows(&reg, &mut c, json!({"phases": ["hold"]}));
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
    for k in ["setup_wns_ps", "setup_tns_ps", "violating"] {
        assert_eq!(
            out["end"][k],
            kept.last().unwrap()["after"][k],
            "{k}: {out}"
        );
    }
    assert!(out["area_delta_um2"].as_f64().unwrap() > 0.0, "{out}");
}

/// The timing view of the phases `setup` and `restructure` is made with the terminal bound
/// `timing.hfn.threshold`: a net with at least that many load terminals gets the strip bound of
/// its wire in place of a tree, and the phase says so (`TIM0419`, naming the net). The net `w`
/// has 60 loads: at the bound with a threshold of 60, below it with 61.
#[test]
fn a_net_at_the_strip_bound_is_named_by_the_phases_that_time_with_the_bound() {
    for phase in ["setup", "restructure"] {
        for (threshold, bound) in [(60, true), (61, false)] {
            let dir = tempfile::tempdir().unwrap();
            let (reg, mut c) = start(dir.path(), 60, 1.0, "");
            knob(&mut c, "timing.hfn.threshold", KnobValue::Int(threshold));
            craft_kernel::run_at(1, || {
                call(&reg, &mut c, "optimize", json!({"phases": [phase]}))
            })
            .unwrap()
            .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
            let notes: Vec<String> = emitted(&mut c)
                .iter()
                .filter(|d| d.code().as_str() == "TIM0419")
                .map(|d| d.message.clone())
                .collect();
            if bound {
                assert!(!notes.is_empty(), "{phase} at {threshold}: no TIM0419");
                for m in &notes {
                    assert!(
                        m.starts_with("1 high-fanout nets have the strip bound of their wire")
                            && m.ends_with("first: w"),
                        "{phase} at {threshold}: {m}"
                    );
                }
            } else {
                assert!(notes.is_empty(), "{phase} at {threshold}: {notes:?}");
            }
        }
    }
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

/// The phase `setup` at the stage `placed` runs the band sizing before its search by default
/// (`opt.sizing.band`): the output has `band_sizing` and the summary `OPT0271` is raised. With
/// the knob off the output has no `band_sizing` and no note of the band sizing is raised. The
/// setup sizing after the search is off by default: no `sizing` in either run.
#[test]
fn the_band_sizing_runs_before_the_search_by_default_and_not_with_its_knob_off() {
    let sized = |on: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (v, s) = (stuck(120, 0), sdc(0.5, ""));
        let (reg, mut c) = if on {
            start_default(dir.path(), &v, &s, true, 0.5)
        } else {
            start_v(dir.path(), &v, &s, true)
        };
        let out = craft_kernel::run_at(1, || {
            call(
                &reg,
                &mut c,
                "optimize",
                json!({"phases": ["setup"], "legalize_changed": false}),
            )
        })
        .unwrap()
        .unwrap();
        (out["phases"][0].clone(), codes(&mut c))
    };
    let (out, cs) = sized(true);
    assert!(out["band_sizing"].is_object(), "{out}");
    assert!(out["band_sizing"]["passes"].is_array(), "{out}");
    assert!(out["sizing"].is_null(), "{out}");
    assert!(cs.contains(&"OPT0271".to_owned()), "{cs:?}");
    assert!(!cs.iter().any(|c| c == "OPT0248"), "{cs:?}");
    let (out, cs) = sized(false);
    assert!(out["setup"].is_object(), "{out}");
    assert!(out["band_sizing"].is_null(), "{out}");
    assert!(
        !cs.iter().any(|c| c == "OPT0270" || c == "OPT0271"),
        "{cs:?}"
    );
}

/// `optimize` at the stage `placed` runs the round of the joint sizing after its phase `setup`
/// by default (`opt.sizing.joint`): the output of the phase has `joint_sizing` with its
/// iterations and the summary `OPT0294` is raised. With the knob off the output has no
/// `joint_sizing` and no note of the joint sizing is raised.
#[test]
fn the_joint_sizing_runs_after_the_search_by_default_and_not_with_its_knob_off() {
    let sized = |on: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (v, s) = (stuck(120, 0), sdc(0.5, ""));
        let (reg, mut c) = start_default(dir.path(), &v, &s, true, 0.5);
        if !on {
            knob(&mut c, "opt.sizing.joint", KnobValue::Bool(false));
        }
        let out = craft_kernel::run_at(1, || {
            call(
                &reg,
                &mut c,
                "optimize",
                json!({"phases": ["setup"], "legalize_changed": false}),
            )
        })
        .unwrap()
        .unwrap();
        (out["phases"][0].clone(), codes(&mut c))
    };
    let (out, cs) = sized(true);
    assert!(out["joint_sizing"].is_object(), "{out}");
    assert!(
        !out["joint_sizing"]["passes"].as_array().unwrap().is_empty(),
        "{out}"
    );
    assert_eq!(cs.iter().filter(|c| *c == "OPT0294").count(), 1, "{cs:?}");
    assert!(cs.contains(&"OPT0293".to_owned()), "{cs:?}");
    let (out, cs) = sized(false);
    assert!(out["setup"].is_object(), "{out}");
    assert!(out["band_sizing"].is_object(), "{out}");
    assert!(out["joint_sizing"].is_null(), "{out}");
    assert!(
        !cs.iter().any(|c| c == "OPT0293" || c == "OPT0294"),
        "{cs:?}"
    );
}

/// The phase `setup` at the stage `placed` runs the setup sizing after its search with
/// `opt.sizing.enabled`: the output has `sizing` and the summary `OPT0248` is raised. With
/// the knob off the output has no `sizing` and no note of the sizing is raised.
#[test]
fn the_setup_sizing_runs_with_its_knob_on_and_not_with_it_off() {
    let sized = |on: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (v, s) = (stuck(120, 0), sdc(0.5, ""));
        let (reg, mut c) = if on {
            start_sized(dir.path(), &v, &s, true, 0.5)
        } else {
            start_v(dir.path(), &v, &s, true)
        };
        let out = craft_kernel::run_at(1, || {
            call(
                &reg,
                &mut c,
                "optimize",
                json!({"phases": ["setup"], "legalize_changed": false}),
            )
        })
        .unwrap()
        .unwrap();
        (out["phases"][0].clone(), codes(&mut c))
    };
    let (out, cs) = sized(true);
    assert!(out["sizing"].is_object(), "{out}");
    assert!(cs.contains(&"OPT0248".to_owned()), "{cs:?}");
    let (out, cs) = sized(false);
    assert!(out["setup"].is_object(), "{out}");
    assert!(out["sizing"].is_null(), "{out}");
    assert!(out["setup_before_sizing"].is_null(), "{out}");
    assert!(
        !cs.iter().any(|c| c == "OPT0247" || c == "OPT0248"),
        "{cs:?}"
    );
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

/// A wall: the driver `s` (a `buf_1` behind `a`) drives `k` buffers `e0..`, each of them drives `n`
/// flops. The `k` endpoint groups have the same slack, they share the stage of `s`, and a larger
/// buffer `e` loads `s` and slows its siblings.
fn wall(k: usize, n: usize) -> String {
    let mut v =
        String::from("module top (input clk, input a, output z);\n  assign z = 1'b0;\n  wire w;\n");
    writeln!(v, "  {BUF} s (.A(a), .X(w));").unwrap();
    for j in 0..k {
        writeln!(v, "  wire v{j};\n  {BUF} e{j} (.A(w), .X(v{j}));").unwrap();
        for i in 0..n {
            writeln!(
                v,
                "  wire q{j}_{i};\n  {DFF} f{j}_{i} (.CLK(clk), .D(v{j}), .Q(q{j}_{i}));"
            )
            .unwrap();
        }
    }
    v.push_str("endmodule\n");
    v
}

/// A gate `fs` that takes the clock as data and drives `n` flops (a stage on the clock network,
/// which the repair leaves alone) and, when `nd > 0`, a
/// `buf_1` `d` behind `a` that drives `nd` flops.
fn stuck(n: usize, nd: usize) -> String {
    let mut v = String::from(
        "module top (input clk, input a, output z);\n  assign z = 1'b0;\n  wire ws;\n",
    );
    writeln!(v, "  {NAND} fs (.A(clk), .B(a), .Y(ws));").unwrap();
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
    // The first pass of the main phase works on the first endpoint and makes one move.
    assert_eq!(first["endpoints"], 1, "{first}");
    assert_eq!(first["moves"], 1, "{first}");
    assert!(runs[0].3.len() > 10);
    for r in &runs[1..] {
        assert_eq!(runs[0].0, r.0, "output");
        assert_eq!(runs[0].1, r.1, "netlist");
        assert_eq!(runs[0].2, r.2, "diagnostics");
        assert_eq!(runs[0].3, r.3, "metrics");
    }
}

/// A run of `v` with the knobs `kn`, the codes it gave and the output.
fn stopped(v: &str, kn: &[(&str, KnobValue)]) -> (Value, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), v, &sdc(0.5, ""), true);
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

/// Only a stage the repair leaves alone violates: the endpoint is given up for want of a move
/// (`OPT0115`), the worst-slack phase ends (`OPT0113`), the total phase has no move (`OPT0112`)
/// and the command stops without a gain; the design is not changed.
#[test]
fn a_design_with_no_move_left_stops_with_the_note() {
    let (out, cs) = stopped(&stuck(120, 0), &[]);
    // One note per endpoint given up, then the end of the phase and the total phase.
    assert_eq!(cs, ["OPT0126"], "{cs:?}");
    assert_eq!(out["stop"], "no_gain", "{out}");
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert_eq!(out["upsized"], 0, "{out}");
    assert_eq!(out["end"], out["start"], "{out}");
    assert!(out["left_out"]["clock"].as_u64().unwrap() >= 1, "{out}");
}

/// The chains design at the utilisation `util`, with `legalize_changed`.
fn placed_run(
    util: f64,
    threads: usize,
) -> (
    Value,
    Vec<String>,
    std::collections::BTreeMap<String, Vec<String>>,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, util);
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

#[test]
fn the_undone_passes_are_the_same_at_1_and_8_threads() {
    let (a, da, ta) = placed_run(0.5, 1);
    let (b, db, tb) = placed_run(0.5, 8);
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
                d.inst_name(i).into_owned(),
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

/// The result, with the harmed endpoints, is the same at 1 and 8 threads.
#[test]
fn the_hold_judgement_is_the_same_at_1_and_8_threads() {
    let a = hold_run(1);
    let b = hold_run(8);
    assert_eq!(a, b);
}

/// The utilisation of the packed rows of the chains design: the highest of 0.85, 0.8 and 0.75 at
/// which the rows still hold the cells the passes add (at 0.85 a `buf_16` fits in no row
/// segment, `PLC0601`).
const PACKED_UTIL: f64 = 0.8;

/// The chains design in packed rows with a heavy wire RC, so that the placement of the cells the
/// passes resized matters for the figures.
fn prefix_run(
    threads: usize,
) -> (
    Value,
    Vec<String>,
    std::collections::BTreeMap<String, Vec<String>>,
    std::collections::BTreeMap<String, (i32, i32)>,
) {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, PACKED_UTIL);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
    let (out, _, diags, _) = said(&reg, &mut c, threads, json!({"legalize_changed": true}));
    let diags: Vec<String> = diags.into_iter().filter(|d| d.starts_with("OPT")).collect();
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
    (out, diags, text(&c.db.snapshot().design), positions(&c))
}

/// Every pass places its cells and the design is legal after the command: the state at the end
/// is the one the rows show last, and the passes are the same at 1 and 8 threads.
#[test]
fn the_passes_and_their_placement_are_the_same_at_1_and_8_threads() {
    let a = prefix_run(1);
    assert!(a.0["placements_tried"].as_u64().unwrap() >= 1, "{}", a.0);
    assert_eq!(a, prefix_run(8));
}

const BUF16: &str = "sky130_fd_sc_hd__buf_16";
const NOR4: &str = "sky130_fd_sc_hd__nor2_4";
const INV1: &str = "sky130_fd_sc_hd__inv_1";
const INV16: &str = "sky130_fd_sc_hd__inv_16";
const NAND4: &str = "sky130_fd_sc_hd__nand2_4";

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
    design.net_name(net).into_owned()
}

/// The instances with a pin on the net `net`, by name.
fn net_users(c: &Ctx, net: &str) -> std::collections::BTreeSet<String> {
    let pin = format!("={net}");
    text(&c.db.snapshot().design)
        .values()
        .flatten()
        .filter_map(|l| l.strip_prefix("inst "))
        .filter(|l| {
            l.split_whitespace()
                .last()
                .is_some_and(|p| p.split(',').any(|x| x.ends_with(&pin)))
        })
        .filter_map(|l| l.split_whitespace().next().map(str::to_owned))
        .collect()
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

/// The passes of the kept rounds that made the move `name`.
fn kept_rounds(out: &Value, name: &str) -> u64 {
    out["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["move"] == name && r["kept"] == true)
        .count() as u64
}

/// The kept passes that moved the loads of a driver behind a new cell: splits and clones.
fn load_moves(out: &Value) -> u64 {
    kept_rounds(out, "split_load") + kept_rounds(out, "clone")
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
    split_placed_n(threads, hold, 40)
}

/// [`split_placed`] with `n` flops on the driver.
fn split_placed_n(
    threads: usize,
    hold: Option<f64>,
    n: usize,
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
        &module_of(&split_only_body(n, 10)),
        &s,
        true,
        0.7,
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
    // The scenario is one of an explicit wire resistance: one flat rate (the mean of the
    // vertical layers of the kit), at which a split is the move that wins on this net and its
    // buffer stays after the placement. With the resistance per segment of the layers the
    // repair of this net ends without a split.
    knob(
        &mut c,
        "wire.signal_r_kohm_per_um",
        KnobValue::Float(0.0254),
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
    // The main phase may end on an earlier pass (`OPT0143`): the passes after it are taken
    // back, so only the kept load moves up to that pass are in the design.
    let last = diags
        .iter()
        .find_map(|d| d.strip_prefix("OPT0143 the main phase ends on its best state of pass "))
        .map(|d| d.split(' ').next().unwrap().parse::<usize>().unwrap());
    let rounds = out["rounds"].as_array().unwrap();
    let live = &rounds[..last.unwrap_or(rounds.len()).min(rounds.len())];
    let count = |m: &[&str]| {
        live.iter()
            .filter(|r| r["kept"] == true && m.iter().any(|m| r["move"] == *m))
            .count()
    };
    let splits = count(&["split_load", "clone"]);
    assert!(splits >= 1, "{out}");
    assert_eq!(
        after + count(&["unbuffer"]),
        before + splits + count(&["buffer"]),
        "{diags:?} {out}"
    );
    let splits = u64::try_from(splits).unwrap();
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

/// The same design with a constraint that names the weak buffer (`set_false_path -from b
/// -through bb/X`, which does not change the timing of the path of `a`): the buffer stays, as
/// the published `canRemoveBuffer` keeps a constrained one, and no pass with the move `unbuffer`
/// is made. Mutation: build the removal with an empty guard and the buffer goes.
#[test]
fn a_buffer_a_constraint_names_is_not_taken_out() {
    let mut body = format!(
        "  wire w1;\n  wire w2;\n  {BUF16} ub (.A(a), .X(w1));\n  {BUF} bb (.A(w1), .X(w2));\n"
    );
    for i in 0..3 {
        writeln!(
            body,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w2), .Q(q{i}));"
        )
        .unwrap();
    }
    let mut s = sdc2(0.25);
    s.push_str("set_false_path -from [get_ports b] -through [get_pins bb/X]\n");
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &module_of(&body), &s, true, 0.7);
    let (out, _, diags, _) = said(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert_eq!(kept_rounds(&out, "unbuffer"), 0, "{diags:?}");
    assert_eq!(cell(&c, "bb"), BUF);
}

/// A buffer with 40 flops on its net: more than 8 loads and no buffer search (20 or more), so
/// the clone move gives the half of the loads with the most slack to a copy. A pass with the move
/// `clone` is kept, the copy is a new cell (the live cells grow by one), the end is legal and the
/// result is the same at 1 and 8 threads. A mutation of the sequence that leaves the move out
/// leaves no round with it.
#[test]
fn a_gate_with_forty_loads_is_cloned_before_it_is_split() {
    let (out, text, diags, _, before, after, legal) = split_placed_n(1, None, 40);
    let rounds = out["rounds"].as_array().unwrap();
    let first = rounds.iter().position(|r| r["move"] == "clone");
    let split = rounds.iter().position(|r| r["move"] == "split_load");
    assert!(first.is_some(), "{diags:?} {out}");
    assert!(split.is_none_or(|s| first.unwrap() < s), "{out}");
    assert!(
        rounds
            .iter()
            .any(|r| r["move"] == "clone" && r["kept"] == true),
        "{out}"
    );
    assert!(after > before, "{before} {after}");
    assert!(legal, "{diags:?}");
    let (out8, text8, ..) = split_placed_n(8, None, 40);
    assert_eq!(out, out8);
    assert_eq!(text, text8);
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
        let mut r = said(&reg, &mut c, threads, json!({}));
        let d = dir.path().display().to_string();
        for m in &mut r.2 {
            *m = m.replace(&d, "<dir>");
        }
        runs.push(r);
    }
    let out = &runs[0].0;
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
    assert!(load_moves(&plain.0) >= 1, "{}", plain.0);
    let renumbers = |r: &Said| {
        r.3.iter()
            .filter(|m| m.1.starts_with("optimize.") && m.1.ends_with(".renumbers"))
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
    let r = said(&reg, &mut c, 1, json!({}));
    let builds: f64 =
        r.3.iter()
            .filter(|m| m.1 == "optimize.hier.builds")
            .map(|m| f64::from_bits(m.2))
            .sum();
    let undone = r.0["undone_rounds"].as_u64().unwrap();
    assert!(load_moves(&r.0) >= 1, "{}", r.0);
    assert!(undone >= 2, "{}", r.0);
    // A step that goes back to its best state builds the index again at most once for each round.
    let rounds = f64::from(u32::try_from(r.0["rounds"].as_array().unwrap().len()).unwrap());
    assert!(
        builds >= 1.0 && builds <= rounds + 1.0,
        "{builds} for {rounds} rounds"
    );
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
    let (m, _) = sc_place::PlaceModel::build(&snap, &craft_kernel::Job::new(None)).unwrap();
    let wire = sc_place::hpwl(&m, &m.objs.at, &m.objs.orient).dbu();
    assert_eq!(f(&out["legalized"]["hpwl_dbu"]), wire, "{out}");
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
}

/// A placement moves no pin: the hierarchy index of the command is built once and goes on over
/// the placement commits of the passes, their undo and the put backs.
#[test]
fn the_placement_of_the_passes_builds_no_hierarchy_index() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_u(dir.path(), &chains(6), &sdc(0.4, ""), true, PACKED_UTIL);
    knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.3));
    knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.3));
    // A split moves pins (its undo needs a new index): resizes alone.
    let (out, _, _, metrics) = said(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["placements_tried"].as_u64().unwrap() >= 2, "{out}");
    assert!(out["undone_rounds"].as_u64().unwrap() >= 1, "{out}");
    let builds: f64 = metrics
        .iter()
        .filter(|m| m.1 == "optimize.hier.builds")
        .map(|m| f64::from_bits(m.2))
        .sum();
    let rounds = f64::from(u32::try_from(out["rounds"].as_array().unwrap().len()).unwrap());
    assert!(
        builds >= 1.0 && builds <= rounds + 1.0,
        "{builds} for {rounds} rounds: {out}"
    );
}

/// The run of `design(60, false)` at `period` ns, no wires, resizes only, with the setup margin
/// `margin` ps (the knob default when `None`).
fn margin_run(period: f64, margin: Option<f64>) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, period, "");
    knob(&mut c, "timing.wire", KnobValue::Str("none".into()));
    if let Some(m) = margin {
        knob(
            &mut c,
            "opt.repair_timing.setup_margin",
            KnobValue::Float(m),
        );
    }
    run(&reg, &mut c, 1, json!({}))
}

/// The stop rule is the margin: a design whose worst slack is above zero and below a set margin
/// still has endpoints below the margin, so the repair goes on and raises them; with the margin 0,
/// the default, it stops at once.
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
    assert_eq!(margin_run(period, None)["upsized"], 0, "the default is 0");
    let dflt = margin_run(period, Some(11.9));
    // The figures are those of slack 0 as `timing.report` reads them: an endpoint at +5 ps is no
    // violator and adds nothing to the total, though it is below the margin the rounds work to.
    // Mutation: read the figures at the margin and this reads one or more violators.
    assert_eq!(dflt["start"]["violating"], 0, "{dflt}");
    assert_eq!(f(&dflt["start"]["setup_tns_ps"]), 0.0, "{dflt}");
    assert!(
        f(&dflt["end"]["setup_wns_ps"]) > f(&dflt["start"]["setup_wns_ps"]),
        "the repair raises the slack above zero: {dflt}"
    );
    assert!(dflt["upsized"].as_u64().unwrap() >= 1, "{dflt}");
}

/// What the analysis manager did with `name`, zero for a type it never saw.
fn analysis(c: &Ctx, name: &str) -> craft_kernel::Stats {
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
    for name in ["timing", "hier_state", "pass_placer"] {
        let s = analysis(&c, name);
        assert_eq!(s.builds, 1, "{name}: {s:?}");
    }
    assert_eq!(c.env.analyses.held(), ["timing", "hier_state"]);
}

/// The hold mode leases its timer and index the same way.
#[test]
fn the_hold_mode_leases_its_timer_and_index_once() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    run(&reg, &mut c, 1, json!({"phases": ["hold"]}));
    for name in ["timing", "hier_state"] {
        let s = analysis(&c, name);
        assert_eq!(s.builds, 1, "{name}: {s:?}");
    }
    assert_eq!(analysis(&c, "pass_placer").builds, 0);
    assert_eq!(c.env.analyses.held(), ["timing", "hier_state"]);
}

/// The output and the codes of `v` under `s` as `fault` leaves it.
fn faulted_codes(v: &str, s: &str, fault: Option<sc_opt::hooks::Fault>) -> (Value, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    // A dense floorplan keeps the nets short, so the driver of a wall is not overloaded by the
    // capacitance of the kit's table and the cases keep their one-move structure.
    let (reg, mut c) = start_u(dir.path(), v, s, true, 0.8);
    let out = craft_kernel::run_at(1, || {
        let _armed = fault.map(sc_opt::hooks::arm);
        call(
            &reg,
            &mut c,
            "optimize",
            json!({"phases": ["setup"], "legalize_changed": false}),
        )
    })
    .unwrap()
    .unwrap();
    let out = out["phases"][0]["setup"].clone();
    (out, codes(&mut c))
}

/// The result of `design` as `fault` leaves it: the output of the run.
fn faulted(v: &str, s: &str, fault: Option<sc_opt::hooks::Fault>) -> Value {
    faulted_codes(v, s, fault).0
}

#[allow(dead_code)]
fn wns_after(r: &Value) -> f64 {
    r["after"]["setup_wns_ps"].as_f64().unwrap()
}

fn verdicts(out: &Value, v: &str) -> usize {
    out["rounds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["verdict"] == v)
        .count()
}

/// With `legalize_changed` the resized cells are placed and the design is timed again.
#[test]
fn legalize_changed_places_the_resized_cells() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    let out = run(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    // The cells the kept rounds changed or inserted are the cells placed: every resized cell
    // and every cell of a load move, a new cell that was resized later counted once.
    let (placed, upsized) = (
        out["legalized"]["cells"].as_u64().unwrap(),
        out["upsized"].as_u64().unwrap(),
    );
    assert!(
        placed >= upsized.max(load_moves(&out)) && placed <= upsized + load_moves(&out),
        "{out}"
    );
    assert!(out["after_placement"].is_object(), "{out}");
    assert_eq!(out["undone"], false, "{out}");
    assert!(out["placements_tried"].as_u64().unwrap() >= 1, "{out}");
    assert_ne!(cell(&c, "d"), BUF);
    let cs = codes(&mut c);
    assert!(cs.contains(&"OPT0044".to_owned()), "{cs:?}");
    let _ = call(&reg, &mut c, "place.check", json!({"require": "legal"})).unwrap();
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

/// The phase `setup` with the setup sizing runs its search twice when the sizing kept a resize.
/// On a design that is not legal at the start the note `OPT0119` is still raised once per
/// command: the second search places its cells on free sites as the first did and leaves the
/// note to the first. The timer notes are raised once per command too: the second search takes
/// the guard of its buffer removal from the first and builds no timer for it, and the sizing
/// and the second search take the placed timer of the first search and add no copy. So the
/// command raises the same timer notes with the sizing as without it. Mutations: hand the
/// second search a new `SearchAgain` in `search_and_size` (`sc-cmd-timing` `optimize.rs`)
/// and `OPT0119` and the notes of the guard timer are raised twice; set `notes_due` when a
/// lease comes back (`sc-timing` `view.rs`) and the notes of the placed timer are raised
/// three times.
#[test]
fn a_second_search_after_the_sizing_repeats_no_note_of_the_start() {
    let said = |sizing: bool| {
        let dir = tempfile::tempdir().unwrap();
        let (v, s) = (chains(6), sdc(0.4, ""));
        let (reg, mut c) = if sizing {
            start_sized(dir.path(), &v, &s, false, 0.5)
        } else {
            start_u(dir.path(), &v, &s, false, 0.5)
        };
        knob(&mut c, "wire.signal_r_kohm_per_um", KnobValue::Float(0.4));
        knob(&mut c, "wire.signal_c_ff_per_um", KnobValue::Float(0.4));
        let params = json!({"phases": ["setup"], "legalize_changed": true});
        let out = craft_kernel::run_at(1, || call(&reg, &mut c, "optimize", params))
            .unwrap()
            .unwrap();
        let diags: Vec<String> = emitted(&mut c)
            .iter()
            .map(|d| format!("{} {}", d.code().as_str(), d.message))
            .collect();
        (out["phases"][0].clone(), diags)
    };
    let of = |diags: &[String], prefix: &str| -> Vec<String> {
        let mut v: Vec<String> = diags
            .iter()
            .filter(|d| d.starts_with(prefix))
            .cloned()
            .collect();
        v.sort();
        v
    };
    let (phase, diags) = said(true);
    assert!(phase["sizing"]["kept"].as_u64().unwrap() >= 1, "{phase}");
    assert!(phase["setup_before_sizing"].is_object(), "{phase}");
    let start = of(&diags, "OPT0119");
    assert_eq!(start.len(), 1, "{diags:?}");
    assert!(
        start[0].contains("the design is not legal at the start"),
        "{start:?}"
    );
    let (alone, diags_alone) = said(false);
    assert!(alone["sizing"].is_null(), "{alone}");
    assert_eq!(of(&diags_alone, "OPT0119"), start, "{diags_alone:?}");
    // The codes in the order raised (the messages name the folder of the run).
    let codes =
        |diags: &[String]| -> Vec<String> { diags.iter().map(|d| d[..7].to_owned()).collect() };
    // The notes of a timer build (the notes of the values may come again after an edit).
    let built = [
        "TIM0207", "TIM0209", "TIM0210", "TIM0215", "TIM0304", "TIM0425", "TIM0509",
    ];
    let timer = |diags: &[String]| -> Vec<String> {
        let mut v: Vec<String> = codes(diags)
            .into_iter()
            .filter(|c| built.contains(&c.as_str()))
            .collect();
        v.sort();
        v
    };
    assert!(!timer(&diags_alone).is_empty(), "{diags_alone:?}");
    assert_eq!(
        timer(&diags),
        timer(&diags_alone),
        "with the sizing {:?}, without {:?}",
        codes(&diags),
        codes(&diags_alone)
    );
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
/// net (the driver `u/X` or the port `b`); `None` is no limit but the library's. Gives the cell
/// of `x`, the output and the codes.
fn side_run(port: bool, limit_pf: Option<f64>) -> (String, Value, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let extra = match (limit_pf, port) {
        (None, _) => String::new(),
        (Some(l), true) => format!("set_max_capacitance {l} [get_ports b]\n"),
        (Some(l), false) => format!("set_max_capacitance {l} [get_pins u/X]\n"),
    };
    let extra = format!("set_input_delay 0.1 -clock clk [get_ports b]\n{extra}");
    let (reg, mut c) = start_v(dir.path(), &side_design(8, port), &sdc(0.3, &extra), true);
    let out = run(&reg, &mut c, 1, json!({}));
    let cs = codes(&mut c);
    (cell(&c, "x"), out, cs)
}

/// A larger NAND would put 4.4 fF on pin B against the 3 fF limit of the net, whose load is
/// below it by less than the growth: the net in front of a side pin is held to its capacitance
/// limit, whether a cell or an input port drives it (`replacementPreservesMaxCap`). Mutation:
/// leave the side pins out of the check and the NAND grows.
#[test]
fn a_resize_does_not_overload_the_net_of_its_side_input() {
    for port in [false, true] {
        let (_, out, _) = side_run(port, None);
        let r0 = out["rounds"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["moves"].as_u64() == Some(1))
            .unwrap_or_else(|| panic!("port {port}: no move: {out}"));
        assert_eq!(
            r0["move"], "size_up",
            "port {port}: without the limit: {out}"
        );
        let (held, out, _) = side_run(port, Some(0.003));
        assert_eq!(held, NAND, "port {port}: {out}");
        assert_eq!(out["upsized"], 0, "port {port}: {out}");
    }
}

/// The setup sizing holds the same limit. With the sizing on (`opt.sizing.enabled`) the NAND of
/// `side_design` keeps its cell under the 3 fF limit of its side net, whether a cell or an
/// input port drives the net, and the sizing counts the larger NAND as refused by a design
/// rule. Mutation: leave the nets in front out of the rules of the sizing (`front_holds` in
/// `sc-opt` `size.rs`) and the NAND grows, since a net over its limit before and after is no
/// new violation for the keep rule.
#[test]
fn the_setup_sizing_does_not_overload_the_net_in_front_of_an_input() {
    for port in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let limit = if port {
            "[get_ports b]"
        } else {
            "[get_pins u/X]"
        };
        let extra = format!(
            "set_input_delay 0.1 -clock clk [get_ports b]\nset_max_capacitance 0.003 {limit}\n"
        );
        let (reg, mut c) = start_sized(
            dir.path(),
            &side_design(8, port),
            &sdc(0.3, &extra),
            true,
            0.5,
        );
        let out = craft_kernel::run_at(1, || {
            call(
                &reg,
                &mut c,
                "optimize",
                json!({"phases": ["setup"], "legalize_changed": false}),
            )
        })
        .unwrap()
        .unwrap();
        let sizing = &out["phases"][0]["sizing"];
        assert!(sizing.is_object(), "port {port}: {out}");
        assert_eq!(cell(&c, "x"), NAND, "port {port}: {out}");
        let refused: u64 = sizing["passes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["rules"].as_u64().unwrap())
            .sum();
        assert!(refused > 0, "port {port}: {sizing}");
    }
}

/// The late signal sits on the slow pin of the cell and the pass trades the two nets, so that it
/// goes through the fast pin. Which pin is fast depends on the cell: `B` of a NAND is slow, `A`
/// of a NOR is. With the late signal on the fast pin nothing is traded. Everything else is the
/// largest size, so the swap is the only move of the first cycle; the edit passes the independent check of the
/// swap (the phase `setup` of `optimize` runs `verify` on every edit).
#[test]
fn a_pin_swap_moves_the_path_to_the_faster_pin() {
    // (cell, late signal on A, swaps, the pin the late signal ends on)
    for (cell, late_on_a, swaps, fast) in [
        (NAND4, false, 1, "A"),
        (NAND4, true, 0, "A"),
        (NOR4, true, 1, "B"),
        (NOR4, false, 0, "B"),
    ] {
        let run_with = || {
            let dir = tempfile::tempdir().unwrap();
            let (reg, mut c) = start_v(
                dir.path(),
                &module_of(&swap_body("", cell, 6, 4, late_on_a)),
                &sdc2(0.5),
                true,
            );
            let out = run(&reg, &mut c, 1, json!({}));
            (out, c)
        };
        let (out, c) = run_with();
        assert_eq!(out["swapped_pins"], swaps, "{cell} {late_on_a}: {out}");
        assert_eq!(pin_net(&c, "x", fast), "c5", "{cell} {late_on_a}");
        if swaps == 1 {
            // The swap is the only move: it pays.
            assert!(
                f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]) + 1.0,
                "{out}"
            );
        }
    }
}

/// The flop `fs` drives 120 flops and is on the violating paths: it gets a larger cell and the
/// worst slack improves, as any other driver of a path does.
#[test]
fn a_flop_driver_is_resized() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(
        dir.path(),
        &module_of(&flop_body("", 120)),
        &sdc2(0.5),
        true,
    );
    let out = run(&reg, &mut c, 1, json!({}));
    assert_ne!(cell(&c, "fs"), DFF, "{out}");
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    assert!(
        f(&out["end"]["setup_wns_ps"]) > f(&out["start"]["setup_wns_ps"]),
        "{out}"
    );
}

/// A split design and a flop that drives 60 flops, all in the cone of violating endpoints.
/// Without a mark the driver `sp_d` is resized or split and the flop `st_fs` is resized; with
/// `set_dont_touch` on those instances and on the net `sp_w`, no family changes them: the cells
/// keep their cell and their nets, and no buffer is inserted on the marked net.
#[test]
fn a_marked_cell_in_the_cone_is_resized_or_split_by_no_family() {
    let body = format!("{}{}", split_body("sp_", 40, 10), flop_body("st_", 60));
    let run_with = |marks: &str| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(
            dir.path(),
            &module_of(&body),
            &format!("{}{marks}", sdc2(0.4)),
            true,
        );
        let before = net_users(&c, "sp_w");
        let out = run(&reg, &mut c, 1, json!({}));
        (out, c, before)
    };
    let (free, c, before) = run_with("");
    assert!(free["split_loads"].as_u64().unwrap() >= 1, "{free}");
    assert_ne!(cell(&c, "st_fs"), DFF, "{free}");
    assert_ne!(net_users(&c, "sp_w"), before, "the net is split: {free}");
    let marks = "set_dont_touch [get_cells {sp_d st_fs}]\nset_dont_touch [get_nets sp_w]\n";
    let (out, c, before) = run_with(marks);
    assert_eq!(cell(&c, "sp_d"), BUF16, "{out}");
    assert_eq!(cell(&c, "st_fs"), DFF, "{out}");
    assert_eq!(pin_net(&c, "sp_d", "X"), "sp_w", "{out}");
    // The marked net is never split: its driver and its sinks are those it started with.
    assert_eq!(net_users(&c, "sp_w"), before, "{out}");
}

/// The gate `x` of a pin swap is marked: the pins keep their nets, whatever else happens on the
/// path. Without the mark the late signal moves to the fast pin. Mutation: let `apply` check
/// only the nets of a swap, and the pins trade.
#[test]
fn a_marked_gate_has_its_pins_swapped_by_no_family() {
    let run_with = |marks: &str| {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start_v(
            dir.path(),
            &module_of(&swap_body("", NAND4, 6, 4, false)),
            &format!("{}{marks}", sdc2(0.5)),
            true,
        );
        let out = run(&reg, &mut c, 1, json!({}));
        (out, c)
    };
    let (free, c) = run_with("");
    assert_eq!(free["swapped_pins"], 1, "{free}");
    assert_eq!(pin_net(&c, "x", "A"), "c5");
    let (out, c) = run_with("set_dont_touch [get_cells x]\n");
    assert_eq!(out["swapped_pins"], 0, "{out}");
    assert_eq!(pin_net(&c, "x", "A"), "b", "{out}");
    assert_eq!(cell(&c, "x"), NAND4, "{out}");
}

/// A launch flop `fl` drives the weak `d` (a `buf_1`), which drives the data pins of `n` flops
/// whose clock comes through `k` buffers. An upsize of `d` fixes setup and takes the data
/// earlier than the late clock of the capture flops.
fn skewed(n: usize, k: usize) -> String {
    let mut v = String::from("module top (input clk, input a, output z);\n  assign z = 1'b0;\n");
    writeln!(v, "  wire qa, w;\n  {DFF} fl (.CLK(clk), .D(a), .Q(qa));").unwrap();
    writeln!(v, "  {BUF} d (.A(qa), .X(w));").unwrap();
    let mut prev = "clk".to_owned();
    for j in 0..k {
        writeln!(v, "  wire c{j};\n  {BUF} cb{j} (.A({prev}), .X(c{j}));").unwrap();
        prev = format!("c{j}");
    }
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK({prev}), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    v
}

/// With ideal clocks the upsize of `d` is a checkpoint. The hold slack is no part of the rule
/// that judges a pass.
#[test]
fn a_setup_fix_is_a_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(
        dir.path(),
        &skewed(40, 1),
        &sdc(0.3, "set_input_delay 0.2 -clock clk [get_ports a]\n"),
        true,
    );
    knob(&mut c, "timing.clocks", KnobValue::Str("ideal".into()));
    let ideal = run(&reg, &mut c, 1, json!({}));
    assert!(verdicts(&ideal, "better") >= 1, "{ideal}");
    assert_ne!(cell(&c, "d"), BUF, "{ideal}");
}

fn rows_of(out: &Value) -> Vec<&Value> {
    out["rounds"].as_array().unwrap().iter().collect()
}

fn wns_at(r: &Value, side: &str) -> f64 {
    r[side]["setup_wns_ps"].as_f64().unwrap()
}

/// The worst slack after each checkpoint never falls, and the design ends on the last one: the
/// passes that were not better are taken back (`engine.skip_restore` leaves the design on a
/// worse pass).
#[test]
fn the_design_ends_on_its_last_checkpoint() {
    let (v, s) = (wall(10, 4), sdc(0.5, ""));
    let out = faulted(&v, &s, None);
    let rows = rows_of(&out);
    let better: Vec<&&Value> = rows.iter().filter(|r| r["verdict"] == "better").collect();
    assert!(better.len() >= 5, "{}", better.len());
    assert!(out["undone_rounds"].as_u64().unwrap() > 0);
    assert!(rows.iter().any(|r| r["verdict"] == "worse"));
    let mut prev = wns_at(&out, "start");
    for r in &better {
        assert!(
            wns_at(r, "after") >= prev,
            "{} < {prev}",
            wns_at(r, "after")
        );
        prev = wns_at(r, "after");
    }
    assert_eq!(wns_after_end(&out), prev, "ends on the last checkpoint");
    let skip = faulted(&v, &s, Some(sc_opt::hooks::EngineFault::SkipRestore.into()));
    assert!(wns_after_end(&skip) < prev, "{}", wns_after_end(&skip));
}

fn wns_after_end(r: &Value) -> f64 {
    r["end"]["setup_wns_ps"].as_f64().unwrap()
}

/// A design where no driver has a move: every endpoint is left at its first pass with the design
/// as it was, and the note names them (`OPT0126`).
#[test]
fn an_endpoint_with_no_move_is_left_at_pass_one_with_the_design_unchanged() {
    let (v, s) = (wall(3, 3), sdc(0.5, ""));
    let (out, cs) = faulted_codes(&v, &s, None);
    assert!(cs.iter().any(|c| c == "OPT0126"), "{cs:?}");
    assert!(
        rows_of(&out)
            .iter()
            .all(|r| r["verdict"] == "no_move" && r["stages"] == 1),
        "{out}"
    );
    assert_eq!(out["end"], out["start"]);
    assert_eq!(out["upsized"], 0);
}

/// The first endpoint follows the worst endpoint of the design: it is worked on until the worst
/// slack of the design no longer improves, many passes in a row.
#[test]
fn the_first_endpoint_works_until_the_worst_slack_stops_improving() {
    let (v, s) = (wall(6, 6), sdc(0.6, ""));
    let out = faulted(&v, &s, None);
    let first: Vec<&Value> = rows_of(&out)
        .into_iter()
        .filter(|r| r["endpoints"] == 1 && r["phase"] == "legacy")
        .collect();
    assert!(first.len() >= 10, "{}", first.len());
    for w in first.windows(2) {
        assert_eq!(
            w[1]["before"], w[0]["after"],
            "the passes follow one another"
        );
    }
    assert!(wns_after_end(&out) > wns_at(&out, "start"));
}

/// The moves are tried in the order size up, pin swap, split load at each driver: the passes of a
/// run with all three differ from those of the reverse order (`engine.reverse_moves`).
#[test]
fn size_up_comes_before_the_other_moves() {
    let body = format!(
        "{}{}{}",
        split_body("sp_", 40, 10),
        swap_body("sw_", NAND4, 6, 4, false),
        flop_body("st_", 60)
    );
    let (v, s) = (module_of(&body), sdc2(0.4));
    let out = faulted(&v, &s, None);
    assert!(rows_of(&out).iter().any(|r| r["move"] == "size_up"));
    assert!(rows_of(&out).iter().any(|r| r["move"] == "split_load"));
    let rev = faulted(
        &v,
        &s,
        Some(sc_opt::hooks::EngineFault::ReverseMoves.into()),
    );
    assert_ne!(out["rounds"], rev["rounds"]);
}

/// A wall that the repair cannot lift: the weak `s` and the driver `ea` are marked (`dt`), `ea`
/// drives the worst endpoints (seven flops and a large buffer: eight loads, no split), `eb` drives
/// the endpoints of the group `b` (eight flops). The only move is the size-up of `eb`, and its
/// input capacitance slows `s`, so the worst slack falls with every step.
fn side_load() -> (String, String) {
    let mut v = String::from(
        "module top (input clk, input a, output z);\n  assign z = 1'b0;\n  wire w, va, vb, ua;\n",
    );
    writeln!(
        v,
        "  {BUF} s (.A(a), .X(w));\n  {BUF} ea (.A(w), .X(va));\n  {BUF} eb (.A(w), .X(vb));\n  {BUF16} la (.A(va), .X(ua));"
    )
    .unwrap();
    for i in 0..7 {
        writeln!(
            v,
            "  wire qa{i};\n  {DFF} fa{i} (.CLK(clk), .D(va), .Q(qa{i}));"
        )
        .unwrap();
    }
    for i in 0..8 {
        writeln!(
            v,
            "  wire qb{i};\n  {DFF} fb{i} (.CLK(clk), .D(vb), .Q(qb{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    (
        v,
        sdc(
            0.5,
            "set_dont_touch [get_cells {s ea}]\nset_dont_touch [get_nets {w va vb}]\n",
        ),
    )
}

/// A step of the group `b` slows the stage in front of the worst endpoints: the worst slack falls,
/// no pass is better than the checkpoint, every endpoint is left after its passes with its edits
/// taken back, and the design ends at the figures it started with, to the last bit. The last gasp
/// takes back its passes at once. Mutation: with `engine.skip_restore` the edits stay and the
/// worst slack ends below the start.
#[test]
fn a_side_load_that_slows_the_worst_endpoint_is_taken_back_to_the_start() {
    let (v, s) = side_load();
    let out = faulted(&v, &s, None);
    let rows = rows_of(&out);
    assert!(rows.iter().all(|r| r["verdict"] != "better"), "{out}");
    let worse = rows.iter().filter(|r| r["verdict"] == "worse").count();
    assert!(worse >= 2, "{worse} passes that are not better");
    let gasp: Vec<&&Value> = rows
        .iter()
        .filter(|r| r["phase"] == "last_gasp" && r["verdict"] == "restored")
        .collect();
    assert!(!gasp.is_empty(), "{out}");
    for r in &gasp {
        assert!(wns_at(r, "after") < wns_at(r, "before"), "{r}");
    }
    assert_eq!(wns_after_end(&out), wns_at(&out, "start"), "{out}");
    assert_eq!(out["end"]["setup_tns_ps"], out["start"]["setup_tns_ps"]);
    assert_eq!(out["upsized"], 0, "{out}");
    let skip = faulted(&v, &s, Some(sc_opt::hooks::EngineFault::SkipRestore.into()));
    assert!(wns_after_end(&skip) < wns_at(&skip, "start"), "{skip}");
}

/// The groups `b` and `c` share the weak `s`, the group `a` has its own driver and holds the
/// worst slack; `dA`, `s` and `ec` are marked. The size-up of `eb` raises the slack of the
/// endpoints of `b` while the worst slack, held by `a`, stays: that is better by the endpoint.
fn second_endpoint() -> (String, String) {
    let mut v = String::from(
        "module top (input clk, input a, output z);\n  assign z = 1'b0;\n  wire wa, w, vc, vb, ua;\n",
    );
    writeln!(
        v,
        "  {BUF} dA (.A(a), .X(wa));\n  {BUF16} la (.A(wa), .X(ua));\n  {BUF} s (.A(a), .X(w));\n  {BUF} ec (.A(w), .X(vc));\n  {BUF} eb (.A(w), .X(vb));"
    )
    .unwrap();
    for i in 0..7 {
        writeln!(
            v,
            "  wire qa{i};\n  {DFF} fa{i} (.CLK(clk), .D(wa), .Q(qa{i}));\n  wire qc{i};\n  {DFF} fc{i} (.CLK(clk), .D(vc), .Q(qc{i}));"
        )
        .unwrap();
    }
    for i in 0..8 {
        writeln!(
            v,
            "  wire qb{i};\n  {DFF} fb{i} (.CLK(clk), .D(vb), .Q(qb{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\n");
    (
        v,
        sdc(
            0.5,
            "set_dont_touch [get_cells {dA s ec}]\nset_dont_touch [get_nets {wa w vc vb}]\n",
        ),
    )
}

/// A second endpoint is repaired while the worst slack stays where it is: a pass whose worst
/// slack is equal and whose endpoint slack is higher is better and is kept, and the total
/// negative slack falls. Mutation: judged by the worst slack alone (`engine.wns_only`) no pass of
/// the main phase is better.
#[test]
fn a_second_endpoint_is_repaired_while_the_worst_slack_stays() {
    let (v, s) = second_endpoint();
    let run_with = |fault: Option<sc_opt::hooks::Fault>| {
        let dir = tempfile::tempdir().unwrap();
        // A dense floorplan keeps the nets short: the worst endpoint stays without a move.
        let (reg, mut c) = start_u(dir.path(), &v, &s, true, 0.8);
        let out = craft_kernel::run_at(1, || {
            let _armed = fault.map(sc_opt::hooks::arm);
            call(
                &reg,
                &mut c,
                "optimize",
                json!({"phases": ["setup"], "legalize_changed": false}),
            )
        })
        .unwrap()
        .unwrap();
        let out = out["phases"][0]["setup"].clone();
        (out, cell(&c, "eb"))
    };
    let (out, eb) = run_with(None);
    let kept: Vec<&Value> = rows_of(&out)
        .into_iter()
        .filter(|r| r["phase"] == "legacy" && r["verdict"] == "better")
        .collect();
    assert!(!kept.is_empty(), "{out}");
    for r in &kept {
        assert_eq!(wns_at(r, "before"), wns_at(r, "after"), "{r}");
    }
    assert_ne!(eb, BUF, "{out}");
    assert_eq!(wns_after_end(&out), wns_at(&out, "start"), "{out}");
    assert!(
        f(&out["end"]["setup_tns_ps"]) > f(&out["start"]["setup_tns_ps"]),
        "{out}"
    );
    let (wns_only, _) = run_with(Some(sc_opt::hooks::EngineFault::WnsOnly.into()));
    assert!(
        rows_of(&wns_only)
            .iter()
            .all(|r| r["phase"] != "legacy" || r["verdict"] != "better"),
        "{wns_only}"
    );
}

/// The cells the buffer move of the cross-module cases may use: `buf_1` and `inv_1` only, so no
/// stage can be resized and the sequence reaches the buffer move.
fn only_unit_cells(c: &mut Ctx) {
    let drop: Vec<String> = [
        "*__inv_2",
        "*__inv_4",
        "*__inv_6",
        "*__inv_8",
        "*__inv_12",
        "*__inv_16",
        "*__buf_2",
        "*__buf_4",
        "*__buf_6",
        "*__buf_8",
        "*__buf_12",
        "*__buf_16",
        "*clkinv*",
        "*clkbuf*",
        "*bufinv*",
        "*bufbuf*",
        "*dly*",
        "*lpflow*",
    ]
    .map(str::to_owned)
    .to_vec();
    knob(c, "synth.dont_use", KnobValue::List(drop));
}

/// A net `w` driven by a `buf_1` with its loads in two modules: the head of a chain of
/// inverters that is critical, in the child `sub`, `n` flops in the top and `m` flops in the
/// child. The buffer move takes the loads that are not critical behind one buffer, and the
/// child needs a new input port for its share.
fn crossing(n: usize, m: usize, k: usize) -> String {
    let mut v = String::from("module sub (input clk, input x);\n");
    let mut prev = String::from("x");
    for j in 0..k {
        writeln!(v, "  wire c{j};\n  {INV1} i{j} (.A({prev}), .Y(c{j}));").unwrap();
        prev = format!("c{j}");
    }
    writeln!(v, "  wire qc;\n  {DFF} fc (.CLK(clk), .D({prev}), .Q(qc));").unwrap();
    for i in 0..m {
        writeln!(
            v,
            "  wire gq{i};\n  {DFF} g{i} (.CLK(clk), .D(x), .Q(gq{i}));"
        )
        .unwrap();
    }
    v.push_str("endmodule\nmodule top (input clk, input a, input b, output z);\n");
    v.push_str("  assign z = 1'b0;\n  wire w;\n");
    writeln!(v, "  {BUF} d (.A(a), .X(w));").unwrap();
    for i in 0..n {
        writeln!(
            v,
            "  wire q{i};\n  {DFF} f{i} (.CLK(clk), .D(w), .Q(q{i}));"
        )
        .unwrap();
    }
    v.push_str("  sub u1 (.clk(clk), .x(w));\nendmodule\n");
    v
}

/// The hierarchical design `v` with the constraints `s`, uniquified and placed by hand: the
/// floorplan of the flow takes a flat netlist only, so the cells go on a grid and the ports on
/// a line.
fn start_hier(dir: &Path, v: &str, s: &str) -> (std::sync::Arc<sc_app::Registry>, Ctx) {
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
    let snap = c.db.snapshot();
    let d = &snap.design;
    let mut t = c.db.begin();
    let mut k = 0;
    for i in (0..d.insts.len()).map(InstId::new) {
        if d.insts.is_alive(i) && matches!(*d.insts.master.get(i.raw()), MasterRef::LibCell(_)) {
            let at = craft_core::geom::Point {
                x: 6000 * (k % 8),
                y: 6000 * (k / 8),
            };
            t.place(
                i,
                at,
                craft_core::geom::Orient::N,
                craft_db::PlaceStatus::Placed,
            )
            .unwrap();
            k += 1;
        }
    }
    for (j, p) in (0..d.ports.len())
        .map(craft_core::id::PortId::new)
        .enumerate()
    {
        if d.ports.is_alive(p) && Some(*d.ports.module.get(p.raw())) == d.top {
            let io = t.add_io_pin(p).unwrap();
            let at = craft_core::geom::Point {
                x: -2000,
                y: 6000 * i32::try_from(j).unwrap(),
            };
            t.place_io_pin(
                io,
                at,
                craft_core::geom::Orient::N,
                craft_db::PlaceStatus::Placed,
            )
            .unwrap();
        }
    }
    let _ = t.commit("place by hand");
    let _ = emitted(&mut c);
    (reg, c)
}

/// What a run of the crossing design leaves.
struct Crossing {
    out: Value,
    /// `(round, name, value)` of the metrics of the timer and of the hierarchy index.
    metrics: Vec<(Option<u32>, String, f64)>,
    /// The ports of the child module, by name.
    ports: Vec<String>,
    /// The lines of the design that the run left different from the design before it.
    changed: Vec<String>,
}

impl Crossing {
    /// The sum of the metric `name` over the rounds `rounds` (all when none).
    fn sum(&self, name: &str, round: Option<u32>) -> f64 {
        self.metrics
            .iter()
            .filter(|m| m.1 == format!("optimize.{name}") && (round.is_none() || m.0 == round))
            .map(|m| m.2)
            .sum()
    }

    /// The rebuilds of the timer, of any reason.
    fn rebuilds(&self) -> f64 {
        self.sum("sync.rebuilds", None)
    }

    /// The round of each row that made `mv` with the verdict `verdict`.
    fn rounds_of(&self, mv: &str, verdict: &str) -> Vec<u32> {
        rows_of(&self.out)
            .iter()
            .enumerate()
            .filter(|(_, r)| r["move"] == mv && r["verdict"] == verdict)
            .map(|(k, _)| u32::try_from(k).unwrap())
            .collect()
    }
}

/// The phase `setup` of `optimize` on the crossing design of the shape `(n, m, k)` at the period `period`,
/// with the independent check of every edit and of every sync (`run.self_check`,
/// `timing.check_full`): a patched timer that differs from a fresh one is an error.
fn crossing_run(
    shape: (usize, usize, usize),
    period: f64,
    fault: Option<sc_opt::hooks::Fault>,
) -> Crossing {
    let dir = tempfile::tempdir().unwrap();
    let v = crossing(shape.0, shape.1, shape.2);
    let (reg, mut c) = start_hier(dir.path(), &v, &sdc2(period));
    only_unit_cells(&mut c);
    knob(&mut c, "timing.check_full", KnobValue::Bool(true));
    knob(&mut c, "run.self_check", KnobValue::Bool(true));
    let before = text(&c.db.snapshot().design);
    let out = craft_kernel::run_at(1, || {
        let _armed = fault.map(sc_opt::hooks::arm);
        call(
            &reg,
            &mut c,
            "optimize",
            json!({"phases": ["setup"], "legalize_changed": false}),
        )
    })
    .unwrap()
    .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message));
    let out = out["phases"][0]["setup"].clone();
    let (_, metrics) = c.env.events.take_sorted();
    let metrics = metrics
        .into_iter()
        .map(|m| (m.iter, m.name, m.value))
        .collect();
    let snap = c.db.snapshot();
    let d = &snap.design;
    let ports = (0..d.ports.len())
        .map(craft_core::id::PortId::new)
        .filter(|&p| {
            d.ports.is_alive(p)
                && c.db
                    .name(*d.modules.name.get(d.ports.module.get(p.raw()).raw()))
                    == "sub"
        })
        .map(|p| c.db.name(*d.ports.name.get(p.raw())).to_owned())
        .collect();
    let after = text(d);
    let changed = after
        .iter()
        .flat_map(|(m, rows)| rows.iter().map(move |r| format!("{m}: {r}")))
        .collect::<std::collections::BTreeSet<_>>()
        .symmetric_difference(
            &before
                .iter()
                .flat_map(|(m, rows)| rows.iter().map(move |r| format!("{m}: {r}")))
                .collect(),
        )
        .cloned()
        .collect();
    Crossing {
        out,
        metrics,
        ports,
        changed,
    }
}

/// The buffer move of the setup search takes the loads that are not critical behind one buffer
/// when they are in two modules: the child gets a new input port (`sc_hfn0`) for its share.
/// The timer patches the new port as an edit of its flat nets: no sync builds it again, the
/// hierarchy index is built once, and every sync equals a fresh timer (`timing.check_full`).
/// Mutation: a setup move that asks for no punches takes no such plan and no port is added.
///
/// The move is reached because only `buf_1` and `inv_1` may be used by the sizing moves, and
/// the nets on the critical path have no better size; on a design where sizing helps, the
/// sequence (unbuffer, Vt swap, size up, pin swap, buffer) stops at the size-up before it
/// asks for a buffer.
#[test]
fn a_cross_module_buffer_move_with_a_punch_is_taken() {
    let r = crossing_run((10, 4, 6), 0.5, None);
    let taken = r.rounds_of("buffer", "better");
    assert!(!taken.is_empty(), "{}", r.out);
    assert!(
        r.ports.iter().any(|p| p.starts_with("sc_hfn")),
        "{:?}",
        r.ports
    );
    assert_eq!(r.rebuilds(), 0.0, "{:?}", r.metrics);
    assert!(r.sum("sync.ports_patched", None) >= 1.0, "{:?}", r.metrics);
    assert!(
        taken
            .iter()
            .any(|&k| r.sum("sync.ports_patched", Some(k)) >= 1.0)
    );
    assert_eq!(r.sum("hier.builds", None), 1.0, "{:?}", r.metrics);
}

/// A buffer move with a punch that the search does not keep is taken back at the checkpoint
/// (`engine.never_better`: no pass is better than the start): the port is gone from the design,
/// which is the design before the run but for the resize of the driver, the timer patched the
/// punch and its undo with no rebuild, and the hierarchy index is not built again. Mutation:
/// leave the fault off and the move is kept.
#[test]
fn a_cross_module_buffer_move_with_a_punch_is_rolled_back() {
    let r = crossing_run(
        (10, 4, 6),
        0.5,
        Some(sc_opt::hooks::EngineFault::NeverBetter.into()),
    );
    let tried = r.rounds_of("buffer", "worse");
    assert!(
        tried
            .iter()
            .any(|&k| r.sum("sync.ports_patched", Some(k)) >= 1.0),
        "{}",
        r.out
    );
    // The punch and its undo are two patches, and nothing of the run is left.
    assert!(r.sum("sync.ports_patched", None) >= 2.0, "{:?}", r.metrics);
    // Only the resize of the driver, which the checkpoint of the first pass keeps, is left.
    assert!(
        r.changed.iter().all(|l| l.starts_with("top: inst d ")),
        "{:?}",
        r.changed
    );
    assert!(
        !r.ports.iter().any(|p| p.starts_with("sc_hfn")),
        "{:?}",
        r.ports
    );
    assert_eq!(r.rebuilds(), 0.0, "{:?}", r.metrics);
    assert_eq!(r.sum("hier.builds", None), 1.0, "{:?}", r.metrics);
}

/// The phases `restructure` and `recovery` through `optimize`: the preset of the stage `placed`
/// has `restructure` by default, after `design_rules` and `setup`, and not with
/// `opt.restructure.enabled` off; no other preset has it; every preset ends with `recovery` by
/// default, and not with `opt.recovery.enabled` off; a phase named in `phases` runs whatever
/// the knob says and reports its figures.
#[test]
fn the_phase_restructure_runs_by_its_knob_or_by_name() {
    let v = format!(
        "module top (input clk, input a, input b, input c, output z);\n  wire w, n1, n2;\n  \
         {BUF} d (.A(a), .X(w));\n  {NAND} g0 (.A(w), .B(b), .Y(n1));\n  \
         {NAND} g1 (.A(n1), .B(c), .Y(n2));\n  {DFF} f (.CLK(clk), .D(n2), .Q(z));\nendmodule\n"
    );
    let s = "create_clock -name clk -period 0.05 [get_ports clk]\n\
             set_input_delay 0 -clock clk [get_ports {a b c}]\n\
             set_input_transition 0.02 [get_ports {a b c}]\n\
             set_output_delay 0 -clock clk [get_ports z]\n";
    let names = |out: &Value| -> Vec<String> {
        out["phases"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["phase"].as_str().unwrap().to_owned())
            .collect()
    };
    let optimize = |c: &mut Ctx, reg: &sc_app::Registry, params: Value| {
        call(reg, c, "optimize", params)
            .unwrap_or_else(|e| panic!("{}: {}", e.code().as_str(), e.message))
    };
    // With both knobs off the preset has `design_rules` and `setup` only.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, s, false);
    knob(&mut c, "opt.restructure.enabled", KnobValue::Bool(false));
    knob(&mut c, "opt.recovery.enabled", KnobValue::Bool(false));
    let out = optimize(&mut c, &reg, json!({}));
    assert_eq!(names(&out), ["design_rules", "rebuffer", "setup"]);
    // Each knob takes its own phase out.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, s, false);
    knob(&mut c, "opt.restructure.enabled", KnobValue::Bool(false));
    let out = optimize(&mut c, &reg, json!({}));
    assert_eq!(
        names(&out),
        ["design_rules", "rebuffer", "setup", "recovery"]
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, s, false);
    knob(&mut c, "opt.recovery.enabled", KnobValue::Bool(false));
    let out = optimize(&mut c, &reg, json!({}));
    assert_eq!(
        names(&out),
        ["design_rules", "rebuffer", "setup", "restructure"]
    );
    // By default the preset of `placed` has both, `restructure` in that preset only.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, s, false);
    let out = optimize(&mut c, &reg, json!({}));
    assert_eq!(
        names(&out),
        [
            "design_rules",
            "rebuffer",
            "setup",
            "restructure",
            "recovery"
        ]
    );
    let rec = &out["phases"][4]["recovery"];
    assert!(rec["stop"].is_string(), "{rec}");
    assert!(rec["start"]["area_um2"].as_f64().unwrap() > 0.0, "{rec}");
    let r = &out["phases"][3]["restructure"];
    assert!(f(&r["start"]["wns_ps"]) < 0.0, "{r}");
    assert!(r["start"]["area_um2"].as_f64().unwrap() > 0.0, "{r}");
    let stop = r["stop"].as_str().unwrap();
    assert!(
        ["no_gain", "rules", "no_gate", "limit"].contains(&stop),
        "{r}"
    );
    assert_eq!(
        r["kept_rounds"].as_u64().unwrap()
            + r["undone_rounds"].as_u64().unwrap()
            + u64::from(stop == "no_gate"),
        r["rounds"].as_array().unwrap().len() as u64,
        "{r}"
    );
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, s, false);
    let out = optimize(&mut c, &reg, json!({"stage": "post_cts"}));
    assert_eq!(names(&out), ["design_rules", "setup", "hold", "recovery"]);
    // Named in `phases`, each runs with its knob off.
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_v(dir.path(), &v, s, false);
    knob(&mut c, "opt.restructure.enabled", KnobValue::Bool(false));
    knob(&mut c, "opt.recovery.enabled", KnobValue::Bool(false));
    let out = optimize(&mut c, &reg, json!({"phases": ["restructure"]}));
    assert_eq!(names(&out), ["restructure"]);
    assert!(out["phases"][0]["restructure"]["stop"].is_string(), "{out}");
    let out = optimize(&mut c, &reg, json!({"phases": ["recovery"]}));
    assert_eq!(names(&out), ["recovery"]);
    assert!(out["phases"][0]["recovery"]["stop"].is_string(), "{out}");
}
