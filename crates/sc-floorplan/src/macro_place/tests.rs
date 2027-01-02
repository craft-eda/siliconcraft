#![allow(clippy::unwrap_used, reason = "test code")]

use craft_core::geom::{Orient, Point};
use craft_db::library::{Library, Symmetry};
use craft_db::{Db, MasterRef, PlaceStatus};

use super::*;
use crate::init::tests::{design_on, library, unit};

fn p(x: i32, y: i32) -> Point {
    Point { x, y }
}

/// The test library with `blk` (100 by 100 DBU, no symmetry), `blkx` (`SYMMETRY X`), `blkr`
/// (`SYMMETRY X Y R90`) and `tall` (100 by 200, `SYMMETRY R90`), on a manufacturing grid of
/// `grid` DBU.
fn lib(grid: i32) -> Library {
    let base = library(unit(), Vec::new());
    let blk = base.masters.iter().find(|m| m.name == "blk").unwrap();
    let with = |name: &str, s: Symmetry, size: Point| {
        let mut m = blk.clone();
        m.name = name.into();
        m.symmetry = s;
        m.size = size;
        m
    };
    let mut l = library(
        unit(),
        vec![
            with(
                "blkx",
                Symmetry {
                    x: true,
                    ..Symmetry::default()
                },
                p(100, 100),
            ),
            with(
                "blkr",
                Symmetry {
                    x: true,
                    y: true,
                    r90: true,
                },
                p(100, 100),
            ),
            with(
                "tall",
                Symmetry {
                    r90: true,
                    ..Symmetry::default()
                },
                p(100, 200),
            ),
        ],
    );
    l.manufacturing_grid = grid;
    l
}

/// A design on [`lib`] with two cells `u0`, `u1`, rows of the unit site over (0, 0) to
/// (1000, 1000) unless `rows` is false, and the instances `(name, master)`, unplaced.
fn design(grid: i32, rows: bool, macros: &[(&str, &str)]) -> Db {
    let mut db = design_on(lib(grid), 2, 0);
    let snap = db.snapshot();
    let libs = snap.design.libs.clone().unwrap();
    let top = snap.design.top.unwrap();
    let mut t = db.begin();
    if rows {
        for r in 0..100 {
            t.add_row(
                &format!("r{r}"),
                "unit",
                p(0, r * 10),
                Orient::N,
                100,
                p(10, 0),
            );
        }
    }
    for (name, master) in macros {
        let c = libs.cell(master).unwrap();
        t.add_inst(craft_db::ROOT_SCOPE, name, top, MasterRef::LibCell(c))
            .unwrap();
    }
    let _ = t.commit("design");
    db
}

fn at(name: &str, x: i32, y: i32, orient: Orient) -> MacroAt {
    MacroAt {
        name: name.into(),
        at: p(x, y),
        orient,
    }
}

fn err(db: &Db, want: &[MacroAt]) -> (String, String) {
    let e = place_macros(&db.snapshot(), want).unwrap_err();
    (e.code().as_str().to_owned(), e.message)
}

#[test]
fn the_symmetry_gives_the_orientations_it_reaches_from_n() {
    use Orient::{E, FE, FN, FS, FW, N, S, W};
    let s = |x, y, r90| Symmetry { x, y, r90 };
    assert_eq!(allowed_orients(s(false, false, false)), [N]);
    assert_eq!(allowed_orients(s(true, false, false)), [N, FS]);
    assert_eq!(allowed_orients(s(false, true, false)), [N, FN]);
    assert_eq!(allowed_orients(s(true, true, false)), [N, S, FN, FS]);
    assert_eq!(allowed_orients(s(false, false, true)), [N, W, S, E]);
    assert_eq!(
        allowed_orients(s(true, true, true)),
        [N, W, S, E, FN, FW, FS, FE]
    );
    assert_eq!(allowed_orients(s(true, false, true)).len(), 8);
}

#[test]
fn given_macros_are_planned_in_input_order() {
    let db = design(5, true, &[("m0", "blk"), ("m1", "blkr")]);
    let plan = place_macros(
        &db.snapshot(),
        &[at("m1", 500, 0, Orient::FW), at("m0", 0, 0, Orient::N)],
    )
    .unwrap();
    let id = |n: &str| {
        let d = &db.snapshot().design;
        (0..d.insts.len())
            .find(|&i| d.inst_name(i) == n)
            .map(InstId::new)
            .unwrap()
    };
    assert_eq!(
        plan.place,
        [
            (id("m1"), p(500, 0), Orient::FW),
            (id("m0"), p(0, 0), Orient::N)
        ]
    );
    assert_eq!(plan.replaced, 0);
}

#[test]
fn an_unknown_name_is_flp0056_and_a_cell_is_flp0057() {
    let db = design(5, true, &[("m0", "blk")]);
    assert_eq!(
        err(&db, &[at("nope", 0, 0, Orient::N)]),
        (
            "FLP0056".into(),
            "macro `nope` is not an instance of the design".into()
        )
    );
    assert_eq!(
        err(&db, &[at("u0", 0, 0, Orient::N)]),
        (
            "FLP0057".into(),
            "`u0` is an instance of `c4`, which is not a block; only a block instance is a macro"
                .into()
        )
    );
}

#[test]
fn a_macro_given_twice_is_flp0058() {
    let db = design(5, true, &[("m0", "blk")]);
    assert_eq!(
        err(
            &db,
            &[at("m0", 0, 0, Orient::N), at("m0", 500, 500, Orient::N)]
        ),
        ("FLP0058".into(), "macro `m0` is given twice".into())
    );
}

#[test]
fn an_orientation_the_symmetry_does_not_allow_is_flp0059() {
    let db = design(5, true, &[("m0", "blk"), ("m1", "blkx")]);
    assert_eq!(
        err(&db, &[at("m0", 0, 0, Orient::FN)]),
        (
            "FLP0059".into(),
            "macro `m0` of `blk` is given orientation FN; its SYMMETRY is none, which allows N"
                .into()
        )
    );
    assert_eq!(
        err(&db, &[at("m1", 0, 0, Orient::FN)]),
        (
            "FLP0059".into(),
            "macro `m1` of `blkx` is given orientation FN; its SYMMETRY is X, which allows N, FS"
                .into()
        )
    );
    // The orientation it allows passes.
    place_macros(&db.snapshot(), &[at("m1", 0, 0, Orient::FS)]).unwrap();
}

#[test]
fn a_corner_off_the_manufacturing_grid_is_flp0060() {
    let db = design(5, true, &[("m0", "blk")]);
    assert_eq!(
        err(&db, &[at("m0", 12, 0, Orient::N)]),
        (
            "FLP0060".into(),
            "macro `m0` is given the corner (12, 0) DBU, which is not on the manufacturing grid of 5 DBU".into()
        )
    );
    // Without a grid the same corner passes.
    let db = design(0, true, &[("m0", "blk")]);
    place_macros(&db.snapshot(), &[at("m0", 12, 0, Orient::N)]).unwrap();
}

#[test]
fn no_rows_is_flp0061_and_outside_the_core_is_flp0062() {
    let db = design(5, false, &[("m0", "blk")]);
    let (code, _) = err(&db, &[at("m0", 0, 0, Orient::N)]);
    assert_eq!(code, "FLP0061");
    let db = design(5, true, &[("m0", "blk"), ("t", "tall")]);
    assert_eq!(
        err(&db, &[at("m0", 950, 0, Orient::N)]),
        (
            "FLP0062".into(),
            "macro `m0` at (950, 0) to (1050, 100) DBU is not inside the core (0, 0) to (1000, 1000)"
                .into()
        )
    );
    // The orientation turns the outline: `tall` fits at x = 850 standing, not lying.
    place_macros(&db.snapshot(), &[at("t", 850, 0, Orient::N)]).unwrap();
    let (code, msg) = err(&db, &[at("t", 850, 0, Orient::W)]);
    assert_eq!(code, "FLP0062");
    assert!(msg.contains("(850, 0) to (1050, 100)"), "{msg}");
}

#[test]
fn an_outline_outside_the_coordinate_range_is_flp0063() {
    let db = design(0, true, &[("m0", "blk")]);
    assert_eq!(
        err(&db, &[at("m0", i32::MAX - 10, 0, Orient::N)]),
        (
            "FLP0063".into(),
            format!(
                "macro `m0` at ({}, 0) DBU leaves the coordinate range",
                i32::MAX - 10
            )
        )
    );
}

#[test]
fn overlapping_macros_are_flp0064_touching_ones_are_not() {
    let db = design(5, true, &[("m0", "blk"), ("m1", "blk"), ("m2", "blk")]);
    assert_eq!(
        err(
            &db,
            &[at("m1", 50, 50, Orient::N), at("m0", 0, 0, Orient::N)]
        ),
        (
            "FLP0064".into(),
            "macros `m0` and `m1` overlap in (50, 50) to (100, 100) DBU".into()
        )
    );
    place_macros(
        &db.snapshot(),
        &[
            at("m0", 0, 0, Orient::N),
            at("m1", 100, 0, Orient::N),
            at("m2", 0, 100, Orient::N),
        ],
    )
    .unwrap();
}

#[test]
fn a_placed_macro_that_is_not_given_stays_and_counts_for_the_overlap() {
    let mut db = design(5, true, &[("m0", "blk"), ("m1", "blk")]);
    let snap = db.snapshot();
    let d = &snap.design;
    let m0 = (0..d.insts.len())
        .find(|&i| d.inst_name(i) == "m0")
        .map(InstId::new)
        .unwrap();
    drop(snap);
    let mut t = db.begin();
    t.place(m0, p(400, 400), Orient::N, PlaceStatus::Fixed)
        .unwrap();
    let _ = t.commit("placed");
    let (code, msg) = err(&db, &[at("m1", 450, 450, Orient::N)]);
    assert_eq!(code, "FLP0064");
    assert_eq!(
        msg,
        "macros `m0` and `m1` overlap in (450, 450) to (500, 500) DBU"
    );
    // Given again, the placed one moves and counts as replaced.
    let plan = place_macros(
        &db.snapshot(),
        &[at("m0", 0, 0, Orient::N), at("m1", 450, 450, Orient::N)],
    )
    .unwrap();
    assert_eq!(plan.replaced, 1);
}
