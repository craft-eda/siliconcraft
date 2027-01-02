//! The mean resistance and capacitance of a wire before its route is known.
//!
//! Only the share of the tracks that are occupied is known. The mean is that of the answers of
//! the reference rule over what can be around the wire:
//!
//! - **Neighbours.** Each other track of the layer is occupied with the same probability `p`,
//!   independently, so the nearest wire on a side is `k` tracks away with probability
//!   `p (1 - p)^(k - 1)`, and there is none past [`TRACKS`]. Both sides are asked at once.
//! - **Crossing wires.** The next layer has wires of its default width, apart so that the share of
//!   its tracks is the given cover. Without a cover it has none.
//!
//! The ends of wires, neighbours of another width and masks are left out: a wire has no mask, and the file says which
//! one it then has.

use sc_rcmodel::rule::{
    Around, At, Beside, First, Lack, LayerId, PerUm, Prepared, Scratch, Second, Stop, Third, Wire,
};

use crate::metals::Metal;
use crate::{Corner, Rule};

/// The tracks within which a wire is a neighbour.
pub const TRACKS: usize = 10;
/// The steps of the cover of a layer between 0 and 1 at which [`Expected`] asks the rule.
const STEPS: usize = 8;
/// The cases of a side: a neighbour at 1 to [`TRACKS`] tracks, or none.
const CASES: usize = TRACKS + 1;
/// The pairs of cases of the two sides in any order.
const PAIRS: usize = CASES * (CASES + 1) / 2;

/// The default wires of a metal.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tracks {
    /// The drawn width of a wire in um.
    pub width: f64,
    /// The distance from track to track in um.
    pub pitch: f64,
}

/// Why a metal has no mean.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoMean {
    /// The file has no capacitance for a case.
    Capacitance(Lack),
    /// The file has no resistance for a case, and why.
    Resistance(&'static str),
    /// The next metal of the design on this side (0 is below) is not the next layer of the file.
    NotNext(usize),
}

/// The probability of each case of one side for tracks that are occupied with probability `p`.
fn cases(p: f64) -> [f64; CASES] {
    let p = p.clamp(0.0, 1.0);
    let mut none = 1.0;
    let mut law = [0.0; CASES];
    for w in &mut law[..TRACKS] {
        *w = none * p;
        none *= 1.0 - p;
    }
    law[TRACKS] = none;
    law
}

/// The two sides of each pair, the smaller case first, in the order of the tables.
fn pairs() -> impl Iterator<Item = [usize; 2]> {
    (0..CASES).flat_map(|a| (a..CASES).map(move |b| [a, b]))
}

/// The probability of each pair.
fn weights(p: f64) -> [f64; PAIRS] {
    let law = cases(p);
    let mut out = [0.0; PAIRS];
    for (w, [a, b]) in out.iter_mut().zip(pairs()) {
        // The wire and its mirror image have the same capacitance.
        *w = law[a] * law[b] * if a == b { 1.0 } else { 2.0 };
    }
    out
}

/// A wire on its track with the nearest wires in the cases `pair`.
fn drawn(metal: &Metal, t: Tracks, pair: [usize; 2]) -> Wire {
    #[allow(clippy::cast_precision_loss, reason = "at most ten tracks")]
    let side = |k: usize| {
        (k < TRACKS).then(|| Beside {
            spacing: (k + 1) as f64 * t.pitch - t.width,
            width: t.width,
            mask: None,
        })
    };
    Wire {
        layer: metal.layer,
        width: t.width,
        mask: None,
        sides: pair.map(side),
    }
}

/// The metals of a design with their default wires in a file.
#[derive(Clone, Copy)]
pub struct Design<'a> {
    /// The corner of the file.
    pub corner: &'a Corner,
    /// The metals from metal 1 up.
    pub metals: &'a [Metal],
    /// The default wires of each metal.
    pub tracks: &'a [Tracks],
}

impl Design<'_> {
    /// The wires of the next metal on a side of metal `i` that cover the share `cover` of its
    /// tracks.
    fn crossing(&self, i: usize, side: usize, cover: f64) -> Result<First<'static>, NoMean> {
        let other = if side == 0 {
            i.checked_sub(1)
        } else {
            Some(i + 1)
        };
        let Some(t) = other.and_then(|o| self.tracks.get(o)) else {
            return Ok(First::Nothing);
        };
        if cover <= 0.0 {
            return Ok(First::Nothing);
        }
        let layer = self.metals[i].next[side].ok_or(NoMean::NotNext(side))?;
        Ok(First::Wires {
            width: t.width,
            spacing: t.pitch / cover.min(1.0) - t.width,
            masks: [None; 2],
            layer,
        })
    }

    /// The capacitance in fF/um of metal `i` (from 0) for each pair of neighbours, under and over each of
    /// `covers`. A wire is made ready once for all of them.
    fn by_pair(&self, i: usize, covers: &[[f64; 2]]) -> Result<Vec<[f64; PAIRS]>, NoMean> {
        let first = |c: &[f64; 2]| Ok([self.crossing(i, 0, c[0])?, self.crossing(i, 1, c[1])?]);
        let firsts: Vec<[First<'static>; 2]> =
            covers.iter().map(first).collect::<Result<_, _>>()?;
        let mut out = vec![[0.0; PAIRS]; covers.len()];
        let (mut ready, mut scratch) = (Prepared::default(), Scratch::default());
        for (k, pair) in pairs().enumerate() {
            let wire = drawn(&self.metals[i], self.tracks[i], pair);
            let rule = self.corner.rule();
            rule.prepare(&wire, &mut ready)
                .map_err(NoMean::Capacitance)?;
            for (out, first) in out.iter_mut().zip(&firsts) {
                let c = rule.per_um(
                    &mut ready,
                    &planes(rule, wire.layer, *first),
                    1.0,
                    &mut scratch,
                );
                out[k] = c.map_err(NoMean::Capacitance)?.total();
            }
        }
        Ok(out)
    }

    /// The mean capacitance in fF/um of a wire of metal `i` (from 0) whose other tracks are
    /// occupied with probability `neighbour`, under and over metals with the shares `cover` of
    /// their tracks occupied.
    ///
    /// # Errors
    ///
    /// The first case that the file does not cover.
    pub fn capacitance(&self, i: usize, neighbour: f64, cover: [f64; 2]) -> Result<f64, NoMean> {
        let of = self.by_pair(i, &[cover])?;
        Ok(of.iter().map(|c| dot(&weights(neighbour), c)).sum())
    }

    /// The capacitance of a default wire of metal `i` (from 0) without neighbours, under and over the wires
    /// of the next metals on the share `fill` of their tracks; a side without an answer is empty.
    pub(crate) fn lone(&self, i: usize, fill: f64) -> Result<PerUm, Lack> {
        let side = |k| self.crossing(i, k, fill).unwrap_or(First::Nothing);
        let wire = drawn(&self.metals[i], self.tracks[i], [TRACKS; 2]);
        let (mut ready, mut scratch) = (Prepared::default(), Scratch::default());
        let rule = self.corner.rule();
        rule.prepare(&wire, &mut ready)?;
        rule.per_um(
            &mut ready,
            &planes(rule, wire.layer, [side(0), side(1)]),
            1.0,
            &mut scratch,
        )
    }

    /// The capacitance of an end of a long default wire of metal `i` (from 0), with nothing but plates around it.
    pub(crate) fn lone_end(&self, i: usize) -> Result<f64, Lack> {
        let wire = drawn(&self.metals[i], self.tracks[i], [TRACKS; 2]);
        let (mut ready, mut scratch) = (Prepared::default(), Scratch::default());
        let rule = self.corner.rule();
        rule.prepare(&wire, &mut ready)?;
        let around = planes(rule, wire.layer, [First::Nothing; 2]);
        rule.per_um(&mut ready, &around, 1.0, &mut scratch)?;
        let stop = Stop {
            at: At::End,
            width: wire.width,
            run: f64::INFINITY,
            ahead: None,
            metal: &[],
            stops: [false; 2],
        };
        Ok(rule
            .end(&mut ready, wire.mask, &stop, &mut scratch)?
            .total())
    }

    /// The mean resistance in kOhm/um of a wire of metal `i` (from 0) at a temperature in degrees
    /// Celsius.
    ///
    /// # Errors
    ///
    /// The first case that the file does not cover.
    pub fn resistance(&self, i: usize, neighbour: f64, temperature: f64) -> Result<f64, NoMean> {
        let mut r = [0.0; PAIRS];
        for (r, pair) in r.iter_mut().zip(pairs()) {
            let wire = drawn(&self.metals[i], self.tracks[i], pair);
            let found = self.corner.kohm_per_um(&wire, temperature);
            *r = found.map_err(NoMean::Resistance)?;
        }
        Ok(dot(&weights(neighbour), &r))
    }
}

/// Crossing wires of a wire on `layer` with solid plates behind them, on the layers that there are.
#[must_use]
pub fn planes(rule: &Rule, layer: LayerId, first: [First<'static>; 2]) -> Around<'static> {
    let plate = |on: Option<LayerId>| on.map_or(Second::NoLayer, |_| Second::Share(1.0));
    let third = |on: Option<LayerId>| on.map_or(Third::NoLayer, |_| Third::Share(1.0));
    Around {
        first,
        second: rule.second(layer).map(plate),
        third: rule.third(layer).map(third),
    }
}

fn dot(a: &[f64; PAIRS], b: &[f64; PAIRS]) -> f64 {
    a.iter().zip(b).map(|(a, b)| a * b).sum()
}

/// The mean capacitance of every metal of a design, asked of the file once.
///
/// Between two steps of the cover the capacitance is a line.
#[derive(Clone, Debug)]
pub struct Expected {
    /// For each metal, one list of pairs for each step of the cover below and above.
    rates: Vec<Vec<[f64; PAIRS]>>,
}

/// The step at or below a cover, and how far the cover is on the way to the next.
fn step(cover: f64) -> (usize, f64) {
    #[allow(clippy::cast_precision_loss, reason = "a small constant")]
    let x = cover.clamp(0.0, 1.0) * STEPS as f64;
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "between 0 and the number of steps"
    )]
    let i = (x as usize).min(STEPS - 1);
    #[allow(clippy::cast_precision_loss, reason = "a small number")]
    let t = x - i as f64;
    (i, t)
}

impl Expected {
    /// Asks the file for every metal, one after the other: all 48 000 questions for six metals take 14 ms on one core, once
    /// for a command.
    ///
    /// # Errors
    ///
    /// The metal, from 0, and the first case of it that the file does not cover.
    pub fn new(design: &Design<'_>) -> Result<Self, (usize, NoMean)> {
        #[allow(clippy::cast_precision_loss, reason = "a small number")]
        let cover = |s: usize| s as f64 / STEPS as f64;
        let covers: Vec<[f64; 2]> = (0..=STEPS)
            .flat_map(|b| (0..=STEPS).map(move |a| [cover(b), cover(a)]))
            .collect();
        let of = |i: usize| design.by_pair(i, &covers).map_err(|e| (i, e));
        let rates = (0..design.metals.len()).map(of).collect::<Result<_, _>>()?;
        Ok(Self { rates })
    }

    /// The number of metals.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rates.len()
    }

    /// Whether there is no metal.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rates.is_empty()
    }

    /// [`Design::capacitance`] of metal `i` (from 0), `None` for a metal that is not there.
    #[must_use]
    pub fn capacitance(&self, i: usize, neighbour: f64, cover: [f64; 2]) -> Option<f64> {
        let of = self.rates.get(i)?;
        let weights = weights(neighbour);
        let at = |b: usize, a: usize| dot(&weights, &of[b * (STEPS + 1) + a]);
        let [(b, tb), (a, ta)] = cover.map(step);
        let line = |b: usize| at(b, a) * (1.0 - ta) + at(b, a + 1) * ta;
        Some(line(b) * (1.0 - tb) + line(b + 1) * tb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metals::{Break, metals};
    use crate::testing::{ABOVE, BELOW, BULK, GROUND, LEAST, REACH, SIDE, THICKNESS, corner};

    const TRACK: Tracks = Tracks {
        width: LEAST,
        pitch: 2.0 * LEAST,
    };

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9 * b.abs().max(1.0), "{a} {b}");
    }

    /// Breaks when a side counts once or twice, a track is left out, the law of the distance is
    /// another one, or the crossing wires do not follow the cover.
    #[test]
    fn a_mean_by_hand() {
        let made = corner(&["A", "B", "C"]);
        let (metals, breaks) = metals(made.rule(), &["A", "B", "C"]).unwrap();
        assert_eq!(breaks, []);
        let d = Design {
            corner: &made,
            metals: &metals,
            tracks: &[TRACK; 3],
        };
        // Alone over and under nothing: the planes behind the empty layers.
        let planes = GROUND + ABOVE[1];
        near(d.capacitance(0, 0.0, [0.0; 2]).unwrap(), planes);
        // A wire on every track: a gap of one width on both sides.
        let full = d.capacitance(0, 1.0, [0.0; 2]).unwrap();
        near(full, planes + 2.0 * SIDE / LEAST);
        // Half of the tracks: the geometric law, each side for itself as the coupling adds up.
        let side: f64 = (1..=10)
            .map(|k| 0.5_f64.powi(k) * SIDE / (f64::from(k) * 2.0 * LEAST - LEAST))
            .sum();
        let half = d.capacitance(0, 0.5, [0.0; 2]).unwrap();
        near(half, planes + 2.0 * side);
        // Wires on half of the tracks above cover (width + reach) / (2 pitch).
        let part = (LEAST + REACH) / (4.0 * LEAST);
        let above = d.capacitance(0, 0.0, [0.0, 0.5]).unwrap();
        near(above, GROUND + part * ABOVE[0] + (1.0 - part) * ABOVE[1]);
        // On the middle layer the substrate is behind the wires below.
        let middle = d.capacitance(1, 0.0, [0.5, 0.0]).unwrap();
        near(middle, part * BELOW[0] + (1.0 - part) * GROUND);
        // The resistance at another temperature than that of the file.
        let r = d.resistance(1, 0.5, 35.0).unwrap();
        near(r, 1.1 * BULK / 1000.0 / (LEAST * THICKNESS));
    }

    /// Breaks when a table is not the mean at its steps, or a line between them is far from it.
    #[test]
    fn the_tables_are_the_mean() {
        let made = corner(&["A", "B", "C"]);
        let metals = metals(made.rule(), &["A", "B", "C"]).unwrap().0;
        let d = Design {
            corner: &made,
            metals: &metals,
            tracks: &[TRACK; 3],
        };
        let e = Expected::new(&d).unwrap();
        assert_eq!(e.len(), 3);
        for i in 0..3 {
            for p in [0.0, 0.3, 1.0] {
                for cover in [[0.0, 0.0], [0.125, 0.5], [1.0, 1.0], [0.25, 0.0]] {
                    near(
                        e.capacitance(i, p, cover).unwrap(),
                        d.capacitance(i, p, cover).unwrap(),
                    );
                }
                let cover = [0.43, 0.77];
                let (a, b) = (
                    e.capacitance(i, p, cover).unwrap(),
                    d.capacitance(i, p, cover).unwrap(),
                );
                assert!((a / b - 1.0).abs() < 0.005, "{i} {p} {a} {b}");
            }
        }
        assert_eq!(e.capacitance(3, 0.5, [0.0; 2]), None);
    }

    /// Breaks when a layer that the design leaves out is skipped without a word, or a name that is
    /// not there is.
    #[test]
    fn a_metal_that_is_not_next() {
        let made = corner(&["A", "B", "C"]);
        assert_eq!(metals(made.rule(), &["A", "X"]).unwrap_err().missing, ["X"]);
        let (found, breaks) = metals(made.rule(), &["A", "C"]).unwrap();
        let [low, middle, top] = ["A", "B", "C"].map(|n| made.rule().layer(n).unwrap());
        let want = |layer, side, design| Break {
            layer,
            side,
            design,
            file: Some(middle),
        };
        assert_eq!(breaks, [want(low, 1, top), want(top, 0, low)]);
        let d = Design {
            corner: &made,
            metals: &found,
            tracks: &[TRACK; 2],
        };
        let e = Expected::new(&d).unwrap_err();
        assert_eq!(e, (0, NoMean::NotNext(1)));
        d.capacitance(0, 0.5, [0.0; 2]).unwrap();
    }
}
