//! Manual macro placement: the positions and orientations the user gives, checked.
//!
//! Each entry names a block instance, the lower-left corner of its placed outline (the DEF
//! `COMPONENTS` location) and an orientation. [`place_macros`] checks every entry and the
//! macros of the design together and returns the placements to commit, or the first failure:
//! an unknown instance (`FLP0056`), an instance that is not a block (`FLP0057`), an instance
//! named twice (`FLP0058`), an orientation the master's `SYMMETRY` does not allow (`FLP0059`),
//! a corner off the manufacturing grid (`FLP0060`), a design without rows (`FLP0061`), an
//! outline outside the core (`FLP0062`) or the coordinate range (`FLP0063`), and two macros that
//! overlap (`FLP0064`). It chooses nothing: the positions, orientations and status are input.
//!
//! The step is serial: it touches each macro once and the overlap check sorts the outlines by
//! their left edge and sweeps, `O(m log m + k)` for `m` macros and `k` overlapping pairs. The
//! instance names are looked up in one pass over the instance table.

use std::collections::HashMap;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect, place_rect};
use sc_core::id::InstId;
use sc_core::names::NameLookup;
use sc_db::library::{MasterClass, Symmetry};
use sc_db::{MasterRef, PlaceStatus, Snapshot};

use crate::codes;

/// One macro to place: the instance name, the lower-left corner of its placed outline in DBU
/// and its orientation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MacroAt {
    /// The instance name.
    pub name: String,
    /// The lower-left corner of the placed outline, in DBU.
    pub at: Point,
    /// The orientation.
    pub orient: Orient,
}

/// What [`place_macros`] changes: the placements in input order.
#[derive(Debug, Default, PartialEq)]
pub struct MacroPlan {
    /// Each instance with its corner and orientation, in input order.
    pub place: Vec<(InstId, Point, Orient)>,
    /// The macros of `place` that were placed or fixed before.
    pub replaced: usize,
}

/// The eight orientations in the order of the DEF reference.
const ALL: [Orient; 8] = [
    Orient::N,
    Orient::W,
    Orient::S,
    Orient::E,
    Orient::FN,
    Orient::FW,
    Orient::FS,
    Orient::FE,
];

/// The orientations a master of symmetry `s` may take: `N`, and every orientation that the
/// symmetries it declares reach from `N` (the group they generate). `X` is the mirror about
/// the x axis (`FS`), `Y` the mirror about the y axis (`FN`), `R90` the turn by 90 degrees
/// (`W`). No symmetry allows `N` only; `X Y` adds `FS`, `FN` and `S`; `R90` alone gives the four
/// turns; `R90` with a mirror gives all eight. In the order of the DEF reference: `N`, `W`,
/// `S`, `E`, `FN`, `FW`, `FS`, `FE`.
#[must_use]
pub fn allowed_orients(s: Symmetry) -> Vec<Orient> {
    let mut gens = Vec::new();
    if s.x {
        gens.push(Orient::FS);
    }
    if s.y {
        gens.push(Orient::FN);
    }
    if s.r90 {
        gens.push(Orient::W);
    }
    let mut set = vec![Orient::N];
    let mut k = 0;
    while k < set.len() {
        for &g in &gens {
            let c = compose(set[k], g);
            if !set.contains(&c) {
                set.push(c);
            }
        }
        k += 1;
    }
    ALL.into_iter().filter(|o| set.contains(o)).collect()
}

/// The orientation of `b` applied after `a`, found by mapping two points.
fn compose(a: Orient, b: Orient) -> Orient {
    let probe = |o: Orient| [map(o, [1, 0]), map(o, [0, 1])];
    let want = [map(b, map(a, [1, 0])), map(b, map(a, [0, 1]))];
    ALL.into_iter()
        .find(|&o| probe(o) == want)
        .unwrap_or(Orient::N)
}

/// The map of `o` about the origin (LEF/DEF: `W` turns by 90 degrees counter-clockwise, `FN`
/// mirrors about the y axis, `FS` about the x axis).
fn map(o: Orient, [x, y]: [i32; 2]) -> [i32; 2] {
    match o {
        Orient::N => [x, y],
        Orient::S => [-x, -y],
        Orient::W => [-y, x],
        Orient::E => [y, -x],
        Orient::FN => [-x, y],
        Orient::FS => [x, -y],
        Orient::FW => [y, x],
        Orient::FE => [-y, -x],
    }
}

/// The words of the `SYMMETRY` statement of `s`, or `none`.
fn symmetry_words(s: Symmetry) -> String {
    let w: Vec<&str> = [(s.x, "X"), (s.y, "Y"), (s.r90, "R90")]
        .into_iter()
        .filter_map(|(on, w)| on.then_some(w))
        .collect();
    if w.is_empty() {
        "none".to_owned()
    } else {
        w.join(" ")
    }
}

fn names(os: &[Orient]) -> String {
    os.iter()
        .map(|o| format!("{o:?}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The placements of `want` checked against the design: see the module docs for the codes.
/// The checks run per entry in input order (name, block, twice, orientation, grid, core), then
/// the overlap of every macro of the design as it would be after the step (the given ones where
/// given, the others where they are placed; unplaced ones have no outline).
///
/// # Errors
/// The first failed check, and `FLP0009` and `FLP0010` without a library set or a top.
#[allow(
    clippy::too_many_lines,
    reason = "one pass of checks in the order of the module docs"
)]
pub fn place_macros(snap: &Snapshot, want: &[MacroAt]) -> Result<MacroPlan, Diagnostic> {
    let (d, libs, _) = crate::pdn::context(snap)?;
    let t = &d.insts;
    // The live instances by name, and the blocks among them in instance order.
    let mut by_name: HashMap<&str, u32> = HashMap::new();
    let mut blocks: Vec<u32> = Vec::new();
    for i in 0..t.len() {
        if !*t.alive.get(i) {
            continue;
        }
        by_name.insert(d.name(*t.name.get(i)), i);
        if let MasterRef::LibCell(c) = *t.master.get(i)
            && libs.master(c).class == MasterClass::Block
        {
            blocks.push(i);
        }
    }
    let grid = libs.manufacturing_grid();
    let core = crate::pdn::build::core(d, libs);
    let mut given: HashMap<u32, (Point, Orient)> = HashMap::new();
    let mut plan = MacroPlan::default();
    for m in want {
        let Some(&i) = by_name.get(m.name.as_str()) else {
            return Err(Diagnostic::new(
                codes::MACRO_UNKNOWN,
                format!("macro `{}` is not an instance of the design", m.name),
            ));
        };
        let master = match *t.master.get(i) {
            MasterRef::LibCell(c) => Some(libs.master(c)),
            MasterRef::Module(_) => None,
        };
        let Some(master) = master.filter(|ms| ms.class == MasterClass::Block) else {
            let what = master.map_or_else(
                || "an instance of a module".to_owned(),
                |ms| format!("an instance of `{}`, which is not a block", ms.name),
            );
            return Err(Diagnostic::new(
                codes::MACRO_NOT_BLOCK,
                format!("`{}` is {what}; only a block instance is a macro", m.name),
            ));
        };
        if given.contains_key(&i) {
            return Err(Diagnostic::new(
                codes::MACRO_TWICE,
                format!("macro `{}` is given twice", m.name),
            ));
        }
        let allowed = allowed_orients(master.symmetry);
        if !allowed.contains(&m.orient) {
            return Err(Diagnostic::new(
                codes::MACRO_ORIENT,
                format!(
                    "macro `{}` of `{}` is given orientation {:?}; its SYMMETRY is {}, which allows {}",
                    m.name,
                    master.name,
                    m.orient,
                    symmetry_words(master.symmetry),
                    names(&allowed)
                ),
            ));
        }
        if grid > 0 && (m.at.x % grid != 0 || m.at.y % grid != 0) {
            return Err(Diagnostic::new(
                codes::MACRO_OFF_GRID,
                format!(
                    "macro `{}` is given the corner ({}, {}) DBU, which is not on the manufacturing grid of {grid} DBU",
                    m.name, m.at.x, m.at.y
                ),
            ));
        }
        let Some(core) = core else {
            return Err(Diagnostic::new(
                codes::MACRO_NO_CORE,
                "the design has no rows, so a macro has no core to sit in; run floorplan.init first",
            ));
        };
        let r = outline(&m.name, master.size, m.orient, m.at)?;
        let inside = r.lo.x >= core.lo.x
            && r.lo.y >= core.lo.y
            && r.hi.x <= core.hi.x
            && r.hi.y <= core.hi.y;
        if !inside {
            return Err(Diagnostic::new(
                codes::MACRO_OFF_CORE,
                format!(
                    "macro `{}` at ({}, {}) to ({}, {}) DBU is not inside the core ({}, {}) to ({}, {})",
                    m.name,
                    r.lo.x,
                    r.lo.y,
                    r.hi.x,
                    r.hi.y,
                    core.lo.x,
                    core.lo.y,
                    core.hi.x,
                    core.hi.y
                ),
            ));
        }
        given.insert(i, (m.at, m.orient));
        if *t.status.get(i) != PlaceStatus::Unplaced {
            plan.replaced += 1;
        }
        plan.place.push((InstId::new(i), m.at, m.orient));
    }
    // Every macro outline after the step, in instance order.
    let mut rects: Vec<(u32, Rect)> = Vec::with_capacity(blocks.len());
    for &i in &blocks {
        let (at, o) = match given.get(&i) {
            Some(&g) => g,
            None if *t.status.get(i) == PlaceStatus::Unplaced => continue,
            None => (
                Point {
                    x: *t.x.get(i),
                    y: *t.y.get(i),
                },
                *t.orient.get(i),
            ),
        };
        let MasterRef::LibCell(c) = *t.master.get(i) else {
            continue;
        };
        rects.push((
            i,
            outline(d.name(*t.name.get(i)), libs.master(c).size, o, at)?,
        ));
    }
    if let Some((a, b, r)) = first_overlap(&rects) {
        return Err(Diagnostic::new(
            codes::MACRO_OVERLAP,
            format!(
                "macros `{}` and `{}` overlap in ({}, {}) to ({}, {}) DBU",
                d.name(*t.name.get(a)),
                d.name(*t.name.get(b)),
                r.lo.x,
                r.lo.y,
                r.hi.x,
                r.hi.y
            ),
        ));
    }
    Ok(plan)
}

/// The outline of a master of `size` placed at `at` in `o` (`FLP0063` outside the coordinate
/// range).
fn outline(name: &str, size: Point, o: Orient, at: Point) -> Result<Rect, Diagnostic> {
    let body = Rect {
        lo: Point { x: 0, y: 0 },
        hi: size,
    };
    place_rect(body, size, o, at).ok_or_else(|| {
        Diagnostic::new(
            codes::MACRO_DBU,
            format!(
                "macro `{name}` at ({}, {}) DBU leaves the coordinate range",
                at.x, at.y
            ),
        )
    })
}

/// The overlapping pair `(a, b)` with `a < b` that comes first in instance order, with the
/// shared rectangle. Outlines that only touch do not overlap. The outlines are swept by their
/// left edge, so only pairs whose x ranges overlap are compared.
fn first_overlap(rects: &[(u32, Rect)]) -> Option<(u32, u32, Rect)> {
    let mut order: Vec<usize> = (0..rects.len()).collect();
    order.sort_by_key(|&k| (rects[k].1.lo.x, rects[k].0));
    let mut best: Option<(u32, u32, Rect)> = None;
    for (n, &k) in order.iter().enumerate() {
        let (i, r) = rects[k];
        for &q in &order[n + 1..] {
            let (j, s) = rects[q];
            if s.lo.x >= r.hi.x {
                break;
            }
            let lo = Point {
                x: r.lo.x.max(s.lo.x),
                y: r.lo.y.max(s.lo.y),
            };
            let hi = Point {
                x: r.hi.x.min(s.hi.x),
                y: r.hi.y.min(s.hi.y),
            };
            if lo.x < hi.x && lo.y < hi.y {
                let pair = (i.min(j), i.max(j), Rect { lo, hi });
                if best.is_none_or(|b| (pair.0, pair.1) < (b.0, b.1)) {
                    best = Some(pair);
                }
            }
        }
    }
    best
}

#[cfg(test)]
mod tests;
