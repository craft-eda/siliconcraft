//! The core ring and the straps from the core supply pads to it.
//!
//! A ring is one band per net round the region of its strategy, the first net innermost. The
//! sides of one axis are one strategy on one layer, so the executor makes the vias of the
//! corners as it makes those of a crossing of straps. The straps start on a shape of the pad
//! pin of a core supply pad (a supply pad whose role is core power or core ground), on the side
//! of the pad that faces the core, and end at the far edge of the band of their net.
//!
//! Work: the ring is four bands per net, tested against an index of the blockers of the layer
//! and of the shapes of the I/O cells on it; the straps are one task per pad, in pad order, each
//! trying a few places inside its pin shapes. The serial parts are the bands (edit-sized: four
//! per net) and the merge of the results in pad order. Peak memory is the bands, the shapes of
//! the I/O cells on one layer and the straps of one pad per thread.

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{LibCellId, NetId};
use sc_db::library::LayerKind;
use sc_db::{Design, LibSet, RouteShape, Seg};
use sc_pins::io::SupplyRole;

use super::build::path;
use super::data::{Axis, Strategy};
use super::geom::{Index, overlap, place_rect};
use crate::codes;
use crate::pads::Box4;
use crate::ring::Kind;

fn fit(v: i64) -> Option<Dbu> {
    Dbu::try_from(v).ok()
}

/// The four bands of a ring side axis of net `i` (0 is the innermost): the rectangle that the
/// band of net index `i` covers on each side of `axis`, `[low or left, high or right]`.
///
/// `None` when a coordinate leaves the database range.
#[allow(
    clippy::too_many_arguments,
    clippy::many_single_char_names,
    reason = "the numbers of one ring pattern, the coordinates"
)]
#[must_use]
pub fn bands(
    axis: Axis,
    width: Dbu,
    cross_width: Dbu,
    spacing: Dbu,
    offset: Dbu,
    region: Rect,
    i: usize,
) -> Option<[Rect; 2]> {
    let i = i64::try_from(i).ok()?;
    let (w, cw, s, o) = (
        i64::from(width),
        i64::from(cross_width),
        i64::from(spacing),
        i64::from(offset),
    );
    let d = o + i * (w + s);
    let reach = o + i * (cw + s) + cw;
    let (lo, hi) = (region.lo, region.hi);
    let rect = |x0: i64, y0: i64, x1: i64, y1: i64| -> Option<Rect> {
        Some(Rect {
            lo: Point {
                x: fit(x0)?,
                y: fit(y0)?,
            },
            hi: Point {
                x: fit(x1)?,
                y: fit(y1)?,
            },
        })
    };
    let (lx, ly, hx, hy) = (
        i64::from(lo.x),
        i64::from(lo.y),
        i64::from(hi.x),
        i64::from(hi.y),
    );
    match axis {
        Axis::Vertical => Some([
            rect(lx - d - w, ly - reach, lx - d, hy + reach)?,
            rect(hx + d, ly - reach, hx + d + w, hy + reach)?,
        ]),
        Axis::Horizontal => Some([
            rect(lx - reach, ly - d - w, hx + reach, ly - d)?,
            rect(lx - reach, hy + d, hx + reach, hy + d + w)?,
        ]),
    }
}

/// The numbers of a core ring pattern.
#[derive(Clone, Copy, Debug)]
pub(super) struct RingNumbers {
    /// The layer of the left and right sides.
    pub layer_v: u32,
    /// The layer of the bottom and top sides.
    pub layer_h: u32,
    /// The band width of the left and right sides.
    pub width_v: Dbu,
    /// The band width of the bottom and top sides.
    pub width_h: Dbu,
    /// The gap between the bands of two nets.
    pub spacing: Dbu,
    /// From the region edge to the inner edge of the first band.
    pub offset: Dbu,
}

/// The paths of the whole ring: the left and right sides on their layer, then the bottom and top
/// sides on theirs, each per net in net order with the lower or left side first. A side runs to
/// the outer edge of the crossing bands of its net, so the corners are full squares.
///
/// # Errors
/// The errors of [`side_paths`].
pub(super) fn ring_paths(
    d: &Design,
    libs: &LibSet,
    s: &Strategy,
    n: RingNumbers,
    region: Rect,
    nets: &[NetId],
    blockers: (&[Rect], &[Rect]),
) -> Result<Vec<(usize, Seg)>, Diagnostic> {
    let mut out = side_paths(
        d,
        libs,
        s,
        (n.layer_v, Axis::Vertical, n.width_v, n.width_h),
        (n.spacing, n.offset),
        region,
        nets,
        blockers.0,
    )?;
    out.extend(side_paths(
        d,
        libs,
        s,
        (n.layer_h, Axis::Horizontal, n.width_h, n.width_v),
        (n.spacing, n.offset),
        region,
        nets,
        blockers.1,
    )?);
    Ok(out)
}

/// The paths of the sides of a ring along `axis`: per net and side one path on `layer`, in net
/// order, the lower or left side first. `side` is the layer, the axis, the band width of these
/// sides and the band width of the other sides; `gap` is the spacing and the offset.
///
/// # Errors
/// `FLP0133` for a band outside the die or the database range, `FLP0134` for a band that a
/// blocker cuts, `FLP0147` for a band that overlaps a shape of an I/O cell on its layer.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the numbers of one ring pattern, the checks of its bands"
)]
fn side_paths(
    d: &Design,
    libs: &LibSet,
    s: &Strategy,
    side: (u32, Axis, Dbu, Dbu),
    gap: (Dbu, Dbu),
    region: Rect,
    nets: &[NetId],
    blockers: &[Rect],
) -> Result<Vec<(usize, Seg)>, Diagnostic> {
    let (layer, axis, width, cross_width) = side;
    let (spacing, offset) = gap;
    let lname = libs
        .layers()
        .get(layer as usize)
        .map_or_else(|| format!("#{layer}"), |l| l.name.clone());
    let mut rects = Vec::new();
    for (i, _) in nets.iter().enumerate() {
        let Some(b) = bands(axis, width, cross_width, spacing, offset, region, i) else {
            return Err(Diagnostic::new(
                codes::RING_OFF_DIE,
                format!(
                    "strategy `{}`: the ring band of net `{}` on `{lname}` leaves the coordinate range",
                    s.name, s.nets[i]
                ),
            ));
        };
        for r in b {
            if let Some(die) = d.die
                && (r.lo.x < die.lo.x
                    || r.lo.y < die.lo.y
                    || r.hi.x > die.hi.x
                    || r.hi.y > die.hi.y)
            {
                return Err(Diagnostic::new(
                    codes::RING_OFF_DIE,
                    format!(
                        "strategy `{}`: the ring band of net `{}` on `{lname}` at ({}, {}) to ({}, {}) leaves the die; the offset or the widths are too large",
                        s.name, s.nets[i], r.lo.x, r.lo.y, r.hi.x, r.hi.y
                    ),
                ));
            }
            rects.push((i, r));
        }
    }
    // A blocker (a routing blockage or a shape of a placed block) cuts a band, so the ring would
    // not close; a shape of an I/O cell on the layer of the band is a cell on the ring. Both are
    // found by an index over the rectangles, so the cost follows the bands and what is near them.
    let blocked = Index::new(blockers.iter().enumerate().map(|(k, r)| (*r, k)));
    for &(i, r) in &rects {
        if let Some(&k) = blocked
            .query(&r, |a, b| overlap(a, b).is_some())
            .iter()
            .min()
        {
            let b = blockers[k];
            return Err(Diagnostic::new(
                codes::RING_BLOCKED,
                format!(
                    "strategy `{}`: the ring band of net `{}` on `{lname}` at ({}, {}) meets a blockage or a macro shape at ({}, {}), so the ring would not close",
                    s.name, s.nets[i], r.lo.x, r.lo.y, b.lo.x, b.lo.y
                ),
            ));
        }
    }
    let cells = cell_shapes(d, libs, layer)?;
    let cell_ix = Index::new(cells.iter().enumerate().map(|(k, c)| (c.1, k)));
    for &(i, r) in &rects {
        if let Some(k) = cell_ix
            .query(&r, |a, b| overlap(a, b).is_some())
            .into_iter()
            .min_by(|&a, &b| cells[a].0.cmp(&cells[b].0).then(a.cmp(&b)))
        {
            return Err(Diagnostic::new(
                codes::RING_ON_CELL,
                format!(
                    "strategy `{}`: the ring band of net `{}` on `{lname}` at ({}, {}) overlaps a shape of the I/O cell {} on that layer",
                    s.name, s.nets[i], r.lo.x, r.lo.y, cells[k].0
                ),
            ));
        }
    }
    let shape = RouteShape::Ring;
    Ok(rects
        .into_iter()
        .map(|(i, r)| {
            let (a, b) = match axis {
                Axis::Vertical => {
                    let c = r.lo.x + width / 2;
                    (Point { x: c, y: r.lo.y }, Point { x: c, y: r.hi.y })
                }
                Axis::Horizontal => {
                    let c = r.lo.y + width / 2;
                    (Point { x: r.lo.x, y: c }, Point { x: r.hi.x, y: c })
                }
            };
            (i, path(nets[i], layer, a, b, width, shape))
        })
        .collect())
}

/// The shapes on `layer` of the I/O cells of the ring (pads, corners and fillers), placed, with the
/// instance name, in ring order. Empty without I/O rules. The standard cells and the macros are
/// not here: a standard cell draws no wire on the layers of a ring, and the shapes of macros
/// are the blockers of the layer.
fn cell_shapes(d: &Design, libs: &LibSet, layer: u32) -> Result<Vec<(String, Rect)>, Diagnostic> {
    let Some(top) = d.top else {
        return Ok(Vec::new());
    };
    let Some(record) = sc_pins::record_of(d) else {
        return Ok(Vec::new());
    };
    let Some(io) = record.io.as_ref() else {
        return Ok(Vec::new());
    };
    let ring = crate::ring::collect(d, libs, top, io, &record.made, &[])?;
    let mut out = Vec::new();
    for c in ring.pads.iter().chain(&ring.made) {
        let m = libs.master(c.cell);
        let (Some(x), Some(y)) = (fit(c.b.0), fit(c.b.1)) else {
            continue;
        };
        let at = Point { x, y };
        let shapes = m
            .obstructions
            .iter()
            .chain(m.pins.iter().flat_map(|p| p.shapes.iter()));
        for sh in shapes.filter(|sh| sh.layer.raw() == layer) {
            if let Some(r) = place_rect(sh.rect, m.size, c.orient, at) {
                out.push((c.name.clone(), r));
            }
        }
    }
    Ok(out)
}

/// A core supply pad: a placed supply pad of the role core power or core ground.
#[derive(Debug, Clone)]
pub struct CorePad {
    /// The instance name.
    pub name: String,
    /// The role.
    pub role: SupplyRole,
    /// The net of the role, from `io_supply_nets`.
    pub net: String,
    /// The guide of the pad.
    pub guide: &'static str,
    /// The box of the pad.
    pub b: Box4,
    /// The orientation.
    pub orient: Orient,
    /// The cell.
    pub cell: LibCellId,
    /// The indexes of the pins of the master that are on the net of the role.
    pub pins: Vec<usize>,
}

/// The core supply pads of the design in rule order, or `None` when the design has no I/O
/// rules. A pad is the supply pad of an `io_supply` row that is placed; the pins are those the
/// chip nets of `io_ring_nets` put on the net of its role.
///
/// # Errors
/// The errors of [`crate::ring::collect`].
pub fn core_pads(
    d: &Design,
    libs: &LibSet,
    top: sc_core::id::ModuleId,
) -> Result<Option<Vec<CorePad>>, Diagnostic> {
    let Some(record) = sc_pins::record_of(d) else {
        return Ok(None);
    };
    let Some(io) = record.io.as_ref() else {
        return Ok(None);
    };
    let ring = crate::ring::collect(d, libs, top, io, &record.made, &[])?;
    let mut out = Vec::new();
    for p in &ring.pads {
        let (Kind::Supply(role), Some(guide)) = (p.kind, p.guide) else {
            continue;
        };
        if !matches!(role, SupplyRole::CorePower | SupplyRole::CoreGround) {
            continue;
        }
        let Some(net) = io.net(role) else { continue };
        let m = libs.master(p.cell);
        let pins: Vec<usize> = m
            .pins
            .iter()
            .enumerate()
            .filter(|(_, pin)| io.ring_net(&pin.name) == Some(net))
            .map(|(k, _)| k)
            .collect();
        // The rules refuse this when they are read (`PIN0066`); it is the same finding for rules
        // that no longer fit the library.
        if pins.is_empty() {
            return Err(Diagnostic::new(
                sc_pins::codes::IO_ROLE_NOT_REACHED,
                format!(
                    "the cell {} of the core supply pad {} has no pin on the net `{net}` of its role; the stored I/O rules do not fit the library",
                    m.name, p.name
                ),
            ));
        }
        out.push(CorePad {
            name: p.name.clone(),
            role,
            net: net.to_owned(),
            guide,
            b: p.b,
            orient: p.orient,
            cell: p.cell,
            pins,
        });
    }
    Ok(Some(out))
}

/// The shapes of the pins of a core pad on routing layers, placed: layer and rectangle, in pin
/// then shape order.
#[must_use]
pub fn pad_shapes(libs: &LibSet, pad: &CorePad) -> Vec<(u32, Rect)> {
    let m = libs.master(pad.cell);
    let (Some(x), Some(y)) = (fit(pad.b.0), fit(pad.b.1)) else {
        return Vec::new();
    };
    let at = Point { x, y };
    let mut out = Vec::new();
    for &k in &pad.pins {
        for s in &m.pins[k].shapes {
            if libs.layers().get(s.layer.index()).map(|l| l.kind) != Some(LayerKind::Routing) {
                continue;
            }
            if let Some(r) = place_rect(s.rect, m.size, pad.orient, at) {
                out.push((s.layer.raw(), r));
            }
        }
    }
    out
}

/// The direction from a pad to the core: the axis it runs along (`true` is y) and the sign.
fn toward_core(guide: &str) -> (bool, i64) {
    match guide {
        "bottom" => (true, 1),
        "top" => (true, -1),
        "left" => (false, 1),
        _ => (false, -1),
    }
}

/// Whether a placed pin shape reaches the side of its pad that faces the core.
fn reaches_core(guide: &str, b: Box4, r: &Rect) -> bool {
    match guide {
        "bottom" => i64::from(r.hi.y) >= b.3,
        "top" => i64::from(r.lo.y) <= b.1,
        "left" => i64::from(r.hi.x) >= b.2,
        _ => i64::from(r.lo.x) <= b.0,
    }
}

/// What the pad straps meet besides the pad: the blockers of the strap layer, the ring bands and
/// the test of a free place.
pub(super) struct Meets<'a> {
    /// The blockers of the layer of the straps (routing blockages, the blockages of the
    /// strategy and the shapes of placed blocks).
    pub blockers: &'a [Rect],
    /// The ring bands: net, layer, rectangle.
    pub rings: &'a [(NetId, u32, Rect)],
    /// Whether a strap of a net (its rectangle) with its stack of vias to the band (layer and
    /// rectangle) touches no shape or via metal of another net on any layer it uses.
    pub free: &'a (dyn Fn(NetId, &Rect, u32, &Rect) -> bool + Sync),
}

/// Merges the shapes of one pin on one layer: a shape inside another goes, and two shapes with
/// the same extent on one axis that touch or overlap on the other become one. What is left is
/// sorted, so a pin drawn in pieces gets one strap per piece of metal, not one per rectangle.
#[must_use]
pub fn merge_shapes(mut v: Vec<Rect>) -> Vec<Rect> {
    v.sort_unstable_by_key(|r| (r.lo.x, r.lo.y, r.hi.x, r.hi.y));
    v.dedup();
    loop {
        let mut changed = false;
        'scan: for a in 0..v.len() {
            for b in a + 1..v.len() {
                let (p, q) = (v[a], v[b]);
                let inside = |x: &Rect, y: &Rect| {
                    y.lo.x <= x.lo.x && y.lo.y <= x.lo.y && x.hi.x <= y.hi.x && x.hi.y <= y.hi.y
                };
                let same_x = p.lo.x == q.lo.x && p.hi.x == q.hi.x;
                let same_y = p.lo.y == q.lo.y && p.hi.y == q.hi.y;
                let merged = if inside(&p, &q) {
                    Some(q)
                } else if inside(&q, &p) {
                    Some(p)
                } else if (same_x && p.lo.y <= q.hi.y && q.lo.y <= p.hi.y)
                    || (same_y && p.lo.x <= q.hi.x && q.lo.x <= p.hi.x)
                {
                    Some(p.union(&q))
                } else {
                    None
                };
                if let Some(m) = merged {
                    v[a] = m;
                    v.remove(b);
                    changed = true;
                    break 'scan;
                }
            }
        }
        if !changed {
            break;
        }
    }
    v.sort_unstable_by_key(|r| (r.lo.x, r.lo.y, r.hi.x, r.hi.y));
    v
}

/// The straps of the pads of a strategy with the notes of the shapes that keep none.
type PadResult = Result<(Vec<(usize, Seg)>, Vec<Diagnostic>), Diagnostic>;

/// The paths of the pad straps of a strategy: for each core pad whose net is one of `nets`, one
/// strap per merged pin shape that reaches the core side, with the notes of the shapes that
/// keep none.
///
/// A strap sits where its stack of vias to the ring band touches nothing of another net: it
/// starts at the middle of its shape and slides inside the shape, to either side, in steps of a
/// quarter of its width, to the nearest place that is free. A shape with none is left out (a
/// note); a pad that keeps no strap is an error. The grid of the other net is never cut.
///
/// # Errors
/// `FLP0135` without such a pad, `FLP0137` for a pad whose pins have no shape to start on,
/// `FLP0138` without a band on the side of the pad, `FLP0139` for a strap that meets a blocker,
/// `FLP0145` for a pad that keeps no strap.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the inputs of one pattern, the checks of one pad, the coordinates"
)]
pub(super) fn pad_paths(
    d: &Design,
    libs: &LibSet,
    s: &Strategy,
    layer: u32,
    width: Dbu,
    region: Rect,
    nets: &[NetId],
    meets: &Meets<'_>,
) -> PadResult {
    let top = d
        .top
        .ok_or_else(|| Diagnostic::new(codes::NO_TOP, "the design has no top module"))?;
    let lname = libs
        .layers()
        .get(layer as usize)
        .map_or_else(|| format!("#{layer}"), |l| l.name.clone());
    let pads: Vec<(usize, CorePad)> = core_pads(d, libs, top)?
        .unwrap_or_default()
        .into_iter()
        .filter_map(|p| s.nets.iter().position(|n| *n == p.net).map(|ix| (ix, p)))
        .collect();
    if pads.is_empty() {
        return Err(Diagnostic::new(
            codes::PAD_STRAP_NO_PADS,
            format!(
                "strategy `{}`: the design has no placed core supply pad on the nets {}; the rules give core supply pads with `io_supply` rows, their nets with `io_supply_nets`",
                s.name,
                s.nets.join(", ")
            ),
        ));
    }
    let half = i64::from(width) / 2;
    let step = (i64::from(width) / 4).max(1);
    let per_pad: Vec<PadResult> = pads
        .par_iter()
        .map(|(ix, pad)| -> PadResult {
            let (ix, net) = (*ix, nets[*ix]);
            let range = |what: &str| {
                Diagnostic::new(
                    codes::PAD_NO_SHAPE,
                    format!(
                        "strategy `{}`: a coordinate of the strap of the pad {} ({what}) leaves the database range",
                        s.name, pad.name
                    ),
                )
            };
            let (along_y, sign) = toward_core(pad.guide);
            let on_layer: Vec<Rect> = pad_shapes(libs, pad)
                .into_iter()
                .filter(|(l, _)| *l == layer)
                .map(|(_, r)| r)
                .collect();
            let shapes = merge_shapes(on_layer);
            let seen = shapes.len();
            let core_edge = match (along_y, sign > 0) {
                (true, true) => i64::from(region.lo.y),
                (true, false) => i64::from(region.hi.y),
                (false, true) => i64::from(region.lo.x),
                (false, false) => i64::from(region.hi.x),
            };
            let mut reach = 0usize;
            let mut made = Vec::new();
            let mut notes = Vec::new();
            let (mut no_ring, mut blocked_at, mut taken) = (0usize, None, 0usize);
            let mut blocked_shapes = 0usize;
            for r in shapes {
                if !reaches_core(pad.guide, pad.b, &r) {
                    continue;
                }
                let (lo, hi, mid) = if along_y {
                    (
                        i64::from(r.lo.x),
                        i64::from(r.hi.x),
                        (i64::from(r.lo.y) + i64::from(r.hi.y)).div_euclid(2),
                    )
                } else {
                    (
                        i64::from(r.lo.y),
                        i64::from(r.hi.y),
                        (i64::from(r.lo.x) + i64::from(r.hi.x)).div_euclid(2),
                    )
                };
                if lo + half > hi - half {
                    continue;
                }
                reach += 1;
                // The centres the strap may have in this shape: the middle, then outwards.
                let c0 = (lo + hi).div_euclid(2).clamp(lo + half, hi - half);
                let mut centres = vec![c0];
                let mut k = 1;
                while c0 + k * step <= hi - half || c0 - k * step >= lo + half {
                    if c0 + k * step <= hi - half {
                        centres.push(c0 + k * step);
                    }
                    if c0 - k * step >= lo + half {
                        centres.push(c0 - k * step);
                    }
                    k += 1;
                }
                let mut kept = false;
                let mut had_band = false;
                let mut not_free = false;
                let mut shape_blocked = false;
                for c in centres {
                    // The band of the net on the side of the pad that covers the strap.
                    let band = meets
                        .rings
                        .iter()
                        .filter(|(n, _, _)| *n == net)
                        .find_map(|&(_, bl, b)| {
                            let (blo, bhi, shape_ok) = if along_y {
                                (i64::from(b.lo.x), i64::from(b.hi.x), b.width() >= b.height())
                            } else {
                                (i64::from(b.lo.y), i64::from(b.hi.y), b.width() < b.height())
                            };
                            if !shape_ok || blo > c - half || bhi < c + half {
                                return None;
                            }
                            let (near, far) = if along_y {
                                (i64::from(b.lo.y), i64::from(b.hi.y))
                            } else {
                                (i64::from(b.lo.x), i64::from(b.hi.x))
                            };
                            // On the pad side of the core, and ahead of the start.
                            let ok = if sign > 0 {
                                far <= core_edge && far > mid
                            } else {
                                near >= core_edge && near < mid
                            };
                            ok.then_some((bl, b, if sign > 0 { far } else { near }))
                        });
                    let Some((band_layer, band_rect, end)) = band else {
                        continue;
                    };
                    had_band = true;
                    let (cc, mm, ee) = (
                        fit(c).ok_or_else(|| range("centre"))?,
                        fit(mid).ok_or_else(|| range("start"))?,
                        fit(end).ok_or_else(|| range("end"))?,
                    );
                    let (a, b) = if along_y {
                        (Point { x: cc, y: mm }, Point { x: cc, y: ee })
                    } else {
                        (Point { x: mm, y: cc }, Point { x: ee, y: cc })
                    };
                    let seg = path(net, layer, a, b, width, RouteShape::IoWire);
                    let Some(rect) = sc_db::seg_rect(&seg) else {
                        return Err(range("rectangle"));
                    };
                    if meets.blockers.iter().any(|x| overlap(x, &rect).is_some()) {
                        blocked_at.get_or_insert(c);
                        shape_blocked = true;
                        continue;
                    }
                    if !(meets.free)(net, &rect, band_layer, &band_rect) {
                        not_free = true;
                        continue;
                    }
                    made.push((ix, seg));
                    kept = true;
                    break;
                }
                if !kept {
                    if had_band && !not_free && shape_blocked {
                        blocked_shapes += 1;
                    } else if had_band {
                        taken += 1;
                        notes.push(Diagnostic::new(
                            codes::PAD_STRAP_DROPPED,
                            format!(
                                "strategy `{}`: the pin shape of the pad {} at ({}, {}) to ({}, {}) on `{lname}` has no place for a strap of {} DBU that touches nothing of another net, so it gets none",
                                s.name, pad.name, r.lo.x, r.lo.y, r.hi.x, r.hi.y, width
                            ),
                        ));
                    } else {
                        no_ring += 1;
                    }
                }
            }
            if made.is_empty() {
                if reach > 0 && no_ring == reach {
                    return Err(Diagnostic::new(
                        codes::PAD_STRAP_NO_RING,
                        format!(
                            "strategy `{}`: no ring band of net `{}` on the {} side of the core lies between the pad {} and the core and covers a strap; build the ring strategies first",
                            s.name, pad.net, pad.guide, pad.name
                        ),
                    ));
                }
                if let (Some(c), 0, true) = (blocked_at, taken, blocked_shapes > 0) {
                    return Err(Diagnostic::new(
                        codes::PAD_STRAP_BLOCKED,
                        format!(
                            "strategy `{}`: the strap of the pad {} at {c} on `{lname}` meets a blockage or a macro shape",
                            s.name, pad.name
                        ),
                    ));
                }
                if taken > 0 {
                    return Err(Diagnostic::new(
                        codes::STACK_ON_OTHER_NET,
                        format!(
                            "strategy `{}`: the pad {} has no strap of {} DBU on `{lname}` that touches nothing of another net: each of its {taken} pin shapes is covered by shapes or via metal of another net on a layer of the stack to the ring",
                            s.name, pad.name, width
                        ),
                    ));
                }
                return Err(Diagnostic::new(
                    codes::PAD_NO_SHAPE,
                    format!(
                        "strategy `{}`: no shape of the pins of the pad {} ({}) on `{lname}` can start a strap of {} DBU: {seen} shapes on the layer, {reach} reach the side that faces the core, none is wide enough",
                        s.name,
                        pad.name,
                        libs.master(pad.cell).name,
                        width
                    ),
                ));
            }
            Ok((made, notes))
        })
        .collect();
    let mut out = Vec::new();
    let mut notes = Vec::new();
    for r in per_pad {
        let (m, n) = r?;
        out.extend(m);
        notes.extend(n);
    }
    Ok((out, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect {
            lo: Point { x: x0, y: y0 },
            hi: Point { x: x1, y: y1 },
        }
    }

    /// Region (1000, 1000) to (5000, 4000), bands of 20 (sides along y) and 40 (sides along x),
    /// 10 between nets, 100 from the region; the numbers worked out by hand.
    #[test]
    fn the_bands_of_a_ring_close_at_the_corners() {
        let region = r(1000, 1000, 5000, 4000);
        // Net 0 starts 100 out; the band of the other axis is 40 wide, so a side ends 140 beyond.
        let v0 = bands(Axis::Vertical, 20, 40, 10, 100, region, 0).unwrap();
        assert_eq!(v0, [r(880, 860, 900, 4140), r(5100, 860, 5120, 4140)]);
        // Net 1 is one band and one gap further out: 130 for the side, 100 + 50 + 40 for the end.
        let v1 = bands(Axis::Vertical, 20, 40, 10, 100, region, 1).unwrap();
        assert_eq!(v1, [r(850, 810, 870, 4190), r(5130, 810, 5150, 4190)]);
        // The sides along x of the same ring: 40 wide, ends 120 beyond (100 + the 20 of the
        // other axis).
        let h0 = bands(Axis::Horizontal, 40, 20, 10, 100, region, 0).unwrap();
        assert_eq!(h0, [r(880, 860, 5120, 900), r(880, 4100, 5120, 4140)]);
        let h1 = bands(Axis::Horizontal, 40, 20, 10, 100, region, 1).unwrap();
        assert_eq!(h1, [r(850, 810, 5150, 850), r(850, 4150, 5150, 4190)]);
        // The two axes meet: the corner of net 0 is a square of 20 by 40.
        let corner = overlap(&v0[0], &h0[0]).unwrap();
        assert_eq!((corner.width(), corner.height()), (20, 40));
        // Net 1 is outside net 0: the whole ring of net 1 contains the ring of net 0.
        assert!(v1[0].lo.x < v0[0].lo.x && h1[0].lo.y < h0[0].lo.y);
    }

    #[test]
    fn a_pin_drawn_in_pieces_is_one_shape_per_piece_of_metal() {
        // An equal shape, a shape inside another, and two shapes of one extent that touch.
        let v = vec![
            r(0, 0, 10, 10),
            r(0, 0, 10, 10),
            r(2, 2, 5, 5),
            r(0, 10, 10, 20),
            r(0, 25, 10, 30),
            r(20, 0, 30, 4),
        ];
        assert_eq!(
            merge_shapes(v),
            [r(0, 0, 10, 20), r(0, 25, 10, 30), r(20, 0, 30, 4)]
        );
        // The same along x, and shapes that overlap but differ in extent stay two.
        assert_eq!(
            merge_shapes(vec![r(0, 0, 4, 8), r(4, 0, 9, 8)]),
            [r(0, 0, 9, 8)]
        );
        assert_eq!(
            merge_shapes(vec![r(0, 0, 10, 10), r(5, 5, 15, 15)]),
            [r(0, 0, 10, 10), r(5, 5, 15, 15)]
        );
        assert_eq!(merge_shapes(Vec::new()), Vec::<Rect>::new());
    }

    #[test]
    fn a_band_that_leaves_the_coordinate_range_is_none() {
        let region = r(-2_147_483_000, 0, 5000, 4000);
        assert!(bands(Axis::Vertical, 20, 40, 10, 100_000, region, 0).is_none());
    }

    #[test]
    fn a_pad_strap_starts_on_the_core_side_of_the_pad() {
        let b = (0i64, 0i64, 80i64, 200i64);
        let at = |x0, y0, x1, y1| r(x0, y0, x1, y1);
        // On the bottom guide the shape must reach the top edge of the box.
        assert!(reaches_core("bottom", b, &at(10, 190, 30, 200)));
        assert!(!reaches_core("bottom", b, &at(10, 0, 30, 10)));
        assert!(reaches_core("top", b, &at(10, 0, 30, 10)));
        assert!(!reaches_core("top", b, &at(10, 190, 30, 200)));
        assert!(reaches_core("left", b, &at(70, 10, 80, 30)));
        assert!(reaches_core("right", b, &at(0, 10, 10, 30)));
        assert!(!reaches_core("right", b, &at(70, 10, 80, 30)));
        assert_eq!(toward_core("bottom"), (true, 1));
        assert_eq!(toward_core("right"), (false, -1));
    }
}
