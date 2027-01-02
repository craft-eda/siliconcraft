//! The pins of a net that are reached by a via inside them only (`VIAINPINONLY`), on the layers
//! of the range: what the router keeps off them. On a layer below the range there are no wires,
//! and pin access gives such a pin only points whose via has its cut inside it.
//!
//! No wire of the net on the layer of such a pin may touch it or a pad there of the via of one
//! of its access points, and no via of the net may touch these with a pad unless a cut of the
//! via is inside the pin. The one exception is a patch from
//! such a via (minimum area, line end enclosure): it connects nothing else. The search leaves
//! the steps out, so a route comes to the pin by the via of one of its access points; metal of
//! the net that would merely touch the pin beside such a via is not made either.
//!
//! The same cut test ([`sc_drc::via_in_pin::cut_inside`]) is the one of pin access and of
//! `route.check`.

use craft_core::geom::{Point, Rect};
use sc_drc::via_in_pin::cut_in_pin;

use super::graph::Kit;
use super::prep::cell_of;
use super::window::{moved, touches};
use super::{DetailedInput, RoutedVia, RoutedWire, ViaOnlyPin};

/// The metal of a wire of layer `l` from `a` to `b`.
fn wire_rect(kit: &Kit<'_>, l: usize, a: Point, b: Point) -> Rect {
    let hw = kit.layers[l].width / 2;
    Rect {
        lo: Point {
            x: a.x.min(b.x) - hw,
            y: a.y.min(b.y) - hw,
        },
        hi: Point {
            x: a.x.max(b.x) + hw,
            y: a.y.max(b.y) + hw,
        },
    }
}

/// True when `r` on layer `l` of the range touches the pin there or a pad of its access vias.
fn meets(kit: &Kit<'_>, pin: &ViaOnlyPin, l: usize, r: Rect) -> bool {
    let lib = kit.layers[l].lib;
    usize::from(pin.layer) == l
        && (pin.pads.iter().any(|&p| touches(p, r))
            || pin.shapes.iter().any(|&(on, p)| on == lib && touches(p, r)))
}

/// True when via `via` at `at` has a cut inside the pin.
fn via_inside(kit: &Kit<'_>, input: &DetailedInput, pin: &ViaOnlyPin, via: u32, at: Point) -> bool {
    let Some(v) = input.vias.get(via as usize) else {
        return false;
    };
    let width = |lib: u16| {
        let on_range = kit.layers.iter().find(|x| x.lib == lib);
        kit.tech
            .min_width(usize::from(lib))
            .or_else(|| on_range.map(|x| x.width))
            .unwrap_or(0)
    };
    v.pieces
        .iter()
        .filter(|p| p.layer == v.cut)
        .any(|p| cut_in_pin(moved(p.rect, at), [v.bottom, v.top], &pin.shapes, width))
}

/// True when a wire of layer `l` from `a` to `b` stays off every pin of `pins`.
pub(super) fn wire_ok(kit: &Kit<'_>, pins: &[ViaOnlyPin], l: usize, a: Point, b: Point) -> bool {
    if pins.is_empty() {
        return true;
    }
    let r = wire_rect(kit, l, a, b);
    !pins.iter().any(|p| meets(kit, p, l, r))
}

/// True when via `via` at `at` touches no pin of `pins` with a pad unless a cut of it is inside
/// that pin.
pub(super) fn via_ok(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &[ViaOnlyPin],
    via: u32,
    at: Point,
) -> bool {
    if pins.is_empty() {
        return true;
    }
    let Some(v) = input.vias.get(via as usize) else {
        return true;
    };
    v.pieces.iter().all(|piece| {
        let Some(l) = kit.layers.iter().position(|x| x.lib == piece.layer) else {
            return true;
        };
        let r = moved(piece.rect, at);
        pins.iter()
            .filter(|p| meets(kit, p, l, r))
            .all(|p| via_inside(kit, input, p, via, at))
    })
}

/// True when the patch `w` may be added beside the vias `vias` of its net: it touches a pin of
/// `pins` only when it starts at a via with a cut inside that pin.
pub(super) fn patch_ok(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &[ViaOnlyPin],
    w: &RoutedWire,
    vias: &[RoutedVia],
) -> bool {
    let l = usize::from(w.layer);
    if pins.is_empty() {
        return true;
    }
    let r = wire_rect(kit, l, w.a, w.b);
    pins.iter().filter(|p| meets(kit, p, l, r)).all(|p| {
        vias.iter()
            .any(|v| (v.at == w.a || v.at == w.b) && via_inside(kit, input, p, v.via, v.at))
    })
}

/// True when the search can leave a point of layer `l` both ways along the layer: the wire to
/// the next track of a crossing layer on each side stays off the pins, and so does a via there.
fn free(kit: &Kit<'_>, input: &DetailedInput, pins: &[ViaOnlyPin], l: usize, at: Point) -> bool {
    // The crossing layer: the one above, at the top the one below.
    let (pair, other) = if l + 1 < kit.layers.len() {
        (l, l + 1)
    } else if l > 0 {
        (l - 1, l - 1)
    } else {
        return wire_ok(kit, pins, l, at, at);
    };
    let horizontal = kit.layers[l].horizontal;
    let along = if horizontal { at.x } else { at.y };
    let tracks = &kit.layers[other].tracks;
    let before = tracks.partition_point(|&t| t < along).checked_sub(1);
    let after = tracks.get(tracks.partition_point(|&t| t <= along));
    let point = |v: i32| {
        if horizontal {
            Point { x: v, y: at.y }
        } else {
            Point { x: at.x, y: v }
        }
    };
    let lo = before.map_or(along, |k| tracks[k]);
    let hi = after.copied().unwrap_or(along);
    wire_ok(kit, pins, l, point(lo), point(hi))
        && [lo, hi]
            .iter()
            .all(|&v| via_ok(kit, input, pins, kit.pairs[pair].via, point(v)))
}

/// The point where row 0 crosses a clip edge for the wire of track assignment that crosses it
/// at `at` on layer `l`. It is a function of the global input, so the two clips of the edge
/// take the same point.
///
/// The point itself, unless the net has a pin of `pins` on the layer that the search could not
/// pass from there ([`free`]). Then the first free point of the edge on a track of, in this
/// order, the next layer above that runs the same way, the layer itself, and the next layer
/// below that runs the same way; on each layer the tracks of the `GCell` row (column) of the
/// point, nearest first, the lower one on a tie. A layer two away is never put on a track it
/// does not have, so the rule of wires on tracks holds there. When no layer has such a point
/// the point stays, and the net is left open in the clip and counted.
pub(super) fn edge_point(
    kit: &Kit<'_>,
    input: &DetailedInput,
    pins: &[ViaOnlyPin],
    l: u8,
    at: Point,
) -> (u8, Point) {
    let own = usize::from(l);
    if !pins.iter().any(|p| p.layer == l) || free(kit, input, pins, own, at) {
        return (l, at);
    }
    let horizontal = kit.layers[own].horizontal;
    let (across, bounds) = if horizontal {
        (at.y, kit.ys)
    } else {
        (at.x, kit.xs)
    };
    let cell = cell_of(bounds, across);
    let layers = [Some(own + 2), Some(own), own.checked_sub(2)];
    for other in layers.into_iter().flatten() {
        let Some(info) = kit.layers.get(other).filter(|x| x.horizontal == horizontal) else {
            continue;
        };
        let mut tracks: Vec<i32> = info
            .tracks
            .iter()
            .copied()
            .filter(|&t| cell_of(bounds, t) == cell)
            .collect();
        tracks.sort_by_key(|&t| (t.abs_diff(across), t));
        for t in tracks {
            let moved = if horizontal {
                Point { x: at.x, y: t }
            } else {
                Point { x: t, y: at.y }
            };
            if free(kit, input, pins, other, moved) {
                return (u8::try_from(other).unwrap_or(l), moved);
            }
        }
    }
    (l, at)
}

/// The pins of `pins` with a shape or a pad that meets `r`: those a search inside a box can
/// come to, when `r` is the box grown by the reach of a via.
pub(super) fn near(pins: &[ViaOnlyPin], r: Rect) -> Vec<ViaOnlyPin> {
    pins.iter()
        .filter(|p| {
            p.pads.iter().any(|&x| touches(x, r)) || p.shapes.iter().any(|&(_, x)| touches(x, r))
        })
        .cloned()
        .collect()
}
