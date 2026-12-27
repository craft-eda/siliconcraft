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
//! Work: one parallel pass per table in fixed chunks, each chunk listing its shapes in row
//! order; the lists are joined in chunk order, so the shape list is the same at any thread
//! count. Memory: 28 bytes per shape.

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect, place_rect, turn_rect};
use sc_db::library::{PinUse, Shape as LibShape, ViaParams};
use sc_db::{
    BlockageKind, Design, LibSet, MasterRef, PlaceStatus, RouteKind, Seg, SegForm, ViaRef, seg_rect,
};
use sc_kernel::try_map;

use crate::codes::{SHAPE_OUT_OF_RANGE, VIA_WITHOUT_SHAPES};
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
        .map(|i| {
            if !*t.alive.get(i) {
                return None;
            }
            if !*t.generated.get(i) {
                let r: Vec<LibShape> = t
                    .rects
                    .get(i)
                    .iter()
                    .map(|&(layer, rect)| LibShape {
                        mask: None,
                        layer,
                        rect,
                    })
                    .collect();
                return (!r.is_empty()).then(|| keep(&r));
            }
            let p = *t.params.get(i);
            let params = ViaParams {
                rule: String::new(),
                cut_size: p.cut_size,
                cut_spacing: p.cut_spacing,
                enc_bottom: p.enc_bottom,
                enc_top: p.enc_top,
                rows: p.rows,
                cols: p.cols,
                origin: p.origin,
                offset_bottom: p.offset_bottom,
                offset_top: p.offset_top,
                pattern: p.pattern.map(|_| String::new()),
            };
            params
                .shapes(*t.bottom.get(i), *t.cut.get(i), *t.top.get(i))
                .map(|s| keep(&s))
        })
        .collect();
    (lib, design)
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
        for &(layer, rect) in list {
            match turn_rect(rect, o, at) {
                Some(q) => v.push(Shape {
                    layer,
                    owner,
                    rect: q,
                    class,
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
                net.map(sc_core::id::NetId::raw)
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
            });
        }
    })?);
    // I/O pins.
    let io = &d.io_pins;
    add(pass(io.len(), keep, |r, v, bad| {
        if !*io.alive.get(r) || *io.status.get(r) == PlaceStatus::Unplaced {
            return;
        }
        let shape = *io.shape.get(r);
        let Some(layer) = io.layer_of(sc_core::id::IoPinId::new(r)) else {
            return;
        };
        if shape.width() <= 0 || shape.height() <= 0 {
            return;
        }
        let Some(layer) = layer16(layer.index()) else {
            return;
        };
        let Some(rect) = turn_rect(shape, *io.orient.get(r), *io.at.get(r)) else {
            bad.push(format!("I/O pin {r}"));
            return;
        };
        let owner = match d.ports.net_of(*io.port.get(r)) {
            Some(n) => Owner::Net(n.raw()),
            None => Owner::Pin(u32::MAX, r),
        };
        v.push(Shape {
            layer,
            owner,
            rect,
            class: Class::Fixed,
        });
    })?);
    // Routing blockages.
    let b = &d.blockages;
    add(pass(b.len(), keep, |r, v, _| {
        if !*b.alive.get(r) || *b.kind.get(r) != BlockageKind::Routing {
            return;
        }
        let Some(layer) = b
            .layer_of(sc_core::id::BlockageId::new(r))
            .and_then(|l| layer16(l.index()))
        else {
            return;
        };
        v.push(Shape {
            layer,
            owner: Owner::Blockage(r),
            rect: *b.rect.get(r),
            class: Class::Fixed,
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
