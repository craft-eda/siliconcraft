//! The adjacent cut rules: `SPACING cutSpacing ... ADJACENTCUTS {2|3|4} WITHIN cutWithin` of a
//! cut layer, the classic statement and the `LEF58_SPACING` property (LEF/DEF 5.8 of November
//! 2024, Layer (Cut)). One query for the checker and the router: `Tech::adjacent_qualifies`
//! (the cut has enough adjacent cuts) and `Tech::adjacent_too_close` (the spacing it then
//! asks of another cut).
//!
//! The readings of the text, each in one place:
//! - Adjacent (`Tech::adjacent_neighbour`): "A cut is considered adjacent if it is within
//!   distance of another cut in any direction (including a 45-degree angle)", and the statement
//!   applies when the cut has that many cuts "less than cutWithin distance" away: the Euclidean
//!   distance, edge to edge or centre to centre with `CENTERTOCENTER`, strictly below. Cuts of
//!   one net and of two count alike.
//! - The spacing (`Tech::adjacent_too_close`): "A cut that is within .25 um of three other
//!   cuts requires spacing that is greater than or equal to 0.22 um": the cut with enough
//!   adjacent cuts asks `cutSpacing` of every other cut of the rule, adjacent or not. The other
//!   cut needs no adjacent cuts of its own.
//! - `EXCEPTSAMEPGNET` (`Tech::adjacent_candidate`): "the ADJACENTCUTS rule does not apply
//!   between cuts, if they are on the same net, and are on a power or ground net": such a cut is
//!   neither counted nor asked.
//! - `SAMENET` of the classic statement ("the cutSpacing value only applies to same-net cuts"):
//!   only cuts of the net are counted and asked.
//! - `CUTCLASS` (`Tech::adjacent_candidate`): the cut is of the class, and so are the counted
//!   and asked cuts unless `TO ALL` ("applies between cuts of className to cuts of any cut
//!   classes").
//! - `EXCEPTSAMEMETAL` (`Tech::adjacent_candidate`, `Tech::adjacent_qualifies`): "multiple
//!   neighbor cuts sharing the same metal ... would count only as one individual neighbor cut,
//!   and each of the same-metal cuts is considered separately for the adjacent rule as if the
//!   remaining same-metal cuts did not exist": a cut that shares metal with the checked cut is
//!   neither counted nor asked, and the others count once for each metal. The metal is that of
//!   the side of the clause, or of either side without one.
//! - `ENCLOSURE` (`Tech::adjacent_short`): "applies only if the checking cut has enclosure
//!   less than enclosure on any one side in the preferred routing direction on the above and
//!   below metal layers": one short side of either metal is enough, along the preferred
//!   direction of that metal. The overhang is the one of `LEF58_ENCLOSURE` (the farthest the
//!   metal of the net that holds the cut reaches past the edge). `ANYCUT` asks the checked cut
//!   and the counted ones.
//! - `METALWIDTH` (`Tech::adjacent_short`): "a wire containing a cut on which the enclosure
//!   condition is applied has a width less than or equal to maxWidth": the width of the widest
//!   metal that holds the cut on the side that is short.
//! - `METALMASK n` ("applies only if the wire containing the cut on which the enclosure
//!   condition is applied belongs to metalMaskNum"): a side is short only when its metal is
//!   known to be of mask `n`. Where the masks of that layer are not read, it holds for every
//!   mask (`DRC0109`).
//! - `PRL` (`Tech::adjacent_beside`): "If cuts have PRL greater than prl in one direction and
//!   fulfill the WITHIN condition in the other direction ... The applied cutSpacing is also
//!   measured in the other direction", and "perfectly aligned neighbor cuts in both directions
//!   or in the given HORIZONTAL or VERTICAL direction are excluded": the run length along a
//!   direction is strictly above `prl` and the gap across it below the distance. A cut in line
//!   with the checked cut in one of the directions looked at (`HORIZONTAL`: in its row, the
//!   centres at one y) is neither counted nor asked.

use std::collections::BTreeSet;

use craft_core::geom::{Dbu, Rect};
use craft_db::library::{AdjacentCuts, EnclosureSide};

use crate::check::axis;
use crate::rules::{CutRule, NO_METAL, Overhang, Tech};
use crate::shape::{Masks, number_bit};

/// An adjacent cut rule of a cut layer.
#[derive(Clone, Debug, PartialEq)]
pub struct AdjacentRule {
    /// The rule.
    pub rule: AdjacentCuts,
    /// `SAMENET` of the classic statement.
    pub same_net: bool,
}

/// What the adjacent cut query asks about a set of cuts, by their index.
pub trait CutFacts {
    /// True when the two cuts are of one net.
    fn one_net(&self, i: usize, j: usize) -> bool;
    /// True when the two cuts are of one net and it is a power or ground net.
    fn one_supply_net(&self, i: usize, j: usize) -> bool;
    /// True when one metal shape of the routing layer on `side` holds parts of both cuts.
    fn share_metal(&self, side: EnclosureSide, i: usize, j: usize) -> bool;
    /// The metal of cut `i` on the routing layer on `side`: how far it reaches past each edge
    /// and the width of the widest shape that holds the cut, `None` without one.
    fn metal(&self, side: EnclosureSide, i: usize) -> (Overhang, Option<i64>);
    /// The known masks of the metal of cut `i` on the routing layer on `side`.
    fn metal_masks(&self, side: EnclosureSide, i: usize) -> Masks;
}

impl Tech {
    /// The adjacent cut rules of cut layer `l`.
    #[must_use]
    pub fn adjacent_rules(&self, l: usize) -> &[AdjacentRule] {
        self.layers.get(l).map_or(&[], |t| t.adjacent.as_slice())
    }

    /// True when a cut `a` of layer `l` with its adjacent cuts asks the spacing of the rule of
    /// a cut `b` of another net, which shares no metal with it: the test of the marks of a via
    /// site.
    #[must_use]
    pub fn adjacent_keeps_off(&self, l: usize, rule: &AdjacentRule, a: Rect, b: Rect) -> bool {
        !rule.same_net
            && Self::adjacent_class(rule, self.cut_class(l, a), self.cut_class(l, b))
            && self.adjacent_too_close(rule, a, b)
    }

    /// True when a rule reads which nets are power or ground ([`Tech::supply_nets`]).
    #[must_use]
    pub fn wants_supply_nets(&self) -> bool {
        self.layers
            .iter()
            .any(|t| t.adjacent.iter().any(|r| r.rule.except_same_pg))
    }

    /// The distance from a cut of layer `l` within which lie the cuts that decide about it: its
    /// adjacent cuts and the cuts it asks a spacing of. 0 without rules.
    #[must_use]
    pub fn adjacent_reach(&self, l: usize) -> Dbu {
        self.layers.get(l).map_or(0, |t| t.adjacent_reach)
    }

    /// True when cuts of class `b` are cuts of the rule for a cut of class `a`.
    fn adjacent_class(rule: &AdjacentRule, a: Option<u32>, b: Option<u32>) -> bool {
        rule.rule
            .cut_class
            .is_none_or(|k| a == Some(k) && (rule.rule.to_all || b == Some(k)))
    }

    /// True when cut `b` is one that the rule counts or asks for cut `a`.
    pub fn adjacent_candidate(
        &self,
        l: usize,
        rule: &AdjacentRule,
        cuts: &[Rect],
        a: usize,
        b: usize,
        facts: &impl CutFacts,
    ) -> bool {
        a != b
            && Self::adjacent_class(rule, self.cut_class(l, cuts[a]), self.cut_class(l, cuts[b]))
            && (!rule.same_net || facts.one_net(a, b))
            && !(rule.rule.except_same_pg && facts.one_supply_net(a, b))
            && !rule
                .rule
                .enclosure
                .is_some_and(|e| e.except_same_metal && Self::shares(e.side, a, b, facts))
    }

    /// True when the two cuts share the metal of `side`, or of either side without one.
    fn shares(side: Option<EnclosureSide>, a: usize, b: usize, facts: &impl CutFacts) -> bool {
        [EnclosureSide::Below, EnclosureSide::Above]
            .into_iter()
            .filter(|&s| side.is_none_or(|x| x == s))
            .any(|s| facts.share_metal(s, a, b))
    }

    /// The test of `PRL`: a direction looked at has a run length above `prl` and the gap across
    /// it closer than `distance`, and the cuts are in line in none of the directions looked at.
    fn adjacent_beside(
        a: Rect,
        b: Rect,
        prl: i64,
        horizontal: Option<bool>,
        distance: Dbu,
    ) -> bool {
        let (gx, px) = axis(a.lo.x, a.hi.x, b.lo.x, b.hi.x);
        let (gy, py) = axis(a.lo.y, a.hi.y, b.lo.y, b.hi.y);
        let one_centre = |lo0: Dbu, hi0: Dbu, lo1: Dbu, hi1: Dbu| {
            i64::from(lo0) + i64::from(hi0) == i64::from(lo1) + i64::from(hi1)
        };
        // Along x: the run length, the gap across, in one row. The same along y, in one column.
        let along = [
            (true, px, gy, one_centre(a.lo.y, a.hi.y, b.lo.y, b.hi.y)),
            (false, py, gx, one_centre(a.lo.x, a.hi.x, b.lo.x, b.hi.x)),
        ];
        let looked = || along.iter().filter(|d| horizontal.is_none_or(|h| h == d.0));
        !looked().any(|d| d.3) && looked().any(|d| d.1 > prl && d.2 < i64::from(distance))
    }

    /// True when `b` is closer to `a` than `distance` in the measure of the rule.
    fn adjacent_near(rule: &AdjacentRule, a: Rect, b: Rect, distance: Dbu) -> bool {
        match rule.rule.prl {
            Some(p) => Self::adjacent_beside(a, b, i64::from(p.prl), p.horizontal, distance),
            None => CutRule {
                min: distance,
                center_to_center: rule.rule.center_to_center,
                same_net: false,
            }
            .broken_by(a, b),
        }
    }

    /// True when cut `b` is adjacent to cut `a`.
    fn adjacent_neighbour(rule: &AdjacentRule, a: Rect, b: Rect) -> bool {
        Self::adjacent_near(rule, a, b, rule.rule.within)
    }

    /// True when cut `b`, a candidate of the rule, is closer to cut `a` than a cut with enough
    /// adjacent cuts allows.
    #[must_use]
    pub fn adjacent_too_close(&self, rule: &AdjacentRule, a: Rect, b: Rect) -> bool {
        Self::adjacent_near(rule, a, b, rule.rule.spacing)
    }

    /// True when the metal of cut `i` of layer `l` is short of the enclosure of the rule.
    fn adjacent_short(
        &self,
        l: usize,
        rule: &AdjacentRule,
        i: usize,
        facts: &impl CutFacts,
    ) -> bool {
        let Some(e) = rule.rule.enclosure else {
            return true;
        };
        let (below, above) = self.cut_neighbours(l);
        [(EnclosureSide::Below, below), (EnclosureSide::Above, above)]
            .into_iter()
            .filter(|(s, _)| e.side.is_none_or(|x| x == *s))
            .filter_map(|(s, m)| Some((s, self.layers.get(m?)?)))
            .any(|(s, metal)| {
                // `METALMASK`, on a routing layer whose masks are read.
                if let Some(n) = e.mask
                    && metal.masks > 1
                    && facts.metal_masks(s, i) & number_bit(n) == 0
                {
                    return false;
                }
                let horizontal = metal.horizontal;
                let (over, width) = facts.metal(s, i);
                // Without metal there is no width to be too wide.
                if let (Some(most), Some(w)) = (e.width, width)
                    && w > i64::from(most)
                {
                    return false;
                }
                let ends = if horizontal { [0, 1] } else { [2, 3] };
                ends.iter()
                    .any(|&k| over[k] == NO_METAL || over[k] < i64::from(e.enclosure))
            })
    }

    /// Whether the rule applies to cut `a` of `cuts`, which hold every cut within
    /// `Tech::adjacent_reach` of it: the adjacent cuts when it has enough of them and meets
    /// the enclosure condition, `None` otherwise.
    pub fn adjacent_qualifies(
        &self,
        l: usize,
        rule: &AdjacentRule,
        cuts: &[Rect],
        a: usize,
        facts: &impl CutFacts,
    ) -> Option<Vec<usize>> {
        let counted: Vec<usize> = (0..cuts.len())
            .filter(|&b| {
                self.adjacent_candidate(l, rule, cuts, a, b, facts)
                    && Self::adjacent_neighbour(rule, cuts[a], cuts[b])
            })
            .collect();
        let need = usize::from(rule.rule.cuts);
        let e = rule.rule.enclosure;
        let count = match e.filter(|e| e.except_same_metal) {
            // The cuts that are the first of their metal.
            Some(e) => {
                let mut group: Vec<usize> = (0..counted.len()).collect();
                for i in 0..counted.len() {
                    for j in 0..i {
                        let (from, to) = (group[i], group[j]);
                        if from != to && Self::shares(e.side, counted[i], counted[j], facts) {
                            group
                                .iter_mut()
                                .filter(|g| **g == from)
                                .for_each(|g| *g = to);
                        }
                    }
                }
                group.iter().collect::<BTreeSet<_>>().len()
            }
            None => counted.len(),
        };
        if count < need {
            return None;
        }
        let short = self.adjacent_short(l, rule, a, facts)
            || (e.is_some_and(|e| e.any_cut)
                && counted
                    .iter()
                    .any(|&b| self.adjacent_short(l, rule, b, facts)));
        short.then_some(counted)
    }
}

/// The facts of the cuts of one via with its two pads: one net, not a supply, in one metal.
struct ViaFacts<'a> {
    cuts: &'a [Rect],
    below: Rect,
    above: Rect,
}

impl CutFacts for ViaFacts<'_> {
    fn one_net(&self, _: usize, _: usize) -> bool {
        true
    }

    fn one_supply_net(&self, _: usize, _: usize) -> bool {
        false
    }

    fn share_metal(&self, _: EnclosureSide, _: usize, _: usize) -> bool {
        true
    }

    fn metal_masks(&self, _: EnclosureSide, _: usize) -> Masks {
        0
    }

    fn metal(&self, side: EnclosureSide, i: usize) -> (Overhang, Option<i64>) {
        let (m, c) = match side {
            EnclosureSide::Below => (self.below, self.cuts[i]),
            EnclosureSide::Above => (self.above, self.cuts[i]),
        };
        let over = [
            i64::from(c.lo.x) - i64::from(m.lo.x),
            i64::from(m.hi.x) - i64::from(c.hi.x),
            i64::from(c.lo.y) - i64::from(m.lo.y),
            i64::from(m.hi.y) - i64::from(c.hi.y),
        ];
        (over, Some(m.width().min(m.height())))
    }
}

impl Tech {
    /// True when a via of cut layer `l` with the cuts `cuts` and the pads `below` and `above`
    /// breaks an adjacent cut rule by itself.
    #[must_use]
    pub fn via_breaks_adjacent(&self, l: usize, cuts: &[Rect], below: Rect, above: Rect) -> bool {
        let facts = ViaFacts { cuts, below, above };
        self.adjacent_rules(l).iter().any(|rule| {
            (0..cuts.len()).any(|a| {
                self.adjacent_qualifies(l, rule, cuts, a, &facts).is_some()
                    && (0..cuts.len()).any(|b| {
                        self.adjacent_candidate(l, rule, cuts, a, b, &facts)
                            && self.adjacent_too_close(rule, cuts[a], cuts[b])
                    })
            })
        })
    }
}
