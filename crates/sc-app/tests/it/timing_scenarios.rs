//! `timing.scenarios` on the sky130 `tt` and `ss` libraries (needs `SC_SKY130_HD`): the
//! declaration, the errors at declaration, the implicit scenario and the checkpoint.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;
use std::sync::OnceLock;

use sc_api::diag::Diagnostic;
use sc_api::knob::Knobs;
use sc_db::Db;
use sc_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::{Value, json};

fn standard() -> sc_app::Registry {
    sc_app::Registry::standard(&sc_app::BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn run(reg: &sc_app::Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// The `tt` and `ss` libraries, built once for all tests of this module.
fn libs() -> &'static (tempfile::TempDir, [String; 2]) {
    static LIBS: OnceLock<(tempfile::TempDir, [String; 2])> = OnceLock::new();
    LIBS.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let reg = standard();
        let mut ctx = Ctx::new(Db::new());
        for d in LibFitKnobs::defs() {
            ctx.env.knobs.insert(d.name, d.default);
        }
        let hd = sc_io::testdata::sky130_hd();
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
            out
        });
        (dir, paths)
    })
}

/// A session with corners `tt` and `ss`.
fn session() -> (sc_app::Registry, Ctx) {
    let reg = standard();
    let mut ctx = Ctx::new(Db::new());
    let p = &libs().1;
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
    let one = sc_db::scenarios::effective(&d.scenarios, &d.corners, &d.constraints);
    assert_eq!(one.len(), 1);
    let s = &one[0];
    assert_eq!(
        (&*s.corner, &*s.mode, s.setup, s.hold),
        ("tt", "default", true, true)
    );
    // A checkpoint of a design with no scenario has no scenario section.
    let facts = sc_api::fact::FactSet::default();
    let hash = sc_db::checkpoint::state_seed(&ctx.db, facts).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let ck = dir.path().join("n.sckpt");
    sc_db::checkpoint::write(&ctx.db, hash, "test", facts, &ck).unwrap();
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
    let facts = sc_api::fact::FactSet::default();
    let hash = sc_db::checkpoint::state_seed(&ctx.db, facts).unwrap();
    let ck = dir.path().join("s.sckpt");
    sc_db::checkpoint::write(&ctx.db, hash, "test", facts, &ck).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (loaded, _) =
        sc_db::checkpoint::read(&ck, scratch.path(), &sc_db::SectionRegistry::core()).unwrap();
    let back = loaded.snapshot();
    assert!(snap.design.content_eq(&back.design));
    assert_eq!(back.design.constraints.file_modes, ["func", "scan"]);
    drop(snap);
    // Undo returns to the implicit scenario.
    ctx.db.undo().unwrap();
    assert_eq!(ctx.db.snapshot().design.scenarios, Vec::new());
}
