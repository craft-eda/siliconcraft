//! Macro halos: a hard placement blockage around each placed macro.
//!
//! A halo keeps standard cells a given distance from the edge of a macro. Once the macros are
//! placed, each is fixed where it is and gets one hard placement blockage: its outline grown by
//! the halo on every side and clipped to the die. The blockage covers the macro too, which the
//! legality check allows for a fixed object; a later legalisation moves the cells out of it and
//! detailed placement keeps them out, as for any hard blockage. The step is serial: it touches
//! each macro once, and a design has few macros next to its cells.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect, place_rect};
use craft_core::id::InstId;
use craft_core::units::DbuPerMicron;
use craft_db::library::MasterClass;
use craft_db::{BlockageKind, MasterRef, PlaceStatus, Snapshot};

use crate::codes;

/// What [`macro_halos`] changes.
#[derive(Debug, Default, PartialEq)]
pub struct HaloPlan {
    /// The placed macros, in instance order.
    pub macros: Vec<InstId>,
    /// The macros that are placed but not fixed; the step fixes them.
    pub fix: Vec<InstId>,
    /// The blockages to add, one per macro in instance order, without those that the design
    /// already has.
    pub blockages: Vec<Rect>,
}

/// The halos of the placed macros (block instances) of the design, `halo_um` microns wide.
///
/// # Errors
/// `FLP0050` for a halo that is not a finite length of 0 or more, or that does not fit the
/// database units; `FLP0051` for a macro that is not placed; `FLP0052` for a macro, or its
/// halo, that does not fit the database units where it is placed; `FLP0009` and `FLP0010` without a
/// library set or a top.
#[allow(
    clippy::many_single_char_names,
    reason = "d, h, m, r and t are the design, halo, master, rectangle and instance table"
)]
pub fn macro_halos(snap: &Snapshot, halo_um: f64) -> Result<HaloPlan, Diagnostic> {
    let (d, libs, _) = crate::pdn::context(snap)?;
    let bad = |m: String| Diagnostic::new(codes::HALO_PARAM, m);
    if !halo_um.is_finite() || halo_um < 0.0 {
        return Err(bad(format!(
            "`halo_um` is {halo_um}; a halo is a finite length of 0 or more"
        )));
    }
    let scale = DbuPerMicron::new(libs.dbu_per_micron())
        .map_err(|e| bad(format!("the library set: {e}")))?;
    let h = i64::from(
        scale
            .to_dbu(halo_um)
            .map_err(|e| bad(format!("`halo_um`: {e}")))?,
    );
    let existing: Vec<Rect> = (0..d.blockages.len())
        .filter(|&b| {
            *d.blockages.alive.get(b) && *d.blockages.kind.get(b) == BlockageKind::Placement
        })
        .map(|b| *d.blockages.rect.get(b))
        .collect();
    let t = &d.insts;
    let mut plan = HaloPlan::default();
    for i in 0..t.len() {
        if !*t.alive.get(i) {
            continue;
        }
        let MasterRef::LibCell(c) = *t.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        if m.class != MasterClass::Block {
            continue;
        }
        let id = InstId::new(i);
        let status = *t.status.get(i);
        if status == PlaceStatus::Unplaced {
            return Err(Diagnostic::new(
                codes::HALO_UNPLACED,
                format!(
                    "macro `{}` is not placed, so it has no halo",
                    d.inst_name(i)
                ),
            ));
        }
        let at = Point {
            x: *t.x.get(i),
            y: *t.y.get(i),
        };
        let name = d.inst_name(i);
        let halo = halo_rect(&name, m.size, *t.orient.get(i), at, h, d.die)?;
        plan.macros.push(id);
        if status != PlaceStatus::Fixed {
            plan.fix.push(id);
        }
        if !existing.contains(&halo) && !plan.blockages.contains(&halo) {
            plan.blockages.push(halo);
        }
    }
    Ok(plan)
}

/// The covers of the placed macros (block instances) for the pin slots
/// ([`sc_pins::Covers`]) of the pin boundary `boundary`: each macro's outline grown by its halo
/// (the smallest hard placement blockage that holds the outline, or the outline without one),
/// with the layers of its obstruction and pin shapes, against the core (the box of the rows)
/// with the narrowest site width and the lowest site height of the rows. The macros are few;
/// the work is the instances and blockages of the design once.
#[must_use]
pub fn pin_covers(
    d: &craft_db::Design,
    libs: &craft_db::LibSet,
    boundary: Rect,
) -> sc_pins::Covers {
    let rows = crate::pdn::build::rows(d, libs);
    let core = rows
        .iter()
        .map(|r| r.0)
        .reduce(|a, b| a.union(&b))
        .and_then(|rect| {
            let sites = libs.sites();
            let w = rows
                .iter()
                .filter_map(|r| sites.get(r.2))
                .map(|s| i64::from(s.size.x))
                .min()?;
            let h = rows
                .iter()
                .filter_map(|r| sites.get(r.2))
                .map(|s| i64::from(s.size.y))
                .min()?;
            Some(sc_pins::Core {
                rect,
                site_width: w,
                site_height: h,
            })
        });
    let halos: Vec<Rect> = (0..d.blockages.len())
        .filter(|&b| {
            *d.blockages.alive.get(b) && *d.blockages.kind.get(b) == BlockageKind::Placement
        })
        .map(|b| *d.blockages.rect.get(b))
        .collect();
    let holds = |o: &Rect, i: &Rect| {
        o.lo.x <= i.lo.x && o.lo.y <= i.lo.y && o.hi.x >= i.hi.x && o.hi.y >= i.hi.y
    };
    let t = &d.insts;
    let mut covers = Vec::new();
    for i in 0..t.len() {
        if !*t.alive.get(i) || *t.status.get(i) == PlaceStatus::Unplaced {
            continue;
        }
        let MasterRef::LibCell(c) = *t.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        if m.class != MasterClass::Block {
            continue;
        }
        let at = Point {
            x: *t.x.get(i),
            y: *t.y.get(i),
        };
        let body = Rect {
            lo: Point { x: 0, y: 0 },
            hi: m.size,
        };
        let Some(outline) = place_rect(body, m.size, *t.orient.get(i), at) else {
            continue;
        };
        let rect = halos
            .iter()
            .filter(|h| holds(h, &outline))
            .min_by_key(|h| (h.area(), h.lo.x, h.lo.y, h.hi.x, h.hi.y))
            .copied()
            .unwrap_or(outline);
        let mut layers: Vec<_> = m
            .obstructions
            .iter()
            .chain(m.pins.iter().flat_map(|p| &p.shapes))
            .map(|s| s.layer)
            .collect();
        layers.sort_unstable();
        layers.dedup();
        covers.push(sc_pins::Cover {
            rect,
            layers: (!layers.is_empty()).then_some(layers),
        });
    }
    sc_pins::Covers::new(boundary, core, &covers)
}

/// The halo of a macro of size `size` placed at `at` in `orient`: its outline grown by `h` DBU
/// on every side, clipped to `die`.
fn halo_rect(
    name: &str,
    size: Point,
    orient: craft_core::geom::Orient,
    at: Point,
    h: i64,
    die: Option<Rect>,
) -> Result<Rect, Diagnostic> {
    let body = Rect {
        lo: Point { x: 0, y: 0 },
        hi: size,
    };
    let Some(r) = place_rect(body, size, orient, at) else {
        return Err(Diagnostic::new(
            codes::HALO_DBU,
            format!("macro `{name}` does not fit the database units where it is placed"),
        ));
    };
    let grow = |v: i32, by: i64| i32::try_from(i64::from(v) + by).ok();
    let (Some(x0), Some(y0), Some(x1), Some(y1)) = (
        grow(r.lo.x, -h),
        grow(r.lo.y, -h),
        grow(r.hi.x, h),
        grow(r.hi.y, h),
    ) else {
        return Err(Diagnostic::new(
            codes::HALO_DBU,
            format!("the halo of macro `{name}` does not fit the database units"),
        ));
    };
    let halo = Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    };
    Ok(match die {
        Some(die) => Rect {
            lo: Point {
                x: halo.lo.x.max(die.lo.x),
                y: halo.lo.y.max(die.lo.y),
            },
            hi: Point {
                x: halo.hi.x.min(die.hi.x),
                y: halo.hi.y.min(die.hi.y),
            },
        },
        None => halo,
    })
}

#[cfg(test)]
mod tests {
    use craft_core::geom::Orient;
    use craft_db::Db;

    use super::*;
    use crate::init::tests::{design_on, library, unit};

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    /// A design with the cells of `design_on`, a die of 1000 by 1000 DBU and the macros
    /// `m<k>` of master `blk` (100 by 100 DBU) at `at` with `status`.
    fn with_macros(at: &[(Point, Orient, PlaceStatus)]) -> Db {
        let mut db = design_on(library(unit(), Vec::new()), 2, 0);
        let snap = db.snapshot();
        let libs = snap.design.libs.clone().unwrap();
        let top = snap.design.top.unwrap();
        let blk = libs.cell("blk").unwrap();
        let mut t = db.begin();
        t.set_die(Some(r(0, 0, 1000, 1000))).unwrap();
        for (k, (p, o, s)) in at.iter().enumerate() {
            let id = t
                .add_inst(
                    craft_db::ROOT_SCOPE,
                    &format!("m{k}"),
                    top,
                    MasterRef::LibCell(blk),
                )
                .unwrap();
            if *s != PlaceStatus::Unplaced {
                t.place(id, *p, *o, *s).unwrap();
            }
        }
        let _ = t.commit("macros");
        db
    }

    fn p(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    #[test]
    fn each_macro_gets_its_outline_grown_by_the_halo_and_is_fixed() {
        let db = with_macros(&[
            (p(200, 300), Orient::N, PlaceStatus::Placed),
            (p(950, 0), Orient::N, PlaceStatus::Fixed),
        ]);
        // 1000 DBU per micron: 0.02 um is 20 DBU.
        let plan = macro_halos(&db.snapshot(), 0.02).unwrap();
        assert_eq!(plan.macros.len(), 2);
        // Only the placed one is fixed by the step.
        assert_eq!(plan.fix.len(), 1);
        // The second macro sticks out of the die at the right; its halo is clipped to the die.
        assert_eq!(
            plan.blockages,
            [r(180, 280, 320, 420), r(930, 0, 1000, 120)]
        );
    }

    #[test]
    fn a_halo_that_the_design_has_is_not_added_again() {
        let mut db = with_macros(&[(p(200, 300), Orient::N, PlaceStatus::Fixed)]);
        let mut t = db.begin();
        t.add_blockage(BlockageKind::Placement, r(180, 280, 320, 420), 0.0, None)
            .unwrap();
        let _ = t.commit("halo");
        let plan = macro_halos(&db.snapshot(), 0.02).unwrap();
        assert_eq!(plan.macros.len(), 1);
        assert!(plan.fix.is_empty() && plan.blockages.is_empty(), "{plan:?}");
    }

    #[test]
    fn a_bad_halo_is_flp0050_and_an_unplaced_macro_is_flp0051() {
        let db = with_macros(&[(p(200, 300), Orient::N, PlaceStatus::Placed)]);
        for (h, text) in [(-1.0, "-1"), (f64::NAN, "NaN")] {
            let e = macro_halos(&db.snapshot(), h).unwrap_err();
            assert_eq!(
                (e.code().as_str(), e.message.as_str()),
                (
                    "FLP0050",
                    format!("`halo_um` is {text}; a halo is a finite length of 0 or more").as_str()
                )
            );
        }
        // A halo too wide for the database units is the same code, with the unit error.
        let e = macro_halos(&db.snapshot(), 1e12).unwrap_err();
        assert_eq!(e.code().as_str(), "FLP0050");
        assert!(e.message.starts_with("`halo_um`: "), "{}", e.message);
        // A macro whose halo leaves the database units is FLP0052, not a bad halo.
        let db = with_macros(&[(p(i32::MAX - 150, 0), Orient::N, PlaceStatus::Placed)]);
        let e = macro_halos(&db.snapshot(), 0.1).unwrap_err();
        assert_eq!(
            (e.code().as_str(), e.message.as_str()),
            (
                "FLP0052",
                "the halo of macro `m0` does not fit the database units"
            )
        );
        let db = with_macros(&[(p(0, 0), Orient::N, PlaceStatus::Unplaced)]);
        let e = macro_halos(&db.snapshot(), 1.0).unwrap_err();
        assert_eq!(
            (e.code().as_str(), e.message.as_str()),
            ("FLP0051", "macro `m0` is not placed, so it has no halo")
        );
    }
}
