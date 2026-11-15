//! `tapcells`: well tap cells in a checkerboard along the rows and end caps at the row ends.
//!
//! The positions follow the tap cell insertion of the open reference flow (reference
//! `openroad-tap` of the power grid page): the pitch is the tap width times the whole number of tap widths in twice the distance (once the
//! distance on the bottom and top rows, the edge rows); a row in orientation `N` starts at half
//! its pitch, an edge row and every other row at its whole pitch, so taps of adjacent rows
//! alternate. A position
//! is snapped up to the site grid; when a placed instance, a placement blockage or an end cap
//! covers it, the first free site after it within one pitch is taken. End caps go to both ends
//! of each row before the taps.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::LibCellId;
use sc_core::names::NameLookup;
use sc_core::units::DbuPerMicron;
use sc_db::library::{Master, MasterClass, Symmetry};
use sc_db::{BlockageKind, MasterRef, PlaceStatus, Snapshot};

use crate::codes;
use crate::pdn::geom::overlap;

/// The parameters of [`tapcells`]. None has a default.
#[derive(Clone, Debug, PartialEq)]
pub struct TapParams {
    /// The well tap master, of class `CORE WELLTAP`.
    pub tap_master: String,
    /// The tap distance in microns: taps of one row are about twice this apart, and adjacent
    /// rows are offset by about this much.
    pub distance_um: f64,
    /// The end cap master, if any.
    pub endcap_master: Option<String>,
    /// Which placed instances cover a tap position.
    pub cover: TapCover,
}

/// Which placed instances cover a tap position, besides placement blockages.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TapCover {
    /// Every placed instance: the taps go around the cells.
    Placed,
    /// Fixed instances only: a tap may land on a movable cell, which a legalisation of the
    /// illegal cells then moves away (taps after the macros are placed and fixed).
    Fixed,
}

/// One cell to add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TapInst {
    /// The instance name.
    pub name: String,
    /// The master.
    pub cell: LibCellId,
    /// The lower-left corner.
    pub at: Point,
    /// The orientation: that of the row.
    pub orient: Orient,
}

/// What [`tapcells`] adds.
#[derive(Clone, Debug, PartialEq)]
pub struct TapPlan {
    /// The tap distance in DBU, as the plan was made with.
    pub distance: Dbu,
    /// The cells to add and fix, end caps first, row by row.
    pub insts: Vec<TapInst>,
    /// The number of tap cells.
    pub taps: u32,
    /// The number of end caps.
    pub endcaps: u32,
    /// End cap positions that were covered.
    pub endcaps_skipped: u32,
    /// Notes for the caller.
    pub notes: Vec<Diagnostic>,
}

#[cfg(test)]
thread_local! {
    /// The pairs of a cover and a row that [`tapcells`] compares, in the test build.
    pub(crate) static COVER_ROW_PAIRS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(codes::TAP_PARAM, msg)
}

/// Whether a master with symmetry `s` may take the row orientation `o`.
#[must_use]
pub fn allows(s: Symmetry, o: Orient) -> bool {
    match o {
        Orient::N => true,
        Orient::FS => s.x,
        Orient::FN => s.y,
        Orient::S => s.x && s.y,
        _ => s.r90,
    }
}

fn master<'a>(
    libs: &'a sc_db::LibSet,
    name: &str,
    what: &str,
) -> Result<(LibCellId, &'a Master), Diagnostic> {
    let c = libs.cell(name).ok_or_else(|| {
        bad(format!(
            "the {what} `{name}` is not a cell of the library set"
        ))
    })?;
    Ok((c, libs.master(c)))
}

/// The intervals sorted and merged where they overlap or touch: sorted and disjoint.
fn merged(mut v: Vec<(Dbu, Dbu)>) -> Vec<(Dbu, Dbu)> {
    v.sort_unstable();
    let mut out: Vec<(Dbu, Dbu)> = Vec::with_capacity(v.len());
    for (a, b) in v {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// The end of the first interval of `busy` (sorted and disjoint) that overlaps `[lo, hi)`, or
/// `None` when it is free. A binary search.
fn blocker(busy: &[(Dbu, Dbu)], lo: Dbu, hi: Dbu) -> Option<Dbu> {
    let i = busy.partition_point(|&(_, b)| b <= lo);
    busy.get(i).filter(|&&(a, _)| a < hi).map(|&(_, b)| b)
}

/// Plans the tap cells and end caps of the rows of the design. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010`, `FLP0036` without rows, `FLP0032` for bad masters or distance,
/// `FLP0033` when a name is taken.
#[allow(
    clippy::many_single_char_names,
    reason = "table, instance and row names"
)]
pub fn tapcells(snap: &Snapshot, p: &TapParams) -> Result<TapPlan, Diagnostic> {
    let (d, libs, top) = crate::pdn::context(snap)?;
    // Rows, bottom to top.
    let rows: Vec<(Rect, Orient, String, String)> = crate::pdn::build::rows(d, libs)
        .into_iter()
        .map(|(r, o, site, id)| {
            (
                r,
                o,
                libs.sites()[site].name.clone(),
                d.name(*d.rows.name.get(id)).to_owned(),
            )
        })
        .collect();
    if rows.is_empty() {
        return Err(Diagnostic::new(
            codes::NO_ROWS,
            "the design has no rows; run `floorplan.init` first",
        ));
    }
    // What already covers the rows: placed instances and placement blockages.
    let mut covers: Vec<Rect> = Vec::new();
    let mut names: BTreeSet<&str> = BTreeSet::new();
    let it = &d.insts;
    for i in 0..it.len() {
        if !*it.alive.get(i) {
            continue;
        }
        if *it.parent.get(i) == top {
            names.insert(d.name(*it.name.get(i)));
        }
        let status = *it.status.get(i);
        if status == PlaceStatus::Unplaced
            || (p.cover == TapCover::Fixed && status != PlaceStatus::Fixed)
        {
            continue;
        }
        let MasterRef::LibCell(c) = *it.master.get(i) else {
            continue;
        };
        let m = libs.master(c);
        let o = *it.orient.get(i);
        let (w, h) = if sc_core::geom::sideways(o) {
            (m.size.y, m.size.x)
        } else {
            (m.size.x, m.size.y)
        };
        let at = Point {
            x: *it.x.get(i),
            y: *it.y.get(i),
        };
        if let (Some(x1), Some(y1)) = (at.x.checked_add(w), at.y.checked_add(h)) {
            covers.push(Rect {
                lo: at,
                hi: Point { x: x1, y: y1 },
            });
        }
    }
    let b = &d.blockages;
    for i in 0..b.len() {
        if *b.alive.get(i) && *b.kind.get(i) == BlockageKind::Placement {
            covers.push(*b.rect.get(i));
        }
    }

    plan_rows(libs, rows, covers, &names, p)
}

/// Plans the tap cells and end caps of the rows of a trial floorplan (`PlacementOverlay`):
/// the same positions as [`tapcells`] gives on the same rows of a design with nothing placed.
/// The names are those of the rows; a trial adds no instance, so they are not checked
/// against the design. `covers` are the boxes that already hold something (the fixed macros of
/// a trial, as `TapCover::Fixed` in [`tapcells`]); a tap or end cap position in one of them
/// moves on or is left out, as in [`tapcells`].
///
/// # Errors
/// `FLP0036` without rows, `FLP0032` for bad masters or distance or a row whose site the
/// library set does not have.
pub fn trial_taps(
    libs: &sc_db::LibSet,
    rows: &[sc_db::OverlayRow],
    covers: &[Rect],
    p: &TapParams,
) -> Result<TapPlan, Diagnostic> {
    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let site = libs.site(&r.site).ok_or_else(|| {
            bad(format!(
                "the site `{}` of row `{}` is not in the library set",
                r.site, r.name
            ))
        })?;
        let extent = libs.sites()[site.index()].size;
        let w = if r.count > 1 {
            i64::from(r.count) * i64::from(r.step.x)
        } else {
            i64::from(extent.x)
        };
        let (Ok(x1), Ok(y1)) = (
            Dbu::try_from(i64::from(r.origin.x) + w),
            Dbu::try_from(i64::from(r.origin.y) + i64::from(extent.y)),
        ) else {
            return Err(bad(format!(
                "row `{}` does not fit the coordinates",
                r.name
            )));
        };
        out.push((
            Rect {
                lo: r.origin,
                hi: Point { x: x1, y: y1 },
            },
            r.orient,
            r.site.clone(),
            r.name.clone(),
        ));
    }
    plan_rows(libs, out, covers.to_vec(), &BTreeSet::new(), p)
}

/// The planning of [`tapcells`] and [`trial_taps`] on `rows` (place, orientation, site name,
/// row name), with the rectangles `covers` already taken and the instance names `names` of the
/// top module.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "rows, end caps and taps; table and row names"
)]
fn plan_rows(
    libs: &sc_db::LibSet,
    mut rows: Vec<(Rect, Orient, String, String)>,
    covers: Vec<Rect>,
    names: &BTreeSet<&str>,
    p: &TapParams,
) -> Result<TapPlan, Diagnostic> {
    let (tap, tm) = master(libs, &p.tap_master, "tap master")?;
    if tm.class != MasterClass::CoreWelltap {
        return Err(bad(format!(
            "the tap master `{}` is not a well tap cell (class CORE WELLTAP)",
            tm.name
        )));
    }
    let endcap = match &p.endcap_master {
        Some(n) => Some(master(libs, n, "end cap master")?),
        None => None,
    };
    let scale = DbuPerMicron::new(libs.dbu_per_micron())
        .map_err(|e| bad(format!("the library set: {e}")))?;
    if !p.distance_um.is_finite() {
        return Err(bad("`distance_um` is not a number".into()));
    }
    let dist = scale
        .to_dbu(p.distance_um)
        .map_err(|e| bad(format!("`distance_um`: {e}")))?;
    let tw = tm.size.x;
    if tw <= 0 || dist < tw {
        return Err(bad(format!(
            "`distance_um` of {dist} DBU is below the tap width of {tw} DBU"
        )));
    }

    if rows.is_empty() {
        return Err(Diagnostic::new(
            codes::NO_ROWS,
            "the design has no rows; run `floorplan.init` first",
        ));
    }
    rows.sort_by_key(|(r, _, _, n)| (r.lo.y, r.lo.x, n.clone()));
    let (ymin, ymax) = (rows[0].0.lo.y, rows[rows.len() - 1].0.lo.y);
    for (_, o, site, name) in &rows {
        for (what, m) in
            std::iter::once(("tap master", tm)).chain(endcap.map(|(_, m)| ("end cap master", m)))
        {
            let site_ok = m
                .site
                .is_some_and(|s| libs.sites().get(s.index()).is_some_and(|x| x.name == *site));
            if !site_ok {
                return Err(bad(format!(
                    "the {what} `{}` is not a cell of site `{site}` of row `{name}`",
                    m.name
                )));
            }
            if !allows(m.symmetry, *o) {
                return Err(bad(format!(
                    "the {what} `{}` does not allow the orientation {o:?} of row `{name}`",
                    m.name
                )));
            }
        }
    }

    let mut plan = TapPlan {
        distance: dist,
        insts: Vec::new(),
        taps: 0,
        endcaps: 0,
        endcaps_skipped: 0,
        notes: Vec::new(),
    };
    // Each cover goes to the rows it meets: the rows are sorted by their lower edge, so the
    // rows whose lower edge lies within one row height below the cover's top are found by a
    // binary search. The cost is the covers times the rows they meet, not all the rows.
    let max_h = rows
        .iter()
        .map(|(r, ..)| i64::from(r.hi.y) - i64::from(r.lo.y))
        .max()
        .unwrap_or(0);
    let mut row_busy: Vec<Vec<(Dbu, Dbu)>> = vec![Vec::new(); rows.len()];
    for c in &covers {
        let from = rows.partition_point(|(r, ..)| i64::from(r.lo.y) + max_h <= i64::from(c.lo.y));
        let to = rows.partition_point(|(r, ..)| r.lo.y < c.hi.y);
        for (k, (r, ..)) in rows.iter().enumerate().take(to).skip(from) {
            #[cfg(test)]
            COVER_ROW_PAIRS.with(|n| n.set(n.get() + 1));
            if let Some(o) = overlap(c, r) {
                row_busy[k].push((o.lo.x, o.hi.x));
            }
        }
    }
    drop(covers);

    let mut skipped = 0u64;
    for ((r, o, site, rname), busy) in rows.iter().zip(row_busy) {
        let sw = libs
            .site(site)
            .map_or(1, |s| libs.sites()[s.index()].size.x.max(1));
        let (llx, urx) = (r.lo.x, r.hi.x);
        let mut busy = merged(busy);
        if let Some((ec, em)) = endcap {
            let ew = em.size.x;
            for (side, x) in [("L", llx), ("R", urx - ew)] {
                if x >= llx && x + ew <= urx && blocker(&busy, x, x + ew).is_none() {
                    let at = busy.partition_point(|&(a, _)| a < x);
                    busy.insert(at, (x, x + ew));
                    plan.insts.push(TapInst {
                        name: format!("ENDCAP_{rname}_{side}"),
                        cell: ec,
                        at: Point { x, y: r.lo.y },
                        orient: *o,
                    });
                    plan.endcaps += 1;
                } else {
                    plan.endcaps_skipped += 1;
                }
            }
        }
        let edge = r.lo.y == ymin || r.lo.y == ymax;
        let mult = if edge { 1 } else { 2 };
        let pitch = i64::from(tw) * ((mult * i64::from(dist)) / i64::from(tw));
        let offset = if *o == Orient::N || edge {
            pitch / mult
        } else {
            pitch
        };
        let (llx64, urx64, sw64, tw64) =
            (i64::from(llx), i64::from(urx), i64::from(sw), i64::from(tw));
        let snap_up = |v: i64| llx64 + (v - llx64 + sw64 - 1).div_euclid(sw64) * sw64;
        let mut x = llx64 + offset;
        let mut k = 0u32;
        // The taps of a row are not added to `busy`: the next position is at least one pitch,
        // and so one tap width, after the last tap.
        while x < urx64 {
            let snapped = snap_up(x);
            let mut cand = snapped;
            let mut found = None;
            while cand < snapped + pitch.max(sw64) && cand + tw64 <= urx64 {
                let Ok(c) = Dbu::try_from(cand) else { break };
                match blocker(&busy, c, c + tw) {
                    None => {
                        found = Some(c);
                        break;
                    }
                    // Every site before the end of the cover overlaps it too.
                    Some(end) => cand = snap_up(i64::from(end)),
                }
            }
            match found {
                Some(c) => {
                    plan.insts.push(TapInst {
                        name: format!("TAP_{rname}_{k}"),
                        cell: tap,
                        at: Point { x: c, y: r.lo.y },
                        orient: *o,
                    });
                    k += 1;
                    plan.taps += 1;
                    x = i64::from(c);
                }
                None => skipped += 1,
            }
            x += pitch;
        }
    }
    let mut seen = BTreeSet::new();
    if let Some(taken) = plan
        .insts
        .iter()
        .find(|i| names.contains(i.name.as_str()) || !seen.insert(i.name.as_str()))
    {
        return Err(Diagnostic::new(
            codes::NAME_TAKEN,
            format!(
                "the top module has an instance named `{}` already, or two rows give it",
                taken.name
            ),
        ));
    }
    if skipped > 0 {
        plan.notes.push(Diagnostic::new(
            codes::TAP_SKIPPED,
            format!("{skipped} tap positions are covered and have no free site within one pitch"),
        ));
    }
    Ok(plan)
}
