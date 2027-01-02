//! The keep-out region of a line end, `LEF58_EOLKEEPOUT` (LEF/DEF 5.8 of November 2024, Layer
//! (Routing)).
//!
//! A line end is an edge of a polygon between two convex corners, shorter than `eolWidth` and,
//! in the two width form, at least `minEolWidth` long. `RIGHTWAYONLY` takes the edges that run
//! in the preferred direction of the layer, `WRONGWAYONLY` those across it. The window reaches
//! `forwardExt` beyond the edge, `backwardExt` behind it and `sideExt` beside it. It is open:
//! metal on its boundary is not inside.
//!
//! Metal of another polygon in the window is a violation; metal of the polygon of the line end is
//! not judged. With `CORNERONLY` a violation is a corner of that metal in the window. The wire
//! of a corner is every maximal rectangle of its polygon that holds it; an exception that asks
//! about the wire holds when it holds for each of them.
//! - `EXCEPTWITHIN low high`: not a wire that meets one of the two bands `low` to `high` beside
//!   the line end, from the back to the front of the window.
//! - `EXCEPTFROM FRONTEDGE` (`BACKEDGE`): not a wire that goes on beyond the front (back) edge.
//! - `OTHEREOL`: only a corner of a line end of the neighbour, shorter than `eolWidth`, or
//!   within the two widths when they are given.
//! - `EXCEPTSAMESIDEMETAL b s f`: not when a third polygon is in the window from `b` behind to
//!   `f` beyond the line end and `s` to the side the wire lies on. A wire that lies wholly
//!   beyond one end of the edge has a side; a wire in front of the edge has none, and neither
//!   this exception nor the next holds for it.
//! - `EXCEPTNOOPPSIDEMETAL b s f`: not when no metal at all is in the window of the other side.
//! - `EXCEPTLINEENDSPACING s`: not when the nearest metal in front of a line end of the
//!   neighbour at this corner is exactly `s` away and is not only the triggering polygon.
//! - `EXCEPTLINEENDGAP`: not when the line end of the rule, or a line end of the neighbour at
//!   this corner, meets a `LEF58_LINEENDGAP` condition of the layer: a line end of another
//!   polygon of the same position across faces it at exactly the gap, and both are narrower
//!   than the width.
//! - `EOLWITHINCUT w`: only a line end whose metal has a cut of a layer beside it (the side of
//!   `FROMABOVE` or `FROMBELOW`) no farther than `w` behind the edge; with `OTHEREOL` the
//!   neighbouring line end needs one too.
//! - `EXCEPTEOLSPACING s`: only a line end with metal in front of it, along part of the edge,
//!   at most `s` away.
//!
//! `EXACTALIGNED x`: when a line end of another polygon faces the edge at the same position
//! across, the two corners of that edge are not judged by the window; the pair breaks the rule
//! when the gap is below `x`.
//!
//! The mask clauses, on a layer with several masks: `MASK n` judges the line ends of mask `n`,
//! `SAMEMASK` and `DIFFMASK` the metal of the mask of the line end or of another one, and
//! `MASK n SAMEMASK` both. `TWOSIDES` asks for metal of a mask other than `n` on each side of
//! the line end, beyond either end of the edge, and only that metal is reported; metal straight
//! ahead is on no side. A line end gap condition with `MASK n` asks both line ends to be of
//! mask `n`. A line end of unknown mask meets no clause. Where the masks are not read, the
//! clauses are not applied and a line end gap condition with `MASK` is never met.

use craft_core::geom::{Dbu, Point, Rect};
use craft_core::mask::Mask;
use craft_db::library::{
    EnclosureSide, EolKeepOut, KeepOutEdge, KeepOutLineEnd, KeepOutMask, KeepOutWay, LineEndGap,
};

use crate::check::{between, clip, grow, overlaps};
use crate::engine::Engine;
use crate::eol_enclosure::{Seen, seen, unseen};
use crate::lef58::sliver;
use crate::poly::{Dir, Edge};
use crate::rules::{LayerTech, Tech};
use crate::shape::{Masks, Owner, mask_bit, number_bit};
use crate::violation::{Rule, Violation};

/// Whether the rule reads more than its window: it has a clause beyond `EXTENSION`,
/// `CORNERONLY` and the mask, or an `EXCEPTWITHIN` that looks at whole wires.
fn reads_more(r: &EolKeepOut) -> bool {
    r.clauses != craft_db::library::KeepOutClauses::default()
        || (r.corner_only && r.except_within.is_some())
}

/// How far from the line end a corner or an edge that a rule judges can lie.
pub(crate) fn extent(r: &EolKeepOut) -> Dbu {
    r.forward
        .max(r.backward)
        .max(r.side)
        .max(r.clauses.exact_aligned.unwrap_or(0))
}

/// How far from the owning point of a violation of `r` a shape can lie that decides about it:
/// the window, the line end, and what the clauses read from there. For a rule without such a
/// clause it is the window.
pub(crate) fn reach(r: &EolKeepOut, gaps: &[LineEndGap]) -> Dbu {
    if !reads_more(r) {
        return extent(r);
    }
    let c = &r.clauses;
    let three = |v: Option<(Dbu, Dbu, Dbu)>| v.map_or(0, |(a, b, c)| a.max(b).max(c));
    let line_end = match c.line_end {
        Some(KeepOutLineEnd::Spacing(s)) => s,
        Some(KeepOutLineEnd::Gap) => gaps.iter().map(|g| g.gap).max().unwrap_or(0),
        None => 0,
    };
    let beside = r
        .except_within
        .map_or(0, |(a, b)| a.saturating_abs().max(b.saturating_abs()));
    let more = beside
        .max(three(c.except_same_side))
        .max(three(c.except_no_opposite_side))
        .max(line_end)
        .max(c.except_eol_spacing.unwrap_or(0))
        .max(c.within_cut.map_or(0, |x| x.within));
    let width = c
        .other_eol
        .as_ref()
        .and_then(|o| o.widths)
        .map_or(r.eol_width, |w| w.1.max(r.eol_width));
    extent(r)
        .saturating_add(width)
        .saturating_add(more)
        .saturating_add(1)
}

impl Tech {
    /// The technology for a check of a part of a layout, such as pin access: the exceptions
    /// that hold because something is absent are left out (`EXCEPTNOOPPSIDEMETAL`,
    /// `EXCEPTEOLSPACING`, `EOLWITHINCUT`), so the check never passes what the finished layout
    /// could break. A clause of a cut table that asks for metal about a cut is taken as met for
    /// the same reason ([`Tech::unknown_enclosure`]).
    #[must_use]
    pub fn for_partial_layout(mut self) -> Tech {
        self.unknown_enclosure = true;
        for r in self.layers.iter_mut().flat_map(|t| &mut t.eol_keepout) {
            r.clauses.except_no_opposite_side = None;
            r.clauses.except_eol_spacing = None;
            r.clauses.within_cut = None;
        }
        self
    }

    /// The room that the router keeps at the end of a wire of layer `l` that is `across` wide:
    /// `(along, beside)`, the distance beyond the end and beside it in which no other metal
    /// should lie, over the keep-out rules with a clause that such an end can trigger. `beside`
    /// 0 is the width of the end itself. The exceptions are not read; a corner beside the end
    /// of a rule with `CORNERONLY` is left to the checker. `None` without such a rule.
    #[must_use]
    pub fn line_end_clear(&self, l: usize, across: i64) -> Option<(Dbu, Dbu)> {
        self.room(l, across, None)
    }

    /// [`Tech::line_end_clear`] for a line end of the mask `end` and other metal of the mask
    /// `other`: on a layer whose masks are read, a rule with a mask clause counts only when
    /// the clause judges such a pair, as in the check. An unknown mask meets no clause that
    /// asks for it.
    #[must_use]
    pub fn line_end_clear_of(
        &self,
        l: usize,
        across: i64,
        end: Mask,
        other: Mask,
    ) -> Option<(Dbu, Dbu)> {
        self.room(l, across, Some((mask_bit(end), mask_bit(other))))
    }

    fn room(&self, l: usize, across: i64, masks: Option<(Masks, Masks)>) -> Option<(Dbu, Dbu)> {
        let t = self.layers.get(l)?;
        let judged = |r: &Room| {
            let Some((mine, other)) = masks.filter(|_| t.masks > 1 && r.mask.is_some()) else {
                return true;
            };
            let ends = match r.mask {
                Some(KeepOutMask::Number { mask, .. }) => mine & number_bit(mask) != 0,
                _ => mine != 0,
            };
            ends && Clause { mask: r.mask, mine }.admits(other)
        };
        t.line_end_rooms
            .iter()
            .filter(|r| (r.widths.0..r.widths.1).contains(&across) && judged(r))
            .map(|r| (r.along, r.beside))
            .reduce(|a, b| (a.0.max(b.0), a.1.max(b.1)))
    }
}

/// The room that one keep-out rule wants at a line end ([`Tech::line_end_clear`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Room {
    /// The widths of the wires that have such a line end: at least the first, below the second.
    widths: (i64, i64),
    along: Dbu,
    beside: Dbu,
    /// The mask clause of the rule.
    mask: Option<KeepOutMask>,
}

/// The rooms of the rules with a clause that the end of a wire can trigger. A router asks for
/// every shape it marks, so they are found once. With `CORNERONLY` the room is ahead of the line
/// end only: metal beside it may be a wire that passes, which has no corner there.
pub(crate) fn rooms(rules: &[EolKeepOut]) -> Vec<Room> {
    rules
        .iter()
        .filter(|r| {
            r.clauses != craft_db::library::KeepOutClauses::default()
                && r.clauses.way != Some(KeepOutWay::RightWayOnly)
        })
        .map(|r| Room {
            widths: (
                r.clauses.lower_width.map_or(i64::MIN, i64::from),
                i64::from(r.eol_width),
            ),
            along: r.forward.max(r.clauses.exact_aligned.unwrap_or(0)),
            beside: if r.corner_only { 0 } else { r.side },
            mask: r.mask,
        })
        .collect()
}

/// The mask clause of a keep-out rule on a line end of the masks `mine`.
#[derive(Clone, Copy)]
struct Clause {
    mask: Option<KeepOutMask>,
    mine: Masks,
}

impl Clause {
    /// True when the clause judges metal of the masks `other`.
    fn admits(self, other: Masks) -> bool {
        match self.mask {
            None => true,
            Some(KeepOutMask::Same) => other & self.mine != 0,
            Some(KeepOutMask::Different) => other & !self.mine != 0,
            Some(KeepOutMask::Number {
                mask,
                two_sides,
                same_mask,
            }) => {
                if same_mask {
                    other & number_bit(mask) != 0
                } else {
                    !two_sides || other & !number_bit(mask) != 0
                }
            }
        }
    }

    fn two_sides(self) -> bool {
        matches!(
            self.mask,
            Some(KeepOutMask::Number {
                two_sides: true,
                ..
            })
        )
    }

    /// With `TWOSIDES`: keeps the metal beside the line end, and none unless both sides have
    /// some.
    fn both_sides(self, end: &End, found: &mut Vec<(Rect, Owner)>) {
        if !self.two_sides() {
            return;
        }
        // `Some(true)` beyond the upper end of the edge.
        let side = |r: Rect| {
            let t = seen(end.edge.dir, r).t;
            if t.1 <= end.t.0 {
                Some(false)
            } else if t.0 >= end.t.1 {
                Some(true)
            } else {
                None
            }
        };
        let has = |s: bool| found.iter().any(|f| side(f.0) == Some(s));
        if has(false) && has(true) {
            found.retain(|f| side(f.0).is_some());
        } else {
            found.clear();
        }
    }
}

/// A line end under check: its polygon, its edge, and the edge as seen from itself.
#[derive(Clone, Copy)]
struct End {
    poly: u32,
    edge: Edge,
    /// The position of the edge along its outward normal.
    n: i64,
    /// Its extent across.
    t: (i64, i64),
}

impl End {
    fn new(poly: u32, edge: Edge) -> End {
        let (a, b) = edge.ends();
        let s = seen(edge.dir, Rect { lo: a, hi: b });
        End {
            poly,
            edge,
            n: s.n.0,
            t: s.t,
        }
    }

    /// The rectangle from `n.0` to `n.1` beyond the edge, `t` across.
    fn window(&self, n: (i64, i64), t: (i64, i64)) -> Rect {
        unseen(self.edge.dir, (self.n + n.0, self.n + n.1), t)
    }
}

fn faces(a: Dir, b: Dir) -> bool {
    matches!(
        (a, b),
        (Dir::E, Dir::W) | (Dir::W, Dir::E) | (Dir::N, Dir::S) | (Dir::S, Dir::N)
    )
}

impl Engine {
    /// `LEF58_EOLKEEPOUT` rule `r` at edge `e`.
    pub(crate) fn keepout(
        &self,
        layer: u16,
        at: (u32, u32, u32),
        e: Edge,
        r: &EolKeepOut,
        out: &mut Vec<Violation>,
    ) {
        let t = &self.tech.layers[layer as usize];
        if !(e.convex_a && e.convex_b)
            || e.len() >= i64::from(r.eol_width)
            || r.clauses
                .lower_width
                .is_some_and(|w| e.len() < i64::from(w))
        {
            return;
        }
        let in_preferred = matches!(e.dir, Dir::E | Dir::W) == t.horizontal;
        match r.clauses.way {
            Some(KeepOutWay::RightWayOnly) if !in_preferred => return,
            Some(KeepOutWay::WrongWayOnly) if in_preferred => return,
            _ => {}
        }
        let end = End::new(at.0, e);
        let owner = self.polys[at.0 as usize].owner;
        let mask = r.mask.filter(|_| t.masks > 1);
        let mine = mask.map_or(0, |_| self.masks_at(layer, owner, sliver(&e)));
        let triggers = match mask {
            Some(KeepOutMask::Number { mask: n, .. }) => mine & number_bit(n) != 0,
            Some(KeepOutMask::Same | KeepOutMask::Different) => mine != 0,
            None => true,
        };
        if !triggers {
            return;
        }
        let clause = Clause { mask, mine };
        let q = end.window(
            (-i64::from(r.backward), i64::from(r.forward)),
            (end.t.0 - i64::from(r.side), end.t.1 + i64::from(r.side)),
        );
        if r.corner_only {
            self.keepout_corners(layer, &end, (q, clause), r, out);
            return;
        }
        let bands = Self::bands(&end, q, r);
        let mut found: Vec<(Rect, Owner)> = Vec::new();
        for (p, _, m) in self.maxrects(layer, q) {
            if p == at.0
                || (e.fixed && m.fixed)
                || !overlaps(q, m.rect)
                || bands.is_some_and(|(a, b)| overlaps(a, m.rect) || overlaps(b, m.rect))
            {
                continue;
            }
            let other = self.polys[p as usize].owner;
            if clause.mask.is_some()
                && !clip(q, m.rect).is_some_and(|c| clause.admits(self.masks_at(layer, other, c)))
            {
                continue;
            }
            found.push((m.rect, other));
        }
        clause.both_sides(&end, &mut found);
        for (rect, other) in found {
            out.push(Self::violation(layer, &end, q, rect, (owner, other)));
        }
    }

    fn violation(layer: u16, end: &End, q: Rect, found: Rect, owners: (Owner, Owner)) -> Violation {
        let (lo, hi) = end.edge.ends();
        let part = Rect {
            lo: Point {
                x: q.lo.x.max(found.lo.x),
                y: q.lo.y.max(found.lo.y),
            },
            hi: Point {
                x: q.hi.x.min(found.hi.x),
                y: q.hi.y.min(found.hi.y),
            },
        };
        Violation {
            layer,
            rect: between(Rect { lo, hi }, part),
            rule: Rule::EolKeepOut,
            owners: crate::check::pair(owners),
            measure: None,
        }
    }

    /// The two side bands of `EXCEPTWITHIN` within the window `q`.
    fn bands(end: &End, q: Rect, r: &EolKeepOut) -> Option<(Rect, Rect)> {
        let (low, high) = r.except_within?;
        let (low, high) = (i64::from(low), i64::from(high));
        let n = seen(end.edge.dir, q).n;
        let band = |t: (i64, i64)| unseen(end.edge.dir, n, t);
        Some((
            band((end.t.0 - high, end.t.0 - low)),
            band((end.t.1 + low, end.t.1 + high)),
        ))
    }

    /// `CORNERONLY`: the corners of other polygons in the window.
    fn keepout_corners(
        &self,
        layer: u16,
        end: &End,
        (q, clause): (Rect, Clause),
        r: &EolKeepOut,
        out: &mut Vec<Violation>,
    ) {
        let owner = self.polys[end.poly as usize].owner;
        let admitted = |other: u32, c: Point| {
            clause.mask.is_none()
                || clause.admits(self.masks_near(layer, self.polys[other as usize].owner, c))
        };
        let inside = |p: Point| q.lo.x < p.x && p.x < q.hi.x && q.lo.y < p.y && p.y < q.hi.y;
        // What holds for the line end itself, asked once and only when it matters.
        let mut applies = None;
        let mut applies =
            |engine: &Engine| *applies.get_or_insert_with(|| engine.applies(layer, end, r));
        let aligned = match r.clauses.exact_aligned {
            Some(x) => self.aligned(layer, end, i64::from(x.max(r.forward))),
            None => Vec::new(),
        };
        for &(p, f, gap) in &aligned {
            let exact = r.clauses.exact_aligned.map_or(0, i64::from);
            if gap >= exact || (end.edge.fixed && f.fixed) || !applies(self) {
                continue;
            }
            // Metal straight ahead is on no side of the line end.
            if clause.two_sides() || !(admitted(p, f.a) || admitted(p, f.b)) {
                continue;
            }
            if self.excepted(layer, end, q, r, p, f.a) && self.excepted(layer, end, q, r, p, f.b) {
                continue;
            }
            let (a, b) = f.ends();
            let (lo, hi) = end.edge.ends();
            out.push(Violation {
                layer,
                rect: between(Rect { lo, hi }, Rect { lo: a, hi: b }),
                rule: Rule::EolKeepOut,
                owners: crate::check::pair((owner, self.polys[p as usize].owner)),
                measure: None,
            });
        }
        let mut found: Vec<(u32, Rect)> = Vec::new();
        for other in self.edges_in(layer, q) {
            if other.0 == end.poly {
                continue;
            }
            let o = self.polys[other.0 as usize].geom.loops[other.1 as usize][other.2 as usize];
            if end.edge.fixed && o.fixed {
                continue;
            }
            let (a, b) = o.ends();
            let keep = |c: Point| {
                inside(c)
                    && admitted(other.0, c)
                    && !aligned
                        .iter()
                        .any(|x| x.0 == other.0 && (x.1.a == c || x.1.b == c))
                    && !self.excepted(layer, end, q, r, other.0, c)
            };
            let corners = match (keep(a), keep(b)) {
                (true, true) => Rect { lo: a, hi: b },
                (true, false) => Rect { lo: a, hi: a },
                (false, true) => Rect { lo: b, hi: b },
                (false, false) => continue,
            };
            if !applies(self) {
                return;
            }
            found.push((other.0, corners));
        }
        // An edge with both corners in the window is one violation: its corners are not reported
        // again for the edges that meet it.
        let on_edge = |poly: u32, c: Point| {
            found
                .iter()
                .any(|&(p, e)| p == poly && e.lo != e.hi && (e.lo == c || e.hi == c))
        };
        let mut shown: Vec<(Rect, Owner)> = found
            .iter()
            .filter(|&&(poly, corners)| corners.lo != corners.hi || !on_edge(poly, corners.lo))
            .map(|&(poly, corners)| (corners, self.polys[poly as usize].owner))
            .collect();
        clause.both_sides(end, &mut shown);
        for (corners, other) in shown {
            out.push(Self::violation(layer, end, q, corners, (owner, other)));
        }
    }

    /// The clauses about the triggering line end: whether the rule judges it at all.
    fn applies(&self, layer: u16, end: &End, r: &EolKeepOut) -> bool {
        let c = &r.clauses;
        if let Some(cut) = c.within_cut
            && !self.cut_near(layer, end, i64::from(cut.within), cut.side)
        {
            return false;
        }
        if c.line_end == Some(KeepOutLineEnd::Gap) && self.line_end_gap(layer, end) {
            return false;
        }
        c.except_eol_spacing.is_none_or(|s| {
            self.front(layer, end.poly, &end.edge, i64::from(s))
                .is_some()
        })
    }

    /// Whether the corner `at` of polygon `poly` in the window `q` of line end `end` is excepted.
    fn excepted(
        &self,
        layer: u16,
        end: &End,
        q: Rect,
        r: &EolKeepOut,
        poly: u32,
        at: Point,
    ) -> bool {
        let c = &r.clauses;
        let asks = c.except_from.is_some()
            || c.other_eol.is_some()
            || c.except_same_side.is_some()
            || c.except_no_opposite_side.is_some()
            || c.line_end.is_some()
            || r.except_within.is_some();
        if !asks {
            return false;
        }
        let point = Rect { lo: at, hi: at };
        let wires: Vec<Rect> = self
            .maxrects(layer, point)
            .into_iter()
            .filter(|m| {
                m.0 == poly
                    && m.2.rect.lo.x <= at.x
                    && at.x <= m.2.rect.hi.x
                    && m.2.rect.lo.y <= at.y
                    && at.y <= m.2.rect.hi.y
            })
            .map(|m| m.2.rect)
            .collect();
        if wires.is_empty() {
            return false;
        }
        let seen: Vec<_> = wires.iter().map(|&w| seen(end.edge.dir, w)).collect();
        if let Some((a, b)) = Self::bands(end, q, r)
            && wires.iter().all(|&w| overlaps(a, w) || overlaps(b, w))
        {
            return true;
        }
        let beyond = match c.except_from {
            Some(KeepOutEdge::Front) => seen.iter().all(|w| w.n.1 > end.n + i64::from(r.forward)),
            Some(KeepOutEdge::Back) => seen.iter().all(|w| w.n.0 < end.n - i64::from(r.backward)),
            None => false,
        };
        if beyond {
            return true;
        }
        // The line ends of the neighbour that have this corner.
        let ends: Vec<End> = self
            .edges_in(layer, point)
            .into_iter()
            .filter(|x| x.0 == poly)
            .map(|x| self.polys[x.0 as usize].geom.loops[x.1 as usize][x.2 as usize])
            .filter(|x| x.convex_a && x.convex_b && (x.a == at || x.b == at))
            .map(|x| End::new(poly, x))
            .collect();
        self.excepted_by_line_ends(layer, end, r, poly, &ends)
            || self.excepted_by_side_metal(layer, end, r, poly, &seen)
    }

    /// The exceptions about the line ends `ends` of the neighbour `poly` at a corner: `OTHEREOL`,
    /// `EXCEPTLINEENDSPACING` and `EXCEPTLINEENDGAP`.
    fn excepted_by_line_ends(
        &self,
        layer: u16,
        end: &End,
        r: &EolKeepOut,
        poly: u32,
        ends: &[End],
    ) -> bool {
        let c = &r.clauses;
        if let Some(other) = &c.other_eol {
            let (min, max) = other.widths.unwrap_or((0, r.eol_width));
            let is_eol = ends.iter().any(|x| {
                x.edge.len() >= i64::from(min)
                    && x.edge.len() < i64::from(max)
                    && c.within_cut
                        .is_none_or(|cut| self.cut_near(layer, x, i64::from(cut.within), cut.side))
            });
            if !is_eol {
                return true;
            }
        }
        match c.line_end {
            Some(KeepOutLineEnd::Gap) => ends.iter().any(|x| self.line_end_gap(layer, x)),
            Some(KeepOutLineEnd::Spacing(s)) => ends
                .iter()
                .filter(|x| x.edge.len() < i64::from(r.eol_width))
                .any(|x| {
                    self.front(layer, poly, &x.edge, i64::from(s))
                        .is_some_and(|f| {
                            f.gap == i64::from(s) && f.polys.iter().any(|p| p.0 != end.poly)
                        })
                }),
            None => false,
        }
    }

    /// `EXCEPTSAMESIDEMETAL` and `EXCEPTNOOPPSIDEMETAL` for the neighbour `poly` whose wires,
    /// seen from the line end, are `seen`.
    fn excepted_by_side_metal(
        &self,
        layer: u16,
        end: &End,
        r: &EolKeepOut,
        poly: u32,
        seen: &[Seen],
    ) -> bool {
        let c = &r.clauses;
        // The side of the neighbour: `true` is beyond the upper end of the edge.
        let side = if seen.iter().all(|w| w.t.0 >= end.t.1) {
            true
        } else if seen.iter().all(|w| w.t.1 <= end.t.0) {
            false
        } else {
            return false;
        };
        let beside = |upper: bool, (back, out, front): (Dbu, Dbu, Dbu)| {
            let out = i64::from(out);
            let n = (-i64::from(back), i64::from(front));
            let t = if upper {
                (end.t.1, end.t.1 + out)
            } else {
                (end.t.0 - out, end.t.0)
            };
            (n.0 < n.1 && out > 0).then(|| end.window(n, t))
        };
        let holds = |w: Rect, not: &[u32]| {
            self.maxrects(layer, w)
                .iter()
                .any(|m| !not.contains(&m.0) && overlaps(m.2.rect, w))
        };
        if let Some(v) = c.except_same_side
            && beside(side, v).is_some_and(|w| holds(w, &[poly, end.poly]))
        {
            return true;
        }
        c.except_no_opposite_side
            .is_some_and(|v| !beside(!side, v).is_some_and(|w| holds(w, &[])))
    }

    /// `EOLWITHINCUT`: a cut of a layer beside `layer`, of the metal of the line end, no farther
    /// than `within` behind it.
    fn cut_near(&self, layer: u16, end: &End, within: i64, side: Option<EnclosureSide>) -> bool {
        let [below, above] = self.tech.layers[layer as usize].cuts_beside;
        let cuts = [
            below.filter(|_| side != Some(EnclosureSide::Above)),
            above.filter(|_| side != Some(EnclosureSide::Below)),
        ];
        let q = end.window((-within, 0), end.t);
        cuts.into_iter()
            .flatten()
            .filter_map(|x| u16::try_from(x).ok())
            .any(|cl| {
                self.maxrects(cl, grow(q, 1)).into_iter().any(|(p, _, m)| {
                    let c = seen(end.edge.dir, m.rect);
                    c.n.1 >= end.n - within
                        && c.n.0 < end.n
                        && c.t.0 < end.t.1
                        && c.t.1 > end.t.0
                        && self
                            .polys_of_cut(layer, cl, m.rect, self.polys[p as usize].owner)
                            .contains(&end.poly)
                })
            })
    }

    /// The line ends of other polygons that face `end` at the same position across, up to the
    /// gap `reach` and with nothing between: (polygon, edge, gap).
    fn aligned(&self, layer: u16, end: &End, reach: i64) -> Vec<(u32, Edge, i64)> {
        let Some(front) = self.front(layer, end.poly, &end.edge, reach) else {
            return Vec::new();
        };
        let q = end.window((front.gap, front.gap), end.t);
        let mut out: Vec<(u32, Edge, i64)> = self
            .edges_in(layer, q)
            .into_iter()
            .filter(|x| x.0 != end.poly)
            .filter_map(|x| {
                let f = self.polys[x.0 as usize].geom.loops[x.1 as usize][x.2 as usize];
                if !(f.convex_a && f.convex_b && faces(end.edge.dir, f.dir)) {
                    return None;
                }
                let (a, b) = f.ends();
                let s = seen(end.edge.dir, Rect { lo: a, hi: b });
                (s.t == end.t && s.n.0 - end.n == front.gap).then_some((x.0, f, front.gap))
            })
            .collect();
        out.sort_unstable_by_key(|x| (x.0, x.1.a.x, x.1.a.y));
        out.dedup_by_key(|x| (x.0, x.1.a));
        out
    }

    /// Whether `end` meets a `LEF58_LINEENDGAP` condition of the layer.
    fn line_end_gap(&self, layer: u16, end: &End) -> bool {
        let t: &LayerTech = &self.tech.layers[layer as usize];
        // `MASK n`: both line ends are of that mask.
        let of_mask = |poly: u32, e: &Edge, n: Option<u32>| {
            n.is_none_or(|n| {
                let owner = self.polys[poly as usize].owner;
                self.masks_at(layer, owner, sliver(e)) & number_bit(n) != 0
            })
        };
        t.line_end_gaps.iter().any(|g| {
            end.edge.len() < i64::from(g.width)
                && of_mask(end.poly, &end.edge, g.mask)
                && self
                    .aligned(layer, end, i64::from(g.gap))
                    .iter()
                    .any(|x| x.2 == i64::from(g.gap) && of_mask(x.0, &x.1, g.mask))
        })
    }
}
