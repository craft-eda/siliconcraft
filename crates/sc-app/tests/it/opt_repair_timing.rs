//! `opt.repair_timing` on placed sky130 netlists (needs `SC_SKY130_HD`): the worst slack
//! improves by resizing the weak driver of a loaded net, a round that makes hold worse is
//! undone, sequential and clock stages are never resized, the work of a round follows the
//! window and the result is the same at 1, 8 and 16 threads.
#![allow(
    clippy::unwrap_used,
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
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
    let reg = registry();
    let mut c = ctx(&reg, None, true);
    knob(&mut c, "timing.wire", KnobValue::Str("steiner".into()));
    knob(
        &mut c,
        "timing.delay_calc",
        KnobValue::Str("correlate".into()),
    );
    let (v, s) = (dir.join("d.v"), dir.join("d.sdc"));
    std::fs::write(&v, design(n, full)).unwrap();
    std::fs::write(&s, sdc(period, extra)).unwrap();
    call(&reg, &mut c, "io.read_verilog", json!({"files": [v]})).unwrap();
    call(&reg, &mut c, "io.read_sdc", json!({"files": [s]})).unwrap();
    call(&reg, &mut c, "design.uniquify", json!({})).unwrap();
    call(
        &reg,
        &mut c,
        "floorplan.init",
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0,
               "site": "unithd", "io_layers_horizontal": ["met3"],
               "io_layers_vertical": ["met2"], "pins": "even"}),
    )
    .unwrap();
    call(&reg, &mut c, "place.global", json!({"init": "center"})).unwrap();
    call(&reg, &mut c, "place.legalize", json!({"scope": "all"})).unwrap();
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
    assert_eq!(last["kept"], false, "{out}");
    assert!(out["undone_rounds"].as_u64().unwrap() >= 1, "{out}");
    let kept: Vec<&Value> = rounds.iter().filter(|r| r["kept"] == true).collect();
    assert_eq!(out["end"], kept.last().unwrap()["after"], "{out}");
    assert!(codes(&mut c).contains(&"OPT0047".to_owned()));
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
    assert!(cs.contains(&"OPT0048".to_owned()), "{cs:?}");
    assert!(f(&out["start"]["hold_wns_ps"]) > 0.0, "{out}");
    assert_eq!(out["kept_rounds"], 0, "{out}");
    assert!(out["undone_rounds"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(cell(&c, "d"), BUF);
    assert_eq!(out["end"], out["start"], "{out}");
}

#[test]
fn sequential_and_clock_stages_are_never_resized() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start_with(dir.path(), 60, 0.3, "", true);
    knob(&mut c, "opt.repair_timing.window", KnobValue::Float(1.0e6));
    let out = run(&reg, &mut c, 1, json!({}));
    eprintln!("{out}");
    // `fs` drives 60 flop inputs and `x` takes the clock as data: both are on violating paths.
    assert_eq!(cell(&c, "fs"), DFF);
    assert_eq!(cell(&c, "x"), NAND);
    assert!(
        out["left_out"]["sequential"].as_u64().unwrap() >= 1,
        "{out}"
    );
    assert!(out["left_out"]["clock"].as_u64().unwrap() >= 1, "{out}");
}

/// The work of a round follows the window: a narrow window reads fewer endpoints than a wide
/// one, and a stage that many paths share is read once.
#[test]
fn the_work_of_a_round_follows_the_window() {
    let mut endpoints = Vec::new();
    for window in [0.0, 1.0e6] {
        let dir = tempfile::tempdir().unwrap();
        let (reg, mut c) = start(dir.path(), 60, 1.0, "");
        knob(&mut c, "opt.repair_timing.window", KnobValue::Float(window));
        knob(&mut c, "opt.repair_timing.rounds", KnobValue::Int(1));
        let out = run(&reg, &mut c, 1, json!({}));
        let r = &out["rounds"][0];
        assert_eq!(r["stages"], 1, "{out}");
        endpoints.push(r["endpoints"].as_u64().unwrap());
    }
    assert!(endpoints[0] < endpoints[1], "{endpoints:?}");
}

/// With `legalize_changed` the resized cells are placed and the design is timed again.
#[test]
fn legalize_changed_places_the_resized_cells() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c) = start(dir.path(), 60, 1.0, "");
    let out = run(&reg, &mut c, 1, json!({"legalize_changed": true}));
    assert!(out["upsized"].as_u64().unwrap() >= 1, "{out}");
    assert_eq!(out["legalized"]["cells"], 1, "{out}");
    assert!(out["after_placement"].is_object(), "{out}");
    assert_eq!(out["undone"], false, "{out}");
    assert_ne!(cell(&c, "d"), BUF);
    let cs = codes(&mut c);
    assert!(!cs.contains(&"OPT0051".to_owned()), "{cs:?}");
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
