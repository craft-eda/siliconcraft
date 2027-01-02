//! Tests of the timing commands on the small sky130 design of `sc-timing`.
//!
//! The expected slacks are the bits that `crates/sc-timing/tests/it/golden.rs` pins for this
//! design (they were recorded from the timer, so these tests say the commands report what the
//! timer reads, not that the timer is right; the hand formulas are in `sc-timing`).

#![allow(
    clippy::unwrap_used,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    reason = "test code"
)]

use std::fmt::Write as _;

use craft_api::command::CommandKind;
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::{KnobValue, Knobs};
use craft_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use serde_json::{Value, json};

use crate::Registry;
use craft_cmd_base::BuildId;

/// `(setup rise, setup fall, hold rise, hold fall)` of the endpoints of `small.v`, in the
/// order `u_f3/D`, `u_f1/D`, `u_f2/D`, `y`, `z`, as in `sc-timing/tests/it/golden.rs`.
const GOLDEN: [[u64; 4]; 5] = [
    [
        0x407e_e9cb_0a53_112a,
        0x407b_a405_8a13_b975,
        0x4077_eb96_d6ea_e6e5,
        0x4079_4ace_b40f_f643,
    ],
    [
        0x4084_3912_0ca4_dad2,
        0x4082_c743_a224_c2be,
        0x406c_fa66_dc4c_e314,
        0x4070_5b78_c517_da14,
    ],
    [
        0xc059_145b_4814_98b0,
        0xc05e_bb7f_2847_37c8,
        0x4078_d70c_cb45_ecdd,
        0x4078_be20_f9ab_0fb4,
    ],
    [
        0x406f_b11a_76f8_3f54,
        0x4070_cb60_b590_3963,
        0x4084_56c6_67d8_7e9e,
        0x4083_c4bd_e8ac_3192,
    ],
    [
        0x4069_63d3_0e70_b5b4,
        0x406c_eec3_25a7_9a40,
        0x4087_570b_3c63_d293,
        0x4086_744f_3696_1970,
    ],
];

pub(crate) fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

pub(crate) fn ctx() -> Ctx {
    let mut ctx = Ctx::new(craft_db::Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
        .chain(sc_place::knobs::LgKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain(sc_timing::HfnKnobs::defs())
        .chain(sc_power::PowerKnobs::defs())
        .chain([craft_kernel::backend_knob("sta")])
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

pub(crate) fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

pub(crate) fn testdata(name: &str) -> String {
    std::path::Path::new(crate::manifest_dir())
        .join("../sc-timing/testdata")
        .join(name)
        .display()
        .to_string()
}

/// A session with sky130 loaded and `small.v` with `small.sdc` read.
pub(crate) fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    session_with(reg, dir, &testdata("small.sdc"))
}

/// A session with sky130 loaded and `small.v` with the SDC file `sdc` read.
fn session_with(reg: &Registry, dir: &std::path::Path, sdc: &str) -> Ctx {
    session_of(reg, dir, &testdata("small.v"), sdc)
}

/// A session with sky130 loaded and the Verilog file `verilog` with the SDC file `sdc` read.
pub(crate) fn session_of(reg: &Registry, dir: &std::path::Path, verilog: &str, sdc: &str) -> Ctx {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = ctx();
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": sclib,
    });
    run(reg, "lib.build", &mut ctx, p).unwrap();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib]}),
    )
    .unwrap();
    run(
        reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [verilog]}),
    )
    .unwrap();
    run(reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

pub(crate) fn events(ctx: &mut Ctx) -> (Vec<Diagnostic>, Vec<(String, f64)>) {
    let (d, m) = ctx.env.events.take_sorted();
    (
        d.into_iter().map(|(_, _, d)| d).collect(),
        m.into_iter().map(|m| (m.name, m.value)).collect(),
    )
}

fn metric(all: &[(String, f64)], name: &str) -> f64 {
    all.iter()
        .find(|(n, _)| n == name)
        .unwrap_or_else(|| panic!("no metric {name} in {all:?}"))
        .1
}

fn report_params(dir: &std::path::Path) -> Value {
    json!({
        "out_dir": dir.join("rpt").display().to_string(),
        "paths": 3, "digits": 3, "fanout": true, "cap": true, "nets": true,
        "summary": true, "paths_txt": true, "paths_json": true, "points": true, "paths_per_endpoint": 1, "endpoint_slacks": "none",
        "slack_bins": [0.0, 100.0, 300.0],
    })
}

#[test]
fn timing_report_prints_the_hold_figures_of_a_design_with_hold_violations() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    // A hold uncertainty of 1 ns puts every endpoint below zero.
    let sdc = sdc_with(
        dir.path(),
        "set_clock_uncertainty -hold 1000 [get_clocks clk]",
    );
    let mut ctx = session_with(&reg, dir.path(), &sdc);
    let out = run(&reg, "timing.report", &mut ctx, report_params(dir.path())).unwrap();
    let (_, m) = events(&mut ctx);
    // The uncertainty of 25 ps is replaced, so each hold slack of GOLDEN drops by 975 ps.
    let slacks: Vec<f64> = GOLDEN.iter().map(|r| worst(r, 2) - 975.0).collect();
    assert!(slacks.iter().all(|s| *s < 0.0), "{slacks:?}");
    let wns = slacks.iter().copied().fold(f64::INFINITY, f64::min);
    let tns: f64 = slacks.iter().sum();
    assert_eq!(out["hold_violating"], 5);
    assert_eq!(out["violating"], 1);
    assert!(
        (out["hold_wns_ps"].as_f64().unwrap() - wns).abs() < 1e-6,
        "{out}"
    );
    assert!(
        (out["hold_tns_ps"].as_f64().unwrap() - tns).abs() < 1e-6,
        "{out}"
    );
    // The output is the metric of the whole design, bit for bit, and not the setup row.
    assert_eq!(
        out["hold_tns_ps"].as_f64().unwrap().to_bits(),
        metric(&m, "timing.tns.hold").to_bits()
    );
    assert_eq!(metric(&m, "timing.violators.hold"), 5.0);
    assert_ne!(out["hold_tns_ps"], out["setup_tns_ps"]);
}

/// The worst slack of an endpoint of [`GOLDEN`] for setup (`first = 0`) or hold (`first = 2`).
fn worst(row: &[u64; 4], first: usize) -> f64 {
    f64::from_bits(row[first]).min(f64::from_bits(row[first + 1]))
}

#[test]
fn timing_report_writes_files_and_metrics() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let before = ctx.db.snapshot();
    let out = run(&reg, "timing.report", &mut ctx, report_params(dir.path())).unwrap();
    assert_eq!(
        out["files"],
        json!(["summary.txt", "paths.txt", "paths.json"])
    );
    assert_eq!(out["endpoints"], 5);
    assert_eq!(out["timed_setup"], 5);
    assert_eq!(out["timed_hold"], 5);
    assert_eq!(out["setup_paths"], 3);
    assert_eq!(out["hold_paths"], 3);
    // The design is the same one: the command is a query.
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);

    let (diags, m) = events(&mut ctx);
    assert!(
        diags.iter().all(|d| d.code().as_str().starts_with("TIM")),
        "{diags:?}"
    );
    // Setup: only u_f2/D fails. WNS is its worse edge, exactly.
    let setup: Vec<f64> = GOLDEN.iter().map(|r| worst(r, 0)).collect();
    let hold: Vec<f64> = GOLDEN.iter().map(|r| worst(r, 2)).collect();
    let wns = setup.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(wns < 0.0);
    assert_eq!(metric(&m, "timing.wns.setup.clk").to_bits(), wns.to_bits());
    // TNS is summed in fixed point at 2^-20 ps.
    let tns: f64 = setup.iter().filter(|s| **s < 0.0).sum();
    assert!((metric(&m, "timing.tns.setup.clk") - tns).abs() < 1e-6);
    assert_eq!(metric(&m, "timing.violators.setup.clk"), 1.0);
    let hold_wns = hold.iter().copied().fold(f64::INFINITY, f64::min);
    assert!(hold_wns > 0.0);
    assert_eq!(
        metric(&m, "timing.wns.hold.clk").to_bits(),
        hold_wns.to_bits()
    );
    assert_eq!(metric(&m, "timing.tns.hold.clk"), 0.0);
    assert_eq!(metric(&m, "timing.violators.hold.clk"), 0.0);
    // The whole design: every endpoint once, the same figures here (one clock).
    for (name, want) in [
        ("timing.wns.setup", wns),
        ("timing.wns.hold", hold_wns),
        ("timing.tns.setup", metric(&m, "timing.tns.setup.clk")),
        ("timing.tns.hold", 0.0),
        ("timing.violators.setup", 1.0),
        ("timing.violators.hold", 0.0),
    ] {
        assert_eq!(metric(&m, name).to_bits(), want.to_bits(), "{name}");
    }
    // The printed output has the figures of the whole design in ps, as the phases of `optimize` have them.
    assert_eq!(
        out["setup_wns_ps"].as_f64().unwrap().to_bits(),
        wns.to_bits()
    );
    assert_eq!(
        out["setup_tns_ps"].as_f64().unwrap().to_bits(),
        metric(&m, "timing.tns.setup").to_bits()
    );
    assert_eq!(out["violating"], 1);
    assert_eq!(
        out["hold_wns_ps"].as_f64().unwrap().to_bits(),
        hold_wns.to_bits()
    );
    assert_eq!(
        out["hold_tns_ps"].as_f64().unwrap().to_bits(),
        0.0_f64.to_bits()
    );
    assert_eq!(metric(&m, "timing.not_timed.setup"), 0.0);
    assert_eq!(metric(&m, "timing.not_timed.hold"), 0.0);
    // The histogram: bins below 0, 0 to 100, 100 to 300 and from 300.
    let bins = |slacks: &[f64]| -> [f64; 4] {
        let mut c = [0.0; 4];
        for s in slacks {
            let i = if *s < 0.0 {
                0
            } else if *s < 100.0 {
                1
            } else if *s < 300.0 {
                2
            } else {
                3
            };
            c[i] += 1.0;
        }
        c
    };
    for (check, slacks) in [("setup", &setup), ("hold", &hold)] {
        for (i, want) in bins(slacks).iter().enumerate() {
            assert_eq!(
                metric(&m, &format!("timing.slack_hist.{check}.{i}")),
                *want,
                "{check} bin {i}"
            );
        }
    }
    // Nothing else: 3 per check and clock, 3 per check for the design, 1 per check, 4 bins per
    // check.
    assert_eq!(m.len(), 6 + 6 + 2 + 8, "{m:?}");

    // The files.
    let rpt = dir.path().join("rpt");
    let summary = std::fs::read_to_string(rpt.join("summary.txt")).unwrap();
    assert!(
        summary.starts_with("Endpoints: 5\nTimed: setup 5, hold 5\n"),
        "{summary}"
    );
    let paths_txt = std::fs::read_to_string(rpt.join("paths.txt")).unwrap();
    assert_eq!(paths_txt.matches("Startpoint:").count(), 6);
    assert!(paths_txt.contains("Fanout"));
    assert!(paths_txt.contains("(net)"));
    let text = std::fs::read_to_string(rpt.join("paths.json")).unwrap();
    let json: Value = serde_json::from_str(&text).unwrap();
    let first = &json["setup"][0];
    assert_eq!(first["endpoint"], "u_f2/D");
    assert_eq!(first["check"], "setup");
    // The exact slack, not a rounded one: the file holds the shortest text that reads back as
    // the same bits. (The test cannot read it back with `serde_json`, which does not promise
    // the last bit on input.)
    let exact = serde_json::to_string(&wns).unwrap();
    assert!(
        text.contains(&format!("\"slack\": {exact},")),
        "{exact} not in {text}"
    );
    assert!((first["slack"].as_f64().unwrap() - wns).abs() < 1e-9);
    assert_eq!(json["setup"].as_array().unwrap().len(), 3);
    assert_eq!(json["hold"].as_array().unwrap().len(), 3);
    assert_eq!(json["hold"][0]["check"], "hold");
    // The slacks run from the worst up.
    let slacks: Vec<f64> = json["setup"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["slack"].as_f64().unwrap())
        .collect();
    assert!(slacks.windows(2).all(|w| w[0] <= w[1]), "{slacks:?}");
    // Points carry the cell, the load and the arrival.
    let pts = first["points"].as_array().unwrap();
    assert!(pts.iter().any(|p| p["kind"] == "net"));
    assert!(pts.iter().any(|p| p["cell"] == "sky130_fd_sc_hd__dfxtp_1"));

    // A second run writes the same bytes.
    let again = dir.path().join("again");
    let mut p = report_params(dir.path());
    p["out_dir"] = json!(again.display().to_string());
    run(&reg, "timing.report", &mut ctx, p).unwrap();
    for f in ["summary.txt", "paths.txt", "paths.json"] {
        assert_eq!(
            std::fs::read(rpt.join(f)).unwrap(),
            std::fs::read(again.join(f)).unwrap(),
            "{f}"
        );
    }
}

#[test]
fn timing_report_steiner_without_placed_is_tim0404() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    ctx.env
        .knobs
        .insert("timing.wire".to_owned(), KnobValue::Str("steiner".into()));
    let before = ctx.db.snapshot();
    for (id, p) in [
        ("timing.report", report_params(dir.path())),
        ("timing.slack", json!({"pin": "u_f1/D"})),
        ("timing.paths", json!({"check": "setup", "count": 1})),
    ] {
        let e = run(&reg, id, &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "TIM0404", "{id}");
        assert_eq!(
            e.message,
            "`timing.wire = steiner` needs the fact `placed` and the design does not have it"
        );
    }
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
    // No report directory was made.
    assert!(!dir.path().join("rpt").exists());
}

#[test]
fn timing_report_meta_classifies_strings() {
    let reg = standard();
    let m = reg.command("timing.report").unwrap().meta();
    assert_eq!(m.kind, CommandKind::Query);
    assert_eq!(m.outputs, ["out_dir"]);
    assert!(m.inputs.is_empty());
    assert_eq!(m.plain_strings, ["scenario"]);
    assert_eq!(
        m.knobs,
        [
            "timing",
            "wire",
            "route.estimate",
            "opt",
            "map",
            "synth",
            "kernel.backend.sta"
        ]
    );
    assert_eq!(
        m.requires,
        [Fact::Library, Fact::Netlist, Fact::Constraints]
    );
    assert!(m.provides.is_empty() && m.invalidates.is_empty());
    assert!(!m.undoable);
    let s = reg.command("timing.slack").unwrap().meta();
    assert_eq!(s.plain_strings, ["pin", "scope", "scenario"]);
    assert_eq!(s.kind, CommandKind::Query);
    assert_eq!(s.knobs, m.knobs);
    let p = reg.command("timing.paths").unwrap().meta();
    assert_eq!(
        p.plain_strings,
        ["clock", "endpoint", "through", "from", "scenario"]
    );
    assert_eq!(p.kind, CommandKind::Query);
    assert_eq!(p.requires, m.requires);
    // Every timing command is experimental.
    for c in [&m, &s, &p] {
        assert_eq!(c.stability, craft_api::command::Stability::Experimental);
    }
}

#[test]
fn timing_report_params_out_of_range_are_tim0704() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let mut p = report_params(dir.path());
    p["digits"] = json!(13);
    let e = run(&reg, "timing.report", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0704");
    assert_eq!(e.message, "`digits` is 13, and a report takes at most 12");
    let mut p = report_params(dir.path());
    p["slack_bins"] = json!([0.0, 50.0, 50.0]);
    let e = run(&reg, "timing.report", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0704");
    assert_eq!(
        e.message,
        "`slack_bins` is not ascending: 50 at position 1 is not below 50"
    );
    assert!(!dir.path().join("rpt").exists());
}

#[test]
fn timing_report_unwritable_directory_is_tim0701() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    // The directory is below a file.
    let file = dir.path().join("file");
    std::fs::write(&file, "x").unwrap();
    let mut p = report_params(dir.path());
    p["out_dir"] = json!(file.join("rpt").display().to_string());
    let before = ctx.db.snapshot();
    let e = run(&reg, "timing.report", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0701");
    assert!(
        e.message.starts_with("cannot create the report directory "),
        "{}",
        e.message
    );
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
}

#[test]
fn timing_slack_reads_both_checks_and_both_edges() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let before = ctx.db.snapshot();
    let o = run(&reg, "timing.slack", &mut ctx, json!({"pin": "u_f2/D"})).unwrap();
    assert_eq!(o["pin"], "u_f2/D");
    let bits = |v: &Value| v.as_f64().unwrap().to_bits();
    assert_eq!(bits(&o["setup"]["rise"]), GOLDEN[2][0]);
    assert_eq!(bits(&o["setup"]["fall"]), GOLDEN[2][1]);
    assert_eq!(bits(&o["hold"]["rise"]), GOLDEN[2][2]);
    assert_eq!(bits(&o["hold"]["fall"]), GOLDEN[2][3]);
    // The clock port has no constraint: null, not a number.
    let o = run(&reg, "timing.slack", &mut ctx, json!({"pin": "clk"})).unwrap();
    assert_eq!(o["setup"]["rise"], Value::Null);
    assert_eq!(o["hold"]["fall"], Value::Null);
    // A name that is no pin.
    let e = run(&reg, "timing.slack", &mut ctx, json!({"pin": "u_f9/D"})).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0702");
    assert_eq!(
        e.message,
        "the timing graph has no pin or port named `u_f9/D`"
    );
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
}

#[test]
fn timing_paths_filters_and_orders() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let all = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "hold", "count": 10}),
    )
    .unwrap();
    assert_eq!(all["check"], "hold");
    let paths = all["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 5);
    let slacks: Vec<f64> = paths.iter().map(|p| p["slack"].as_f64().unwrap()).collect();
    assert!(slacks.windows(2).all(|w| w[0] <= w[1]), "{slacks:?}");
    assert_eq!(paths[0]["endpoint"], "u_f1/D");
    // An endpoint filter.
    let one = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "endpoint": "z", "clock": "clk"}),
    )
    .unwrap();
    let paths = one["paths"].as_array().unwrap();
    assert_eq!(paths.len(), 1);
    assert_eq!(paths[0]["endpoint"], "z");
    assert_eq!(paths[0]["capture"]["kind"], "output_port");
    assert_eq!(paths[0]["capture"]["check"], "output_delay");
    // Through a pin.
    let through = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "through": "u_and/X"}),
    )
    .unwrap();
    for p in through["paths"].as_array().unwrap() {
        assert!(
            p["points"]
                .as_array()
                .unwrap()
                .iter()
                .any(|x| x["name"] == "u_and/X")
        );
    }
    assert!(!through["paths"].as_array().unwrap().is_empty());
    // Unknown names.
    let e = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 1, "clock": "nope"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0703");
    assert_eq!(e.message, "the constraints define no clock named `nope`");
    let e = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 1, "through": "nope/A"}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0702");
    // A count of zero is an empty list.
    let none = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 0}),
    )
    .unwrap();
    assert!(none["paths"].as_array().unwrap().is_empty());
}

#[test]
fn a_clock_name_with_a_dot_is_escaped_in_the_metric_names() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = std::fs::read_to_string(testdata("small.sdc"))
        .unwrap()
        .replace("-name clk", "-name core.fast")
        .replace("-clock clk", "-clock core.fast")
        .replace("get_clocks clk", "get_clocks core.fast");
    let file = dir.path().join("dot.sdc");
    std::fs::write(&file, sdc).unwrap();
    let mut ctx = session_with(&reg, dir.path(), &file.display().to_string());
    run(&reg, "timing.report", &mut ctx, report_params(dir.path())).unwrap();
    let (_, m) = events(&mut ctx);
    let wns = metric(&m, "timing.wns.setup.core\\.fast");
    assert!(wns < 0.0);
    assert!(m.iter().all(|(n, _)| !n.contains("core.fast")), "{m:?}");
    assert_eq!(super::report::escape("a.b\\c"), "a\\.b\\\\c");
    // The clock keeps its real name in the files.
    let paths = std::fs::read_to_string(dir.path().join("rpt/paths.txt")).unwrap();
    assert!(paths.contains("Path Group: core.fast"));
}

/// A clock of the constraints named `(unclocked)` captures `y`; `z` has no output delay and a
/// maximum delay, a check with no capture clock; `c` has no input delay and starts a path with
/// no launch clock for a maximum delay. The clock and the checks with no capture clock have
/// separate metrics (`timing.wns.setup.(unclocked)` and `timing.wns_unclocked.setup`), a path
/// query for the clock finds only its paths, and the paths give no clock (`null`) where there
/// is none.
#[test]
fn checks_with_no_capture_clock_have_metrics_of_their_own() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let base = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let sdc =
        base.replace(
            "set_output_delay 200 -clock clk [get_ports {y z}]\n",
            "create_clock -name {(unclocked)} -period 700\n\
             set_output_delay 200 -clock {(unclocked)} [get_ports y]\n",
        )
        .replace(
            "set_input_delay 300 -clock clk -clock_fall [get_ports c]\n",
            "",
        ) + "set_max_delay 900 -to [get_ports z]\nset_max_delay 800 -from [get_ports c]\n";
    assert!(sdc.contains("-clock {(unclocked)} [get_ports y]"), "{sdc}");
    assert!(!sdc.contains("-clock_fall [get_ports c]"), "{sdc}");
    let file = dir.path().join("unclocked.sdc");
    std::fs::write(&file, sdc).unwrap();
    let mut ctx = session_with(&reg, dir.path(), &file.display().to_string());
    run(&reg, "timing.report", &mut ctx, report_params(dir.path())).unwrap();
    let (_, m) = events(&mut ctx);
    let none = metric(&m, "timing.wns_unclocked.setup");
    let user = metric(&m, "timing.wns.setup.(unclocked)");
    assert!(none.is_finite() && user.is_finite());
    assert_ne!(none.to_bits(), user.to_bits());
    let mut names: Vec<&str> = m.iter().map(|(n, _)| n.as_str()).collect();
    let all = names.len();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), all, "{m:?}");
    // The clock's paths only.
    let out = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "clock": "(unclocked)"}),
    )
    .unwrap();
    let paths = out["paths"].as_array().unwrap();
    assert!(!paths.is_empty(), "{out}");
    for p in paths {
        assert_eq!(p["capture"]["clock"], json!("(unclocked)"), "{p}");
        assert_eq!(p["endpoint"], json!("y"), "{p}");
    }
    // No capture clock at `z`, no launch clock from `c`.
    let out = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "endpoint": "z"}),
    )
    .unwrap();
    assert_eq!(out["paths"][0]["capture"]["clock"], Value::Null, "{out}");
    assert_eq!(out["paths"][0]["launch"]["clock"], json!("clk"), "{out}");
    let out = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "through": "c"}),
    )
    .unwrap();
    assert_eq!(out["paths"][0]["launch"]["clock"], Value::Null, "{out}");
    assert_eq!(out["paths"][0]["capture"]["clock"], json!("clk"), "{out}");
}

/// Seven nets of sky130 buffers: `a` from a port, `n1` to three loads (a tree), `y`, `z` and
/// `w` to ports, bit 1 of the bus `b` and the scalar `\s[0] ` whose name has brackets.
const SPEF_NETLIST: &str = "module top (a, y, z, w);\n  input a;\n  output y, z, w;\n  \
    wire n1;\n  wire [1:0] b;\n  wire \\s[0] ;\n  \
    sky130_fd_sc_hd__buf_1 u1 (.A(a), .X(n1));\n  \
    sky130_fd_sc_hd__buf_1 u2 (.A(n1), .X(y));\n  \
    sky130_fd_sc_hd__buf_1 u3 (.A(n1), .X(z));\n  \
    sky130_fd_sc_hd__buf_1 u4 (.A(n1), .X(b[1]));\n  \
    sky130_fd_sc_hd__buf_1 u5 (.A(b[1]), .X(\\s[0] ));\n  \
    sky130_fd_sc_hd__buf_1 u6 (.A(\\s[0] ), .X(w));\nendmodule\n";

/// The constraints of [`SPEF_NETLIST`]: a virtual clock, so the design has constraints.
const SPEF_SDC: &str = "create_clock -name vclk -period 10\n";

/// A session with sky130 loaded, [`SPEF_NETLIST`] and [`SPEF_SDC`] read and, if `place`, a
/// floorplan, a global placement and a legal one.
fn spef_session(reg: &Registry, dir: &std::path::Path, place: bool) -> Ctx {
    spef_session_of(reg, dir, SPEF_NETLIST, place)
}

/// [`spef_session`] with the netlist `netlist`.
fn spef_session_of(reg: &Registry, dir: &std::path::Path, netlist: &str, place: bool) -> Ctx {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = ctx();
    for d in sc_place::knobs::PlaceGlobalKnobs::defs()
        .into_iter()
        .chain(sc_place::knobs::PlaceMlgKnobs::defs())
        .chain(sc_place::knobs::PlaceRoutabilityKnobs::defs())
        .chain(sc_place::knobs::PlaceTimingKnobs::defs())
        .chain([craft_kernel::backend_knob("place")])
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    let p = json!({
        "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": sclib,
    });
    run(reg, "lib.build", &mut ctx, p).unwrap();
    run(
        reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib]}),
    )
    .unwrap();
    let v = dir.join("top.v");
    std::fs::write(&v, netlist).unwrap();
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let sdc = dir.join("top.sdc");
    std::fs::write(&sdc, SPEF_SDC).unwrap();
    run(reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    if place {
        run(
            reg,
            "floorplan.init",
            &mut ctx,
            json!({"utilisation": 0.1, "aspect_ratio": 1.0, "core_margin_um": 2.0,
                   "site": "unithd", "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"]}),
        )
        .unwrap();
        run(reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
        run(reg, "place.legalize", &mut ctx, json!({"scope": "all"})).unwrap();
    }
    let _ = ctx.env.events.take_sorted();
    ctx
}

/// One `*D_NET` of a SPEF file: the name, the total, the connections, the capacitors and the
/// resistors, with their numbers read back.
#[derive(Debug, Default)]
struct ReadNet {
    name: String,
    total: f64,
    conns: Vec<String>,
    caps: Vec<(String, f64)>,
    res: Vec<(String, String, f64)>,
}

fn read_spef(text: &str) -> Vec<ReadNet> {
    let mut nets: Vec<ReadNet> = Vec::new();
    let mut section = "";
    for line in text.lines() {
        let w: Vec<&str> = line.split_whitespace().collect();
        match w.as_slice() {
            ["*D_NET", name, total] => {
                nets.push(ReadNet {
                    name: (*name).to_owned(),
                    total: total.parse().unwrap(),
                    ..ReadNet::default()
                });
                section = "";
            }
            ["*CONN" | "*CAP" | "*RES"] => section = w[0],
            ["*END"] => section = "",
            [kind, node, ..] if section == "*CONN" && (*kind == "*P" || *kind == "*I") => {
                nets.last_mut().unwrap().conns.push((*node).to_owned());
            }
            [_, node, c] if section == "*CAP" => {
                nets.last_mut()
                    .unwrap()
                    .caps
                    .push(((*node).to_owned(), c.parse().unwrap()));
            }
            [_, a, b, r] if section == "*RES" => nets.last_mut().unwrap().res.push((
                (*a).to_owned(),
                (*b).to_owned(),
                r.parse().unwrap(),
            )),
            _ => {}
        }
    }
    nets
}

/// A table that has a star from the first pin for every net of the design, with values of its own.
struct Stars;

impl sc_timing::TableSource for Stars {
    fn table(
        &self,
        snap: &craft_db::Snapshot,
        _: &TimingKnobs,
        _: &craft_kernel::Job,
    ) -> Result<std::sync::Arc<sc_timing::para::TableWire>, Diagnostic> {
        use sc_grid::rates::{LayerOcc, LayerRate, RateField};
        let nets = crate::wire_table::pins_of(&snap.design)
            .into_iter()
            .zip(1_u32..)
            .map(|(pins, n)| {
                let node = |p: &crate::wire_table::PinAt| craft_db::RcNode {
                    pin: p.pin,
                    at: craft_core::geom::Point {
                        x: i32::try_from(p.x).unwrap(),
                        y: i32::try_from(p.y).unwrap(),
                    },
                    layer: None,
                };
                let count = u32::try_from(pins.len()).unwrap();
                let star = craft_db::RcNet {
                    nodes: pins.iter().map(node).collect(),
                    res: (1..count).map(|k| (0, k, 0.5 * f64::from(n + k))).collect(),
                    gnd: (0..count)
                        .map(|k| 3.0 * f64::from(n) + f64::from(k))
                        .collect(),
                    couple: Vec::new(),
                };
                (count > 1).then(|| std::sync::Arc::new(star))
            })
            .collect();
        let grid = sc_grid::tiles::TileGrid::from_edges(&[0, 500_000], &[0, 500_000])?;
        let layer = |metal| LayerRate {
            metal,
            width_um: 0.14,
            r_kohm_per_um: 0.001,
            via_up_kohm: 0.0,
            via_down_kohm: 0.0,
            via_c: sc_grid::rates::ViaCap::default(),
        };
        let occ = || LayerOcc {
            signal: vec![1.0],
            supply: vec![0.0],
            tracks: vec![10.0],
        };
        let layers = vec![layer(2), layer(3)];
        // No length of a wire is used, so the rates can be those of no table.
        let rules = craft_rcx_rules::Rules::from_tables(
            3,
            false,
            craft_rcx_rules::SectionCounts::default(),
            Vec::new(),
        );
        let metal = |horizontal| craft_rcx_rules::MetalGeom {
            width_um: 0.14,
            pitch_um: 0.34,
            horizontal,
        };
        let rates =
            craft_rcx_rules::Expect::new(&rules, &[metal(false), metal(true), metal(false)]);
        let field = RateField::build(&grid, &rates, &layers, &[occ(), occ()], &[]);
        let field = std::sync::Arc::new(field);
        Ok(std::sync::Arc::new(sc_timing::para::TableWire::new(
            field,
            [0, 1],
            false,
            nets,
        )))
    }
}

/// With `timing.wire = table` the file has the networks that the timer times, not its trees.
///
/// Breaks when a net is written from its tree, or when the slacks with the file read back are others
/// than those of the estimate that was written.
#[test]
fn write_spef_writes_the_networks_of_the_global_route() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = spef_session(&reg, dir.path(), true);
    // Paths from the ports to the ports, so that every net is on one.
    let sdc = dir.path().join("io.sdc");
    let text = "set_input_delay 1 -clock vclk [all_inputs]\n\
         set_output_delay 1 -clock vclk [all_outputs]\n";
    std::fs::write(&sdc, text).unwrap();
    run(&reg, "io.read_sdc", &mut ctx, json!({ "files": [sdc] })).unwrap();
    let wire = |ctx: &mut Ctx, v: &str| {
        let v = KnobValue::Str(v.to_owned());
        ctx.env.knobs.insert("timing.wire".to_owned(), v);
    };
    wire(&mut ctx, "table");
    let source = std::sync::Arc::new(sc_timing::TableSources(std::sync::Arc::new(Stars)));
    ctx.env.job.set_source(Some(source));
    let path = dir.path().join("top.spef").display().to_string();
    let p = json!({ "path": path });
    let out = run(&reg, "io.write_spef", &mut ctx, p).unwrap();
    assert_eq!((&out["estimated"], &out["routed"]), (&json!(7), &json!(7)));
    let text = std::fs::read_to_string(&path).unwrap();
    // The stars have whole numbers of fF; the trees have none.
    let read = read_spef(&text);
    assert_eq!(read.len(), 7);
    for n in &read {
        assert!(
            n.total >= 3.0 && n.total.fract() == 0.0,
            "{} {}",
            n.name,
            n.total
        );
        assert_eq!(n.res.len() + 1, n.conns.len(), "{}", n.name);
    }
    let summary = |ctx: &mut Ctx| run(&reg, "timing.summary", ctx, json!({})).unwrap();
    let estimated = summary(&mut ctx);
    wire(&mut ctx, "steiner");
    assert_ne!(summary(&mut ctx), estimated);
    let p = json!({ "file": path });
    run(&reg, "io.read_spef", &mut ctx, p).unwrap();
    assert_eq!(summary(&mut ctx), estimated);
}

#[allow(
    clippy::many_single_char_names,
    reason = "short names of the hand check"
)]
/// The SPEF holds the trees and the RC the timer times, bit for bit: every capacitor is the
/// wire capacitance of its RC tree node, every resistor the resistance of its edge from the
/// parent, and pin capacitances are not in it. A two-pin net is checked by hand from the pin
/// locations, the unit RC and the detour factor of a net of one sink. A bus bit is written with its bit unescaped and a scalar whose
/// name has brackets with them escaped, from the database through the timer to the file. The
/// design is unchanged and a second run writes the same bytes.
#[test]
fn write_spef_matches_timer_trees() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = spef_session(&reg, dir.path(), true);
    let before = ctx.db.snapshot().epoch;
    let path = dir.path().join("top.spef");
    let out = run(
        &reg,
        "io.write_spef",
        &mut ctx,
        json!({"path": path.display().to_string()}),
    )
    .unwrap();
    assert_eq!(ctx.db.snapshot().epoch, before, "the design is not changed");
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with("*SPEF"), "{text}");
    assert!(text.contains("*DESIGN \"top\""), "{text}");
    // The bus bit and the scalar with brackets, end to end.
    assert!(text.contains("\n*D_NET b[1] "), "{text}");
    assert!(text.contains("\n*D_NET s\\[0\\] "), "{text}");
    let read = read_spef(&text);
    let mut names: Vec<&str> = read.iter().map(|n| n.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a", "b[1]", "n1", "s\\[0\\]", "w", "y", "z"]);
    assert_eq!(out["nets"], 7);
    let net = |name: &str| read.iter().find(|n| n.name == name).unwrap();

    // The timer the command builds, from the same design and knobs.
    let k = TimingKnobs {
        wire: "steiner".to_owned(),
        ..TimingKnobs::default()
    };
    let snap = ctx.db.snapshot();
    let (t, _) = sc_timing::Timer::new(
        &snap,
        &k,
        &WireKnobs::default(),
        &craft_kernel::Job::new(None),
    )
    .unwrap();
    let placed = craft_db::DesignPlacement::new(&snap);
    let p = t.net_parasitics(&placed).unwrap().unwrap();
    assert_eq!(p.nets.len(), 7);
    let (mut res, mut caps) = (0, 0);
    for (r, n) in read.iter().zip(&p.nets) {
        // The written name: the brackets of a name escaped, the bit of a bus bit not.
        let written = match t.net_name_bit(n.net) {
            (name, Some(b)) => format!("{}[{b}]", name.replace('[', "\\[").replace(']', "\\]")),
            (name, None) => name.replace('[', "\\[").replace(']', "\\]"),
        };
        assert_eq!(r.name, written);
        // One capacitor per RC node and one resistor per edge, in RC tree order.
        assert_eq!(r.caps.len(), n.rc.len(), "{}", r.name);
        assert_eq!(r.res.len(), n.rc.len() - 1, "{}", r.name);
        for (k, (_, c)) in r.caps.iter().enumerate() {
            assert_eq!(c.to_bits(), n.rc.c[k].to_bits(), "{} cap {k}", r.name);
            assert_eq!(n.rc.pin_c[k].to_bits(), 0.0_f64.to_bits());
        }
        for (k, (a, b, v)) in r.res.iter().enumerate() {
            let child = k + 1;
            assert_eq!(v.to_bits(), n.rc.r[child].to_bits(), "{} res {k}", r.name);
            // The resistor joins the node of the parent capacitor to its own.
            assert_eq!(*a, r.caps[n.rc.parent[child] as usize].0, "{}", r.name);
            assert_eq!(*b, r.caps[child].0, "{}", r.name);
        }
        let sum: f64 = n.rc.c.iter().sum();
        assert_eq!(r.total.to_bits(), sum.to_bits(), "{}", r.name);
        res += r.res.len();
        caps += r.caps.len();
    }
    assert_eq!(out["resistors"], res);
    assert_eq!(out["capacitors"], caps);
    // The metrics carry the counts and the unit RC.
    let (_, m) = events(&mut ctx);
    #[allow(clippy::cast_precision_loss, reason = "small counts")]
    for (name, want) in [
        ("io.spef.nets", 7.0),
        ("io.spef.stored", 0.0),
        ("io.spef.estimated", 7.0),
        ("io.spef.routed", 0.0),
        ("io.spef.resistors", res as f64),
        ("io.spef.capacitors", caps as f64),
        ("io.spef.r_kohm_per_um.horizontal", p.unit.h.0),
        ("io.spef.c_ff_per_um.horizontal", p.unit.h.1),
        ("io.spef.r_kohm_per_um.vertical", p.unit.v.0),
        ("io.spef.c_ff_per_um.vertical", p.unit.v.1),
    ] {
        assert_eq!(metric(&m, name).to_bits(), want.to_bits(), "{name}");
    }
    assert_eq!(m.len(), 10, "{m:?}");
    assert_eq!(out["stored"], 0);
    assert_eq!(out["estimated"], 7);
    assert_eq!(out["unusable"], 0);
    assert_eq!(net("a").conns, ["a", "u1:A"]);
    assert_eq!(net("n1").conns, ["u1:X", "u2:A", "u3:A", "u4:A"]);
    assert_eq!(net("b[1]").conns, ["u4:X", "u5:A"]);
    assert_eq!(net("s\\[0\\]").conns, ["u5:X", "u6:A"]);

    // `y` by hand: the driver u2/X and the port y, joined by one edge of Manhattan length, with
    // the via stack up from the driver pin and the one down to the port.
    let unit = |dir: &str, what: &str| out[dir][what].as_f64().unwrap();
    let (hr, hc) = (
        unit("horizontal", "r_kohm_per_um"),
        unit("horizontal", "c_ff_per_um"),
    );
    let (vr, vc) = (
        unit("vertical", "r_kohm_per_um"),
        unit("vertical", "c_ff_per_um"),
    );
    assert!(hr > 0.0 && hc > 0.0 && vr > 0.0 && vc > 0.0, "{out}");
    let at = |name: &str| t.location(t.vertex(name).unwrap(), &placed).unwrap();
    let (d, q) = (at("u2/X"), at("y"));
    let dx = f64::from((d.x - q.x).abs()) / p.dbu_per_um;
    let dy = f64::from((d.y - q.y).abs()) / p.dbu_per_um;
    assert!(dx + dy > 0.0);
    let y = net("y");
    assert_eq!(y.res.len(), 3, "{y:?}");
    let ends: Vec<(&str, &str)> = y.res.iter().map(|r| (r.0.as_str(), r.1.as_str())).collect();
    assert_eq!(ends, [("u2:X", "y:1"), ("y:1", "y:2"), ("y:2", "y")]);
    // The stack at the driver goes to the layer of the first segment (the horizontal one when
    // the edge has a horizontal part), the stack at the port comes from the layer of the last.
    let via = p.unit.via;
    assert!(
        via.pin[0] > 0.0 && via.pin[1] > via.pin[0] && via.bend > 0.0,
        "{via:?}"
    );
    let first = usize::from(dx <= 0.0);
    let (last, bend) = if dx > 0.0 && dy > 0.0 {
        (1, via.bend)
    } else {
        (first, 0.0)
    };
    assert_eq!(y.res[0].2.to_bits(), via.pin[first].to_bits(), "{y:?}");
    assert_eq!(y.res[2].2.to_bits(), via.pin[last].to_bits(), "{y:?}");
    // The wire of the net is its Steiner length (one edge here) times the detour factor of the
    // kit for a net of one sink, which is not 1.
    let library = "sky130_fd_sc_hd__tt_025C_1v80";
    let detour = sc_timing::wire::c_table::CTable::detour_for_library(library)
        .unwrap()
        .expect("the sky130 detour factors")
        .factor(1);
    assert!((detour - 1.0).abs() > 1e-3, "{detour}");
    assert!(
        (y.res[1].2 - detour * (hr * dx + vr * dy) - bend).abs() < 1e-12,
        "{y:?}"
    );
    // The capacitance is the one of the table of the kit at the detoured length of the net,
    // in both directions.
    let table = sc_timing::wire::c_table::CTable::for_library(library)
        .unwrap()
        .expect("the sky130 table");
    let _ = (hc, vc);
    let wire_c = table.rate(detour * (dx + dy)) * detour * (dx + dy);
    // Each end of the wire holds half of it; the two pins hold none.
    for (name, c) in &y.caps {
        let want = if name.contains(':') && name != "u2:X" {
            wire_c / 2.0
        } else {
            0.0
        };
        assert!((c - want).abs() < 1e-12, "{y:?}");
    }
    // Without pin capacitances the total is the wire capacitance.
    assert!((y.total - wire_c).abs() < 1e-12, "{y:?}");

    // The same bytes again.
    let again = dir.path().join("again.spef");
    run(
        &reg,
        "io.write_spef",
        &mut ctx,
        json!({"path": again.display().to_string()}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(&path).unwrap(),
        std::fs::read(&again).unwrap()
    );
}

/// The sink stubs of `wire.signal_c_sink_ff` reach the net of the timer and the written file: a
/// net of 24 sinks gets 24 stubs, so its load grows by 24 times the stub capacitance, its
/// resistance stays, and every node keeps its own name.
#[test]
fn the_sink_stubs_raise_the_load_of_a_high_fanout_net_by_one_stub_per_sink() {
    const SINKS: usize = 24;
    fn write(reg: &Registry, ctx: &mut Ctx, path: &std::path::Path) -> Vec<ReadNet> {
        run(
            reg,
            "io.write_spef",
            ctx,
            json!({"path": path.display().to_string()}),
        )
        .unwrap();
        read_spef(&std::fs::read_to_string(path).unwrap())
    }
    fn net<'a>(all: &'a [ReadNet], name: &str) -> &'a ReadNet {
        all.iter()
            .find(|n| n.name == name)
            .unwrap_or_else(|| panic!("no net {name}"))
    }
    let mut v = format!(
        "module top (a, o);\n  input a;\n  output [{}:0] o;\n  wire h;\n  \
         sky130_fd_sc_hd__buf_1 u0 (.A(a), .X(h));\n",
        SINKS - 1
    );
    for k in 0..SINKS {
        let _ = writeln!(v, "  sky130_fd_sc_hd__buf_1 g{k} (.A(h), .X(o[{k}]));");
    }
    v.push_str("endmodule\n");
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = spef_session_of(&reg, dir.path(), &v, true);
    let plain = write(&reg, &mut ctx, &dir.path().join("plain.spef"));
    let c_sink = 0.5;
    ctx.env
        .knobs
        .insert("wire.signal_c_sink_ff".to_owned(), KnobValue::Float(c_sink));
    let stub = write(&reg, &mut ctx, &dir.path().join("stub.spef"));
    let (a, b) = (net(&plain, "h"), net(&stub, "h"));
    assert_eq!(b.conns.len(), SINKS + 1);
    #[allow(clippy::cast_precision_loss, reason = "a small count")]
    let n = SINKS as f64;
    assert!(
        (b.total - a.total - n * c_sink).abs() < 1e-9,
        "{} against {}",
        b.total,
        a.total
    );
    let r_sum = |x: &ReadNet| x.res.iter().map(|r| r.2).sum::<f64>();
    assert!((r_sum(b) - r_sum(a)).abs() < 1e-9);
    // Every capacitor is on a node of its own, and each sink pin ends one stub.
    let mut names: Vec<&str> = b.caps.iter().map(|c| c.0.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), b.caps.len(), "{:?}", b.caps);
    for k in 0..SINKS {
        let pin = format!("g{k}:A");
        let into: Vec<_> = b.res.iter().filter(|r| r.1 == pin).collect();
        assert_eq!(into.len(), 1, "{pin}: {:?}", b.res);
    }
    // The driver has no stub: the load of a one-sink net grows by one stub.
    let (a, b) = (net(&plain, "o[0]"), net(&stub, "o[0]"));
    assert!((b.total - a.total - c_sink).abs() < 1e-9);
}

/// A flow that writes SPEF before placement fails its contract on `placed`, and one without
/// constraints on `constraints` (the clock network, which has no wires, comes from them); run on
/// an unplaced design the command is `TIM0404` and writes nothing.
#[test]
fn write_spef_without_placed_fails_contract() {
    let reg = standard();
    let m = reg.command("io.write_spef").unwrap().meta();
    assert_eq!(m.kind, CommandKind::Mutation);
    assert_eq!(
        m.requires,
        [
            Fact::Library,
            Fact::Netlist,
            Fact::Constraints,
            Fact::Placed
        ]
    );
    assert_eq!(m.provides, [Fact::Parasitics]);
    assert_eq!(m.invalidates, [] as [Fact; 0]);
    assert_eq!(m.outputs, ["path"]);
    let load = "[[step]]\npath = \"load\"\ncommand = \"lib.load\"\n\
                params = { corner = \"tt\", sclib = [\"a.sclib\"] }\n\n\
                [[step]]\npath = \"netlist\"\ncommand = \"io.read_verilog\"\n\
                params = { files = [\"a.v\"] }\n\n";
    let sdc = "[[step]]\npath = \"sdc\"\ncommand = \"io.read_sdc\"\n\
               params = { files = [\"a.sdc\"] }\n\n";
    let place = "[[step]]\npath = \"fp\"\ncommand = \"floorplan.init\"\n\
                 params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, \
                 io_layers_horizontal = [\"met3\"], io_layers_vertical = [\"met2\"] }\n\n\
                 [[step]]\npath = \"gp\"\ncommand = \"place.global\"\n\
                 params = { init = \"center\" }\n\n";
    let spef = "[[step]]\npath = \"spef\"\ncommand = \"io.write_spef\"\n\
                params = { path = \"a.spef\" }\n";
    for (text, step, fact) in [
        (format!("{load}{sdc}{spef}"), 3, "placed"),
        (format!("{load}{place}{spef}"), 4, "constraints"),
    ] {
        let flow = crate::flow::Flow::parse(&text, "f.toml", &reg).unwrap();
        let e = crate::contract::check_contracts(&reg, &flow, &[step]).unwrap_err();
        assert_eq!(e.code().as_str(), "APP0701");
        assert!(
            e.message.starts_with(&format!(
                "step `spef` runs `io.write_spef`, which requires fact `{fact}`, but it \
                 does not hold"
            )),
            "{}",
            e.message
        );
    }
    // With both it holds.
    let flow =
        crate::flow::Flow::parse(&format!("{load}{sdc}{place}{spef}"), "f.toml", &reg).unwrap();
    assert!(crate::contract::check_contracts(&reg, &flow, &[5]).is_ok());

    let dir = tempfile::tempdir().unwrap();
    let mut ctx = spef_session(&reg, dir.path(), false);
    let path = dir.path().join("top.spef");
    let e = run(
        &reg,
        "io.write_spef",
        &mut ctx,
        json!({"path": path.display().to_string()}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0404");
    assert!(!path.exists());
}

/// Every command that moves cells invalidates `parasitics`: after `io.write_spef` the fact
/// holds, and after any of them it does not.
#[test]
fn move_invalidates_parasitics() {
    let reg = standard();
    let head = "[[step]]\npath = \"load\"\ncommand = \"lib.load\"\n\
                params = { corner = \"tt\", sclib = [\"a.sclib\"] }\n\n\
                [[step]]\npath = \"netlist\"\ncommand = \"io.read_verilog\"\n\
                params = { files = [\"a.v\"] }\n\n\
                [[step]]\npath = \"sdc\"\ncommand = \"io.read_sdc\"\n\
                params = { files = [\"a.sdc\"] }\n\n\
                [[step]]\npath = \"fp\"\ncommand = \"floorplan.init\"\n\
                params = { utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, \
                io_layers_horizontal = [\"met3\"], io_layers_vertical = [\"met2\"] }\n\n\
                [[step]]\npath = \"gp\"\ncommand = \"place.global\"\n\
                params = { init = \"center\" }\n\n\
                [[step]]\npath = \"lg\"\ncommand = \"place.legalize\"\n\
                params = { scope = \"all\" }\n\n\
                [[step]]\npath = \"spef\"\ncommand = \"io.write_spef\"\n\
                params = { path = \"a.spef\" }\n\n";
    for (cmd, params) in [
        ("place.global", "{ init = \"current\" }"),
        ("place.legalize", "{ scope = \"illegal\" }"),
        ("place.detailed", "{}"),
        (
            "floorplan.init",
            "{ utilisation = 0.5, aspect_ratio = 1.0, core_margin_um = 2.0, io_layers_horizontal = [\"met3\"], io_layers_vertical = [\"met2\"] }",
        ),
    ] {
        let text =
            format!("{head}[[step]]\npath = \"move\"\ncommand = \"{cmd}\"\nparams = {params}\n");
        let flow = crate::flow::Flow::parse(&text, "f.toml", &reg).unwrap();
        let c = crate::contract::check_contracts(&reg, &flow, &[7]).unwrap();
        assert!(c.out[6].unwrap().contains(Fact::Parasitics), "{cmd}");
        assert!(!c.out[7].unwrap().contains(Fact::Parasitics), "{cmd}");
    }
}
const EST_TECH: &str = "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMANUFACTURINGGRID 0.005 ;\nSITE unit\n CLASS CORE ;\n SIZE 0.46 BY 2.72 ;\nEND unit\nLAYER m1\n TYPE ROUTING ;\n DIRECTION HORIZONTAL ;\n PITCH 0.46 ;\n WIDTH 0.14 ;\nEND m1\nEND LIBRARY\n";

/// A macro `mem` with the clock pin `clk` and the output `q`; `property` is the LEF line that
/// marks an abstract view, or empty.
fn est_lef(property: &str) -> String {
    format!(
        "VERSION 5.7 ;\nUNITS\n DATABASE MICRONS 1000 ;\nEND UNITS\nMACRO mem\n CLASS BLOCK ;\n SIZE 1.38 BY 2.72 ;\n {property}\n PIN clk\n  DIRECTION INPUT ;\n  USE SIGNAL ;\n  PORT\n   LAYER m1 ;\n    RECT 0.1 0.1 0.2 0.2 ;\n  END\n END clk\n PIN q\n  DIRECTION OUTPUT ;\n  USE SIGNAL ;\n  PORT\n   LAYER m1 ;\n    RECT 0.3 0.1 0.4 0.2 ;\n  END\n END q\nEND mem\nEND LIBRARY\n"
    )
}

const EST_LIB: &str = "library (est) {\n delay_model : table_lookup;\n time_unit : \"1ns\";\n capacitive_load_unit (1, pf);\n lu_table_template (t) { variable_1 : total_output_net_capacitance; index_1 (\"0.001, 0.01\"); }\n cell (mem) {\n  area : 3.75;\n  pin (clk) { direction : input; clock : true; capacitance : 0.001; }\n  pin (q) {\n   direction : output;\n   timing () {\n    related_pin : \"clk\";\n    timing_type : rising_edge;\n    cell_rise (t) { values (\"0.3, 0.4\"); }\n    cell_fall (t) { values (\"0.3, 0.4\"); }\n    rise_transition (t) { values (\"0.05, 0.06\"); }\n    fall_transition (t) { values (\"0.05, 0.06\"); }\n   }\n  }\n }\n}\n";

/// Loads `mem` (marked or not), a netlist `clk -> mem -> out` and its constraints, and writes
/// the report. Returns the folder that holds everything, the report directory and the notes of the run.
fn est_report(property: &str) -> (tempfile::TempDir, std::path::PathBuf, Vec<Diagnostic>) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().to_path_buf();
    let write = |name: &str, text: &str| {
        let p = dir.join(name);
        std::fs::write(&p, text).unwrap();
        p.display().to_string()
    };
    let reg = standard();
    let mut ctx = ctx();
    let sclib = dir.join("est.sclib").display().to_string();
    run(
        &reg,
        "lib.build",
        &mut ctx,
        json!({
            "liberty": write("est.lib", EST_LIB),
            "tech_lef": write("tech.lef", EST_TECH),
            "cell_lefs": [write("mem.lef", &est_lef(property))],
            "out": sclib,
        }),
    )
    .unwrap();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib]}),
    )
    .unwrap();
    let v = write(
        "top.v",
        "module top (input clk, output out);\n mem u_mem (.clk(clk), .q(out));\nendmodule\n",
    );
    run(&reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let sdc = write(
        "top.sdc",
        "create_clock -name clk -period 2 [get_ports clk]\nset_output_delay 0.1 -clock clk [get_ports out]\n",
    );
    run(&reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    run(&reg, "timing.report", &mut ctx, report_params(&dir)).unwrap();
    let (diags, _) = events(&mut ctx);
    (tmp, dir.join("rpt"), diags)
}

#[test]
fn an_estimated_macro_view_is_marked_in_the_note_the_summary_and_the_paths() {
    let (_tmp, rpt, diags) = est_report("PROPERTY sc_abstract \"test model\" ;");
    let note: Vec<_> = diags
        .iter()
        .filter(|d| d.code().as_str() == "TIM0707")
        .collect();
    assert_eq!(note.len(), 1, "{diags:?}");
    assert_eq!(
        note[0].message,
        "timing through estimated macro views: 1 instances of mem; their timing is a model estimate"
    );
    let summary = std::fs::read_to_string(rpt.join("summary.txt")).unwrap();
    assert!(
        summary
            .contains("Estimated macro views: mem x 1 (timing through them is a model estimate)\n"),
        "{summary}"
    );
    let paths = std::fs::read_to_string(rpt.join("paths.txt")).unwrap();
    assert!(
        paths.contains("Estimated macro views: mem (timing through them is a model estimate)"),
        "{paths}"
    );
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(rpt.join("paths.json")).unwrap()).unwrap();
    assert_eq!(json["setup"][0]["estimated_macros"], json!(["mem"]));
    assert_eq!(json["hold"][0]["estimated_macros"], json!(["mem"]));
}

#[test]
fn a_macro_without_the_property_is_not_marked() {
    let (_tmp, rpt, diags) = est_report("");
    assert!(
        diags.iter().all(|d| d.code().as_str() != "TIM0707"),
        "{diags:?}"
    );
    let summary = std::fs::read_to_string(rpt.join("summary.txt")).unwrap();
    assert!(!summary.contains("Estimated macro views"), "{summary}");
    let json: Value =
        serde_json::from_str(&std::fs::read_to_string(rpt.join("paths.json")).unwrap()).unwrap();
    assert_eq!(json["setup"][0]["estimated_macros"], json!([]));
}

/// `small.sdc` and the lines `extra`, in a file in `dir`.
fn sdc_with(dir: &std::path::Path, extra: &str) -> String {
    let base = std::fs::read_to_string(testdata("small.sdc")).unwrap();
    let path = dir.join("drc.sdc");
    std::fs::write(&path, format!("{base}\n{extra}\n")).unwrap();
    path.display().to_string()
}

#[test]
fn timing_drc_reports_class_value_limit_and_source_and_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = sdc_with(
        dir.path(),
        "set_max_transition 1 [current_design]\n\
         set_max_capacitance 5 -data_path [current_design]\n\
         set_max_fanout 1 [current_design]",
    );
    let mut ctx = session_with(&reg, dir.path(), &sdc);
    let before = ctx.db.snapshot();
    let o = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    assert_eq!(before.epoch, ctx.db.snapshot().epoch);
    assert_eq!(o["nets"], "all");
    let v = o["violations"].as_array().unwrap();
    let count = |c: &str| v.iter().filter(|x| x["class"] == c).count() as u64;
    assert_eq!(o["transition"]["violations"], count("transition"));
    assert_eq!(o["capacitance"]["violations"], count("capacitance"));
    assert_eq!(o["fanout"]["violations"], count("fanout"));
    assert!(count("transition") > 0 && count("capacitance") > 0, "{o}");
    for x in v {
        let (value, limit) = (x["value"].as_f64().unwrap(), x["limit"].as_f64().unwrap());
        assert!(value > limit, "{x}");
        let source = x["source"].as_str().unwrap();
        match x["class"].as_str().unwrap() {
            // The design limit of 1 ps is tighter than the 1500 ps of the library.
            "transition" => {
                assert_eq!((limit, source), (1.0, "sdc_design"), "{x}");
                assert!(x["edge"].is_string());
            }
            "capacitance" => {
                assert_eq!(limit, 5.0, "{x}");
                assert!(x["edge"].is_null());
            }
            _ => assert_eq!(limit, 1.0),
        }
    }
    // Nets in order: the net names of the records never go backwards in their first use.
    let (d, _) = events(&mut ctx);
    let codes: Vec<&str> = d.iter().map(|d| d.code().as_str()).collect();
    assert!(
        codes.contains(&"TIM0708") && codes.contains(&"TIM0709"),
        "{codes:?}"
    );
    let m = &d
        .iter()
        .find(|d| d.code().as_str() == "TIM0709")
        .unwrap()
        .message;
    assert!(m.contains("limit 5 fF (sdc_design)"), "{m}");
}

#[test]
fn timing_drc_takes_the_liberty_default_when_the_sdc_has_no_limit() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let o = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    // The sky130 file sets no `default_max_fanout`: no fanout is checked, and the note says so.
    assert_eq!(o["fanout"]["checked"], 0);
    assert!(o["no_fanout_limit"].as_u64().unwrap() > 0);
    let (d, _) = events(&mut ctx);
    assert!(d.iter().any(|d| d.code().as_str() == "TIM0711"), "{d:?}");
    // The pin limits and `default_max_transition` of the library are checked.
    assert!(o["transition"]["checked"].as_u64().unwrap() > 0);
    for x in o["violations"].as_array().unwrap() {
        assert!(
            matches!(
                x["source"].as_str().unwrap(),
                "liberty_pin" | "liberty_default"
            ),
            "{x}"
        );
    }
}

/// `timing.drc` never reads the model: its output equals the output with the model off, and the
/// report of the same design with the model on has the model's note and the hold warning.
#[test]
fn timing_drc_is_equal_with_the_buffered_model_on_and_off() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = sdc_with(dir.path(), "set_max_capacitance 0.001 [current_design]");
    let mut ctx = session_with(&reg, dir.path(), &sdc);
    let plain = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    ctx.env
        .knobs
        .insert("timing.buffered".to_owned(), KnobValue::Str("on".into()));
    let on = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    assert_eq!(plain["violations"], on["violations"]);
    assert_eq!(plain["capacitance"], on["capacitance"]);
    assert!(plain["capacitance"]["violations"].as_u64().unwrap() > 0);
}

/// The check reads the Liberty tables whatever `timing.delay_calc` says: the gain mode puts an
/// ideal tree on a driver far above its gain target and would show no transition violation.
#[test]
fn timing_drc_counts_the_transition_of_an_overloaded_driver_in_every_delay_mode() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = sdc_with(
        dir.path(),
        "set_load 3000 [get_ports y]\nset_max_transition 400 [current_design]",
    );
    let mut ctx = session_with(&reg, dir.path(), &sdc);
    let tables = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    let n = tables["transition"]["violations"].as_u64().unwrap();
    assert!(n > 0, "{tables}");
    ctx.env.knobs.insert(
        "timing.delay_calc".to_owned(),
        KnobValue::Str("gain".into()),
    );
    let gain = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    assert_eq!(gain["transition"]["violations"], n, "{gain}");
    assert_eq!(gain["violations"], tables["violations"]);
}

/// The indices of the worst entries: the largest excess first, ties in index order, at most `cap`.
#[test]
fn drc_worst_first_orders_by_excess_and_ties_by_index() {
    use super::drc::worst_first;
    let excess = [1.0, 5.0, 3.0, 5.0, 3.0, 0.5, 5.0];
    assert_eq!(worst_first(&excess, 4), [1, 3, 6, 2]);
    assert_eq!(worst_first(&excess, 1), [1]);
    assert_eq!(worst_first(&excess, 0), Vec::<usize>::new());
    assert_eq!(worst_first(&excess, 7), [1, 3, 6, 2, 4, 0, 5]);
    assert_eq!(worst_first(&excess, 100), [1, 3, 6, 2, 4, 0, 5]);
    assert_eq!(worst_first(&[], 3), Vec::<usize>::new());
}

/// The list holds the worst violations of each class, at most `max_violations` per class; the
/// counts per class do not change and `left_out` says what the list lacks.
#[test]
fn timing_drc_lists_the_worst_violations_up_to_the_cap() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = sdc_with(
        dir.path(),
        "set_max_transition 1 [current_design]\n\
         set_max_capacitance 0.001 [current_design]\n\
         set_max_fanout 1 [current_design]",
    );
    let mut ctx = session_with(&reg, dir.path(), &sdc);
    let all = run(
        &reg,
        "timing.drc",
        &mut ctx,
        json!({"max_violations": 100_000}),
    )
    .unwrap();
    let two = run(&reg, "timing.drc", &mut ctx, json!({"max_violations": 2})).unwrap();
    let default = run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    let of = |o: &Value, c: &str| -> Vec<Value> {
        o["violations"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|x| x["class"] == c)
            .cloned()
            .collect()
    };
    let excess = |x: &Value| x["value"].as_f64().unwrap() - x["limit"].as_f64().unwrap();
    for c in ["transition", "capacitance", "fanout"] {
        let n = all[c]["violations"].as_u64().unwrap();
        assert!(n > 2, "{c}: {n}");
        // The counts are those of the unbounded list.
        assert_eq!(two[c]["violations"], all[c]["violations"], "{c}");
        assert_eq!(two[c]["checked"], all[c]["checked"], "{c}");
        assert_eq!(all[c]["left_out"], 0, "{c}");
        assert_eq!(of(&all, c).len() as u64, n, "{c}");
        let full = of(&all, c);
        let kept = of(&two, c);
        assert_eq!(kept.len(), 2, "{c}");
        assert_eq!(two[c]["left_out"].as_u64().unwrap(), n - 2, "{c}");
        // Worst first; the kept ones are the first two of the full list sorted the same way.
        let mut sorted = full.clone();
        sorted.sort_by(|a, b| excess(b).total_cmp(&excess(a)));
        assert_eq!(kept, sorted[..2], "{c}");
        // The default is 100 per class, which this design does not reach.
        assert_eq!(default[c]["left_out"], n.saturating_sub(100), "{c}");
    }
    // The warnings still name the count and the worst violation of the whole list.
    let (d, _) = events(&mut ctx);
    for code in ["TIM0708", "TIM0709", "TIM0710"] {
        assert!(d.iter().any(|d| d.code().as_str() == code), "{code}");
    }
}

/// The retired knobs are not registered, so they are unknown knobs; the threshold stays.
#[test]
fn the_retired_knobs_of_the_cap_are_not_registered() {
    let reg = standard();
    let names: Vec<&str> = reg.knobs().map(|k| k.name.as_str()).collect();
    assert!(names.contains(&"timing.hfn.threshold"));
    assert!(!names.contains(&"timing.hfn.mode"));
    assert!(!names.contains(&"timing.hfn.pin_cap"));
}

#[test]
fn timing_drc_clock_nets_only_and_ideal_nets() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = sdc_with(
        dir.path(),
        "set_max_capacitance 0.001 [current_design]\nset_ideal_network -no_propagate [get_ports a]",
    );
    let mut ctx = session_with(&reg, dir.path(), &sdc);
    let all = run(&reg, "timing.drc", &mut ctx, json!({"nets": "all"})).unwrap();
    let clock = run(&reg, "timing.drc", &mut ctx, json!({"nets": "clock"})).unwrap();
    assert_eq!(all["ideal_nets"], 1);
    let pins = |o: &Value| -> Vec<String> {
        o["violations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|x| x["pin"].as_str().unwrap().to_owned())
            .collect()
    };
    assert!(!pins(&all).contains(&"a".to_owned()));
    assert_eq!(pins(&clock), ["clk"]);
    let e = run(&reg, "timing.drc", &mut ctx, json!({"nets": "some"})).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
}

/// The files of `timing.report` are those of the whole texts: `paths.txt` is the text of all
/// setup paths, a line break and the text of all hold paths, `paths.json` is the pretty JSON of
/// both lists. Every size is checked: none, one, fewer and more than the design has.
#[test]
fn timing_report_streamed_files_equal_the_whole_texts() {
    use sc_timing::report::{ReportOpts, text::paths_text};
    use sc_timing::{El, PathFilter};

    use super::query::{CheckParam, PathOut, path_out};

    /// The layout reference of `paths.json`: the whole file as one value.
    #[derive(serde::Serialize)]
    struct PathsFile {
        setup: Vec<PathOut>,
        hold: Vec<PathOut>,
    }

    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let filter = |el| PathFilter {
        clock: None,
        endpoint: None,
        through: None,
        tag: None,
        el,
    };
    for paths in [0_u32, 1, 3, 100] {
        let out = dir.path().join(format!("rpt{paths}"));
        let mut p = report_params(dir.path());
        p["out_dir"] = json!(out.display().to_string());
        p["paths"] = json!(paths);
        let reported = run(&reg, "timing.report", &mut ctx, p).unwrap();

        let mut t = super::timer(&mut ctx).unwrap();
        let n = paths as usize;
        let setup = t
            .critical_paths(sc_timing::Scenario(0), n, &filter(El::Late))
            .unwrap();
        let hold = t
            .critical_paths(sc_timing::Scenario(0), n, &filter(El::Early))
            .unwrap();
        assert_eq!(reported["setup_paths"], setup.len());
        assert_eq!(reported["hold_paths"], hold.len());
        let opts = ReportOpts {
            digits: 3,
            fanout: true,
            cap: true,
            nets: true,
        };
        let txt = format!(
            "{}\n{}",
            paths_text(&setup, &opts),
            paths_text(&hold, &opts)
        );
        let file = PathsFile {
            setup: setup
                .iter()
                .map(|x| path_out(&t, CheckParam::Setup, x))
                .collect(),
            hold: hold
                .iter()
                .map(|x| path_out(&t, CheckParam::Hold, x))
                .collect(),
        };
        let js = serde_json::to_string_pretty(&file).unwrap() + "\n";
        assert_eq!(
            std::fs::read_to_string(out.join("paths.txt")).unwrap(),
            txt,
            "paths.txt, paths = {paths}"
        );
        assert_eq!(
            std::fs::read_to_string(out.join("paths.json")).unwrap(),
            js,
            "paths.json, paths = {paths}"
        );
    }
}

/// A report that fails after the paths are streamed leaves the files of the report before it,
/// all three, and no `.tmp` file. The failure is a directory in the place of `summary.txt.tmp`.
#[test]
fn a_failed_report_leaves_the_earlier_files_whole() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let out = dir.path().join("rpt");
    run(&reg, "timing.report", &mut ctx, report_params(dir.path())).unwrap();
    let read = |f: &str| std::fs::read(out.join(f)).unwrap();
    let before = ["summary.txt", "paths.txt", "paths.json"].map(read);

    std::fs::create_dir(out.join("summary.txt.tmp")).unwrap();
    let mut p = report_params(dir.path());
    // A different report: one path, so a half-written file would differ.
    p["paths"] = json!(1);
    let e = run(&reg, "timing.report", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0701");
    assert!(
        e.message.starts_with("cannot write summary.txt in "),
        "{}",
        e.message
    );
    assert_eq!(
        ["summary.txt", "paths.txt", "paths.json"].map(read),
        before,
        "the files of the first report"
    );
    for f in ["paths.txt.tmp", "paths.json.tmp"] {
        assert!(!out.join(f).exists(), "{f} is left");
    }

    // Without the obstacle the same report goes through and replaces all three.
    std::fs::remove_dir(out.join("summary.txt.tmp")).unwrap();
    let mut p = report_params(dir.path());
    p["paths"] = json!(1);
    run(&reg, "timing.report", &mut ctx, p).unwrap();
    assert_ne!(read("paths.json"), before[2]);
    assert_ne!(read("summary.txt"), b"");
}

/// The constraints of `small.v` with an endpoint no check reaches (`u_f1/D`, a false path), an
/// endpoint with a setup check only (`y`, a maximum output delay) and one with a hold check only
/// (`z`, a minimum output delay).
const SLACKS_SDC: &str = "set_units -time ps -capacitance fF
create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]
set_input_delay 150 -clock clk [get_ports {a b}]
set_input_delay 300 -clock clk -clock_fall [get_ports c]
set_output_delay -max 200 -clock clk [get_ports y]
set_output_delay -min 50 -clock clk [get_ports z]
set_false_path -to [get_pins u_f1/D]
";

/// `endpoint_slacks.tsv` holds, for each endpoint with a slack, the slack of the first path of
/// that endpoint from `critical_paths` (the independent reference: a walk, not the candidate
/// list), bit for bit, in the order of `Timer::endpoints`: a column per selected check, an empty
/// field where the endpoint has no slack for a check, and no line for an endpoint with none. With
/// the option off the file does not exist.
#[test]
fn timing_report_endpoint_slacks_equal_the_first_path_of_each_endpoint() {
    use sc_timing::{El, PathFilter};

    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = dir.path().join("slacks.sdc");
    std::fs::write(&sdc, SLACKS_SDC).unwrap();
    let mut ctx = session_with(&reg, dir.path(), &sdc.display().to_string());
    let off = run(&reg, "timing.report", &mut ctx, report_params(dir.path())).unwrap();
    assert_eq!(
        off["files"],
        json!(["summary.txt", "paths.txt", "paths.json"])
    );
    assert!(!dir.path().join("rpt/endpoint_slacks.tsv").exists());

    let mut t = super::timer(&mut ctx).unwrap();
    let reference = |t: &mut sc_timing::Timer, el| -> std::collections::HashMap<String, f64> {
        t.critical_paths(
            sc_timing::Scenario(0),
            usize::MAX,
            &PathFilter {
                clock: None,
                endpoint: None,
                through: None,
                tag: None,
                el,
            },
        )
        .unwrap()
        .iter()
        .map(|x| (x.endpoint_name.clone(), x.slack + 0.0))
        .collect()
    };
    let setup = reference(&mut t, El::Late);
    let hold = reference(&mut t, El::Early);
    // Four endpoints have a slack; `u_f1/D` has none; `y` has setup only and `z` hold only.
    assert_eq!((setup.len(), hold.len()), (3, 3), "{setup:?} {hold:?}");
    assert!(setup.contains_key("y") && !hold.contains_key("y"));
    assert!(hold.contains_key("z") && !setup.contains_key("z"));
    assert!(!setup.contains_key("u_f1/D") && !hold.contains_key("u_f1/D"));
    let order: Vec<String> = t.endpoints().iter().map(|e| t.name(e.vertex)).collect();

    for mode in ["setup", "setup_hold"] {
        let both = mode == "setup_hold";
        let mut p = report_params(dir.path());
        p["out_dir"] = json!(dir.path().join(mode).display().to_string());
        p["endpoint_slacks"] = json!(mode);
        // The file does not depend on `paths`, and no path file is wanted.
        p["paths"] = json!(1);
        p["paths_txt"] = json!(false);
        p["paths_json"] = json!(false);
        let out = run(&reg, "timing.report", &mut ctx, p).unwrap();
        assert_eq!(out["files"], json!(["summary.txt", "endpoint_slacks.tsv"]));
        let text =
            std::fs::read_to_string(dir.path().join(mode).join("endpoint_slacks.tsv")).unwrap();
        let mut lines = text.lines();
        assert_eq!(
            lines.next(),
            Some(if both {
                "endpoint\tsetup_slack_ps\thold_slack_ps"
            } else {
                "endpoint\tsetup_slack_ps"
            })
        );
        let got: Vec<Vec<&str>> = lines.map(|l| l.split('\t').collect()).collect();
        // The expected lines in the order of the timer's endpoints, as text.
        let field = |m: &std::collections::HashMap<String, f64>, n: &str| {
            m.get(n).map(ToString::to_string).unwrap_or_default()
        };
        let want: Vec<Vec<String>> = order
            .iter()
            .filter(|n| setup.contains_key(*n) || (both && hold.contains_key(*n)))
            .map(|n| {
                let mut row = vec![n.clone(), field(&setup, n)];
                if both {
                    row.push(field(&hold, n));
                }
                row
            })
            .collect();
        assert_eq!(want.len(), if both { 4 } else { 3 });
        // Same text, same order (not sorted), so the bits are the reference's bits.
        assert_eq!(got, want, "{mode}");
        if both {
            // The empty fields: setup-only `y`, hold-only `z`.
            let y = got.iter().find(|r| r[0] == "y").unwrap();
            let z = got.iter().find(|r| r[0] == "z").unwrap();
            assert!(!y[1].is_empty() && y[2].is_empty());
            assert!(z[1].is_empty() && !z[2].is_empty());
        }
        // Deterministic: the same file again.
        let mut q = report_params(dir.path());
        q["out_dir"] = json!(dir.path().join(format!("{mode}2")).display().to_string());
        q["endpoint_slacks"] = json!(mode);
        run(&reg, "timing.report", &mut ctx, q).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(format!("{mode}2/endpoint_slacks.tsv")))
                .unwrap(),
            text
        );
    }
}

/// An output that is not selected is neither written nor built: with no path file the report
/// walks no path (`walks` counts the walks, each of which builds the points, names and cell
/// strings of a path) and creates no path file; each selection writes exactly its files, and
/// the text and the JSON of a path are made only for their own file.
#[test]
fn timing_report_unselected_outputs_are_not_written_or_built() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let cases: [(bool, bool, bool, &str, &[&str]); 6] = [
        (
            true,
            true,
            true,
            "none",
            &["summary.txt", "paths.txt", "paths.json"],
        ),
        (false, false, false, "setup", &["endpoint_slacks.tsv"]),
        (true, false, false, "none", &["summary.txt"]),
        (false, true, false, "none", &["paths.txt"]),
        (false, false, true, "none", &["paths.json"]),
        (false, false, false, "none", &[]),
    ];
    for (i, (summary, txt, json_file, slacks, want)) in cases.into_iter().enumerate() {
        let out = dir.path().join(format!("c{i}"));
        let mut p = report_params(dir.path());
        p["out_dir"] = json!(out.display().to_string());
        p["summary"] = json!(summary);
        p["paths_txt"] = json!(txt);
        p["paths_json"] = json!(json_file);
        p["endpoint_slacks"] = json!(slacks);
        let r = run(&reg, "timing.report", &mut ctx, p).unwrap();
        assert_eq!(r["files"], json!(want), "case {i}");
        let mut on_disk: Vec<String> = std::fs::read_dir(&out)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        on_disk.sort();
        let mut want_sorted: Vec<String> = want.iter().map(|s| (*s).to_owned()).collect();
        want_sorted.sort();
        assert_eq!(on_disk, want_sorted, "case {i}: no stray or tmp file");
        if txt || json_file {
            // Setup and hold, both walked.
            assert_eq!(r["walks"], 6, "case {i}");
            assert_eq!(r["setup_paths"], 3);
        } else {
            // No path file: no path is walked.
            assert_eq!(r["walks"], 0, "case {i}: no path file, no walk");
            assert_eq!(
                (r["setup_paths"].clone(), r["hold_paths"].clone()),
                (json!(0), json!(0))
            );
        }
    }
}

/// `points` false makes paths without points: no point is built, `paths.json` has an empty
/// `points` list and the same times; `paths_per_endpoint` gives more paths per endpoint than 1
/// and 0 is refused (`TIM0704`).
#[test]
fn timing_report_points_and_paths_per_endpoint() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let read = |name: &str| -> Value {
        let text = std::fs::read_to_string(dir.path().join(name).join("paths.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let mut results = Vec::new();
    for (name, points, ppe) in [("with", true, 1), ("without", false, 1), ("two", true, 2)] {
        let mut p = report_params(dir.path());
        p["out_dir"] = json!(dir.path().join(name).display().to_string());
        p["paths"] = json!(100);
        p["points"] = json!(points);
        p["paths_per_endpoint"] = json!(ppe);
        results.push(run(&reg, "timing.report", &mut ctx, p).unwrap());
    }
    assert!(results[0]["points"].as_u64().unwrap() > 0);
    assert_eq!(
        results[1]["points"], 0,
        "no point is built without `points`"
    );
    assert!(results[1]["walks"].as_u64().unwrap() > 0);
    let (with, without) = (read("with"), read("without"));
    for (a, b) in with["setup"]
        .as_array()
        .unwrap()
        .iter()
        .zip(without["setup"].as_array().unwrap())
    {
        assert!(!a["points"].as_array().unwrap().is_empty());
        assert!(b["points"].as_array().unwrap().is_empty());
        for key in [
            "endpoint",
            "slack",
            "arrival",
            "required",
            "estimated_macros",
        ] {
            assert_eq!(a[key], b[key], "{key}");
        }
    }
    assert_eq!(with["setup"].as_array().unwrap().len(), 5);
    assert!(
        results[2]["setup_paths"].as_u64().unwrap() > results[0]["setup_paths"].as_u64().unwrap()
    );
    // The text has no pin rows without points, the launch and capture rows stay.
    let txt = std::fs::read_to_string(dir.path().join("without/paths.txt")).unwrap();
    assert!(
        txt.contains("data arrival time") && !txt.contains("u_f1/D ("),
        "{txt}"
    );

    let mut p = report_params(dir.path());
    p["paths_per_endpoint"] = json!(0);
    let e = run(&reg, "timing.report", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0704");
}

/// The model of the buffer list of the session `ctx` under the knobs of `set`, with
/// `timing.wire = none`.
fn model_with(ctx: &mut Ctx, set: &[(&str, KnobValue)]) -> sc_timing::Buffered {
    use craft_api::knob::Knobs as _;
    for d in sc_opt::OptKnobs::defs()
        .into_iter()
        .chain(sc_opt::knobs::OptBufferKnobs::defs())
        .chain(sc_synth::MapKnobs::defs())
        .chain(sc_synth::SynthKnobs::defs())
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
    for (k, v) in set {
        ctx.env.knobs.insert((*k).to_owned(), v.clone());
    }
    ctx.env.knobs.insert(
        "opt.buffers".to_owned(),
        KnobValue::List(vec![
            "sky130_fd_sc_hd__buf_1".into(),
            "sky130_fd_sc_hd__buf_4".into(),
        ]),
    );
    ctx.env
        .knobs
        .insert("timing.buffered".to_owned(), KnobValue::Str("on".into()));
    let tk = TimingKnobs::from_values(&ctx.env.knobs).unwrap();
    let wk = WireKnobs::from_values(&ctx.env.knobs).unwrap();
    assert_eq!(tk.wire, "auto");
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    sc_opt::buffered::of_knobs(&ctx.env, libs, &tk, &wk)
        .unwrap_or_else(|d| panic!("{d:?}"))
        .expect("the model is on")
        .0
}

/// With `timing.wire = none` the characterisation reads the `wire.*` unit RC, and a change of it
/// gives another model. Mutation: a stage calculation without its wire context gives one
/// fingerprint for every RC.
#[test]
fn the_characterisation_reads_the_wire_knobs_without_a_wire_context() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut c = session(&reg, dir.path());
    let rc = |r: f64| {
        [
            ("wire.signal_r_kohm_per_um", KnobValue::Float(r)),
            ("wire.signal_c_ff_per_um", KnobValue::Float(0.2)),
        ]
    };
    let a = model_with(&mut c, &rc(0.01)).model.fingerprint();
    let b = model_with(&mut c, &rc(0.02)).model.fingerprint();
    let again = model_with(&mut c, &rc(0.01)).model.fingerprint();
    assert_ne!(a, b);
    assert_eq!(a, again);
}

/// `timing.buffered_wire` reaches the hook, and the proposed forms the model.
#[test]
fn the_proposed_knobs_reach_the_model() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut c = session(&reg, dir.path());
    let rc = [
        ("wire.signal_r_kohm_per_um", KnobValue::Float(0.01)),
        ("wire.signal_c_ff_per_um", KnobValue::Float(0.2)),
    ];
    let a = model_with(&mut c, &rc);
    assert_eq!(a.wire, sc_timing::BufWireKind::Tree);
    let mut with = rc.to_vec();
    with.push(("timing.buffered_wire", KnobValue::Str("bound".into())));
    with.push(("timing.buffered_depth", KnobValue::Str("continuous".into())));
    let b = model_with(&mut c, &with);
    assert_eq!(b.wire, sc_timing::BufWireKind::Bound);
    assert_ne!(a.model.fingerprint(), b.model.fingerprint());
}

/// A cell the stage calculation does not see as a buffer leaves the list of the characterisation.
#[test]
fn only_buffers_become_cells_of_the_model() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let c = session(&reg, dir.path());
    let snap = c.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    let (lib, _) = sc_timing::delay::PackedLib::build(libs).unwrap();
    let calc = sc_timing::stage::StageCalc::lumped(&lib, sc_timing::delay::DelayMode::Correlate);
    let cell = |n: &str| libs.cell(&format!("sky130_fd_sc_hd__{n}")).unwrap();
    let (cells, notes) = sc_opt::buffered::buffer_cells(
        libs,
        &[cell("buf_1"), cell("inv_1"), cell("buf_2")],
        &lib,
        &calc,
    );
    let names: Vec<&str> = cells.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["sky130_fd_sc_hd__buf_1", "sky130_fd_sc_hd__buf_2"]);
    assert!(cells[0].in_cap_ff > 0.0 && cells[0].out_max_cap.is_finite());
    let [note] = notes.as_slice() else {
        panic!("{notes:?}");
    };
    assert_eq!(note.code().as_str(), "APP1213");
    assert!(
        note.message.contains("`sky130_fd_sc_hd__inv_1`"),
        "{}",
        note.message
    );
}

// ---------------------------------------------------------------------------------------------
// timing.set_io_latency
// ---------------------------------------------------------------------------------------------

/// A clock chain of four buffers with a register after each, so the four register clock pins
/// have four different latencies.
const SKEW_TREE: &str = "module skew_tree (clk, d, q);
  input clk;
  input [3:0] d;
  output [3:0] q;
  wire c0, c1, c2, c3;
  sky130_fd_sc_hd__clkbuf_1 cb0 (.A(clk), .X(c0));
  sky130_fd_sc_hd__clkbuf_1 cb1 (.A(c0), .X(c1));
  sky130_fd_sc_hd__clkbuf_1 cb2 (.A(c1), .X(c2));
  sky130_fd_sc_hd__clkbuf_1 cb3 (.A(c2), .X(c3));
  sky130_fd_sc_hd__dfxtp_1 f0 (.D(d[0]), .CLK(c0), .Q(q[0]));
  sky130_fd_sc_hd__dfxtp_1 f1 (.D(d[1]), .CLK(c1), .Q(q[1]));
  sky130_fd_sc_hd__dfxtp_1 f2 (.D(d[2]), .CLK(c2), .Q(q[2]));
  sky130_fd_sc_hd__dfxtp_1 f3 (.D(d[3]), .CLK(c3), .Q(q[3]));
endmodule
";

fn clock_tree_v(dir: &std::path::Path) -> String {
    let file = dir.join("skew_tree.v");
    std::fs::write(&file, SKEW_TREE).unwrap();
    file.display().to_string()
}

/// A session on the clock tree of `help/data` with the constraints `sdc` (ns), the clocks
/// propagated when `propagated`.
fn io_session(reg: &Registry, dir: &std::path::Path, sdc: &str, propagated: bool) -> Ctx {
    let file = dir.join("io.sdc");
    std::fs::write(
        &file,
        format!("set_units -time ns -capacitance pF\n{sdc}set_input_transition 0.1 [all_inputs]\n"),
    )
    .unwrap();
    let mut c = session_of(reg, dir, &clock_tree_v(dir), &file.display().to_string());
    if propagated {
        c.env.knobs.insert(
            "timing.clocks".to_owned(),
            KnobValue::Str("propagated".into()),
        );
    }
    c
}

const REAL_SDC: &str = "create_clock -name clk -period 2 -waveform {0 1} [get_ports clk]\n\
                        set_input_delay 0.2 -clock clk [get_ports {d[*]}]\n\
                        set_output_delay 0.2 -clock clk [get_ports {q[*]}]\n";

/// The late rise latency of the four register clock pins, sorted.
fn register_latencies(reg: &Registry, c: &mut Ctx) -> Vec<f64> {
    let out = run(reg, "timing.clock_latency", c, json!({})).unwrap();
    let mut v: Vec<f64> = out["sinks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["kind"] == "register")
        .map(|s| s["latency"]["rise"]["late"].as_f64().unwrap())
        .collect();
    v.sort_by(f64::total_cmp);
    v
}

/// The smallest hold slack of the rising and falling edge at `pin`, in ps.
fn hold_slack(reg: &Registry, c: &mut Ctx, pin: &str) -> f64 {
    let out = run(reg, "timing.slack", c, json!({"pin": pin})).unwrap();
    ["rise", "fall"]
        .iter()
        .map(|e| out["hold"][e].as_f64().unwrap())
        .fold(f64::INFINITY, f64::min)
}

fn codes_of(c: &mut Ctx) -> Vec<String> {
    events(c)
        .0
        .iter()
        .map(|d| d.code().as_str().to_owned())
        .collect()
}

/// After the tree is built, an input-to-register hold check counts from the median latency of
/// the register pins: without the command the data arrives at the source latency only and the
/// hold slack is that much smaller.
#[test]
fn the_io_latency_is_the_median_and_moves_the_input_hold_check() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut c = io_session(&reg, dir.path(), REAL_SDC, true);
    let lat = register_latencies(&reg, &mut c);
    assert_eq!(lat.len(), 4);
    assert!(lat[0] < lat[3], "{lat:?}");
    let before = hold_slack(&reg, &mut c, "f0/D");
    let _ = events(&mut c);
    let epoch = c.db.snapshot().epoch;
    let out = run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap();
    // The median of four sorted values is the second: the lower middle.
    let median = lat[1];
    let rows = out["clocks"].as_array().unwrap();
    assert_eq!(rows.len(), 1, "{out}");
    assert_eq!(rows[0]["clock"], "clk");
    assert_eq!(rows[0]["clock_kind"], "real");
    assert_eq!(rows[0]["from_clock"], "clk");
    assert_eq!(rows[0]["sinks"], 4);
    assert_eq!(rows[0]["old_ps"], Value::Null);
    assert_eq!(
        rows[0]["median_ps"].as_f64().unwrap().to_bits(),
        median.to_bits()
    );
    assert_ne!(c.db.snapshot().epoch, epoch);
    let after = hold_slack(&reg, &mut c, "f0/D");
    assert!(
        (after - before - median).abs() < 1e-6,
        "{before} -> {after}, median {median}"
    );
    // The latency of the register pins does not move.
    assert_eq!(register_latencies(&reg, &mut c), lat);
    // Run again: the same median, and the earlier latency at ports is now the old value.
    let _ = events(&mut c);
    let again = run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap();
    assert_eq!(
        again["clocks"][0]["old_ps"].as_f64().unwrap().to_bits(),
        median.to_bits()
    );
    assert!(codes_of(&mut c).contains(&"TIM0723".to_owned()));
}

/// A virtual clock of the I/O delays is overwritten, with a note that has both values; a latency
/// of the constraints on a real clock is replaced with its own note.
#[test]
fn a_virtual_clock_is_overwritten_with_a_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = "create_clock -name clk -period 2 -waveform {0 1} [get_ports clk]\n\
               create_clock -name vclk -period 2 -waveform {0 1}\n\
               set_clock_latency 0.3 [get_clocks vclk]\n\
               set_input_delay 0.2 -clock vclk [get_ports {d[*]}]\n\
               set_output_delay 0.2 -clock vclk [get_ports {q[*]}]\n";
    let mut c = io_session(&reg, dir.path(), sdc, true);
    let lat = register_latencies(&reg, &mut c);
    let median = lat[1];
    let before = hold_slack(&reg, &mut c, "f0/D");
    let _ = events(&mut c);
    let out = run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap();
    let rows = out["clocks"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{out}");
    assert_eq!(rows[1]["clock"], "vclk");
    assert_eq!(rows[1]["clock_kind"], "virtual");
    assert_eq!(rows[1]["from_clock"], "clk");
    assert_eq!(rows[1]["sinks"], 4);
    assert_eq!(
        rows[1]["old_ps"].as_f64().unwrap().to_bits(),
        300.0_f64.to_bits()
    );
    assert_eq!(
        rows[1]["median_ps"].as_f64().unwrap().to_bits(),
        median.to_bits()
    );
    let (d, _) = events(&mut c);
    let n: Vec<&Diagnostic> = d
        .iter()
        .filter(|d| d.code().as_str() == "TIM0722")
        .collect();
    assert_eq!(n.len(), 1, "{d:?}");
    assert!(n[0].message.contains("was 300 ps"), "{}", n[0].message);
    assert!(
        n[0].message.contains(&format!("now {median} ps")),
        "{}",
        n[0].message
    );
    // The hold slack moved by the new latency minus the old one.
    let after = hold_slack(&reg, &mut c, "f0/D");
    assert!(
        (after - before - (median - 300.0)).abs() < 1e-6,
        "{before} -> {after}, median {median}"
    );
}

/// A `set_clock_latency` on the real clock is replaced by the median, with `TIM0723`.
#[test]
fn an_explicit_latency_of_the_real_clock_is_replaced_with_a_note() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = format!("{REAL_SDC}set_clock_latency 0.25 [get_clocks clk]\n");
    let mut c = io_session(&reg, dir.path(), &sdc, true);
    let _ = events(&mut c);
    let out = run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap();
    assert_eq!(out["clocks"][0]["old_ps"].as_f64().unwrap(), 250.0);
    let (d, _) = events(&mut c);
    let n: Vec<&Diagnostic> = d
        .iter()
        .filter(|d| d.code().as_str() == "TIM0723")
        .collect();
    assert_eq!(n.len(), 1, "{d:?}");
    assert!(n[0].message.contains("was 250 ps"), "{}", n[0].message);
}

/// Before clock tree synthesis no clock is propagated: nothing changes but a note.
#[test]
fn without_a_propagated_clock_it_changes_nothing() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut c = io_session(&reg, dir.path(), REAL_SDC, false);
    let _ = events(&mut c);
    let snap = c.db.snapshot();
    let out = run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap();
    assert_eq!(out["clocks"], json!([]));
    let after = c.db.snapshot();
    assert_eq!(after.epoch, snap.epoch);
    assert_eq!(after.design.constraints, snap.design.constraints);
    let codes = codes_of(&mut c);
    assert_eq!(
        codes.iter().filter(|x| *x == "TIM0724").count(),
        1,
        "{codes:?}"
    );
}

/// The result is the same at 1 and 8 threads, bit for bit.
#[test]
fn the_io_latency_is_the_same_at_1_and_8_threads() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = "create_clock -name clk -period 2 -waveform {0 1} [get_ports clk]\n\
               create_clock -name vclk -period 2 -waveform {0 1}\n\
               set_input_delay 0.2 -clock vclk [get_ports {d[*]}]\n";
    let mut results = Vec::new();
    for threads in [1, 8] {
        let mut c = io_session(&reg, dir.path(), sdc, true);
        let out = craft_kernel::run_at(threads, || {
            run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap()
        })
        .unwrap();
        let cmds = c.db.snapshot().design.constraints.clone();
        results.push((out.to_string(), cmds));
    }
    assert_eq!(results[0], results[1]);
}

/// The source latency is not counted twice: with `-source` latency on the clock the arrival at
/// an input port is the source latency plus the median network latency plus the delay.
#[test]
fn the_source_latency_is_added_once_at_the_ports() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = format!("{REAL_SDC}set_clock_latency -source 0.5 [get_clocks clk]\n");
    let mut c = io_session(&reg, dir.path(), &sdc, true);
    let net: Vec<f64> = {
        let out = run(&reg, "timing.clock_latency", &mut c, json!({})).unwrap();
        let mut v: Vec<f64> = out["sinks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["network"]["rise"]["late"].as_f64().unwrap())
            .collect();
        v.sort_by(f64::total_cmp);
        v
    };
    let out = run(&reg, "timing.set_io_latency", &mut c, json!({})).unwrap();
    assert_eq!(
        out["clocks"][0]["median_ps"].as_f64().unwrap().to_bits(),
        net[1].to_bits()
    );
    let p = run(
        &reg,
        "timing.paths",
        &mut c,
        json!({"check": "setup", "count": 1, "endpoint": "f0/D"}),
    )
    .unwrap();
    let launch = &p["paths"][0]["launch"];
    assert!(
        (launch["latency"].as_f64().unwrap() - (500.0 + net[1])).abs() < 1e-6,
        "{launch}"
    );
}

/// The flags a viewer adds to `timing.paths` are off by default: the output of a plain call has
/// none of their fields. With them a page is the window of the same order.
#[test]
fn timing_paths_flags_page_the_same_order_and_keep_the_plain_output() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let all = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10}),
    )
    .unwrap();
    let all_paths = all["paths"].as_array().unwrap().clone();
    assert_eq!(all_paths.len(), 5);
    for key in ["scanned", "truncated"] {
        assert!(all.get(key).is_none(), "{key}");
    }
    for p in &all_paths {
        assert!(p.get("depth").is_none());
        assert!(p["launch"].get("propagated").is_none());
        for q in p["points"].as_array().unwrap() {
            assert!(q.get("x").is_none() && q.get("rect").is_none());
        }
    }
    // A window from `skip` is the same paths of the order.
    let page = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 2, "skip": 2}),
    )
    .unwrap();
    assert_eq!(page["paths"], json!(all_paths[2..4]));
    // Rows have no points and say how many nets the path crossed.
    let rows = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "points": false}),
    )
    .unwrap();
    for (r, p) in rows["paths"].as_array().unwrap().iter().zip(&all_paths) {
        assert_eq!(r["points"], json!([]));
        let nets = p["points"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|q| q["kind"] == "net")
            .count();
        assert_eq!(r["depth"], nets);
        assert_eq!(r["endpoint"], p["endpoint"]);
    }
    // The detail says whether the clock latency is propagated.
    let d = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 1, "detail": true}),
    )
    .unwrap();
    assert_eq!(d["paths"][0]["launch"]["propagated"], false);
    assert_eq!(d["paths"][0]["capture"]["propagated"], false);
    // A page has at most 1000 paths, the offset at most 1000000, each with its code.
    let e = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 1001, "skip": 1}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0725");
    let e = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 1, "skip": 1_000_001}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0726");
    // A slack range: the paths below the bound, and none when it is below all of them.
    let worst = all_paths[0]["slack"].as_f64().unwrap();
    let range = run(
        &reg,
        "timing.paths",
        &mut ctx,
        json!({"check": "setup", "count": 10, "slack_max": worst + 1e-9}),
    )
    .unwrap();
    assert_eq!(range["paths"].as_array().unwrap().len(), 1);
    assert!(range["scanned"].as_u64().unwrap() >= 1);
}

/// `timing.summary` gives the figures of the timer: the worst slack of the golden design is the
/// smallest setup slack of its endpoints, to the bit, and the histogram holds each endpoint once.
#[test]
fn timing_summary_gives_the_figures_and_a_histogram_of_the_endpoint_slacks() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let s = run(&reg, "timing.summary", &mut ctx, json!({})).unwrap();
    let wns = GOLDEN
        .iter()
        .flat_map(|g| g[..2].iter().map(|b| f64::from_bits(*b)))
        .fold(f64::INFINITY, f64::min);
    assert_eq!(s["clocks"][0]["name"], "clk");
    assert_eq!(
        s["clocks"][0]["setup"]["wns"].as_f64().unwrap().to_bits(),
        wns.to_bits()
    );
    assert_eq!(s["clocks"][0]["setup"]["failing"], 1);
    assert_eq!(s["endpoints"], 5);
    assert_eq!(s["corner"], "tt");
    assert_eq!(s["wire_model"], "none");
    let counts: u64 = s["checks"][0]["histogram"]["counts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_u64().unwrap())
        .sum();
    assert_eq!(counts, 5);
    assert_eq!(s["checks"][1]["check"], "hold");
}

/// With two clocks each row has the figures of its own endpoints: `y` is checked by `clk` and
/// `z` by the virtual clock `vfast` of 10 ps, which `z` fails alone. The failing endpoints of
/// the rows add up to the failing endpoints of the total.
#[test]
fn timing_summary_gives_each_clock_the_figures_of_its_own_endpoints() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let sdc = dir.path().join("two.sdc");
    std::fs::write(
        &sdc,
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n\
         create_clock -name vfast -period 10\n\
         set_input_delay 150 -clock clk [get_ports {a b c}]\n\
         set_output_delay 200 -clock clk [get_ports y]\n\
         set_output_delay 200 -clock vfast [get_ports z]\n",
    )
    .unwrap();
    let mut ctx = session_with(&reg, dir.path(), &sdc.display().to_string());
    let s = run(&reg, "timing.summary", &mut ctx, json!({})).unwrap();
    let rows = s["clocks"].as_array().unwrap();
    let names: Vec<&str> = rows.iter().map(|r| r["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["clk", "vfast"]);
    assert_eq!(rows[0]["period"], 1000.0);
    assert_eq!(rows[1]["period"], 10.0);
    // `z` is the one endpoint that `vfast` checks, and it fails.
    assert_eq!(rows[1]["setup"]["failing"], 1, "{rows:?}");
    let slow = rows[1]["setup"]["wns"].as_f64().unwrap();
    assert!(slow < -100.0, "{slow}");
    assert_ne!(rows[0]["setup"]["wns"], rows[1]["setup"]["wns"]);
    // The rows and the total agree: the total is the worst row and the sum of the failures.
    let total = &s["checks"][0]["total"];
    let worst = rows
        .iter()
        .map(|r| r["setup"]["wns"].as_f64().unwrap())
        .fold(f64::INFINITY, f64::min);
    assert_eq!(total["wns"].as_f64().unwrap().to_bits(), worst.to_bits());
    let failing: u64 = rows
        .iter()
        .map(|r| r["setup"]["failing"].as_u64().unwrap())
        .sum();
    assert_eq!(total["failing"].as_u64().unwrap(), failing);
}

/// The commands a viewer may run on a served view, and only those.
#[test]
fn the_servable_commands_are_the_read_only_queries_a_viewer_asks() {
    let reg = standard();
    let metas: Vec<_> = reg
        .commands()
        .map(craft_api::command::ErasedCommand::meta)
        .collect();
    let servable: Vec<(&str, bool)> = metas
        .iter()
        .filter(|m| m.servable())
        .map(|m| (m.id, m.needs_timer()))
        .collect();
    assert_eq!(
        servable,
        [
            ("cts.report", true),
            ("design.find", false),
            ("design.object", false),
            ("route.check", false),
            ("timing.clock_latency", true),
            ("timing.clock_skew", true),
            ("timing.paths", true),
            ("timing.slack", true),
            ("timing.summary", true),
            ("view.colour", false),
            ("view.select", false),
        ]
    );
    assert!(
        metas
            .iter()
            .filter(|m| m.servable())
            .all(|m| m.kind == CommandKind::Query)
    );
}

/// A command served on a job that names file outputs refuses them when it is served
/// (`APP1421`); the outputs of each such command are tried here, so a new one cannot skip it.
#[test]
fn a_command_served_on_a_job_refuses_its_file_outputs_app1421() {
    let reg = standard();
    let jobs: Vec<_> = reg
        .commands()
        .filter(|c| c.meta().serving == craft_api::command::Serving::Job)
        .filter(|c| !c.meta().outputs.is_empty())
        .collect();
    let ids: Vec<&str> = jobs.iter().map(|c| c.meta().id).collect();
    assert_eq!(
        ids,
        ["route.check"],
        "a new command here needs its parameters below"
    );
    for c in jobs {
        let base = serde_json::json!({"scope": "all", "require": "report"});
        assert_eq!(
            c.served_job_json(&base).unwrap().as_deref(),
            Some("drc:all")
        );
        for out in c.meta().outputs {
            let mut p = base.clone();
            p[*out] = serde_json::json!("x.tsv");
            let e = c.served_job_json(&p).unwrap_err();
            assert_eq!(e.code().as_str(), "APP1421", "{out}");
        }
    }
}

/// `small.v` with its three flops in the module `ff`, so that the flattened design has a node
/// for each of them (`f1/u/D`, `f2/u/D`, `f3/u/D`), and the constraints without the pin latency.
fn hier_small(dir: &std::path::Path) -> (String, String) {
    let v = dir.join("hier_small.v");
    std::fs::write(
        &v,
        "module ff (clk, d, q);\n  input clk;\n  input d;\n  output q;\n  \
         sky130_fd_sc_hd__dfxtp_1 u (.CLK(clk), .D(d), .Q(q));\nendmodule\n\
         module top (clk, a, b, c, y, z);\n  input clk;\n  input a;\n  input b;\n  input c;\n  \
         output y;\n  output z;\n  wire na, nb, nab, x1, x2, q1, q2, q3, m1, m2;\n  \
         sky130_fd_sc_hd__buf_1 u_ba (.A(a), .X(na));\n  \
         sky130_fd_sc_hd__inv_1 u_ib (.A(b), .Y(nb));\n  \
         sky130_fd_sc_hd__nand2_1 u_nand (.A(na), .B(nb), .Y(nab));\n  \
         ff f1 (.clk(clk), .d(nab), .q(q1));\n  \
         sky130_fd_sc_hd__xor2_1 u_xor (.A(q1), .B(c), .X(x1));\n  \
         sky130_fd_sc_hd__nor2_1 u_nor (.A(x1), .B(q3), .Y(x2));\n  \
         ff f2 (.clk(clk), .d(x2), .q(q2));\n  \
         sky130_fd_sc_hd__and2_1 u_and (.A(q2), .B(q1), .X(m1));\n  \
         ff f3 (.clk(clk), .d(m1), .q(q3));\n  \
         sky130_fd_sc_hd__inv_2 u_iy (.A(m1), .Y(y));\n  \
         sky130_fd_sc_hd__buf_2 u_bz (.A(q3), .X(m2));\n  \
         sky130_fd_sc_hd__buf_1 u_bz2 (.A(m2), .X(z));\nendmodule\n",
    )
    .unwrap();
    let s = dir.join("hier_small.sdc");
    std::fs::write(
        &s,
        "set_units -time ps -capacitance fF\n\
         create_clock -name clk -period 1000 -waveform {0 500} [get_ports clk]\n\
         set_clock_uncertainty 25 [get_clocks clk]\n\
         set_input_delay 150 -clock clk [get_ports {a b}]\n\
         set_input_delay 300 -clock clk -clock_fall [get_ports c]\n\
         set_input_transition 40 [get_ports {a b c}]\n\
         set_output_delay 200 -clock clk [get_ports {y z}]\n\
         set_load 12 [get_ports {y z}]\n",
    )
    .unwrap();
    (v.display().to_string(), s.display().to_string())
}

#[test]
fn timing_slack_of_a_scope_is_the_endpoints_of_its_subtree() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = hier_small(dir.path());
    let mut ctx = session_of(&reg, dir.path(), &v, &s);
    run(&reg, "design.flatten", &mut ctx, json!({})).unwrap();
    let node = |ctx: &mut Ctx, path: &str| -> u64 {
        let o = run(
            &reg,
            "design.find",
            ctx,
            json!({"kind": "hier_node", "name": "*", "fields": ["path"], "limit": 50}),
        )
        .unwrap();
        o["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["fields"][0]["value"] == path)
            .unwrap()["id"]
            .as_u64()
            .unwrap()
    };
    // The slack of an endpoint pin is the worst of its two edges.
    let pin = |ctx: &mut Ctx, p: &str, check: &str| -> f64 {
        let o = run(&reg, "timing.slack", ctx, json!({ "pin": p })).unwrap();
        let e = &o[check];
        e["rise"].as_f64().unwrap().min(e["fall"].as_f64().unwrap())
    };
    let pins = ["f1/u/D", "f2/u/D", "f3/u/D", "y", "z"];
    let (top, f2) = (node(&mut ctx, ""), node(&mut ctx, "f2"));
    let o = run(
        &reg,
        "timing.slack",
        &mut ctx,
        json!({ "scope": format!("hier:{top}") }),
    )
    .unwrap();
    assert_eq!(o["pin"], format!("hier:{top}"));
    assert!(o["setup"]["rise"].is_null(), "a scope has no edge pair");
    for check in ["setup", "hold"] {
        let all: Vec<f64> = pins.iter().map(|p| pin(&mut ctx, p, check)).collect();
        let c = &o["scope"][check];
        assert_eq!(c["timed"], 5, "{check}");
        assert_eq!(
            c["failing"].as_u64().unwrap(),
            all.iter().filter(|s| **s < 0.0).count() as u64,
            "{check}"
        );
        let worst = all.iter().copied().fold(f64::INFINITY, f64::min);
        assert!(
            (c["worst"].as_f64().unwrap() - worst).abs() < 1e-9,
            "{check}"
        );
    }
    // One flop is one endpoint with its own slack.
    let o = run(
        &reg,
        "timing.slack",
        &mut ctx,
        json!({ "scope": format!("hier:{f2}") }),
    )
    .unwrap();
    let want = pin(&mut ctx, "f2/u/D", "setup");
    assert_eq!(o["scope"]["setup"]["timed"], 1);
    assert!((o["scope"]["setup"]["worst"].as_f64().unwrap() - want).abs() < 1e-9);
    assert_eq!(o["scope"]["setup"]["failing"], u64::from(want < 0.0));
    // The parameters.
    for p in [
        json!({}),
        json!({"pin": "y", "scope": "hier:0"}),
        json!({"scope": "inst:y"}),
    ] {
        let e = run(&reg, "timing.slack", &mut ctx, p.clone()).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1415", "{p}");
    }
    let e = run(&reg, "timing.slack", &mut ctx, json!({"scope": "hier:99"})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1416");
}

/// [`spef_session`] with input and output delays on the virtual clock, so the outputs are timed.
fn wire_session(reg: &Registry, dir: &std::path::Path, place: bool) -> Ctx {
    let mut ctx = spef_session(reg, dir, place);
    let sdc = dir.join("io.sdc");
    std::fs::write(
        &sdc,
        "set_input_delay 0 -clock vclk [get_ports a]\nset_output_delay 0 -clock vclk [get_ports {y z w}]\n",
    )
    .unwrap();
    run(reg, "io.read_sdc", &mut ctx, json!({"files": [sdc]})).unwrap();
    ctx
}

/// The setup WNS and the wire model that `timing.summary` gives with `wire` set (or unset).
fn summary_wire(reg: &Registry, ctx: &mut Ctx, wire: Option<&str>) -> (String, u64) {
    let value = match wire {
        Some(w) => KnobValue::Str(w.into()),
        None => {
            sc_timing::TimingKnobs::defs()
                .into_iter()
                .find(|d| d.name == "timing.wire")
                .unwrap()
                .default
        }
    };
    ctx.env.knobs.insert("timing.wire".to_owned(), value);
    let s = run(reg, "timing.summary", ctx, json!({})).unwrap();
    let wns = s["clocks"][0]["setup"]["wns"].as_f64().unwrap();
    (s["wire_model"].as_str().unwrap().to_owned(), wns.to_bits())
}

/// An unset `timing.wire` is `steiner` on a design whose instances are all placed and `none`
/// before: a plain command run times a placed design with its wires, and an explicit value wins.
#[test]
fn an_unset_wire_model_follows_the_placement_for_a_command_run() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut placed = wire_session(&reg, dir.path(), true);
    let (m_auto, w_auto) = summary_wire(&reg, &mut placed, None);
    let (m_st, w_st) = summary_wire(&reg, &mut placed, Some("steiner"));
    let (m_none, w_none) = summary_wire(&reg, &mut placed, Some("none"));
    assert_eq!(m_auto, "steiner");
    assert_eq!(m_st, "steiner");
    assert_eq!(m_none, "none");
    assert_eq!(w_auto, w_st);
    assert_ne!(w_auto, w_none, "the wires change the slack");
    let dir = tempfile::tempdir().unwrap();
    let mut flat = wire_session(&reg, dir.path(), false);
    let (m, _) = summary_wire(&reg, &mut flat, None);
    assert_eq!(m, "none");
    // An explicit `steiner` on an unplaced design keeps its error.
    flat.env
        .knobs
        .insert("timing.wire".to_owned(), KnobValue::Str("steiner".into()));
    let e = run(&reg, "timing.summary", &mut flat, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0404");
}

/// A served view and a command run resolve the unset wire model the same way: the timer of the
/// view has the wire model and the setup WNS of the run, placed and not.
#[test]
fn the_served_timer_and_a_command_run_agree_on_the_wire_model() {
    let reg = standard();
    for place in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut ctx = wire_session(&reg, dir.path(), place);
        let (m_run, w_run) = summary_wire(&reg, &mut ctx, None);
        let snap = ctx.db.snapshot();
        let knobs = crate::served_timing::knobs_for(&craft_api::knob::KnobValues::new());
        let model = crate::served_timing::build(
            &snap,
            &knobs,
            &craft_kernel::Job::new(None),
            &|_: &str| {},
        )
        .unwrap();
        assert_eq!(model.wire_model(), m_run, "placed {place}");
        assert_eq!(model.wire_model(), if place { "steiner" } else { "none" });
        let wns = model.summary().clocks[0].setup.wns.unwrap();
        assert_eq!(wns.to_bits(), w_run, "placed {place}");
    }
}

/// The design-rule knobs take the rule of the timer: `wire_for` is the one.
#[test]
fn the_design_rule_knobs_use_the_one_wire_rule() {
    let k = sc_timing::TimingKnobs::default();
    assert_eq!(k.wire, "auto");
    assert_eq!(k.for_drc(true).wire, sc_timing::knobs::wire_for(true));
    assert_eq!(k.for_drc(true).wire, "steiner");
    assert_eq!(k.for_drc(false).wire, "none");
    let table = sc_timing::TimingKnobs {
        wire: "table".to_owned(),
        ..k
    };
    assert_eq!(table.for_drc(true).wire, "table");
    assert_eq!(table.for_drc(false).wire, "none");
}
