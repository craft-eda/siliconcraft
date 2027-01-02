#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::{Orient, Point, Rect};
use craft_db::{Db, MasterRef};

use super::tests::{code, design, design_with, master, movable, params, plan, unit};
use super::{InitParams, Plan, init_flat};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// `design(unit(), "c4", 2, 3)` with `h_count` instances `h<k>` of module `sub` in the top
/// module, and `sub_cells` cells `c4` in `sub`.
fn hierarchical(sub_cells: usize, h_count: usize) -> Db {
    let mut db = design(unit(), "c4", 2, 3);
    let mut t = db.begin();
    let cell = t.design().libs.as_ref().unwrap().cell("c4").unwrap();
    let sub = t.add_module("sub");
    let top = t.design().top.unwrap();
    for k in 0..sub_cells {
        t.add_inst(
            craft_db::ROOT_SCOPE,
            &format!("s{k}"),
            sub,
            MasterRef::LibCell(cell),
        )
        .unwrap();
    }
    for k in 0..h_count {
        t.add_inst(
            craft_db::ROOT_SCOPE,
            &format!("h{k}"),
            top,
            MasterRef::Module(sub),
        )
        .unwrap();
    }
    let _ = t.commit("sub");
    db
}

fn flat_plan(db: &Db, p: &InitParams) -> Result<Plan, craft_api::diag::Diagnostic> {
    init_flat(&db.snapshot(), p)
}

#[test]
fn the_flat_view_sums_the_cells_of_every_module() {
    // 2 cells in the top module and 3 in `sub`, each 40 by 10 DBU: 5 * 400 = 2000 square DBU.
    // `init` refuses the same design (FLP0006); the flat view plans it.
    let db = hierarchical(3, 1);
    assert_eq!(code(plan(&db, &params())).0, "FLP0006");
    let epoch = db.snapshot().epoch;
    let plan = flat_plan(&db, &params()).unwrap();
    assert_eq!(plan.cell_area_dbu2, 2000);
    // 4000 square DBU of core at aspect ratio 2: width sqrt(2000) = 44.7, 5 sites; height
    // 89.4, 9 rows.
    assert_eq!(
        plan.core,
        Rect {
            lo: p(0, 0),
            hi: p(50, 90)
        }
    );
    assert_eq!(plan.io.len(), 3, "the ports of the top module only");
    assert_eq!(db.snapshot().epoch, epoch, "the plan changes nothing");
}

#[test]
fn the_flat_view_equals_init_on_a_flat_design() {
    let db = design(unit(), "c4", 4, 5);
    let a = plan(&db, &params()).unwrap();
    let b = flat_plan(&db, &params()).unwrap();
    assert_eq!((a.die, a.core), (b.die, b.core));
    assert_eq!(a.rows, b.rows);
    assert_eq!(a.io, b.io);
    assert_eq!(a.cell_area_dbu2, b.cell_area_dbu2);
}

#[test]
fn a_shared_module_is_db0225_and_names_the_instance() {
    let db = hierarchical(3, 2);
    let (c, m) = code(flat_plan(&db, &params()));
    assert_eq!(c, "DB0225");
    assert_eq!(
        m,
        "module `sub` is instantiated more than once (1 more, such as `h1`); run `design.flatten`, or `synthesize -from uniquify -to uniquify`, first"
    );
}

#[test]
fn the_flat_view_ignores_an_existing_floorplan() {
    let mut db = design(unit(), "c4", 4, 2);
    let mut t = db.begin();
    t.add_row("r", "unit", p(0, 0), Orient::N, 1, p(10, 0));
    let _ = t.commit("row");
    assert_eq!(code(plan(&db, &params())).0, "FLP0004");
    assert!(flat_plan(&db, &params()).is_ok());
}

#[test]
fn a_block_in_a_submodule_needs_the_macro_mode() {
    let mut db = hierarchical(0, 1);
    let mut t = db.begin();
    let blk = t.design().libs.as_ref().unwrap().cell("blk").unwrap();
    let sub = craft_core::id::ModuleId::new(t.design().modules.len() - 1);
    t.add_inst(craft_db::ROOT_SCOPE, "b", sub, MasterRef::LibCell(blk))
        .unwrap();
    let _ = t.commit("blk");
    assert_eq!(code(flat_plan(&db, &params())).0, "FLP0005");
    let plan = flat_plan(&db, &movable()).unwrap();
    assert_eq!((plan.macro_count, plan.macro_area_dbu2), (1, 10_000));
}

#[test]
fn the_plan_becomes_an_overlay_without_positions() {
    let db = design(unit(), "c4", 4, 3);
    let plan = flat_plan(&db, &params()).unwrap();
    let ov = plan.overlay(4, 7);
    assert_eq!((ov.die(), ov.core()), (plan.die, plan.core));
    assert_eq!(ov.rows().len(), plan.rows.len());
    assert_eq!(ov.rows()[1].name, plan.rows[1].name);
    assert_eq!(ov.rows()[1].orient, Orient::FS);
    assert_eq!(ov.io().len(), 3);
    for (pin, io) in ov.io().iter().zip(&plan.io) {
        assert_eq!((pin.port, pin.at, pin.orient), (io.port, io.at, io.orient));
        assert_eq!(pin.shape, io.shape);
    }
    assert_eq!((ov.slots(), ov.generation()), (4, 7));
    assert_eq!(ov.placed(), 0);
}

#[test]
fn a_trial_plan_has_the_tracks_of_the_pin_layers_and_no_track_note() {
    // Rules given or not, a trial takes the LEF rule of the pin layers only, without FLP0045.
    let mut lib = super::tests::library(unit(), Vec::new());
    lib.layers.push(super::tests::layer(
        "met3",
        craft_db::library::LayerKind::Routing,
        Some(craft_db::library::Direction::Vertical),
        10,
    ));
    let db = super::tests::design_on(lib, 4, 3);
    let plan = flat_plan(
        &db,
        &InitParams {
            die_um: None,
            core_um: None,
            tracks: None,
            ..params()
        },
    )
    .unwrap();
    let layers: Vec<u32> = plan.tracks.iter().map(|t| t.layer.raw()).collect();
    assert_eq!(layers, [0, 0, 1, 1]);
    assert!(plan.notes.iter().all(|n| n.code().as_str() != "FLP0045"));
}

#[test]
fn pad_limited_design_grows_trial_die_to_hold_all_ports() {
    // 1 cell (40 by 10 = 400 sq DBU) and 2000 ports: at utilisation 0.5 and aspect ratio 2.0,
    // the cell-area die (20 by 40) holds far fewer than 2000 pins. `init` still refuses with
    // PIN0004; `init_flat` grows the die preserving aspect_ratio until all 2000 ports fit.
    let db = design(unit(), "c4", 1, 2000);
    let mut p = params();
    p.pins.min_spacing_tracks = Some(2);
    p.pins.corner_keepout_um = Some(0.05);
    assert_eq!(code(plan(&db, &p)).0, "PIN0004");
    let got = flat_plan(&db, &p).unwrap();
    assert_eq!(got.io.len(), 2000);
    assert_eq!(got.die, got.core, "margin is 0");
    let w = f64::from(got.core.hi.x - got.core.lo.x);
    let h = f64::from(got.core.hi.y - got.core.lo.y);
    assert!(
        (h / w - 2.0).abs() < 0.05,
        "keeps aspect ratio near 2.0: {w} by {h}"
    );
    // Shrinking by one site and its proportional rows leaves fewer than 2000 slots.
    let smaller = Rect {
        lo: got.die.lo,
        hi: Point {
            x: got.die.hi.x - 10,
            y: got.die.hi.y - 20,
        },
    };
    let tr =
        super::tracks::pin_layer_defaults(db.snapshot().design.libs.as_deref().unwrap(), &p.pins);
    let (planned, _) = super::tracks::plan(
        db.snapshot().design.libs.as_deref().unwrap(),
        smaller,
        &tr.rules,
    );
    let rules = sc_pins::resolve(
        &sc_pins::PinTech::of(db.snapshot().design.libs.as_deref().unwrap()),
        &p.pins,
        &|l, d| super::tracks::of_layer(&planned, l, d),
    )
    .unwrap();
    assert!(
        rules.grid(smaller).len() < 2000,
        "die should be near-minimal"
    );
}

#[test]
fn pad_limited_trial_recovers_from_tiny_die_shorter_than_layer_offset() {
    let mut lib = super::tests::library(unit(), Vec::new());
    lib.layers[0].offset = p(200, 200);
    lib.layers[1].offset = p(200, 200);
    let db = super::tests::design_on(lib, 1, 40);
    let mut pr = params();
    pr.tracks = None;
    let got = flat_plan(&db, &pr).unwrap();
    assert_eq!(got.io.len(), 40);
    assert!(got.die.width() >= 200 && got.die.height() >= 200);
}

#[test]
fn bad_pin_layer_pitch_still_fails_pin0007_without_growing() {
    let mut lib = super::tests::library(unit(), Vec::new());
    lib.layers[0].pitch = p(0, 10);
    let db = super::tests::design_on(lib, 1, 100);
    let mut pr = params();
    pr.tracks = None;
    let (c, m) = code(flat_plan(&db, &pr));
    assert_eq!(c, "PIN0007");
    assert!(
        m.contains("met1") && m.contains("has no vertical tracks"),
        "unexpected PIN0007 message: {m}"
    );
}

#[test]
fn oversized_or_unpackable_macros_grow_the_trial_core() {
    // One 300 by 20 block plus one 40 by 10 cell at aspect ratio 1.0: core from area is 120 by
    // 120, which cannot hold the 300-wide macro; `init` refuses FLP0016, `init_flat` widens it.
    let db = design_with(
        unit(),
        vec![master(
            "wide",
            craft_db::library::MasterClass::Block,
            p(300, 20),
        )],
        "wide",
        1,
        0,
    );
    let mut pr = movable();
    pr.aspect_ratio = Some(1.0);
    pr.utilisation = Some(0.5);
    assert_eq!(code(plan(&db, &pr)).0, "FLP0016");
    let got = flat_plan(&db, &pr).unwrap();
    assert!(got.core.width() >= 300 && got.core.height() >= 20);

    // Two 100 by 100 blocks at utilisation 0.8: area core is 160 by 160, where two 100 by 100
    // blocks cannot fit together without overlapping. `init_flat` grows to pack both cleanly.
    let mut db2 = design(unit(), "blk", 2, 0);
    {
        let mut t = db2.begin();
        let c4 = t.design().libs.as_ref().unwrap().cell("c4").unwrap();
        let top = t.design().top.unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, "c0", top, MasterRef::LibCell(c4))
            .unwrap();
        let _ = t.commit("cell");
    }
    let mut pr2 = movable();
    pr2.aspect_ratio = Some(1.0);
    pr2.utilisation = Some(0.8);
    let got2 = flat_plan(&db2, &pr2).unwrap();
    assert!(
        got2.core.width() >= 200 || got2.core.height() >= 200,
        "core {:?} must fit two 100x100 blocks",
        got2.core
    );
}

#[test]
fn excessive_ports_in_trial_still_hit_max_rows_flp0012() {
    let db = design(unit(), "c4", 1, 500_000);
    let (c, m) = code(flat_plan(&db, &params()));
    assert_eq!(c, "FLP0012");
    assert!(
        m.contains("rows") && m.contains("100000"),
        "unexpected FLP0012 message: {m}"
    );
}

#[test]
fn zero_ports_with_macro_and_tiny_die_offset_grows_without_pin0007() {
    let mut lib = super::tests::library(
        unit(),
        vec![master(
            "m20",
            craft_db::library::MasterClass::Block,
            p(20, 20),
        )],
    );
    lib.layers[0].offset = p(200, 200);
    lib.layers[1].offset = p(200, 200);
    let db = super::tests::design_of(super::tests::libset_of(lib), "m20", 1, 0);
    let mut pr = movable();
    pr.tracks = None;
    pr.aspect_ratio = Some(1.0);
    pr.utilisation = Some(0.5);
    let got = flat_plan(&db, &pr).unwrap();
    assert_eq!(got.io.len(), 0);
    assert!(got.die.width() >= 200 && got.die.height() >= 200);
}

#[test]
fn search_sites_respects_dbu_max_in_y_when_max_rows_exceeds_dbu_max() {
    // site_h * MAX_ROWS = 5_000_000_000 > i32::MAX. With base_sites = 7_500_000 (750M wide macro)
    // and ports needing ~10_000_000 sites (core 1e9 by 2e9 <= Dbu::MAX, rows = 40_000 <= MAX_ROWS),
    // the second doubling step (9_375_000 + 3_750_000 = 13_125_000) overshoots Dbu::MAX in Y
    // unless max_sites is capped by Dbu::MAX in Y too.
    let tall = vec![super::tests::site_sized(
        "tall",
        craft_db::library::SiteClass::Core,
        100,
        50_000,
    )];
    let mut lib = super::tests::library(
        tall,
        vec![master(
            "wide_base",
            craft_db::library::MasterClass::Block,
            p(750_000_000, 50_000),
        )],
    );
    lib.layers[0].pitch = p(1_000_000_000, 1_000_000_000);
    lib.layers[1].pitch = p(40_000_000, 40_000_000);
    // 100 ports need ~9.8e8 height per side -> ~1.96e9 (aspect 2.0 => ~9_800_000 sites > 9_375_000).
    let db = super::tests::design_of(super::tests::libset_of(lib), "wide_base", 1, 100);
    let mut pr = movable();
    pr.site = Some("tall".into());
    pr.tracks = None;
    pr.aspect_ratio = Some(2.0);
    pr.core_margin_um = Some(0.0);
    pr.pins.min_spacing_tracks = Some(1);
    pr.pins.corner_keepout_um = Some(0.0);
    let got = flat_plan(&db, &pr).unwrap();
    assert_eq!(got.io.len(), 100);
    assert!(got.die.hi.y > 0 && got.rows.len() <= 100_000);
}

#[test]
fn flat_trial_hits_flp0008_when_x_reaches_dbu_max_before_max_rows() {
    let mut lib = super::tests::library(unit(), Vec::new());
    lib.layers[0].pitch = p(500_000_000, 500_000_000);
    lib.layers[1].pitch = p(500_000_000, 500_000_000);
    let db = super::tests::design_on(lib, 1, 100);
    let mut pr = params();
    pr.tracks = None;
    pr.aspect_ratio = Some(0.0001);
    let (c, m) = code(flat_plan(&db, &pr));
    assert_eq!(c, "FLP0008");
    assert!(
        m.contains("coordinate range"),
        "unexpected FLP0008 message: {m}"
    );
}

#[test]
fn blocks_pack_in_accounts_for_cell_area_and_n_fs_row_alternation_with_ports() {
    // Two 40 by 10 Orient::N blocks and one 40 by 10 stdcell at aspect_ratio 0.5, utilisation
    // 0.99: initial grid is 50 by 20, where a 20-tall core holds only one Orient::N row (`y=0`,
    // since `y=10` is `FS`), so `blocks_pack_in` refuses (50, 20) and `init_flat` grows to at
    // least width 80 or height 30 while placing all 4 ports.
    let mut db = design_with(
        unit(),
        vec![master(
            "m40",
            craft_db::library::MasterClass::Block,
            p(40, 10),
        )],
        "m40",
        2,
        4,
    );
    {
        let mut t = db.begin();
        let c4 = t.design().libs.as_ref().unwrap().cell("c4").unwrap();
        let top = t.design().top.unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, "std0", top, MasterRef::LibCell(c4))
            .unwrap();
        let _ = t.commit("std");
    }
    let mk_block = |i| super::Block {
        inst: craft_core::id::InstId::new(i),
        name: format!("b{i}"),
        master: "m40".into(),
        size: p(40, 10),
        estimated: false,
    };
    let blocks = [mk_block(0), mk_block(1)];
    assert!(
        !super::blocks_pack_in(&blocks, 400, (50, 20), (10, 10)),
        "two Orient::N 40x10 blocks must not pack into 50x20 with only one even row"
    );
    assert!(
        !super::blocks_pack_in(&blocks, 400, (80, 10), (10, 10)),
        "80x10 holds two blocks side by side leaving 0 area < 400 cell_area"
    );

    let mut pr = movable();
    pr.aspect_ratio = Some(0.5);
    pr.utilisation = Some(0.99);
    let got = flat_plan(&db, &pr).unwrap();
    assert_eq!(got.io.len(), 4);
    assert!(
        got.core.width() >= 80 || got.core.height() >= 30,
        "core {:?} must pack both N-oriented blocks",
        got.core
    );
    assert!(super::blocks_pack_in(
        &blocks,
        400,
        (got.core.width(), got.core.height()),
        (10, 10),
    ));
}
