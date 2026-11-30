#![allow(clippy::unwrap_used, reason = "test code")]

use sc_core::geom::{Orient, Point, Rect};
use sc_db::{Db, MasterRef};

use super::tests::{code, design, movable, params, plan, unit};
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
        t.add_inst(&format!("s{k}"), sub, MasterRef::LibCell(cell))
            .unwrap();
    }
    for k in 0..h_count {
        t.add_inst(&format!("h{k}"), top, MasterRef::Module(sub))
            .unwrap();
    }
    let _ = t.commit("sub");
    db
}

fn flat_plan(db: &Db, p: &InitParams) -> Result<Plan, sc_api::diag::Diagnostic> {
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
fn a_shared_module_is_flp0044_and_names_the_instance() {
    let db = hierarchical(3, 2);
    let (c, m) = code(flat_plan(&db, &params()));
    assert_eq!(c, "FLP0044");
    assert_eq!(
        m,
        "instance h1 is a second instance of module sub (1 in all); run the `uniquify` stage of `synthesize` before a trial floorplan"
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
    let sub = sc_core::id::ModuleId::new(t.design().modules.len() - 1);
    t.add_inst("b", sub, MasterRef::LibCell(blk)).unwrap();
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
        sc_db::library::LayerKind::Routing,
        Some(sc_db::library::Direction::Vertical),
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
