//! What a cut adds to the two metals that it joins: section 7 of the rule.

use super::lack::{Lack, Marks, Where, Word, absent, number, range, size};
use super::solid::{Of, Solid, same};
use crate::check::SAME;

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
    /// Along that way, from each end of the metal at the cut to the next metal straight ahead of the drawn cut, however little of
    /// it that covers. Infinite where our metal goes on, and for none.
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
    /// The place of its record among those that were sorted.
    pub(crate) record: usize,
}

/// Patterns whose sums of gaps differ by less than this factor are all meant for one distance: what the process leaves of a gap
/// goes by the width of a pin. Those of a cut are lacking then, and nothing in the file is wrong.
const ONE_DISTANCE: f64 = 1.5;
const NO_FAR: Lack = absent("no pattern for this cut with its neighbours further away");

/// Two patterns of one cut that stand for close and for far neighbours, when the second one has neighbours on a layer that
/// are no further away than those of the first. Nothing can be read between these. `all` are those of its size.
pub(crate) fn not_apart<'a>(all: &[&'a Walls]) -> Option<[&'a Walls; 2]> {
    let pairs = |counts: Counts| -> Result<Vec<[&'a Walls; 2]>, Lack> {
        let here: Vec<&Walls> = all
            .iter()
            .copied()
            .filter(|w| w.place.counts == counts)
            .collect();
        let sums = || here.iter().map(|w| w.place.gaps[0] + w.place.gaps[1]);
        let [least, most] = [
            sums().fold(f64::INFINITY, f64::min),
            sums().fold(0.0, f64::max),
        ];
        if most < ONE_DISTANCE * least {
            return Ok(Vec::new());
        }
        let [near, far] = parted(&here)?;
        if counts == Counts::All {
            return Ok(vec![[extremes(&near)?.0, extremes(&far)?.0]]);
        }
        let (near, far) = (Forms::new(&near)?, Forms::new(&far)?);
        let wide = near.wide.as_ref().zip(far.wide.as_ref());
        let each = [(&near.narrow, &far.narrow)].into_iter().chain(wide);
        let both = each.flat_map(|(a, b)| {
            let long = a.long.zip(b.long).map(|(a, b)| [a, b]);
            [Some([a.short, b.short]), long]
        });
        Ok(both.flatten().collect())
    };
    // What has a lack has it in each answer too.
    let all = [Counts::All, Counts::NotBelow, Counts::NotAbove].map(pairs);
    let mut all = all.into_iter().flatten().flatten();
    all.find(|[near, far]| !are_apart(near, far))
}

/// Whether the neighbours on both layers are further away in the second one.
fn are_apart(near: &Walls, far: &Walls) -> bool {
    let mut gaps = near.place.gaps.iter().zip(far.place.gaps);
    gaps.all(|(a, b)| b > a + SAME)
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
        let plain = || {
            let [near, far] = parted(&self.of(Counts::All)?)?;
            self.between(extremes(&near)?.0, extremes(&far)?.0)
                .map(|[a, b]| a + b)
        };
        let mut marks = Marks::default();
        let Some(pin) = self.around.pin else {
            return Ok((number(plain()?)?, marks));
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
        Ok((number(adds)?, marks))
    }

    /// The patterns with this.
    fn of(&self, counts: Counts) -> Result<Vec<&Walls>, Lack> {
        let here = self.all.iter().filter(|w| w.place.counts == counts);
        let found: Vec<&Walls> = here.copied().collect();
        if found.is_empty() {
            return Err(absent("no patterns for this cut"));
        }
        Ok(found)
    }

    /// The parts of a pattern between close neighbours and of one between far ones, which make the value together.
    fn between(&self, near: &Walls, far: &Walls) -> Result<[f64; 2], Lack> {
        if !are_apart(near, far) {
            return Err(NO_FAR);
        }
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
        Ok([close * near.adds?, (1.0 - close) * far.adds?])
    }

    /// On a pin.
    fn on(&self, pin: &Pin, marks: &mut Marks) -> Result<f64, Lack> {
        let counts = [Counts::NotBelow, Counts::NotAbove][usize::from(pin.above)];
        let [near, far] = parted(&self.of(counts)?)?;
        let (near, far) = (Forms::new(&near)?, Forms::new(&far)?);
        let uneven = absent("a pin has more sizes at one of the gaps than at the other");
        if near.narrow.long.is_some() != far.narrow.long.is_some() {
            return Err(uneven);
        }
        let (mut out, narrow) = self.as_wide([&near.narrow, &far.narrow], pin, marks)?;
        match (&near.wide, &far.wide) {
            (None, None) => {}
            (Some(near), Some(far)) => {
                let (other, wide) = self.as_wide([near, far], pin, marks)?;
                let acts = 1.0 / pin.acts_wide(self.side);
                for (i, out) in out.iter_mut().enumerate() {
                    *out += part(acts, 1.0 / narrow[i], 1.0 / wide[i]) * (other[i] - *out);
                }
            }
            _ => return Err(uneven),
        }
        Ok(out[0] + out[1])
    }

    /// On a pin as wide as in these patterns, which are between close neighbours and between far ones: the part of each, and
    /// the width in silicon of a pin this long there.
    fn as_wide(
        &self,
        both: [&Lengths; 2],
        pin: &Pin,
        marks: &mut Marks,
    ) -> Result<([f64; 2], [f64; 2]), Lack> {
        let short = both.map(|l| l.short);
        let mut out = self.between(short[0], short[1])?;
        let mut width = short.map(|w| w.place.width);
        let [Some(near), Some(far)] = both.map(|l| l.long) else {
            let side = [Where::Below, Where::Above][usize::from(pin.above)];
            marks.add(Word::Replaced, side);
            return Ok((out, width));
        };
        let goes_on = self.between(near, far)?;
        for (i, long) in [near, far].into_iter().enumerate() {
            let (from, whole) = (reached(short[i]), reached(long));
            if from <= 0.0 || from >= whole {
                return Err(range("a pin that ends and one that goes on are the same"));
            }
            let at = |x: f64| part(x.max(from).ln(), from.ln(), whole.ln());
            let more = f64::midpoint(at(pin.past[0]), at(pin.past[1]));
            out[i] += more * (goes_on[i] - out[i]);
            width[i] += more * (long.place.width - width[i]);
        }
        Ok((out, width))
    }
}

/// How far a pin goes past the cut, as far as that counts.
fn reached(w: &Walls) -> f64 {
    let [x, y] = w.size;
    w.place.past.min(GOES_ON * x.min(y))
}

/// A pin with one width as it is drawn: the pattern where it ends, and the one where it goes on.
struct Lengths<'a> {
    short: &'a Walls,
    long: Option<&'a Walls>,
}

/// The patterns of a pin at one gap. The same width as it is drawn can be another one in silicon for another gap and for
/// another length, so the widths are sorted for each gap and each length by itself.
struct Forms<'a> {
    narrow: Lengths<'a>,
    wide: Option<Lengths<'a>>,
}

impl<'a> Forms<'a> {
    fn new(found: &[&'a Walls]) -> Result<Self, Lack> {
        let (short, long) = halves(found, reached);
        let (narrow, wide) = extremes(&short)?;
        let (narrow_long, wide_long) = match extremes(&long) {
            Ok((a, b)) => (Some(a), b),
            Err(_) => (None, None),
        };
        let wide = match (wide, wide_long) {
            (None, None) => None,
            (Some(short), Some(long)) => Some(Lengths {
                short,
                long: Some(long),
            }),
            _ => {
                return Err(absent(
                    "a pin has more widths at one of its lengths than at the other",
                ));
            }
        };
        let narrow = Lengths {
            short: narrow,
            long: narrow_long,
        };
        Ok(Self { narrow, wide })
    }
}

/// The patterns between close neighbours and those between far ones.
fn parted<'a>(found: &[&'a Walls]) -> Result<[Vec<&'a Walls>; 2], Lack> {
    let (near, far) = halves(found, |w| w.place.gaps[0] + w.place.gaps[1]);
    if far.is_empty() {
        return Err(NO_FAR);
    }
    Ok([near, far])
}

/// Patterns on both sides of the middle between the least and the largest of a size. All are on the first side when they have
/// one size.
fn halves<'a>(found: &[&'a Walls], of: impl Fn(&Walls) -> f64) -> (Vec<&'a Walls>, Vec<&'a Walls>) {
    let all = || found.iter().map(|w| of(w));
    let least = all().fold(f64::INFINITY, f64::min);
    let most = all().fold(f64::NEG_INFINITY, f64::max);
    let middle = f64::midpoint(least, most);
    let is_one = same(least, most);
    found.iter().partition(|w| is_one || of(w) < middle)
}

/// The narrowest pattern, and the widest one when that is another width. Of several the first counts.
fn extremes<'a>(found: &[&'a Walls]) -> Result<(&'a Walls, Option<&'a Walls>), Lack> {
    let width = |w: &Walls| w.place.width;
    let least = found.iter().map(|w| width(w)).fold(f64::INFINITY, f64::min);
    let most = found.iter().map(|w| width(w)).fold(0.0, f64::max);
    let first = |x: f64| found.iter().copied().find(|w| same(width(w), x));
    let narrow = first(least).ok_or(absent("no patterns for this cut"))?;
    Ok((narrow, first(most).filter(|_| !same(least, most))))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pattern of a pin below: its gaps, its width, how far it goes past the cut, and what the cut adds.
    fn walls(gap: f64, width: f64, past: f64, adds: f64) -> Walls {
        Walls {
            size: [0.1; 2],
            place: Place {
                counts: Counts::NotBelow,
                gaps: [gap; 2],
                past,
                width,
            },
            adds: Ok(adds),
            record: 0,
        }
    }

    /// What a cut of these patterns adds on a pin.
    fn adds(all: &[Walls], gap: f64, width: f64, past: f64) -> Result<(f64, Marks), Lack> {
        let around = AroundCut {
            gaps: [[gap; 2]; 2],
            ahead: [[f64::INFINITY; 2]; 2],
            pin: Some(Pin {
                above: false,
                covers: 1.0,
                frame: 1.0,
                width,
                past: [past; 2],
            }),
        };
        let asked = AskedCut {
            all: all.iter().collect(),
            least: [0.1; 2],
            around: &around,
            side: 0.1,
        };
        asked.adds()
    }

    /// Breaks when the patterns of one drawn pin are torn apart because its width in silicon is another one at another gap or
    /// at another length, so that one of them stands for all.
    #[test]
    fn a_pin_has_its_own_width_at_each_gap_and_length() {
        // No two that belong together have one width, and some that do not have.
        let all = [
            walls(0.5, 0.2, 0.06, 3.0),
            walls(0.1, 0.2, 0.05, 15.0),
            walls(0.1, 0.1, 0.05, 9.0),
            walls(0.5, 0.4, 0.06, 1.0),
            walls(0.1, 0.11, f64::INFINITY, 7.0),
            walls(0.1, 0.4, f64::INFINITY, 13.0),
            walls(0.5, 0.15, f64::INFINITY, 2.0),
            walls(0.5, 0.2, f64::INFINITY, 0.5),
        ];
        for (gap, width, past, wanted) in [
            (0.1, 0.1, 0.05, 9.0),
            (0.1, 9.0, 0.05, 15.0),
            (0.1, 0.1, 1.0, 7.0),
            (0.1, 9.0, 1.0, 13.0),
            (0.5, 0.1, 0.06, 3.0),
            (0.5, 9.0, 0.06, 1.0),
            (0.5, 0.1, 1.0, 2.0),
            (0.5, 9.0, 1.0, 0.5),
        ] {
            let (found, marks) = adds(&all, gap, width, past).unwrap();
            assert!((found - wanted).abs() < 1e-12, "{found} {wanted}");
            assert!(marks.is_empty());
        }
        // One of them gone is a lack, and no other one takes its place.
        for i in 0..all.len() {
            let mut all = all.clone();
            all[i].place.counts = Counts::NotAbove;
            assert!(adds(&all, 0.3, 0.15, 0.1).is_err(), "{i}");
        }
    }

    /// Breaks when a wire that ends before the far side of the cut, which is a length below 0, finds no pattern, or when nobody
    /// is told that it stands for the pin.
    #[test]
    fn a_wire_that_ends_stands_for_a_pin() {
        let all = [walls(0.1, 0.1, -0.01, 9.0), walls(0.5, 0.12, -0.02, 3.0)];
        let (found, marks) = adds(&all, 0.1, 0.1, 1.0).unwrap();
        assert!((found - 9.0).abs() < 1e-12, "{found}");
        assert!(marks.has(Word::Replaced, Where::Below));
    }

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
