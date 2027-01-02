//! `finish.fillers` and the row checks of `place.check` on hand-written placed DEFs of sky130:
//! a cell off the site grid, hard and soft blockages, a second fill, duplicate row names, a tap
//! behind a blockage, the codes with their message details, and the same output at 1 and 8
//! threads. Two rows of 60 sites (460 DBU) at y 0 (`N`) and 2720 (`FS`).
#![allow(
    clippy::unwrap_used,
    clippy::many_single_char_names,
    reason = "test code; tables and coordinates"
)]

use std::fmt::Write as _;

use craft_api::diag::Diagnostic;
use serde_json::{Value, json};

use crate::timing_driven::{new_ctx, run, sclib, standard};

const SITE: i32 = 460;
const FILLERS: [&str; 4] = [
    "sky130_fd_sc_hd__fill_1",
    "sky130_fd_sc_hd__fill_2",
    "sky130_fd_sc_hd__fill_4",
    "sky130_fd_sc_hd__fill_8",
];

/// The DEF text: two rows (`row_names` names them), the components and the blockages.
fn def_text(row_names: [&str; 2], comps: &[&str], blockages: &[&str]) -> String {
    let mut s = String::from(
        "VERSION 5.8 ;\nDIVIDERCHAR \"/\" ;\nBUSBITCHARS \"[]\" ;\nDESIGN top ;\nUNITS DISTANCE MICRONS 1000 ;\nDIEAREA ( 0 0 ) ( 27600 5440 ) ;\n",
    );
    let _ = writeln!(
        s,
        "ROW {} unithd 0 0 N DO 60 BY 1 STEP 460 0 ;",
        row_names[0]
    );
    let _ = writeln!(
        s,
        "ROW {} unithd 0 2720 FS DO 60 BY 1 STEP 460 0 ;",
        row_names[1]
    );
    let _ = writeln!(s, "COMPONENTS {} ;", comps.len());
    for c in comps {
        let _ = writeln!(s, " - {c} ;");
    }
    s.push_str("END COMPONENTS\n");
    if !blockages.is_empty() {
        let _ = writeln!(s, "BLOCKAGES {} ;", blockages.len());
        for b in blockages {
            let _ = writeln!(s, " - PLACEMENT {b} ;");
        }
        s.push_str("END BLOCKAGES\n");
    }
    s.push_str("END DESIGN\n");
    s
}

/// A context with the library loaded and the DEF read.
fn loaded(def: &str) -> (sc_app::Registry, craft_kernel::Ctx, tempfile::TempDir) {
    let reg = standard();
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [sclib(&reg)]}),
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.def");
    std::fs::write(&path, def).unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": path.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    (reg, ctx, dir)
}

fn diags(ctx: &mut craft_kernel::Ctx) -> Vec<(String, String)> {
    let (d, _) = ctx.env.events.take_sorted();
    d.into_iter()
        .map(|(_, _, d)| (d.code().as_str().to_owned(), d.message))
        .collect()
}

fn fill(
    reg: &sc_app::Registry,
    ctx: &mut craft_kernel::Ctx,
    masters: &[&str],
) -> Result<Value, Diagnostic> {
    run(
        reg,
        "finish.fillers",
        ctx,
        json!({"filler_masters": masters}),
    )
}

fn check(
    reg: &sc_app::Registry,
    ctx: &mut craft_kernel::Ctx,
    extra: &Value,
) -> Result<Value, Diagnostic> {
    let mut p = json!({"require": "report"});
    p.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    run(reg, "place.check", ctx, p)
}

/// The instances of the design as (name, master, x, y), sorted.
fn cells(ctx: &craft_kernel::Ctx) -> Vec<(String, String, i32, i32)> {
    let snap = ctx.db.snapshot();
    let d = &snap.design;
    let libs = d.libs.as_deref().unwrap();
    let mut v = Vec::new();
    for i in 0..d.insts.len() {
        if !d.insts.is_alive(craft_core::id::InstId::new(i)) {
            continue;
        }
        let craft_db::MasterRef::LibCell(c) = *d.insts.master.get(i) else {
            continue;
        };
        v.push((
            d.inst_name(i).to_string(),
            libs.master(c).name.clone(),
            *d.insts.x.get(i),
            *d.insts.y.get(i),
        ));
    }
    v.sort();
    v
}

fn width(ctx: &craft_kernel::Ctx, master: &str) -> i32 {
    let snap = ctx.db.snapshot();
    let libs = snap.design.libs.as_deref().unwrap();
    libs.master(libs.cell(master).unwrap()).size.x
}

#[test]
fn a_cell_off_the_site_grid_leaves_no_gap_and_no_filler_off_the_grid() {
    // buf_1 fixed 130 DBU off the grid, as a macro of a width that is no whole number of sites.
    let def = def_text(
        ["row0", "row1"],
        &["m0 sky130_fd_sc_hd__buf_1 + FIXED ( 4130 0 ) N"],
        &[],
    );
    let (reg, mut ctx, _dir) = loaded(&def);
    fill(&reg, &mut ctx, &FILLERS).unwrap();
    let d = diags(&mut ctx);
    assert!(d.iter().all(|(c, _)| c != "PLC1003"), "{d:?}");
    let out = check(&reg, &mut ctx, &json!({"require_filled": true})).unwrap();
    assert_eq!(
        (out["row_gaps"].as_u64(), out["row_double"].as_u64()),
        (Some(0), Some(0))
    );
    let d = diags(&mut ctx);
    assert!(
        d.iter().all(|(c, _)| c != "PLC0108" && c != "PLC0109"),
        "{d:?}"
    );
    let w = width(&ctx, "sky130_fd_sc_hd__buf_1");
    // The cell touches sites 8 (from 3680) to the one that holds its right edge.
    let first = 4130 / SITE * SITE;
    let last = (4130 + w + SITE - 1) / SITE * SITE;
    let mut near = 0;
    for (n, m, x, y) in cells(&ctx) {
        if n.starts_with("FILL_") {
            assert_eq!(x % SITE, 0, "{n} at {x} is off the grid");
            if y == 0 {
                assert!(x + width(&ctx, &m) <= first || x >= last, "{n} at {x}");
                near += i32::from(x + width(&ctx, &m) == first || x == last);
            }
        }
    }
    assert_eq!(near, 2, "fillers meet the cell on both sides");
}

#[test]
fn a_hard_blockage_is_not_filled_and_a_soft_one_is() {
    let def = def_text(
        ["row0", "row1"],
        &[],
        &[
            "RECT ( 9200 0 ) ( 13800 2720 )",
            "+ SOFT RECT ( 18400 0 ) ( 20240 2720 )",
        ],
    );
    let (reg, mut ctx, _dir) = loaded(&def);
    fill(&reg, &mut ctx, &FILLERS).unwrap();
    let all = cells(&ctx);
    for (n, m, x, y) in &all {
        if *y == 0 {
            let w = width(&ctx, m);
            assert!(
                *x + w <= 9200 || *x >= 13800,
                "{n} at {x} is under the hard blockage"
            );
        }
    }
    assert!(
        all.iter().any(|(_, m, x, y)| *y == 0
            && *x < 20240
            && *x + width(&ctx, m) > 18400
            && m.contains("fill")),
        "the soft blockage is filled"
    );
    // The blocked sites are no gap for the check.
    let out = check(&reg, &mut ctx, &json!({"require_filled": true})).unwrap();
    assert_eq!(out["row_gaps"].as_u64(), Some(0));
}

#[test]
fn a_second_fill_goes_on_after_the_highest_name_and_closes_the_new_gaps() {
    let def = def_text(["row0", "row1"], &[], &[]);
    let (reg, mut ctx, _dir) = loaded(&def);
    // 60 sites by fill_8 leave 4 sites, a warning with the first locations.
    let first = fill(&reg, &mut ctx, &["sky130_fd_sc_hd__fill_8"]).unwrap();
    assert_eq!(first["gaps_left"].as_u64(), Some(2));
    let d = diags(&mut ctx);
    let (_, msg) = d.iter().find(|(c, _)| c == "PLC1003").unwrap();
    assert!(msg.starts_with("8 sites in 2 gaps are narrower than the smallest master and stay empty; first: row row0 x 25760..27600"), "{msg}");
    let second = fill(&reg, &mut ctx, &FILLERS).unwrap();
    assert_eq!(second["sites_filled"].as_u64(), Some(8));
    assert_eq!(second["gaps_left"].as_u64(), Some(0));
    let names: Vec<String> = cells(&ctx).into_iter().map(|c| c.0).collect();
    let mut idx: Vec<u32> = names
        .iter()
        .filter_map(|n| n.strip_prefix("FILL_row0_"))
        .map(|k| k.parse().unwrap())
        .collect();
    idx.sort_unstable();
    assert_eq!(
        idx,
        (0..u32::try_from(idx.len()).unwrap()).collect::<Vec<_>>()
    );
    assert!(idx.len() > 7, "{idx:?}");
    check(&reg, &mut ctx, &json!({"require_filled": true})).unwrap();
    let d = diags(&mut ctx);
    assert!(d.iter().all(|(c, _)| c != "PLC0108"), "{d:?}");
    // A third run finds nothing to do.
    let third = fill(&reg, &mut ctx, &FILLERS).unwrap();
    assert_eq!(third["sites_filled"].as_u64(), Some(0));
}

#[test]
fn two_rows_of_one_name_are_plc1004_with_the_name() {
    // The DEF reader refuses two rows of a name, so the second row is added to the design.
    let def = def_text(["same", "other"], &[], &[]);
    let (reg, mut ctx, _dir) = loaded(&def);
    let mut t = ctx.db.begin();
    t.add_row(
        "same",
        "unithd",
        craft_core::geom::Point { x: 0, y: 5440 },
        craft_core::geom::Orient::N,
        60,
        craft_core::geom::Point { x: 460, y: 0 },
    );
    let _ = t.commit("second row of the name");
    let e = fill(&reg, &mut ctx, &FILLERS).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC1004");
    assert_eq!(
        e.message,
        "two rows are named `same`, so their instances would get the same names"
    );
}

#[test]
fn a_row_covered_twice_is_plc0109_with_the_sites() {
    let def = def_text(
        ["row0", "row1"],
        &[
            "b0 sky130_fd_sc_hd__buf_1 + PLACED ( 460 0 ) N",
            "b1 sky130_fd_sc_hd__buf_1 + PLACED ( 460 0 ) N",
        ],
        &[],
    );
    let (reg, mut ctx, _dir) = loaded(&def);
    let w = width(&ctx, "sky130_fd_sc_hd__buf_1");
    let out = check(&reg, &mut ctx, &json!({"require_filled": true})).unwrap();
    let sites = u64::try_from(w / SITE).unwrap();
    assert_eq!(out["row_double"].as_u64(), Some(sites));
    let d = diags(&mut ctx);
    let (_, msg) = d.iter().find(|(c, _)| c == "PLC0109").unwrap();
    assert_eq!(
        msg,
        &format!(
            "{sites} row sites are covered more than once; first: row row0 x 460..{}",
            460 + w
        )
    );
}

/// Row 0 with a tap at the left end, a blockage at x 9200 and an inverter at 11960 (about 12 um
/// from the tap).
fn tap_def(blocked: bool) -> String {
    let b: &[&str] = if blocked {
        &["RECT ( 9200 0 ) ( 9660 2720 )"]
    } else {
        &[]
    };
    def_text(
        ["row0", "row1"],
        &[
            "t0 sky130_fd_sc_hd__tapvpwrvgnd_1 + FIXED ( 0 0 ) N",
            "i0 sky130_fd_sc_hd__inv_1 + PLACED ( 11960 0 ) N",
        ],
        b,
    )
}

#[test]
fn a_tap_behind_a_hard_blockage_does_not_serve_a_cell() {
    let (reg, mut ctx, _dir) = loaded(&tap_def(false));
    let p = json!({"require": "legal", "tap_distance_um": 25.0});
    run(&reg, "place.check", &mut ctx, p.clone()).unwrap();
    let d = diags(&mut ctx);
    assert!(d.iter().all(|(c, _)| c != "PLC0110"), "{d:?}");

    let (reg, mut ctx, _dir) = loaded(&tap_def(true));
    let out = run(&reg, "place.check", &mut ctx, p).unwrap();
    assert_eq!(out["tap_far"].as_u64(), Some(1));
    let d = diags(&mut ctx);
    let (_, msg) = d.iter().find(|(c, _)| c == "PLC0110").unwrap();
    assert_eq!(
        msg,
        "1 standard cells have no well tap cell within 25 um; first: i0"
    );
}

#[test]
fn the_tap_check_follows_require_report() {
    let (reg, mut ctx, _dir) = loaded(&tap_def(true));
    let out = check(&reg, &mut ctx, &json!({"tap_distance_um": 25.0})).unwrap();
    assert_eq!(out["tap_far"].as_u64(), Some(1));
    let d = diags(&mut ctx);
    assert!(d.iter().all(|(c, _)| c != "PLC0110"), "{d:?}");
    let (_, msg) = d.iter().find(|(c, _)| c == "PLC0107").unwrap();
    assert!(msg.contains("tap_far 1"), "{msg}");
}

#[test]
fn taps_without_a_distance_are_a_note_and_a_bad_distance_names_itself() {
    let (reg, mut ctx, _dir) = loaded(&tap_def(false));
    check(&reg, &mut ctx, &json!({})).unwrap();
    let d = diags(&mut ctx);
    let (_, msg) = d.iter().find(|(c, _)| c == "PLC0112").unwrap();
    assert_eq!(
        msg,
        "no tap distance is recorded and `tap_distance_um` is not given: the tap distance is not checked"
    );
    let e = check(&reg, &mut ctx, &json!({"tap_distance_um": -1.0})).unwrap_err();
    assert_eq!(e.code().as_str(), "PLC0111");
    assert_eq!(e.message, "`tap_distance_um` is not a positive length");
}

#[test]
fn the_fill_and_the_checks_are_the_same_at_one_and_eight_threads() {
    let def = def_text(
        ["row0", "row1"],
        &[
            "t0 sky130_fd_sc_hd__tapvpwrvgnd_1 + FIXED ( 0 0 ) N",
            "m0 sky130_fd_sc_hd__buf_1 + FIXED ( 4130 0 ) N",
            "i0 sky130_fd_sc_hd__inv_1 + PLACED ( 11960 2720 ) FS",
        ],
        &["RECT ( 9200 0 ) ( 13800 2720 )"],
    );
    let one = |threads: usize| {
        craft_kernel::run_at(threads, || {
            let (reg, mut ctx, _dir) = loaded(&def);
            let out = fill(&reg, &mut ctx, &FILLERS).unwrap();
            let chk = check(
                &reg,
                &mut ctx,
                &json!({"require_filled": true, "tap_distance_um": 25.0}),
            )
            .unwrap();
            (
                out.to_string(),
                chk["row_gaps"].clone(),
                chk["tap_far"].clone(),
                diags(&mut ctx),
                cells(&ctx),
            )
        })
        .unwrap()
    };
    let (a, b) = (one(1), one(8));
    assert_eq!(a, b);
    assert!(a.4.len() > 10, "{}", a.4.len());
}

/// The sky130 library with two extra `CLASS CORE` masters of the site `unithd`: `ttap`, whose
/// pins are power and ground only, and `tsig`, which also has a signal pin.
fn sclib_with_core_taps(reg: &sc_app::Registry, dir: &std::path::Path) -> String {
    let hd = craft_testdata::sky130_hd();
    let mut cells: Vec<String> = std::fs::read_dir(hd.join("cells"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "lef"))
        .map(|p| p.display().to_string())
        .collect();
    cells.sort();
    for (name, signal) in [("ttap", false), ("tsig", true)] {
        let lef = dir.join(format!("{name}.lef"));
        let a = if signal {
            "  PIN A\n    DIRECTION INPUT ;\n    USE SIGNAL ;\n    PORT\n      LAYER met1 ;\n        RECT 0.1 1 0.2 1.1 ;\n    END\n  END A\n"
        } else {
            ""
        };
        std::fs::write(
            &lef,
            format!(
                "VERSION 5.8 ;\nMACRO {name}\n  CLASS CORE ;\n  ORIGIN 0 0 ;\n  SIZE 0.46 BY 2.72 ;\n  \
                 SYMMETRY X Y ;\n  SITE unithd ;\n  PIN VGND\n    DIRECTION INOUT ;\n    USE GROUND ;\n    \
                 PORT\n      LAYER met1 ;\n        RECT 0 -0.24 0.46 0.24 ;\n    END\n  END VGND\n  \
                 PIN VPWR\n    DIRECTION INOUT ;\n    USE POWER ;\n    PORT\n      LAYER met1 ;\n        \
                 RECT 0 2.48 0.46 2.96 ;\n    END\n  END VPWR\n{a}END {name}\nEND LIBRARY\n"
            ),
        )
        .unwrap();
        cells.push(lef.display().to_string());
    }
    let out = dir.join("core_taps.sclib").display().to_string();
    run(
        reg,
        "lib.build",
        &mut new_ctx(),
        json!({
            "liberty": hd.join("sky130_fd_sc_hd__tt_025C_1v80.lib"),
            "tech_lef": hd.join("sky130_fd_sc_hd__nom.tlef"),
            "cell_lefs": cells,
            "out": out,
        }),
    )
    .unwrap();
    out
}

#[test]
fn a_core_class_tap_master_is_a_tap_to_place_check_and_one_with_a_signal_pin_is_refused() {
    let reg = standard();
    let dir = tempfile::tempdir().unwrap();
    let lib = sclib_with_core_taps(&reg, dir.path());
    let mut ctx = new_ctx();
    run(
        &reg,
        "lib.load",
        &mut ctx,
        json!({"corner": "tt", "sclib": [lib]}),
    )
    .unwrap();
    let def = dir.path().join("t.def");
    std::fs::write(
        &def,
        def_text(
            ["row0", "row1"],
            &["i0 sky130_fd_sc_hd__inv_1 + PLACED ( 11960 0 ) N"],
            &[],
        ),
    )
    .unwrap();
    run(
        &reg,
        "io.read_placed_def",
        &mut ctx,
        json!({"def": def.display().to_string()}),
    )
    .unwrap();
    let _ = ctx.env.events.take_sorted();
    // A CORE master with a signal pin is no tap.
    let e = run(
        &reg,
        "floorplan.tapcells",
        &mut ctx,
        json!({"tap_master": "tsig", "distance_um": 25.0}),
    )
    .unwrap_err();
    assert_eq!(e.code().as_str(), "FLP0032");
    assert!(
        e.message.contains("`tsig`") && e.message.contains("signal pin"),
        "{}",
        e.message
    );
    // One with power and ground pins is, with the note, and `place.check` counts it.
    let out = run(
        &reg,
        "floorplan.tapcells",
        &mut ctx,
        json!({"tap_master": "ttap", "distance_um": 25.0}),
    )
    .unwrap();
    assert!(out["taps"].as_u64().unwrap() > 0);
    let d = diags(&mut ctx);
    let (_, msg) = d.iter().find(|(c, _)| c == "FLP0168").unwrap();
    assert!(msg.contains("`ttap` is of class CORE"), "{msg}");
    let out = run(&reg, "place.check", &mut ctx, json!({"require": "legal"})).unwrap();
    assert_eq!(out["tap_far"].as_u64(), Some(0));
    let d = diags(&mut ctx);
    assert!(d.iter().all(|(c, _)| c != "PLC0110"), "{d:?}");
}
