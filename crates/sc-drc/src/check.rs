//! The checks of one region: every violation whose owning point lies in the region.
//!
//! The owning point of a violation decides which region reports it, so regions that tile the
//! layout report each violation once: the lower left corner of the rectangle of a pair rule
//! (short, spacing, cut spacing), the anchor of a polygon for its shape rules (width, area,
//! enclosed area, step, grid), the lower left corner of the marker for the edge rules (end of line, keep-out, corner
//! spacing) and the lower left corner of a cut for its enclosure. A region reads shapes up to the largest rule
//! distance of each layer beyond its edge (its halo).
//!
//! The rules follow the LEF/DEF 6.0 reference (see `rules.rs`); the way a violation is
//! measured and drawn (the maximal rectangles of each polygon as the shapes of a spacing check,
//! the corner distance, the rectangle between the two shapes, the true-edge and the fixed-part
//! conditions) follows the reference checker (`TritonRoute`) so that the two can be compared.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

use craft_core::geom::{Point, Rect};
use craft_core::mask::Mask;
use craft_db::library::EnclosureSide;

use crate::adjacent::CutFacts;
use crate::engine::{Engine, Poly};
use crate::poly::{self, Dir, Edge, Piece};
use crate::rules::{Axis, FacingEdge, Overhang, Side, SpacingPair};
use crate::shape::{Class, Masks, Owner, mask_bit};
use crate::violation::{Measure, Rule, Violation};
use craft_db::library::LayerKind;

/// A maximal rectangle with its polygon.
#[derive(Clone, Copy)]
pub(crate) struct Mr {
    pub(crate) poly: u32,
    pub(crate) k: u32,
    pub(crate) owner: Owner,
    pub(crate) piece: Piece,
}

impl Mr {
    pub(crate) fn width(&self) -> i64 {
        self.piece.rect.width().min(self.piece.rect.height())
    }
    pub(crate) fn id(&self) -> (u32, u32) {
        (self.poly, self.k)
    }
}

pub(crate) fn grow(r: Rect, d: i64) -> Rect {
    let c = |v: i32, s: i64| {
        i32::try_from((i64::from(v) + s).clamp(i64::from(i32::MIN), i64::from(i32::MAX)))
            .unwrap_or(v)
    };
    Rect {
        lo: Point {
            x: c(r.lo.x, -d),
            y: c(r.lo.y, -d),
        },
        hi: Point {
            x: c(r.hi.x, d),
            y: c(r.hi.y, d),
        },
    }
}

/// True when `p` lies in `region` (half open): the one place that decides which window owns a
/// violation.
///
/// The owning point of every violation lies within `Tech::edit_reach` of each shape whose change can
/// create or remove it, or inside the box of a polygon that changed. The incremental check of the
/// repair (`Store::edit_rects` gives the boxes, the caller grows them by `Tech::edit_reach`) relies on it:
/// a window it does not check again keeps its list. A new rule picks its owning point by this
/// rule, and `Tech::edit_reach` or `Tech::edge_reach` grows with its distances. The owning point of
/// each rule:
///
/// - Pairs of metal, cuts and shorts: the lower left corner of the marker, which lies between
///   the two shapes, so within their spacing of both.
/// - Rules of one polygon (width, area, enclosed area, step, grid): the anchor of the polygon,
///   inside its box; a change of the polygon puts the box among the regions.
/// - Keep-out of a line end: the lower left corner of its marker, as for the edge rules; the
///   metal, cuts and line ends that its clauses read lie within `eol_keepout::reach` of it,
///   part of the halo and of `Tech::edit_reach`.
/// - Spacing between two cut layers: the lower left corner of the marker between the two cuts,
///   on the upper layer. An edit of either cut layer changes violations of the upper one, so
///   a check by layers takes `Tech::cut_partners` with the edited layer.
/// - Enclosure and minimum cut: the lower left corner of the cut, or of the marker between the
///   metal and the cut, so within the length of the rule of both; the metal is a polygon.
/// - Line end enclosure: the lower left corner of the cut. The line end is within the enclosure
///   and the `eolWidth` of it, the metal in front within the spacings of the rule of the line
///   end, and the other cuts within their distance of the cut (`eol_enclosure::reach`, part of
///   the halo). It is a check of the routing layer, so an edit of a cut layer on either side
///   checks it again.
/// - End of line, keep-out and corner spacing: the lower left corner of the marker (not an end
///   of the edge: an edge is as long as a wire). The marker lies within the rule's distances of
///   the edge and of the other shape. The edge is a line end shorter than the `width` of the
///   rule, and its parallel edge lies beyond the far end (`Tech::edit_reach` has both); a corner rule
///   looks from the corner out to the spacing, and the marker lies between the two corners.
pub(crate) fn owns(region: Rect, p: Point) -> bool {
    region.contains(p)
}

/// The gap of two intervals (0 when they meet) and their overlap (negative gap when apart).
pub(crate) fn axis(a0: i32, a1: i32, b0: i32, b1: i32) -> (i64, i64) {
    let lo = i64::from(a0.max(b0));
    let hi = i64::from(a1.min(b1));
    ((lo - hi).max(0), hi - lo)
}

/// Marks in `sides` (bottom, top, left, right) the sides of `m` that the boundary edge `e`
/// lies on, as the reference checker reads it for a pair with the run length `prl`.
pub(crate) fn marker_sides(e: &Edge, m: Rect, prl: i64, sides: &mut [bool; 4]) {
    // The reference checker reads an edge by its start and end, not by its lower and upper
    // end.
    let (lo, hi) = (e.a, e.b);
    let [fb, ft, fl, fr] = sides;
    if prl <= 0 {
        match e.dir {
            Dir::W if lo.y == m.lo.y => *fb = true,
            Dir::E if lo.y == m.hi.y => *ft = true,
            Dir::N if lo.x == m.lo.x => *fl = true,
            Dir::S if lo.x == m.hi.x => *fr = true,
            _ => {}
        }
    } else {
        match e.dir {
            Dir::W if lo.y >= m.lo.y && lo.y < m.hi.y && lo.x > m.lo.x && hi.x < m.hi.x => {
                *fb = true;
            }
            Dir::E if lo.y > m.lo.y && lo.y <= m.hi.y && hi.x > m.lo.x && lo.x < m.hi.x => {
                *ft = true;
            }
            Dir::N if lo.x >= m.lo.x && lo.x < m.hi.x && hi.y > m.lo.y && lo.y < m.hi.y => {
                *fl = true;
            }
            Dir::S if lo.x > m.lo.x && lo.x <= m.hi.x && lo.y > m.lo.y && hi.y < m.hi.y => {
                *fr = true;
            }
            _ => {}
        }
    }
}

/// True when the sides found are the two that `kind` asks for (0 along y, 1 along x, 2 either).
pub(crate) fn faced([fb, ft, fl, fr]: [bool; 4], kind: u8) -> bool {
    ((kind == 0 || kind == 2) && fb && ft) || ((kind == 1 || kind == 2) && fl && fr)
}

/// The side of a rectangle towards another across a gap, for [`FacingSide::line_end`].
pub(crate) struct FacingSide {
    axis: Axis,
    dir: Dir,
    at: i32,
    lo: i32,
    hi: i32,
    /// The point of the side nearest to the other rectangle.
    pub(crate) near: Point,
}

impl FacingSide {
    /// The side of `r` towards `other` across a gap along `axis`.
    pub(crate) fn new(r: Rect, other: Rect, axis: Axis) -> FacingSide {
        // The side of `r` towards `other`, its direction on a boundary (the polygon on its
        // left) and the extent of the side.
        let (dir, at, lo, hi) = match axis {
            Axis::X if r.hi.x <= other.lo.x => (Dir::N, r.hi.x, r.lo.y, r.hi.y),
            Axis::X => (Dir::S, r.lo.x, r.lo.y, r.hi.y),
            Axis::Y if r.hi.y <= other.lo.y => (Dir::W, r.hi.y, r.lo.x, r.hi.x),
            Axis::Y => (Dir::E, r.lo.y, r.lo.x, r.hi.x),
        };
        let near = match axis {
            Axis::X => Point {
                x: at,
                y: other.lo.y.clamp(lo, hi),
            },
            Axis::Y => Point {
                x: other.lo.x.clamp(lo, hi),
                y: at,
            },
        };
        FacingSide {
            axis,
            dir,
            at,
            lo,
            hi,
            near,
        }
    }

    /// The line end that `e` is when it holds the whole side.
    pub(crate) fn line_end(&self, e: &Edge) -> Option<FacingEdge> {
        let (a, b) = e.ends();
        let (line, from, to) = match self.axis {
            Axis::X => (a.x, a.y, b.y),
            Axis::Y => (a.y, a.x, b.x),
        };
        (e.dir == self.dir
            && line == self.at
            && from <= self.lo
            && to >= self.hi
            && e.convex_a
            && e.convex_b)
            .then(|| FacingEdge::LineEnd(e.len()))
    }
}

/// The extent of `r` along `axis`.
fn extent(r: Rect, axis: Axis) -> i64 {
    match axis {
        Axis::X => r.width(),
        Axis::Y => r.height(),
    }
}

/// The generalised intersection of two rectangles: their common part, or the space between
/// them in a direction where they are apart.
pub(crate) fn between(a: Rect, b: Rect) -> Rect {
    let span = |a0: i32, a1: i32, b0: i32, b1: i32| {
        let (lo, hi) = (a0.max(b0), a1.min(b1));
        (lo.min(hi), lo.max(hi))
    };
    let (x0, x1) = span(a.lo.x, a.hi.x, b.lo.x, b.hi.x);
    let (y0, y1) = span(a.lo.y, a.hi.y, b.lo.y, b.hi.y);
    Rect {
        lo: Point { x: x0, y: y0 },
        hi: Point { x: x1, y: y1 },
    }
}

/// True when two rectangles share area.
pub(crate) fn overlaps(a: Rect, b: Rect) -> bool {
    a.lo.x < b.hi.x && b.lo.x < a.hi.x && a.lo.y < b.hi.y && b.lo.y < a.hi.y
}

pub(crate) fn clip(a: Rect, b: Rect) -> Option<Rect> {
    overlaps(a, b).then(|| Rect {
        lo: Point {
            x: a.lo.x.max(b.lo.x),
            y: a.lo.y.max(b.lo.y),
        },
        hi: Point {
            x: a.hi.x.min(b.hi.x),
            y: a.hi.y.min(b.hi.y),
        },
    })
}

fn is_obstruction(o: Owner) -> bool {
    matches!(o, Owner::Obstruction(_))
}

pub(crate) fn pair(owners: (Owner, Owner)) -> [Option<Owner>; 2] {
    let (a, b) = if owners.0 <= owners.1 {
        owners
    } else {
        (owners.1, owners.0)
    };
    [Some(a), Some(b)]
}

impl Engine {
    /// The masks of the shapes of `owner` on `layer` that share area with `r`.
    pub(crate) fn masks_at(&self, layer: u16, owner: Owner, r: Rect) -> Masks {
        let mut out = 0;
        self.for_shapes(layer, r, |s| {
            let s = self.shapes[s as usize];
            if s.owner == owner && overlaps(s.rect, r) {
                out |= mask_bit(s.mask);
            }
            ControlFlow::Continue(())
        });
        out
    }

    /// [`Engine::masks_at`] of the metal about the point `p`, such as a corner.
    pub(crate) fn masks_near(&self, layer: u16, owner: Owner, p: Point) -> Masks {
        self.masks_at(layer, owner, grow(Rect { lo: p, hi: p }, 1))
    }

    /// Every violation whose owning point lies in `region` (half open), sorted.
    #[must_use]
    pub fn check_region(&self, region: Rect) -> Vec<Violation> {
        self.check_layers(region, |_| true)
    }

    /// Every short whose owning point lies in `region` (half open), sorted: two shapes of
    /// different owners that overlap or touch on a routing layer, as [`Engine::check_region`]
    /// finds them, and nothing else. Only the maximal rectangles that meet are looked at, so
    /// it costs a fraction of the full check and needs a halo of one unit.
    #[must_use]
    pub fn check_shorts(&self, region: Rect) -> Vec<Violation> {
        let mut out = Vec::new();
        for (l, t) in self.tech.layers.iter().enumerate() {
            let Ok(layer) = u16::try_from(l) else { break };
            if t.kind != LayerKind::Routing {
                continue;
            }
            let mut mrs = self.mrs(layer, grow(region, 1));
            Self::pairs(&mut mrs, 0, |a, b| {
                if let Some(v) = self.metal_pair(layer, a, b)
                    && v.rule == Rule::Short
                    && owns(region, v.rect.lo)
                {
                    out.push(v);
                }
            });
        }
        crate::violation::canonical(&mut out);
        out
    }

    /// Every violation on the layers `keep` accepts whose owning point lies in `region` (half
    /// open), sorted. It is the part of [`Engine::check_region`] on those layers: an edit of
    /// shapes on a few layers changes the violations on those layers only.
    #[must_use]
    pub fn check_layers(&self, region: Rect, keep: impl Fn(u16) -> bool) -> Vec<Violation> {
        self.check_layers_as(region, false, keep)
    }

    /// [`Engine::check_region`] for a local engine, which holds whole polygons: the shape rules
    /// (width, area, enclosed area, step, grid) of every polygon that meets the region count
    /// where the violation lies, not where the anchor of the polygon does. A polygon that
    /// reaches far beyond the region (a net with many pins) has its anchor outside it, and a
    /// hole or a narrow part inside would not be counted at all.
    #[must_use]
    pub fn check_local(&self, region: Rect) -> Vec<Violation> {
        self.check_layers_as(region, true, |_| true)
    }

    fn check_layers_as(
        &self,
        region: Rect,
        local: bool,
        keep: impl Fn(u16) -> bool,
    ) -> Vec<Violation> {
        let mut out = Vec::new();
        for (l, t) in self.tech.layers.iter().enumerate() {
            let Ok(layer) = u16::try_from(l) else { break };
            if !keep(layer) {
                continue;
            }
            match t.kind {
                LayerKind::Routing => {
                    self.check_metal(layer, region, local, &mut out);
                    if !t.eol_enclosure.is_empty() {
                        self.line_end_enclosure(layer, region, &mut out);
                    }
                }
                LayerKind::Cut => self.check_cut(layer, region, &mut out),
                _ => continue,
            }
            if t.masks > 1 {
                self.unmasked(layer, region, &mut out);
            }
        }
        crate::violation::canonical(&mut out);
        out
    }

    fn mrs(&self, layer: u16, q: Rect) -> Vec<Mr> {
        let mut out = Vec::new();
        self.for_maxrects(layer, q, |p, k, piece| {
            out.push(Mr {
                poly: p,
                k,
                owner: self.polys[p as usize].owner,
                piece,
            });
        });
        out
    }

    /// The pairs of `mrs` closer than `halo` in both directions, each once.
    pub(crate) fn pairs(mrs: &mut [Mr], halo: i64, mut f: impl FnMut(&Mr, &Mr)) {
        mrs.sort_by_key(|m| (m.piece.rect.lo.x, m.id()));
        for i in 0..mrs.len() {
            let a = mrs[i];
            for b in &mrs[i + 1..] {
                if i64::from(b.piece.rect.lo.x) - i64::from(a.piece.rect.hi.x) > halo {
                    break;
                }
                let (gy, _) = axis(
                    a.piece.rect.lo.y,
                    a.piece.rect.hi.y,
                    b.piece.rect.lo.y,
                    b.piece.rect.hi.y,
                );
                if gy <= halo {
                    if a.id() < b.id() {
                        f(&a, b);
                    } else {
                        f(b, &a);
                    }
                }
            }
        }
    }

    fn check_metal(&self, layer: u16, region: Rect, local: bool, out: &mut Vec<Violation>) {
        let l = layer as usize;
        let halo = i64::from(self.tech.halo(l));
        let q = grow(region, halo + 1);
        let mut mrs = self.mrs(layer, q);
        if mrs.is_empty() {
            return;
        }
        let reach = i64::from(self.tech.reach(l));
        Self::pairs(&mut mrs, reach, |a, b| {
            if let Some(v) = self.metal_pair(layer, a, b)
                && owns(region, v.rect.lo)
            {
                out.push(v);
            }
        });
        let mut polys: Vec<u32> = mrs.iter().map(|m| m.poly).collect();
        polys.sort_unstable();
        polys.dedup();
        if self.tech.layers[l]
            .tables
            .as_ref()
            .is_some_and(|x| x.masked)
        {
            self.same_mask_spacing(layer, region, &polys, q, out);
        }
        for p in polys {
            let poly = &self.polys[p as usize];
            if local {
                let from = out.len();
                self.shape_rules(poly, out);
                let mut i = from;
                while i < out.len() {
                    if owns(region, out[i].rect.lo) {
                        i += 1;
                    } else {
                        out.swap_remove(i);
                    }
                }
            } else if owns(region, poly.anchor) {
                self.shape_rules(poly, out);
            }
        }
        let t = &self.tech.layers[l];
        if !t.eol.is_empty()
            || !t.lef58_eol.is_empty()
            || !t.eol_keepout.is_empty()
            || !t.corner_spacing.is_empty()
        {
            // The owner of an edge violation is its marker, not an end of the edge: the edge can
            // be long, and the marker is where the other shape of the rule is. The edges within
            // the reach of the rules of the region are looked at, and a tile keeps the
            // violations whose marker it owns.
            let reach = i64::from(self.tech.edge_reach(l)) + 1;
            let mut found: Vec<Violation> = Vec::new();
            let near = grow(region, reach);
            self.for_edges(layer, near, |p, li, k| {
                self.edge_rules(layer, (p, li, k), near, &mut found);
            });
            out.extend(found.into_iter().filter(|v| owns(region, v.rect.lo)));
        }
        self.minimum_cut(layer, region, out);
    }

    /// The fixed area of `owner` on `layer` inside `r`: the union of its shapes outside the
    /// scope, clipped to `r`.
    fn fixed_area(&self, layer: u16, owner: Owner, r: Rect) -> i64 {
        let mut rects: Vec<(Rect, bool)> = Vec::new();
        self.for_shapes(layer, r, |s| {
            let s = self.shapes[s as usize];
            if s.owner == owner
                && !self.scope.active(s.class)
                && let Some(c) = clip(s.rect, r)
            {
                rects.push((c, false));
            }
            ControlFlow::Continue(())
        });
        match rects.as_slice() {
            [] => 0,
            // One rectangle is its own union.
            [(c, _)] if c.lo.x < c.hi.x && c.lo.y < c.hi.y => c.area(),
            _ => poly::build(&rects).map_or(r.area(), |g| g.area),
        }
    }

    /// True when a shape of `owner` in the scope shares area with `r`.
    fn has_active(&self, layer: u16, owner: Owner, r: Rect) -> bool {
        let mut found = false;
        self.for_shapes(layer, r, |s| {
            let s = self.shapes[s as usize];
            if s.owner == owner && self.scope.active(s.class) && overlaps(s.rect, r) {
                found = true;
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }

    /// True when a wiring shape (regular or special, not a shape of a cell, an I/O pin or a
    /// blockage) of `owner` overlaps `r`.
    fn has_wiring(&self, layer: u16, owner: Owner, r: Rect) -> bool {
        let mut found = false;
        self.for_shapes(layer, r, |s| {
            let s = self.shapes[s as usize];
            if s.owner == owner && s.class != Class::Fixed && overlaps(s.rect, r) {
                found = true;
                ControlFlow::Break(())
            } else {
                ControlFlow::Continue(())
            }
        });
        found
    }

    /// The reference checker's "has route": the part of `m` within its width of `marker` is
    /// not all fixed.
    pub(crate) fn has_route(&self, layer: u16, m: &Mr, marker: Rect) -> bool {
        let Some(wr) = clip(grow(marker, m.width()), m.piece.rect) else {
            return false;
        };
        self.fixed_area(layer, m.owner, wr) < wr.area()
    }

    /// The reference checker's true-edge condition: the sides of `marker` that face the two
    /// shapes are edges of their polygons.
    fn has_poly_edge(&self, layer: u16, a: &Mr, b: &Mr, marker: Rect, kind: u8, prl: i64) -> bool {
        let mut sides = [false; 4];
        self.for_edges(layer, marker, |p, li, k| {
            let o = self.polys[p as usize].owner;
            if o != a.owner && o != b.owner {
                return;
            }
            let e = self.polys[p as usize].geom.loops[li as usize][k as usize];
            marker_sides(&e, marker, prl, &mut sides);
        });
        faced(sides, kind)
    }

    fn metal_pair(&self, layer: u16, a: &Mr, b: &Mr) -> Option<Violation> {
        if a.piece.fixed && b.piece.fixed {
            return None;
        }
        let l = layer as usize;
        let (ra, rb) = (a.piece.rect, b.piece.rect);
        let (dx, px) = axis(ra.lo.x, ra.hi.x, rb.lo.x, rb.hi.x);
        let (dy, py) = axis(ra.lo.y, ra.hi.y, rb.lo.y, rb.hi.y);
        let mut marker = between(ra, rb);
        if dx == 0 && dy == 0 {
            let abut = px == 0 || py == 0;
            if a.owner.is_blockage() || b.owner.is_blockage() {
                if a.owner.is_blockage() && b.owner.is_blockage() {
                    return None;
                }
                if abut && self.abutting_spacing(l, a, b) == 0 {
                    return None;
                }
            }
            if px == 0 {
                marker.lo.x -= 1;
                marker.hi.x += 1;
            }
            if py == 0 {
                marker.lo.y -= 1;
                marker.hi.y += 1;
            }
            if !self.has_active(layer, a.owner, marker) && !self.has_active(layer, b.owner, marker)
            {
                return None;
            }
            if a.owner == b.owner {
                // Non-sufficient metal is the reference checker's rule, which it applies to a
                // neck with a routed shape only; a neck of the shapes of cells alone is the
                // library's layout, whose width is the `WIDTH` rule.
                if !self.has_wiring(layer, a.owner, marker) {
                    return None;
                }
                return self.ns_metal(layer, a, b, marker).then_some(Violation {
                    layer,
                    rect: marker,
                    rule: Rule::NsMetal,
                    owners: [Some(a.owner), None],
                    measure: None,
                });
            }
            return Some(Violation {
                layer,
                rect: marker,
                rule: Rule::Short,
                owners: pair((a.owner, b.owner)),
                measure: None,
            });
        }
        let prl = px.max(py);
        let measure = self.too_close(
            layer,
            (a, b),
            [(dx, px), (dy, py)],
            None,
            &|m, other, axis| self.facing_edge(layer, m, other, axis),
        )?;
        let kind = if prl <= 0 { 2 } else { u8::from(dx != 0) };
        if !self.has_poly_edge(layer, a, b, marker, kind, prl) {
            return None;
        }
        if !self.has_route(layer, a, marker) && !self.has_route(layer, b, marker) {
            return None;
        }
        Some(Violation {
            layer,
            rect: marker,
            rule: Rule::MetalSpacing,
            owners: pair((a.owner, b.owner)),
            measure: Some(measure),
        })
    }

    /// The largest spacing between `a` and `b` where they abut: at a run length of 0.
    fn abutting_spacing(&self, l: usize, a: &Mr, b: &Mr) -> i64 {
        [Axis::X, Axis::Y]
            .map(|axis| {
                let q = SpacingPair {
                    span: [a, b].map(|m| Some(extent(m.piece.rect, axis))),
                    run: Some(0),
                    ..SpacingPair::unknown(axis, a.width(), b.width())
                };
                self.tech.spacing(l, &q).largest()
            })
            .into_iter()
            .fold(0, i64::max)
    }

    /// The measure of the spacing violation between `a` and `b`, which are apart: `gaps` holds
    /// per axis the gap and the overlap. Each axis with a gap is asked about on its own.
    /// `mask` is the mask both are known to be of; `facing` gives the edge of one towards the
    /// other.
    pub(crate) fn too_close(
        &self,
        layer: u16,
        (a, b): (&Mr, &Mr),
        gaps: [(i64, i64); 2],
        mask: Mask,
        facing: &dyn Fn(&Mr, &Mr, Axis) -> FacingEdge,
    ) -> Option<Measure> {
        let l = layer as usize;
        let t = &self.tech.layers[l];
        let [(dx, px), (dy, py)] = gaps;
        let distance2 = dx * dx + dy * dy;
        let different = a.owner != b.owner;
        // The classic rules read one run length for the pair.
        if t.tables.is_none() {
            let prl = px.max(py);
            let req = self
                .tech
                .classic_spacing(l, a.width(), b.width(), prl, different);
            return (distance2 < req * req).then(|| Measure::gap(req, dx, dy));
        }
        // What the violated rules ask for between the shapes and along an axis.
        let (mut euclid, mut maxxy) = (0, None::<(i64, i64)>);
        for (axis, (along, _), (_, overlap)) in
            [(Axis::X, gaps[0], gaps[1]), (Axis::Y, gaps[1], gaps[0])]
        {
            if along == 0 {
                continue;
            }
            let mut q = SpacingPair {
                axis,
                width: [a.width(), b.width()],
                span: [a, b].map(|m| Some(extent(m.piece.rect, axis))),
                edge: [FacingEdge::Unknown; 2],
                run: Some(overlap),
                gap: Some(along),
                different,
                mask: [mask, mask],
            };
            let mut r = self.tech.spacing(l, &q);
            // Unknown edges ask for no less than any edge, so the edges of the polygons are
            // looked up only for a pair that this finds too close.
            if (distance2 < r.euclid * r.euclid || along < r.maxxy)
                && t.tables.as_ref().is_some_and(|x| x.except_eol)
            {
                q.edge = [facing(a, b, axis), facing(b, a, axis)];
                r = self.tech.spacing(l, &q);
            }
            if distance2 < r.euclid * r.euclid {
                euclid = euclid.max(r.euclid);
            }
            if along < r.maxxy && maxxy.is_none_or(|m| m.0 < r.maxxy) {
                maxxy = Some((r.maxxy, along));
            }
        }
        if euclid > 0 {
            return Some(Measure::gap(euclid, dx, dy));
        }
        maxxy.map(|(required, value)| Measure::Spacing { required, value })
    }

    /// The edge of the rectangle of `m` that faces `other` across a gap along `axis`, as an
    /// edge of its polygon.
    fn facing_edge(&self, layer: u16, m: &Mr, other: &Mr, axis: Axis) -> FacingEdge {
        let side = FacingSide::new(m.piece.rect, other.piece.rect, axis);
        // The edge holds the whole side, so it holds the point of the side nearest to `other`.
        // A query along the side would leave a local engine for a long shape, and the window
        // would be built again.
        let point = Rect {
            lo: side.near,
            hi: side.near,
        };
        let mut found = FacingEdge::NoLineEnd;
        self.for_edges(layer, point, |p, li, k| {
            if p != m.poly {
                return;
            }
            let e = self.polys[p as usize].geom.loops[li as usize][k as usize];
            if let Some(x) = side.line_end(&e) {
                found = x;
            }
        });
        found
    }

    /// The reference checker's non-sufficient overlap: `a` and `b`, both at least the minimum
    /// width, overlap in `marker` with a diagonal below the minimum width, and no third
    /// rectangle of the owner that holds `marker` overlaps both by that diagonal.
    fn ns_metal(&self, layer: u16, a: &Mr, b: &Mr, marker: Rect) -> bool {
        let Some(mw) = self.tech.min_width(layer as usize).map(i64::from) else {
            return false;
        };
        let long = |r: Rect| r.width() * r.width() + r.height() * r.height() >= mw * mw;
        if long(marker) || a.width() < mw || b.width() < mw {
            return false;
        }
        let centre = Point {
            x: i32::midpoint(marker.lo.x, marker.hi.x),
            y: i32::midpoint(marker.lo.y, marker.hi.y),
        };
        let q = grow(
            Rect {
                lo: centre,
                hi: centre,
            },
            mw,
        );
        !self.mrs(layer, q).iter().any(|m| {
            let r = m.piece.rect;
            m.owner == a.owner
                && m.id() != a.id()
                && m.id() != b.id()
                && m.width() >= mw
                && r.lo.x <= marker.lo.x
                && r.lo.y <= marker.lo.y
                && r.hi.x >= marker.hi.x
                && r.hi.y >= marker.hi.y
                && clip(r, a.piece.rect).is_some_and(long)
                && clip(r, b.piece.rect).is_some_and(long)
        })
    }

    /// Width, area, enclosed area, step and grid of one polygon.
    #[allow(clippy::too_many_lines, reason = "one block per shape rule")]
    fn shape_rules(&self, p: &Poly, out: &mut Vec<Violation>) {
        if !p.exact || !p.active {
            return;
        }
        let l = p.layer as usize;
        let t = &self.tech.layers[l];
        let one = [Some(p.owner), None];
        let mut push = |rule: Rule, rect: Rect, measure: Option<Measure>| {
            out.push(Violation {
                layer: p.layer,
                rect,
                rule,
                owners: one,
                measure,
            });
        };
        if let Some(mw) = t.min_width.map(i64::from) {
            for s in &p.geom.slices_h {
                if s.rect.width() < mw && !s.fixed {
                    let value = s.rect.width();
                    push(
                        Rule::MinWidth,
                        s.rect,
                        Some(Measure::Width {
                            required: mw,
                            value,
                        }),
                    );
                }
            }
            for s in &p.geom.slices_v {
                if s.rect.height() < mw && !s.fixed {
                    let value = s.rect.height();
                    push(
                        Rule::MinWidth,
                        s.rect,
                        Some(Measure::Width {
                            required: mw,
                            value,
                        }),
                    );
                }
            }
        }
        // The polygon has a shape in the scope (`active`), also when that shape lies wholly on
        // fixed ones and every edge is fixed.
        let masks = (t.masks > 1).then(|| {
            p.shapes
                .iter()
                .fold(0, |m, &s| m | mask_bit(self.shapes[s as usize].mask))
        });
        if let Some(a) = t.required_area(&p.geom, masks)
            && p.geom.area < a
        {
            push(
                Rule::MinArea,
                p.bbox,
                Some(Measure::Area {
                    required: a,
                    value: p.geom.area,
                }),
            );
        }
        for &req in &t.min_enclosed_area {
            for h in &p.geom.holes {
                if h.area < req {
                    push(
                        Rule::MinEnclosedArea,
                        h.bbox,
                        Some(Measure::Area {
                            required: req,
                            value: h.area,
                        }),
                    );
                }
            }
        }
        for ms in &t.min_step {
            for lp in &p.geom.loops {
                min_step(lp, i64::from(ms.length), ms.max_edges, &mut |r| {
                    push(Rule::MinStep, r, None);
                });
            }
        }
        let g = self.tech.grid;
        if g > 1 {
            for m in &p.geom.maxrects {
                let r = m.rect;
                if !m.fixed && [r.lo.x, r.lo.y, r.hi.x, r.hi.y].iter().any(|v| v % g != 0) {
                    push(Rule::OffGrid, r, None);
                }
            }
        }
        self.rect_only(p, out);
    }

    /// The net a cut is electrically part of. A cut of a net, a pin, the floating supply or a
    /// blockage is its owner's. An obstruction has no net (LEF `OBS` carries no connectivity),
    /// so its cut is part of the metal it lands on: the one owner, other than an obstruction or
    /// a blockage, whose metal overlaps it on the routing layer below or above. `None` when no
    /// such metal, or the metal of more than one owner, overlaps it.
    pub(crate) fn cut_net(&self, l: usize, cut: Rect, owner: Owner) -> Option<Owner> {
        if !is_obstruction(owner) {
            return Some(owner);
        }
        let (below, above) = self.tech.cut_neighbours(l);
        let mut net = None;
        for nb in [below, above].into_iter().flatten() {
            let Ok(nbl) = u16::try_from(nb) else { continue };
            for m in self.mrs(nbl, cut) {
                if m.owner.is_blockage() || !overlaps(m.piece.rect, cut) {
                    continue;
                }
                match net {
                    None => net = Some(m.owner),
                    Some(n) if n != m.owner => return None,
                    Some(_) => {}
                }
            }
        }
        net
    }

    /// True when two cuts, each with its layer, are of one net: of one owner, or an
    /// obstruction cut on the metal of the other's net.
    fn one_net(&self, (la, a): (usize, &Mr), (lb, b): (usize, &Mr)) -> bool {
        let net = |l: usize, m: &Mr| self.cut_net(l, m.piece.rect, m.owner).unwrap_or(m.owner);
        a.owner == b.owner
            || ((is_obstruction(a.owner) || is_obstruction(b.owner)) && net(la, a) == net(lb, b))
    }

    /// The `LAYER` spacing tables of cut layer `layer`, between its cuts `cuts` near `region`
    /// and the cuts of the layer below. The layer of the table reports a pair, so each pair
    /// is looked at once; the lower left corner of the marker owns it. A sweep along x over the
    /// cuts of the region.
    fn cut_layer_pairs(&self, layer: u16, region: Rect, cuts: &[Mr], out: &mut Vec<Violation>) {
        let l = usize::from(layer);
        let Some(below) = self.tech.layers[l].cut_below else {
            return;
        };
        let Ok(nb) = u16::try_from(below) else { return };
        let halo = i64::from(self.tech.halo(l));
        let mut under = self.mrs(nb, grow(region, halo + 1));
        if under.is_empty() {
            return;
        }
        under.sort_by_key(|m| (m.piece.rect.lo.x, m.id()));
        let widest = under
            .iter()
            .map(|m| m.piece.rect.width())
            .max()
            .unwrap_or(0);
        for a in cuts {
            let ra = a.piece.rect;
            let left = i64::from(ra.lo.x) - halo - widest;
            let from = under.partition_point(|m| i64::from(m.piece.rect.lo.x) < left);
            for b in &under[from..] {
                let rb = b.piece.rect;
                if i64::from(rb.lo.x) - i64::from(ra.hi.x) > halo {
                    break;
                }
                let (dx, _) = axis(ra.lo.x, ra.hi.x, rb.lo.x, rb.hi.x);
                let (dy, _) = axis(ra.lo.y, ra.hi.y, rb.lo.y, rb.hi.y);
                if dx > halo || dy > halo || (a.piece.fixed && b.piece.fixed) {
                    continue;
                }
                let marker = between(ra, rb);
                if !owns(region, marker.lo) {
                    continue;
                }
                let same = self.one_net((l, a), (below, b));
                let same_mask = self.tech.layers[l].masks > 1
                    && self.masks_at(layer, a.owner, ra) & self.masks_at(nb, b.owner, rb) != 0;
                let overhang = |side| {
                    let net = self.cut_net(l, ra, a.owner);
                    self.cut_overhang(l, side, ra, a.owner, net)
                };
                if self.tech.cut_layers_hit(
                    (l, ra),
                    (below, rb),
                    same,
                    same_mask,
                    || self.same_metal(l, ra, rb),
                    overhang,
                ) {
                    out.push(Violation {
                        layer,
                        rect: marker,
                        rule: Rule::CutLayerSpacing,
                        owners: pair((a.owner, b.owner)),
                        measure: None,
                    });
                }
            }
        }
    }

    /// The cuts of `cuts` that the adjacent cut rules see, sorted by their left edge: every
    /// cut once (equal cuts of one net are one cut), without the keep-outs of obstructions.
    fn distinct_cuts(&self, l: usize, cuts: &[Mr]) -> Vec<Mr> {
        let mut sorted: Vec<Mr> = cuts
            .iter()
            .filter(|m| !is_obstruction(m.owner) || self.is_real_cut(l, m.piece.rect))
            .copied()
            .collect();
        // Of equal cuts the routed one comes first and stays.
        sorted.sort_by_key(|m| (m.piece.rect, m.piece.fixed, m.id()));
        let mut out: Vec<Mr> = Vec::with_capacity(sorted.len());
        for m in sorted {
            let same = out
                .iter()
                .rev()
                .take_while(|o| o.piece.rect == m.piece.rect)
                .any(|o| self.one_net((l, o), (l, &m)));
            if !same {
                out.push(m);
            }
        }
        out
    }

    /// The indices of the cuts of `all` (sorted by their left edge) within `reach` of `r`.
    fn cuts_within(all: &[Mr], widest: i64, r: Rect, reach: i64) -> Vec<usize> {
        let left = i64::from(r.lo.x) - reach - widest;
        let from = all.partition_point(|m| i64::from(m.piece.rect.lo.x) < left);
        (from..all.len())
            .take_while(|&i| i64::from(all[i].piece.rect.lo.x) - i64::from(r.hi.x) <= reach)
            .filter(|&i| {
                let o = all[i].piece.rect;
                let (dx, _) = axis(r.lo.x, r.hi.x, o.lo.x, o.hi.x);
                let (dy, _) = axis(r.lo.y, r.hi.y, o.lo.y, o.hi.y);
                dx <= reach && dy <= reach
            })
            .collect()
    }

    /// The adjacent cut rules of cut layer `layer` over its cuts `cuts` near `region`: each
    /// pair of cuts is reported once, and the lower left corner of the marker owns it. Two
    /// fixed cuts that routed cuts make adjacent are reported between the first cut and the
    /// first such routed cut.
    fn adjacent_cuts(&self, layer: u16, region: Rect, cuts: &[Mr], out: &mut Vec<Violation>) {
        let l = usize::from(layer);
        let reach = i64::from(self.tech.adjacent_reach(l));
        let all = self.distinct_cuts(l, cuts);
        let widest = all.iter().map(|m| m.piece.rect.width()).max().unwrap_or(0);
        let mut found: BTreeSet<(Rect, Owner, Owner)> = BTreeSet::new();
        for (k, a) in all.iter().enumerate() {
            let ra = a.piece.rect;
            // A marker of `a` lies within its reach.
            if !touches_grown(ra, reach, region) {
                continue;
            }
            let near = Self::cuts_within(&all, widest, ra, reach);
            let mrs: Vec<Mr> = near.iter().map(|&i| all[i]).collect();
            let rects: Vec<Rect> = mrs.iter().map(|m| m.piece.rect).collect();
            let Some(me) = near.iter().position(|&i| i == k) else {
                continue;
            };
            let facts = EngineFacts {
                engine: self,
                l,
                cuts: &mrs,
            };
            for rule in self.tech.adjacent_rules(l) {
                let close: Vec<usize> = (0..rects.len())
                    .filter(|&b| {
                        self.tech.adjacent_candidate(l, rule, &rects, me, b, &facts)
                            && self.tech.adjacent_too_close(rule, ra, rects[b])
                    })
                    .collect();
                if close.is_empty() {
                    continue;
                }
                let Some(counted) = self.tech.adjacent_qualifies(l, rule, &rects, me, &facts)
                else {
                    continue;
                };
                for b in close {
                    let other = if a.piece.fixed && mrs[b].piece.fixed {
                        counted.iter().copied().find(|&c| !mrs[c].piece.fixed)
                    } else {
                        Some(b)
                    };
                    let Some(other) = other else { continue };
                    let marker = between(ra, rects[other]);
                    if owns(region, marker.lo) {
                        let (x, y) = (a.owner, mrs[other].owner);
                        found.insert((marker, x.min(y), x.max(y)));
                    }
                }
            }
        }
        out.extend(found.into_iter().map(|(rect, x, y)| Violation {
            layer,
            rect,
            rule: Rule::AdjacentCutSpacing,
            owners: pair((x, y)),
            measure: None,
        }));
    }

    /// The cuts of cut layer `layer` that meet `q` and have the adjacent cuts of a rule among
    /// the cuts of the engine: the polygon, the cut and the rules, by index into
    /// `Tech::adjacent_rules`. A router marks around them.
    #[must_use]
    pub fn adjacent_qualified(&self, layer: u16, q: Rect) -> Vec<(u32, Rect, Vec<usize>)> {
        let l = usize::from(layer);
        let rules = self.tech.adjacent_rules(l);
        if rules.is_empty() {
            return Vec::new();
        }
        let reach = i64::from(self.tech.adjacent_reach(l));
        let all = self.distinct_cuts(l, &self.mrs(layer, grow(q, reach + 1)));
        let widest = all.iter().map(|m| m.piece.rect.width()).max().unwrap_or(0);
        let mut out = Vec::new();
        for (k, a) in all.iter().enumerate() {
            if !touches_grown(a.piece.rect, 0, q) {
                continue;
            }
            let near = Self::cuts_within(&all, widest, a.piece.rect, reach);
            let mrs: Vec<Mr> = near.iter().map(|&i| all[i]).collect();
            let rects: Vec<Rect> = mrs.iter().map(|m| m.piece.rect).collect();
            let Some(me) = near.iter().position(|&i| i == k) else {
                continue;
            };
            let facts = EngineFacts {
                engine: self,
                l,
                cuts: &mrs,
            };
            let hit: Vec<usize> = (0..rules.len())
                .filter(|&r| {
                    self.tech
                        .adjacent_qualifies(l, &rules[r], &rects, me, &facts)
                        .is_some()
                })
                .collect();
            if !hit.is_empty() {
                out.push((a.poly, a.piece.rect, hit));
            }
        }
        out
    }

    /// Whether an obstruction shape of a cut layer is a cut: it has the size of a cut class of
    /// the layer, or, on a layer without classes, the cut size of the layer (`WIDTH`) on both
    /// sides. Any other rectangle blocks the layer. With no size known, no shape is one.
    pub(crate) fn is_real_cut(&self, l: usize, r: Rect) -> bool {
        let t = &self.tech.layers[l];
        if t.cut_classes.is_empty() {
            let width = i64::from(t.width);
            r.width() == width && r.height() == width
        } else {
            self.tech.cut_class(l, r).is_some()
        }
    }

    /// The shorts through the obstruction cuts of `region`: a cut on the metal of two owners
    /// joins them.
    fn cut_joins(&self, layer: u16, region: Rect, cuts: &[Mr], out: &mut Vec<Violation>) {
        let l = layer as usize;
        let (below, above) = self.tech.cut_neighbours(l);
        for c in cuts {
            let cut = c.piece.rect;
            if !is_obstruction(c.owner) || !owns(region, cut.lo) || !self.is_real_cut(l, cut) {
                continue;
            }
            // The owners of the metal on the cut, with whether all of it is out of the scope.
            let mut on: BTreeMap<Owner, bool> = BTreeMap::new();
            for nb in [below, above].into_iter().flatten() {
                let Ok(nbl) = u16::try_from(nb) else { continue };
                for m in self.mrs(nbl, cut) {
                    if !m.owner.is_blockage() && overlaps(m.piece.rect, cut) {
                        *on.entry(m.owner).or_insert(true) &= m.piece.fixed;
                    }
                }
            }
            if c.piece.fixed && on.values().all(|&fixed| fixed) {
                continue;
            }
            let mut owners = on.into_keys();
            let Some(first) = owners.next() else { continue };
            for other in owners {
                out.push(Violation {
                    layer,
                    rect: cut,
                    rule: Rule::CutJoin,
                    owners: pair((first, other)),
                    measure: None,
                });
            }
        }
    }

    #[allow(
        clippy::too_many_lines,
        reason = "the pair rules and the enclosures in order"
    )]
    fn check_cut(&self, layer: u16, region: Rect, out: &mut Vec<Violation>) {
        let l = layer as usize;
        let halo = i64::from(self.tech.halo(l));
        let q = grow(region, halo + 1);
        let mut cuts = self.mrs(layer, q);
        if cuts.is_empty() {
            return;
        }
        Self::pairs(&mut cuts, halo, |a, b| {
            if a.piece.fixed && b.piece.fixed {
                return;
            }
            let (ra, rb) = (a.piece.rect, b.piece.rect);
            let (dx, _) = axis(ra.lo.x, ra.hi.x, rb.lo.x, rb.hi.x);
            let (dy, _) = axis(ra.lo.y, ra.hi.y, rb.lo.y, rb.hi.y);
            let marker = between(ra, rb);
            if !owns(region, marker.lo) {
                return;
            }
            let same = self.one_net((l, a), (l, b));
            if dx == 0 && dy == 0 {
                // Equal cuts of one net are one cut, as equal cuts of one owner are one polygon.
                // Two other cuts that overlap or touch are a short, also of one owner, as in the
                // reference checker.
                if same && ra == rb {
                    return;
                }
                out.push(Violation {
                    layer,
                    rect: marker,
                    rule: Rule::CutShort,
                    owners: pair((a.owner, b.owner)),
                    measure: None,
                });
                return;
            }
            for r in self.tech.cut_spacing(l, same) {
                let s = i64::from(r.min);
                if r.broken_by(ra, rb) {
                    out.push(Violation {
                        layer,
                        rect: marker,
                        rule: Rule::CutSpacing,
                        owners: pair((a.owner, b.owner)),
                        // A centre to centre distance is in half units; it has no measure.
                        measure: (!r.center_to_center).then(|| Measure::gap(s, dx, dy)),
                    });
                }
            }
            let same_mask = self.tech.layers[l].masks > 1
                && self.masks_at(layer, a.owner, ra) & self.masks_at(layer, b.owner, rb) != 0;
            if self.cut_tables(l, ra, rb, same, same_mask) {
                out.push(Violation {
                    layer,
                    rect: marker,
                    rule: Rule::CutClassSpacing,
                    owners: pair((a.owner, b.owner)),
                    measure: None,
                });
            }
        });
        self.cut_layer_pairs(layer, region, &cuts, out);
        if !self.tech.layers[l].adjacent.is_empty() {
            self.adjacent_cuts(layer, region, &cuts, out);
        }
        self.cut_joins(layer, region, &cuts, out);
        if !self.tech.layers[l].cut_enclosure.is_empty() {
            for c in cuts.iter().filter(|c| !c.piece.fixed) {
                if owns(region, c.piece.rect.lo) {
                    let net = self.cut_net(l, c.piece.rect, c.owner);
                    self.cut_enclosure(layer, c.piece.rect, c.owner, net, out);
                }
            }
        }
        let (below, above) = self.tech.cut_neighbours(l);
        for (side, nb) in [(Side::Below, below), (Side::Above, above)] {
            let Some(nb) = nb else { continue };
            if self.tech.enclosure(l, side).next().is_none() {
                continue;
            }
            let Ok(nbl) = u16::try_from(nb) else { continue };
            for c in &cuts {
                let cut = c.piece.rect;
                if !owns(region, cut.lo) {
                    continue;
                }
                // The metal the cut is part of: its owner's, or the net of an obstruction cut.
                let net = self.cut_net(l, cut, c.owner);
                let metals: Vec<Mr> = self
                    .mrs(nbl, cut)
                    .into_iter()
                    .filter(|m| m.owner == c.owner || Some(m.owner) == net)
                    .collect();
                let held = metals.iter().any(|m| {
                    let r = m.piece.rect;
                    r.lo.x <= cut.lo.x
                        && r.lo.y <= cut.lo.y
                        && r.hi.x >= cut.hi.x
                        && r.hi.y >= cut.hi.y
                        && self.tech.enclosed(l, side, cut, r)
                });
                if held || (c.piece.fixed && metals.iter().all(|m| m.piece.fixed)) {
                    continue;
                }
                out.push(Violation {
                    layer: nbl,
                    rect: cut,
                    rule: Rule::Enclosure,
                    owners: [Some(c.owner), None],
                    measure: None,
                });
            }
        }
    }
}

/// True when `r` grown by `d` meets `region`.
fn touches_grown(r: Rect, d: i64, region: Rect) -> bool {
    let g = grow(r, d);
    g.lo.x <= region.hi.x && g.hi.x >= region.lo.x && g.lo.y <= region.hi.y && g.hi.y >= region.lo.y
}

/// The facts of the adjacent cut query about cuts of cut layer `l` in an engine.
struct EngineFacts<'a> {
    engine: &'a Engine,
    l: usize,
    cuts: &'a [Mr],
}

impl EngineFacts<'_> {
    fn net(&self, i: usize) -> Option<Owner> {
        let c = &self.cuts[i];
        self.engine.cut_net(self.l, c.piece.rect, c.owner)
    }
}

impl CutFacts for EngineFacts<'_> {
    fn one_net(&self, i: usize, j: usize) -> bool {
        self.engine
            .one_net((self.l, &self.cuts[i]), (self.l, &self.cuts[j]))
    }

    fn one_supply_net(&self, i: usize, j: usize) -> bool {
        self.one_net(i, j)
            && match self.net(i) {
                Some(Owner::Net(n)) => self.engine.tech.supply_nets.contains(&n),
                Some(Owner::FloatingPower | Owner::FloatingGround) => true,
                _ => false,
            }
    }

    fn metal_masks(&self, side: EnclosureSide, i: usize) -> Masks {
        let (c, owner) = (self.cuts[i].piece.rect, self.cuts[i].owner);
        let (below, above) = self.engine.tech.cut_neighbours(self.l);
        let nb = match side {
            EnclosureSide::Below => below,
            EnclosureSide::Above => above,
        };
        let Some(Ok(nb)) = nb.map(u16::try_from) else {
            return 0;
        };
        // The metal that holds the cut is its owner's or, for an obstruction cut, its net's.
        let net = self.net(i).filter(|&n| n != owner);
        std::iter::once(owner)
            .chain(net)
            .fold(0, |m, o| m | self.engine.masks_at(nb, o, c))
    }

    fn share_metal(&self, side: EnclosureSide, i: usize, j: usize) -> bool {
        let (a, b) = (self.cuts[i].piece.rect, self.cuts[j].piece.rect);
        self.engine.shares_metal(self.l, side, a, b)
    }

    fn metal(&self, side: EnclosureSide, i: usize) -> (Overhang, Option<i64>) {
        let (c, owner) = (self.cuts[i].piece.rect, self.cuts[i].owner);
        let net = self.net(i);
        let over = self.engine.cut_overhang(self.l, side, c, owner, net);
        let (below, above) = self.engine.tech.cut_neighbours(self.l);
        let nb = match side {
            EnclosureSide::Below => below,
            EnclosureSide::Above => above,
        };
        let width = nb.and_then(|n| u16::try_from(n).ok()).and_then(|n| {
            self.engine
                .metal_holding(n, c, owner, net)
                .iter()
                .map(|m| m.width().min(m.height()))
                .max()
        });
        (over, width)
    }
}

/// The minimum step rule on one boundary loop, as the reference checker walks it: from an edge
/// at least `length` long, each run of shorter edges up to the next such edge is a violation
/// when it has more than `max_edges` edges (any edge when there is no limit) and an edge in the
/// scope; the rectangle covers the end points of the short edges.
fn min_step(lp: &[Edge], length: i64, max_edges: Option<u32>, push: &mut impl FnMut(Rect)) {
    let n = lp.len();
    let Some(first) = lp.iter().position(|e| e.len() >= length) else {
        return;
    };
    let mut k = first;
    loop {
        // Edge k is long; walk the short edges after it.
        let mut j = (k + 1) % n;
        let mut count = 0u32;
        let mut route = !lp[k].fixed;
        let mut bbox = Rect {
            lo: lp[k].b,
            hi: lp[k].b,
        };
        while lp[j].len() < length {
            count += 1;
            route |= !lp[j].fixed;
            bbox = bbox.union(&Rect {
                lo: lp[j].b,
                hi: lp[j].b,
            });
            j = (j + 1) % n;
        }
        route |= !lp[j].fixed;
        let bad = count > 0 && route && max_edges.is_none_or(|m| count > m);
        if bad {
            push(bbox);
        }
        if j == first || j <= k {
            break;
        }
        k = j;
    }
}
