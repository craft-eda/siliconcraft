//! The clock tree commands on the sky130 netlist of the help examples.

#![allow(clippy::unwrap_used, reason = "test code")]

use sc_api::command::CommandKind;
use sc_api::diag::Diagnostic;
use sc_api::fact::Fact;
use sc_api::knob::Knobs;
use sc_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use serde_json::{Value, json};

use crate::{BuildId, Registry};

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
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
fn session_with(reg: &Registry, dir: &std::path::Path, v: &str, s: &str) -> Ctx {
    let hd = sc_io::testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let sclib = dir.join("hd.sclib").display().to_string();
    let mut ctx = Ctx::new(sc_db::Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain(sc_timing::HfnKnobs::defs())
        .chain([sc_kernel::backend_knob("sta")])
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

fn codes(ctx: &mut Ctx) -> Vec<String> {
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
    let before = sc_db::view::view(&ctx.db.snapshot().design, sc_db::view::ViewOpts::default());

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
    let after = sc_db::view::view(&d, sc_db::view::ViewOpts::default());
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
    use sc_api::knob::KnobValue;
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
    use sc_api::knob::KnobValue;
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
    use sc_api::knob::KnobValue;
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

fn err_of(reg: &Registry, id: &str, ctx: &mut Ctx, p: Value) -> Diagnostic {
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
    let mut none = Ctx::new(sc_db::Db::new());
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
        sc_api::knob::KnobValue::Str("steiner".to_owned()),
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
    let limits = |max_page| sc_kernel::QueryLimits {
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
    use sc_api::knob::KnobValue;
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
fn the_cut_follows_the_budget_expand_and_collapse() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = propagated(&reg, dir.path());
    let all = run(
        &reg,
        "cts.report",
        &mut ctx,
        json!({"tree": 0, "cut": {"budget": 5000}}),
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
            json!({"tree": 0, "cut": {"budget": 5000, "collapse": [0]}}),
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
        json!({"tree": 0, "cut": {"budget": 5000, "ticks": 2}}),
    )
    .unwrap();
    let d2 = few["cut"]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["node"] == driver["node"])
        .unwrap();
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
