//! The masks of the planned tracks of a layer with several masks.
//!
//! A pattern that a rule gives no mask gets cycling masks (the DEF default), and this module
//! chooses the mask of its first track so that the tracks agree with the masks of the cell pins
//! on them. A pin shape with a mask lies on a track of a pattern when it runs along the tracks
//! (at least as long that way as across), is narrower across them than their step, and has its
//! centre line on the track, as a wire on the track has. A shape that only touches the track line
//! asks for nothing: the pins of a cell need not have the spacing of the planned tracks. It is
//! taken where a legal cell of its site can be: at every row
//! of the site that the cell may start on (`craft_db::row_fit`), in the orientation of the row, at
//! every site of the row that holds the whole cell. The tracks are read as the lattice of the
//! pattern, without its first and last track.
//!
//! Every cell of the library set with a site of a row counts, used or not, so the choice does
//! not depend on the netlist. A cell that may shift its masks counts too: no step here shifts
//! them. When no first mask agrees it is `FLP0175`; nothing is chosen.
//!
//! Work: the rows are read once and merged into the few classes that differ against the
//! pattern (orientation and position modulo `masks` steps); then each pattern is checked
//! against the pin shapes of the cells, one task per cell, folded in library order, so the
//! result does not depend on the thread count. Memory: the row classes and one small record
//! per cell.

use std::collections::BTreeSet;
use std::num::NonZeroU8;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Orient, Point, place_rect};
use craft_core::id::{LayerId, LibCellId, SiteId};
use craft_db::library::model::PinUse;
use craft_db::row_fit::{RowFit, row_fit, row_rail};
use craft_db::tracks::{TrackMask, TrackPattern};
use craft_db::{LibSet, TrackDir};
use rayon::prelude::*;

use super::PlannedTracks;
use crate::codes;

/// A row of sites, as far as the masks of the tracks read it.
#[derive(Clone, Copy, Debug)]
pub struct SiteRow<'a> {
    /// The site name.
    pub site: &'a str,
    /// The lower-left corner of the first site.
    pub origin: Point,
    /// The orientation.
    pub orient: Orient,
    /// The number of sites.
    pub count: u32,
    /// The distance between sites.
    pub step: Point,
}

/// The rows of one site that look the same to a pattern.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct RowClass {
    site: SiteId,
    orient: Orient,
    /// The position of the first site along the axis, from the first track, modulo the period.
    at: i64,
    /// The distance between sites along the axis.
    step: i64,
    /// The number of sites.
    count: u32,
}

/// The tracks whose first mask is chosen.
#[derive(Clone, Copy)]
struct Lattice {
    layer: LayerId,
    dir: TrackDir,
    pattern: TrackPattern,
    /// The number of masks of the layer.
    masks: u32,
}

/// A site of the rows: its id, its size and the supply at the lower edge of its rows.
struct Fit {
    site: SiteId,
    size: Point,
    rail: Option<PinUse>,
}

/// What a cell asks of the first mask of a pattern.
#[derive(Clone, Copy)]
struct Want<'a> {
    first: NonZeroU8,
    cell: &'a str,
    pin: &'a str,
    orient: Orient,
}

/// Why a pattern has no first mask.
struct Conflict<'a> {
    one: Want<'a>,
    other: Want<'a>,
}

/// The greatest common divisor of two positive numbers.
fn gcd(a: i64, b: i64) -> i64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

fn axis_of(p: Point, dir: TrackDir) -> i64 {
    i64::from(match dir {
        TrackDir::X => p.x,
        TrackDir::Y => p.y,
    })
}

fn name_of(dir: TrackDir) -> &'static str {
    match dir {
        TrackDir::X => "X",
        TrackDir::Y => "Y",
    }
}

/// The classes of `rows` against tracks from `start` with the period `period`.
fn classes(
    libs: &LibSet,
    rows: &[SiteRow<'_>],
    dir: TrackDir,
    start: Dbu,
    period: i64,
) -> Vec<RowClass> {
    let mut seen = BTreeSet::new();
    rows.iter()
        .filter_map(|r| {
            Some(RowClass {
                site: libs.site(r.site)?,
                orient: r.orient,
                at: (axis_of(r.origin, dir) - i64::from(start)).rem_euclid(period),
                step: axis_of(r.step, dir),
                count: r.count,
            })
        })
        .filter(|&c| seen.insert(c))
        .collect()
}

/// What the cell `cell` asks of the first mask of the cycling tracks `t`: `None` when none of
/// its pin shapes lies on a track.
fn wants<'a>(
    libs: &'a LibSet,
    fits: &[Fit],
    rows: &[RowClass],
    cell: LibCellId,
    lattice: Lattice,
) -> Result<Option<Want<'a>>, Conflict<'a>> {
    let Lattice {
        layer,
        dir,
        pattern,
        masks,
    } = lattice;
    let master = libs.master(cell);
    let mut want: Option<Want<'a>> = None;
    let Some(site) = fits.iter().find(|f| Some(f.site) == master.site) else {
        return Ok(None);
    };
    let fit = row_fit(master, site.size.y, site.rail);
    // A macro or a cell that is not a whole number of rows tall is not placed on the rows.
    if fit == RowFit::NotCell && master.size.y > site.size.y {
        return Ok(None);
    }
    let pins = || {
        master.pins.iter().flat_map(|pin| {
            pin.shapes
                .iter()
                .filter(|s| s.layer == layer)
                .filter_map(move |s| Some((pin, s.rect, s.mask?)))
        })
    };
    if pins().next().is_none() {
        return Ok(None);
    }
    let (step, count) = (i64::from(pattern.step), i64::from(masks));
    let period = count * step;
    // The sites a cell covers.
    let wide = i64::from(master.size.x);
    let of_site = i64::from(site.size.x.max(1));
    let width = (wide + of_site - 1) / of_site;
    for row in rows
        .iter()
        .filter(|r| r.site == site.site && fit.allows(r.orient))
    {
        let free = i64::from(row.count) - width + 1;
        // The positions repeat after `period / gcd` sites.
        let repeat = match row.step.unsigned_abs() {
            0 => 1,
            apart => period / gcd(period, i64::try_from(apart).unwrap_or(period)),
        };
        for i in 0..free.clamp(0, repeat) {
            let at = (row.at + i * row.step).rem_euclid(period);
            for (pin, rect, mask) in pins() {
                let Some(placed) = place_rect(rect, master.size, row.orient, Point { x: 0, y: 0 })
                else {
                    continue;
                };
                let (lo, hi, along) = match dir {
                    TrackDir::X => (
                        placed.lo.x,
                        placed.hi.x,
                        i64::from(placed.hi.y) - i64::from(placed.lo.y),
                    ),
                    TrackDir::Y => (
                        placed.lo.y,
                        placed.hi.y,
                        i64::from(placed.hi.x) - i64::from(placed.lo.x),
                    ),
                };
                let across = i64::from(hi) - i64::from(lo);
                if across >= step || along < across {
                    continue;
                }
                // Twice the centre line, so that an odd width stays exact.
                let centre = 2 * at + i64::from(lo) + i64::from(hi);
                if centre.rem_euclid(2 * step) != 0 {
                    continue;
                }
                let track = centre.div_euclid(2 * step);
                let Some(first) = TrackMask::first_for(track, mask, masks) else {
                    continue;
                };
                let new = Want {
                    first,
                    cell: &master.name,
                    pin: &pin.name,
                    orient: row.orient,
                };
                match want {
                    Some(old) if old.first != first => {
                        return Err(Conflict {
                            one: old,
                            other: new,
                        });
                    }
                    Some(_) => {}
                    // The first row that asks is the one a conflict names.
                    None => want = Some(new),
                }
            }
        }
    }
    Ok(want)
}

/// The first mask of the cycling tracks `lattice` that agrees with every cell; `None` when no pin
/// lies on them.
fn first_mask<'a>(
    libs: &'a LibSet,
    rows: &[SiteRow<'_>],
    lattice: Lattice,
) -> Result<Option<NonZeroU8>, Conflict<'a>> {
    let mut fits: Vec<Fit> = Vec::new();
    let mut names = BTreeSet::new();
    for r in rows {
        if !names.insert(r.site) {
            continue;
        }
        let Some(site) = libs.site(r.site) else {
            continue;
        };
        if let Some(s) = libs.sites().get(site.index()) {
            fits.push(Fit {
                site,
                size: s.size,
                rail: row_rail(libs, r.site, s.size.y),
            });
        }
    }
    let period = i64::from(lattice.masks) * i64::from(lattice.pattern.step);
    let rows = classes(libs, rows, lattice.dir, lattice.pattern.start, period);
    let cells: Vec<_> = (0..libs.cell_count())
        .into_par_iter()
        .map(|c| wants(libs, &fits, &rows, LibCellId::new(c), lattice))
        .collect();
    let mut want: Option<Want<'a>> = None;
    for cell in cells {
        let Some(new) = cell? else { continue };
        match want {
            Some(old) if old.first != new.first => {
                return Err(Conflict {
                    one: old,
                    other: new,
                });
            }
            Some(_) => {}
            None => want = Some(new),
        }
    }
    Ok(want.map(|w| w.first))
}

/// A layer and axis that got no masks, with the error that says why.
#[derive(Debug)]
pub struct Unmasked {
    /// The layer.
    pub layer: LayerId,
    /// The axis.
    pub dir: TrackDir,
    /// `FLP0174`, `FLP0175` or `FLP0177`.
    pub why: Diagnostic,
}

/// The result of [`assign`].
#[derive(Debug, Default)]
pub struct Masked {
    /// The layers and axes without masks, in plan order. A caller that commits the tracks
    /// refuses the first.
    pub failed: Vec<Unmasked>,
    /// `FLP0176` with every first mask chosen here, when there is one.
    pub note: Option<Diagnostic>,
}

/// What one layer and axis of the plan needs.
enum Group {
    /// The rules gave every mask.
    Given,
    /// The first mask of the cycle of the one pattern, and whether the cell pins decide it.
    Chosen(NonZeroU8, bool),
}

/// The masks of the patterns `group` of `l` along `lattice.dir`, or why there are none.
/// `lattice` holds the first pattern.
fn group_masks(
    libs: &LibSet,
    rows: &[SiteRow<'_>],
    name: &str,
    group: &[TrackPattern],
    lattice: Lattice,
) -> Result<Group, Diagnostic> {
    let (axis, masks) = (name_of(lattice.dir), lattice.masks);
    if group.iter().all(|p| p.mask.is_some()) {
        let twice = group.iter().enumerate().any(|(k, a)| {
            group[..k]
                .iter()
                .any(|b| (a.start, a.count, a.step) == (b.start, b.count, b.step))
        });
        return if twice {
            Err(Diagnostic::new(
                codes::BAD_TRACK_MASK,
                format!(
                    "two track rules of {name} give the same {axis} tracks with different masks"
                ),
            ))
        } else {
            Ok(Group::Given)
        };
    }
    if group.len() > 1 {
        return Err(Diagnostic::new(
            codes::TRACK_MASK_PATTERNS,
            format!(
                "layer {name} has {masks} masks and {} patterns of {axis} tracks; give every one of its rules {}_mask",
                group.len(),
                axis.to_ascii_lowercase()
            ),
        ));
    }
    // A pattern with no step has no cycle to choose.
    if lattice.pattern.step <= 0 {
        return Ok(Group::Chosen(NonZeroU8::MIN, false));
    }
    match first_mask(libs, rows, lattice) {
        Ok(found) => Ok(Group::Chosen(
            found.unwrap_or(NonZeroU8::MIN),
            found.is_some(),
        )),
        Err(Conflict { one, other }) => Err(Diagnostic::new(
            codes::NO_TRACK_MASK,
            format!(
                "no first mask of the {axis} tracks of layer {name} agrees with the cell pins: pin {} of cell {} on a {:?} row needs mask {}, and pin {} of cell {} on a {:?} row needs mask {}",
                one.pin,
                one.cell,
                one.orient,
                one.first,
                other.pin,
                other.cell,
                other.orient,
                other.first
            ),
        )),
    }
}

/// Gives every planned pattern of a layer with several masks its mask data, where the rules
/// gave none.
#[must_use]
pub fn assign(libs: &LibSet, rows: &[SiteRow<'_>], planned: &mut [PlannedTracks]) -> Masked {
    let mut out = Masked::default();
    let mut chosen = Vec::new();
    let mut done: Vec<(LayerId, TrackDir)> = Vec::new();
    for i in 0..planned.len() {
        let (layer, dir) = (planned[i].layer, planned[i].dir);
        let Some(l) = libs.layers().get(layer.index()) else {
            continue;
        };
        let masks = l.mask_count();
        if masks < 2 || done.contains(&(layer, dir)) {
            continue;
        }
        done.push((layer, dir));
        let group: Vec<TrackPattern> = planned
            .iter()
            .filter(|t| t.layer == layer && t.dir == dir)
            .map(|t| t.pattern)
            .collect();
        let lattice = Lattice {
            layer,
            dir,
            pattern: planned[i].pattern,
            masks,
        };
        match group_masks(libs, rows, &l.name, &group, lattice) {
            Ok(Group::Given) => {}
            Ok(Group::Chosen(first, by_pins)) => {
                planned[i].pattern.mask = Some(TrackMask { first, same: false });
                let why = if by_pins {
                    "the one that agrees with the cell pins"
                } else {
                    "no cell pin lies on these tracks"
                };
                chosen.push(format!("{} {} mask {first} ({why})", l.name, name_of(dir)));
            }
            Err(why) => out.failed.push(Unmasked { layer, dir, why }),
        }
    }
    if !chosen.is_empty() {
        out.note = Some(Diagnostic::new(
            codes::CHOSEN_TRACK_MASKS,
            format!(
                "first track masks chosen, cycling from there: {}",
                chosen.join(", ")
            ),
        ));
    }
    out
}

/// [`assign`] for tracks that go into a design: the first layer without masks is the error, and
/// the note comes back.
///
/// # Errors
/// `FLP0174`, `FLP0175` or `FLP0177`.
pub fn assign_all(
    libs: &LibSet,
    rows: &[SiteRow<'_>],
    planned: &mut [PlannedTracks],
) -> Result<Option<Diagnostic>, Diagnostic> {
    let out = assign(libs, rows, planned);
    match out.failed.into_iter().next() {
        Some(f) => Err(f.why),
        None => Ok(out.note),
    }
}

/// [`assign`] for the file of a trial placement: a layer and axis without masks loses its
/// tracks, each with the warning `FLP0178`.
#[must_use]
pub fn assign_or_leave_out(
    libs: &LibSet,
    rows: &[SiteRow<'_>],
    planned: &mut Vec<PlannedTracks>,
) -> Vec<Diagnostic> {
    let out = assign(libs, rows, planned);
    let mut notes: Vec<Diagnostic> = out.note.into_iter().collect();
    for f in out.failed {
        planned.retain(|p| (p.layer, p.dir) != (f.layer, f.dir));
        notes.push(Diagnostic::new(
            codes::TRIAL_NO_TRACK_MASK,
            format!(
                "the trial placement file has no tracks on this layer and axis: {}",
                f.why.message
            ),
        ));
    }
    notes
}

#[cfg(test)]
mod tests;
