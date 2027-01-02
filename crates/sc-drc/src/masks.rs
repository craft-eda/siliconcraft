//! The checks that only a layer with several masks has: a shape without a mask (`DRC0025`) and
//! the same-mask spacing of metal.
//!
//! Same-mask spacing (`SAMEMASK` and `MASK` spacing tables) is a rule between the shapes of one
//! mask as they are printed: the union of the touching shapes of one owner **and one mask**.
//! A polygon of one mask is that union itself. A polygon of several (touching shapes of one net
//! may have different masks) is built again per mask from its shapes, so its parts of one mask
//! that another mask joins are checked against each other. A shape without a mask is in no
//! such union. The plain spacing rules are those of the polygons, whatever their masks
//! (`check.rs`); a same-mask table only adds to them.
//!
//! Work: one union per polygon of several masks and mask, in the window that sees it; none for
//! a polygon of one mask, and nothing on a layer without a same-mask rule.

use std::borrow::Cow;

use craft_core::geom::Rect;
use craft_core::mask::Mask;

use crate::check::{FacingSide, Mr, axis, between, faced, marker_sides, overlaps, owns, pair};
use crate::engine::Engine;
use crate::index::meets;
use crate::poly::{self, Geom, Piece};
use crate::rules::{Axis, FacingEdge};
use crate::shape::{Class, Owner};
use crate::violation::{Measure, Rule, Violation};
use craft_db::library::LayerKind;

/// The metal of one polygon that is of one mask.
struct Part<'a> {
    mask: Mask,
    geom: Cow<'a, Geom>,
}

/// The edge of `part` that faces `other` across a gap along `axis`.
fn facing(part: &Geom, m: Rect, other: Rect, axis: Axis) -> FacingEdge {
    let side = FacingSide::new(m, other, axis);
    part.loops
        .iter()
        .flatten()
        .find_map(|e| side.line_end(e))
        .unwrap_or(FacingEdge::NoLineEnd)
}

impl Engine {
    /// `DRC0025`: the shapes on `layer` in the scope that have no mask, owned by their lower
    /// left corner. A routing blockage and an obstruction of a cut layer that is no cut are
    /// keep-outs and not metal; [`crate::Tech::mask_unrecorded`] names the shapes whose mask
    /// the database does not keep.
    pub(crate) fn unmasked(&self, layer: u16, region: Rect, out: &mut Vec<Violation>) {
        let l = usize::from(layer);
        let cut = self.tech.layers[l].kind == LayerKind::Cut;
        let mut found: Vec<(Rect, Owner)> = Vec::new();
        self.for_shapes(layer, region, |s| {
            let s = self.shapes[s as usize];
            if s.mask.is_none()
                && self.scope.active(s.class)
                && owns(region, s.rect.lo)
                && !matches!(s.owner, Owner::Blockage(_))
                && !(cut
                    && matches!(s.owner, Owner::Obstruction(_))
                    && !self.is_real_cut(l, s.rect))
                && !(s.class == Class::Fixed
                    && self.tech.mask_unrecorded.contains(&(layer, s.rect)))
            {
                found.push((s.rect, s.owner));
            }
            std::ops::ControlFlow::Continue(())
        });
        out.extend(found.into_iter().map(|(rect, owner)| Violation {
            layer,
            rect,
            rule: Rule::NoMask,
            owners: [Some(owner), None],
            measure: None,
        }));
    }

    /// The parts of the polygons `polys` by mask.
    fn parts(&self, polys: &[u32]) -> Vec<(u32, Part<'_>)> {
        let mut out = Vec::new();
        for &p in polys {
            let poly = &self.polys[p as usize];
            let mask_of = |s: &u32| self.shapes[*s as usize].mask;
            let first = poly.shapes.first().and_then(mask_of);
            if poly.shapes.iter().all(|s| mask_of(s) == first) {
                if first.is_some() {
                    out.push((
                        p,
                        Part {
                            mask: first,
                            geom: Cow::Borrowed(&poly.geom),
                        },
                    ));
                }
                continue;
            }
            let mut masks: Vec<Mask> = poly.shapes.iter().map(mask_of).collect();
            masks.sort_unstable();
            masks.dedup();
            masks.retain(Option::is_some);
            for mask in masks {
                let rects: Vec<(Rect, bool)> = poly
                    .shapes
                    .iter()
                    .filter(|s| mask_of(s) == mask)
                    .map(|&s| {
                        let s = self.shapes[s as usize];
                        (s.rect, !self.scope.active(s.class))
                    })
                    .collect();
                // Too large for the union: the shapes, as for a whole polygon.
                let geom = poly::build(&rects).unwrap_or_else(|_| Geom {
                    maxrects: rects
                        .iter()
                        .map(|&(rect, fixed)| Piece { rect, fixed })
                        .collect(),
                    ..Geom::default()
                });
                out.push((
                    p,
                    Part {
                        mask,
                        geom: Cow::Owned(geom),
                    },
                ));
            }
        }
        out
    }

    /// The pairs of metal of one mask closer than the spacing tables ask of one mask, for the
    /// polygons `polys` that meet `q`.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "list lengths are below 2^32"
    )]
    pub(crate) fn same_mask_spacing(
        &self,
        layer: u16,
        region: Rect,
        polys: &[u32],
        q: Rect,
        out: &mut Vec<Violation>,
    ) {
        let parts = self.parts(polys);
        // The maximal rectangles of the parts; `Mr::poly` is the part here.
        let mut mrs: Vec<Mr> = Vec::new();
        for (i, (p, part)) in parts.iter().enumerate() {
            for (k, &piece) in part.geom.maxrects.iter().enumerate() {
                if meets(piece.rect, q) {
                    mrs.push(Mr {
                        poly: i as u32,
                        k: k as u32,
                        owner: self.polys[*p as usize].owner,
                        piece,
                    });
                }
            }
        }
        let reach = i64::from(self.tech.reach(usize::from(layer)));
        Self::pairs(&mut mrs, reach, |a, b| {
            let (pa, pb) = (&parts[a.poly as usize].1, &parts[b.poly as usize].1);
            if pa.mask != pb.mask || (a.piece.fixed && b.piece.fixed) {
                return;
            }
            let (ra, rb) = (a.piece.rect, b.piece.rect);
            let (dx, px) = axis(ra.lo.x, ra.hi.x, rb.lo.x, rb.hi.x);
            let (dy, py) = axis(ra.lo.y, ra.hi.y, rb.lo.y, rb.hi.y);
            // Metal that meets is one union, or a short.
            if (dx == 0 && dy == 0) || overlaps(ra, rb) {
                return;
            }
            let marker = between(ra, rb);
            if !owns(region, marker.lo) {
                return;
            }
            let close = |mask| {
                self.too_close(
                    layer,
                    (a, b),
                    [(dx, px), (dy, py)],
                    mask,
                    &|m, other, axis| {
                        facing(
                            &parts[m.poly as usize].1.geom,
                            m.piece.rect,
                            other.piece.rect,
                            axis,
                        )
                    },
                )
            };
            let Some(measure) = close(pa.mask) else {
                return;
            };
            // The polygons report what holds for any masks, unless another mask lies between
            // the two parts: then only the parts of one mask see the gap.
            if close(None).is_some_and(|m| required(m) >= required(measure)) {
                return;
            }
            let prl = px.max(py);
            let kind = if prl <= 0 { 2 } else { u8::from(dx != 0) };
            let mut sides = [false; 4];
            for e in pa.geom.loops.iter().chain(&pb.geom.loops).flatten() {
                marker_sides(e, marker, prl, &mut sides);
            }
            if !faced(sides, kind)
                || (!self.has_route(layer, a, marker) && !self.has_route(layer, b, marker))
            {
                return;
            }
            out.push(Violation {
                layer,
                rect: marker,
                rule: Rule::MetalSpacing,
                owners: pair((a.owner, b.owner)),
                measure: Some(measure),
            });
        });
    }
}

/// The distance a measure says is required.
fn required(m: Measure) -> i64 {
    match m {
        Measure::Spacing { required, .. }
        | Measure::Diagonal { required, .. }
        | Measure::Width { required, .. }
        | Measure::Area { required, .. } => required,
    }
}
