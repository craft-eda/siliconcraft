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
    let v = help_data("clock_tree.v");
    run(reg, "io.read_verilog", &mut ctx, json!({"files": [v]})).unwrap();
    let s = help_data("clock_tree.sdc");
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
