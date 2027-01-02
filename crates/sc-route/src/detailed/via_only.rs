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

use sc_core::geom::{Point, Rect};
use sc_drc::via_in_pin::cut_in_pin;

use super::graph::Kit;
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

/// The layer of a point of the clip edge from track assignment: a point whose wire would touch
/// a pin of the net moves to the layer above (the one below at the top), where both clips of the
/// edge meet as well.
pub(super) fn edge_layer(kit: &Kit<'_>, pins: &[ViaOnlyPin], l: u8, at: Point) -> u8 {
    if wire_ok(kit, pins, usize::from(l), at, at) {
        l
    } else if usize::from(l) + 1 < kit.layers.len() {
        l + 1
    } else {
        l.saturating_sub(1)
    }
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
