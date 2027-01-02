//! Section 6 of the rule: how much of a plate the metal on a second layer is. Only the union of the rectangles
//! counts, and not how the metal is cut into them.

use std::cell::Cell;

use super::Weights;
use super::ahead::Place;
use super::lack::at_most;
use super::load::FARTHEST;
use super::next::{Memory, Near};
use super::strips::{Law, Strip, Strips, Walk};

/// A rectangle of metal, drawn. Lengths are in um.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    /// Its two sides across the wire, from the middle of the wire.
    pub across: [f64; 2],
    /// Its two sides along the wire, from the start of the piece.
    pub along: [f64; 2],
}

/// Memory for questions, to be used again.
#[derive(Clone, Debug, Default)]
pub struct Scratch {
    /// The part of a plate that each rectangle is, below and above, in the order that they were given in.
    /// Where two lie on each other, the first one has it. The sums are limited to one each.
    pub parts: [Vec<f64>; 2],
    /// The part that each rectangle on the next layers has of the coupling to all of them, below and above, in the
    /// order that they were given in. Empty without rectangles there.
    pub next: [Vec<f64>; 2],
    /// The charge of the last end to each of these, in fF.
    pub ends: [Vec<f64>; 2],
    /// The charge of the last end to each rectangle ahead of it, in fF, in the order that they were given in.
    pub ahead: Vec<f64>,
    pub(crate) places: Vec<Place>,
    pub(crate) memory: [Memory; 2],
    /// What the last piece had around it.
    pub(crate) around: Option<Piece>,
    /// Below and above: the same metal is asked for with other crossing wires before it.
    strips: [Strips; 2],
    walk: Walk,
}

/// What an end needs of the piece that it is at.
#[derive(Clone, Debug)]
pub(crate) struct Piece {
    pub(crate) layer: usize,
    pub(crate) gaps: [f64; 2],
    /// To the left and to the right, for each um.
    pub(crate) beside: [f64; 2],
    /// What each plane below and above counts.
    pub(crate) weights: [Weights; 2],
    pub(crate) length: f64,
    pub(crate) sides: [Beyond; 2],
}

/// What is on one side of it.
#[derive(Clone, Debug, Default)]
pub(crate) struct Beyond {
    /// How the next layer acts, when its metal came as rectangles.
    pub(crate) near: Option<Near>,
    /// Where the piece begins along the wire, as these have it.
    pub(crate) from: f64,
    /// The part of a plate that they are, and that of the metal on the second and the third layer.
    pub(crate) parts: [f64; 3],
}

/// The part of the charge of a wire half way between two planes that is up to `x` beside it, when all of it
/// is within [`FARTHEST`].
pub(crate) fn part(x: f64) -> f64 {
    0.5 * field(x.clamp(-FARTHEST, FARTHEST)) / field(FARTHEST)
}

/// The same without the end.
fn field(x: f64) -> f64 {
    (std::f64::consts::FRAC_PI_4 * x).tanh().atan()
}

/// The gap over the reach from which on nothing changes.
const FAR: f64 = 3.0;

/// How much two ends that face each other at a gap act in it together: all of a small gap, and the reach of an
/// end that has nothing in front of it in a large one.
fn within(reach: f64, gap: f64) -> f64 {
    if gap >= FAR * reach {
        return reach;
    }
    reach * (gap / reach).tanh() / FAR.tanh()
}

/// Gaps that were asked for before, by their bits. Metal on tracks has the same few gaps again and again.
struct Known([Cell<(u64, f64)>; Known::SIZE]);

impl Known {
    const SIZE: usize = 64;

    fn new() -> Self {
        // The bits of a number that is no gap.
        Self([const { Cell::new((f64::NAN.to_bits(), 0.0)) }; Self::SIZE])
    }

    fn get(&self, gap: f64, make: impl Fn(f64) -> f64) -> f64 {
        /// 2^64 over the golden ratio: the upper bits of the product depend on all bits of a gap.
        const SPREAD: u64 = 0x9e37_79b9_7f4a_7c15;
        let bits = gap.to_bits();
        let place = usize::try_from(bits.wrapping_mul(SPREAD) >> 58).unwrap_or(0);
        let Some(cell) = self.0.get(place) else {
            return make(gap);
        };
        let (known, value) = cell.get();
        if known == bits {
            return value;
        }
        let value = make(gap);
        cell.set((bits, value));
        value
    }
}

/// Metal on a second layer: both its sides and its ends act in the gaps around it, and the field of the wire
/// gives each place its worth.
struct Second {
    /// The height of the layer as the field sees it.
    height: f64,
    reach: f64,
    known: Known,
    /// The field at its end.
    whole: f64,
}

impl Second {
    fn new(height: f64, reach: f64) -> Self {
        Self {
            height,
            reach,
            known: Known::new(),
            whole: field(FARTHEST),
        }
    }

    /// How far an end or a side acts into a gap.
    fn act(&self, gap: f64) -> f64 {
        if gap >= FAR * self.reach {
            return 0.5 * self.reach;
        }
        self.known.get(gap, |gap| 0.5 * within(self.reach, gap))
    }
}

impl Law for Second {
    fn sides(&self, _: usize, strip: &Strip) -> [f64; 2] {
        let [left, right] = strip.gaps.map(|gap| self.act(gap));
        // Close to each other two sides reach a little further than their gap. Then the left one has it.
        [left.min(strip.gaps[0] - left), right]
    }

    fn end(&self, _: &Strip, gap: f64) -> f64 {
        self.act(gap)
    }

    fn range(&self) -> [f64; 2] {
        [-FARTHEST, FARTHEST].map(|x| x * self.height)
    }

    fn up_to(&self, place: f64) -> f64 {
        let x = (place / self.height).clamp(-FARTHEST, FARTHEST);
        0.5 * field(x) / self.whole
    }
}

/// The share of a plate that the metal is over a length, at most one. `side` tells where the parts go.
pub(crate) fn share(
    metal: &[Rect],
    length: f64,
    height: f64,
    reach: f64,
    side: usize,
    s: &mut Scratch,
) -> f64 {
    let (Some(parts), Some(strips)) = (s.parts.get_mut(side), s.strips.get_mut(side)) else {
        return 0.0;
    };
    parts.clear();
    parts.resize(metal.len(), 0.0);
    strips.set(metal);
    let law = Second::new(height, reach);
    let sum = s.walk.covered(strips, &law, length, parts);
    if sum > 1.0 {
        for p in parts {
            *p /= sum;
        }
    }
    at_most(sum, 1.0)
}

#[cfg(test)]
#[path = "metal_tests.rs"]
mod tests;
