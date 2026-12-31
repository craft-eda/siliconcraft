//! The expected capacitance per um of a wire before it is routed in detail.
//!
//! The extractor looks a wire up piece by piece: the spacing to the nearest neighbour on each
//! side and the metal above and below it give one row of the tables per side (`cap.rs` of
//! `sc-extract`). Before the detailed route only the share of the tracks that are occupied is
//! known, so this model takes the expectation of the same rows over a distribution of those
//! pieces. It uses [`Rules::lookup`], so the terms are those of the extractor: fringe and
//! coupling of one row per side, coupling folded into ground, and the diagonal fringe of the
//! `DIAGUNDER` tables.
//!
//! The rules from the fill of the tracks to the pieces, and their assumptions:
//!
//! - **Neighbours.** Every track of the wire's layer, other than the wire's own, is occupied
//!   with the probability `p` (the neighbour occupancy), independently of the others and of the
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
//! - **Diagonal.** For each layer `k` above the wire that runs the way the wire does, within
//!   three layers, the part of the wire that no layer up to `k` covers directly is looked up
//!   against the nearest occupied track of `k` that does not cover it, in the order of the
//!   distance, at the gap between the two boxes; the position of the wire against the tracks
//!   of `k` is taken as uniform (4 shifts). A supply wire as target takes its place and gives
//!   no capacitance. The capacitance goes to the target wire, and to the source only where one
//!   overlap carries 0.1 fF, which takes 4 to 7 um of overlap at the rates of the tables; the
//!   model has no overlap lengths and leaves that part out. A wire has the diagonal term as
//!   the target of the layers below, scaled by the ratio of the length per area of the two
//!   layers.
//! - **Left out.** A wire of the same net as a neighbour, a neighbour of another width and the
//!   context of the neighbour (the pair is read with the row of its lower wire in the
//!   extractor; here both sides have the context of the wire).
//!
//! Work: the rows of a metal are looked up once ([`Expect::new`]); a rate is the mix of the
//! contexts of one metal (at most `M^2` vectors of `window + 1` values) and one dot product.

use crate::model::{Context, Rules};

/// The tracks within which a neighbour pairs with a wire (`cc_model` of `OpenRCX`).
pub const WINDOW_TRACKS: usize = 10;

/// The positions of a wire against the tracks of a layer above it that the diagonal term
/// averages over.
const SHIFTS: usize = 4;

/// The largest coupling that is a capacitance of its own, in fF: a diagonal overlap that carries
/// less is given to the target wire only (`-coupling_threshold` of `OpenRCX`).
pub const DIAG_COUPLE_FF: f64 = 0.1;

/// The number of table groups of the capacitance: over the substrate, over a metal, under a
/// metal, between two metals, diagonal.
pub const GROUPS: usize = 5;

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

/// The capacitance per um by table group, in the order over the substrate, over a metal, under
/// a metal, between two metals, diagonal (the groups of `sc-extract`).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TermSums {
    /// The fringe column of each group in fF/um.
    pub fringe: [f64; GROUPS],
    /// The coupling column of each group in fF/um (0 for the diagonal group).
    pub coupling: [f64; GROUPS],
}

impl TermSums {
    /// The sum of all terms.
    #[must_use]
    pub fn total(&self) -> f64 {
        self.fringe.iter().sum::<f64>() + self.coupling.iter().sum::<f64>()
    }

    /// Adds `other` times `scale`.
    pub fn add(&mut self, other: &TermSums, scale: f64) {
        for g in 0..GROUPS {
            self.fringe[g] += scale * other.fringe[g];
            self.coupling[g] += scale * other.coupling[g];
        }
    }
}

/// The group of a context; `None` for the resistance tables.
#[must_use]
pub fn group_of(ctx: Context) -> Option<usize> {
    match ctx {
        Context::ResOver => None,
        Context::Over { below: 0 } => Some(0),
        Context::Over { .. } => Some(1),
        Context::Under { .. } => Some(2),
        Context::OverUnder { .. } => Some(3),
        Context::DiagUnder { .. } => Some(4),
    }
}

/// The rows of one side of a wire in one context: fringe and coupling per um at `k = 1..=window`
/// tracks and, last, with no neighbour.
#[derive(Clone, Debug, Default)]
struct CtxRows {
    group: Option<usize>,
    fringe: Vec<f64>,
    coupling: Vec<f64>,
}

/// The expectation of the rows of the tables over the pieces of a wire (see the module
/// documentation).
#[derive(Clone, Debug)]
pub struct Expect {
    rules: Rules,
    metals: Vec<MetalGeom>,
    window: usize,
    /// Per metal (index `metal - 1`), per below (0 to metal - 1) and above (0 for none, else
    /// the metal). Empty rows for a context without a table.
    rows: Vec<Vec<Vec<CtxRows>>>,
    res: Vec<Option<f64>>,
}

impl Expect {
    /// The model of the metals `metals` (lowest first, metal 1 is the first) for `rules`.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "below, above, spacing, fringe and coupling of a row"
    )]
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
                    let value = |spacing: f64| -> (f64, f64) {
                        ctx.and_then(|c| rules.lookup(metal, c, g.width_um, spacing))
                            .map_or((0.0, 0.0), |r| (r.fringe, r.coupling))
                    };
                    let mut cr = CtxRows {
                        group: ctx.and_then(group_of),
                        ..CtxRows::default()
                    };
                    for k in 1..=WINDOW_TRACKS {
                        #[allow(clippy::cast_precision_loss, reason = "k is at most 10")]
                        let s = (k as f64) * g.pitch_um - g.width_um;
                        let (f, c) = value(s.max(0.0).min(far));
                        cr.fringe.push(f);
                        cr.coupling.push(c);
                    }
                    let (f, c) = value(far);
                    cr.fringe.push(f);
                    cr.coupling.push(c);
                    per_above.push(cr);
                }
                per_below.push(per_above);
            }
            rows.push(per_below);
        }
        Self {
            rules: rules.clone(),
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

    /// The probability of the nearest covering layer below the wire (index 0: none, else the
    /// metal) and above it (index 0: none, else the metal less `metal`).
    #[must_use]
    pub fn cover_law(&self, metal: usize, fills: &[Fill]) -> (Vec<f64>, Vec<f64>) {
        let count = self.metals.len();
        let at = |l: usize| fills.get(l - 1).copied().unwrap_or_default();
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
        (below, above)
    }

    /// The law of the nearest neighbour on one side: the probability of it at `k = 1..=window`
    /// tracks (index `k - 1`) and, last, of none in the window.
    #[must_use]
    pub fn neighbour_law(&self, neighbour: f64) -> Vec<f64> {
        let p = neighbour.clamp(0.0, 1.0);
        let mut weight = Vec::with_capacity(self.window + 1);
        let mut none = 1.0;
        for _ in 0..self.window {
            weight.push(none * p);
            none *= 1.0 - p;
        }
        weight.push(none);
        weight
    }

    /// The probability of each table group of the context of a wire (over the substrate, over
    /// a metal, under a metal, between two metals) as the rows resolve it.
    #[must_use]
    pub fn context_law(&self, metal: usize, fills: &[Fill]) -> [f64; 4] {
        let mut out = [0.0; 4];
        if metal == 0 || metal > self.metals.len() {
            return out;
        }
        let (below, above) = self.cover_law(metal, fills);
        for (b, pb) in below.iter().enumerate() {
            for (a, pa) in above.iter().enumerate() {
                if let Some(g) = self.rows[metal - 1][b][a].group
                    && g < 4
                {
                    out[g] += pb * pa;
                }
            }
        }
        out
    }

    /// The capacitance per um in fF of a wire of `metal` of each of the four wire table groups
    /// (both sides, fringe plus coupling) for a neighbour law `weights` (see
    /// [`Expect::neighbour_law`]), averaged over the contexts of the group by the cover law of
    /// `fills`. A group no context of which can occur has the plain mean of its contexts. For
    /// the comparison of the model with the extraction by group.
    #[must_use]
    pub fn group_rates(&self, metal: usize, fills: &[Fill], weights: &[f64]) -> [f64; 4] {
        let mut out = [0.0; 4];
        if metal == 0 || metal > self.metals.len() {
            return out;
        }
        let (below, above) = self.cover_law(metal, fills);
        let mut mass = [0.0; 4];
        let mut plain = [0.0; 4];
        let mut count = [0.0; 4];
        let mut plain_sum = [0.0; 4];
        for (b, pb) in below.iter().enumerate() {
            for (a, pa) in above.iter().enumerate() {
                let row = &self.rows[metal - 1][b][a];
                let Some(g) = row.group.filter(|g| *g < 4) else {
                    continue;
                };
                let side: f64 = row
                    .fringe
                    .iter()
                    .zip(&row.coupling)
                    .zip(weights)
                    .map(|((f, c), w)| (f + c) * w)
                    .sum();
                out[g] += 2.0 * pb * pa * side;
                mass[g] += pb * pa;
                plain_sum[g] += 2.0 * side;
                count[g] += 1.0;
            }
        }
        for g in 0..4 {
            plain[g] = if count[g] > 0.0 {
                plain_sum[g] / count[g]
            } else {
                0.0
            };
            out[g] = if mass[g] > 0.0 {
                out[g] / mass[g]
            } else {
                plain[g]
            };
        }
        out
    }

    /// The expected capacitance per um in fF of a wire of `metal` (from 1) whose other tracks
    /// are occupied with probability `neighbour`, with the layers around it filled as `fills`
    /// (index `metal - 1`; missing entries are empty).
    #[must_use]
    pub fn rate(&self, metal: usize, neighbour: f64, fills: &[Fill]) -> f64 {
        self.terms(metal, neighbour, fills).total()
    }

    /// The expected capacitance per um of a wire by table group, the diagonal term included
    /// (see the module documentation).
    #[must_use]
    pub fn terms(&self, metal: usize, neighbour: f64, fills: &[Fill]) -> TermSums {
        let mut out = TermSums::default();
        if metal == 0 || metal > self.metals.len() {
            return out;
        }
        let (below, above) = self.cover_law(metal, fills);
        let weight = self.neighbour_law(neighbour);
        let rows = &self.rows[metal - 1];
        for (b, pb) in below.iter().enumerate() {
            if *pb == 0.0 {
                continue;
            }
            for (a, pa) in above.iter().enumerate() {
                if *pa == 0.0 {
                    continue;
                }
                let row = &rows[b][a];
                let Some(g) = row.group else { continue };
                let fr: f64 = row.fringe.iter().zip(&weight).map(|(v, w)| v * w).sum();
                let cc: f64 = row.coupling.iter().zip(&weight).map(|(v, w)| v * w).sum();
                // Both sides.
                out.fringe[g] += 2.0 * pb * pa * fr;
                out.coupling[g] += 2.0 * pb * pa * cc;
            }
        }
        if self.rules.diag_model {
            out.fringe[GROUPS - 1] += self.diagonal(metal, fills);
        }
        out
    }

    /// The expected diagonal fringe per um of a wire of `metal` as the target of the layers below
    /// that run its way.
    fn diagonal(&self, metal: usize, fills: &[Fill]) -> f64 {
        let at = |l: usize| fills.get(l - 1).copied().unwrap_or_default();
        let mut total = 0.0;
        // As the target of the layers below: the capacitance of their wires that a signal
        // wire of this metal takes, per um of this metal's signal wire.
        let (pk, signal) = (self.metals[metal - 1].pitch_um, at(metal).signal);
        if signal > 1e-9 {
            for l in metal.saturating_sub(3).max(1)..metal {
                if self.metals[l - 1].horizontal == self.metals[metal - 1].horizontal {
                    let ratio = (at(l).total() / self.metals[l - 1].pitch_um) / (signal / pk);
                    total += ratio * self.diag_source(l, metal, fills);
                }
            }
        }
        total
    }

    /// The diagonal fringe per um that a wire of `metal` has as the source of each layer above
    /// it that runs its way (within three layers): `(layer, rate)` in fF per um. It reaches the
    /// wire only where one overlap carries [`DIAG_COUPLE_FF`].
    #[must_use]
    pub fn diag_as_source(&self, metal: usize, fills: &[Fill]) -> Vec<(usize, f64)> {
        let mut out = Vec::new();
        if !self.rules.diag_model || metal == 0 || metal > self.metals.len() {
            return out;
        }
        for k in metal + 1..=(metal + 3).min(self.metals.len()) {
            if self.metals[k - 1].horizontal == self.metals[metal - 1].horizontal {
                out.push((k, self.diag_source(metal, k, fills)));
            }
        }
        out
    }

    /// The overlap in um that a diagonal block of a wire of `metal` needs to carry
    /// [`DIAG_COUPLE_FF`] at the rate of its nearest gap: the length from which the source wire
    /// has the capacitance. 0 for a metal with no layer above that runs its way.
    #[must_use]
    pub fn source_overlap_um(&self, metal: usize) -> f64 {
        if !self.rules.diag_model || metal == 0 || metal > self.metals.len() {
            return 0.0;
        }
        for k in metal + 1..=(metal + 3).min(self.metals.len()) {
            if self.metals[k - 1].horizontal == self.metals[metal - 1].horizontal {
                let mut fills = vec![Fill::default(); self.metals.len()];
                fills[k - 1].signal = 1.0;
                let rate = self.diag_source(metal, k, &fills);
                if rate > 0.0 {
                    return DIAG_COUPLE_FF / rate;
                }
            }
        }
        0.0
    }

    /// The diagonal fringe per um of a wire of `metal` to the wires of layer `k` above it (the
    /// part of it that no layer up to `k` covers directly, against the nearest occupied track
    /// of `k` that is not over it, by the gap of the boxes, over four positions of the wire
    /// against the tracks of `k`), the capacitance of the signal wires only.
    fn diag_source(&self, metal: usize, k: usize, fills: &[Fill]) -> f64 {
        let at = |l: usize| fills.get(l - 1).copied().unwrap_or_default();
        let Some(m_idx) = u8::try_from(metal).ok() else {
            return 0.0;
        };
        let Some(k_idx) = u8::try_from(k).ok() else {
            return 0.0;
        };
        let mut white = 1.0;
        for i in metal + 1..=k {
            white *= 1.0 - self.cover(metal, i, at(i));
        }
        let fk = at(k);
        let occupied = fk.total();
        if white <= 0.0 || occupied <= 0.0 {
            return 0.0;
        }
        let signal_share = fk.signal.clamp(0.0, 1.0) * (1.0 - fk.supply.clamp(0.0, 1.0)) / occupied;
        let (w, pk, wk) = (
            self.metals[metal - 1].width_um,
            self.metals[k - 1].pitch_um,
            self.metals[k - 1].width_um,
        );
        let half = f64::midpoint(w, wk);
        let mut sum = 0.0;
        for s in 0..SHIFTS {
            #[allow(clippy::cast_precision_loss, reason = "a count of four")]
            let shift = ((s as f64 + 0.5) / SHIFTS as f64 - 0.5) * pk;
            // The tracks of `k` by distance from the wire, those that cover it left out.
            let mut dist: Vec<f64> = (-3..=3_i32)
                .map(|j| (f64::from(j) * pk - shift).abs())
                .filter(|d| *d >= half)
                .collect();
            dist.sort_by(f64::total_cmp);
            let mut first = occupied;
            let mut keep = 1.0 - occupied;
            let mut part = 0.0;
            for d in dist {
                let gap = d - half;
                if let Some(r) =
                    self.rules
                        .lookup(m_idx, Context::DiagUnder { above: k_idx }, w, gap.max(0.0))
                {
                    part += first * r.fringe;
                }
                first = keep * occupied;
                keep *= 1.0 - occupied;
            }
            sum += part;
        }
        #[allow(clippy::cast_precision_loss, reason = "a count of four")]
        let mean = sum / SHIFTS as f64;
        white * mean * signal_share
    }
}
