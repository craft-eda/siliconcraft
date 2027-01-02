//! `timing.scenarios` on the sky130 `tt` and `ss` libraries (needs `SC_SKY130_HD`): the
//! declaration, the errors at declaration, the implicit scenario and the checkpoint.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::cell::OnceCell;
use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::{Value, json};

fn standard() -> sc_app::Registry {
    sc_app::Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(reg: &sc_app::Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// The `tt` and `ss` libraries, built once for each test. Their folder is removed when the thread
/// of the test ends.
fn libs() -> [&'static str; 2] {
    thread_local! {
        static LIBS: OnceCell<(tempfile::TempDir, [&'static str; 2])> = const { OnceCell::new() };
    }
    LIBS.with(|l| {
        l.get_or_init(|| {
            let dir = tempfile::tempdir().unwrap();
            let reg = standard();
            let mut ctx = Ctx::new(Db::new());
            for d in LibFitKnobs::defs() {
                ctx.env.knobs.insert(d.name, d.default);
            }
            let hd = craft_testdata::sky130_hd();
            let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter(|p| p.extension().is_some_and(|e| e == "lef"))
                .map(|p| p.display().to_string())
                .collect();
            cells.sort();
            let paths = ["tt_025C_1v80", "ss_100C_1v60"].map(|l| {
                let out = dir.path().join(format!("{l}.sclib")).display().to_string();
                let p = json!({
                    "liberty": hd.join(format!("sky130_fd_sc_hd__{l}.lib")),
                    "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
                    "cell_lefs": cells,
                    "out": out,
                });
                run(&reg, "lib.build", &mut ctx, p).unwrap();
                &*out.leak()
            });
            (dir, paths)
        })
        .1
    })
}

/// A session with corners `tt` and `ss`.
fn session() -> (sc_app::Registry, Ctx) {
    let reg = standard();
    let mut ctx = Ctx::new(Db::new());
    let p = libs();
    let load = json!({
        "corner": "tt",
        "sclib": [p[0]],
        "corners": [{ "name": "ss", "sclib": [p[1]] }],
    });
    run(&reg, "lib.load", &mut ctx, load).unwrap();
    (reg, ctx)
}

/// Reads two SDC files, one in each of the modes `func` and `scan`.
fn read_modes(reg: &sc_app::Registry, ctx: &mut Ctx, dir: &Path) {
    for mode in ["func", "scan"] {
        let f = dir.join(format!("{mode}.sdc"));
        std::fs::write(&f, "create_clock -name c -period 10\n").unwrap();
        let p = json!({ "files": [f], "mode": mode });
        run(reg, "io.read_sdc", ctx, p).unwrap();
    }
}

#[allow(
    clippy::needless_pass_by_value,
    reason = "the call sites pass literals"
)]
fn declare(reg: &sc_app::Registry, ctx: &mut Ctx, list: Value) -> Result<Value, Diagnostic> {
    run(reg, "timing.scenarios", ctx, json!({ "scenarios": list }))
}

#[test]
fn unknown_corner_is_an_error_at_declaration() {
    let (reg, mut ctx) = session();
    let dir = tempfile::tempdir().unwrap();
    read_modes(&reg, &mut ctx, dir.path());
    let epoch = ctx.db.snapshot().epoch;
    let e = declare(
        &reg,
        &mut ctx,
        json!([{ "name": "s", "corner": "ff", "mode": "func", "checks": ["setup"] }]),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0215");
    assert!(
        e.message.contains("scenario s") && e.message.contains("ff"),
        "{}",
        e.message
    );
    let snap = ctx.db.snapshot();
    assert_eq!(snap.epoch, epoch);
    assert_eq!(snap.design.scenarios, Vec::new());
}

#[test]
fn unknown_mode_is_an_error_at_declaration() {
    let (reg, mut ctx) = session();
    let dir = tempfile::tempdir().unwrap();
    read_modes(&reg, &mut ctx, dir.path());
    let e = declare(
        &reg,
        &mut ctx,
        json!([{ "name": "s", "corner": "tt", "mode": "test", "checks": ["hold"] }]),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0216");
    assert!(
        e.message.contains("test") && e.message.contains("func, scan"),
        "{}",
        e.message
    );
    assert_eq!(ctx.db.snapshot().design.scenarios, Vec::new());
}

#[test]
fn repeated_name() {
    let (reg, mut ctx) = session();
    let e = declare(
        &reg,
        &mut ctx,
        json!([
            { "name": "s", "corner": "tt", "mode": "default", "checks": ["setup"] },
            { "name": "s", "corner": "ss", "mode": "default", "checks": ["hold"] },
        ]),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0217");
    assert!(e.message.contains("scenario s"), "{}", e.message);
}

#[test]
fn no_check_and_empty_name() {
    let (reg, mut ctx) = session();
    let e = declare(
        &reg,
        &mut ctx,
        json!([{ "name": "s", "corner": "tt", "mode": "default", "checks": [] }]),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0219");
    let e = declare(
        &reg,
        &mut ctx,
        json!([{ "name": "", "corner": "tt", "mode": "default", "checks": ["setup"] }]),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0218");
}

#[test]
fn none_declared_is_one_implicit_scenario() {
    let (_, ctx) = session();
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    assert_eq!(d.scenarios, Vec::new());
    let one = craft_db::scenarios::effective(&d.scenarios, &d.corners, &d.constraints);
    assert_eq!(one.len(), 1);
    let s = &one[0];
    assert_eq!(
        (&*s.corner, &*s.mode, s.setup, s.hold),
        ("tt", "default", true, true)
    );
    // A checkpoint of a design with no scenario has no scenario section.
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&ctx.db, facts).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ck = dir.path().join("n.sckpt");
    craft_db::checkpoint::write(&ctx.db, hash, "test", facts, &ck).unwrap();
    let bytes = std::fs::read(&ck).unwrap();
    assert!(!bytes.windows(9).any(|w| w == b"scenario."));
    assert!(!bytes.windows(17).any(|w| w == b"constraints.modes"));
}

#[test]
fn declared_scenarios_are_stored_undoable_and_kept_by_the_checkpoint() {
    let (reg, mut ctx) = session();
    let dir = tempfile::tempdir().unwrap();
    read_modes(&reg, &mut ctx, dir.path());
    let out = declare(
        &reg,
        &mut ctx,
        json!([
            { "name": "slow_func", "corner": "ss", "mode": "func", "checks": ["setup"] },
            { "name": "fast_scan", "corner": "tt", "mode": "scan", "checks": ["hold", "setup"] },
        ]),
    )
    .unwrap();
    assert_eq!(out["scenarios"][0]["checks"], json!(["setup"]));
    assert_eq!(out["scenarios"][1]["checks"], json!(["setup", "hold"]));
    let snap = ctx.db.snapshot();
    let list: Vec<(&str, &str, &str, bool, bool)> = snap
        .design
        .scenarios
        .iter()
        .map(|s| (&*s.name, &*s.corner, &*s.mode, s.setup, s.hold))
        .collect();
    assert_eq!(
        list,
        [
            ("slow_func", "ss", "func", true, false),
            ("fast_scan", "tt", "scan", true, true)
        ]
    );
    // The checkpoint keeps them, and the modes of the constraint files.
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&ctx.db, facts).unwrap();
    let ck = dir.path().join("s.sckpt");
    craft_db::checkpoint::write(&ctx.db, hash, "test", facts, &ck).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (loaded, _) =
        craft_db::checkpoint::read(&ck, scratch.path(), &craft_db::SectionRegistry::core())
            .unwrap();
    let back = loaded.snapshot();
    assert!(snap.design.content_eq(&back.design));
    assert_eq!(back.design.constraints.file_modes, ["func", "scan"]);
    drop(snap);
    // Undo returns to the implicit scenario.
    ctx.db.undo().unwrap();
    assert_eq!(ctx.db.snapshot().design.scenarios, Vec::new());
}

/// The knobs of the timing commands.
fn timing_knobs(ctx: &mut Ctx) {
    for d in sc_timing::TimingKnobs::defs()
        .into_iter()
        .chain(sc_timing::WireKnobs::defs())
        .chain(sc_timing::HfnKnobs::defs())
        .chain([craft_kernel::backend_knob("sta")])
    {
        ctx.env.knobs.insert(d.name, d.default);
    }
}

fn root(rel: &str) -> String {
    let manifest = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    Path::new(&manifest)
        .join("..")
        .join(rel)
        .display()
        .to_string()
}

/// The flat design with its constraints in the mode `default`, and the scenarios `tt_all` and
/// `ss_all`, which cover setup and hold.
fn timed() -> (sc_app::Registry, Ctx) {
    let (reg, mut ctx) = session();
    timing_knobs(&mut ctx);
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({ "files": [root("sc-io/testdata/verilog/sky130_flat.v")] }),
    )
    .unwrap();
    run(
        &reg,
        "io.read_sdc",
        &mut ctx,
        json!({ "files": [root("sc-app/help/data/flat.sdc")] }),
    )
    .unwrap();
    declare(
        &reg,
        &mut ctx,
        json!([
            { "name": "tt_all", "corner": "tt", "mode": "default", "checks": ["setup", "hold"] },
            { "name": "ss_all", "corner": "ss", "mode": "default", "checks": ["setup", "hold"] },
        ]),
    )
    .unwrap();
    (reg, ctx)
}

fn wns(v: &Value) -> f64 {
    v["wns"].as_f64().unwrap()
}

#[test]
fn timing_summary_lists_each_scenario_and_the_worst() {
    let (reg, mut ctx) = timed();
    let out = run(&reg, "timing.summary", &mut ctx, json!({})).unwrap();
    let list = out["scenarios"].as_array().unwrap();
    let names: Vec<&str> = list.iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["tt_all", "ss_all"]);
    assert_eq!(list[1]["corner"], "ss");
    assert_eq!(list[1]["mode"], "default");
    for (k, side) in ["setup", "hold"].into_iter().enumerate() {
        let each = [wns(&list[0][side]), wns(&list[1][side])];
        // The figures of the design are the worst over the scenarios.
        assert_eq!(
            wns(&out["checks"][k]["total"]).to_bits(),
            each[0].min(each[1]).to_bits(),
            "{side}"
        );
    }
    // The slow corner has the worse setup slack, so the worst is not the first scenario.
    assert!(wns(&list[1]["setup"]) < wns(&list[0]["setup"]), "{out}");
    // A named scenario gives its own figures for the design.
    for (i, name) in ["tt_all", "ss_all"].into_iter().enumerate() {
        let one = run(
            &reg,
            "timing.summary",
            &mut ctx,
            json!({ "scenario": name }),
        )
        .unwrap();
        assert_eq!(
            wns(&one["checks"][0]["total"]).to_bits(),
            wns(&list[i]["setup"]).to_bits(),
            "{name}"
        );
        assert_eq!(one["scenarios"].as_array().unwrap().len(), 2);
    }
}

#[test]
fn a_slack_and_the_paths_follow_the_named_scenario() {
    let (reg, mut ctx) = timed();
    let setup = |ctx: &mut Ctx, scenario: Option<&str>| -> f64 {
        let mut p = json!({ "pin": "f0/D" });
        if let Some(s) = scenario {
            p["scenario"] = json!(s);
        }
        let out = run(&reg, "timing.slack", ctx, p).unwrap();
        out["setup"]["rise"].as_f64().unwrap()
    };
    let (tt, ss) = (
        setup(&mut ctx, Some("tt_all")),
        setup(&mut ctx, Some("ss_all")),
    );
    assert!(ss < tt, "{ss} {tt}");
    assert_eq!(setup(&mut ctx, None).to_bits(), ss.to_bits());
    // Paths: the named scenario, or the one with the worst slack, which the output names.
    let paths = |ctx: &mut Ctx, scenario: Option<&str>| -> Value {
        let mut p = json!({ "check": "setup", "count": 1 });
        if let Some(s) = scenario {
            p["scenario"] = json!(s);
        }
        run(&reg, "timing.paths", ctx, p).unwrap()
    };
    let worst = paths(&mut ctx, None);
    assert_eq!(worst["scenario"], "ss_all");
    let named = paths(&mut ctx, Some("tt_all"));
    assert_eq!(named["scenario"], "tt_all");
    assert!(
        named["paths"][0]["slack"].as_f64().unwrap() > worst["paths"][0]["slack"].as_f64().unwrap()
    );
}

#[test]
fn unknown_scenario_param_is_an_error() {
    let (reg, mut ctx) = timed();
    let dir = tempfile::tempdir().unwrap();
    let out_dir = dir.path().join("rep").display().to_string();
    let calls = [
        ("timing.summary", json!({ "scenario": "nope" })),
        ("timing.slack", json!({ "pin": "f0/D", "scenario": "nope" })),
        (
            "timing.paths",
            json!({ "check": "setup", "count": 1, "scenario": "nope" }),
        ),
        ("timing.clock_latency", json!({ "scenario": "nope" })),
        ("timing.clock_skew", json!({ "scenario": "nope" })),
        ("timing.drc", json!({ "scenario": "nope" })),
        (
            "timing.report",
            json!({
                "out_dir": out_dir, "summary": true, "paths_txt": false, "paths_json": false,
                "paths": 1, "paths_per_endpoint": 1, "points": true, "digits": 3,
                "fanout": false, "cap": false, "nets": false, "endpoint_slacks": "none",
                "slack_bins": [], "scenario": "nope",
            }),
        ),
    ];
    for (id, p) in calls {
        let e = run(&reg, id, &mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), "APP1425", "{id}");
        assert!(
            e.message.contains("`nope`") && e.message.contains("tt_all, ss_all"),
            "{id}: {}",
            e.message
        );
    }
}

#[test]
fn set_io_latency_runs_once_per_mode() {
    let (reg, mut ctx) = session();
    timing_knobs(&mut ctx);
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("propagated".into()),
    );
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({ "files": [root("sc-app/help/data/clock_tree.v")] }),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    for (mode, clock, period) in [("func", "fclk", 2), ("scan", "sclk", 4)] {
        let f = dir.path().join(format!("{mode}.sdc"));
        std::fs::write(
            &f,
            format!(
                "set_units -time ns -capacitance pF\n\
                 create_clock -name {clock} -period {period} -waveform {{0 1}} [get_ports clk]\n\
                 set_input_delay 0.2 -clock {clock} [get_ports {{d[*]}}]\n\
                 set_output_delay 0.2 -clock {clock} [get_ports {{q[*]}}]\n"
            ),
        )
        .unwrap();
        run(
            &reg,
            "io.read_sdc",
            &mut ctx,
            json!({ "files": [f], "mode": mode }),
        )
        .unwrap();
    }
    declare(
        &reg,
        &mut ctx,
        json!([{ "name": "f", "corner": "tt", "mode": "func", "checks": ["setup", "hold"] }]),
    )
    .unwrap();
    let out = run(&reg, "timing.set_io_latency", &mut ctx, json!({})).unwrap();
    let rows: Vec<(&str, &str, &str)> = out["clocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| {
            (
                r["mode"].as_str().unwrap(),
                r["clock"].as_str().unwrap(),
                r["corner"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(rows, [("func", "fclk", "tt"), ("scan", "sclk", "tt")]);
    // Each mode got one generated file of its own, after the file it was read from.
    let snap = ctx.db.snapshot();
    let c = &snap.design.constraints;
    assert_eq!(c.file_modes, ["func", "scan", "func", "scan"]);
    assert_eq!(c.of_mode("func").files.len(), 2);
    assert_eq!(c.of_mode("scan").files.len(), 2);
}

fn codes_of(ctx: &mut Ctx) -> Vec<(String, String)> {
    let (d, _) = ctx.env.events.take_sorted();
    d.iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message.clone()))
        .collect()
}

fn corner_note_messages(ctx: &mut Ctx) -> Vec<String> {
    codes_of(ctx)
        .into_iter()
        .filter(|(c, _)| c == "APP1427")
        .map(|(_, m)| m)
        .collect()
}

fn note_messages(ctx: &mut Ctx) -> Vec<String> {
    codes_of(ctx)
        .into_iter()
        .filter(|(c, _)| c == "APP1426")
        .map(|(_, m)| m)
        .collect()
}

#[test]
fn clock_skew_and_latency_report_each_scenario_without_a_name() {
    let (reg, mut ctx) = timed();
    let skew = run(&reg, "timing.clock_skew", &mut ctx, json!({})).unwrap();
    let names: Vec<&str> = skew["clocks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["scenario"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["tt_all", "ss_all"]);
    let one = run(
        &reg,
        "timing.clock_skew",
        &mut ctx,
        json!({ "scenario": "ss_all" }),
    )
    .unwrap();
    let list = one["clocks"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["scenario"], "ss_all");
    assert_eq!(list[0], skew["clocks"][1]);

    let pins = json!({ "pins": ["f0/CLK"] });
    let lat = run(&reg, "timing.clock_latency", &mut ctx, pins).unwrap();
    let names: Vec<&str> = lat["sinks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["scenario"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["tt_all", "ss_all"]);
    let one = run(
        &reg,
        "timing.clock_latency",
        &mut ctx,
        json!({ "pins": ["f0/CLK"], "scenario": "tt_all" }),
    )
    .unwrap();
    assert_eq!(one["sinks"].as_array().unwrap().len(), 1);
    assert_eq!(one["sinks"][0], lat["sinks"][0]);
}

#[test]
fn one_scenario_outputs_name_no_scenario() {
    let (reg, mut ctx) = session();
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({ "files": [root("sc-io/testdata/verilog/sky130_flat.v")] }),
    )
    .unwrap();
    run(
        &reg,
        "io.read_sdc",
        &mut ctx,
        json!({ "files": [root("sc-app/help/data/flat.sdc")] }),
    )
    .unwrap();
    timing_knobs(&mut ctx);
    let skew = run(&reg, "timing.clock_skew", &mut ctx, json!({})).unwrap();
    assert!(skew["clocks"][0].get("scenario").is_none(), "{skew}");
    let lat = run(&reg, "timing.clock_latency", &mut ctx, json!({})).unwrap();
    assert!(lat["sinks"][0].get("scenario").is_none(), "{lat}");
    assert_eq!(note_messages(&mut ctx), Vec::<String>::new());
    run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    assert_eq!(note_messages(&mut ctx), Vec::<String>::new());
}

#[test]
fn drc_without_a_name_says_it_used_the_first_scenario() {
    let (reg, mut ctx) = timed();
    let _ = codes_of(&mut ctx);
    run(&reg, "timing.drc", &mut ctx, json!({})).unwrap();
    let notes = note_messages(&mut ctx);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("timing.drc") && notes[0].contains("`tt_all`"),
        "{}",
        notes[0]
    );
    // A named scenario is no surprise: no note.
    run(
        &reg,
        "timing.drc",
        &mut ctx,
        json!({ "scenario": "ss_all" }),
    )
    .unwrap();
    assert_eq!(note_messages(&mut ctx), Vec::<String>::new());
}

#[test]
fn single_scenario_steps_note_the_scenario_they_use_once() {
    let (reg, mut ctx) = timed();
    let _ = codes_of(&mut ctx);
    // The step may fail on its facts or its inputs; the note comes first, once.
    for id in [
        "optimize",
        "cts.check",
        "cts.build",
        "cts.refine",
        "cts.report",
    ] {
        let _ = run(&reg, id, &mut ctx, json!({}));
        let notes = note_messages(&mut ctx);
        assert_eq!(notes.len(), 1, "{id}: {notes:?}");
        assert!(
            notes[0].contains(id) && notes[0].contains("`tt_all`"),
            "{id}: {}",
            notes[0]
        );
    }
    // The stage `buffer` of `synthesize` runs the pass `buffer_trial`, which names itself.
    for k in reg.knobs() {
        if ctx.env.knobs.get(&k.name).is_none() {
            ctx.env.knobs.insert(k.name.clone(), k.default.clone());
        }
    }
    let _ = run(
        &reg,
        "synthesize",
        &mut ctx,
        json!({"from": "buffer", "to": "buffer"}),
    );
    let notes = note_messages(&mut ctx);
    assert_eq!(notes.len(), 1, "buffer: {notes:?}");
    assert!(
        notes[0].contains("buffer_trial") && notes[0].contains("`tt_all`"),
        "buffer: {}",
        notes[0]
    );
}

fn io_latency_session(mode: Option<&str>) -> (sc_app::Registry, Ctx) {
    let (reg, mut ctx) = session();
    timing_knobs(&mut ctx);
    ctx.env.knobs.insert(
        "timing.clocks".to_owned(),
        craft_api::knob::KnobValue::Str("propagated".into()),
    );
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({ "files": [root("sc-app/help/data/clock_tree.v")] }),
    )
    .unwrap();
    let mut p = json!({ "files": [root("sc-app/help/data/clock_tree.sdc")] });
    if let Some(m) = mode {
        p["mode"] = json!(m);
    }
    run(&reg, "io.read_sdc", &mut ctx, p).unwrap();
    (reg, ctx)
}

#[test]
fn set_io_latency_notes_the_corner_with_more_than_one() {
    let (reg, mut ctx) = io_latency_session(None);
    let _ = codes_of(&mut ctx);
    run(&reg, "timing.set_io_latency", &mut ctx, json!({})).unwrap();
    let notes = corner_note_messages(&mut ctx);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("timing.set_io_latency") && notes[0].contains("`tt`"),
        "{}",
        notes[0]
    );
}

#[test]
fn set_io_latency_with_one_non_default_mode_writes_to_that_mode() {
    let (reg, mut ctx) = io_latency_session(Some("func"));
    let out = run(&reg, "timing.set_io_latency", &mut ctx, json!({})).unwrap();
    assert!(out["clocks"][0].get("mode").is_none(), "{out}");
    let snap = ctx.db.snapshot();
    let c = &snap.design.constraints;
    assert_eq!(c.file_modes, ["func", "func"]);
    assert_eq!(c.of_mode("func").files.len(), 2);
    assert_eq!(c.of_mode("default").files.len(), 0);
}
