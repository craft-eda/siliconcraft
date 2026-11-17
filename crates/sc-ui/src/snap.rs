//! Snapping of a ruler end to the drawn vector features near the pointer. Pure: the canvas hands
//! it the loaded tiles and the switches; nothing is fetched and nothing is asked of the server.
//!
//! The cost is bounded: the canvas passes the blobs of the planned tiles whose area is within the
//! snap radius of the point, each blob once ([`near_blobs`]): at most four areas (the radius is
//! smaller than a tile) times the shown groups, an ancestor that stands in for several areas
//! counted once. A blob is scanned once, at most the feature cap of each shown layer (a rectangle
//! is rejected on its box before anything else is computed). It runs for the ruler tool only,
//! while a ruler end moves or the pointer hovers, not for every frame of every tool.

#![allow(
    clippy::cast_precision_loss,
    reason = "tile bounds in DBU are far below 2^52"
)]

use sc_tiles::{Kind, Layer, Tile, TileId};

use crate::ruler::constrain;
use crate::tiles::Visibility;

/// How far from the pointer a target is taken, in points.
pub const SNAP_POINTS: f64 = 8.0;

/// What the end snapped to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnapKind {
    /// A corner of a rectangle.
    Corner,
    /// The centre of a rectangle (the centre of a pin).
    Centre,
    /// A point on an edge; the edge is horizontal or vertical.
    Edge {
        /// The edge runs along x.
        horizontal: bool,
    },
}

/// A snap target.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Snap {
    /// Where, in DBU.
    pub at: [f64; 2],
    /// What.
    pub kind: SnapKind,
}

/// The kinds a ruler snaps to: outlines of instances, macros and I/O cells, pins, wires, vias and
/// blockages. Rows and obstructions are not targets.
fn snaps(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Instances
            | Kind::Macros
            | Kind::IoCells
            | Kind::Blockages
            | Kind::Pins
            | Kind::IoPins
            | Kind::Wires
            | Kind::SpecialWires
            | Kind::Vias
            | Kind::SpecialVias
            | Kind::ViaBelow
            | Kind::SpecialViaBelow
            | Kind::ViaAbove
            | Kind::SpecialViaAbove
    )
}

fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    (a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)
}

/// The blobs `(group, tile)` of the planned draws `(group, source, area)` whose area (`[x0, y0,
/// x1, y1]` in DBU) is within `radius` of `q`, each once and in order: a tile that stands in for
/// several areas is one blob.
#[must_use]
pub fn near_blobs(
    draws: impl Iterator<Item = (u16, TileId, [i64; 4])>,
    q: [f64; 2],
    radius: f64,
) -> Vec<(u16, TileId)> {
    let mut out: Vec<(u16, TileId)> = draws
        .filter(|(_, _, b)| {
            q[0] >= b[0] as f64 - radius
                && q[0] <= b[2] as f64 + radius
                && q[1] >= b[1] as f64 - radius
                && q[1] <= b[3] as f64 + radius
        })
        .map(|(g, id, _)| (g, id))
        .collect();
    out.sort_by_key(|(g, id)| (*g, id.z, id.x, id.y));
    out.dedup();
    out
}

/// The best target near `p` among the features of `tiles` (each with its group and the layers
/// that are a raster in it) that `vis` shows: the nearest corner or centre within `radius` DBU,
/// else the nearest point on an edge within it. Corners and centres win over edges. A layer that
/// is a raster in its tile has none: at a raster level there is no snap. The result does not
/// depend on the order of the input.
#[must_use]
pub fn snap(
    p: [f64; 2],
    radius: f64,
    tiles: &[(u16, &Tile, &[Layer])],
    vis: &Visibility,
) -> Option<Snap> {
    let r2 = radius * radius;
    let mut point: Option<(f64, Snap)> = None;
    let mut edge: Option<(f64, Snap)> = None;
    let offer = |slot: &mut Option<(f64, Snap)>, d2: f64, s: Snap| {
        if d2 > r2 {
            return;
        }
        let better = slot.as_ref().is_none_or(|(b, t)| {
            d2.total_cmp(b)
                .then(s.at[0].total_cmp(&t.at[0]))
                .then(s.at[1].total_cmp(&t.at[1]))
                .is_lt()
        });
        if better {
            *slot = Some((d2, s));
        }
    };
    for (group, tile, raster_layers) in tiles {
        for (layer, feats) in &tile.vectors {
            if !snaps(layer.kind) || !vis.pickable(*group, layer.kind) {
                continue;
            }
            // A layer that is a raster here has only part of its rectangles as vectors, except
            // the kinds that are kept whole over a raster (blockages, macros and I/O cells): no snap there.
            if raster_layers.contains(layer)
                && !matches!(layer.kind, Kind::Blockages | Kind::Macros | Kind::IoCells)
            {
                continue;
            }
            for f in feats {
                let [x0, y0, x1, y1] = f.rect.map(f64::from);
                // The box test first: most rectangles end here.
                if p[0] < x0 - radius
                    || p[0] > x1 + radius
                    || p[1] < y0 - radius
                    || p[1] > y1 + radius
                {
                    continue;
                }
                for c in [[x0, y0], [x1, y0], [x0, y1], [x1, y1]] {
                    offer(
                        &mut point,
                        dist2(p, c),
                        Snap {
                            at: c,
                            kind: SnapKind::Corner,
                        },
                    );
                }
                let c = [f64::midpoint(x0, x1), f64::midpoint(y0, y1)];
                offer(
                    &mut point,
                    dist2(p, c),
                    Snap {
                        at: c,
                        kind: SnapKind::Centre,
                    },
                );
                // The nearest point on each edge.
                let (cx, cy) = (p[0].clamp(x0, x1), p[1].clamp(y0, y1));
                for (q, horizontal) in [
                    ([cx, y0], true),
                    ([cx, y1], true),
                    ([x0, cy], false),
                    ([x1, cy], false),
                ] {
                    offer(
                        &mut edge,
                        dist2(p, q),
                        Snap {
                            at: q,
                            kind: SnapKind::Edge { horizontal },
                        },
                    );
                }
            }
        }
    }
    point.or(edge).map(|(_, s)| s)
}

/// The end of a ruler from `a` when the pointer is at `p`: with `alt` held there is no snap and
/// the end is the pointer, held to an axis by `shift`; otherwise the end snaps to the target
/// `find` gives near the pointer (near the axis line when `shift` holds the end to an axis, and
/// then it moves along that axis only). Returns the end and the snap, if any.
pub fn end_point(
    a: [f64; 2],
    p: [f64; 2],
    shift: bool,
    alt: bool,
    find: &mut dyn FnMut([f64; 2]) -> Option<Snap>,
) -> ([f64; 2], Option<Snap>) {
    let q = constrain(a, p, shift);
    if alt {
        return (q, None);
    }
    match find(q) {
        Some(s) if shift => {
            let horizontal = (q[0] - a[0]).abs() >= (q[1] - a[1]).abs();
            let end = if horizontal {
                [s.at[0], a[1]]
            } else {
                [a[0], s.at[1]]
            };
            (end, Some(s))
        }
        Some(s) => (s.at, Some(s)),
        None => (q, None),
    }
}

#[cfg(test)]
#[allow(
    clippy::many_single_char_names,
    reason = "t, u tiles, v the switches, s a snap, p a point"
)]
mod tests {
    use super::*;

    /// [`super::snap`] over test tiles, each with the layers its rasters are on.
    fn snap(p: [f64; 2], radius: f64, tiles: &[(u16, &Tile)], vis: &Visibility) -> Option<Snap> {
        let layers: Vec<Vec<Layer>> = tiles
            .iter()
            .map(|t| t.1.rasters.iter().map(|r| r.0).collect())
            .collect();
        let with: Vec<(u16, &Tile, &[Layer])> = tiles
            .iter()
            .zip(&layers)
            .map(|(t, l)| (t.0, t.1, l.as_slice()))
            .collect();
        super::snap(p, radius, &with, vis)
    }
    use sc_tiles::{Feature, Layer, TileId};
    use std::collections::BTreeSet;

    fn tile(layers: &[(Kind, u16, [i32; 4])]) -> Tile {
        Tile {
            id: TileId { z: 3, x: 0, y: 0 },
            vectors: layers
                .iter()
                .map(|(kind, tech, rect)| {
                    let layer = if kind.has_tech() {
                        Layer::on(*kind, *tech)
                    } else {
                        Layer::placement(*kind)
                    };
                    (
                        layer,
                        vec![Feature {
                            layer,
                            object: 1,
                            rect: *rect,
                        }],
                    )
                })
                .collect(),
            rasters: vec![],
            labels: vec![],
        }
    }

    fn vis(on: &[u16]) -> Visibility {
        Visibility {
            mask: [true; crate::tiles::gpu::SLOTS],
            tech_on: on.iter().copied().collect::<BTreeSet<_>>(),
            tech_off: BTreeSet::new(),
            signal: true,
            power: true,
            obstructions: true,
            pick_mask: [true; crate::tiles::gpu::SLOTS],
            unpick: BTreeSet::new(),
            unpick_kinds: BTreeSet::new(),
        }
    }

    #[test]
    fn snap_prefers_corner_over_edge_within_radius() {
        let t = tile(&[(Kind::Instances, 0, [100, 100, 300, 200])]);
        let tiles = [(sc_tiles::PLACEMENT, &t)];
        let v = vis(&[]);
        // Near the lower left corner: the corner wins, though the edges are nearer.
        let s = snap([103.0, 101.0], 8.0, &tiles, &v).unwrap();
        assert_eq!((s.at, s.kind), ([100.0, 100.0], SnapKind::Corner));
        // Beside the bottom edge, far from both ends: the edge, at the foot of the pointer.
        let s = snap([210.0, 104.0], 8.0, &tiles, &v).unwrap();
        assert_eq!(
            (s.at, s.kind),
            ([210.0, 100.0], SnapKind::Edge { horizontal: true })
        );
        let s = snap([298.0, 140.0], 8.0, &tiles, &v).unwrap();
        assert_eq!(
            (s.at, s.kind),
            ([300.0, 140.0], SnapKind::Edge { horizontal: false })
        );
        // The centre wins over an edge too.
        let s = snap([201.0, 148.0], 8.0, &tiles, &v).unwrap();
        assert_eq!((s.at, s.kind), ([200.0, 150.0], SnapKind::Centre));
        // Outside the radius: nothing.
        assert_eq!(snap([210.0, 120.0], 8.0, &tiles, &v), None);
        assert_eq!(snap([90.0, 90.0], 8.0, &tiles, &v), None);
        // The nearest of two corners wins whatever the order of the tiles.
        let u = tile(&[(Kind::Macros, 0, [104, 104, 400, 400])]);
        let a = snap(
            [102.0, 102.0],
            8.0,
            &[(sc_tiles::PLACEMENT, &t), (sc_tiles::PLACEMENT, &u)],
            &v,
        );
        let b = snap(
            [102.0, 102.0],
            8.0,
            &[(sc_tiles::PLACEMENT, &u), (sc_tiles::PLACEMENT, &t)],
            &v,
        );
        assert_eq!(a, b);
        assert_eq!(a.unwrap().at, [100.0, 100.0]);
    }

    #[test]
    fn snap_ignores_hidden_layers() {
        let t = tile(&[(Kind::Wires, 2, [100, 100, 300, 120])]);
        let tiles = [(2u16, &t)];
        // The layer is off: no snap. On: the corner.
        assert_eq!(snap([101.0, 101.0], 8.0, &tiles, &vis(&[])), None);
        assert!(snap([101.0, 101.0], 8.0, &tiles, &vis(&[2])).is_some());
        // The wire class is off.
        let mut v = vis(&[2]);
        v.signal = false;
        assert_eq!(snap([101.0, 101.0], 8.0, &tiles, &v), None);
        // The special class follows the power switch.
        let s = tile(&[(Kind::SpecialWires, 2, [100, 100, 300, 120])]);
        let mut v = vis(&[2]);
        assert!(snap([101.0, 101.0], 8.0, &[(2, &s)], &v).is_some());
        v.power = false;
        assert_eq!(snap([101.0, 101.0], 8.0, &[(2, &s)], &v), None);
        // The kind switch of the layer and the global one.
        let mut v = vis(&[2]);
        v.tech_off.insert((2, Kind::Wires));
        assert_eq!(snap([101.0, 101.0], 8.0, &tiles, &v), None);
        let mut v = vis(&[2]);
        v.mask[crate::tiles::slot_of(Kind::Wires).unwrap()] = false;
        assert_eq!(snap([101.0, 101.0], 8.0, &tiles, &v), None);
        // Rows and obstructions are never targets.
        let r = tile(&[(Kind::Rows, 0, [100, 100, 300, 120])]);
        assert_eq!(
            snap([101.0, 101.0], 8.0, &[(sc_tiles::PLACEMENT, &r)], &vis(&[])),
            None
        );
        // A layer that is a raster in the tile has no snap (its vectors are partial), but the
        // other layers of the tile do, and so do the blockages and macros kept over a raster.
        let mut mixed = tile(&[
            (Kind::Instances, 0, [100, 100, 300, 120]),
            (Kind::Macros, 0, [500, 100, 700, 120]),
            (Kind::Blockages, 0, [900, 100, 1100, 120]),
        ]);
        for kind in [Kind::Instances, Kind::Blockages] {
            mixed.rasters.push((
                Layer::placement(kind),
                sc_tiles::Raster::from_packed(&vec![0u8; sc_tiles::RASTER_BYTES]).unwrap(),
            ));
        }
        let at = |x: f64| snap([x, 101.0], 8.0, &[(sc_tiles::PLACEMENT, &mixed)], &vis(&[]));
        assert_eq!(at(101.0), None);
        assert!(at(501.0).is_some());
        assert!(at(901.0).is_some());
    }

    #[test]
    fn a_stand_in_tile_is_one_blob_and_only_the_near_areas_count() {
        let id = |z, x, y| TileId { z, x, y };
        // One ancestor (group 5) stands in for the four areas around the point, and group 7 has
        // its own tile there; a far area is left out.
        let q = [1000.0, 1000.0];
        let draws = vec![
            (5, id(1, 0, 0), [0, 0, 1000, 1000]),
            (5, id(1, 0, 0), [1000, 0, 2000, 1000]),
            (5, id(1, 0, 0), [0, 1000, 1000, 2000]),
            (5, id(1, 0, 0), [1000, 1000, 2000, 2000]),
            (7, id(2, 1, 1), [500, 500, 1000, 1000]),
            (7, id(2, 3, 3), [1500, 1500, 2000, 2000]),
            (9, id(2, 9, 9), [9000, 9000, 9500, 9500]),
        ];
        let blobs = near_blobs(draws.iter().copied(), q, 8.0);
        assert_eq!(blobs, [(5, id(1, 0, 0)), (7, id(2, 1, 1))]);
        // The order of the draws does not matter.
        let mut rev = draws.clone();
        rev.reverse();
        assert_eq!(near_blobs(rev.into_iter(), q, 8.0), blobs);
        // A point away from all areas reads nothing.
        assert_eq!(
            near_blobs(draws.iter().copied(), [5000.0, 5000.0], 8.0),
            vec![]
        );
    }

    #[test]
    fn alt_disables_snap() {
        let t = tile(&[(Kind::Instances, 0, [100, 100, 300, 200])]);
        let tiles = [(sc_tiles::PLACEMENT, &t)];
        let v = vis(&[]);
        let mut find = |q: [f64; 2]| snap(q, 8.0, &tiles, &v);
        let a = [0.0, 0.0];
        // Snapping on: the end goes to the corner.
        let (end, s) = end_point(a, [102.0, 103.0], false, false, &mut find);
        assert_eq!(end, [100.0, 100.0]);
        assert_eq!(s.unwrap().kind, SnapKind::Corner);
        // Alt: the pointer itself, no target.
        let (end, s) = end_point(a, [102.0, 103.0], false, true, &mut find);
        assert_eq!((end, s), ([102.0, 103.0], None));
        // Shift holds the end to an axis and Alt still turns the snap off.
        let (end, s) = end_point(a, [102.0, 40.0], true, true, &mut find);
        assert_eq!((end, s), ([102.0, 0.0], None));
        // Shift with snapping moves along the constrained axis only: the end is on the axis
        // line through the start, at the x of the target.
        let a = [0.0, 100.0];
        let (end, s) = end_point(a, [103.0, 98.0], true, false, &mut find);
        assert_eq!(end, [100.0, 100.0]);
        assert!(s.is_some());
        // Nothing near: the constrained pointer.
        let (end, s) = end_point(a, [500.0, 90.0], true, false, &mut find);
        assert_eq!((end, s), ([500.0, 100.0], None));
    }
}
