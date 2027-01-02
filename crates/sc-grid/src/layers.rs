//! The routing layers of a design with their tracks, and the shapes that block them.
//!
//! The tracks of a layer are those of `craft_db::tracks::tracks_of` in its preferred direction:
//! the design's track patterns (DEF `TRACKS`, or those of `floorplan.init` and
//! `floorplan.tracks`), else the track rule of the floorplan on the layer's LEF `PITCH` and
//! `OFFSET` over the area, with the note `GRD0014`.
//!
//! A track of pitch `p` holds wires of the layer's default width `w`, so a wire on a track
//! keeps `p - w` from a wire on the next track; a wire on a track keeps that distance from a
//! shape when its centre line is at least `p - w / 2` from the shape. That distance is the
//! `bloat` of [`TrackLayer`], with `w / 2` rounded up, so the free tracks of a shape that sits
//! on the grid are the ones a wire of the next track could use. `p` is the smallest step of the
//! layer's patterns of more than one track, else the pitch.
//!
//! The blocking shapes of a layer are the routing blockages on it, the obstruction shapes and
//! the pin shapes of the placed instances (supply pins included, so a macro supply pin takes the
//! tracks it covers), and the special wiring: the metal of special segments and of special
//! vias. Regular wiring does not block. Pins count like obstructions, without the extension
//! across the preferred direction that the reference gives to macro obstructions. The metal of special vias is a pad ([`Blockers`]):
//! it blocks by the whole-track rule of `capacity`, the rest by the free-length fraction.
//!
//! Work: one parallel pass per table (blockages, instances, segments, vias), in fixed chunks,
//! each chunk listing its shapes in row order; the lists are joined in chunk order and sorted by
//! layer with the stable parallel sort, so the shapes of a layer are in table and row order at
//! any thread count. The via definitions are turned into shapes once each before the vias are
//! read. Memory: 20 bytes per shape while sorting, then 16 bytes per shape.

use craft_api::diag::Diagnostic;
use craft_core::geom::{Dbu, Orient, Point, Rect, place_rect, turn_rect};
use craft_core::id::{InstId, LayerId, LibCellId};
use craft_db::library::{Direction, LayerKind, Shape};
use craft_db::tracks::{Made, Tracks, tracks_of};
use craft_db::{
    BlockageKind, Design, LibSet, MasterRef, PlaceStatus, RouteKind, Seg, TrackDir, ViaRef,
    seg_rect,
};
use craft_kernel::{for_chunks_mut, sort_by, try_map};

use crate::capacity::TrackLayer;
use crate::codes::{
    EMPTY_LAYER_RANGE, NO_DEFAULT_TRACKS, NO_LAYER_DIRECTION, NO_TRACKS, NOT_A_ROUTING_LAYER,
    TRACKS_FROM_PITCH, VIA_WITHOUT_SHAPES,
};

/// The rows per task of the table passes.
const GRAIN: usize = 4096;

/// A routing layer with its tracks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutingLayer {
    /// The layer.
    pub id: LayerId,
    /// Its name.
    pub name: String,
    /// Its tracks in the preferred direction.
    pub tracks: TrackLayer,
    /// True when the tracks come from the pitch, not from the design.
    pub from_pitch: bool,
}

/// The routing layers from `min` to `max` (names, in library order) with their tracks over
/// `area`, and the notes of the layers whose tracks come from the pitch.
///
/// # Errors
/// `GRD0011` when a name is not a routing layer, `GRD0012` when `min` comes after `max`,
/// `GRD0013` for a layer without a horizontal or vertical direction, `GRD0015` for a layer
/// with neither tracks nor pitch, `GRD0017` for a layer without tracks whose LEF pitch and
/// offset make none over the area.
#[allow(
    clippy::too_many_lines,
    reason = "the checks and the tracks of one layer in order"
)]
pub fn routing_layers(
    d: &Design,
    libs: &LibSet,
    area: Rect,
    min: &str,
    max: &str,
) -> Result<(Vec<RoutingLayer>, Vec<Diagnostic>), Diagnostic> {
    let layers = libs.layers();
    let find = |name: &str| -> Result<usize, Diagnostic> {
        match layers.iter().position(|l| l.name == name) {
            Some(i) if layers[i].kind == LayerKind::Routing => Ok(i),
            Some(i) => Err(Diagnostic::new(
                NOT_A_ROUTING_LAYER,
                format!(
                    "layer `{name}` is a {:?} layer, not a routing layer",
                    layers[i].kind
                ),
            )),
            None => Err(Diagnostic::new(
                NOT_A_ROUTING_LAYER,
                format!("the library has no layer `{name}`"),
            )),
        }
    };
    let (lo, hi) = (find(min)?, find(max)?);
    if lo > hi {
        return Err(Diagnostic::new(
            EMPTY_LAYER_RANGE,
            format!("the lowest routing layer `{min}` comes after the highest `{max}`"),
        ));
    }
    let mut out = Vec::new();
    let mut notes = Vec::new();
    for (i, l) in layers.iter().enumerate().take(hi + 1).skip(lo) {
        if l.kind != LayerKind::Routing {
            continue;
        }
        let horizontal = match l.direction {
            Some(Direction::Horizontal) => true,
            Some(Direction::Vertical) => false,
            other => {
                return Err(Diagnostic::new(
                    NO_LAYER_DIRECTION,
                    format!(
                        "routing layer `{}` has the direction {other:?}, not horizontal or vertical",
                        l.name
                    ),
                ));
            }
        };
        let id = LayerId::new(u32::try_from(i).unwrap_or(u32::MAX));
        let want = if horizontal { TrackDir::Y } else { TrackDir::X };
        let (pitch, offset) = if horizontal {
            (l.pitch.y, l.offset.y)
        } else {
            (l.pitch.x, l.offset.x)
        };
        let kind = if horizontal { "horizontal" } else { "vertical" };
        let (patterns, from_pitch) = match tracks_of(d, id, l, want, area) {
            Tracks::Design(p) => (p, false),
            Tracks::Default(p) if !p.is_empty() => {
                notes.push(Diagnostic::new(
                    TRACKS_FROM_PITCH,
                    format!(
                        "routing layer `{}` has no {kind} tracks; they are taken every {pitch} DBU from {offset} DBU (the layer pitch and offset) by the track rule of the floorplan",
                        l.name
                    ),
                ));
                (p, true)
            }
            Tracks::NoDefault(Made::Bad(b)) if b.name.ends_with("pitch") => {
                return Err(Diagnostic::new(
                    NO_TRACKS,
                    format!(
                        "routing layer `{}` has no {kind} tracks and no pitch ({} is {} DBU)",
                        l.name, b.name, b.value
                    ),
                ));
            }
            other => {
                let why = match other {
                    Tracks::NoDefault(Made::Bad(b)) => {
                        format!("{} is {} DBU, below 0", b.name, b.value)
                    }
                    Tracks::NoDefault(Made::OffsetPastDie { name, offset, side }) => {
                        format!("{name} is {offset} DBU, past the side of {side} DBU")
                    }
                    _ => "no track whose half width stays inside fits".to_owned(),
                };
                return Err(Diagnostic::new(
                    NO_DEFAULT_TRACKS,
                    format!(
                        "routing layer `{}` has no {kind} tracks, and its LEF pitch and offset make none over the area: {why}; add tracks with `floorplan.tracks`",
                        l.name
                    ),
                ));
            }
        };
        let step = patterns
            .iter()
            .filter(|p| p.count > 1)
            .map(|p| p.step)
            .min()
            .unwrap_or(pitch);
        let bloat = (i64::from(step) - (i64::from(l.width) + 1) / 2).max(0);
        out.push(RoutingLayer {
            id,
            name: l.name.clone(),
            tracks: TrackLayer {
                horizontal,
                patterns,
                bloat: Dbu::try_from(bloat).unwrap_or(Dbu::MAX),
            },
            from_pitch,
        });
    }
    Ok((out, notes))
}

/// An empty rectangle, the fill of new arrays.
const EMPTY: Rect = Rect {
    lo: Point { x: 0, y: 0 },
    hi: Point { x: 0, y: 0 },
};

/// The items of one table pass: per chunk of rows, what `f` lists, in row order.
fn pass<T: Send>(
    rows: usize,
    f: impl Fn(usize, &mut Vec<T>) + Sync,
) -> Result<Vec<Vec<T>>, Diagnostic> {
    let chunks: Vec<usize> = (0..rows.div_ceil(GRAIN)).collect();
    try_map(&chunks, |_, &c| {
        let mut v = Vec::new();
        for r in c * GRAIN..((c + 1) * GRAIN).min(rows) {
            f(r, &mut v);
        }
        Ok(v)
    })
}

/// The lists joined in order: each output chunk finds its first list and copies on.
fn join<T: Copy + Send + Sync>(lists: &[Vec<T>], fill: T) -> Vec<T> {
    let mut starts = Vec::with_capacity(lists.len() + 1);
    let mut n = 0_usize;
    for l in lists {
        starts.push(n);
        n += l.len();
    }
    starts.push(n);
    let mut out = vec![fill; n];
    for_chunks_mut(&mut out, 1 << 14, |start, chunk| {
        let mut k = starts.partition_point(|&s| s <= start) - 1;
        for (e, v) in chunk.iter_mut().enumerate() {
            let e = start + e;
            while starts[k + 1] <= e {
                k += 1;
            }
            *v = lists[k][e - starts[k]];
        }
    });
    out
}

/// The metal shapes of one via definition on the layers of interest, by layer slot, relative to
/// its origin; `None` for a definition without rectangles.
type ViaShapes = Option<Vec<(u32, Rect)>>;

/// The [`ViaShapes`] of the library vias and of the design vias, by definition.
fn via_shapes(d: &Design, libs: &LibSet, slot: &[Option<u32>]) -> (Vec<ViaShapes>, Vec<ViaShapes>) {
    let keep = |shapes: &[Shape]| -> Vec<(u32, Rect)> {
        shapes
            .iter()
            .filter_map(|s| Some((slot.get(s.layer.index()).copied().flatten()?, s.rect)))
            .collect()
    };
    let lib = libs
        .vias()
        .iter()
        .map(|v| (!v.shapes.is_empty()).then(|| keep(&v.shapes)))
        .collect();
    let t = &d.via_defs;
    let design = (0..t.len())
        .map(|i| t.shapes_of(i).map(|s| keep(&s)))
        .collect();
    (lib, design)
}

/// The blocking shapes of each layer, split by the rule that counts them.
#[derive(Clone, Debug, Default)]
pub struct Blockers {
    /// Per layer: blockages, instance obstructions and special segments, counted by the
    /// free-length fraction.
    pub shapes: Vec<Vec<Rect>>,
    /// Per layer: the metal pads of special vias, which block a track whole in each tile they
    /// reach (see `capacity`).
    pub pads: Vec<Vec<Rect>>,
    /// A note for special vias whose definition has no rectangles.
    pub notes: Vec<Diagnostic>,
}

/// The blocking shapes of each layer of `layers` (in that order). See the module docs.
///
/// # Errors
/// The first error of a pass (none today; the passes skip shapes that leave the 32-bit range).
pub fn blockers(d: &Design, libs: &LibSet, layers: &[LayerId]) -> Result<Blockers, Diagnostic> {
    shapes_of_layers(d, libs, layers, true)
}

/// The routing blockages and the special wiring of each layer of `layers`: [`blockers`] without
/// the obstructions of the instances, pads and shapes together. For a pass that reads the shapes
/// of each cell itself.
///
/// # Errors
/// As [`blockers`].
pub fn fixed_wiring(
    d: &Design,
    libs: &LibSet,
    layers: &[LayerId],
) -> Result<(Vec<Vec<Rect>>, Vec<Diagnostic>), Diagnostic> {
    let b = shapes_of_layers(d, libs, layers, false)?;
    let all = b
        .shapes
        .into_iter()
        .zip(b.pads)
        .map(|(mut s, p)| {
            s.extend(p);
            s
        })
        .collect();
    Ok((all, b.notes))
}

/// [`blockers`] without the obstructions of the instances: the routing blockages and the special
/// wiring, which do not move with the cells (the obstructions come from [`CellObs`]).
///
/// # Errors
/// As [`blockers`].
pub fn static_blockers(
    d: &Design,
    libs: &LibSet,
    layers: &[LayerId],
) -> Result<Blockers, Diagnostic> {
    shapes_of_layers(d, libs, layers, false)
}

/// The metal of the special wiring (the supply wires) on the layers `layers`, per layer: what
/// the extraction paints as neighbours and as metal above and below, with no blockage, special
/// via pad, obstruction or pin.
///
/// # Errors
/// As [`blockers`].
#[allow(
    clippy::many_single_char_names,
    reason = "a design, a row, a slot and a segment"
)]
pub fn special_wires(
    d: &Design,
    libs: &LibSet,
    layers: &[LayerId],
) -> Result<Vec<Vec<Rect>>, Diagnostic> {
    let mut slot: Vec<Option<u32>> = vec![None; libs.layers().len()];
    for (k, l) in layers.iter().enumerate() {
        if let Some(s) = slot.get_mut(l.index()) {
            *s = u32::try_from(k).ok();
        }
    }
    let g = &d.segs;
    let lists = pass(g.len() as usize, |r, v| {
        #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
        let r = r as u32;
        if !*g.alive.get(r) || *g.kind.get(r) != RouteKind::Special {
            return;
        }
        let Some(k) = slot.get(g.layer.get(r).index()).copied().flatten() else {
            return;
        };
        let s = Seg {
            mask: None,
            net: *g.net.get(r),
            layer: *g.layer.get(r),
            a: *g.a.get(r),
            b: *g.b.get(r),
            width: *g.width.get(r),
            ext_a: *g.ext_a.get(r),
            ext_b: *g.ext_b.get(r),
            kind: RouteKind::Special,
            status: *g.status.get(r),
            shape: *g.shape.get(r),
            form: *g.form.get(r),
        };
        if let Some(rect) = seg_rect(&s) {
            v.push((k, rect));
        }
    })?;
    Ok(by_layer(&lists, layers.len()))
}

/// The shapes of a cell that take tracks: its obstructions and the shapes of every pin, supply
/// pins included (the reference global router counts both the same way, `findInstancesObstructions`
/// of `OpenROAD` `GlobalRouter.cpp`).
fn cell_shapes(m: &craft_db::library::Master) -> impl Iterator<Item = &Shape> {
    m.obstructions
        .iter()
        .chain(m.pins.iter().flat_map(|p| p.shapes.iter()))
}

/// The obstructions of the library cells on the layers of a step, by master, and the master of
/// every instance row: what is needed to put the obstructions where a placement has the cells.
#[derive(Debug)]
pub struct CellObs {
    /// Per instance row: the index of its library cell, `u32::MAX` for none.
    master_of: Vec<u32>,
    /// Per library cell: its size and its obstructions as (layer slot, rectangle in the north
    /// orientation).
    masters: Vec<(Point, Vec<(u32, Rect)>)>,
    layers: usize,
}

impl CellObs {
    /// The tables of `d` for the layers `layers` (one parallel pass over the instance rows).
    #[must_use]
    pub fn new(d: &Design, libs: &LibSet, layers: &[LayerId]) -> CellObs {
        let mut slot: Vec<Option<u32>> = vec![None; libs.layers().len()];
        for (k, l) in layers.iter().enumerate() {
            if let Some(s) = slot.get_mut(l.index()) {
                *s = u32::try_from(k).ok();
            }
        }
        let masters = (0..libs.cell_count())
            .map(|c| {
                let m = libs.master(LibCellId::new(c));
                let shapes = cell_shapes(m)
                    .filter_map(|s| {
                        slot.get(s.layer.index())
                            .copied()
                            .flatten()
                            .map(|k| (k, s.rect))
                    })
                    .collect();
                (m.size, shapes)
            })
            .collect();
        let t = &d.insts;
        let mut master_of = vec![u32::MAX; t.len() as usize];
        for_chunks_mut(&mut master_of, GRAIN, |start, chunk| {
            for (k, v) in chunk.iter_mut().enumerate() {
                #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
                let r = (start + k) as u32;
                if *t.alive.get(r)
                    && let MasterRef::LibCell(c) = *t.master.get(r)
                {
                    *v = u32::try_from(c.index()).unwrap_or(u32::MAX);
                }
            }
        });
        CellObs {
            master_of,
            masters,
            layers: layers.len(),
        }
    }

    /// The obstruction rectangles of the instances at `places` (instance, lower-left corner,
    /// orientation), by layer slot. An instance with no library cell or no obstruction on the
    /// layers adds none.
    ///
    /// # Errors
    /// None today (the pass can be cancelled by the kernel).
    pub fn shapes(&self, places: &[(InstId, Point, Orient)]) -> Result<Vec<Vec<Rect>>, Diagnostic> {
        let lists = pass(places.len(), |i, v| {
            let (inst, at, o) = places[i];
            let Some(&c) = self.master_of.get(inst.index()) else {
                return;
            };
            let Some((size, shapes)) = self.masters.get(c as usize) else {
                return;
            };
            for &(k, rect) in shapes {
                if let Some(r) = place_rect(rect, *size, o, at) {
                    v.push((k, r));
                }
            }
        })?;
        Ok(by_layer(&lists, self.layers))
    }
}

#[allow(
    clippy::many_single_char_names,
    reason = "a slice of the sorted list: s, e, k, v"
)]
/// The listed `(slot, rect)` pairs split by layer slot, in list order within a layer.
fn by_layer(lists: &[Vec<(u32, Rect)>], n: usize) -> Vec<Vec<Rect>> {
    let mut all = join(lists, (0, EMPTY));
    sort_by(&mut all, |a, b| a.0.cmp(&b.0));
    let mut out = Vec::with_capacity(n);
    for k in 0..n {
        #[allow(clippy::cast_possible_truncation, reason = "a layer slot")]
        let k = k as u32;
        let (s, e) = (
            all.partition_point(|x| x.0 < k),
            all.partition_point(|x| x.0 <= k),
        );
        let mut v = vec![EMPTY; e - s];
        let src = &all[s..e];
        for_chunks_mut(&mut v, 1 << 14, |start, chunk| {
            for (i, r) in chunk.iter_mut().enumerate() {
                *r = src[start + i].1;
            }
        });
        out.push(v);
    }
    out
}

#[allow(
    clippy::many_single_char_names,
    clippy::too_many_lines,
    reason = "one pass per table, named by its table (b, t, g, w) and row (r)"
)]
fn shapes_of_layers(
    d: &Design,
    libs: &LibSet,
    layers: &[LayerId],
    obstructions: bool,
) -> Result<Blockers, Diagnostic> {
    let mut slot: Vec<Option<u32>> = vec![None; libs.layers().len()];
    for (k, l) in layers.iter().enumerate() {
        if let Some(s) = slot.get_mut(l.index()) {
            *s = u32::try_from(k).ok();
        }
    }
    let slot_of = |l: usize| slot.get(l).copied().flatten();
    let b = &d.blockages;
    let mut lists = pass(b.len() as usize, |r, v| {
        #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
        let r = r as u32;
        if *b.alive.get(r)
            && *b.kind.get(r) == BlockageKind::Routing
            && let Some(s) = slot_of(*b.layer.get(r) as usize)
        {
            v.push((s, *b.rect.get(r)));
        }
    })?;
    let t = &d.insts;
    lists.extend(pass(
        if obstructions { t.len() as usize } else { 0 },
        |r, v| {
            #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
            let r = r as u32;
            if !*t.alive.get(r) || *t.status.get(r) == PlaceStatus::Unplaced {
                return;
            }
            let MasterRef::LibCell(c) = *t.master.get(r) else {
                return;
            };
            let m = libs.master(c);
            let at = Point {
                x: *t.x.get(r),
                y: *t.y.get(r),
            };
            let o = *t.orient.get(r);
            for s in cell_shapes(m) {
                if let (Some(k), Some(rect)) =
                    (slot_of(s.layer.index()), place_rect(s.rect, m.size, o, at))
                {
                    v.push((k, rect));
                }
            }
        },
    )?);
    let g = &d.segs;
    lists.extend(pass(g.len() as usize, |r, v| {
        #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
        let r = r as u32;
        if !*g.alive.get(r) || *g.kind.get(r) != RouteKind::Special {
            return;
        }
        let Some(k) = slot_of(g.layer.get(r).index()) else {
            return;
        };
        let s = Seg {
            mask: None,
            net: *g.net.get(r),
            layer: *g.layer.get(r),
            a: *g.a.get(r),
            b: *g.b.get(r),
            width: *g.width.get(r),
            ext_a: *g.ext_a.get(r),
            ext_b: *g.ext_b.get(r),
            kind: RouteKind::Special,
            status: *g.status.get(r),
            shape: *g.shape.get(r),
            form: *g.form.get(r),
        };
        if let Some(rect) = seg_rect(&s) {
            v.push((k, rect));
        }
    })?);
    let (lib_vias, design_vias) = via_shapes(d, libs, &slot);
    let w = &d.vias;
    let shapes_of = |r: u32| -> Option<&Vec<(u32, Rect)>> {
        match *w.via.get(r) {
            ViaRef::Lib(i) => lib_vias.get(i as usize)?.as_ref(),
            ViaRef::Design(id) => design_vias.get(id.raw() as usize)?.as_ref(),
        }
    };
    let special = |r: u32| *w.alive.get(r) && *w.kind.get(r) == RouteKind::Special;
    let pad_lists = pass(w.len() as usize, |r, v| {
        #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
        let r = r as u32;
        if !special(r) {
            return;
        }
        let (at, o) = (*w.at.get(r), *w.orient.get(r));
        for &(k, rect) in shapes_of(r).map_or(&[][..], Vec::as_slice) {
            if let Some(q) = turn_rect(rect, o, at) {
                v.push((k, q));
            }
        }
    })?;
    let mut notes = Vec::new();
    let bare: Vec<Vec<u32>> = pass(w.len() as usize, |r, v| {
        #[allow(clippy::cast_possible_truncation, reason = "a row of the table")]
        let r = r as u32;
        if special(r) && shapes_of(r).is_none() {
            v.push(r);
        }
    })?;
    let count: usize = bare.iter().map(Vec::len).sum();
    if let Some(&first) = bare.iter().flatten().next() {
        let name = match *w.via.get(first) {
            ViaRef::Lib(i) => libs
                .vias()
                .get(i as usize)
                .map_or_else(String::new, |v| v.name.clone()),
            ViaRef::Design(id) => d.names.get(d.via_defs.name.get(id.raw()).raw()).to_string(),
        };
        notes.push(Diagnostic::new(
            VIA_WITHOUT_SHAPES,
            format!(
                "{count} special via{} without rectangles block nothing; first: `{name}`",
                if count == 1 { "" } else { "s" }
            ),
        ));
    }
    let shapes = by_layer(&lists, layers.len());
    drop(lists);
    let pads = by_layer(&pad_lists, layers.len());
    Ok(Blockers {
        shapes,
        pads,
        notes,
    })
}
