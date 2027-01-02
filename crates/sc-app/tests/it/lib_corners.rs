//! `lib.load` with corners on the sky130 `tt`, `ss` and `ff` libraries (needs `SC_SKY130_HD`):
//! the corners in the database, the checkpoint round trip, the repeated corner name and the
//! input digests of the library files.
#![allow(clippy::unwrap_used, reason = "test code")]

use std::path::Path;

use craft_api::diag::Diagnostic;
use craft_api::knob::Knobs;
use craft_core::id::LibCellId;
use craft_db::Db;
use craft_kernel::Ctx;
use sc_libbuild::LibFitKnobs;
use serde_json::{Value, json};

fn standard() -> sc_app::Registry {
    sc_app::Registry::standard(&craft_cmd_base::BuildId::from_parts("0.0.0", None, false)).unwrap()
}

fn ctx() -> Ctx {
    let mut ctx = Ctx::new(Db::new());
    for d in LibFitKnobs::defs() {
        ctx.env.knobs.insert(d.name, d.default);
    }
    ctx
}

fn run(reg: &sc_app::Registry, id: &str, ctx: &mut Ctx, p: Value) -> Result<Value, Diagnostic> {
    reg.command(id).unwrap().run_json(ctx, p)
}

/// Builds the sky130 library of the Liberty file `liberty` into `dir` and returns its path.
fn build(reg: &sc_app::Registry, ctx: &mut Ctx, dir: &Path, liberty: &str) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    let out = dir.join(format!("{liberty}.sclib")).display().to_string();
    let p = json!({
        "liberty": hd.join(format!("sky130_fd_sc_hd__{liberty}.lib")),
        "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
        "cell_lefs": cells,
        "out": out,
    });
    run(reg, "lib.build", ctx, p).unwrap();
    out
}

const TT: &str = "tt_025C_1v80";
const SS: &str = "ss_100C_1v60";
const FF: &str = "ff_n40C_1v95";

fn libs(dir: &Path) -> (sc_app::Registry, Ctx, [String; 3]) {
    let reg = standard();
    let mut c = ctx();
    let paths = [TT, SS, FF].map(|l| build(&reg, &mut c, dir, l));
    (reg, c, paths)
}

fn load_params(p: &[String; 3]) -> Value {
    json!({
        "corner": "tt",
        "sclib": [p[0]],
        "corners": [
            { "name": "ss", "sclib": [p[1]], "rc": "slow_rc" },
            { "name": "ff", "sclib": [p[2]] },
        ],
    })
}

#[test]
fn three_corners_load_and_keep_the_checkpoint() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c, p) = libs(dir.path());
    let out = run(&reg, "lib.load", &mut c, load_params(&p)).unwrap();
    assert_eq!(out["corner"], "tt");
    assert_eq!(out["cells"], 437);
    let listed: Vec<(&str, &str, u64)> = out["corners"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            (
                c["name"].as_str().unwrap(),
                c["rc"].as_str().unwrap(),
                c["missing"].as_u64().unwrap(),
            )
        })
        .collect();
    assert_eq!(listed, [("ss", "slow_rc", 0), ("ff", "ff", 0)]);
    // The libraries of a corner have the digest of their own file.
    assert_ne!(out["corners"][0]["libraries"], out["libraries"]);

    let snap = c.db.snapshot();
    let d = &snap.design;
    let names: Vec<(&str, &str)> = d
        .corners
        .iter()
        .map(|c| (c.name.as_str(), c.rc.as_str()))
        .collect();
    assert_eq!(names, [("tt", "tt"), ("ss", "slow_rc"), ("ff", "ff")]);
    // The same cell names in every corner: every cell maps to itself.
    for corner in &d.corners {
        assert_eq!(corner.map.len(), 437);
        assert!(
            corner
                .map
                .iter()
                .enumerate()
                .all(|(i, m)| *m == Some(LibCellId::new(u32::try_from(i).unwrap())))
        );
    }
    // The set of the first corner is `Design::libs`.
    assert_eq!(d.libs.as_ref().unwrap().corner, "tt");
    // The corners differ in their tables: one cell has other delays at ss.
    let id = d
        .libs
        .as_ref()
        .unwrap()
        .cell("sky130_fd_sc_hd__inv_1")
        .unwrap();
    assert_ne!(
        d.corners[0].libs.master(id).arcs[0].tables,
        d.corners[1].libs.master(id).arcs[0].tables
    );

    // The checkpoint keeps the three corners.
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&c.db, facts).unwrap();
    let ck = dir.path().join("c.sckpt");
    craft_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let (loaded, _) =
        craft_db::checkpoint::read(&ck, scratch.path(), &craft_db::SectionRegistry::core())
            .unwrap();
    let back = loaded.snapshot();
    assert_eq!(back.design.corners.len(), 3);
    assert!(d.content_eq(&back.design));
    let names: Vec<(&str, &str)> = back
        .design
        .corners
        .iter()
        .map(|c| (c.name.as_str(), c.rc.as_str()))
        .collect();
    assert_eq!(names, [("tt", "tt"), ("ss", "slow_rc"), ("ff", "ff")]);
}

#[test]
fn undo_removes_all_corners_with_the_library_load() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c, p) = libs(dir.path());
    run(&reg, "lib.load", &mut c, load_params(&p)).unwrap();
    c.db.undo().unwrap();
    let snap = c.db.snapshot();
    assert!(snap.design.libs.is_none());
    assert_eq!(snap.design.corners.len(), 0);
}

#[test]
fn one_corner_has_no_corner_output_or_sections() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c, p) = libs(dir.path());
    let out = run(
        &reg,
        "lib.load",
        &mut c,
        json!({"corner": "tt", "sclib": [p[0]]}),
    )
    .unwrap();
    assert!(out.get("corners").is_none(), "{out}");
    let snap = c.db.snapshot();
    assert_eq!(snap.design.corners.len(), 1);
    let facts = craft_api::fact::FactSet::default();
    let hash = craft_db::checkpoint::state_seed(&c.db, facts).unwrap();
    let ck = dir.path().join("one.sckpt");
    craft_db::checkpoint::write(&c.db, hash, "test", facts, &ck).unwrap();
    let bytes = std::fs::read(&ck).unwrap();
    assert!(!bytes.windows(7).any(|w| w == b"corner."));
}

#[test]
fn a_repeated_corner_name_is_db0207_and_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, mut c, p) = libs(dir.path());
    for (names, repeated) in [(["tt", "ff"], "tt"), (["ss", "ss"], "ss")] {
        let params = json!({
            "corner": "tt",
            "sclib": [p[0]],
            "corners": [
                { "name": names[0], "sclib": [p[1]] },
                { "name": names[1], "sclib": [p[2]] },
            ],
        });
        let e = run(&reg, "lib.load", &mut c, params).unwrap_err();
        assert_eq!(e.code().as_str(), "DB0207");
        assert!(e.message.contains(repeated), "{}", e.message);
        assert!(c.db.snapshot().design.libs.is_none());
    }
}

#[test]
fn a_corner_that_lacks_a_cell_is_a_note_naming_cell_and_corner() {
    // A library built from one cell LEF less: the cell is in the first corner and not in this one.
    let dir = tempfile::tempdir().unwrap();
    let reg = standard();
    let mut c = ctx();
    let tt = build(&reg, &mut c, dir.path(), TT);
    // The last cell by name leaves the library, so no other cell ID moves.
    let (mut lib, hash, meta) = craft_db::library::decode(&std::fs::read(&tt).unwrap()).unwrap();
    let gone = lib.masters.pop().unwrap().name;
    let top = u32::try_from(lib.masters.len()).unwrap();
    for f in &mut lib.footprints {
        f.members.retain(|m| m.raw() < top);
    }
    for f in &mut lib.families {
        f.members.retain(|m| m.raw() < top);
    }
    // A class that only that cell was in goes too; it is the last one.
    while lib.footprints.last().is_some_and(|f| f.members.is_empty()) {
        lib.footprints.pop();
    }
    while lib.families.last().is_some_and(|f| f.members.is_empty()) {
        lib.families.pop();
    }
    let small = dir.path().join("small.sclib");
    std::fs::write(
        &small,
        craft_db::library::encode(&lib, hash, &meta).unwrap(),
    )
    .unwrap();
    let small = small.display().to_string();
    let params = json!({
        "corner": "tt", "sclib": [tt],
        "corners": [{ "name": "small", "sclib": [small] }],
    });
    let out = run(&reg, "lib.load", &mut c, params).unwrap();
    assert_eq!(out["corners"][0]["missing"], 1, "{out}");
    let events = c.env.events.take_sorted();
    let text = format!("{events:?}");
    assert!(text.contains("DB0210"), "{text}");
    assert!(text.contains(&gone), "{text}");
    assert!(text.contains("small"), "{text}");
    let d = c.db.snapshot().design.clone();
    let id = d.libs.as_ref().unwrap().cell(&gone).unwrap();
    assert_eq!(d.corners[1].map[id.index()], None);
}

#[test]
fn input_digests_cover_the_files_of_every_corner() {
    let dir = tempfile::tempdir().unwrap();
    let (reg, _, p) = libs(dir.path());
    let step = |corners: bool| {
        let params = if corners {
            toml::Value::try_from(load_params(&p)).unwrap()
        } else {
            toml::Value::try_from(json!({"corner": "tt", "sclib": [p[0]]})).unwrap()
        };
        format!("[[step]]\npath = \"load\"\ncommand = \"lib.load\"\nparams = {params}\n")
    };
    let hashes = |text: &str| {
        let flow = sc_app::flow::Flow::parse(text, "f.toml", &reg).unwrap();
        let res = sc_app::resolve::resolve(&reg, &flow, &[]).unwrap();
        sc_app::config::step_hashes(&reg, &flow, &res, &[0]).unwrap()
    };
    let one = hashes(&step(false));
    let three = hashes(&step(true));
    let entries = |h: &sc_app::config::StepHashes| h.inputs[0].clone().unwrap();
    // One corner: the one entry it always had.
    let one_entries = entries(&one);
    assert_eq!(
        one_entries.as_object().unwrap().keys().collect::<Vec<_>>(),
        ["step.sclib"]
    );
    // Three corners: one digest per file, keyed by the field path.
    let e = entries(&three);
    assert_eq!(e["step.sclib"].as_array().unwrap().len(), 1);
    let nested = e["step.corners[].sclib"].as_array().unwrap();
    assert_eq!(nested.len(), 2);
    assert!(nested.iter().all(|d| d.is_string() || d.is_array()));
    assert_ne!(one.hashes[0], three.hashes[0]);
    // Another file for the last corner changes the hash of the step.
    let mut other = p.clone();
    other[2] = p[1].clone();
    let params = toml::Value::try_from(load_params(&other)).unwrap();
    let text = format!("[[step]]\npath = \"load\"\ncommand = \"lib.load\"\nparams = {params}\n");
    assert_ne!(hashes(&text).hashes[0], three.hashes[0]);
}
