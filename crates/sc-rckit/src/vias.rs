//! The capacitance of via stacks before a route is known: the ends of the wires, the landings between
//! them, and what the metals of one net over each other lose.
//!
//! The mean of a wire ([`crate::expected`]) is that of its length. A wire that ends at a via has the
//! capacitance of its end on top, and its pad goes on past the centre of the via. A layer that a
//! stack passes has a landing, which is a pad with two ends. Two metals of one net that overlap are
//! one conductor: each loses `P + (X - P) m`, with the overlap as plates `P`, the coupling of a full
//! crossing `X` and the part `m` of the four directions along the two in which the metal goes on, one
//! for the end of a wire and none for a landing. That is the rule of the extraction.
//!
//! All numbers are those of the file at one share of occupied tracks. None comes from a route.

use crate::expected::{Design, NoMean};

/// What one metal has at a via.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Metal {
    /// The capacitance of the end of a wire in fF.
    end: f64,
    /// The mean capacitance of a wire in fF/um.
    rate: f64,
    /// The length of a pad along the layer in um, for a cut below and above.
    pad: [f64; 2],
}

/// What two metals lose at a cut between them: the plates, and the rest of a full crossing, in fF.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Cut {
    plate: f64,
    rest: f64,
}

/// The capacitance of via stacks between the metals of a design.
#[derive(Clone, Debug, PartialEq)]
pub struct Stacks {
    metals: Vec<Metal>,
    /// From each metal to the next one.
    cuts: Vec<Cut>,
    /// The metals without a number for their ends or, for the cut above, without one for the overlap,
    /// whose part is 0.
    pub unknown: Vec<usize>,
}

impl Stacks {
    /// The stacks of `design` with the share `fill` of all tracks occupied. `pads` are the lengths of
    /// the pads of each metal along its wires in um, for a cut below and for one above.
    ///
    /// # Errors
    ///
    /// The metal, from 0, and the first question about its wires that the file does not cover.
    pub fn new(design: &Design<'_>, pads: &[[f64; 2]], fill: f64) -> Result<Self, (usize, NoMean)> {
        let mut out = Self {
            metals: Vec::with_capacity(pads.len()),
            cuts: Vec::with_capacity(pads.len()),
            unknown: Vec::new(),
        };
        for (i, (m, pad)) in design.metals.iter().zip(pads).enumerate() {
            let rate = design.capacitance(i, fill, [fill; 2]);
            let rule = design.corner.rule();
            let end = design.lone_end(i).ok();
            out.metals.push(Metal {
                end: end.unwrap_or(0.0),
                rate: rate.map_err(|e| (i, e))?,
                pad: *pad,
            });
            let known = m.next[1].map(|next| {
                let plates = rule.plates(m.layer, next).ok()?;
                let (own, other) = (design.tracks[i], design.tracks[i + 1]);
                let c = design.lone(i, fill).ok()?;
                let plate = plates.per_area * own.width * other.width;
                // A full crossing is one of the wires of the next layer, each a pitch over the fill apart.
                let crossed = c.planes[1][0] * other.pitch / fill.clamp(1e-3, 1.0);
                Some(Cut {
                    plate,
                    rest: (crossed - plate).max(0.0),
                })
            });
            if end.is_none() || known == Some(None) {
                out.unknown.push(i);
            }
            out.cuts.push(known.flatten().unwrap_or_default());
        }
        Ok(out)
    }

    /// The end of a wire of metal `i` on the centre of a cut above it (`up`) or below.
    #[must_use]
    pub fn wire_end(&self, i: usize, up: bool) -> f64 {
        let m = &self.metals[i];
        m.end + 0.5 * m.pad[usize::from(up)] * m.rate
    }

    /// A landing on metal `i`, the larger of its pads for the cuts below and above.
    #[must_use]
    pub fn landing(&self, i: usize) -> f64 {
        let m = &self.metals[i];
        2.0 * m.end + m.pad[0].max(m.pad[1]) * m.rate
    }

    /// [`Stacks::wire_end`] on a cut above or below, whichever pad is longer, on top of a wire that goes
    /// half of its `width` past the centre.
    #[must_use]
    pub fn more_end(&self, i: usize, width: f64) -> f64 {
        let m = &self.metals[i];
        m.end + 0.5 * (m.pad[0].max(m.pad[1]) - width) * m.rate
    }

    /// [`Stacks::landing`] on top of a wire as long as it is wide.
    #[must_use]
    pub fn more_landing(&self, i: usize, width: f64) -> f64 {
        self.landing(i) - width * self.metals[i].rate
    }

    /// What both metals lose together at the cut above metal `i`; `open` is the number of the two that
    /// are wires, which go on in one direction.
    #[must_use]
    pub fn lost(&self, i: usize, open: u8) -> f64 {
        let c = &self.cuts[i];
        2.0 * (c.plate + 0.25 * f64::from(open) * c.rest)
    }

    /// The capacitance of a stack between the metals `a` and `b`, in any order, with what is at its
    /// lower and its upper end: a wire that ends there, or a landing. 0 for a stack without a cut.
    #[must_use]
    pub fn stack(&self, a: usize, b: usize, wires: [bool; 2]) -> f64 {
        let (low, high) = (a.min(b), a.max(b));
        if low == high {
            return 0.0;
        }
        let at = |i: usize, wire: bool, up: bool| {
            if wire {
                self.wire_end(i, up)
            } else {
                self.landing(i)
            }
        };
        let between: f64 = (low + 1..high).map(|i| self.landing(i)).sum();
        let lost: f64 = (low..high)
            .map(|i| {
                let open = u8::from(i == low && wires[0]) + u8::from(i + 1 == high && wires[1]);
                self.lost(i, open)
            })
            .sum();
        at(low, wires[0], true) + between + at(high, wires[1], false) - lost
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::expected::Tracks;
    use crate::metals::metals;
    use crate::testing::{ABOVE, END, GROUND, LEAST, PLATES, REACH, SIDE, Second, content, ready};

    fn close(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} {b}");
    }

    const TRACK: Tracks = Tracks {
        width: LEAST,
        pitch: 2.0 * LEAST,
    };

    /// Breaks when an end, a landing or a pad counts at the wrong layer, or when a joint loses what two
    /// wires lose that cross.
    #[test]
    fn a_stack_is_ends_and_landings_less_the_joints() {
        let c = ready(content(&["a", "b", "c"], Second::Plates));
        let (found, _) = metals(c.rule(), &["a", "b", "c"]).unwrap();
        let design = Design {
            corner: &c,
            metals: &found,
            tracks: &[TRACK; 3],
        };
        let pads = [[0.0, 0.2], [0.3, 0.1], [0.4, 0.0]];
        let s = Stacks::new(&design, &pads, 1.0).unwrap();
        assert_eq!(s.unknown, [] as [usize; 0]);
        // On every track: a neighbour on both sides and wires across.
        let part = (LEAST + REACH) / (2.0 * LEAST);
        let rate = |i: usize| design.capacitance(i, 1.0, [1.0; 2]).unwrap();
        close(
            rate(0),
            2.0 * SIDE / LEAST + GROUND + part * ABOVE[0] + (1.0 - part) * ABOVE[1],
        );
        close(s.wire_end(0, true), END + 0.1 * rate(0));
        close(s.landing(1), 2.0 * END + 0.3 * rate(1));
        let plates = PLATES * LEAST * LEAST;
        let full = part * ABOVE[0] * 2.0 * LEAST;
        assert!(full > plates, "{full} {plates}");
        for open in 0..=2 {
            let rest = full - plates;
            close(s.lost(0, open), 2.0 * plates + 0.5 * f64::from(open) * rest);
        }
        close(
            s.stack(2, 0, [false, true]),
            s.landing(0) + s.landing(1) + s.wire_end(2, false) - s.lost(0, 0) - s.lost(1, 1),
        );
        close(s.stack(1, 1, [true; 2]), 0.0);
    }

    /// Breaks when a layer without a number for its ends is not named.
    #[test]
    fn a_layer_without_ends_is_named() {
        let mut content = content(&["a", "b"], Second::Plates);
        content.capacitance[0]
            .1
            .patterns
            .retain(|p| !(p.per_box && p.pattern.starts_with("b ")));
        let c = ready(content);
        let (found, _) = metals(c.rule(), &["a", "b"]).unwrap();
        let design = Design {
            corner: &c,
            metals: &found,
            tracks: &[TRACK; 2],
        };
        let s = Stacks::new(&design, &[[0.1; 2]; 2], 0.5).unwrap();
        assert_eq!(s.unknown, [1]);
    }
}
