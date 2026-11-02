//! `tapcells`: well tap cells in a checkerboard along the rows and end caps at the row ends.
//!
//! The positions follow the tap cell insertion of the open reference flow [@openroad-tap]: the
//! pitch is the tap width times the whole number of tap widths in twice the distance (once the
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

fn bad(msg: String) -> Diagnostic {
    Diagnostic::new(codes::TAP_PARAM, msg)
}

fn allows(s: Symmetry, o: Orient) -> bool {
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

/// Free intervals: whether `[lo, hi)` overlaps none of `busy`.
fn free(busy: &[(Dbu, Dbu)], lo: Dbu, hi: Dbu) -> bool {
    busy.iter().all(|&(a, b)| b <= lo || a >= hi)
}

/// Plans the tap cells and end caps. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010`, `FLP0036` without rows, `FLP0032` for bad masters or distance,
/// `FLP0033` when a name is taken.
#[allow(
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "rows, end caps and taps; table and row names"
)]
pub fn tapcells(snap: &Snapshot, p: &TapParams) -> Result<TapPlan, Diagnostic> {
    let (d, libs, top) = crate::pdn::context(snap)?;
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

    // Rows, bottom to top.
    let mut rows: Vec<(Rect, Orient, String, String)> = crate::pdn::build::rows(d, libs)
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
        if *it.status.get(i) == PlaceStatus::Unplaced {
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

    let mut plan = TapPlan {
        insts: Vec::new(),
        taps: 0,
        endcaps: 0,
        endcaps_skipped: 0,
        notes: Vec::new(),
    };
    let mut skipped = 0u64;
    for (r, o, site, rname) in &rows {
        let sw = libs
            .site(site)
            .map_or(1, |s| libs.sites()[s.index()].size.x.max(1));
        let (llx, urx) = (r.lo.x, r.hi.x);
        let mut busy: Vec<(Dbu, Dbu)> = covers
            .iter()
            .filter_map(|c| overlap(c, r))
            .map(|c| (c.lo.x, c.hi.x))
            .collect();
        if let Some((ec, em)) = endcap {
            let ew = em.size.x;
            for (side, x) in [("L", llx), ("R", urx - ew)] {
                if x >= llx && x + ew <= urx && free(&busy, x, x + ew) {
                    busy.push((x, x + ew));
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
        let mut x = llx64 + offset;
        let mut k = 0u32;
        while x < urx64 {
            let snapped = llx64 + (x - llx64 + sw64 - 1).div_euclid(sw64) * sw64;
            let mut cand = snapped;
            let mut found = None;
            while cand < snapped + pitch.max(sw64) && cand + tw64 <= urx64 {
                if let Ok(c) = Dbu::try_from(cand)
                    && free(&busy, c, c + tw)
                {
                    found = Some(c);
                    break;
                }
                cand += sw64;
            }
            match found {
                Some(c) => {
                    busy.push((c, c + tw));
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
