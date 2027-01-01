//! The enclosure of a cut at a line end of the routing metal, `LEF58_ENCLOSUREWITHEOL`
//! (LEF/DEF 5.8, Layer (Routing)).
//!
//! A line end is an edge of a polygon between two convex corners, shorter than the `eolWidth`
//! of the rule. A cut on the layer below or above that the metal of its net holds, with the line
//! end beyond it, needs the enclosure of the rule from the cut to that edge. The line end
//! spacing is the gap to the nearest metal in front of the edge (its projection overlaps the
//! edge):
//! - `ENCLOSURE e EXCEPTLINEENDSPACING s`: `e`, unless the gap is exactly `s`.
//! - `ENCLOSURESPACING s e ...`: the `e` of the largest `s` below the gap, none when the gap is
//!   not above any `s`. With no metal in front the gap is larger than every `s`.
//! - `CUTWITHIN w`: only when another cut on the layer below or above touches the same metal
//!   and is closer than `w`, edge to edge.
//! - `EXCEPTNOCUTINOTHERMETALLENGTH d n`: not when the metal in front is nearer than `d`, at
//!   least `n` long in the direction of the line end, and carries no cut (of the class and the
//!   side of the rule) closer than `d` to the cut.
//!
//! A rule with `MASK` is for a line end of that mask; where the masks are not read it holds for
//! all metal. Every rule is a condition of its own.

use sc_core::geom::{Dbu, Point, Rect};
use sc_core::mask::Mask;
use sc_db::library::{EnclosureSide, EolEnclosure, EolEnclosureNeed, LayerKind};

use crate::check::{axis, grow, overlaps, owns};
use crate::engine::Engine;
use crate::lef58::sliver;
use crate::poly::{Dir, Edge};
use crate::rules::{Axis, Tech};
use crate::shape::{Owner, number_bit};
use crate::violation::{Measure, Rule, Violation};

/// The largest enclosure a rule can ask.
fn most(r: &EolEnclosure) -> i64 {
    match &r.need {
        EolEnclosureNeed::ExceptSpacing { enclosure, .. } => i64::from(*enclosure),
        EolEnclosureNeed::Spacings(v) => v.iter().map(|p| i64::from(p.1)).max().unwrap_or(0),
    }
}

/// The gap up to which the metal in front of a line end decides about a rule.
fn look(r: &EolEnclosure) -> i64 {
    let need = match &r.need {
        EolEnclosureNeed::ExceptSpacing { spacing, .. } => i64::from(*spacing),
        EolEnclosureNeed::Spacings(v) => v.iter().map(|p| i64::from(p.0)).max().unwrap_or(0),
    };
    need.max(r.except_no_cut.map_or(0, |x| i64::from(x.0)))
}

/// The enclosure a rule asks at the line end spacing `gap` (`None`: nothing in front).
fn asked(r: &EolEnclosure, gap: Option<i64>) -> i64 {
    match &r.need {
        EolEnclosureNeed::ExceptSpacing { enclosure, spacing } => {
            if gap == Some(i64::from(*spacing)) {
                0
            } else {
                i64::from(*enclosure)
            }
        }
        EolEnclosureNeed::Spacings(v) => v
            .iter()
            .filter(|p| gap.is_none_or(|g| g > i64::from(p.0)))
            .max_by_key(|p| (p.0, p.1))
            .map_or(0, |p| i64::from(p.1)),
    }
}

/// How far from the lower left corner of a cut a shape can lie that decides about a rule of
/// `rules`, with cuts up to `cut` long.
pub(crate) fn reach(rules: &[EolEnclosure], cut: i64) -> i64 {
    rules
        .iter()
        .map(|r| {
            let end = most(r)
                .saturating_add(i64::from(r.eol_width))
                .saturating_add(look(r));
            let other = r
                .cut_within
                .map_or(0, i64::from)
                .max(r.except_no_cut.map_or(0, |x| i64::from(x.0)));
            end.max(other.saturating_add(cut)).saturating_add(cut)
        })
        .max()
        .unwrap_or(0)
}

/// A rectangle seen from a line end: `n` along the outward normal of the edge, `t` along it.
#[derive(Clone, Copy)]
pub(crate) struct Seen {
    pub(crate) n: (i64, i64),
    pub(crate) t: (i64, i64),
}

pub(crate) fn seen(dir: Dir, r: Rect) -> Seen {
    let x = (i64::from(r.lo.x), i64::from(r.hi.x));
    let y = (i64::from(r.lo.y), i64::from(r.hi.y));
    let back = |v: (i64, i64)| (-v.1, -v.0);
    // The polygon lies to the left of its boundary.
    match dir {
        Dir::N => Seen { n: x, t: y },
        Dir::S => Seen { n: back(x), t: y },
        Dir::W => Seen { n: y, t: x },
        Dir::E => Seen { n: back(y), t: x },
    }
}

/// The rectangle of the points at `n` (outward) and `t` (along) of a line end.
pub(crate) fn unseen(dir: Dir, n: (i64, i64), t: (i64, i64)) -> Rect {
    let c = |v: i64| i32::try_from(v.clamp(i64::from(i32::MIN), i64::from(i32::MAX))).unwrap_or(0);
    let (x, y) = match dir {
        Dir::N => (n, t),
        Dir::S => ((-n.1, -n.0), t),
        Dir::W => (t, n),
        Dir::E => (t, (-n.1, -n.0)),
    };
    Rect {
        lo: Point {
            x: c(x.0),
            y: c(y.0),
        },
        hi: Point {
            x: c(x.1),
            y: c(y.1),
        },
    }
}

/// The square of the distance between two rectangles.
fn apart2(a: Rect, b: Rect) -> i64 {
    let (dx, _) = axis(a.lo.x, a.hi.x, b.lo.x, b.hi.x);
    let (dy, _) = axis(a.lo.y, a.hi.y, b.lo.y, b.hi.y);
    dx.saturating_mul(dx).saturating_add(dy.saturating_mul(dy))
}

/// The metal in front of a line end at the smallest gap: the gap and per polygon the longest
/// extent of its rectangles there.
pub(crate) struct Front {
    pub(crate) gap: i64,
    /// Per polygon at the gap, the longest extent of its rectangles there.
    pub(crate) polys: Vec<(u32, i64)>,
}

/// A cut under check: its layer, its rectangle and the polygons of the routing layer it is part
/// of.
struct Cut {
    layer: u16,
    rect: Rect,
    polys: Vec<u32>,
}

impl Tech {
    /// True when a layer of the technology has a line end enclosure rule.
    #[must_use]
    pub fn has_line_end_enclosure(&self) -> bool {
        self.layers.iter().any(|t| !t.eol_enclosure.is_empty())
    }

    /// The rules of routing layer `metal` for the cut `cut` of cut layer `cut_layer`: those of
    /// its cut class and its side.
    fn line_end_rules(
        &self,
        metal: usize,
        cut_layer: usize,
        cut: Rect,
    ) -> impl Iterator<Item = &EolEnclosure> {
        let side = if cut_layer > metal {
            EnclosureSide::Above
        } else {
            EnclosureSide::Below
        };
        let class = self
            .layers
            .get(cut_layer)
            .and_then(|t| {
                self.cut_class(cut_layer, cut)
                    .map(|k| &t.cut_classes[k as usize])
            })
            .map(|c| c.name.as_str());
        self.layers
            .get(metal)
            .map_or(&[][..], |t| t.eol_enclosure.as_slice())
            .iter()
            .filter(move |r| {
                r.side.is_none_or(|s| s == side)
                    && r.cut_class.as_deref().is_none_or(|n| Some(n) == class)
            })
    }

    /// The metal `have` of routing layer `metal` about the cut `cut` of cut layer `cut_layer`,
    /// made longer along `along` until the line end enclosure rules hold for it with nothing in
    /// front: past the cut by the enclosure where its end is a line end, and as long as the
    /// `eolWidth` where its sides would be line ends too near the cut. `near(w)` says whether
    /// the net has another cut on the metal closer than `w` (`CUTWITHIN`). Returns `have` when
    /// no rule asks for more. The router asks this, so it does not read the rules.
    #[must_use]
    pub fn line_end_metal(
        &self,
        metal: usize,
        cut_layer: usize,
        cut: Rect,
        have: Rect,
        along: Axis,
        near: &dyn Fn(Dbu) -> bool,
    ) -> Rect {
        self.line_end_metal_of(metal, cut_layer, cut, have, along, near, None)
    }

    /// [`Tech::line_end_metal`] for metal of the mask `mask`: on a layer whose masks are read
    /// and with a known mask, a `MASK n` rule counts only for mask `n`, as in the check.
    #[must_use]
    #[allow(
        clippy::too_many_arguments,
        reason = "what line_end_metal takes and the mask"
    )]
    pub fn line_end_metal_of(
        &self,
        metal: usize,
        cut_layer: usize,
        cut: Rect,
        have: Rect,
        along: Axis,
        near: &dyn Fn(Dbu) -> bool,
        mask: Mask,
    ) -> Rect {
        if self
            .layers
            .get(metal)
            .is_none_or(|t| t.eol_enclosure.is_empty())
        {
            return have;
        }
        let flip = |r: Rect| match along {
            Axis::X => r,
            Axis::Y => Rect {
                lo: Point {
                    x: r.lo.y,
                    y: r.lo.x,
                },
                hi: Point {
                    x: r.hi.y,
                    y: r.hi.x,
                },
            },
        };
        let (c, h) = (flip(cut), flip(have));
        let across = i64::from(h.hi.y) - i64::from(h.lo.y);
        let beside = i64::from(c.lo.y - h.lo.y).min(i64::from(h.hi.y - c.hi.y));
        let (mut lo, mut hi) = (i64::from(h.lo.x), i64::from(h.hi.x));
        let mut length = 0;
        let masked = self.masks_of(metal) > 1;
        for r in self.line_end_rules(metal, cut_layer, cut) {
            if masked
                && let (Some(n), Some(m)) = (r.mask, mask)
                && u32::from(m.get()) != n
            {
                continue;
            }
            if r.cut_within.is_some_and(|w| !near(w)) {
                continue;
            }
            let (e, w) = (most(r), i64::from(r.eol_width));
            if e <= 0 {
                continue;
            }
            if across < w {
                lo = lo.min(i64::from(c.lo.x) - e);
                hi = hi.max(i64::from(c.hi.x) + e);
            }
            if beside < e {
                length = length.max(w);
            }
        }
        // Half on each side, rounded out to the manufacturing grid.
        let grid = i64::from(self.grid.max(1));
        let short = (length - (hi - lo)).max(0);
        lo -= short / 2;
        hi += short - short / 2;
        if lo < i64::from(h.lo.x) {
            lo = lo.div_euclid(grid) * grid;
        }
        if hi > i64::from(h.hi.x) {
            hi = -(-hi).div_euclid(grid) * grid;
        }
        let v = |x: i64| i32::try_from(x).unwrap_or(0);
        flip(Rect {
            lo: Point {
                x: v(lo),
                y: h.lo.y,
            },
            hi: Point {
                x: v(hi),
                y: h.hi.y,
            },
        })
    }
}

impl Engine {
    /// The line end enclosures of routing layer `layer` for the cuts whose lower left corner
    /// lies in `region`.
    pub(crate) fn line_end_enclosure(&self, layer: u16, region: Rect, out: &mut Vec<Violation>) {
        for nb in self.tech.layers[layer as usize]
            .cuts_beside
            .iter()
            .flatten()
        {
            let Ok(cl) = u16::try_from(*nb) else { continue };
            let mut cuts: Vec<(Rect, Owner, bool)> = Vec::new();
            self.for_maxrects(cl, grow(region, 1), |p, _, piece| {
                if owns(region, piece.rect.lo) {
                    cuts.push((piece.rect, self.polys[p as usize].owner, piece.fixed));
                }
            });
            for (rect, owner, fixed) in cuts {
                self.cut_at_line_end(layer, (cl, rect), owner, fixed, out);
            }
        }
    }

    /// The polygons of routing layer `layer` that the cut `rect` of owner `owner` on cut layer
    /// `cl` lands on.
    pub(crate) fn polys_of_cut(&self, layer: u16, cl: u16, rect: Rect, owner: Owner) -> Vec<u32> {
        let net = self.cut_net(cl as usize, rect, owner);
        let mut polys = Vec::new();
        self.for_maxrects(layer, rect, |p, _, piece| {
            let o = self.polys[p as usize].owner;
            if (o == owner || Some(o) == net) && overlaps(piece.rect, rect) {
                polys.push(p);
            }
        });
        polys.sort_unstable();
        polys.dedup();
        polys
    }

    fn cut_at_line_end(
        &self,
        layer: u16,
        (cl, rect): (u16, Rect),
        owner: Owner,
        cut_fixed: bool,
        out: &mut Vec<Violation>,
    ) {
        let l = layer as usize;
        let rules: Vec<&EolEnclosure> = self.tech.line_end_rules(l, cl as usize, rect).collect();
        let Some(largest) = rules.iter().map(|r| most(r)).max() else {
            return;
        };
        let cut = Cut {
            layer: cl,
            rect,
            polys: self.polys_of_cut(layer, cl, rect, owner),
        };
        if cut.polys.is_empty() {
            return;
        }
        let mut edges = Vec::new();
        self.for_edges(layer, grow(rect, largest + 1), |p, li, k| {
            if cut.polys.binary_search(&p).is_ok() {
                edges.push((p, li, k));
            }
        });
        edges.sort_unstable();
        edges.dedup();
        // The largest enclosure that is asked and not there, with the enclosure found.
        let mut worst: Option<(i64, i64)> = None;
        for (p, li, k) in edges {
            let e = self.polys[p as usize].geom.loops[li as usize][k as usize];
            if !(e.convex_a && e.convex_b) || (cut_fixed && e.fixed) {
                continue;
            }
            let Some(found) = self.overhang_at(layer, p, &e, rect) else {
                continue;
            };
            for r in &rules {
                if e.len() >= i64::from(r.eol_width) || found >= most(r) {
                    continue;
                }
                // `MASK n`: the metal that ends here is of that mask.
                if let Some(n) = r.mask
                    && self.tech.layers[l].masks > 1
                    && self.masks_at(layer, self.polys[p as usize].owner, sliver(&e))
                        & number_bit(n)
                        == 0
                {
                    continue;
                }
                let front = self.front(layer, p, &e, look(r));
                let need = asked(r, front.as_ref().map(|f| f.gap));
                if found >= need
                    || r.cut_within
                        .is_some_and(|w| !self.other_cut_within(layer, &cut, i64::from(w)))
                    || self.no_cut_in_other(layer, &cut, r, front.as_ref())
                {
                    continue;
                }
                if worst.is_none_or(|w| need > w.0 || (need == w.0 && found < w.1)) {
                    worst = Some((need, found));
                }
            }
        }
        if let Some((required, value)) = worst {
            out.push(Violation {
                layer,
                rect,
                rule: Rule::LineEndEnclosure,
                owners: [Some(owner), None],
                measure: Some(Measure::Spacing { required, value }),
            });
        }
    }

    /// The distance from the cut to the edge `e` of polygon `p`, when the edge ends the metal
    /// beyond the cut: a rectangle of the polygon holds a part of the cut and has a side on the
    /// edge. Negative when the cut sticks out.
    fn overhang_at(&self, layer: u16, p: u32, e: &Edge, cut: Rect) -> Option<i64> {
        let (a, b) = e.ends();
        let line = Rect { lo: a, hi: b };
        let (edge, c) = (seen(e.dir, line), seen(e.dir, cut));
        if c.t.0 >= edge.t.1 || c.t.1 <= edge.t.0 || c.n.0 >= edge.n.0 {
            return None;
        }
        let mut ends = false;
        self.for_maxrects(layer, cut, |q, _, m| {
            let r = seen(e.dir, m.rect);
            ends |= q == p
                && overlaps(m.rect, cut)
                && r.n.1 == edge.n.0
                && r.t.0 < edge.t.1
                && r.t.1 > edge.t.0;
        });
        ends.then_some(edge.n.0 - c.n.1)
    }

    /// The metal in front of the edge `e` of polygon `p`, up to the gap `reach`.
    pub(crate) fn front(&self, layer: u16, p: u32, e: &Edge, reach: i64) -> Option<Front> {
        let (a, b) = e.ends();
        let edge = seen(e.dir, Rect { lo: a, hi: b });
        let q = unseen(e.dir, (edge.n.0, edge.n.0 + reach), edge.t);
        let mut found: Option<Front> = None;
        self.for_maxrects(layer, q, |other, _, m| {
            let r = seen(e.dir, m.rect);
            if matches!(self.polys[other as usize].owner, Owner::Blockage(_))
                || r.t.0 >= edge.t.1
                || r.t.1 <= edge.t.0
                || r.n.1 <= edge.n.0
                || (other == p && r.n.0 <= edge.n.0)
            {
                return;
            }
            let gap = (r.n.0 - edge.n.0).max(0);
            if gap > reach || found.as_ref().is_some_and(|f| f.gap < gap) {
                return;
            }
            let length = r.n.1 - r.n.0;
            match &mut found {
                Some(f) if f.gap == gap => match f.polys.iter_mut().find(|x| x.0 == other) {
                    Some(x) => x.1 = x.1.max(length),
                    None => f.polys.push((other, length)),
                },
                _ => {
                    found = Some(Front {
                        gap,
                        polys: vec![(other, length)],
                    });
                }
            }
        });
        found
    }

    /// The cuts on the layers `layers` closer than `d` to `cut`, without `cut` itself, that
    /// overlap metal of one of the polygons `polys` of routing layer `metal`.
    fn cuts_near(
        &self,
        metal: u16,
        cut: &Cut,
        d: i64,
        layers: impl Iterator<Item = usize>,
        polys: &[u32],
    ) -> Vec<(u16, Rect)> {
        let mut out = Vec::new();
        for cl in layers.filter_map(|x| u16::try_from(x).ok()) {
            let mut near = Vec::new();
            self.for_maxrects(cl, grow(cut.rect, d), |p, _, m| {
                near.push((m.rect, self.polys[p as usize].owner));
            });
            for (r, owner) in near {
                if (cl == cut.layer && r == cut.rect) || apart2(r, cut.rect) >= d.saturating_mul(d)
                {
                    continue;
                }
                let on = self.polys_of_cut(metal, cl, r, owner);
                if on.iter().any(|p| polys.contains(p)) {
                    out.push((cl, r));
                }
            }
        }
        out
    }

    /// `CUTWITHIN w`: another cut on a layer beside the metal of the cut is closer than `w`.
    fn other_cut_within(&self, metal: u16, cut: &Cut, w: i64) -> bool {
        let layers = self.tech.layers[metal as usize].cuts_beside;
        !self
            .cuts_near(metal, cut, w, layers.into_iter().flatten(), &cut.polys)
            .is_empty()
    }

    /// `EXCEPTNOCUTINOTHERMETALLENGTH`: the metal in front is long and has no cut near.
    fn no_cut_in_other(
        &self,
        metal: u16,
        cut: &Cut,
        r: &EolEnclosure,
        front: Option<&Front>,
    ) -> bool {
        let (Some((d, length)), Some(front)) = (r.except_no_cut, front) else {
            return false;
        };
        let d = i64::from(d);
        if front.gap >= d {
            return false;
        }
        let [below, above] = self.tech.layers[metal as usize].cuts_beside;
        let layers = [
            below.filter(|_| r.side != Some(EnclosureSide::Above)),
            above.filter(|_| r.side != Some(EnclosureSide::Below)),
        ];
        front.polys.iter().all(|&(p, long)| {
            long >= i64::from(length)
                && self
                    .cuts_near(metal, cut, d, layers.into_iter().flatten(), &[p])
                    .iter()
                    .all(|&(cl, rect)| {
                        r.cut_class.as_deref().is_some_and(|n| {
                            self.tech.cut_class(cl as usize, rect).is_none_or(|k| {
                                self.tech.layers[cl as usize].cut_classes[k as usize].name != n
                            })
                        })
                    })
        })
    }
}

/// The cut layers below and above each routing layer: the nearest cut layer before the next
/// routing layer of each side.
pub(crate) fn cuts_beside(kinds: &[LayerKind], l: usize) -> [Option<usize>; 2] {
    let find = |mut it: Box<dyn Iterator<Item = usize> + '_>| {
        it.find(|&i| matches!(kinds[i], LayerKind::Routing | LayerKind::Cut))
            .filter(|&i| kinds[i] == LayerKind::Cut)
    };
    [
        find(Box::new((0..l).rev())),
        find(Box::new(l + 1..kinds.len())),
    ]
}
