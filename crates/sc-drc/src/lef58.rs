//! The checks of the `LEF58_*` property rules and `MINIMUMCUT`: end-of-line spacing, end-of-line
//! keep-out, corner spacing, rect only, cut class spacing tables and cut class enclosure.
//!
//! The meanings come from the LEF/DEF 5.8 reference; the way a violation is measured and drawn
//! follows the reference checker (`TritonRoute`), so that the two compare rectangle by rectangle.
//! Each check owns its violations as `check.rs` says: an edge rule and a corner rule by the
//! lower left corner of the marker, a cut rule by the rectangle or the cut.

use sc_core::geom::{Dbu, Point, Rect};
use sc_core::id::LayerId;
use sc_db::library::LayerKind;
use sc_db::library::{
    ConvexOnly, CornerKind, CutClassRef, CutEdge, CutEnclosure, CutEnclosureKind, CutSameKind,
    CutSpacingTable, CutTableLayer, EnclosureSide, EolKeepOut,
};

use crate::check::{axis, between, clip, grow, overlaps, owns, pair};
use crate::engine::{Engine, Poly};
use crate::poly::{self, Dir, Edge};
use crate::rules::{Eol, NO_METAL, Overhang, Tech, largest};
use crate::shape::Owner;
use crate::violation::{Measure, Rule, Violation};

/// A rectangle from two points in any order.
fn span(a: Point, b: Point) -> Rect {
    Rect::new(a, b)
}

/// The sliver one unit inside the polygon along edge `e`: the area the reference checker uses
/// to ask what an edge faces.
fn sliver(e: &Edge) -> Rect {
    let (lo, hi) = e.ends();
    match e.dir {
        Dir::E => Rect::new(
            lo,
            Point {
                x: hi.x,
                y: hi.y + 1,
            },
        ),
        Dir::W => Rect::new(
            Point {
                x: lo.x,
                y: lo.y - 1,
            },
            hi,
        ),
        Dir::N => Rect::new(
            Point {
                x: lo.x - 1,
                y: lo.y,
            },
            hi,
        ),
        Dir::S => Rect::new(
            lo,
            Point {
                x: hi.x + 1,
                y: hi.y,
            },
        ),
    }
}

/// True when an edge of this direction runs across a layer of `horizontal` preferred direction:
/// the side of a wire, whose end of line is in the wrong direction.
/// Whether an end-of-line rule applies to a line end and the edge it faces.
enum EolHit {
    /// It does not.
    No,
    /// By a short parallel run length beyond the space: there is no distance to show.
    RunLength,
    /// The gap is below the space.
    Gap(Measure),
}

fn wrong_dir(d: Dir, horizontal: bool) -> bool {
    matches!(d, Dir::E | Dir::W) == horizontal
}

fn opposite(a: Dir, b: Dir) -> bool {
    matches!(
        (a, b),
        (Dir::E, Dir::W) | (Dir::W, Dir::E) | (Dir::N, Dir::S) | (Dir::S, Dir::N)
    )
}

/// The direction a left turn from `d` gives.
fn left_of(d: Dir) -> Dir {
    match d {
        Dir::E => Dir::N,
        Dir::N => Dir::W,
        Dir::W => Dir::S,
        Dir::S => Dir::E,
    }
}

/// The direction a right turn from `d` gives.
fn right_of(d: Dir) -> Dir {
    left_of(left_of(left_of(d)))
}

/// `r` with its sides along the axis of `horizontal` moved out by `d`.
fn bloat_along(r: Rect, horizontal: bool, d: i32) -> Rect {
    if horizontal {
        Rect {
            lo: Point {
                x: r.lo.x - d,
                y: r.lo.y,
            },
            hi: Point {
                x: r.hi.x + d,
                y: r.hi.y,
            },
        }
    } else {
        Rect {
            lo: Point {
                x: r.lo.x,
                y: r.lo.y - d,
            },
            hi: Point {
                x: r.hi.x,
                y: r.hi.y + d,
            },
        }
    }
}

impl Engine {
    /// True when a shape of `owner` in the scope shares area with `r`.
    fn active_in(&self, layer: u16, owner: Owner, r: Rect) -> bool {
        self.shapes_in(layer, r).into_iter().any(|s| {
            let s = self.shapes[s as usize];
            s.owner == owner && self.scope.active(s.class) && overlaps(s.rect, r)
        })
    }

    fn edge_at(&self, at: (u32, u32, u32)) -> Edge {
        self.polys[at.0 as usize].geom.loops[at.1 as usize][at.2 as usize]
    }

    /// The edge before and after `at` on its loop.
    fn neighbours(&self, at: (u32, u32, u32)) -> (Edge, Edge) {
        let l = &self.polys[at.0 as usize].geom.loops[at.1 as usize];
        let k = at.2 as usize;
        (l[(k + l.len() - 1) % l.len()], l[(k + 1) % l.len()])
    }

    fn is_eol(e: &Edge, width: i32) -> bool {
        e.len() < i64::from(width) && e.convex_a && e.convex_b
    }

    /// The edge rules of an edge of a window: end-of-line spacing of both kinds and keep-out.
    ///
    /// `near` is the region of the window grown by the reach of the edge rules: an edge is as long
    /// as a wire, and a corner that lies outside `near` cannot have its marker in the window, so
    /// it is not looked at (its query would reach for shapes beyond the window).
    pub(crate) fn edge_rules(
        &self,
        layer: u16,
        at: (u32, u32, u32),
        near: Rect,
        out: &mut Vec<Violation>,
    ) {
        let l = layer as usize;
        let e = self.edge_at(at);
        let t = &self.tech.layers[l];
        for r in &t.eol {
            self.eol_rule(layer, at, e, r, Rule::EolSpacing, out);
        }
        for r in &t.lef58_eol {
            self.eol_rule(layer, at, e, r, Rule::Lef58Eol, out);
        }
        for r in &t.eol_keepout {
            self.keepout(layer, at, e, r, out);
        }
        if !t.corner_spacing.is_empty() {
            self.corner_rules(layer, at, e, near, out);
        }
    }

    /// The box in front of a line end for end-of-line spacing.
    fn eol_box(e: &Edge, r: &Eol, horizontal: bool) -> Rect {
        let mut space = r.space;
        let mut within = r.within;
        if let Some(w) = r.wrong_dir_space {
            space = if wrong_dir(e.dir, horizontal) {
                w
            } else {
                space
            };
        }
        if let Some((s, _)) = r.end_prl {
            space = space.max(s);
        }
        if let Some(t) = r.end_to_end {
            space = space.max(t.space);
            if let Some(x) = t.extension {
                within = x * 2;
            }
        }
        let (lo, hi) = e.ends();
        match e.dir {
            Dir::E => span(
                Point {
                    x: lo.x - within,
                    y: lo.y - space,
                },
                Point {
                    x: hi.x + within,
                    y: hi.y,
                },
            ),
            Dir::W => span(
                Point {
                    x: lo.x - within,
                    y: lo.y,
                },
                Point {
                    x: hi.x + within,
                    y: hi.y + space,
                },
            ),
            Dir::N => span(
                Point {
                    x: lo.x,
                    y: lo.y - within,
                },
                Point {
                    x: hi.x + space,
                    y: hi.y + within,
                },
            ),
            Dir::S => span(
                Point {
                    x: lo.x - space,
                    y: lo.y - within,
                },
                Point {
                    x: hi.x,
                    y: hi.y + within,
                },
            ),
        }
    }

    /// The box beside the start (`first`) or the end of a line end for its parallel edge.
    fn parallel_box(e: &Edge, r: &Eol, first: bool) -> Rect {
        let (space, within) = r.parallel.map_or((0, 0), |p| (p.0, p.1));
        let w = r.within;
        let pt = if first { e.a } else { e.b };
        let box_of = |x0: i32, y0: i32, x1: i32, y1: i32| Rect {
            lo: Point {
                x: pt.x + x0,
                y: pt.y + y0,
            },
            hi: Point {
                x: pt.x + x1,
                y: pt.y + y1,
            },
        };
        match (e.dir, first) {
            (Dir::E, true) => box_of(-space, -w, 0, within),
            (Dir::W, true) => box_of(0, -within, space, w),
            (Dir::N, true) => box_of(-within, -space, w, 0),
            (Dir::S, true) => box_of(-w, 0, within, space),
            (Dir::E, false) => box_of(0, -w, space, within),
            (Dir::W, false) => box_of(-space, -within, 0, w),
            (Dir::N, false) => box_of(-within, 0, w, space),
            (Dir::S, false) => box_of(-w, -space, within, 0),
        }
    }

    /// Whether the `PARALLELEDGE` clause of `r` holds at edge `e`; `route` becomes true when
    /// the parallel edge has a part in the scope.
    fn parallel_ok(&self, layer: u16, e: &Edge, r: &Eol, route: &mut bool) -> bool {
        let Some((_, _, two)) = r.parallel else {
            return true;
        };
        let mut one_side = |first: bool| {
            let q = Self::parallel_box(e, r, first);
            let want = if first {
                left_of(e.dir)
            } else {
                right_of(e.dir)
            };
            let mut found = false;
            for at in self.edges_in(layer, q) {
                let p = self.edge_at(at);
                if p.dir != want || !overlaps(q, sliver(&p)) {
                    continue;
                }
                found = true;
                if !*route && !p.fixed {
                    let owner = self.polys[at.0 as usize].owner;
                    if let Some(c) = clip(q, sliver(&p))
                        && self.active_in(layer, owner, c)
                    {
                        *route = true;
                        break;
                    }
                }
            }
            found
        };
        let (a, b) = (one_side(true), one_side(false));
        if two { a && b } else { a || b }
    }

    /// End-of-line spacing of rule `r` at edge `e`.
    fn eol_rule(
        &self,
        layer: u16,
        at: (u32, u32, u32),
        e: Edge,
        r: &Eol,
        rule: Rule,
        out: &mut Vec<Violation>,
    ) {
        if !Self::is_eol(&e, r.width) {
            return;
        }
        let poly = &self.polys[at.0 as usize];
        let mut route = !e.fixed && self.active_in(layer, poly.owner, sliver(&e));
        if !self.parallel_ok(layer, &e, r, &mut route) {
            return;
        }
        let (prev, next) = self.neighbours(at);
        if let Some((len, is_max, two)) = r.length {
            let hit = |x: &Edge| {
                if is_max {
                    x.len() <= i64::from(len)
                } else {
                    x.len() >= i64::from(len)
                }
            };
            let ok = if two {
                hit(&prev) && hit(&next)
            } else {
                hit(&prev) || hit(&next)
            };
            if !ok {
                return;
            }
        }
        let horizontal = self.tech.layers[layer as usize].horizontal;
        let q = Self::eol_box(&e, r, horizontal);
        for other in self.edges_in(layer, q) {
            if other.0 == at.0 {
                continue;
            }
            let o = self.edge_at(other);
            if (e.fixed && o.fixed) || !opposite(e.dir, o.dir) || !overlaps(q, sliver(&o)) {
                continue;
            }
            let owner = self.polys[other.0 as usize].owner;
            let mut has_route = route;
            if !has_route
                && !o.fixed
                && let Some(c) = clip(q, sliver(&o))
            {
                has_route = self.active_in(layer, owner, c);
            }
            if !has_route {
                continue;
            }
            let measure = match Self::eol_applies(&e, &o, r, horizontal) {
                EolHit::No => continue,
                EolHit::RunLength => None,
                EolHit::Gap(m) => Some(m),
            };
            // The space between the line end and the edge it faces.
            let marker = between(sliver(&e), sliver(&o));
            let mut probe = marker;
            if marker.area() == 0 {
                probe = bloat_along(marker, matches!(e.dir, Dir::E | Dir::W), 1);
            }
            let blocked = self
                .maxrects(layer, probe)
                .iter()
                .any(|m| overlaps(probe, m.2.rect));
            if blocked {
                continue;
            }
            out.push(Violation {
                layer,
                rect: marker,
                rule,
                owners: pair((poly.owner, owner)),
                measure,
            });
        }
    }

    /// The distance test of the reference checker between a line end and the edge it faces.
    fn eol_applies(e: &Edge, o: &Edge, r: &Eol, horizontal: bool) -> EolHit {
        let along = matches!(e.dir, Dir::E | Dir::W);
        let gap = if along {
            (i64::from(e.a.y) - i64::from(o.a.y)).abs()
        } else {
            (i64::from(e.a.x) - i64::from(o.a.x)).abs()
        };
        if let Some((_, end_prl)) = r.end_prl {
            let (a, b) = (e.a, o.a);
            let across = if along {
                i64::from(a.y) - i64::from(b.y)
            } else {
                i64::from(a.x) - i64::from(b.x)
            };
            let non_prl = r
                .wrong_dir_space
                .filter(|_| wrong_dir(e.dir, horizontal))
                .unwrap_or(r.space);
            if across.abs() >= i64::from(non_prl) {
                let (el, eh) = e.ends();
                let (ol, oh) = o.ends();
                let prl = if along {
                    i64::from(eh.x.min(oh.x)) - i64::from(el.x.max(ol.x))
                } else {
                    i64::from(eh.y.min(oh.y)) - i64::from(el.y.max(ol.y))
                };
                return if prl > 0 && prl <= i64::from(end_prl) {
                    EolHit::RunLength
                } else {
                    EolHit::No
                };
            }
        }
        if !r.lef58 {
            return EolHit::Gap(Measure::Spacing {
                required: i64::from(r.space),
                value: gap,
            });
        }
        let mut space = i64::from(
            r.wrong_dir_space
                .filter(|_| wrong_dir(e.dir, horizontal))
                .unwrap_or(r.space),
        );
        let (el, eh) = e.ends();
        let (ol, oh) = o.ends();
        let mut r1 = span(el, eh);
        let mut r2 = span(ol, oh);
        let o_along = matches!(o.dir, Dir::E | Dir::W);
        match r.end_to_end {
            Some(t) if Self::is_eol(o, r.width) => {
                space = i64::from(t.space);
                if let Some(x) = t.extension {
                    r1 = bloat_along(r1, along, x);
                    r2 = bloat_along(r2, o_along, x);
                }
            }
            _ => r1 = bloat_along(r1, along, r.within),
        }
        let (dx, px) = axis(r1.lo.x, r1.hi.x, r2.lo.x, r2.hi.x);
        let (dy, py) = axis(r1.lo.y, r1.hi.y, r2.lo.y, r2.hi.y);
        if (dx == 0 && dy == 0) || px.max(py) <= 0 || dx.max(dy) >= space {
            return EolHit::No;
        }
        EolHit::Gap(Measure::Spacing {
            required: space,
            value: dx.max(dy),
        })
    }

    /// `LEF58_EOLKEEPOUT` of a line end.
    #[allow(
        clippy::too_many_lines,
        reason = "the region per direction, then each candidate"
    )]
    fn keepout(
        &self,
        layer: u16,
        at: (u32, u32, u32),
        e: Edge,
        r: &EolKeepOut,
        out: &mut Vec<Violation>,
    ) {
        if !Self::is_eol(&e, r.eol_width) {
            return;
        }
        let (lo, hi) = e.ends();
        let (fw, bw, sd) = (r.forward, r.backward, r.side);
        let q = match e.dir {
            Dir::S => Rect {
                lo: Point {
                    x: lo.x - fw,
                    y: lo.y - sd,
                },
                hi: Point {
                    x: hi.x + bw,
                    y: hi.y + sd,
                },
            },
            Dir::N => Rect {
                lo: Point {
                    x: lo.x - bw,
                    y: lo.y - sd,
                },
                hi: Point {
                    x: hi.x + fw,
                    y: hi.y + sd,
                },
            },
            Dir::E => Rect {
                lo: Point {
                    x: lo.x - sd,
                    y: lo.y - fw,
                },
                hi: Point {
                    x: hi.x + sd,
                    y: hi.y + bw,
                },
            },
            Dir::W => Rect {
                lo: Point {
                    x: lo.x - sd,
                    y: lo.y - bw,
                },
                hi: Point {
                    x: hi.x + sd,
                    y: hi.y + fw,
                },
            },
        };
        let poly = &self.polys[at.0 as usize];
        let edge = span(lo, hi);
        // The two side bands of `EXCEPTWITHIN`.
        let bands = r.except_within.map(|(low, high)| {
            let two = |s0: i32, s1: i32, s2: i32, s3: i32| {
                if matches!(e.dir, Dir::E | Dir::W) {
                    (
                        Rect {
                            lo: Point {
                                x: lo.x - s1,
                                y: q.lo.y,
                            },
                            hi: Point {
                                x: lo.x - s0,
                                y: q.hi.y,
                            },
                        },
                        Rect {
                            lo: Point {
                                x: hi.x + s2,
                                y: q.lo.y,
                            },
                            hi: Point {
                                x: hi.x + s3,
                                y: q.hi.y,
                            },
                        },
                    )
                } else {
                    (
                        Rect {
                            lo: Point {
                                x: q.lo.x,
                                y: lo.y - s1,
                            },
                            hi: Point {
                                x: q.hi.x,
                                y: lo.y - s0,
                            },
                        },
                        Rect {
                            lo: Point {
                                x: q.lo.x,
                                y: hi.y + s2,
                            },
                            hi: Point {
                                x: q.hi.x,
                                y: hi.y + s3,
                            },
                        },
                    )
                }
            };
            two(low, high, low, high)
        });
        let mut one = |rect: Rect, owner: Owner, fixed: bool| {
            if e.fixed && fixed {
                return;
            }
            let mut rect = rect;
            if !overlaps(q, rect) {
                return;
            }
            if r.corner_only {
                let inside =
                    |p: Point| q.lo.x < p.x && p.x < q.hi.x && q.lo.y < p.y && p.y < q.hi.y;
                match (inside(rect.lo), inside(rect.hi)) {
                    (true, true) => {}
                    (true, false) => rect.hi = rect.lo,
                    (false, true) => rect.lo = rect.hi,
                    (false, false) => return,
                }
            }
            if let Some((b1, b2)) = bands
                && (overlaps(b1, rect) || overlaps(b2, rect))
            {
                return;
            }
            let part = Rect {
                lo: Point {
                    x: q.lo.x.max(rect.lo.x),
                    y: q.lo.y.max(rect.lo.y),
                },
                hi: Point {
                    x: q.hi.x.min(rect.hi.x),
                    y: q.hi.y.min(rect.hi.y),
                },
            };
            out.push(Violation {
                layer,
                rect: between(edge, part),
                rule: Rule::EolKeepOut,
                owners: pair((poly.owner, owner)),
                measure: None,
            });
        };
        if r.corner_only {
            for other in self.edges_in(layer, q) {
                if other.0 != at.0 {
                    let o = self.edge_at(other);
                    let (a, b) = o.ends();
                    one(span(a, b), self.polys[other.0 as usize].owner, o.fixed);
                }
            }
        } else {
            for (p, _, m) in self.maxrects(layer, q) {
                if p != at.0 {
                    one(m.rect, self.polys[p as usize].owner, m.fixed);
                }
            }
        }
    }

    /// A corner of polygon boundary of `owner` at `pt`: the edge that starts there.
    fn corner_at(&self, layer: u16, owner: Owner, pt: Point) -> Option<(u32, u32, u32)> {
        self.edges_in(layer, Rect { lo: pt, hi: pt })
            .into_iter()
            .find(|&at| self.polys[at.0 as usize].owner == owner && self.edge_at(at).a == pt)
    }

    /// True when the corner where edge `at` starts belongs to a line end shorter than `width`.
    fn corner_on_eol(&self, at: (u32, u32, u32), width: i32) -> bool {
        let e = self.edge_at(at);
        let (prev, _) = self.neighbours(at);
        prev.convex_b
            && ((e.convex_b && e.len() < i64::from(width))
                || (prev.convex_a && prev.len() < i64::from(width)))
    }

    /// `LEF58_CORNERSPACING` at the corner where edge `at` ends.
    #[allow(clippy::too_many_lines, reason = "the conditions of the rule in order")]
    fn corner_rules(
        &self,
        layer: u16,
        at: (u32, u32, u32),
        e: Edge,
        near: Rect,
        out: &mut Vec<Violation>,
    ) {
        // The rules are for convex corners; a left turn is one. The direction it points to:
        if !e.convex_b
            || e.b.x < near.lo.x
            || near.hi.x < e.b.x
            || e.b.y < near.lo.y
            || near.hi.y < e.b.y
        {
            return;
        }
        let (_, next) = self.neighbours(at);
        let (east, north) = match (e.dir, next.dir) {
            (Dir::N, Dir::W) => (true, true),
            (Dir::E, Dir::N) => (true, false),
            (Dir::S, Dir::E) => (false, false),
            (Dir::W, Dir::S) => (false, true),
            _ => return,
        };
        let owner = self.polys[at.0 as usize].owner;
        let c = e.b;
        for r in &self.tech.layers[layer as usize].corner_spacing {
            let CornerKind::Convex {
                only, except_eol, ..
            } = &r.corner
            else {
                continue;
            };
            // The reference checker takes only rules with equal spacings in x and y.
            let same_xy = r
                .rows
                .iter()
                .all(|x| x.spacing2.is_none_or(|y| y == x.spacing));
            let Some(max) = r.rows.last().map(|x| x.spacing).filter(|_| same_xy) else {
                continue;
            };
            let (x0, x1) = if east {
                (c.x, c.x + max)
            } else {
                (c.x - max, c.x)
            };
            let (y0, y1) = if north {
                (c.y, c.y + max)
            } else {
                (c.y - max, c.y)
            };
            let q = Rect {
                lo: Point { x: x0, y: y0 },
                hi: Point { x: x1, y: y1 },
            };
            let own = self.maxrects(layer, Rect { lo: c, hi: c });
            for (rp, _, rm) in self.maxrects(layer, q) {
                let rect = rm.rect;
                let (rx, ry) = (
                    if east { rect.lo.x } else { rect.hi.x },
                    if north { rect.lo.y } else { rect.hi.y },
                );
                // A real corner to corner case: `rect` lies out along the corner's diagonal.
                let beyond = if east { c.x <= rx } else { c.x >= rx };
                let above = if north { c.y <= ry } else { c.y >= ry };
                let inside =
                    rect.lo.x <= c.x && c.x <= rect.hi.x && rect.lo.y <= c.y && c.y <= rect.hi.y;
                if inside || !beyond || !above {
                    continue;
                }
                let other = self.polys[rp as usize].owner;
                let cand = Point { x: rx, y: ry };
                let Some(other_corner) = self.corner_at(layer, other, cand) else {
                    continue;
                };
                if let Some(x) = except_eol {
                    let w = x.eol_width;
                    if self.corner_end_on_eol(at, w) || self.corner_on_eol(other_corner, w) {
                        continue;
                    }
                }
                let marker = between(Rect { lo: c, hi: c }, rect);
                let long = marker.width().max(marker.height());
                let dist2 = marker.width() * marker.width() + marker.height() * marker.height();
                for (op, _, om) in &own {
                    if self.polys[*op as usize].owner != owner {
                        continue;
                    }
                    // Only a rectangle with this corner as its own.
                    let corner_of = (if east { om.rect.hi.x } else { om.rect.lo.x }) == c.x
                        && (if north { om.rect.hi.y } else { om.rect.lo.y }) == c.y;
                    if !corner_of {
                        continue;
                    }
                    let w = om.rect.width().min(om.rect.height());
                    // A rectangle not wider than the first `WIDTH` has no row.
                    let Some(row) = r.rows.iter().rfind(|x| i64::from(x.width) < w) else {
                        continue;
                    };
                    let req = i64::from(row.spacing);
                    let far = if matches!(only, Some(ConvexOnly::CornerToCorner)) {
                        dist2 >= req * req
                    } else {
                        long >= req
                    };
                    if far || (rm.fixed && om.fixed) {
                        continue;
                    }
                    if !self.part_routed(layer, owner, om.rect, w, marker)
                        && !self.part_routed(
                            layer,
                            other,
                            rect,
                            rect.width().min(rect.height()),
                            marker,
                        )
                    {
                        continue;
                    }
                    out.push(Violation {
                        layer,
                        rect: marker,
                        rule: Rule::CornerSpacing,
                        owners: pair((owner, other)),
                        measure: Some(if matches!(only, Some(ConvexOnly::CornerToCorner)) {
                            Measure::gap(req, marker.width(), marker.height())
                        } else {
                            Measure::Spacing {
                                required: req,
                                value: long,
                            }
                        }),
                    });
                    break;
                }
            }
        }
    }

    /// The same as [`Engine::corner_on_eol`] for the corner where edge `at` ends.
    fn corner_end_on_eol(&self, at: (u32, u32, u32), width: i32) -> bool {
        let e = self.edge_at(at);
        let (_, next) = self.neighbours(at);
        (e.convex_a && e.len() < i64::from(width))
            || (next.convex_b && next.len() < i64::from(width))
    }

    /// True when the part of `rect` of `owner` within `width` of `marker` is not all fixed.
    fn part_routed(&self, layer: u16, owner: Owner, rect: Rect, width: i64, marker: Rect) -> bool {
        let Some(wr) = clip(grow(marker, width), rect) else {
            return false;
        };
        let rects: Vec<(Rect, bool)> = self
            .shapes_in(layer, wr)
            .into_iter()
            .map(|s| self.shapes[s as usize])
            .filter(|s| s.owner == owner && !self.scope.active(s.class))
            .filter_map(|s| clip(s.rect, wr).map(|c| (c, false)))
            .collect();
        if rects.is_empty() {
            return true;
        }
        poly::build(&rects).is_ok_and(|g| g.area < wr.area())
    }

    /// `LEF58_RECTONLY` of one polygon: around each concave corner, the maximal rectangles of
    /// the polygon within the minimum width of the corner, unless they are all fixed.
    pub(crate) fn rect_only(&self, p: &Poly, out: &mut Vec<Violation>) {
        let t = &self.tech.layers[p.layer as usize];
        if !t.rect_only || p.geom.maxrects.len() == 1 {
            return;
        }
        let mw = i64::from(t.min_width.unwrap_or(t.width));
        for lp in &p.geom.loops {
            for e in lp.iter().filter(|e| !e.convex_b) {
                let box_ = grow(Rect { lo: e.b, hi: e.b }, mw);
                let clipped: Vec<(Rect, bool)> = p
                    .shapes
                    .iter()
                    .map(|&s| self.shapes[s as usize])
                    .filter_map(|s| clip(s.rect, box_).map(|c| (c, !self.scope.active(s.class))))
                    .collect();
                let Ok(g) = poly::build(&clipped) else {
                    continue;
                };
                let fixed: Vec<(Rect, bool)> = clipped.iter().filter(|c| c.1).copied().collect();
                let fixed_area = poly::build(&fixed).map_or(0, |x| x.area);
                if fixed_area == g.area {
                    continue;
                }
                for m in &g.maxrects {
                    out.push(Violation {
                        layer: p.layer,
                        rect: m.rect,
                        rule: Rule::RectOnly,
                        owners: [Some(p.owner), None],
                        measure: None,
                    });
                }
            }
        }
    }

    /// `MINIMUMCUT` of a wide maximal rectangle of the window.
    pub(crate) fn minimum_cut(&self, layer: u16, region: Rect, out: &mut Vec<Violation>) {
        let l = layer as usize;
        let rules = &self.tech.layers[l].minimum_cut;
        if rules.is_empty() {
            return;
        }
        let cut_at = |k: Option<usize>| {
            k.filter(|&i| {
                self.tech
                    .layers
                    .get(i)
                    .is_some_and(|t| t.kind == LayerKind::Cut)
            })
        };
        let (below, above) = (cut_at(l.checked_sub(1)), cut_at(Some(l + 1)));
        let q = grow(region, i64::from(self.tech.halo(l)) + 1);
        for (p, _, m) in self.maxrects(layer, q) {
            let owner = self.polys[p as usize].owner;
            let width = m.rect.width().min(m.rect.height());
            let length = m.rect.width().max(m.rect.height());
            for r in rules {
                if width < i64::from(r.width) {
                    continue;
                }
                if let Some((len, _)) = r.length
                    && length < i64::from(len)
                {
                    continue;
                }
                let near = r.length.map_or(m.rect, |(_, d)| grow(m.rect, i64::from(d)));
                for (from, cut) in [(EnclosureSide::Below, below), (EnclosureSide::Above, above)] {
                    let Some(cut) = cut else { continue };
                    if r.from.is_some_and(|f| f != from) {
                        continue;
                    }
                    let Ok(cut) = u16::try_from(cut) else {
                        continue;
                    };
                    for (vp, _, via) in self.maxrects(cut, near) {
                        if self.polys[vp as usize].owner != owner || (via.fixed && m.fixed) {
                            continue;
                        }
                        let marker = between(m.rect, via.rect);
                        if !owns(region, marker.lo) {
                            continue;
                        }
                        if r.length.is_some() {
                            let held = m.rect.lo.x <= via.rect.lo.x
                                && m.rect.lo.y <= via.rect.lo.y
                                && m.rect.hi.x >= via.rect.hi.x
                                && m.rect.hi.y >= via.rect.hi.y;
                            let reached =
                                self.maxrects(layer, via.rect).iter().any(|(ep, _, en)| {
                                    self.polys[*ep as usize].owner == owner
                                        && overlaps(en.rect, m.rect)
                                });
                            if held || !reached {
                                continue;
                            }
                        }
                        out.push(Violation {
                            layer,
                            rect: marker,
                            rule: Rule::MinimumCut,
                            owners: [Some(owner), None],
                            measure: None,
                        });
                    }
                }
            }
        }
    }

    /// True when a metal maximal rectangle of the routing layer below cut layer `l` holds
    /// parts of both cuts, which are of layer `l` or of the cut layer below it.
    pub(crate) fn same_metal(&self, l: usize, a: Rect, b: Rect) -> bool {
        let (below, _) = self.tech.cut_neighbours(l);
        let Some(Ok(m)) = below.map(u16::try_from) else {
            return false;
        };
        self.maxrects(m, a)
            .iter()
            .any(|x| overlaps(x.2.rect, a) && overlaps(x.2.rect, b))
    }

    /// The spacing tables of cut classes for a pair of cuts with a gap.
    pub(crate) fn cut_tables(&self, l: usize, a: Rect, b: Rect, same: bool) -> bool {
        self.tech
            .cut_tables_hit(l, a, b, same, || self.same_metal(l, a, b))
    }

    /// The maximal rectangles of routing layer `nb` that hold cut `c` and are metal of its
    /// owner or of `net`, the net of an obstruction cut ([`Engine::cut_net`]).
    fn metal_holding(&self, nb: u16, c: Rect, owner: Owner, net: Option<Owner>) -> Vec<Rect> {
        self.maxrects(nb, c)
            .into_iter()
            .filter(|(p, _, m)| {
                let o = self.polys[*p as usize].owner;
                (o == owner || Some(o) == net) && covers(m.rect, c)
            })
            .map(|x| x.2.rect)
            .collect()
    }

    /// The [`Overhang`] of cut `c` of cut layer `l` on the routing layer on `side`: per edge
    /// the farthest any rectangle of [`Engine::metal_holding`] reaches past it, or
    /// [`NO_METAL`] without one.
    pub(crate) fn cut_overhang(
        &self,
        l: usize,
        side: EnclosureSide,
        c: Rect,
        owner: Owner,
        net: Option<Owner>,
    ) -> Overhang {
        let mut out = [NO_METAL; 4];
        let (below, above) = self.tech.cut_neighbours(l);
        let nb = match side {
            EnclosureSide::Below => below,
            EnclosureSide::Above => above,
        };
        let Some(Ok(nb)) = nb.map(u16::try_from) else {
            return out;
        };
        for m in self.metal_holding(nb, c, owner, net) {
            let past = [
                i64::from(c.lo.x) - i64::from(m.lo.x),
                i64::from(m.hi.x) - i64::from(c.hi.x),
                i64::from(c.lo.y) - i64::from(m.lo.y),
                i64::from(m.hi.y) - i64::from(c.hi.y),
            ];
            for (o, p) in out.iter_mut().zip(past) {
                *o = (*o).max(p);
            }
        }
        out
    }

    /// `LEF58_ENCLOSURE` of a cut: the rules of the widest metal that holds the cut and that it
    /// is part of (its owner's, or `net`, the net of an obstruction cut, `Engine::cut_net`), met
    /// by any such metal.
    pub(crate) fn cut_enclosure(
        &self,
        layer: u16,
        c: Rect,
        owner: Owner,
        net: Option<Owner>,
        out: &mut Vec<Violation>,
    ) {
        let l = layer as usize;
        let rules = &self.tech.layers[l].cut_enclosure;
        let Some(class) = self.tech.cut_class(l, c) else {
            return;
        };
        let (below, above) = self.tech.cut_neighbours(l);
        for (side, nb) in [(EnclosureSide::Below, below), (EnclosureSide::Above, above)] {
            let Some(Ok(nb)) = nb.map(u16::try_from) else {
                continue;
            };
            let here: Vec<&CutEnclosure> = rules
                .iter()
                .filter(|r| {
                    r.cut_class == Some(class)
                        && r.side.is_none_or(|s| s == side)
                        && !matches!(r.kind, CutEnclosureKind::Eol { .. })
                })
                .collect();
            if here.is_empty() {
                continue;
            }
            // Every rectangle of the owner's metal that holds the cut is a candidate; the widest
            // one picks the rules, and the cut is enclosed when any candidate meets one of them.
            let candidates = self.metal_holding(nb, c, owner, net);
            let Some(metal) = candidates
                .iter()
                .copied()
                .max_by_key(|r| (r.width().min(r.height()), *r))
            else {
                continue;
            };
            let w = metal.width().min(metal.height());
            // The rules of the largest `WIDTH` at most the width of the metal; none, none apply.
            let rule_width = |r: &CutEnclosure| r.width.as_ref().map_or(0, |x| i64::from(x.width));
            let Some(key) = here.iter().map(|r| rule_width(r)).filter(|&x| x <= w).max() else {
                continue;
            };
            let held = candidates.iter().any(|metal| {
                let mut side_o = i64::from(metal.hi.x - c.hi.x).min(i64::from(c.lo.x - metal.lo.x));
                let mut end_o = i64::from(metal.hi.y - c.hi.y).min(i64::from(c.lo.y - metal.lo.y));
                if c.width() > c.height() {
                    std::mem::swap(&mut side_o, &mut end_o);
                }
                here.iter()
                    .filter(|r| rule_width(r) == key)
                    .any(|r| match r.kind {
                        CutEnclosureKind::Plain {
                            overhang1,
                            overhang2,
                        } => {
                            let (a, b) = (i64::from(overhang1), i64::from(overhang2));
                            (end_o >= a && side_o >= b) || (end_o >= b && side_o >= a)
                        }
                        CutEnclosureKind::EndSide { end, side } => {
                            end_o >= i64::from(end) && side_o >= i64::from(side)
                        }
                        CutEnclosureKind::Eol { .. } => true,
                    })
            });
            if !held {
                out.push(Violation {
                    layer: nb,
                    rect: c,
                    rule: Rule::CutClassEnclosure,
                    owners: [Some(owner), None],
                    measure: None,
                });
            }
        }
    }
}

/// True when `a` covers `b`: every point of `b` is in `a`.
fn covers(a: Rect, b: Rect) -> bool {
    a.lo.x <= b.lo.x && a.lo.y <= b.lo.y && a.hi.x >= b.hi.x && a.hi.y >= b.hi.y
}

/// What the two cuts of [`Tech::table_hit`] are.
#[derive(Clone, Copy)]
enum Sides {
    /// Cuts of the one layer of the table.
    One,
    /// A cut of the layer of the table and one of its second layer, with the edges of the
    /// first that a clause leaves to the spacing.
    Two(Option<[bool; 4]>),
}

/// The edges of the upper cut that the clauses of a `LAYER` table leave to its spacing, or
/// `None` for a table without a clause; `overhang` is asked for the metal of a clause only.
fn clause_edges(
    l: &CutTableLayer<LayerId, Dbu>,
    overhang: impl Fn(EnclosureSide) -> Overhang,
) -> Option<[bool; 4]> {
    if !l.non_zero_enclosure && l.except_enclosure.is_none() {
        return None;
    }
    let mut edges = [true; 4];
    if l.non_zero_enclosure {
        edges = overhang(EnclosureSide::Above).map(|o| o > 0);
    }
    if let Some(x) = l.except_enclosure {
        let limit = i64::from(x.enclosure);
        let all = overhang(x.side.unwrap_or(EnclosureSide::Above))
            .iter()
            .all(|&o| o > limit);
        edges = edges.map(|e| e && all);
    }
    Some(edges)
}

impl Tech {
    /// True when two cuts `a` and `b` of cut layer `l`, of one owner (`same`) or of two, break
    /// a spacing table of cut classes. `same_metal` tells, only when a table asks, whether the
    /// two cuts sit in one metal shape. The checker and the router share this test.
    pub fn cut_tables_hit(
        &self,
        l: usize,
        a: Rect,
        b: Rect,
        same: bool,
        same_metal: impl Fn() -> bool,
    ) -> bool {
        let tables = &self.layers[l].cut_tables;
        let has = |k: CutSameKind| tables.iter().any(|t| t.same == Some(k));
        let c1 = self.cut_class(l, a);
        let c2 = self.cut_class(l, b);
        tables.iter().any(|t| {
            match t.same {
                Some(CutSameKind::Net) => {
                    if !same {
                        return false;
                    }
                }
                Some(CutSameKind::Metal) => {
                    if !same || !same_metal() {
                        return false;
                    }
                }
                _ => {
                    if same && (has(CutSameKind::Net) || (has(CutSameKind::Metal) && same_metal()))
                    {
                        return false;
                    }
                }
            }
            Self::table_hit(t, a, c1, b, c2, Sides::One)
                || Self::table_hit(t, b, c2, a, c1, Sides::One)
        })
    }

    /// True when a cut `a` of cut layer `la` and a cut `b` of cut layer `lb`, of one net
    /// (`same`) or of two, break a `LAYER` spacing table between the two layers, in either
    /// order of the arguments. False for two layers without a table. `same_metal` tells, only
    /// when a table asks, whether the two cuts sit in one metal shape between the layers. The
    /// checker and the router share this test.
    ///
    /// A table without `SAMENET` or `SAMEMETAL` asks nothing of the cuts of one net ("This cut
    /// spacing is ignored for same-net", LEF/DEF 5.8 of November 2024, Layer (Cut),
    /// `LEF58_SPACINGTABLE`). With one of them, a cut that covers the other (aligned cuts of one
    /// size, or a smaller cut inside a larger one) is a legal stack unless the table has
    /// `NOSTACK`, which forbids every overlap.
    ///
    /// Two clauses of a table ask for metal about the cut of the layer of the table (the upper
    /// one); `overhang` gives how far the metal of its net on the routing layer above or below
    /// it reaches past each of its edges, asked only for such a table. Both clauses hold the
    /// spacing to cuts with a parallel run length above 0 only, and neither lifts `NOSTACK`.
    ///
    /// `NONZEROENCLOSURE` "only applies for cut edges with enclosure on the above metal layer of
    /// the cuts in the current layer greater than 0 and has parallel run length greater than 0
    /// with the cuts in secondLayerName layer" (LEF/DEF 5.8 of November 2024, Layer (Cut)): the
    /// edge that faces the other cut needs an overhang above 0.
    ///
    /// `EXCEPTENCLOSURE` "applies only for the cuts in the current layer with enclosure on the
    /// above metal layer on all four sides greater than exceptEnclosure and parallel run length
    /// greater than 0 with the cuts in layer secondLayerName. In other words, if the above metal
    /// layer of the cuts in the current layer is less than or equal to exceptEnclosure on any
    /// cut edges, the inter-layer cut spacing is not applied. If BELOW is specified, the
    /// enclosure condition should be checked against the below metal layer."
    ///
    /// With [`Tech::unknown_enclosure`] every overhang is taken as large enough and `overhang`
    /// is not asked.
    pub fn cut_layers_hit(
        &self,
        (la, a): (usize, Rect),
        (lb, b): (usize, Rect),
        same: bool,
        same_metal: impl Fn() -> bool,
        overhang: impl Fn(EnclosureSide) -> Overhang,
    ) -> bool {
        let ((hi, a), (lo, b)) = if la > lb {
            ((la, a), (lb, b))
        } else {
            ((lb, b), (la, a))
        };
        let Some(t) = self.layers.get(hi).filter(|t| t.cut_below == Some(lo)) else {
            return false;
        };
        let (c1, c2) = (self.cut_class(hi, a), self.cut_class(lo, b));
        t.cut_below_tables.iter().any(|t| {
            let applies = match t.same {
                None => !same,
                Some(CutSameKind::Metal) => same && same_metal(),
                Some(_) => same,
            };
            if !applies {
                return false;
            }
            if t.same.is_some() {
                if t.layer.as_ref().is_some_and(|l| l.no_stack) {
                    if overlaps(a, b) {
                        return true;
                    }
                } else if covers(a, b) || covers(b, a) {
                    return false;
                }
            }
            let edges = t.layer.as_ref().and_then(|l| {
                let of = |side| {
                    if self.unknown_enclosure {
                        [i64::MAX; 4]
                    } else {
                        overhang(side)
                    }
                };
                clause_edges(l, of)
            });
            Self::table_hit(t, a, c1, b, c2, Sides::Two(edges))
        })
    }

    /// The other cut layers that have a `LAYER` spacing table with cut layer `l`: the one below
    /// and the one above.
    #[must_use]
    pub fn cut_partners(&self, l: usize) -> [Option<usize>; 2] {
        self.layers
            .get(l)
            .map_or([None, None], |t| [t.cut_below, t.cut_above])
    }

    /// The largest spacing of the `LAYER` tables between cut layers `a` and `b`, or `None`
    /// when there is no table between them.
    #[must_use]
    pub fn cut_layers_reach(&self, a: usize, b: usize) -> Option<Dbu> {
        let (hi, lo) = (a.max(b), a.min(b));
        let t = self.layers.get(hi).filter(|t| t.cut_below == Some(lo))?;
        Some(largest(&t.cut_below_tables))
    }

    /// True when a `LAYER` table between cut layers `a` and `b` asks something of two cuts of
    /// one net (`SAMENET`, `SAMEMETAL`).
    #[must_use]
    pub fn own_cut_layers_ruled(&self, a: usize, b: usize) -> bool {
        let (hi, lo) = (a.max(b), a.min(b));
        self.layers
            .get(hi)
            .filter(|t| t.cut_below == Some(lo))
            .is_some_and(|t| t.cut_below_tables.iter().any(|t| t.same.is_some()))
    }

    /// True when two cuts of one owner in one metal shape, apart on cut layer `l`, break a
    /// spacing table of cut classes, as the checker asks of them. The classic cut spacing
    /// is not asked here.
    #[must_use]
    #[doc(hidden)]
    pub fn cut_pair_violates(&self, l: usize, a: Rect, b: Rect) -> bool {
        self.cut_tables_hit(l, a, b, true, || true)
    }

    /// True when two cuts `a` and `b` of one net on cut layer `l`, joined by one metal shape,
    /// break a rule between them: they touch and are not equal, or are closer than a classic
    /// spacing or a spacing table of cut classes allows. Equal cuts are one cut.
    #[must_use]
    pub fn own_cuts_clash(&self, l: usize, a: Rect, b: Rect) -> bool {
        if a == b {
            return false;
        }
        let (dx, _) = axis(a.lo.x, a.hi.x, b.lo.x, b.hi.x);
        let (dy, _) = axis(a.lo.y, a.hi.y, b.lo.y, b.hi.y);
        (dx == 0 && dy == 0)
            || self.cut_spacing(l, true).any(|r| r.broken_by(a, b))
            || self.cut_pair_violates(l, a, b)
    }

    /// [`Tech::own_cuts_clash`] for two cuts of one net, joined by one metal shape, on one cut
    /// layer or on two ([`Tech::cut_layers_hit`]).
    #[must_use]
    pub fn own_cuts_clash_on(&self, (la, a): (usize, Rect), (lb, b): (usize, Rect)) -> bool {
        if la == lb {
            self.own_cuts_clash(la, a, b)
        } else {
            // The metal the route will have is not known: a clause is taken as met.
            self.cut_layers_hit((la, a), (lb, b), true, || true, |_| [i64::MAX; 4])
        }
    }

    /// The largest distance at which [`Tech::own_cuts_clash`] can hold on cut layer `l`: 0
    /// without a rule between the cuts of one net.
    #[must_use]
    pub fn own_cut_reach(&self, l: usize) -> Dbu {
        let classic = self.cut_spacing(l, true).map(|c| c.min).max().unwrap_or(0);
        classic.max(self.cut_table_reach(l))
    }

    /// The largest spacing in the cut spacing tables of cut layer `l`: 0 without a table.
    #[must_use]
    pub fn cut_table_reach(&self, l: usize) -> Dbu {
        self.layers.get(l).map_or(0, |t| largest(&t.cut_tables))
    }

    /// The largest distance at which a rule of cut layer `l` relates two cuts of two owners:
    /// the classic spacings and the entries of the tables.
    #[must_use]
    pub fn cut_reach(&self, l: usize) -> Dbu {
        let classic = self.cut_spacing(l, false).map(|c| c.min).max().unwrap_or(0);
        classic.max(self.cut_table_reach(l))
    }

    /// The cut class of a cut: the class with its width and length.
    pub(crate) fn cut_class(&self, l: usize, cut: Rect) -> Option<u32> {
        let (w, h) = (cut.width(), cut.height());
        let (short, long) = (w.min(h), w.max(h));
        let classes = &self.layers[l].cut_classes;
        classes
            .iter()
            .rposition(|c| {
                i64::from(c.width) == short && i64::from(c.length.unwrap_or(c.width)) == long
            })
            .and_then(|k| u32::try_from(k).ok())
    }

    /// The two spacings of a pair of cut classes and sides in table `t`, `-` taking the default.
    fn table_entry(
        t: &CutSpacingTable,
        c1: Option<u32>,
        side1: bool,
        c2: Option<u32>,
        side2: bool,
    ) -> (i64, i64) {
        let default = i64::from(t.default.unwrap_or(0));
        let find = |list: &[CutClassRef], c: Option<u32>, side: bool| {
            list.iter().position(|x| {
                (x.class == CutClassRef::ALL || Some(x.class) == c)
                    && x.edge.is_none_or(|e| (e == CutEdge::Side) == side)
            })
        };
        match (find(&t.rows, c2, side2), find(&t.cols, c1, side1)) {
            (Some(r), Some(k)) => t.entry(r, k).map_or((default, default), |e| {
                (
                    e.spacing1.map_or(default, i64::from),
                    e.spacing2.map_or(default, i64::from),
                )
            }),
            _ => (default, default),
        }
    }

    /// The reference checker's test of table `t`, from cut `a` to cut `b`. With [`Sides::Two`],
    /// `a` is a cut of the layer of the table and `b` one of its second layer: the class pairs have
    /// that order, the cuts may overlap in plan view, and `HORIZONTAL`, `VERTICAL` and `MAXXY`
    /// of the `PRL` clause are read. The variant holds the edges of `a` that a clause of the table
    /// leaves to the spacing, `[left, right, bottom, top]`, or `None` without a clause. With a
    /// clause a spacing is asked in a direction only when an edge of the set faces `b` and the
    /// parallel run length is above 0.
    fn table_hit(
        t: &CutSpacingTable,
        a: Rect,
        c1: Option<u32>,
        b: Rect,
        c2: Option<u32>,
        sides: Sides,
    ) -> bool {
        let (between, edges) = match sides {
            Sides::One => (false, None),
            Sides::Two(edges) => (true, edges),
        };
        let (dx, px) = axis(a.lo.x, a.hi.x, b.lo.x, b.hi.x);
        let (dy, py) = axis(a.lo.y, a.hi.y, b.lo.y, b.hi.y);
        let same =
            |x: Option<u32>, r: &CutClassRef| r.class == CutClassRef::ALL || x == Some(r.class);
        // The pair `x TO y` is for these two cuts.
        let pair = |x: &CutClassRef, y: &CutClassRef| {
            (same(c1, x) && same(c2, y)) || (!between && same(c2, x) && same(c1, y))
        };
        let mut req_prl = t.prl.as_ref().map_or(0, |p| i64::from(p.prl));
        if let Some(p) = &t.prl {
            for (x, y, v) in &p.pairs {
                if pair(x, y) {
                    req_prl = i64::from(*v);
                }
            }
        }
        // The run length of a cut pair is measured horizontally along x and vertically along y.
        let direction = t
            .prl
            .as_ref()
            .filter(|_| between)
            .and_then(|p| p.horizontal);
        let prl_valid = match direction {
            Some(true) => px > req_prl,
            Some(false) => py > req_prl,
            None => px > req_prl || py > req_prl,
        };
        let max_xy = between && prl_valid && t.prl.as_ref().is_some_and(|p| p.max_xy);
        let c2c = t.center_to_center.iter().any(|(x, y)| pair(x, y));
        let d2 = dx * dx + dy * dy;
        let cx = i64::from(a.lo.x) + i64::from(a.hi.x) - i64::from(b.lo.x) - i64::from(b.hi.x);
        let cy = i64::from(a.lo.y) + i64::from(a.hi.y) - i64::from(b.lo.y) - i64::from(b.hi.y);
        let centre2 = cx * cx + cy * cy;
        // With a clause, the edges of `a` that face `b` in this direction: the two of it when
        // the cuts overlap or touch.
        let clause = |vertical: bool| {
            edges.is_none_or(|e| {
                let (run, low, high, gap) = if vertical {
                    (px, b.hi.y <= a.lo.y, b.lo.y >= a.hi.y, dy)
                } else {
                    (py, b.hi.x <= a.lo.x, b.lo.x >= a.hi.x, dx)
                };
                let [first, second] = if vertical { [e[2], e[3]] } else { [e[0], e[1]] };
                let facing = if gap > 0 {
                    (low && first) || (high && second)
                } else {
                    first || second
                };
                run > 0 && facing
            })
        };
        let hit = |vertical: bool| {
            if !clause(vertical) {
                return false;
            }
            let side = |r: Rect| {
                if vertical {
                    r.width() > r.height()
                } else {
                    r.height() > r.width()
                }
            };
            let (first, second) = Self::table_entry(t, c1, side(a), c2, side(b));
            let req = if prl_valid { second } else { first };
            if c2c {
                centre2 < 4 * req * req
            } else if max_xy {
                dx.max(dy) < req
            } else {
                d2 < req * req
            }
        };
        // Cuts of two layers that overlap or touch have no gap: both edge directions face.
        let over = between && dx == 0 && dy == 0;
        ((over || dy > 0) && hit(true)) || ((over || dx > 0) && hit(false))
    }
}
