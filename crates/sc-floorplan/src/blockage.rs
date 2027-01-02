//! Placement blockages from rectangles in microns.
//!
//! A user rectangle becomes one hard placement blockage, for example to keep cells out of the
//! opening of a channel next to a macro. The rectangle must lie inside the die; nothing is
//! clipped. The step is serial: it is edit-sized, one conversion and one comparison per
//! rectangle.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect};
use craft_core::units::DbuPerMicron;
use craft_db::{BlockageKind, Snapshot};

use crate::codes;

/// The blockages to add for `rects_um`, each `[xlo, ylo, xhi, yhi]` in microns, in the order
/// given, without those that the design already has (same rectangle, placement kind) and
/// without repeats.
///
/// # Errors
/// `FLP0161` for an empty list; `FLP0162` for a value that is not finite or a rectangle that is
/// not a box; `FLP0163` for a rectangle outside the die; `FLP0164` for a value that does not fit
/// the database units; `FLP0165` without a die; `FLP0009` and `FLP0010` without a library set or
/// a top.
pub fn blockages(snap: &Snapshot, rects_um: &[[f64; 4]]) -> Result<Vec<Rect>, Diagnostic> {
    let (d, libs, _) = crate::pdn::context(snap)?;
    if rects_um.is_empty() {
        return Err(Diagnostic::new(
            codes::BLOCKAGE_NONE,
            "`rects_um` is empty; give at least one rectangle",
        ));
    }
    let Some(die) = d.die else {
        return Err(Diagnostic::new(
            codes::BLOCKAGE_NO_DIE,
            "the design has no die; run `floorplan.init` or read a DEF with a `DIEAREA` first",
        ));
    };
    let scale = DbuPerMicron::new(libs.dbu_per_micron())
        .map_err(|e| Diagnostic::new(codes::BLOCKAGE_DBU, format!("the library set: {e}")))?;
    let existing: Vec<Rect> = (0..d.blockages.len())
        .filter(|&b| {
            *d.blockages.alive.get(b) && *d.blockages.kind.get(b) == BlockageKind::Placement
        })
        .map(|b| *d.blockages.rect.get(b))
        .collect();
    let mut out: Vec<Rect> = Vec::new();
    for (i, v) in rects_um.iter().enumerate() {
        if let Some(x) = v.iter().find(|x| !x.is_finite()) {
            return Err(Diagnostic::new(
                codes::BLOCKAGE_RECT,
                format!("`rects_um[{i}]` has the value {x}, which is not finite"),
            ));
        }
        let mut c = [0_i32; 4];
        for (k, x) in v.iter().enumerate() {
            c[k] = scale.to_dbu(*x).map_err(|e| {
                Diagnostic::new(codes::BLOCKAGE_DBU, format!("`rects_um[{i}]`: {e}"))
            })?;
        }
        if c[0] >= c[2] || c[1] >= c[3] {
            return Err(Diagnostic::new(
                codes::BLOCKAGE_RECT,
                format!(
                    "`rects_um[{i}]` is [{}, {}, {}, {}] um, which is not a box: need xlo < xhi and ylo < yhi",
                    v[0], v[1], v[2], v[3]
                ),
            ));
        }
        let r = Rect {
            lo: Point { x: c[0], y: c[1] },
            hi: Point { x: c[2], y: c[3] },
        };
        if r.lo.x < die.lo.x || r.lo.y < die.lo.y || r.hi.x > die.hi.x || r.hi.y > die.hi.y {
            return Err(Diagnostic::new(
                codes::BLOCKAGE_OUTSIDE,
                format!(
                    "`rects_um[{i}]` is [{}, {}, {}, {}] DBU, which is not inside the die [{}, {}, {}, {}] DBU",
                    r.lo.x, r.lo.y, r.hi.x, r.hi.y, die.lo.x, die.lo.y, die.hi.x, die.hi.y
                ),
            ));
        }
        if !existing.contains(&r) && !out.contains(&r) {
            out.push(r);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use craft_db::Db;

    use super::*;
    use crate::init::tests::{design_on, library, unit};

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    /// The design of `design_on` with a die of 1000 by 1000 DBU (1000 DBU per micron: the die
    /// is 1 um by 1 um).
    fn with_die() -> Db {
        let mut db = design_on(library(unit(), Vec::new()), 2, 0);
        let mut t = db.begin();
        t.set_die(Some(r(0, 0, 1000, 1000))).unwrap();
        let _ = t.commit("die");
        db
    }

    fn err(db: &Db, v: &[[f64; 4]]) -> (String, String) {
        let e = blockages(&db.snapshot(), v).unwrap_err();
        (e.code().as_str().to_string(), e.message.clone())
    }

    #[test]
    fn rectangles_become_dbu_boxes_in_order_without_repeats_or_existing() {
        let mut db = with_die();
        let v = [
            [0.1, 0.2, 0.3, 0.4],
            [0.5, 0.5, 1.0, 1.0],
            [0.1, 0.2, 0.3, 0.4],
        ];
        assert_eq!(
            blockages(&db.snapshot(), &v).unwrap(),
            [r(100, 200, 300, 400), r(500, 500, 1000, 1000)]
        );
        let mut t = db.begin();
        t.add_blockage(BlockageKind::Placement, r(100, 200, 300, 400), 0.0, None)
            .unwrap();
        let _ = t.commit("b");
        assert_eq!(
            blockages(&db.snapshot(), &v).unwrap(),
            [r(500, 500, 1000, 1000)]
        );
    }

    #[test]
    fn each_failure_has_its_code_and_names_the_rectangle() {
        let db = with_die();
        assert_eq!(
            err(&db, &[]),
            (
                "FLP0161".into(),
                "`rects_um` is empty; give at least one rectangle".into()
            )
        );
        assert_eq!(
            err(&db, &[[0.1, 0.1, 0.2, 0.2], [0.1, f64::NAN, 0.2, 0.2]]),
            (
                "FLP0162".into(),
                "`rects_um[1]` has the value NaN, which is not finite".into()
            )
        );
        assert_eq!(
            err(&db, &[[0.3, 0.1, 0.3, 0.2]]),
            (
                "FLP0162".into(),
                "`rects_um[0]` is [0.3, 0.1, 0.3, 0.2] um, which is not a box: need xlo < xhi and ylo < yhi".into()
            )
        );
        assert_eq!(err(&db, &[[0.1, 0.4, 0.2, 0.3]]).0, "FLP0162");
        assert_eq!(
            err(&db, &[[0.5, 0.5, 1.001, 0.9]]),
            (
                "FLP0163".into(),
                "`rects_um[0]` is [500, 500, 1001, 900] DBU, which is not inside the die [0, 0, 1000, 1000] DBU".into()
            )
        );
        let (c, m) = err(&db, &[[0.0, 0.0, 1e12, 0.9]]);
        assert_eq!(c, "FLP0164");
        assert!(m.starts_with("`rects_um[0]`: "), "{m}");
        let (c, m) = err(&db, &[[0.0, 0.0, 0.0001, 0.9]]);
        assert_eq!(c, "FLP0164", "{m}");
    }

    #[test]
    fn a_design_without_a_die_is_flp0165() {
        let db = design_on(library(unit(), Vec::new()), 2, 0);
        assert_eq!(err(&db, &[[0.0, 0.0, 0.1, 0.1]]).0, "FLP0165");
    }
}
