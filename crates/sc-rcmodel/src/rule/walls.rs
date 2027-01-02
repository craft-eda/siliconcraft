//! What a cut adds to the two metals that it joins: section 7 of the rule.

use std::cmp::Ordering;

use super::lack::{Lack, Marks, Where, Word, absent, range, size};
use super::solid::{Of, Solid, same};

/// What counts of the metal that a cut joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Counts {
    All,
    /// The metal below is a pin, which is not of the net.
    NotBelow,
    NotAbove,
}

/// Metal around a cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AroundCut {
    /// For the metal below and above the gaps to the nearest metal of other nets on its layer, drawn, to both sides across the
    /// way that the wires of the layer run, from the widest place of the metal at the cut. Infinite for none.
    pub gaps: [[f64; 2]; 2],
    /// The same along that way, to the next metal ahead of each end of the metal at the cut. Infinite where it goes on, and for
    /// none.
    pub ahead: [[f64; 2]; 2],
    /// A pin of a cell that the cut stands on, or that stands on the cut. Its charge is not that of the net.
    pub pin: Option<Pin>,
}

impl AroundCut {
    /// No metal near, and no pin.
    pub const NOTHING: Self = Self {
        gaps: [[f64::INFINITY; 2]; 2],
        ahead: [[f64::INFINITY; 2]; 2],
        pin: None,
    };
}

/// A pin at one end of a cut.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pin {
    /// Whether it is the upper metal.
    pub above: bool,
    /// The part of the drawn cut that it covers, from 0 to 1.
    pub covers: f64,
    /// The part that the pin covers of a frame around the cut, which reaches half of the cut's own size beyond it on all four
    /// sides, without the cut itself: from 0 to 1, drawn.
    pub frame: f64,
    /// How wide it is through the middle of the cut, across the wires of its layer, drawn.
    pub width: f64,
    /// How far it goes past the cut, to both sides along the way that the wires of its layer run, drawn.
    pub past: [f64; 2],
}

impl Pin {
    /// How wide a straight pin is that acts like this one, for a cut with the shorter side `c`. At a corner or at the end of a bar
    /// it covers less around the cut than it is wide.
    fn acts_wide(&self, c: f64) -> f64 {
        let around = self.frame.clamp(0.0, 1.0);
        let straight = (0.5 * c * (1.0 + 3.0 * around))
            .clamp(c, 2.0 * c)
            .min(self.width);
        if self.width <= 2.0 * c {
            straight
        } else {
            1.0 / (1.0 / straight + around * (1.0 / self.width - 0.5 / c))
        }
    }
}

/// Where a pattern of a cut is among those of its size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Place {
    pub(crate) counts: Counts,
    /// The gap beside the metal below and above.
    pub(crate) gaps: [f64; 2],
    /// How far the pin goes past the cut to both sides, and how wide it is. 0 without a pin.
    pub(crate) past: f64,
    pub(crate) width: f64,
}

/// The sides of a shape as they are across the wires of a layer, and then along them.
fn turned(s: &Solid, along_x: bool) -> [[f64; 2]; 2] {
    if along_x {
        [s.along, s.across]
    } else {
        [s.across, s.along]
    }
}

impl Place {
    /// From the shapes of a pattern. `None` when they are not two metals of the net, each between two wires of others that
    /// run one way.
    pub(crate) fn new(all: &[Solid], layers: [usize; 2], size: [f64; 2]) -> Option<Self> {
        let of = |l: usize| all.iter().filter(move |s| s.of == Of::Metal(l));
        let is_net = |s: &&Solid| s.group == "own" || s.group == "own_rest";
        let rest = |l: usize| of(l).any(|s| s.group == "own_rest");
        let counts = match layers.map(rest) {
            [false, false] => Counts::All,
            [true, false] => Counts::NotBelow,
            [false, true] => Counts::NotAbove,
            [true, true] => return None,
        };
        let mut out = Self {
            counts,
            gaps: [0.0; 2],
            past: 0.0,
            width: 0.0,
        };
        for (i, l) in layers.into_iter().enumerate() {
            let others = || of(l).filter(|s| !is_net(s));
            let ends = |side: fn(&Solid) -> [f64; 2]| {
                others().all(move |s| side(s).iter().all(|x| x.is_finite()))
            };
            // They run the way that they have no end.
            let along_x = match [ends(|s| s.across), ends(|s| s.along)] {
                [false, true] => true,
                [true, false] => false,
                _ => return None,
            };
            let net: Vec<_> = of(l).filter(is_net).map(|s| turned(s, along_x)).collect();
            let edge = net
                .iter()
                .flat_map(|s| s[0])
                .fold(0.0, |m: f64, x| m.max(x.abs()));
            let mut near = f64::INFINITY;
            for [s, _] in others().map(|s| turned(s, along_x)) {
                near = near.min(if s[0] > 0.0 { s[0] } else { -s[1] });
            }
            out.gaps[i] = near - edge;
            if [Counts::NotBelow, Counts::NotAbove][i] == counts {
                let [low, high] = net
                    .iter()
                    .fold([0.0_f64; 2], |[a, b], s| [a.max(-s[1][0]), b.max(s[1][1])]);
                out.width = 2.0 * edge;
                out.past = low.min(high) - 0.5 * size[usize::from(!along_x)];
            }
        }
        out.gaps.iter().all(|g| *g > 0.0).then_some(out)
    }
}

/// A pattern of a cut and what it adds there.
#[derive(Clone, Debug)]
pub(crate) struct Walls {
    /// In silicon.
    pub(crate) size: [f64; 2],
    pub(crate) place: Place,
    pub(crate) adds: Result<f64, Lack>,
}

/// Where the value of a pin that goes on is reached, past the cut, over the shorter side of the cut.
const GOES_ON: f64 = 2.0;

/// What metal ahead of an end of the counted metal acts as, over all sides, and the same for an end of a pin.
const AHEAD: [f64; 2] = [0.25, 0.18];

/// A line from 0 at `a` to 1 at `b`, and no further.
fn part(x: f64, a: f64, b: f64) -> f64 {
    ((x - a) / (b - a)).clamp(0.0, 1.0)
}

/// A question about a cut.
pub(crate) struct AskedCut<'a> {
    /// The patterns of its size.
    pub(crate) all: Vec<&'a Walls>,
    /// The smallest drawn gaps of the two layers.
    pub(crate) least: [f64; 2],
    pub(crate) around: &'a AroundCut,
    /// The shorter side of the drawn cut.
    pub(crate) side: f64,
}

impl AskedCut<'_> {
    /// What the cut adds.
    pub(crate) fn adds(&self) -> Result<(f64, Marks), Lack> {
        let all_gaps = self.around.gaps.iter().chain(&self.around.ahead);
        if all_gaps.flatten().any(|g| g.is_nan()) {
            return Err(size("a gap that is not a number"));
        }
        let plain = || self.between(&self.of(Counts::All)?);
        let mut marks = Marks::default();
        let Some(pin) = self.around.pin else {
            return Ok((plain()?, marks));
        };
        let sizes = [pin.covers, pin.frame, pin.width, pin.past[0], pin.past[1]];
        if sizes.iter().any(|x| x.is_nan()) || pin.width <= 0.0 {
            return Err(size("a pin without a size"));
        }
        let covers = pin.covers.clamp(0.0, 1.0);
        // What has no part is not asked for.
        let adds = if covers <= 0.0 {
            plain()?
        } else if covers >= 1.0 {
            self.on(&pin, &mut marks)?
        } else {
            covers * self.on(&pin, &mut marks)? + (1.0 - covers) * plain()?
        };
        Ok((adds, marks))
    }

    /// The patterns with this, by width and length of the pin and then by gap.
    fn of(&self, counts: Counts) -> Result<Vec<&Walls>, Lack> {
        let here = self.all.iter().filter(|w| w.place.counts == counts);
        let mut found: Vec<&Walls> = here.copied().collect();
        let by = |w: &Walls| {
            let p = &w.place;
            [p.width, p.past, p.gaps[0] + p.gaps[1]]
        };
        found.sort_by(|a, b| {
            let (a, b) = (by(a), by(b));
            let order = a.iter().zip(&b).map(|(a, b)| a.total_cmp(b));
            order.fold(Ordering::Equal, Ordering::then)
        });
        if found.is_empty() {
            return Err(absent("no patterns for this cut"));
        }
        Ok(found)
    }

    /// Between close neighbours and far ones.
    fn between(&self, one: &[&Walls]) -> Result<f64, Lack> {
        let [near, .., far] = one else {
            let why = "no pattern for this cut with its neighbours further away";
            return Err(absent(why));
        };
        let of = |gaps: &[[f64; 2]; 2], i: usize| -> f64 {
            let least = self.least[i];
            let wide = least + far.place.gaps[i] - near.place.gaps[i];
            let one = |gap: f64| part(1.0 / gap.max(least), 1.0 / wide, 1.0 / least);
            gaps[i].into_iter().map(one).sum()
        };
        let sides = (of(&self.around.gaps, 0) + of(&self.around.gaps, 1)) / 4.0;
        let pin = [Counts::NotBelow, Counts::NotAbove].map(|c| c == near.place.counts);
        let ahead = [0, 1].map(|i| AHEAD[usize::from(pin[i])] * of(&self.around.ahead, i));
        // The ends and the sides take the same charge.
        let close = sides + (ahead[0] + ahead[1]) * (1.0 - sides);
        let (near, far) = (near.adds?, far.adds?);
        Ok(far + close * (near - far))
    }

    /// On a pin.
    fn on(&self, pin: &Pin, marks: &mut Marks) -> Result<f64, Lack> {
        let counts = [Counts::NotBelow, Counts::NotAbove][usize::from(pin.above)];
        let found = self.of(counts)?;
        let (narrow, wide) = ends(&found, |w| w.place.width);
        let one = self.as_wide(narrow, pin, marks)?;
        let Some(wide) = wide else { return Ok(one) };
        let other = self.as_wide(wide, pin, marks)?;
        let over = |found: &[&Walls]| 1.0 / found[0].place.width;
        let wider = part(1.0 / pin.acts_wide(self.side), over(narrow), over(wide));
        Ok(one + wider * (other - one))
    }

    /// On a pin as wide as in these patterns.
    fn as_wide(&self, found: &[&Walls], pin: &Pin, marks: &mut Marks) -> Result<f64, Lack> {
        let (short, long) = ends(found, |w| w.place.past);
        let stops = self.between(short)?;
        let Some(long) = long else {
            let side = [Where::Below, Where::Above][usize::from(pin.above)];
            marks.add(Word::Replaced, side);
            return Ok(stops);
        };
        let goes_on = self.between(long)?;
        let [x, y] = short[0].size;
        let whole = long[0].place.past.min(GOES_ON * x.min(y));
        let from = short[0].place.past;
        if from <= 0.0 || from >= whole {
            return Err(range("a pin that ends and one that goes on are the same"));
        }
        let at = |x: f64| part(x.max(from).ln(), from.ln(), whole.ln());
        let more = f64::midpoint(at(pin.past[0]), at(pin.past[1]));
        Ok(stops + more * (goes_on - stops))
    }
}

/// Of sorted patterns those with the least value and those with the largest, if that is another one.
fn ends<'a, 'b>(
    found: &'b [&'a Walls],
    of: impl Fn(&Walls) -> f64,
) -> (&'b [&'a Walls], Option<&'b [&'a Walls]>) {
    let (least, most) = match found {
        [first, .., last] => (of(first), of(last)),
        _ => return (found, None),
    };
    let first = found.partition_point(|w| same(of(w), least));
    let second = found.partition_point(|w| of(w) < most && !same(of(w), most));
    (
        &found[..first],
        (first < found.len()).then(|| &found[second..]),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Breaks when a straight pin acts with another width than its own, a corner with that of its arms, or a little more metal
    /// makes a jump.
    #[test]
    fn a_pin_acts_as_wide_as_a_straight_one_that_covers_as_much() {
        let of = |frame: f64, width: f64| {
            let pin = Pin {
                above: false,
                covers: 1.0,
                frame,
                width,
                past: [0.0; 2],
            };
            pin.acts_wide(0.1)
        };
        let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-12, "{a} {b}");
        // 0.15 wide, in a frame of 0.2 by 0.2 around a cut of 0.1: 0.15 * 0.2 - 0.01 of 0.03.
        near(of(2.0 / 3.0, 0.15), 0.15);
        near(of(1.0 / 3.0, 0.1), 0.1);
        near(of(1.0, 0.7), 0.7);
        near(of(1.0, 0.2), 0.2);
        // The end of a bar, and nothing around.
        near(of(0.25, 0.2), 0.1);
        near(of(0.0, 0.5), 0.1);
        near(of(0.5, 0.2), 0.125);
        assert!((of(0.5, 0.2 + 1e-9) - 0.125).abs() < 1e-9);
        near(of(0.5, 0.4), 1.0 / (8.0 + 0.5 * (2.5 - 5.0)));
    }
}
