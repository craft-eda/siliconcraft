//! `floorplan.tracks` and the tracks of `floorplan.init` on sky130: the tracks of the reference
//! flow on the `serial_link` die, the DEF round trip, replacement per layer, undo, and the checks
//! that leave the design untouched.

#![allow(clippy::unwrap_used, reason = "test code")]

use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

/// The `TRACKS` of the floorplan of `serial_link` that OpenROAD-flow-scripts (commit `d4559fcd`,
/// `nix/orfs.nix`) made on sky130hd with its `make_tracks.tcl`, on the die 0 to 496795 DBU, as
/// its `3_2` DEF writes them.
const REFERENCE: &str = "\
TRACKS X 230 DO 1080 STEP 460 LAYER li1 ;
TRACKS Y 170 DO 1461 STEP 340 LAYER li1 ;
TRACKS X 170 DO 1461 STEP 340 LAYER met1 ;
TRACKS Y 170 DO 1461 STEP 340 LAYER met1 ;
TRACKS X 230 DO 1080 STEP 460 LAYER met2 ;
TRACKS Y 230 DO 1080 STEP 460 LAYER met2 ;
TRACKS X 340 DO 730 STEP 680 LAYER met3 ;
TRACKS Y 340 DO 730 STEP 680 LAYER met3 ;
TRACKS X 460 DO 540 STEP 920 LAYER met4 ;
TRACKS Y 460 DO 540 STEP 920 LAYER met4 ;
TRACKS X 1700 DO 146 STEP 3400 LAYER met5 ;
TRACKS Y 1700 DO 146 STEP 3400 LAYER met5 ;
";

/// The 20-cell sky130 DEF on the `serial_link` die, without its `TRACKS`.
pub(super) fn def_text(die: i32) -> String {
    let base = std::fs::read_to_string(
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/def/sky130_flat.def"),
    )
    .unwrap();
    base.lines()
        .filter(|l| !l.starts_with("TRACKS"))
        .map(|l| {
            if l.starts_with("DIEAREA") {
                format!("DIEAREA ( 0 0 ) ( {die} {die} ) ;\n")
            } else {
                format!("{l}\n")
            }
        })
        .collect()
}

pub(super) fn read(dir: &std::path::Path, text: &str) -> craft_kernel::Ctx {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let def = dir.join("in.def");
    std::fs::write(&def, text).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    ctx
}

fn tracks(ctx: &mut craft_kernel::Ctx, p: Value) -> Result<Value, craft_api::diag::Diagnostic> {
    run(&standard(), "floorplan.tracks", ctx, p)
}

fn track_lines(def: &str) -> String {
    let mut out = String::new();
    for l in def.lines().filter(|l| l.starts_with("TRACKS")) {
        out.push_str(l);
        out.push('\n');
    }
    out
}

fn write_def(ctx: &mut craft_kernel::Ctx, path: &std::path::Path) -> String {
    run(
        &standard(),
        "io.write_def",
        ctx,
        json!({"out": path.display().to_string(), "def_version": "5.8"}),
    )
    .unwrap();
    std::fs::read_to_string(path).unwrap()
}

#[test]
fn the_default_tracks_on_the_serial_link_die_are_those_of_the_reference_flow() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = read(dir.path(), &def_text(496_795));
    let out = tracks(&mut ctx, json!({})).unwrap();
    assert_eq!(out["removed"], 0);
    assert_eq!(out["patterns"].as_array().unwrap().len(), 12);
    assert_eq!(
        out["patterns"][0],
        json!({"layer": "li1", "dir": "X", "start": 230, "count": 1080, "step": 460})
    );
    let (diags, _) = ctx.env.events.take_sorted();
    let codes: Vec<&str> = diags.iter().map(|d| d.2.code().as_str()).collect();
    // The note of the default rule, then the raw capacity of the layers.
    assert_eq!(codes, ["FLP0045", "FLP0160"]);
    // The written DEF has the reference lines, and reading it back keeps them.
    let text = write_def(&mut ctx, &dir.path().join("out.def"));
    assert_eq!(track_lines(&text), REFERENCE);
    let mut again = read(dir.path(), &text);
    let (a, b) = (again.db.snapshot(), ctx.db.snapshot());
    let rows = |d: &craft_db::Design| -> Vec<(u32, craft_db::TrackDir, i32, u32, i32)> {
        let t = &d.tracks;
        (0..t.len())
            .map(|r| {
                (
                    t.layer.get(r).raw(),
                    *t.dir.get(r),
                    *t.start.get(r),
                    *t.count.get(r),
                    *t.step.get(r),
                )
            })
            .collect()
    };
    assert_eq!(rows(&a.design), rows(&b.design));
    let text2 = write_def(&mut again, &dir.path().join("out2.def"));
    assert_eq!(track_lines(&text2), REFERENCE);
}

#[test]
fn the_platform_rules_give_the_same_tracks() {
    // `make_tracks.tcl` of the sky130hd platform, line by line: the LEF pitches and offsets.
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = read(dir.path(), &def_text(496_795));
    let rule = |layer: &str, xo: f64, xp: f64, yo: f64, yp: f64| json!({"layer": layer, "x_offset_um": xo, "x_pitch_um": xp, "y_offset_um": yo, "y_pitch_um": yp});
    tracks(
        &mut ctx,
        json!({"tracks": [
            rule("li1", 0.23, 0.46, 0.17, 0.34),
            rule("met1", 0.17, 0.34, 0.17, 0.34),
            rule("met2", 0.23, 0.46, 0.23, 0.46),
            rule("met3", 0.34, 0.68, 0.34, 0.68),
            rule("met4", 0.46, 0.92, 0.46, 0.92),
            rule("met5", 1.70, 3.40, 1.70, 3.40),
        ]}),
    )
    .unwrap();
    let (diags, _) = ctx.env.events.take_sorted();
    // Only the raw capacity of the layers is noted.
    let codes: Vec<&str> = diags.iter().map(|d| d.2.code().as_str()).collect();
    assert_eq!(codes, ["FLP0160"], "{diags:?}");
    let text = write_def(&mut ctx, &dir.path().join("out.def"));
    assert_eq!(track_lines(&text), REFERENCE);
}

#[test]
fn rules_replace_the_tracks_of_their_layers_only_and_undo_restores_them() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = read(dir.path(), &def_text(496_795));
    tracks(&mut ctx, json!({})).unwrap();
    let before = ctx.db.snapshot();
    let count = |s: &craft_db::Snapshot| {
        let t = &s.design.tracks;
        (0..t.len())
            .filter(|&r| t.is_alive(craft_core::id::TrackId::new(r)))
            .count()
    };
    assert_eq!(count(&before), 12);
    let out = tracks(
        &mut ctx,
        json!({"tracks": [{"layer": "met2", "x_offset_um": 0.23, "x_pitch_um": 0.92, "y_offset_um": 0.23, "y_pitch_um": 0.92}]}),
    )
    .unwrap();
    assert_eq!(out["removed"], 2);
    let text = write_def(&mut ctx, &dir.path().join("out.def"));
    let lines = track_lines(&text);
    assert!(!lines.contains("STEP 460 LAYER met2"), "{lines}");
    assert!(
        lines.contains("TRACKS X 230 DO 540 STEP 920 LAYER met2 ;"),
        "{lines}"
    );
    assert!(
        lines.contains("TRACKS X 340 DO 730 STEP 680 LAYER met3 ;"),
        "{lines}"
    );
    assert_eq!(lines.lines().count(), 12);
    ctx.db.undo().unwrap();
    assert_eq!(count(&ctx.db.snapshot()), 12);
    let text = write_def(&mut ctx, &dir.path().join("undone.def"));
    assert_eq!(track_lines(&text), REFERENCE);
}

#[test]
fn a_failed_check_leaves_the_design() {
    let dir = tempfile::tempdir().unwrap();
    let mut ctx = read(dir.path(), &def_text(496_795));
    let epoch = ctx.db.snapshot().epoch;
    for (p, code) in [
        (json!({"tracks": []}), "FLP0047"),
        (
            json!({"tracks": [{"layer": "via", "x_offset_um": 0.0, "x_pitch_um": 0.46, "y_offset_um": 0.0, "y_pitch_um": 0.46}]}),
            "FLP0046",
        ),
        (
            json!({"tracks": [{"layer": "met2", "x_offset_um": -0.23, "x_pitch_um": 0.46, "y_offset_um": 0.0, "y_pitch_um": 0.46}]}),
            "FLP0047",
        ),
    ] {
        let e = tracks(&mut ctx, p).unwrap_err();
        assert_eq!(e.code().as_str(), code);
        assert_eq!(ctx.db.snapshot().epoch, epoch);
    }
}

#[test]
fn floorplan_init_makes_the_tracks_and_place_congestion_reads_them() {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let v =
        std::path::Path::new(crate::manifest_dir()).join("../sc-io/testdata/verilog/sky130_flat.v");
    run(
        &reg,
        "io.read_verilog",
        &mut ctx,
        json!({"files": [v.display().to_string()]}),
    )
    .unwrap();
    let out = run(
        &reg,
        "floorplan.init",
        &mut ctx,
        json!({"utilisation": 0.5, "aspect_ratio": 1.0, "core_margin_um": 2.0, "site": "unithd",
               "io_layers_horizontal": ["met3"], "io_layers_vertical": ["met2"]}),
    )
    .unwrap();
    assert_eq!(out["track_patterns"], 12);
    run(&reg, "place.global", &mut ctx, json!({"init": "center"})).unwrap();
    let _ = ctx.env.events.take_sorted();
    let out = run(
        &reg,
        "place.congestion",
        &mut ctx,
        json!({"tile_um": 6.9, "min_layer": "met1", "max_layer": "met5"}),
    )
    .unwrap();
    for l in out["layers"].as_array().unwrap() {
        assert_eq!(l["tracks_from"], "design", "{l}");
    }
    let (diags, _) = ctx.env.events.take_sorted();
    assert!(
        diags.iter().all(|d| d.2.code().as_str() != "GRD0014"),
        "{diags:?}"
    );
}
