//! The core ring and the straps from the core supply pads to it.
//!
//! A ring is one band per net round the region of its strategy, the first net innermost. The
//! sides of one axis are one strategy on one layer, so the executor makes the vias of the
//! corners as it makes those of a crossing of straps. The straps start on a shape of the pad
//! pin of a core supply pad (a supply pad whose role is core power or core ground), on the side
//! of the pad that faces the core, and end at the far edge of the band of their net.
//!
//! Work: the ring is four bands per net and an overlap test of those bands against the
//! instances, in parallel over the instance table; the straps are one task per pad, in pad
//! order. The serial parts are the bands (edit-sized: four per net) and the merge of the
//! results in pad order. Peak memory is the bands and the straps of one pad per thread.

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{InstId, LibCellId, NetId};
use sc_core::names::NameLookup;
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

/// The paths of the sides of a ring along `axis`: per net and side one path on `layer`, in net
/// order, the lower or left side first.
///
/// # Errors
/// `FLP0133` for a band outside the die or the database range, `FLP0134` for a band that a
/// blocker cuts or a placed instance overlaps.
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    reason = "the numbers of one ring pattern, the checks of its bands"
)]
pub(super) fn ring_paths(
    d: &Design,
    libs: &LibSet,
    s: &Strategy,
    layer: u32,
    axis: Axis,
    width: Dbu,
    cross_width: Dbu,
    spacing: Dbu,
    offset: Dbu,
    region: Rect,
    nets: &[NetId],
    blockers: &[Rect],
) -> Result<Vec<(usize, Seg)>, Diagnostic> {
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
    // A blocker cuts a band; an instance under a band is a cell on the ring.
    for &(i, r) in &rects {
        let cuts: Vec<(Dbu, Dbu)> = blockers
            .iter()
            .filter_map(|b| overlap(b, &r))
            .map(|b| match axis {
                Axis::Vertical => (b.lo.y, b.hi.y),
                Axis::Horizontal => (b.lo.x, b.hi.x),
            })
            .collect();
        if !cuts.is_empty() {
            return Err(Diagnostic::new(
                codes::RING_BLOCKED,
                format!(
                    "strategy `{}`: the ring band of net `{}` on `{lname}` at ({}, {}) meets a blockage or a macro shape, so the ring would not close",
                    s.name, s.nets[i], r.lo.x, r.lo.y
                ),
            ));
        }
    }
    if let Some(top) = d.top {
        let hit: Option<(usize, String)> = (0..d.insts.len())
            .into_par_iter()
            .filter(|&k| *d.insts.alive.get(k) && *d.insts.parent.get(k) == top)
            .filter_map(|k| {
                let (b, _, _) = crate::ring::placed(d, libs, InstId::new(k))?;
                let ib = Rect {
                    lo: Point {
                        x: fit(b.0)?,
                        y: fit(b.1)?,
                    },
                    hi: Point {
                        x: fit(b.2)?,
                        y: fit(b.3)?,
                    },
                };
                rects.iter().find_map(|&(i, r)| {
                    overlap(&r, &ib).map(|_| (i, d.name(*d.insts.name.get(k)).to_owned()))
                })
            })
            .collect::<Vec<_>>()
            .into_iter()
            .min_by(|a, b| a.1.cmp(&b.1));
        if let Some((i, name)) = hit {
            return Err(Diagnostic::new(
                codes::RING_BLOCKED,
                format!(
                    "strategy `{}`: the ring band of net `{}` on `{lname}` overlaps the instance {name}",
                    s.name, s.nets[i]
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
        let Kind::Supply(role) = p.kind else { continue };
        if !matches!(role, SupplyRole::CorePower | SupplyRole::CoreGround) {
            continue;
        }
        let Some(net) = io.net(role) else { continue };
        let m = libs.master(p.cell);
        let pins = m
            .pins
            .iter()
            .enumerate()
            .filter(|(_, pin)| io.ring_net(&pin.name) == Some(net))
            .map(|(k, _)| k)
            .collect();
        out.push(CorePad {
            name: p.name.clone(),
            role,
            net: net.to_owned(),
            guide: p.guide.unwrap_or("bottom"),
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

/// What the pad straps meet besides the pad: the blockers of the strap layer and the special
/// shapes of the design, with their nets and layers.
pub(super) struct Meets<'a> {
    /// The blockers of the layer of the straps.
    pub blockers: &'a [Rect],
    /// The special shapes on the layer of the straps: net and rectangle, indexed by `index`.
    pub on_layer: &'a [(NetId, Rect)],
    /// The index of `on_layer`.
    pub index: &'a Index,
    /// The ring bands: net, rectangle.
    pub rings: &'a [(NetId, Rect)],
}

/// The paths of the pad straps of a strategy: one per usable shape of a pin of each core pad
/// whose net is one of `nets`, in pad order.
///
/// # Errors
/// `FLP0135` without such a pad, `FLP0136` for a pad without a pin on its net, `FLP0137` for a
/// pad whose pin has no shape to start on, `FLP0138` without a band on the side of the pad,
/// `FLP0139` for a strap that meets a blocker or a shape of another net.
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
) -> Result<Vec<(usize, Seg)>, Diagnostic> {
    let top = d
        .top
        .ok_or_else(|| Diagnostic::new(codes::NO_TOP, "the design has no top module"))?;
    let lname = libs
        .layers()
        .get(layer as usize)
        .map_or_else(|| format!("#{layer}"), |l| l.name.clone());
    let pads: Vec<CorePad> = core_pads(d, libs, top)?
        .unwrap_or_default()
        .into_iter()
        .filter(|p| s.nets.contains(&p.net))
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
    let per_pad: Vec<Result<Vec<(usize, Seg)>, Diagnostic>> = pads
        .par_iter()
        .map(|pad| {
            let ix = s.nets.iter().position(|n| *n == pad.net).unwrap_or(0);
            let net = nets[ix];
            if pad.pins.is_empty() {
                return Err(Diagnostic::new(
                    codes::PAD_NO_PIN,
                    format!(
                        "strategy `{}`: the pad {} ({}) has no pin on the net `{}` of its role; `io_ring_nets` puts no pin of the cell on it",
                        s.name,
                        pad.name,
                        libs.master(pad.cell).name,
                        pad.net
                    ),
                ));
            }
            let (along_y, sign) = toward_core(pad.guide);
            let mut made = Vec::new();
            let mut seen = 0usize;
            let mut reach = 0usize;
            for (l, r) in pad_shapes(libs, pad) {
                if l != layer {
                    continue;
                }
                seen += 1;
                if !reaches_core(pad.guide, pad.b, &r) {
                    continue;
                }
                reach += 1;
                let (lo, hi, mid) = if along_y {
                    (i64::from(r.lo.x), i64::from(r.hi.x), (i64::from(r.lo.y) + i64::from(r.hi.y)).div_euclid(2))
                } else {
                    (i64::from(r.lo.y), i64::from(r.hi.y), (i64::from(r.lo.x) + i64::from(r.hi.x)).div_euclid(2))
                };
                let c = (lo + hi).div_euclid(2);
                if c - half < lo || c + half > hi {
                    continue;
                }
                // The band of the net on the side of the pad that covers the strap.
                let band = meets.rings.iter().filter(|(n, _)| *n == net).find_map(|(_, b)| {
                    let (blo, bhi, wide) = (
                        i64::from(if along_y { b.lo.x } else { b.lo.y }),
                        i64::from(if along_y { b.hi.x } else { b.hi.y }),
                        if along_y { b.width() >= b.height() } else { b.width() < b.height() },
                    );
                    if !wide || blo > c - half || bhi < c + half {
                        return None;
                    }
                    let (near, far) = if along_y {
                        (i64::from(b.lo.y), i64::from(b.hi.y))
                    } else {
                        (i64::from(b.lo.x), i64::from(b.hi.x))
                    };
                    let core_edge = if along_y {
                        if sign > 0 { i64::from(region.lo.y) } else { i64::from(region.hi.y) }
                    } else if sign > 0 {
                        i64::from(region.lo.x)
                    } else {
                        i64::from(region.hi.x)
                    };
                    // On the pad side of the core, and ahead of the start.
                    let ok = if sign > 0 { far <= core_edge && far > mid } else { near >= core_edge && near < mid };
                    ok.then_some(if sign > 0 { far } else { near })
                });
                let Some(end) = band else {
                    return Err(Diagnostic::new(
                        codes::PAD_STRAP_NO_RING,
                        format!(
                            "strategy `{}`: no ring band of net `{}` on the {} side of the core lies between the pad {} and the core and covers a strap at {c}; build the ring strategies first",
                            s.name, pad.net, pad.guide, pad.name
                        ),
                    ));
                };
                let (a, b) = if along_y {
                    (Point { x: fit(c).unwrap_or(0), y: fit(mid).unwrap_or(0) }, Point { x: fit(c).unwrap_or(0), y: fit(end).unwrap_or(0) })
                } else {
                    (Point { x: fit(mid).unwrap_or(0), y: fit(c).unwrap_or(0) }, Point { x: fit(end).unwrap_or(0), y: fit(c).unwrap_or(0) })
                };
                let seg = path(net, layer, a, b, width, RouteShape::IoWire);
                let Some(rect) = sc_db::seg_rect(&seg) else {
                    continue;
                };
                let meet = meets
                    .blockers
                    .iter()
                    .find(|x| overlap(x, &rect).is_some())
                    .map(|_| "a blockage or a macro shape".to_owned())
                    .or_else(|| {
                        meets
                            .index
                            .query(&rect, |a, b| overlap(a, b).is_some())
                            .into_iter()
                            .map(|k| meets.on_layer[k])
                            .find(|(n, _)| *n != net)
                            .map(|(_, x)| format!("a shape of another net at ({}, {})", x.lo.x, x.lo.y))
                    });
                if let Some(what) = meet {
                    return Err(Diagnostic::new(
                        codes::PAD_STRAP_BLOCKED,
                        format!(
                            "strategy `{}`: the strap of the pad {} at {c} on `{lname}` meets {what}",
                            s.name, pad.name
                        ),
                    ));
                }
                made.push((ix, seg));
            }
            if made.is_empty() {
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
            Ok(made)
        })
        .collect();
    let mut out = Vec::new();
    for r in per_pad {
        out.extend(r?);
    }
    Ok(out)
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
