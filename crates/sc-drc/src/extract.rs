//! The shapes of a design: regular and special wiring (segments and vias), the pins and
//! obstructions of placed cells, I/O pins and routing blockages.
//!
//! A path segment is its centre line widened by half its width and lengthened by its
//! extensions; an extension the file leaves out is half the width for regular wiring and 0 for
//! special wiring (DEF, "Regular Wiring Statement" and "Special Wiring Statement" of the
//! LEF/DEF 6.0 reference). A cell pin belongs to its net; a pin without one to the supply net
//! that the caller names for it (the supply connections are a rule, not pin rows); an
//! unconnected power or ground pin to the floating power or ground owner, any
//! other unconnected pin to itself. A cell master pin without a pin row is unconnected.
//!
//! Masks: a segment has the mask of its row and a cell shape that of its master. A via has the
//! masks that its own `MASK viaMaskNum` gives (DEF "Vias"; the masks of the definition alone
//! give a placed via none): the digit of a layer is the mask of its one rectangle there; with
//! several, it is the mask of the bottom-most then left-most one, and the others keep their
//! distance to it in the definition. An I/O pin has no mask here: the database does not keep
//! `MASK` of `PINS` ([`io_pin_shapes`]).
//!
//! Work: one parallel pass per table in fixed chunks, each chunk listing its shapes in row
//! order; the lists are joined in chunk order, so the shape list is the same at any thread
//! count. Memory: 32 bytes per shape.

use std::collections::BTreeSet;
use std::num::NonZeroU8;

use craft_api::diag::Diagnostic;
use craft_core::geom::{Point, Rect, place_rect, turn_rect};
use craft_core::mask::{Mask, ViaMask};
use craft_db::library::{Layer, LayerKind, PinUse, Shape as LibShape};
use craft_db::{
    BlockageKind, Design, LibSet, MasterRef, PlaceStatus, RouteKind, Seg, SegForm, ViaRef, seg_rect,
};
use craft_kernel::try_map;

use crate::codes::{SHAPE_OUT_OF_RANGE, VIA_WITHOUT_SHAPES};
use crate::rules::Tech;
use crate::shape::{Class, Owner, Shape};

/// The rows per task.
const GRAIN: usize = 4096;

#[allow(clippy::cast_possible_truncation, reason = "the grain fits 32 bits")]
fn pass(
    n: u32,
    keep: &(dyn Fn(&Shape) -> bool + Sync),
    f: impl Fn(u32, &mut Vec<Shape>, &mut Vec<String>) + Sync,
) -> Result<(Vec<Vec<Shape>>, Vec<String>), Diagnostic> {
    let chunks: Vec<(u32, u32)> = (0..n)
        .step_by(GRAIN)
        .map(|s| (s, s.saturating_add(GRAIN as u32).min(n)))
        .collect();
    let parts = try_map(&chunks, |_, &(s, e)| {
        let mut v = Vec::new();
        let mut bad = Vec::new();
        for r in s..e {
            f(r, &mut v, &mut bad);
        }
        // What the caller does not want never leaves the task, so a check of a few shapes of a
        // large design holds a chunk of the table, not the table.
        v.retain(|s| keep(s));
        Ok((v, bad))
    })?;
    let mut shapes = Vec::with_capacity(parts.len());
    let mut bad = Vec::new();
    for (v, b) in parts {
        shapes.push(v);
        bad.extend(b);
    }
    Ok((shapes, bad))
}

fn layer16(l: usize) -> Option<u16> {
    u16::try_from(l).ok()
}

/// The rectangles of each via definition (library vias, then design vias), relative to the
/// via origin; `None` for a definition without rectangles.
pub type ViaShapes = Option<Vec<(u16, Rect)>>;

/// The via definitions' rectangles: library vias, then design vias, each indexed as the
/// `ViaRef` of a via row.
#[must_use]
pub fn via_shapes(d: &Design, libs: &LibSet) -> (Vec<ViaShapes>, Vec<ViaShapes>) {
    let keep = |shapes: &[LibShape]| -> Vec<(u16, Rect)> {
        shapes
            .iter()
            .filter_map(|s| Some((layer16(s.layer.index())?, s.rect)))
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

fn mask_of(m: Option<u32>) -> Mask {
    m.and_then(|m| NonZeroU8::new(u8::try_from(m).ok()?))
}

/// The masks of the rectangles of each via definition, in the order of [`via_shapes`].
struct ViaDefMasks {
    lib: Vec<Vec<Mask>>,
    design: Vec<Vec<Mask>>,
}

impl ViaDefMasks {
    fn new(d: &Design, libs: &LibSet) -> ViaDefMasks {
        let keep = |shapes: &[LibShape]| -> Vec<Mask> {
            shapes
                .iter()
                .filter(|s| layer16(s.layer.index()).is_some())
                .map(|s| mask_of(s.mask))
                .collect()
        };
        let t = &d.via_defs;
        ViaDefMasks {
            lib: libs.vias().iter().map(|v| keep(&v.shapes)).collect(),
            design: (0..t.len())
                .map(|i| t.shapes_of(i).map_or_else(Vec::new, |s| keep(&s)))
                .collect(),
        }
    }

    fn of(&self, via: ViaRef) -> &[Mask] {
        let list = match via {
            ViaRef::Lib(i) => self.lib.get(i as usize),
            ViaRef::Design(id) => self.design.get(id.raw() as usize),
        };
        list.map_or(&[], Vec::as_slice)
    }
}

/// The mask of each rectangle of one placed via: `placed` its rectangles, `def` the masks of
/// its definition, `given` the masks of the via itself.
fn via_masks(
    layers: &[Layer],
    placed: &[(u16, Option<Rect>)],
    def: &[Mask],
    given: ViaMask,
) -> Vec<Mask> {
    let cut = placed.iter().map(|p| usize::from(p.0)).find(|&l| {
        layers
            .get(l)
            .is_some_and(|layer| layer.kind == LayerKind::Cut)
    });
    let digit = |l: usize| match cut {
        Some(c) if l == c => given.cut(),
        Some(c) if l < c => given.bottom(),
        Some(_) => given.top(),
        None => None,
    };
    placed
        .iter()
        .enumerate()
        .map(|(k, &(layer, _))| {
            let l = usize::from(layer);
            let first = digit(l)?;
            let mine = || placed.iter().enumerate().filter(|(_, p)| p.0 == layer);
            if mine().count() == 1 {
                return Some(first);
            }
            // The bottom-most, then left-most rectangle of the layer.
            let anchor = mine()
                .filter_map(|(i, p)| Some((i, p.1?)))
                .min_by_key(|(i, r)| (r.lo.y, r.lo.x, *i))?
                .0;
            if anchor == k {
                return Some(first);
            }
            let (a, m) = (def.get(anchor).copied()??, def.get(k).copied()??);
            let n = i64::from(layers.get(l)?.mask_count().max(1));
            let mask = (i64::from(m.get()) - i64::from(a.get()) + i64::from(first.get()) - 1)
                .rem_euclid(n)
                + 1;
            NonZeroU8::new(u8::try_from(mask).ok()?)
        })
        .collect()
}

/// The layer, rectangle and owner of I/O pin `r`, when it has a shape. `bad` is called when the
/// shape leaves the coordinate range.
pub(crate) fn io_pin_shape(d: &Design, r: u32, bad: impl FnOnce()) -> Option<(u16, Rect, Owner)> {
    let io = &d.io_pins;
    if !*io.alive.get(r) || *io.status.get(r) == PlaceStatus::Unplaced {
        return None;
    }
    let shape = *io.shape.get(r);
    let layer = io.layer_of(craft_core::id::IoPinId::new(r))?;
    if shape.width() <= 0 || shape.height() <= 0 {
        return None;
    }
    let layer = layer16(layer.index())?;
    let Some(rect) = turn_rect(shape, *io.orient.get(r), *io.at.get(r)) else {
        bad();
        return None;
    };
    let owner = match d.ports.net_of(*io.port.get(r)) {
        Some(n) => Owner::Net(n.raw()),
        None => Owner::Pin(u32::MAX, r),
    };
    Some((layer, rect, owner))
}

/// The layer and rectangle of every I/O pin shape on a layer of `tech` with several masks:
/// what [`Tech::mask_unrecorded`] holds.
#[must_use]
pub fn io_pin_shapes(d: &Design, tech: &Tech) -> BTreeSet<(u16, Rect)> {
    (0..d.io_pins.len())
        .filter_map(|r| io_pin_shape(d, r, || {}))
        .filter(|(l, _, _)| tech.masks_of(usize::from(*l)) > 1)
        .map(|(l, r, _)| (l, r))
        .collect()
}

/// The rectangle of a route segment row with the DEF extension rules: an extension the file
/// leaves out is half the width for regular wiring and 0 for special wiring. `None` for a
/// virtual connection or a rectangle that leaves the 32-bit range.
#[must_use]
pub fn seg_rect_at(d: &Design, r: u32) -> Option<Rect> {
    let g = &d.segs;
    let kind = *g.kind.get(r);
    let width = *g.width.get(r);
    let half = if kind == RouteKind::Regular {
        width / 2
    } else {
        0
    };
    let s = Seg {
        mask: None,
        net: *g.net.get(r),
        layer: *g.layer.get(r),
        a: *g.a.get(r),
        b: *g.b.get(r),
        width,
        ext_a: Some(g.ext_a.get(r).unwrap_or(half)),
        ext_b: Some(g.ext_b.get(r).unwrap_or(half)),
        kind,
        status: *g.status.get(r),
        shape: *g.shape.get(r),
        form: *g.form.get(r),
    };
    seg_rect(&s)
}

/// The shapes of `d` and the notes and errors of the extraction (`DRC0103`, `DRC0104`).
/// `supply` gives the supply net (by row) of a pin without a net: instance row and pin name.
///
/// # Errors
/// The first error of a task (none today).
pub fn shapes_of(
    d: &Design,
    libs: &LibSet,
    supply: &(dyn Fn(u32, &str) -> Option<u32> + Sync),
) -> Result<(Vec<Shape>, Vec<Diagnostic>), Diagnostic> {
    shapes_where(d, libs, supply, &|_| true)
}

/// [`shapes_of`] keeping the shapes that `keep` accepts. The shapes are filtered in the task
/// that makes them (4096 rows of a table at a time), so the memory is what is kept and a chunk.
///
/// # Errors
/// The first error of a task (none today).
#[allow(clippy::too_many_lines, reason = "one pass per table")]
pub fn shapes_where(
    d: &Design,
    libs: &LibSet,
    supply: &(dyn Fn(u32, &str) -> Option<u32> + Sync),
    keep: &(dyn Fn(&Shape) -> bool + Sync),
) -> Result<(Vec<Shape>, Vec<Diagnostic>), Diagnostic> {
    let mut lists: Vec<Vec<Shape>> = Vec::new();
    let mut bad: Vec<String> = Vec::new();
    let mut add = |r: (Vec<Vec<Shape>>, Vec<String>)| {
        lists.extend(r.0);
        bad.extend(r.1);
    };
    // Segments.
    let g = &d.segs;
    add(pass(g.len(), keep, |r, v, bad| {
        if !*g.alive.get(r) || *g.form.get(r) == SegForm::Virtual {
            return;
        }
        let kind = *g.kind.get(r);
        let (Some(rect), Some(layer)) = (seg_rect_at(d, r), layer16(g.layer.get(r).index())) else {
            bad.push(format!("route segment {r}"));
            return;
        };
        v.push(Shape {
            layer,
            owner: Owner::Net(g.net.get(r).raw()),
            rect,
            mask: *g.mask.get(r),
            class: if kind == RouteKind::Special {
                Class::Special
            } else {
                Class::Routed
            },
        });
    })?);
    // Vias.
    let (lib_vias, design_vias) = via_shapes(d, libs);
    let w = &d.vias;
    let def_masks = libs
        .layers()
        .iter()
        .any(|l| l.mask_count() > 1)
        .then(|| ViaDefMasks::new(d, libs));
    let shapes_of = |r: u32| -> Option<&Vec<(u16, Rect)>> {
        match *w.via.get(r) {
            ViaRef::Lib(i) => lib_vias.get(i as usize)?.as_ref(),
            ViaRef::Design(id) => design_vias.get(id.raw() as usize)?.as_ref(),
        }
    };
    add(pass(w.len(), keep, |r, v, bad| {
        if !*w.alive.get(r) {
            return;
        }
        let Some(list) = shapes_of(r) else { return };
        let (at, o) = (*w.at.get(r), *w.orient.get(r));
        let class = if *w.kind.get(r) == RouteKind::Special {
            Class::SpecialVia
        } else {
            Class::Routed
        };
        let owner = Owner::Net(w.net.get(r).raw());
        let given = *w.mask.get(r);
        let masks = def_masks.as_ref().filter(|_| !given.is_none()).map(|m| {
            let placed: Vec<(u16, Option<Rect>)> = list
                .iter()
                .map(|&(l, q)| (l, turn_rect(q, o, at)))
                .collect();
            via_masks(libs.layers(), &placed, m.of(*w.via.get(r)), given)
        });
        for (k, &(layer, rect)) in list.iter().enumerate() {
            match turn_rect(rect, o, at) {
                Some(q) => v.push(Shape {
                    layer,
                    owner,
                    rect: q,
                    class,
                    mask: masks.as_ref().and_then(|m| m.get(k).copied().flatten()),
                }),
                None => bad.push(format!("via {r}")),
            }
        }
    })?);
    let bare = (0..w.len())
        .filter(|&r| *w.alive.get(r) && shapes_of(r).is_none())
        .count();
    // Cells: pins and obstructions.
    let pins = d.inst_pins();
    let t = &d.insts;
    add(pass(t.len(), keep, |r, v, bad| {
        if !*t.alive.get(r) || *t.status.get(r) == PlaceStatus::Unplaced {
            return;
        }
        let MasterRef::LibCell(c) = *t.master.get(r) else {
            return;
        };
        if c.raw() >= libs.cell_count() {
            return;
        }
        let m = libs.master(c);
        let at = Point {
            x: *t.x.get(r),
            y: *t.y.get(r),
        };
        let o = *t.orient.get(r);
        let row = pins.row(r as usize);
        for (ix, mp) in m.pins.iter().enumerate() {
            let pin = row
                .iter()
                .find(|&&p| &**d.names.get(d.pins.port.get(p.raw()).raw()) == mp.name.as_str());
            let net = pin.and_then(|&p| *d.pins.net.get(p.raw()));
            let owner = match (
                net.map(craft_core::id::NetId::raw)
                    .or_else(|| supply(r, &mp.name)),
                mp.use_,
            ) {
                (Some(n), _) => Owner::Net(n),
                (None, PinUse::Power) => Owner::FloatingPower,
                (None, PinUse::Ground) => Owner::FloatingGround,
                (None, _) => Owner::Pin(r, u32::try_from(ix).unwrap_or(u32::MAX)),
            };
            for s in &mp.shapes {
                let (Some(layer), Some(rect)) =
                    (layer16(s.layer.index()), place_rect(s.rect, m.size, o, at))
                else {
                    bad.push(format!("pin {} of instance {r}", mp.name));
                    continue;
                };
                v.push(Shape {
                    layer,
                    owner,
                    rect,
                    class: Class::Fixed,
                    mask: mask_of(s.mask),
                });
            }
        }
        for s in &m.obstructions {
            let (Some(layer), Some(rect)) =
                (layer16(s.layer.index()), place_rect(s.rect, m.size, o, at))
            else {
                bad.push(format!("obstruction of instance {r}"));
                continue;
            };
            v.push(Shape {
                layer,
                owner: Owner::Obstruction(r),
                rect,
                class: Class::Fixed,
                mask: mask_of(s.mask),
            });
        }
    })?);
    // I/O pins.
    add(pass(d.io_pins.len(), keep, |r, v, bad| {
        if let Some((layer, rect, owner)) = io_pin_shape(d, r, || bad.push(format!("I/O pin {r}")))
        {
            v.push(Shape {
                layer,
                owner,
                rect,
                class: Class::Fixed,
                mask: None,
            });
        }
    })?);
    // Routing blockages.
    let b = &d.blockages;
    add(pass(b.len(), keep, |r, v, _| {
        if !*b.alive.get(r) || *b.kind.get(r) != BlockageKind::Routing {
            return;
        }
        let Some(layer) = b
            .layer_of(craft_core::id::BlockageId::new(r))
            .and_then(|l| layer16(l.index()))
        else {
            return;
        };
        v.push(Shape {
            layer,
            owner: Owner::Blockage(r),
            rect: *b.rect.get(r),
            class: Class::Fixed,
            mask: None,
        });
    })?);
    let mut out = lists
        .iter()
        .flatten()
        .next()
        .copied()
        .map_or_else(Vec::new, |f| crate::engine::join_lists(&lists, f));
    let nlayers = libs.layers().len();
    out.retain(|s| (s.layer as usize) < nlayers && s.rect.width() > 0 && s.rect.height() > 0);
    let mut diags = Vec::new();
    if bare > 0 {
        diags.push(Diagnostic::new(
            VIA_WITHOUT_SHAPES,
            format!("{bare} vias have a definition without rectangles and add no shapes"),
        ));
    }
    if let Some(first) = bad.first() {
        diags.push(Diagnostic::new(
            SHAPE_OUT_OF_RANGE,
            format!(
                "{} shapes leave the 32-bit coordinate range; first: {first}",
                bad.len()
            ),
        ));
    }
    Ok((out, diags))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layers() -> Vec<Layer> {
        [LayerKind::Routing, LayerKind::Cut, LayerKind::Routing]
            .into_iter()
            .map(|kind| Layer {
                masks: Some(3),
                name: String::new(),
                kind,
                direction: None,
                pitch: Point { x: 0, y: 0 },
                offset: Point { x: 0, y: 0 },
                width: 10,
                r_kohm_per_um: None,
                c_ff_per_um: None,
                via_r_kohm: None,
            })
            .collect()
    }

    fn at(layer: u16, x: i32, y: i32) -> (u16, Option<Rect>) {
        let r = Rect::new(
            Point { x, y },
            Point {
                x: x + 10,
                y: y + 10,
            },
        );
        (layer, Some(r))
    }

    fn numbers(m: &[Mask]) -> Vec<u8> {
        m.iter().map(|m| m.map_or(0, NonZeroU8::get)).collect()
    }

    #[test]
    fn the_digits_of_a_via_are_for_its_bottom_cut_and_top_layer() {
        let placed = [at(0, 0, 0), at(1, 0, 0), at(2, 0, 0)];
        let def = [None; 3];
        let of = |text| {
            numbers(&via_masks(
                &layers(),
                &placed,
                &def,
                ViaMask::from_hex(text).unwrap(),
            ))
        };
        assert_eq!(of("123"), [3, 2, 1]);
        assert_eq!(of("013"), [3, 1, 0]);
        assert_eq!(of("200"), [0, 0, 2]);
    }

    #[test]
    fn the_cuts_of_an_array_keep_their_distance_to_the_lower_left_one() {
        // Four cuts, the upper left one first: the lower left one is the third.
        let placed = [at(1, 0, 20), at(1, 20, 20), at(1, 0, 0), at(1, 20, 0)];
        let def: Vec<Mask> = [3, 1, 2, 3].into_iter().map(NonZeroU8::new).collect();
        let got = via_masks(&layers(), &placed, &def, ViaMask::from_hex("010").unwrap());
        // The lower left cut is mask 1 instead of 2: every cut moves back by one of three.
        assert_eq!(numbers(&got), [2, 3, 1, 2]);
        // Without masks in the definition only the lower left cut has one.
        let bare = [None; 4];
        let got = via_masks(&layers(), &placed, &bare, ViaMask::from_hex("010").unwrap());
        assert_eq!(numbers(&got), [0, 0, 1, 0]);
    }
}
