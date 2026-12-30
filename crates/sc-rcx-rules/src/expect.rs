//! The expected capacitance per um of a wire before it is routed in detail.
//!
//! The extractor looks a wire up piece by piece: the spacing to the nearest neighbour on each
//! side and the metal above and below it give one row of the tables per side (`cap.rs` of
//! `sc-extract`). Before the detailed route only the share of the tracks that are occupied is
//! known, so this model takes the expectation of the same rows over a distribution of those
//! pieces. It uses [`Rules::lookup`], so the terms are those of the extractor: fringe and
//! coupling of one row per side, coupling folded into ground.
//!
//! The rules from the fill of the tracks to the pieces, and their assumptions:
//!
//! - **Neighbours.** Every track of the wire's layer, other than the wire's own, is occupied
//!   with probability `p` (the neighbour occupancy), independently of the others and of the
//!   position along the wire. The nearest occupied track on one side is then at `k` tracks with
//!   probability `p (1 - p)^(k - 1)`, the geometric law of the distance to the first success of
//!   independent trials, and its spacing is `k pitch - width` (all wires have the default
//!   width and lie on tracks). No track within `window` tracks (10, the pairing window of
//!   `OpenRCX`) takes the row of the largest spacing of the tables. The two sides have the same
//!   law. Capacitance is linear in the rows, so the expectation over positions along the wire
//!   is the expectation over this law: the tracks need not be occupied along the whole wire.
//!   At `p = 1` every side has its neighbour at the track pitch; at `p = 0` neither side has
//!   one.
//! - **Context.** The metal above or below is what the extractor paints on the pixels of a
//!   layer (its pitch across its tracks, its width along them): a layer `j` covers the wire
//!   with probability equal to the share of its tracks that are occupied, where only signal
//!   wires of a layer that runs across the wire count and every supply wire does. The nearest
//!   covering layer on each side of the wire is the context, so the probability that layer `j`
//!   below is the nearest is `c_j` times the product of `1 - c_i` over the layers between; the
//!   layers are independent. The tables of the context that the extractor uses for a pair of
//!   layers (`Context::candidates`) give the row.
//! - **Left out.** The diagonal term, a wire of the same net as a neighbour, a neighbour of
//!   another width and the context of the neighbour (the pair is read with the row of its
//!   lower wire in the extractor; here both sides have the context of the wire).
//!
//! Work: the rows of a metal are looked up once ([`Expect::new`]); a rate is the mix of the
//! contexts of one metal (at most `M^2` vectors of `window + 1` values) and one dot product.

use crate::model::{Context, Rules};

/// The tracks within which a neighbour pairs with a wire (`cc_model` of `OpenRCX`).
pub const WINDOW_TRACKS: usize = 10;

/// What the model needs to know of a metal: its default width, its track pitch across the
/// tracks and its direction.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MetalGeom {
    /// The default width of a wire in um.
    pub width_um: f64,
    /// The pitch of the tracks in um.
    pub pitch_um: f64,
    /// True when the wires run along x.
    pub horizontal: bool,
}

/// The share of the tracks of a metal that are occupied, each between 0 and 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fill {
    /// Tracks occupied by signal wires.
    pub signal: f64,
    /// Tracks occupied by supply wiring and blockages.
    pub supply: f64,
}

impl Fill {
    /// The share occupied by either, as independent shares.
    #[must_use]
    pub fn total(self) -> f64 {
        1.0 - (1.0 - self.signal.clamp(0.0, 1.0)) * (1.0 - self.supply.clamp(0.0, 1.0))
    }
}

/// The expectation of the rows of the tables over the pieces of a wire (see the module
/// documentation).
#[derive(Clone, Debug)]
pub struct Expect {
    metals: Vec<MetalGeom>,
    window: usize,
    /// Per metal (index `metal - 1`), per below (0 to metal - 1) and above (0 for none, else
    /// the metal): fringe plus coupling in fF/um of one side at `k = 1..=window` tracks and,
    /// last, with no neighbour. All zero for a context without a table.
    rows: Vec<Vec<Vec<Vec<f64>>>>,
    res: Vec<Option<f64>>,
}

impl Expect {
    /// The model of the metals `metals` (lowest first, metal 1 is the first) for `rules`.
    #[must_use]
    pub fn new(rules: &Rules, metals: &[MetalGeom]) -> Self {
        let far = rules.far_um();
        let count = metals.len();
        let mut rows = Vec::with_capacity(count);
        let mut res = Vec::with_capacity(count);
        for (i, g) in metals.iter().enumerate() {
            let metal = u8::try_from(i + 1).unwrap_or(u8::MAX);
            res.push(rules.res_per_um(metal, g.width_um));
            let mut per_below = Vec::with_capacity(i + 1);
            for below in 0..=i {
                let mut per_above = Vec::with_capacity(count - i);
                for above in std::iter::once(0).chain(i + 2..=count) {
                    let b = u8::try_from(below).unwrap_or(u8::MAX);
                    let a = (above > 0).then(|| u8::try_from(above).unwrap_or(u8::MAX));
                    let ctx = Context::candidates(b, a)
                        .into_iter()
                        .find(|c| rules.lookup(metal, *c, g.width_um, far).is_some());
                    let value = |spacing: f64| -> f64 {
                        ctx.and_then(|c| rules.lookup(metal, c, g.width_um, spacing))
                            .map_or(0.0, |r| r.fringe + r.coupling)
                    };
                    let mut v: Vec<f64> = (1..=WINDOW_TRACKS)
                        .map(|k| {
                            #[allow(clippy::cast_precision_loss, reason = "k is at most 10")]
                            let s = (k as f64) * g.pitch_um - g.width_um;
                            value(s.max(0.0).min(far))
                        })
                        .collect();
                    v.push(value(far));
                    per_above.push(v);
                }
                per_below.push(per_above);
            }
            rows.push(per_below);
        }
        Self {
            metals: metals.to_vec(),
            window: WINDOW_TRACKS,
            rows,
            res,
        }
    }

    /// The number of metals.
    #[must_use]
    pub fn metal_count(&self) -> usize {
        self.metals.len()
    }

    /// The geometry of a metal (from 1).
    #[must_use]
    pub fn geom(&self, metal: usize) -> Option<&MetalGeom> {
        self.metals.get(metal.checked_sub(1)?)
    }

    /// The resistance of a wire of the metal (from 1) in kOhm per um, the `RESOVER` value of
    /// the rules at the default width; `None` without a table.
    #[must_use]
    pub fn res_per_um(&self, metal: usize) -> Option<f64> {
        self.res.get(metal.checked_sub(1)?).copied().flatten()
    }

    /// The probability that `layer` covers a wire of `metal`, from its fill.
    fn cover(&self, metal: usize, layer: usize, f: Fill) -> f64 {
        let across = self.metals[layer - 1].horizontal != self.metals[metal - 1].horizontal;
        let signal = if across { f.signal } else { 0.0 };
        Fill {
            signal,
            supply: f.supply,
        }
        .total()
    }

    /// The expected capacitance per um in fF of a wire of `metal` (from 1) whose other tracks
    /// are occupied with probability `neighbour`, with the layers around it filled as `fills`
    /// (index `metal - 1`; missing entries are empty).
    #[must_use]
    pub fn rate(&self, metal: usize, neighbour: f64, fills: &[Fill]) -> f64 {
        let count = self.metals.len();
        if metal == 0 || metal > count {
            return 0.0;
        }
        let at = |l: usize| fills.get(l - 1).copied().unwrap_or_default();
        // The nearest covering layer below (0: none) and above (0: none).
        let mut below = vec![0.0; metal];
        let mut free = 1.0;
        for j in (1..metal).rev() {
            let c = self.cover(metal, j, at(j));
            below[j] = free * c;
            free *= 1.0 - c;
        }
        below[0] = free;
        let mut above = vec![0.0; count - metal + 1];
        let mut free = 1.0;
        for a in metal + 1..=count {
            let c = self.cover(metal, a, at(a));
            above[a - metal] = free * c;
            free *= 1.0 - c;
        }
        above[0] = free;
        // The neighbour law: at k tracks, and none in the window.
        let p = neighbour.clamp(0.0, 1.0);
        let mut weight = Vec::with_capacity(self.window + 1);
        let mut none = 1.0;
        for _ in 0..self.window {
            weight.push(none * p);
            none *= 1.0 - p;
        }
        weight.push(none);
        let rows = &self.rows[metal - 1];
        let mut total = 0.0;
        for (b, pb) in below.iter().enumerate() {
            if *pb == 0.0 {
                continue;
            }
            for (a, pa) in above.iter().enumerate() {
                if *pa == 0.0 {
                    continue;
                }
                let row = &rows[b][a];
                let side: f64 = row.iter().zip(&weight).map(|(g, w)| g * w).sum();
                total += pb * pa * side;
            }
        }
        // Both sides.
        2.0 * total
    }
}
