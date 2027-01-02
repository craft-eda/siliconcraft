//! `power.report` with two scenarios on the sky130 `tt` and `ss` libraries (needs
//! `SC_SKY130_HD`): the `scenario` parameter picks one of them.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::{LibFitKnobs, LibSyntheticKnobs};
use sc_timing::{TimingKnobs, WireKnobs};
use serde_json::{Value, json};

fn standard() -> sc_app::Registry {
    sc_app::Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(reg: &sc_app::Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// A session with corners `tt` and `ss`, the small design and two scenarios of its one mode:
/// `fast` on `tt` and `slow` on `ss`.
fn session(dir: &std::path::Path) -> (sc_app::Registry, Ctx) {
    let reg = standard();
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs()
        .into_iter()
        .chain(LibSyntheticKnobs::defs())
        .chain(TimingKnobs::defs())
        .chain(WireKnobs::defs())
        .chain(sc_timing::HfnKnobs::defs())
        .chain(sc_power::PowerKnobs::defs())
        .chain([craft_kernel::backend_knob("sta")])
    {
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
    let sclibs = ["tt_025C_1v80", "ss_100C_1v60"].map(|l| {
        let out = dir.join(format!("{l}.sclib")).display().to_string();
        let p = json!({
            "liberty": hd.join(format!("sky130_fd_sc_hd__{l}.lib")),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        });
        run(&reg, "lib.build", &mut ctx, p).unwrap();
        out
    });
    let load = json!({
        "corner": "tt",
        "sclib": [sclibs[0]],
        "corners": [{ "name": "ss", "sclib": [sclibs[1]] }],
    });
    run(&reg, "lib.load", &mut ctx, load).unwrap();
    let data = std::path::PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap())
        .join("../sc-timing/testdata");
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [data.join("small.v")]}),
    )
    .unwrap();
    run(
        &reg,
        "io.read_sdc",
        &mut ctx,
        json!({"files": [data.join("small.sdc")]}),
    )
    .unwrap();
    run(
        &reg,
        "timing.scenarios",
        &mut ctx,
        json!({"scenarios": [
            { "name": "fast", "corner": "tt", "mode": "default", "checks": ["setup"] },
            { "name": "slow", "corner": "ss", "mode": "default", "checks": ["setup"] },
        ]}),
    )
    .unwrap();
    (reg, ctx)
}

/// The scenario named in `scenario` is the only one reported, with the numbers it has in the
/// run of every scenario (the index of the name is the scenario of the timer), and the two
/// corners differ, so a wrong index would show.
#[test]
fn the_scenario_parameter_picks_one_scenario() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut ctx) = session(dir.path());
    let all = run(&reg, "power.report", &mut ctx, json!({})).unwrap();
    let names: Vec<&str> = all["scenarios"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["scenario"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["fast", "slow"]);
    let internal = |s: &Value| s["total"]["internal_nw"].as_f64().unwrap();
    assert_ne!(
        internal(&all["scenarios"][0]).to_bits(),
        internal(&all["scenarios"][1]).to_bits()
    );
    let one = run(&reg, "power.report", &mut ctx, json!({"scenario": "slow"})).unwrap();
    let list = one["scenarios"].as_array().unwrap();
    assert_eq!(list.len(), 1);
    assert_eq!(list[0]["scenario"], "slow");
    assert_eq!(list[0]["total"], all["scenarios"][1]["total"]);
    assert_eq!(list[0]["groups"], all["scenarios"][1]["groups"]);
    // An unknown name lists both.
    let e = run(&reg, "power.report", &mut ctx, json!({"scenario": "none"})).unwrap_err();
    assert_eq!(e.code().as_str(), "APP1441");
    assert!(
        e.message.contains("the design has: fast, slow"),
        "{}",
        e.message
    );
}
