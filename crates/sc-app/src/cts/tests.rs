//! The clock tree commands on the sky130 netlist of the help examples.

#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::command::CommandKind;
use craft_api::diag::Diagnostic;
use craft_api::fact::Fact;
use craft_api::knob::Knobs;
use craft_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use serde_json::{Value, json};

use crate::Registry;
use craft_cmd_base::BuildId;

pub(super) fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

pub(super) fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

fn help_data(name: &str) -> String {
    std::path::Path::new(crate::manifest_dir())
        .join("help/data")
        .join(name)
        .display()
        .to_string()
}

/// sky130 loaded, `clock_tree.v` and its constraints read.
fn session(reg: &Registry, dir: &std::path::Path) -> Ctx {
    session_with(
        reg,
        dir,
        &help_data("clock_tree.v"),
        &help_data("clock_tree.sdc"),
    )
}

/// sky130 loaded, the netlist `v` and the constraints `s` read.
pub(super) fn session_with(reg: &Registry, dir: &std::path::Path, v: &str, s: &str) -> Ctx {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = Ctx::new(craft_db::Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain(sc_timing::HfnKnobs::defs())
        .chain([craft_kernel::backend_knob("sta")])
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
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    run(reg, "io.read_sdc", &mut ctx, json!({"files": [s]})).unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

pub(super) fn codes(ctx: &mut Ctx) -> Vec<String> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| d.code().as_str().to_owned())
        .collect()
}

#[test]
fn the_contracts_are_those_of_the_design_page() {
    let reg = standard();
    let m = |id: &str| reg.command(id).unwrap().meta();
    let a = m("cts.adopt");
    assert_eq!(a.kind, CommandKind::Mutation);
    assert_eq!(a.provides, [Fact::ClockTree]);
    assert_eq!(
        a.requires,
        [
            Fact::Library,
            Fact::Netlist,
            Fact::Constraints,
            Fact::Placed
        ]
    );
    let r = m("cts.report");
    assert_eq!(r.kind, CommandKind::Query);
    assert_eq!(r.requires, [Fact::Netlist, Fact::ClockTree]);
    let x = m("cts.remove");
    assert_eq!(
        x.invalidates,
        [Fact::ClockTree, Fact::Parasitics, Fact::GlobalRouted]
    );
    for id in ["cts.group", "cts.balance_point", "cts.exclude"] {
        assert_eq!(m(id).requires, [Fact::Netlist, Fact::Constraints], "{id}");
        assert_eq!(m(id).provides.len(), 0);
    }
    assert!(m("place.global").invalidates.contains(&Fact::ClockTree));
    assert!(m("place.detailed").invalidates.contains(&Fact::ClockTree));
    // `scope = illegal` keeps the trees, so the contract of legalisation keeps the fact.
    assert!(!m("place.legalize").invalidates.contains(&Fact::ClockTree));
}

#[test]
fn adopt_report_user_data_and_remove() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("sdc".to_owned()),
    );
    let before = craft_db::view::view(
        &ctx.db.snapshot().design,
        craft_db::view::ViewOpts::default(),
    );

    // The report needs a record.
    let e = run(&reg, "cts.report", &mut ctx, json!({})).unwrap_err();
    assert_eq!(e.code().as_str(), "CTR0201");

    let out = run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    assert_eq!(
        out,
        json!({"trees": 1, "nodes": 8, "sinks": 4, "gates": 0, "repeaters": 3})
    );
    let rep = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    let t = &rep["trees"][0];
    assert_eq!(t["root"], "clk");
    assert_eq!(t["clocks"], json!(["clk"]));
    assert_eq!(t["builder"], "adopted");
    assert_eq!(
        (&t["levels"], &t["sinks"], &t["buffers"]),
        (&json!(2), &json!(4), &json!(3))
    );
    assert_eq!((&t["owned"], &t["nets"]), (&json!(3), &json!(4)));
    // Ideal clocks: every latency is that of the constraints, 0.
    let lat = &t["latency"][0];
    assert_eq!(
        (&lat["clock"], &lat["propagated"], &lat["sinks"]),
        (&json!("clk"), &json!(false), &json!(4))
    );
    assert_eq!(lat["rise"]["skew"], json!(0.0));
    assert!(!codes(&mut ctx).contains(&"CTR0303".to_owned()));

    let u = run(
        &reg,
        "cts.group",
        &mut ctx,
        json!({"name": "a", "pins": ["f1/CLK", "f0/CLK"], "target_skew_ps": 5.0}),
    )
    .unwrap();
    assert_eq!(u["groups"], 1);
    let e = run(
        &reg,
        "cts.group",
        &mut ctx,
        json!({"name": "b", "pins": ["nope/CLK"]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "CTR0301");
    assert!(e.message.contains("nope/CLK"));
    let e = run(
        &reg,
        "cts.balance_point",
        &mut ctx,
        json!({"pin": "f2/CLK", "offset_ps": f64::NAN}),
    );
    assert!(e.is_err());
    run(
        &reg,
        "cts.balance_point",
        &mut ctx,
        json!({"pin": "f2/CLK", "offset_ps": 25.0}),
    )
    .unwrap();
    let u = run(
        &reg,
        "cts.exclude",
        &mut ctx,
        json!({"pins": ["f3/CLK", "clk"]}),
    )
    .unwrap();
    assert_eq!(
        (&u["groups"], &u["balance_points"], &u["exclude"]),
        (&json!(1), &json!(1), &json!(2))
    );

    let rm = run(&reg, "cts.remove", &mut ctx, json!({})).unwrap();
    assert_eq!(rm, json!({"repeaters": 3, "nets": 3, "moved": 4}));
    let d = ctx.db.snapshot().design;
    let rec = sc_ctree::ClockTreeRecord::of(&d).unwrap();
    assert_eq!(rec.state(), &sc_ctree::State::Absent);
    assert_eq!(rec.user().groups[0].pins, ["f0/CLK", "f1/CLK"]);
    // No clock buffer is left and every register is on the clock net.
    let after = craft_db::view::view(&d, craft_db::view::ViewOpts::default());
    let lines = &after["clock_tree"];
    assert!(lines.iter().all(|l| !l.contains("clkbuf")), "{lines:?}");
    assert_eq!(lines.iter().filter(|l| l.contains("CLK=clk")).count(), 4);
    assert_ne!(after, before);
    // Adoption again finds the tree without repeaters.
    let out = run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    assert_eq!(out["repeaters"], 0);
    assert_eq!(out["sinks"], 4);
}

/// With propagated clocks `cts.report` gives the latencies of `timing.clock_latency` and the
/// global skew of `timing.clock_skew`; when the timer cannot be built it says so with
/// `CTR0305` and the error of the timer.
#[test]
fn the_report_gives_the_latency_of_the_timing_queries() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    let rep = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    let l = &rep["trees"][0]["latency"][0];
    assert_eq!((&l["propagated"], &l["sinks"]), (&json!(true), &json!(4)));
    let lat = run(&reg, "timing.clock_latency", &mut ctx, json!({})).unwrap();
    let sinks = lat["sinks"].as_array().unwrap();
    assert_eq!(sinks.len(), 4);
    let early: Vec<f64> = sinks
        .iter()
        .map(|s| s["latency"]["rise"]["early"].as_f64().unwrap())
        .collect();
    let late: Vec<f64> = sinks
        .iter()
        .map(|s| s["latency"]["rise"]["late"].as_f64().unwrap())
        .collect();
    let min = early.iter().copied().fold(f64::INFINITY, f64::min);
    let max = late.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    // Two buffers deep: the latency is positive.
    assert!(min > 0.0, "{min}");
    assert_eq!(
        l["rise"]["min_latency"].as_f64().unwrap().to_bits(),
        min.to_bits()
    );
    assert_eq!(
        l["rise"]["max_latency"].as_f64().unwrap().to_bits(),
        max.to_bits()
    );
    let sk = run(&reg, "timing.clock_skew", &mut ctx, json!({})).unwrap();
    assert_eq!(sk["clocks"][0]["rise"], l["rise"]);
    // A timer that cannot be built: Steiner wires on a design that is not placed.
    ctx.env.knobs.insert(
        "timing.wire".to_owned(),
        KnobValue::Str("steiner".to_owned()),
    );
    let _ = codes(&mut ctx);
    let rep = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    assert_eq!(rep["trees"][0]["latency"], json!([]));
    assert_eq!(rep["insertion_delay_max_ps"], Value::Null);
    // The levels need no timer: two buffers deep.
    assert_eq!(rep["buffer_levels"], json!(2));
    let (d, _) = ctx.env.events.take_sorted();
    let n: Vec<_> = d
        .iter()
        .filter(|(_, _, d)| d.code().as_str() == "CTR0305")
        .map(|(_, _, d)| d.message.clone())
        .collect();
    assert_eq!(n.len(), 1, "{n:?}");
    assert!(
        n[0].contains("the timer cannot be built: TIM0404"),
        "{}",
        n[0]
    );
}

/// The report splits the latest sink's latency by role: the adopted buffers are `unknown`, the net
/// of the port is `port`, the start and the stages add up to the latency, and every buffer is
/// counted once.
#[test]
fn the_report_splits_the_latest_latency_by_role() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    let rep = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    let a = &rep["attribution"];
    assert_eq!(a.as_array().unwrap().len(), 1);
    let a = &a[0];
    assert_eq!(a["clock"], json!("clk"));
    let roles = a["roles"].as_array().unwrap();
    let names: Vec<&str> = roles.iter().map(|r| r["role"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "port", "cluster", "line", "delay", "tune", "root", "gate", "unknown"
        ]
    );
    let get = |n: &str, k: &str| roles.iter().find(|r| r["role"] == n).unwrap()[k].clone();
    // Two buffers deep, three buffers in all, none made by a builder.
    assert_eq!(get("unknown", "cells"), json!(3));
    assert_eq!(get("unknown", "stages"), json!(2));
    assert_eq!(get("port", "stages"), json!(1));
    assert_eq!(get("cluster", "cells"), json!(0));
    let sum: f64 = roles
        .iter()
        .map(|r| r["latency_ps"].as_f64().unwrap())
        .sum();
    let total = a["start_ps"].as_f64().unwrap() + sum;
    let lat = a["latency_ps"].as_f64().unwrap();
    assert!((total - lat).abs() < 1e-6, "{total} {lat}");
    assert_eq!(
        lat.to_bits(),
        rep["trees"][0]["latency"][0]["rise"]["max_latency"]
            .as_f64()
            .unwrap()
            .to_bits()
    );
    // One tree: no attribution.
    let one = run(&reg, "cts.report", &mut ctx, json!({"tree": 0})).unwrap();
    assert!(one.get("attribution").is_none());
}

/// The netlist and the constraints of a design with one clock gate: two trees.
fn write_gated(dir: &std::path::Path) -> (String, String) {
    let v = dir.join("gated.v");
    std::fs::write(
        &v,
        "module gated (clk, en, d, q);\n\
         input clk, en;\n\
         input [4:0] d;\n\
         output [4:0] q;\n\
         wire c0, g, c1;\n\
         sky130_fd_sc_hd__clkbuf_4 cb0 (.A(clk), .X(c0));\n\
         sky130_fd_sc_hd__dlclkp_1 cg (.CLK(c0), .GATE(en), .GCLK(g));\n\
         sky130_fd_sc_hd__clkbuf_4 cb1 (.A(g), .X(c1));\n\
         sky130_fd_sc_hd__dfxtp_1 f0 (.D(d[0]), .CLK(c0), .Q(q[0]));\n\
         sky130_fd_sc_hd__dfxtp_1 f1 (.D(d[1]), .CLK(c0), .Q(q[1]));\n\
         sky130_fd_sc_hd__dfxtp_1 f2 (.D(d[2]), .CLK(c1), .Q(q[2]));\n\
         sky130_fd_sc_hd__dfxtp_1 f3 (.D(d[3]), .CLK(c1), .Q(q[3]));\n\
         sky130_fd_sc_hd__dfxtp_1 f4 (.D(d[4]), .CLK(c1), .Q(q[4]));\n\
         endmodule\n",
    )
    .unwrap();
    let s = dir.join("gated.sdc");
    std::fs::write(
        &s,
        "set_units -time ns -capacitance pF\n\
         create_clock -name clk -period 2 -waveform {0 1} [get_ports clk]\n\
         set_input_transition 0.1 [all_inputs]\n\
         set_input_delay 0.2 -clock clk [get_ports {d[*] en}]\n\
         set_output_delay 0.2 -clock clk [get_ports {q[*]}]\n\
         set_load 0.01 [all_outputs]\n",
    )
    .unwrap();
    (v.display().to_string(), s.display().to_string())
}

/// A clock gate splits the clock into two trees. Each tree of `cts.report` has the latencies of
/// its own register sinks only, equal bit for bit to the smallest and largest latency that
/// `timing.clock_latency` gives over the whole design for those sinks.
#[test]
#[allow(clippy::too_many_lines, reason = "one fixture, many checks")]
fn each_tree_reports_the_latency_of_its_own_sinks() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = write_gated(dir.path());
    let mut ctx = session_with(&reg, dir.path(), &v, &s);
    let out = run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    assert_eq!((&out["trees"], &out["gates"]), (&json!(2), &json!(1)));
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    let rep = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    let lat = run(&reg, "timing.clock_latency", &mut ctx, json!({})).unwrap();
    let all = lat["sinks"].as_array().unwrap();
    let trees = rep["trees"].as_array().unwrap();
    let mut regs: Vec<Vec<&str>> = Vec::new();
    for t in trees {
        let l = &t["latency"][0];
        assert_eq!(l["propagated"], json!(true), "{t}");
        // The register sinks under the root of this tree, by the names the latency query gives.
        let names: &[&str] = if t["parent_gate"].is_null() {
            &["f0/CLK", "f1/CLK"]
        } else {
            &["f2/CLK", "f3/CLK", "f4/CLK"]
        };
        let mine: Vec<&Value> = all
            .iter()
            .filter(|s| names.contains(&s["pin"].as_str().unwrap()))
            .collect();
        assert_eq!(l["sinks"], json!(mine.len()), "{t}");
        regs.push(mine.iter().map(|s| s["pin"].as_str().unwrap()).collect());
        for edge in ["rise", "fall"] {
            let min = mine
                .iter()
                .map(|s| s["latency"][edge]["early"].as_f64().unwrap())
                .fold(f64::INFINITY, f64::min);
            let max = mine
                .iter()
                .map(|s| s["latency"][edge]["late"].as_f64().unwrap())
                .fold(f64::NEG_INFINITY, f64::max);
            assert_eq!(
                l[edge]["min_latency"].as_f64().unwrap().to_bits(),
                min.to_bits(),
                "{edge} {t}"
            );
            assert_eq!(
                l[edge]["max_latency"].as_f64().unwrap().to_bits(),
                max.to_bits(),
                "{edge} {t}"
            );
        }
    }
    regs.sort();
    assert_eq!(
        regs,
        [vec!["f0/CLK", "f1/CLK"], vec!["f2/CLK", "f3/CLK", "f4/CLK"]]
    );
    // The tree below the gate is later than the tree of the source: its sinks are behind the
    // gate and a buffer.
    let below = trees.iter().find(|t| !t["parent_gate"].is_null()).unwrap();
    let above = trees.iter().find(|t| t["parent_gate"].is_null()).unwrap();
    assert!(
        below["latency"][0]["rise"]["min_latency"].as_f64().unwrap()
            > above["latency"][0]["rise"]["max_latency"].as_f64().unwrap()
    );
    // The totals: the gate sits behind one buffer (level 2) and the sinks below it behind one
    // more; the insertion delay is the latest latency of any tree and edge.
    assert_eq!(rep["buffer_levels"], json!(2));
    let latest = trees
        .iter()
        .flat_map(|t| ["rise", "fall"].map(|e| t["latency"][0][e]["max_latency"].as_f64().unwrap()))
        .fold(f64::NEG_INFINITY, f64::max);
    assert_eq!(
        rep["insertion_delay_max_ps"].as_f64().unwrap().to_bits(),
        latest.to_bits()
    );
    assert_eq!(
        latest.to_bits(),
        below["latency"][0]["rise"]["max_latency"]
            .as_f64()
            .unwrap()
            .max(below["latency"][0]["fall"]["max_latency"].as_f64().unwrap())
            .to_bits()
    );
}

/// An adopted tree on propagated clocks.
fn propagated(reg: &Registry, dir: &std::path::Path) -> Ctx {
    use craft_api::knob::KnobValue;
    let mut ctx = session(reg, dir);
    run(reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    ctx
}

fn bits(v: &Value) -> u64 {
    v.as_f64().unwrap().to_bits()
}

/// One tree and one subtree are reported on their own, with the figures of the whole report, and
/// a histogram of the sink arrivals whose counts, extremes and skew are those of the latencies.
#[test]
#[allow(clippy::too_many_lines, reason = "one scenario, in order")]
fn the_report_is_scoped_to_a_tree_or_a_subtree_and_has_a_histogram() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let all = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    assert_eq!(all["trees"][0]["tree"], 0);
    assert_eq!(all["trees"][0]["target_skew_ps"], Value::Null);
    assert!(all["trees"][0].get("histogram").is_none());
    let one = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "histogram_bins": 8}),
    )
    .unwrap();
    let t = &one["trees"][0];
    // The figures and the latency are those of the whole report.
    for k in [
        "root",
        "sinks",
        "wire_dbu",
        "levels",
        "latency",
        "steiner_wire_dbu",
    ] {
        assert_eq!(t[k], all["trees"][0][k], "{k}");
    }
    let h = &t["histogram"];
    assert_eq!(h["sinks"], 4);
    for k in ["early_rise", "early_fall", "late_rise", "late_fall"] {
        let c = h[k].as_array().unwrap();
        assert_eq!(c.len(), 8, "{k}");
        assert_eq!(c.iter().map(|x| x.as_u64().unwrap()).sum::<u64>(), 4, "{k}");
    }
    let l = &t["latency"][0]["rise"];
    assert_eq!(bits(&h["skew"]["rise"]), bits(&l["skew"]));
    assert_eq!(
        bits(&h["worst"]["late_rise"]["arrival"]),
        bits(&l["max_latency"])
    );
    assert_eq!(
        bits(&h["worst"]["early_rise"]["arrival"]),
        bits(&l["min_latency"])
    );
    assert_eq!(h["worst"]["late_rise"]["pin"], l["max_pin"]);
    // The other ends of the two spreads: the last early sink is never earlier than the first,
    // the first late sink never later than the last.
    let arr = |k: &str| h["worst"][k]["arrival"].as_f64().unwrap();
    assert!(arr("early_last_rise") >= arr("early_rise"));
    assert!(arr("late_first_rise") <= arr("late_rise"));
    assert!(
        (h["skew"]["late"]["rise"].as_f64().unwrap() - (arr("late_rise") - arr("late_first_rise")))
            .abs()
            < 1e-9
    );
    assert!(
        (h["skew"]["early"]["rise"].as_f64().unwrap()
            - (arr("early_last_rise") - arr("early_rise")))
        .abs()
            < 1e-9
    );
    assert!(h["lo"].as_f64().unwrap() <= h["hi"].as_f64().unwrap());
    // The subtree of the root is the tree; the subtree of a buffer below it has fewer sinks.
    let snap = ctx.db.snapshot();
    let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap();
    let tree = rec.tree(0).unwrap();
    let root_sub = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "subtree": 0, "histogram_bins": 8}),
    )
    .unwrap();
    assert_eq!(root_sub["trees"][0]["subtree"], 0);
    for k in [
        "root",
        "sinks",
        "wire_dbu",
        "levels",
        "latency",
        "histogram",
    ] {
        assert_eq!(root_sub["trees"][0][k], t[k], "{k}");
    }
    // The repeater with the fewest sinks below it.
    let sinks_below = |i: u32| {
        sc_ctree::report::depth_ranges(tree, i)
            .into_iter()
            .flatten()
            .filter(|&n| tree.role(n) == sc_ctree::record::Role::Sink)
            .count() as u64
    };
    let buffer = (1..tree.len())
        .filter(|&i| tree.role(i).is_repeater())
        .min_by_key(|&i| (sinks_below(i), i))
        .expect("a buffer");
    let sub_sinks = sinks_below(buffer);
    let sub = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "subtree": buffer, "histogram_bins": 4}),
    )
    .unwrap();
    let s = &sub["trees"][0];
    // The runs hold exactly the nodes of the subtree, one run for each depth.
    let runs: Vec<(u64, u64)> = s["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| (r[0].as_u64().unwrap(), r[1].as_u64().unwrap()))
        .collect();
    let member = |n: u32| {
        runs.iter()
            .any(|r| r.0 <= u64::from(n) && u64::from(n) < r.1)
    };
    let want: Vec<u32> = sc_ctree::report::depth_ranges(tree, buffer)
        .into_iter()
        .flatten()
        .collect();
    assert_eq!(
        (0..tree.len()).filter(|&n| member(n)).collect::<Vec<_>>(),
        want
    );
    assert!(all["trees"][0].get("runs").is_none());
    assert_eq!(s["sinks"], sub_sinks);
    assert_eq!(s["histogram"]["sinks"], sub_sinks);
    assert_eq!(s["latency"][0]["sinks"], sub_sinks);
    assert!((1..=4).contains(&sub_sinks), "{sub_sinks}");
    // The wire from the root of the scope to its parent is not part of the subtree.
    assert!(s["wire_dbu"].as_i64() < t["wire_dbu"].as_i64(), "{s} {t}");
}

#[test]
fn the_report_refuses_a_scope_that_does_not_exist_and_bins_out_of_range() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    for (p, code, text) in [
        (json!({"tree": 5}), "CTR0307", "no tree 5"),
        (json!({"subtree": 1}), "CTR0309", "needs `tree`"),
        (
            json!({"figures_only": true, "histogram_bins": 4}),
            "CTR0309",
            "needs the latency",
        ),
        (
            json!({"tree": 0, "subtree": 9999}),
            "CTR0307",
            "no node 9999",
        ),
        (json!({"histogram_bins": 0}), "CTR0308", "not from 1 to 256"),
        (
            json!({"histogram_bins": 257}),
            "CTR0308",
            "not from 1 to 256",
        ),
    ] {
        let e = run(&reg, "cts.report", &mut ctx, p.clone()).unwrap_err();
        assert_eq!(e.code().as_str(), code, "{p}");
        assert!(e.message.contains(text), "{p}: {}", e.message);
    }
}

/// `pins` asks for the clock pins it lists and nothing else; `network` adds the clock at the
/// pins of the clock network, buffers included; a single string and the old `pin` are errors.
#[test]
fn clock_latency_takes_a_list_of_pins_and_gives_the_network() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let all = run(&reg, "timing.clock_latency", &mut ctx, json!({})).unwrap();
    let sinks = all["sinks"].as_array().unwrap();
    assert_eq!(sinks.len(), 4);
    assert!(all.get("network").is_none());
    let pick: Vec<&str> = vec![
        sinks[2]["pin"].as_str().unwrap(),
        sinks[0]["pin"].as_str().unwrap(),
    ];
    let some = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"pins": pick}),
    )
    .unwrap();
    // The entries of the listed pins, in the order of the timing graph, as in the full answer.
    let want: Vec<&Value> = sinks
        .iter()
        .filter(|s| pick.contains(&s["pin"].as_str().unwrap()))
        .collect();
    assert_eq!(
        some["sinks"].as_array().unwrap().iter().collect::<Vec<_>>(),
        want
    );
    // The network: more pins than the registers; a register pin merges to its entry.
    let net = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"network": true}),
    )
    .unwrap();
    let pins = net["network"].as_array().unwrap();
    assert!(pins.len() > 4, "{}", pins.len());
    let reg_pin = pins
        .iter()
        .find(|p| p["pin"] == sinks[0]["pin"])
        .expect("the register pin");
    assert_eq!(reg_pin["latency"], sinks[0]["latency"]);
    assert_eq!(reg_pin["clocked"], json!(["rise"]));
    assert!(pins.iter().any(|p| p["clocked"] == json!([])));
    // Asked by name, the network pins are those listed.
    let names: Vec<&str> = pins
        .iter()
        .take(3)
        .map(|p| p["pin"].as_str().unwrap())
        .collect();
    let three = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"network": true, "pins": names}),
    )
    .unwrap();
    assert_eq!(three["network"].as_array().unwrap().len(), 3);
    // A name that is no pin, a single string and the old name.
    let e = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"pins": ["nope/CLK"]}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "TIM0702");
    let e = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"pins": "f0/CLK"}),
    )
    .unwrap_err();
    assert!(
        e.message.contains("is a list of pin names, not a string"),
        "{}",
        e.message
    );
    let e = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"pin": "f0/CLK"}),
    )
    .unwrap_err();
    assert!(e.message.contains("unknown field `pin`"), "{}", e.message);
}

pub(super) fn err_of(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Diagnostic {
    run(reg, id, ctx, p).unwrap_err()
}

fn texts(v: &Value) -> Vec<&str> {
    v.as_array()
        .unwrap()
        .iter()
        .map(|x| x["ref"].as_str().unwrap())
        .collect()
}

/// The nodes of a tree are listed in record order, in pages, with the fields asked for; every
/// field is that of the record.
#[test]
fn the_nodes_of_a_tree_are_a_kind_listed_in_record_order() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let snap = ctx.db.snapshot();
    let tree = sc_ctree::ClockTreeRecord::of(&snap.design)
        .unwrap()
        .tree(0)
        .unwrap()
        .clone();
    let n = tree.len();
    let find = |ctx: &mut Ctx, p: Value| run(&reg, "design.find", ctx, p).unwrap();
    let count = find(
        &mut ctx,
        json!({"kind": "ctree_node", "under": "ctree:0", "count": true}),
    );
    assert_eq!(count["count"], n);
    // Pages of three walk the whole tree, each starting after the last item of the one before.
    let mut got: Vec<String> = Vec::new();
    let mut after: Option<String> = None;
    loop {
        let mut p = json!({"kind": "ctree_node", "under": "ctree:0", "limit": 3, "fields": ["node", "parent", "role", "level"]});
        if let Some(a) = &after {
            p["after"] = json!(a);
        }
        let page = find(&mut ctx, p);
        got.extend(texts(&page["items"]).into_iter().map(str::to_owned));
        for it in page["items"].as_array().unwrap() {
            // The fields of an item are those of the record.
            let f = |k: &str| {
                it["fields"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|x| x["name"] == k)
                    .map(|x| x["value"].as_str().unwrap().to_owned())
            };
            let node = u32::try_from(it["id"].as_u64().unwrap()).unwrap();
            assert_eq!(f("node").unwrap(), node.to_string());
            assert_eq!(f("parent"), tree.parent(node).map(|p| p.to_string()));
            assert_eq!(f("role").unwrap(), tree.role(node).name());
            assert_eq!(
                f("level").unwrap(),
                tree.levels()[node as usize].to_string()
            );
            assert_eq!(it["name"], format!("0/{node}").as_str());
        }
        match page["next"].as_str() {
            Some(a) => after = Some(a.to_owned()),
            None => break,
        }
    }
    let want: Vec<String> = (0..n).map(|i| format!("ctree:0/{i}")).collect();
    assert_eq!(got, want);
    // A node and its children and its path.
    let buf = (1..n).find(|&i| tree.role(i).is_repeater()).unwrap();
    let obj = run(
        &reg,
        "design.object",
        &mut ctx,
        json!({"ref": format!("ctree:0/{buf}"), "include": ["children", "path"], "limit": 1}),
    )
    .unwrap();
    assert_eq!(obj["kind"], "ctree_node");
    assert_eq!(obj["ref"], format!("ctree:0/{buf}").as_str());
    let kids = tree.children(buf);
    let page = &obj["children"];
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    assert_eq!(page["items"][0]["id"], kids.start);
    if kids.len() > 1 {
        assert_eq!(page["next"], kids.start + 1);
    }
    let path: Vec<u64> = obj["path"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_u64().unwrap())
        .collect();
    assert_eq!(path.first(), Some(&0));
    assert_eq!(path.last(), Some(&u64::from(buf)));
    let field = |v: &Value, k: &str| -> Option<String> {
        v["fields"]
            .as_array()?
            .iter()
            .find(|x| x["name"] == k)
            .map(|x| x["value"].as_str().unwrap().to_owned())
    };
    assert_eq!(field(&obj, "children"), Some(kids.len().to_string()));
    assert_eq!(field(&obj, "role").as_deref(), Some(tree.role(buf).name()));
    assert_eq!(field(&obj, "x"), Some(tree.at(buf).x.to_string()));
    assert!(field(&obj, "pin").is_some_and(|p| p.contains('/')));
    // The tree is its root.
    let root = run(&reg, "design.object", &mut ctx, json!({"ref": "ctree:0"})).unwrap();
    assert_eq!(
        (root["name"].as_str(), root["id"].as_u64()),
        (Some("0/0"), Some(0))
    );
    assert_eq!(field(&root, "role").as_deref(), Some("root"));
    assert_eq!(field(&root, "parent"), None);
}

#[test]
#[allow(clippy::too_many_lines, reason = "a table of refused requests")]
fn the_nodes_of_a_tree_refuse_what_they_cannot_do_with_their_codes() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    for (id, p, code, text) in [
        (
            "design.find",
            json!({"kind": "ctree_node"}),
            "APP1415",
            "needs `under`",
        ),
        (
            "design.find",
            json!({"kind": ["ctree_node", "net"], "under": "ctree:0"}),
            "APP1415",
            "other kinds",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:0", "name": "x*"}),
            "APP1415",
            "no name pattern",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:0/1"}),
            "APP1415",
            "not a node",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "net:clk"}),
            "APP1415",
            "`ctree:` reference",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:x"}),
            "APP1415",
            "`ctree:<tree>`",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:0", "after": "ctree:1/3"}),
            "APP1415",
            "tree of `under`",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:9"}),
            "APP1416",
            "no tree 9",
        ),
        (
            "design.find",
            json!({"kind": "net", "under": "ctree:0"}),
            "APP1415",
            "scope of `ctree_node`",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:0", "fields": ["nope"]}),
            "APP1415",
            "has a field `nope`",
        ),
        (
            "design.find",
            json!({"kind": "ctree_node", "under": "ctree:0", "work": 2, "limit": 100}),
            "APP1417",
            "more than 2",
        ),
        (
            "design.object",
            json!({"ref": "ctree:0/9999"}),
            "APP1416",
            "no node 9999",
        ),
        (
            "design.object",
            json!({"ref": "ctree:7"}),
            "APP1416",
            "no tree 7",
        ),
        (
            "design.object",
            json!({"kind": "ctree_node", "id": 1}),
            "APP1415",
            "by `ref`",
        ),
        (
            "design.object",
            json!({"ref": "ctree:0/1", "include": "connections"}),
            "APP1415",
            "does not apply to a ctree_node",
        ),
        (
            "design.object",
            json!({"ref": "ctree:0/1", "include": "children", "after": 9999}),
            "APP1415",
            "not a child",
        ),
    ] {
        let e = err_of(&reg, id, &mut ctx, p.clone());
        assert_eq!(e.code().as_str(), code, "{id} {p}: {}", e.message);
        assert!(e.message.contains(text), "{id} {p}: {}", e.message);
    }
    // A design with no record has no tree.
    let mut none = Ctx::new(craft_db::Db::new());
    let e = err_of(
        &reg,
        "design.find",
        &mut none,
        json!({"kind": "ctree_node", "under": "ctree:0"}),
    );
    assert_eq!(e.code().as_str(), "APP1416");
    assert!(
        e.message.contains("no live clock tree record"),
        "{}",
        e.message
    );
}

/// The figures of the record alone: no timer, no latency, no histogram and no Steiner wire, and the
/// figures are those of the full report.
#[test]
fn the_figures_alone_are_the_figures_of_the_report_without_the_clock_network() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let full = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    // A timer that cannot be built does not matter: the timer is not read.
    ctx.env.knobs.insert(
        "timing.wire".to_owned(),
        craft_api::knob::KnobValue::Str("steiner".to_owned()),
    );
    let _ = codes(&mut ctx);
    let fig = run(&reg, "cts.report", &mut ctx, json!({"figures_only": true})).unwrap();
    let (a, b) = (&fig["trees"][0], &full["trees"][0]);
    for k in [
        "tree",
        "root",
        "clocks",
        "levels",
        "sinks",
        "gates",
        "buffers",
        "inverters",
        "nets",
        "wire_dbu",
        "max_path_dbu",
        "min_path_dbu",
    ] {
        assert_eq!(a[k], b[k], "{k}");
    }
    assert_eq!(a["latency"], json!([]));
    assert!(a.get("steiner_wire_dbu").is_none() && a.get("histogram").is_none());
    let (d, _) = ctx.env.events.take_sorted();
    assert!(d.iter().all(|(_, _, d)| d.code().as_str() != "CTR0305"));
}

/// Ideal clocks: the report says so with a note and a reason, and leaves the histogram out; the
/// latency is the constant of the constraints.
#[test]
fn ideal_clocks_are_a_note_and_a_reason_not_a_flat_histogram() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("sdc".to_owned()),
    );
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let _ = codes(&mut ctx);
    let rep = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "histogram_bins": 4}),
    )
    .unwrap();
    let t = &rep["trees"][0];
    assert_eq!(t["latency"][0]["propagated"], false);
    assert!(t.get("histogram").is_none(), "{t}");
    assert_eq!(t["reason"]["code"], "CTR0310");
    assert!(
        t["reason"]["message"]
            .as_str()
            .unwrap()
            .contains("ideal at its sinks")
    );
    let (d, _) = ctx.env.events.take_sorted();
    let notes: Vec<_> = d
        .iter()
        .filter(|(_, _, d)| d.code().as_str() == "CTR0310")
        .collect();
    assert_eq!(notes.len(), 1);
    // Propagated, the same report has a histogram and no reason.
    let mut ctx = propagated(&reg, dir.path());
    let rep = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "histogram_bins": 4}),
    )
    .unwrap();
    assert!(rep["trees"][0].get("reason").is_none() && rep["trees"][0].get("histogram").is_some());
}

/// A list of more pins than the server allows is refused with its code and the count; the limit
/// itself passes. `network` without `pins` on a network above the limit is refused the same way.
#[test]
fn a_list_of_too_many_pins_is_refused_with_its_code() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let all = run(&reg, "timing.clock_latency", &mut ctx, json!({})).unwrap();
    let pin = all["sinks"][0]["pin"].as_str().unwrap().to_owned();
    let limits = |max_page| craft_kernel::QueryLimits {
        max_page,
        max_scan: 2000,
        max_text: 4096,
        max_nearest: 256,
        max_shapes: 50_000,
        max_work: 1_000_000,
    };
    ctx.env.query_limits = Some(limits(1000));
    let ok = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"pins": vec![pin.clone(); 1000]}),
    );
    assert!(ok.is_ok());
    let e = err_of(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"pins": vec![pin.clone(); 1001]}),
    );
    assert_eq!(e.code().as_str(), "TIM0728");
    assert!(
        e.message.contains("1001 pins are above the limit of 1000"),
        "{}",
        e.message
    );
    // The network of the design has more pins than 3.
    ctx.env.query_limits = Some(limits(3));
    let e = err_of(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"network": true}),
    );
    assert_eq!(e.code().as_str(), "TIM0728");
    assert!(
        e.message
            .contains("pins of the clock network are above the limit of 3"),
        "{}",
        e.message
    );
}

/// A scope of gates only (a subtree that is a clock gate) has no register sink, so it says nothing
/// about propagation: no note and no reason with propagated clocks.
#[test]
fn a_scope_without_register_sinks_is_not_called_ideal() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = write_gated(dir.path());
    let mut ctx = session_with(&reg, dir.path(), &v, &s);
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    let snap = ctx.db.snapshot();
    let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap();
    let (tree_no, gate) = rec
        .trees()
        .iter()
        .zip(0u32..)
        .find_map(|(t, k)| {
            (0..t.len())
                .find(|&i| t.role(i) == sc_ctree::record::Role::Gate)
                .map(|i| (k, i))
        })
        .expect("a gate in a tree");
    let _ = codes(&mut ctx);
    let rep = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": tree_no, "subtree": gate, "histogram_bins": 4}),
    )
    .unwrap();
    let tree = &rep["trees"][0];
    assert_eq!(tree["sinks"], 0);
    assert!(tree.get("reason").is_none(), "{tree}");
    let (d, _) = ctx.env.events.take_sorted();
    assert!(d.iter().all(|(_, _, d)| d.code().as_str() != "CTR0310"));
    // The same clocks ideal: a tree with sinks has the reason, and names the clock.
    let mut ideal = session_with(&reg, dir.path(), &v, &s);
    ideal.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("sdc".to_owned()),
    );
    run(&reg, "cts.adopt", &mut ideal, json!({})).unwrap();
    let rep = run(
        &reg,
        "cts.report",
        &mut ideal,
        json!({"tree": 0, "histogram_bins": 4}),
    )
    .unwrap();
    let msg = rep["trees"][0]["reason"]["message"].as_str().unwrap();
    assert!(msg.contains("the clock clk of tree 0 is ideal"), "{msg}");
}

/// Ideal clocks at the pins asked for are the note `TIM0729` with the count of entries after the
/// clock filter; propagated clocks have none.
#[test]
fn ideal_clock_pins_are_a_note_with_their_count() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("sdc".to_owned()),
    );
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("sdc".to_owned()),
    );
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let _ = codes(&mut ctx);
    run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"network": true}),
    )
    .unwrap();
    let (d, _) = ctx.env.events.take_sorted();
    let notes: Vec<&str> = d
        .iter()
        .filter(|(_, _, d)| d.code().as_str() == "TIM0729")
        .map(|(_, _, d)| d.message.as_str())
        .collect();
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].starts_with("4 clock entries are ideal at the pins asked for"),
        "{}",
        notes[0]
    );
    // The clock filter keeps the entries of that clock.
    let none = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"clock": "clk"}),
    )
    .unwrap();
    assert_eq!(none["sinks"].as_array().unwrap().len(), 4);
    let mut ctx = propagated(&reg, dir.path());
    let _ = codes(&mut ctx);
    run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({"network": true}),
    )
    .unwrap();
    let (d, _) = ctx.env.events.take_sorted();
    assert!(d.iter().all(|(_, _, d)| d.code().as_str() != "TIM0729"));
}

/// The cut gives the counts and the arrival range of every node from the one timer function that
/// the report uses: the root's aggregates are the figures and the latency of the whole tree, and
/// the aggregates of a node are those of the report scoped to its subtree.
#[test]
#[allow(clippy::too_many_lines, reason = "one scenario, in order")]
fn the_cut_agrees_with_the_report_of_the_tree_and_of_its_subtrees() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let rep = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "histogram_bins": 4}),
    )
    .unwrap();
    let t = &rep["trees"][0];
    let l = &t["latency"][0];
    // The aggregates keep the arrivals at f32, the precision of the diagram: the report's f64
    // values rounded to f32 are equal to them.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the precision of the aggregates"
    )]
    let f32bits = |v: &Value| (v.as_f64().unwrap() as f32).to_bits();
    let cut = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "cut": {"budget": 1000}}),
    )
    .unwrap();
    assert_eq!(cut["trees"].as_array().unwrap().len(), 0);
    let nodes = cut["cut"]["nodes"].as_array().unwrap();
    let root = &nodes[0];
    assert_eq!(root["node"], 0);
    assert_eq!(root["parent"], Value::Null);
    assert_eq!(root["role"], "root");
    assert_eq!(root["level"], 0);
    // The box of the root is the box of every node of the tree.
    {
        let snap = ctx.db.snapshot();
        let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap();
        let tr = rec.tree(0).unwrap();
        let xs: Vec<i32> = (0..tr.len()).map(|i| tr.at(i).x).collect();
        let ys: Vec<i32> = (0..tr.len()).map(|i| tr.at(i).y).collect();
        assert_eq!(
            root["agg"]["bbox"],
            json!([
                xs.iter().min().unwrap(),
                ys.iter().min().unwrap(),
                xs.iter().max().unwrap(),
                ys.iter().max().unwrap()
            ])
        );
    }
    assert_eq!(root["agg"]["sinks"], t["sinks"]);
    assert_eq!(root["agg"]["buffers"], t["buffers"]);
    assert_eq!(root["agg"]["inverters"], t["inverters"]);
    assert_eq!(root["agg"]["gates"], t["gates"]);
    assert_eq!(
        f32bits(&root["agg"]["max"]["late_rise"]),
        f32bits(&l["rise"]["max_latency"])
    );
    assert_eq!(
        f32bits(&root["agg"]["min"]["early_rise"]),
        f32bits(&l["rise"]["min_latency"])
    );
    assert_eq!(
        f32bits(&root["agg"]["max"]["late_fall"]),
        f32bits(&l["fall"]["max_latency"])
    );
    // The early and the late skew of the histogram are the spreads of the early and late
    // arrivals of the aggregates.
    let h = &t["histogram"];
    let spread =
        |e: &str| root["agg"]["max"][e].as_f64().unwrap() - root["agg"]["min"][e].as_f64().unwrap();
    for (kind, rf, e) in [
        ("late", "rise", "late_rise"),
        ("early", "fall", "early_fall"),
    ] {
        let want = h["skew"][kind][rf].as_f64().unwrap();
        assert!((want - spread(e)).abs() < 1e-3, "{e}: {want} {}", spread(e));
    }
    // Every node: the same sinks as the report scoped to its subtree, parent before child.
    let mut seen = std::collections::HashSet::new();
    for n in nodes {
        let id = n["node"].as_u64().unwrap();
        if let Some(p) = n["parent"].as_u64() {
            assert!(seen.contains(&p), "{id} comes before its parent {p}");
        }
        seen.insert(id);
        if n["role"] == "root" {
            continue;
        }
        let sub = run(
            &reg,
            "cts.report",
            &mut ctx,
            json!({"tree": 0, "subtree": id, "histogram_bins": 2}),
        )
        .unwrap();
        let s = &sub["trees"][0];
        assert_eq!(n["agg"]["sinks"], s["sinks"], "node {id}");
        assert_eq!(n["agg"]["buffers"], s["buffers"], "node {id}");
        if s["sinks"].as_u64() > Some(0) {
            assert_eq!(
                f32bits(&n["agg"]["max"]["late_rise"]),
                f32bits(&s["latency"][0]["rise"]["max_latency"]),
                "node {id}"
            );
        }
    }
}

/// The budget, `expand` and `collapse` decide the visible nodes; a driver gives quantile ticks,
/// never its sinks; the combinations that make no sense are refused with their code.
#[test]
#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    reason = "one scenario, in order; the aggregates are f32"
)]
fn the_cut_follows_the_budget_expand_and_collapse() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let all = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "cut": {"budget": 2000}}),
    )
    .unwrap();
    let nodes = all["cut"]["nodes"].as_array().unwrap().clone();
    // No node of the diagram is a sink or a Steiner point.
    assert!(nodes.iter().all(|n| matches!(
        n["role"].as_str().unwrap(),
        "root" | "buffer" | "inverter" | "gate"
    )));
    let small = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "cut": {"budget": 1}}),
    )
    .unwrap();
    let root = &small["cut"]["nodes"][0];
    assert_eq!(small["cut"]["nodes"].as_array().unwrap().len(), 1);
    assert_ne!(root["state"], "open");
    // `expand` opens a node whatever the budget.
    if nodes.len() > 1 {
        let opened = run(
            &reg,
            "cts.report",
            &mut ctx,
            json!({"tree": 0, "cut": {"budget": 1, "expand": [0]}}),
        )
        .unwrap();
        assert_eq!(opened["cut"]["nodes"][0]["state"], "open");
        assert!(opened["cut"]["nodes"].as_array().unwrap().len() > 1);
        let closed = run(
            &reg,
            "cts.report",
            &mut ctx,
            json!({"tree": 0, "cut": {"budget": 2000, "collapse": [0]}}),
        )
        .unwrap();
        assert_eq!(closed["cut"]["nodes"].as_array().unwrap().len(), 1);
        assert_eq!(closed["cut"]["nodes"][0]["state"], "collapsed");
    }
    // A driver: ticks are at most `ticks` per kind, sorted, inside the aggregate range.
    let driver = nodes
        .iter()
        .find(|n| n["state"] == "driver")
        .expect("a driver");
    let tk = &driver["ticks"];
    assert_eq!(tk["sinks"], driver["agg"]["sinks"]);
    let few = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "cut": {"budget": 2000, "ticks": 2}}),
    )
    .unwrap();
    let d2 = few["cut"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node"] == driver["node"])
        .unwrap();
    // The extreme sinks are ticks: with two ticks they are exactly the smallest and the largest
    // sink arrival of the aggregate, for every kind.
    for (kind, lo, hi) in [
        ("early_rise", "min", "max"),
        ("early_fall", "min", "max"),
        ("late_rise", "min", "max"),
        ("late_fall", "min", "max"),
    ] {
        let t = d2["ticks"][kind].as_array().unwrap();
        let (a, b) = (&d2["agg"][lo][kind], &d2["agg"][hi][kind]);
        assert_eq!(
            t.first().unwrap().as_f64().unwrap() as f32,
            a.as_f64().unwrap() as f32,
            "{kind}"
        );
        assert_eq!(
            t.last().unwrap().as_f64().unwrap() as f32,
            b.as_f64().unwrap() as f32,
            "{kind}"
        );
    }
    let late = d2["ticks"]["late_rise"].as_array().unwrap();
    assert!(late.len() <= 2, "{late:?}");
    let v: Vec<f64> = late.iter().map(|x| x.as_f64().unwrap()).collect();
    assert!(v.windows(2).all(|w| w[0] <= w[1]));
    assert!(
        v.iter()
            .all(|&x| x <= d2["agg"]["max"]["late_rise"].as_f64().unwrap())
    );
    // Refused combinations.
    for (p, code) in [
        (json!({"cut": {}}), "CTR0309"),
        (json!({"tree": 0, "subtree": 0, "cut": {}}), "CTR0309"),
        (
            json!({"tree": 0, "histogram_bins": 4, "cut": {}}),
            "CTR0309",
        ),
        (
            json!({"tree": 0, "figures_only": true, "cut": {}}),
            "CTR0309",
        ),
        (json!({"tree": 9, "cut": {}}), "CTR0307"),
    ] {
        let e = err_of(&reg, "cts.report", &mut ctx, p.clone());
        assert_eq!(e.code().as_str(), code, "{p}");
    }
}

/// The clock tree layer of a tile: every edge of the tree is in each tile it crosses with the
/// arrival of its node, each sink in the one tile that holds it, and the bytes are the same at one
/// thread and at several.
#[test]
#[allow(
    clippy::too_many_lines,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_lossless,
    reason = "one scenario, in order; coordinates of a small fixture"
)]
fn the_tile_layer_has_each_edge_where_it_crosses_and_each_sink_once() {
    use sc_tiles::ctree::decode;
    use sc_tiles::{Limits, TileId, World};
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let snap = ctx.db.snapshot();
    let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap().clone();
    let tree = std::sync::Arc::clone(rec.tree(0).unwrap());
    let mut t = crate::timing::timer(&mut ctx).unwrap();
    let agg = std::sync::Arc::new(super::cut::build_agg(&mut t, &tree, &ctx.env.job).unwrap());
    drop(t);
    let grid = std::sync::Arc::new(super::tiles::NodeGrid::new(&tree).unwrap());
    let pts: Vec<[i64; 2]> = (0..tree.len())
        .map(|i| [i64::from(tree.at(i).x), i64::from(tree.at(i).y)])
        .collect();
    let lo = [
        pts.iter().map(|p| p[0]).min().unwrap(),
        pts.iter().map(|p| p[1]).min().unwrap(),
    ];
    let span = pts
        .iter()
        .map(|p| (p[0] - lo[0]).max(p[1] - lo[1]))
        .max()
        .unwrap()
        + 1;
    let log2 = 64 - (span as u64).leading_zeros() as u8;
    let world = World {
        origin: [lo[0] as i32, lo[1] as i32],
        log2_side: log2,
        zmax: 2,
    };
    let (aggs, grids) = (vec![agg.clone()], vec![grid]);
    let sinks: Vec<u32> = (0..tree.len())
        .filter(|&i| tree.role(i) == sc_ctree::record::Role::Sink)
        .collect();
    assert_ne!(sinks.len(), 0);
    // The whole world at level 0: every edge once, every sink once, with the arrival of the
    // aggregates.
    // An edge shorter than half a pixel at the level is left out (a sink's edge never is).
    let shown = |i: u32, z: u8| {
        let (a, c) = (tree.at(tree.parent(i).unwrap()), tree.at(i));
        let len = f64::from((a.x - c.x).abs() + (a.y - c.y).abs());
        tree.role(i) == sc_ctree::record::Role::Sink || len * world.px_per_dbu(z) >= 0.5
    };
    let one = super::network::Networks {
        root: vec![0],
        offset: vec![0],
        ..Default::default()
    };
    let shifted_net = super::network::Networks {
        root: vec![5],
        offset: vec![7],
        ..Default::default()
    };
    let whole = super::tiles::render(
        &rec,
        &aggs,
        &grids,
        &one,
        &world,
        TileId { z: 0, x: 0, y: 0 },
    )
    .unwrap();
    // The nodes of a tile are numbered over the network: the offset of the tree is added.
    let shifted = super::tiles::render(
        &rec,
        &aggs,
        &grids,
        &shifted_net,
        &world,
        TileId { z: 0, x: 0, y: 0 },
    )
    .unwrap();
    assert_eq!(shifted.segments.len(), whole.segments.len());
    // A piece names the root tree of its network.
    assert!(shifted.segments.iter().all(|s| s.tree == 5));
    assert!(shifted.points.iter().all(|s| s.tree == 5));
    assert!(
        shifted
            .segments
            .iter()
            .zip(&whole.segments)
            .all(|(a, b)| a.node == b.node + 7)
    );
    assert!(
        shifted
            .points
            .iter()
            .zip(&whole.points)
            .all(|(a, b)| a.node == b.node + 7)
    );
    assert_eq!(
        whole.segments.iter().map(|s| s.node).collect::<Vec<_>>(),
        (1..tree.len()).filter(|&i| shown(i, 0)).collect::<Vec<_>>()
    );
    assert_eq!(whole.points.len(), sinks.len());
    for s in &whole.segments {
        let a = agg.arrival(&tree, s.node);
        assert_eq!(
            s.arrival.map(f32::to_bits),
            a.map(f32::to_bits),
            "node {}",
            s.node
        );
        let p = tree.parent(s.node).unwrap();
        assert_eq!(
            s.at,
            [
                tree.at(p).x,
                tree.at(p).y,
                tree.at(s.node).x,
                tree.at(s.node).y
            ]
        );
    }
    // The four tiles of level 1: a sink is in the one tile that holds it, an edge in each tile
    // its box meets.
    let mut seen_sinks = Vec::new();
    for (x, y) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
        let id = TileId { z: 1, x, y };
        let b = id.bounds(&world);
        let tile = super::tiles::render(&rec, &aggs, &grids, &one, &world, id).unwrap();
        seen_sinks.extend(tile.points.iter().map(|p| p.node));
        for p in &tile.points {
            assert!(i64::from(p.at[0]) >= b[0] && i64::from(p.at[0]) < b[2]);
            assert!(i64::from(p.at[1]) >= b[1] && i64::from(p.at[1]) < b[3]);
        }
        let want: Vec<u32> = (1..tree.len())
            .filter(|&i| shown(i, 1))
            .filter(|&i| {
                let (a, c) = (tree.at(tree.parent(i).unwrap()), tree.at(i));
                let (ax, ay, cx, cy) = (
                    i64::from(a.x),
                    i64::from(a.y),
                    i64::from(c.x),
                    i64::from(c.y),
                );
                ax.min(cx) < b[2] && ax.max(cx) >= b[0] && ay.min(cy) < b[3] && ay.max(cy) >= b[1]
            })
            .collect();
        let got: Vec<u32> = tile.segments.iter().map(|s| s.node).collect();
        assert_eq!(got, want, "tile {x},{y}");
        // The blob decodes to the tile.
        let back = decode(&sc_tiles::ctree::encode(&tile), &Limits::default()).unwrap();
        assert_eq!(back.segments.len(), tile.segments.len());
    }
    seen_sinks.sort_unstable();
    assert_eq!(seen_sinks, sinks);
    // A tile over its caps is thinned, not cut: a few sinks stay and the edges to the rest go.
    let capped = super::tiles::render_capped(
        &rec,
        &aggs,
        &grids,
        &one,
        &world,
        TileId { z: 0, x: 0, y: 0 },
        (1, 1),
    )
    .unwrap();
    assert!(
        capped.points.len() < whole.points.len() && !capped.points.is_empty()
            || whole.points.len() == 1
    );
    assert!(capped.segments.len() < whole.segments.len());
    // The aggregates are the same at one thread and at four.
    let mut build = |threads: usize| {
        craft_kernel::pool::run_at(threads, || {
            let mut t = crate::timing::timer(&mut ctx).unwrap();
            format!(
                "{:?}",
                super::cut::build_agg(&mut t, &tree, &ctx.env.job).unwrap()
            )
        })
        .unwrap()
    };
    assert_eq!(build(1), build(4));
    // The same bytes at one thread and at four.
    let bytes = |threads: usize| {
        craft_kernel::pool::run_at(threads, || {
            let g = super::tiles::NodeGrid::new(&tree).unwrap();
            let t = super::tiles::render(
                &rec,
                &aggs,
                &[std::sync::Arc::new(g)],
                &one,
                &world,
                TileId { z: 1, x: 0, y: 0 },
            )
            .unwrap();
            sc_tiles::ctree::encode_raw(&t)
        })
    };
    assert_eq!(bytes(1).unwrap(), bytes(4).unwrap());
}

/// The thinning keeps a tile under its cap whatever the count, with a stride that is one while it
/// fits.
#[test]
fn the_tile_thinning_stride_follows_the_count() {
    use super::tiles::{SINK_CAP, thin_stride};
    assert_eq!(thin_stride(0, SINK_CAP), 1);
    assert_eq!(thin_stride(SINK_CAP, SINK_CAP), 1);
    assert_eq!(thin_stride(SINK_CAP + 1, SINK_CAP), 2);
    assert_eq!(thin_stride(10 * SINK_CAP, SINK_CAP), 10);
}

/// The ticks of many sinks are k values at i / (k - 1) of the sorted arrivals: the first is the
/// smallest, the last the largest, and a driver with k sinks or fewer gives all of them.
#[test]
#[allow(clippy::cast_precision_loss, reason = "small test values")]
fn ticks_include_the_extreme_sinks() {
    let v: Vec<f32> = (0..100).map(|i| ((i * 37) % 100) as f32).collect();
    let t = super::cut::quantiles_for_test(v, 5);
    assert_eq!(t, vec![0.0, 24.0, 49.0, 74.0, 99.0]);
    assert_eq!(
        super::cut::quantiles_for_test(vec![3.0, 1.0, f32::NAN, 2.0], 5),
        vec![1.0, 2.0, 3.0]
    );
    assert_eq!(super::cut::quantiles_for_test(vec![], 5), Vec::<f64>::new());
}

/// A node that drives a buffer and registers keeps its registers as ticks; a node the user opened
/// stays open with its ancestors whatever the budget, and the reply says so; out-of-range values
/// are refused with their codes.
#[test]
#[allow(clippy::too_many_lines, reason = "one fixture, many checks")]
fn an_open_node_keeps_its_sinks_and_what_was_opened_stays_open() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = write_gated(dir.path());
    let mut ctx = session_with(&reg, dir.path(), &v, &s);
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    // The tree of the clock port: the root buffer cb0 drives the gate cg and the registers f0, f1.
    let rep = run(&reg, "cts.report", &mut ctx, json!({"figures_only": true})).unwrap();
    let top = rep["trees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["parent_gate"].is_null())
        .unwrap()["tree"]
        .as_u64()
        .unwrap();
    let full = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "cut": {"budget": 100}}),
    )
    .unwrap();
    let nodes = full["cut"]["nodes"].as_array().unwrap();
    let mixed = nodes
        .iter()
        .find(|n| n["state"] == "open" && !n["ticks"].is_null())
        .expect("an open node with sinks");
    assert_eq!(mixed["ticks"]["sinks"], 2);
    assert_eq!(full["cut"]["over_budget"], false);
    // A budget the tree outgrows by itself is no overrun: nothing was opened by the request.
    let tight = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "cut": {"budget": 2}}),
    )
    .unwrap();
    assert_ne!(tight["cut"]["nodes"].as_array().unwrap().len(), 0);
    assert_eq!(tight["cut"]["over_budget"], false, "{tight}");
    // The gate is below it; ask for the gate with a budget of one: the gate and its ancestors open
    // whatever the budget, and the reply says the budget could not hold them.
    let gate = nodes
        .iter()
        .find(|n| n["role"] == "gate")
        .expect("the gate")
        .clone();
    let forced = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "cut": {"budget": 1, "expand": [mixed["node"]]}}),
    )
    .unwrap();
    let got = forced["cut"]["nodes"].as_array().unwrap();
    assert!(got.iter().any(|n| n["node"] == gate["node"]), "{forced}");
    assert_eq!(got[0]["state"], "open");
    assert_eq!(forced["cut"]["over_budget"], true);
    // A collapse of an ancestor of an opened node does not close it.
    let both = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "cut": {"expand": [mixed["node"]], "collapse": [0]}}),
    )
    .unwrap();
    assert!(both["cut"]["nodes"].as_array().unwrap().len() > 1);
    for (p, code) in [
        (json!({"tree": top, "cut": {"budget": 0}}), "CTR0308"),
        (json!({"tree": top, "cut": {"budget": 2001}}), "CTR0308"),
        (json!({"tree": top, "cut": {"ticks": 1}}), "CTR0308"),
        (json!({"tree": top, "cut": {"ticks": 65}}), "CTR0308"),
        (json!({"tree": top, "cut": {"expand": [99999]}}), "CTR0307"),
        (
            json!({"tree": top, "cut": {"collapse": [99999]}}),
            "CTR0307",
        ),
    ] {
        let e = err_of(&reg, "cts.report", &mut ctx, p.clone());
        assert_eq!(e.code().as_str(), code, "{p}");
    }
}

/// The enable pin of a clock gate is the one the library marks, for a cell with a test enable as
/// well as for one without.
#[test]
fn a_clock_gate_names_its_enable_and_test_pins_from_the_library() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let v = dir.path().join("g2.v");
    std::fs::write(
        &v,
        "module g2 (clk, en, te, d, q);\n input clk, en, te;\n input [1:0] d;\n output [1:0] q;\n wire g, h;\n\
         sky130_fd_sc_hd__dlclkp_1 a (.CLK(clk), .GATE(en), .GCLK(g));\n\
         sky130_fd_sc_hd__sdlclkp_1 b (.CLK(clk), .GATE(en), .SCE(te), .GCLK(h));\n\
         sky130_fd_sc_hd__dfxtp_1 f0 (.D(d[0]), .CLK(g), .Q(q[0]));\n\
         sky130_fd_sc_hd__dfxtp_1 f1 (.D(d[1]), .CLK(h), .Q(q[1]));\n endmodule\n",
    )
    .unwrap();
    let sdc = dir.path().join("g2.sdc");
    std::fs::write(
        &sdc,
        "set_units -time ns -capacitance pF\ncreate_clock -name clk -period 2 [get_ports clk]\n",
    )
    .unwrap();
    let mut ctx = session_with(
        &reg,
        dir.path(),
        &v.display().to_string(),
        &sdc.display().to_string(),
    );
    let adopted = run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    assert_eq!(adopted["gates"], 2);
    let snap = ctx.db.snapshot();
    let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap();
    let mut seen = Vec::new();
    let gates: Vec<(u32, u32)> = (0..u32::try_from(rec.trees().len()).unwrap())
        .flat_map(|k| (0..rec.tree(k).unwrap().len()).map(move |n| (k, n)))
        .filter(|&(k, n)| rec.tree(k).unwrap().role(n) == sc_ctree::record::Role::Gate)
        .collect();
    for (k, n) in gates {
        let o = run(
            &reg,
            "design.object",
            &mut ctx,
            json!({"ref": format!("ctree:{k}/{n}")}),
        )
        .unwrap();
        let field = |k: &str| {
            o["fields"]
                .as_array()
                .unwrap()
                .iter()
                .find(|f| f["name"] == k)
                .map(|f| f["value"].as_str().unwrap().to_owned())
        };
        seen.push((
            field("cell").unwrap(),
            field("enable_pin"),
            field("enable_net"),
            field("test_pin"),
            field("test_net"),
        ));
    }
    seen.sort();
    assert_eq!(
        seen,
        vec![
            (
                "sky130_fd_sc_hd__dlclkp_1".to_owned(),
                Some("GATE".to_owned()),
                Some("en".to_owned()),
                None,
                None
            ),
            (
                "sky130_fd_sc_hd__sdlclkp_1".to_owned(),
                Some("GATE".to_owned()),
                Some("en".to_owned()),
                Some("SCE".to_owned()),
                Some("te".to_owned())
            ),
        ]
    );
}

/// The clock network joins the tree of the port and the tree below its gate: the gate holds the
/// root of the tree below it, counts everything below, the nodes are numbered over the network,
/// the report of the network sums its trees, and what is opened stays open by that number.
#[test]
#[allow(clippy::too_many_lines, reason = "one fixture, many checks")]
fn a_network_joins_the_trees_at_the_gates() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = write_gated(dir.path());
    let mut ctx = session_with(&reg, dir.path(), &v, &s);
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        KnobValue::Str("propagated".to_owned()),
    );
    let per_tree = run(&reg, "cts.report", &mut ctx, json!({"histogram_bins": 4})).unwrap();
    let trees = per_tree["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 2, "the port tree and the tree below the gate");
    let top = trees.iter().find(|t| t["parent_gate"].is_null()).unwrap()["tree"]
        .as_u64()
        .unwrap();
    let sum = |key: &str| trees.iter().map(|t| t[key].as_u64().unwrap()).sum::<u64>();
    // The network report is one entry, with the figures summed.
    let net = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"network": true, "histogram_bins": 4}),
    )
    .unwrap();
    let nets = net["trees"].as_array().unwrap();
    assert_eq!(nets.len(), 1, "{net}");
    assert_eq!(nets[0]["tree"], top);
    assert_eq!(nets[0]["sinks"].as_u64().unwrap(), sum("sinks"));
    assert_eq!(nets[0]["buffers"].as_u64().unwrap(), sum("buffers"));
    assert_eq!(nets[0]["gates"].as_u64().unwrap(), sum("gates"));
    assert_eq!(nets[0]["network_trees"].as_array().unwrap().len(), 2);
    assert!(nets[0]["parent_gate"].is_null());
    // The levels count from the source: more than the port tree alone.
    let own = trees
        .iter()
        .map(|t| t["levels"].as_u64().unwrap())
        .max()
        .unwrap();
    assert!(nets[0]["levels"].as_u64().unwrap() > own, "{net}");
    // Its histogram is over the sinks of both trees.
    assert_eq!(
        nets[0]["histogram"]["sinks"].as_u64().unwrap(),
        sum("sinks"),
        "{net}"
    );
    // The cut of the network: the gate has the root of the tree below it, and counts it.
    let cut = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "network": true, "cut": {"budget": 100}}),
    )
    .unwrap();
    let nodes = cut["cut"]["nodes"].as_array().unwrap();
    assert_eq!(cut["cut"]["trees"].as_array().unwrap().len(), 2);
    let ids: std::collections::BTreeSet<u64> =
        nodes.iter().map(|n| n["node"].as_u64().unwrap()).collect();
    assert_eq!(
        ids.len(),
        nodes.len(),
        "numbers are unique over the network"
    );
    let gate = nodes
        .iter()
        .find(|n| n["role"] == "gate")
        .unwrap_or_else(|| panic!("the gate: {cut}"));
    // The gate is one node with two pins: the root of the tree below it is not a node of the
    // cut, the nodes under that root hang from the gate.
    assert!(nodes.iter().all(|n| n["role"] != "gate_out"), "{cut}");
    assert!(
        gate["pin"].is_string() && gate["out_pin"].is_string(),
        "{gate}"
    );
    assert_ne!(gate["pin"], gate["out_pin"]);
    // The instance comes from the server, whole.
    assert!(gate["instance"].is_string(), "{gate}");
    assert!(
        gate["pin"]
            .as_str()
            .unwrap()
            .starts_with(gate["instance"].as_str().unwrap())
    );
    assert!(gate["out_arrival"]["late_rise"].is_number(), "{gate}");
    let under: Vec<&serde_json::Value> = nodes
        .iter()
        .filter(|n| n["parent"] == gate["node"])
        .collect();
    assert_ne!(
        under.len(),
        0,
        "the tree below the gate hangs from it: {cut}"
    );
    assert!(under.iter().all(|n| n["tree"] != gate["tree"]));
    // The source counts every sink of the network.
    assert_eq!(nodes[0]["role"], "root");
    assert_eq!(nodes[0]["agg"]["sinks"].as_u64().unwrap(), sum("sinks"));
    assert_eq!(nodes[0]["agg"]["gates"].as_u64().unwrap(), sum("gates"));
    // The composed arrival range is that of the sinks of the whole clock: the extremes of the
    // network histogram, which the timer's one skew function gives over all the sinks.
    let worst = &nets[0]["histogram"]["worst"];
    // (the aggregates are kept at f32, the histogram at f64)
    for (agg, key, kind) in [
        ("max", "late_rise", "late_rise"),
        ("min", "early_rise", "early_rise"),
    ] {
        let a = nodes[0]["agg"][agg][key].as_f64().unwrap();
        let b = worst[kind]["arrival"].as_f64().unwrap();
        assert!((a - b).abs() < 1e-3, "{agg} {a} {b}: {net}");
    }
    // A node of the tree below the gate, opened by its number, opens its ancestors in both trees.
    let below = under
        .iter()
        .map(|n| n["node"].as_u64().unwrap())
        .max()
        .unwrap();
    let forced = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "network": true, "cut": {"budget": 1, "expand": [below]}}),
    )
    .unwrap();
    let got = forced["cut"]["nodes"].as_array().unwrap();
    assert!(
        got.iter().any(|n| n["node"].as_u64() == Some(below)),
        "{forced}"
    );
    assert!(got.iter().any(|n| n["role"] == "gate"), "{forced}");
    // A number outside the network is refused.
    let err = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "network": true, "cut": {"expand": [100_000]}}),
    )
    .unwrap_err();
    assert_eq!(err.code().as_str(), "CTR0307");
    // The subtree of the gate covers the tree below it.
    let sub = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": top, "network": true, "subtree": gate["node"]}),
    )
    .unwrap();
    let st = &sub["trees"][0];
    assert_eq!(
        st["sinks"].as_u64().unwrap(),
        gate["agg"]["sinks"].as_u64().unwrap()
    );
    assert_ne!(st["runs"].as_array().unwrap().len(), 0);
}

/// The networks of a record and the composed net of a network are made once and kept: a second
/// request finds them, and does no composition work.
#[test]
fn the_networks_and_their_composition_are_made_once() {
    use super::cut::{Net, Shape, TreeAgg};
    use super::network::NetCache;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = write_gated(dir.path());
    let mut ctx = session_with(&reg, dir.path(), &v, &s);
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let snap = ctx.db.snapshot();
    let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap().clone();
    let cache = NetCache::default();
    let nets = cache.networks(&rec);
    let again = cache.networks(&rec);
    assert!(std::sync::Arc::ptr_eq(&nets, &again));
    assert_eq!(cache.built(), 1, "the scan of the record is made once");
    let root = nets.root_of(0);
    let make = || {
        let aggs: Vec<_> = nets
            .trees_of(root)
            .iter()
            .map(|&k| std::sync::Arc::new(TreeAgg::build(&rec.trees()[k as usize], Vec::new())))
            .collect();
        Ok(Net::new(Shape::network(&rec, &nets, root), aggs))
    };
    let first = cache.net(root, make).unwrap();
    assert_eq!(cache.built(), 2);
    // A second request does not compose again: `make` is not called.
    let second = cache
        .net(root, || -> Result<Net, craft_api::diag::Diagnostic> {
            panic!("the composition was made again")
        })
        .unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &second));
    assert_eq!(cache.built(), 2);
}

/// The caps of a tile are those of the tile over all its trees: with two trees and caps that
/// thin, both keep features (one stride from the totals), and no whole tree is cut off.
#[test]
fn the_caps_of_a_tile_thin_all_trees_alike() {
    use super::cut::TreeAgg;
    use super::tiles::{NodeGrid, render_capped};
    use sc_tiles::{TileId, World};
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let (v, s) = write_gated(dir.path());
    let mut ctx = session_with(&reg, dir.path(), &v, &s);
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let snap = ctx.db.snapshot();
    let rec = sc_ctree::ClockTreeRecord::of(&snap.design).unwrap().clone();
    let nets = super::network::Networks::of(&rec);
    let aggs: Vec<_> = rec
        .trees()
        .iter()
        .map(|t| std::sync::Arc::new(TreeAgg::build(t, Vec::new())))
        .collect();
    let grids: Vec<_> = rec
        .trees()
        .iter()
        .map(|t| std::sync::Arc::new(NodeGrid::new(t).unwrap()))
        .collect();
    assert_eq!(rec.trees().len(), 2);
    let world = World {
        origin: [0, 0],
        log2_side: 16,
        zmax: 4,
    };
    let id = TileId { z: 0, x: 0, y: 0 };
    let off = nets.offset[1].max(nets.offset[0]);
    let all = render_capped(&rec, &aggs, &grids, &nets, &world, id, (1 << 20, 1 << 20)).unwrap();
    let both = |t: &sc_tiles::ctree::CtreeTile| {
        let first = t.segments.iter().any(|s| s.node < off);
        let second = t.segments.iter().any(|s| s.node >= off);
        first && second
    };
    assert!(both(&all), "without thinning both trees are in the tile");
    // Caps below the totals. The stride comes from the totals over both trees, and each tree
    // keeps exactly its sinks whose number hashes to zero modulo it: not a stride of its own for
    // each tree, which would keep a different set.
    let total = all.points.len();
    let cap = total / 2;
    let stride = super::tiles::thin_stride(total, cap);
    assert!(stride > 1, "the caps thin: {total} sinks, cap {cap}");
    let thin = render_capped(&rec, &aggs, &grids, &nets, &world, id, (cap, 1 << 20)).unwrap();
    let local = |node: u32| node - if node >= off { off } else { 0 };
    let expected: std::collections::BTreeSet<u32> = all
        .points
        .iter()
        .map(|p| p.node)
        .filter(|&n| super::tiles::hash(local(n)).is_multiple_of(stride))
        .collect();
    let kept: std::collections::BTreeSet<u32> = thin.points.iter().map(|p| p.node).collect();
    assert_eq!(
        kept, expected,
        "each tree keeps the sinks that hash to zero modulo {stride}"
    );
    assert!(
        both(&thin),
        "{} of {} segments",
        thin.segments.len(),
        all.segments.len()
    );
}

/// The aggregates are the same at 1 and at 4 threads on a tree of several units of work (a unit is
/// 1024 nodes: a small fixture is one unit, and no thread count splits it).
#[test]
#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_precision_loss,
    reason = "small indices of a made-up tree"
)]
fn the_aggregates_do_not_depend_on_the_thread_count_over_several_units() {
    use craft_core::geom::Point;
    use craft_core::id::{NetId, PinId, PortId};
    use sc_ctree::Obj;
    use sc_ctree::record::{NONE, NodeData, Role, TreeMeta};
    let node = |role, parent, pin: u32| NodeData {
        role,
        obj: if pin == 0 {
            Obj::Port(PortId::new(0))
        } else {
            Obj::Pin(PinId::new(pin))
        },
        owned: role != Role::Sink && pin != 0,
        net: (role != Role::Sink).then(|| NetId::new(pin)),
        parent,
        at: Point {
            x: (pin * 7 % 1000) as i32,
            y: (pin * 13 % 1000) as i32,
        },
        rule: 0,
        detour: 0,
        stage: sc_ctree::Stage::None,
    };
    // The root, 8 repeaters, 64 leaf drivers of 40 sinks: 2633 nodes, three units.
    let mut nodes = vec![node(Role::Root, NONE, 0)];
    let mut pin = 0;
    for k in 0..8 {
        pin += 1;
        nodes.push(node(Role::Buffer, 0, pin));
        let _ = k;
    }
    for k in 0..64 {
        pin += 1;
        nodes.push(node(Role::Buffer, 1 + k / 8, pin));
    }
    for k in 0..64 {
        for _ in 0..40 {
            pin += 1;
            nodes.push(node(Role::Sink, 9 + k, pin));
        }
    }
    let tree =
        sc_ctree::Tree::new(TreeMeta::adopted(vec!["clk".to_owned()], None), &nodes).unwrap();
    assert!(tree.len() > 2048);
    let arrivals: Vec<(u32, [f32; 4])> = (0..tree.len())
        .filter(|&i| tree.role(i) == Role::Sink)
        .map(|i| {
            (
                i,
                [
                    i as f32 * 0.5,
                    i as f32 * 0.5 + 1.0,
                    i as f32 * 0.75,
                    i as f32 * 0.75 + 2.0,
                ],
            )
        })
        .collect();
    let one = craft_kernel::pool::run_at(1, || {
        format!("{:?}", super::cut::TreeAgg::build(&tree, arrivals.clone()))
    })
    .unwrap();
    let four = craft_kernel::pool::run_at(4, || {
        format!("{:?}", super::cut::TreeAgg::build(&tree, arrivals.clone()))
    })
    .unwrap();
    assert_eq!(one, four);
    assert!(one.len() > 1000);
}

/// An `expand` that opens more nodes than a reply holds is refused, and the walk stops at the
/// bound instead of opening them all: a made-up tree of a root with 2100 repeaters, one sink
/// each, and the expand of one of them (which opens the root, and the root has 2100 children).
#[test]
#[allow(
    clippy::cast_possible_truncation,
    reason = "small indices of a made-up tree"
)]
fn an_expand_that_opens_more_than_the_bound_is_refused() {
    use super::cut::{CutParams, MAX_BUDGET, Shape, visible};
    use craft_core::geom::Point;
    use craft_core::id::{NetId, PinId, PortId};
    use sc_ctree::Obj;
    use sc_ctree::record::{NONE, NodeData, Role, TreeMeta};
    let node = |role, parent, pin: u32| NodeData {
        role,
        obj: if pin == 0 {
            Obj::Port(PortId::new(0))
        } else {
            Obj::Pin(PinId::new(pin))
        },
        owned: role != Role::Sink && pin != 0,
        net: (role != Role::Sink).then(|| NetId::new(pin)),
        parent,
        at: Point { x: 0, y: 0 },
        rule: 0,
        detour: 0,
        stage: sc_ctree::Stage::None,
    };
    let n = 2100u32;
    let mut nodes = vec![node(Role::Root, NONE, 0)];
    for i in 0..n {
        nodes.push(node(Role::Buffer, 0, 1 + i));
    }
    for i in 0..n {
        nodes.push(node(Role::Sink, 1 + i, 1 + n + i));
    }
    let tree =
        sc_ctree::Tree::new(TreeMeta::adopted(vec!["clk".to_owned()], None), &nodes).unwrap();
    assert!(tree.len() > 2 * MAX_BUDGET);
    let sh = Shape::of(std::sync::Arc::new(tree), 0);
    let params = |expand: Vec<u32>| CutParams {
        budget: Some(10),
        expand,
        collapse: Vec::new(),
        ticks: None,
    };
    // Opening a repeater opens the root: 2100 nodes by the request alone.
    let big = visible(&sh, &params(vec![5]));
    assert!(big.refused, "more than {MAX_BUDGET} opened by the request");
    assert!(
        big.nodes.len() <= MAX_BUDGET as usize,
        "the walk stopped: {}",
        big.nodes.len()
    );
    // Nothing opened, or a few: not refused.
    assert!(!visible(&sh, &params(Vec::new())).refused);
    let err = super::cut::refusal();
    assert_eq!(err.code().as_str(), "CTR0308");
    assert!(
        err.message
            .contains("`expand` opens more nodes than a cut can show"),
        "{}",
        err.message
    );
}

/// An unset `timing.clocks` is `sdc` before a clock tree record exists and `propagated` once it
/// does; an explicit value wins. `timing.summary` and `cts.report` give the resolved mode.
#[test]
fn an_unset_clock_mode_is_propagated_once_the_tree_exists() {
    use craft_api::knob::KnobValue;
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = session(&reg, dir.path());
    let before = run(&reg, "timing.summary", &mut ctx, json!({})).unwrap();
    assert_eq!(before["clock_mode"], "sdc");
    run(&reg, "cts.adopt", &mut ctx, json!({})).unwrap();
    let after = run(&reg, "timing.summary", &mut ctx, json!({})).unwrap();
    assert_eq!(after["clock_mode"], "propagated");
    let rep = run(&reg, "cts.report", &mut ctx, json!({})).unwrap();
    let l = &rep["trees"][0]["latency"][0];
    assert_eq!(l["propagated"], json!(true));
    assert!(l["rise"]["max_latency"].as_f64().unwrap() > 0.0);
    for explicit in ["ideal", "sdc"] {
        ctx.env.knobs.insert(
            "timing.clocks".to_owned(),
            KnobValue::Str(explicit.to_owned()),
        );
        let s = run(&reg, "timing.summary", &mut ctx, json!({})).unwrap();
        assert_eq!(s["clock_mode"], explicit);
    }
}
