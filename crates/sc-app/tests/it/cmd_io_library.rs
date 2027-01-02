//! The commands of `sc_cmd_io::library`, through the registry.
#![allow(clippy::unwrap_used, reason = "test code")]

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_db::Db;
use craft_db::MasterRef;
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::json;

use craft_cmd_base::BuildId;
use sc_app::Registry;

fn standard() -> Registry {
    Registry::standard(&BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

fn run(
    reg: &Registry,
    id: &str,
    ctx: &mut Ctx,
    p: serde_json::Value,
) -> Result<serde_json::Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// Builds sky130 into `out` and returns the digest of the library.
fn build_sky130(reg: &Registry, ctx: &mut Ctx, out: &str) -> String {
    let dir = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(dir.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let p = json!({
        "liberty": dir.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
        "tech_lef": dir.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    let built = run(reg, "lib.build", ctx, p).unwrap();
    built["digest"].as_str().unwrap().to_owned()
}

#[test]
fn lib_load_contract() {
    let reg = standard();
    let m = reg.command("lib.load").unwrap().meta();
    assert_eq!(m.inputs, ["sclib", "corners[].sclib"]);
    assert!(m.outputs.is_empty() && m.knobs.is_empty());
    assert_eq!(m.provides, [craft_api::fact::Fact::Library]);
    assert!(m.requires.is_empty() && m.invalidates.is_empty());
    assert!(m.undoable);
    assert_eq!(m.kind, craft_api::command::CommandKind::Mutation);
}

#[test]
fn lib_load_sky130() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("hd.sclib").display().to_string();
    let mut ctx = ctx();
    let digest = build_sky130(&reg, &mut ctx, &out);
    let r = run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [out]}),
    )
    .unwrap();
    assert_eq!(r["corner"], "tt");
    assert_eq!(r["cells"], 437);
    assert_eq!(r["libraries"], json!([digest]));
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_ref().unwrap();
    let cell = libs.cell("sky130_fd_sc_hd__inv_1").unwrap();
    drop(snap);
    let mut t = ctx.db.begin();
    let top = t.add_module("top");
    t.add_inst(craft_db::ROOT_SCOPE, "u0", top, MasterRef::LibCell(cell))
        .unwrap();
    let _ = t.commit("inst");
}

#[test]
fn lib_load_twice_is_db0205() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("hd.sclib").display().to_string();
    let mut ctx = ctx();
    build_sky130(&reg, &mut ctx, &out);
    let p = json!({"corner": "tt", "sclib": [out]});
    run(&reg, "lib.load", &mut ctx, p.clone()).unwrap();
    let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0205");
}

#[test]
fn lib_load_missing_file_is_db0206() {
    let reg = standard();
    let mut ctx = ctx();
    let p = json!({"corner": "tt", "sclib": ["/nonexistent/x.sclib"]});
    let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "DB0206");
    assert!(ctx.db.snapshot().design.libs.is_none());
}

#[test]
fn lib_load_no_files_is_db0204() {
    let reg = standard();
    let mut ctx = ctx();
    let e = run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": []}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "DB0204");
}

#[test]
fn lib_load_rejects_unknown_param() {
    let reg = standard();
    let mut ctx = ctx();
    let p = json!({"corner": "tt", "sclib": [], "x": 1});
    let e = run(&reg, "lib.load", &mut ctx, p).unwrap_err();
    assert_eq!(e.code().as_str(), "API0001");
}
