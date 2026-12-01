//! The cost of wire and vias: the [`CostModel`] trait and its implementations,
//! [`LogisticCost`] (the start) and [`NthuCost`] (rip-up and reroute).
//!
//! Costs are integers. A wire costs its length in DBU times a multiplier in 1/256
//! ([`UNIT`]); a via level costs a fixed amount in the same unit. The multiplier of a `GCell`
//! on a layer depends on the free tracks left there, `f = capacity - demand` in tracks, through
//! a lookup table, so nonlinear terms stay exact and cheap.
//!
//! [`LogisticCost`] has the logistic form of the resource cost of CUGR (J. Liu, C.-W. Pui,
//! F. Wang, E. F. Y. Young, "CUGR: Detailed-Routability-Driven 3D Global Routing with
//! Probabilistic Resource Model", DAC 2020, doi 10.1109/DAC18072.2020.9218646): the cost of a
//! wire rises smoothly as its `GCell` runs out of free tracks, `1 + w / (1 + exp(s f))` per
//! unit of length. Its constants `w`, `s` and the via cost are our own (knobs
//! `route.estimate.congestion_weight`, `slope` and `via_gcells`), not the paper's.
//!
//! A term per layer, the same for every `GCell`, adds what a length of wire costs for its
//! resistance (knob `route.estimate.layer_r_weight`). It takes the layer resistance of the timing
//! cost of a segment in layer assignment (D. Liu, B. Yu, S. Chowdhury, D. Z. Pan, "Incremental
//! Layer Assignment for Critical Path Timing", DAC 2016, doi 10.1145/2897937.2898033, Eqn. (2))
//! and leaves out the capacitance: the cost is for every net, not for critical ones, and it is
//! what makes a long wire pay for the via stack to an upper layer. Without it every layer costs
//! the same per length, so the lowest layers win until they are full.

/// The unit of a multiplier: 256 is a cost of 1 per DBU of wire.
pub const UNIT: u32 = 256;

/// The steps of the table per track: the free tracks are looked up in quarter tracks.
const STEPS_PER_TRACK: i64 = 4;

/// The table covers `-SPAN..=SPAN` free tracks; beyond it the end value holds.
const SPAN: i64 = 64;

/// The fractional bits of a track in the capacity map (1/256 track).
const TRACK_FRAC: u32 = sc_grid::capacity::TRACK_FRAC_BITS;

/// The multiplier of a `GCell` and layer with no track at all (an obstruction covers it) in
/// [`LogisticCost`]: the largest a `u32` holds, as [`NthuCost`] holds its own cost there, so
/// that a wire there costs more than any detour through `GCell`s with tracks and a search
/// takes one only when its pins leave no other way.
///
/// The published costs have no finite value there: the expected overflow of CUGR (eq. (4b),
/// demand over capacity) and the `((d + 1) / c)^5` of NTHU-Route 2.0 (eq. (8)) grow without
/// bound as the capacity `c` goes to 0, and NCTU-GR 2.0 sends a net round the grid edges that
/// cross obstacles through a via to another layer (TCAD 2013, p. 717, Fig. 6). The value is
/// held finite, so a net with a pin inside a blocked region still connects: the search pays
/// it for the `GCell`s it cannot avoid and takes the route with the fewest of them.
pub const BLOCKED_UNIT: u32 = u32::MAX;

/// The cost of routing resources.
///
/// The determinism contract: every method is a pure function of its arguments, so a route
/// does not depend on the thread count or on the order in which nets are costed.
pub trait CostModel: Send + Sync {
    /// The multiplier of one DBU of wire on `layer` in a `GCell` with `tracks` free tracks
    /// (1/256 track) of length `along` DBU that already holds `demand` DBU of wire and has
    /// the history `history` (in [`UNIT`] per overflowed iteration, 0 outside rip-up and
    /// reroute). The scale of a model is its own: [`UNIT`] for [`LogisticCost`], 2^16 for
    /// [`NthuCost`]; [`CostModel::via`], [`CostModel::max_step`], [`CostModel::max_unit`] and
    /// [`CostModel::min_unit`] are in the same scale.
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32, history: u32) -> u32;

    /// The cost of one via level, in DBU times the scale of the model.
    fn via(&self) -> u64;

    /// The least multiplier [`CostModel::wire_unit`] returns for any layer, edge and state: the
    /// search heuristic prices every DBU of distance at it, so it must not exceed a step.
    fn min_unit(&self) -> u32 {
        UNIT
    }

    /// The largest cost one step of a route can add: one `GCell` of wire of length `along`
    /// at the highest multiplier, or one via level. A search with a bucket queue sizes its
    /// ring by it.
    fn max_step(&self, along: i64) -> u64;

    /// The largest multiplier [`CostModel::wire_unit`] returns. A step at it is counted as
    /// saturated.
    fn max_unit(&self) -> u32;
}

/// The logistic cost of the module docs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogisticCost {
    /// The multiplier per quarter track of free tracks, from `-SPAN` to `SPAN` tracks.
    table: Vec<u32>,
    via: u64,
    /// What one DBU of wire costs more on each layer, in 1/[`UNIT`]; empty for none.
    layer_extra: Vec<u32>,
}

impl LogisticCost {
    /// The table for the weight `w` and the slope `s` per track, and a via that costs as
    /// much as `via_dbu` DBU of wire at the multiplier [`UNIT`].
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "the notation of the formula")]
    pub fn new(w: f64, s: f64, via_dbu: u64) -> LogisticCost {
        let n = 2 * SPAN * STEPS_PER_TRACK + 1;
        let table = (0..n)
            .map(|k| {
                #[allow(clippy::cast_precision_loss, reason = "small table indices")]
                let f = (k - SPAN * STEPS_PER_TRACK) as f64 / STEPS_PER_TRACK as f64;
                // `libm` gives the same bits on every host.
                let m = f64::from(UNIT) * (1.0 + w / (1.0 + libm::exp(s * f)));
                // Finite and at least UNIT: w >= 0; capped below u32::MAX.
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "rounded and clamped to the u32 range"
                )]
                let v = m
                    .round_ties_even()
                    .clamp(f64::from(UNIT), f64::from(u32::MAX)) as u32;
                v
            })
            .collect();
        LogisticCost {
            table,
            via: via_dbu.saturating_mul(u64::from(UNIT)),
            layer_extra: Vec::new(),
        }
    }

    /// The cost with `extra` in 1/[`UNIT`] per DBU of wire on each layer. The term depends on the
    /// layer only, so the start costs still depend on the capacity alone.
    #[must_use]
    pub fn with_layer_extra(mut self, extra: Vec<u32>) -> LogisticCost {
        self.layer_extra = extra;
        self
    }

    /// The term per layer, in 1/[`UNIT`] per DBU of wire; empty for none.
    #[must_use]
    pub fn layer_extra(&self) -> &[u32] {
        &self.layer_extra
    }

    fn extra(&self, layer: usize) -> u32 {
        self.layer_extra.get(layer).copied().unwrap_or(0)
    }

    /// The multiplier at `free` free tracks in 1/256 track.
    #[must_use]
    pub fn multiplier(&self, free: i64) -> u32 {
        let q = free.div_euclid(1 << (TRACK_FRAC - 2));
        let half = SPAN * STEPS_PER_TRACK;
        let k = (q.clamp(-half, half) + half).unsigned_abs();
        #[allow(clippy::cast_possible_truncation, reason = "a small table index")]
        self.table[k as usize]
    }
}

impl CostModel for LogisticCost {
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32, _history: u32) -> u32 {
        // No track at all: an obstruction, whatever the demand.
        if tracks == 0 {
            return BLOCKED_UNIT;
        }
        // Demand in 1/256 track: DBU of wire over the length of the GCell along the tracks.
        let used = (i64::from(demand) << TRACK_FRAC) / along.max(1);
        self.multiplier(i64::from(tracks) - used)
            .saturating_add(self.extra(layer))
    }

    fn via(&self) -> u64 {
        self.via
    }

    fn max_step(&self, along: i64) -> u64 {
        let top = self.max_unit();
        (u64::from(top) * along.max(0).unsigned_abs()).max(self.via)
    }

    fn max_unit(&self) -> u32 {
        BLOCKED_UNIT
    }
}

/// The scale of [`NthuCost`]: a multiplier of 2^16 is a cost of 1 per DBU, the unit of the
/// paper's `b + h p`.
pub const NTHU_ONE: u32 = 1 << 16;

/// The largest multiplier of [`NthuCost`]: `u32::MAX`, a paper cost of 65536 per DBU (the paper
/// has no cap). A higher cost is held at it, and the search counts such steps.
pub const NEGOTIATED_MAX_UNIT: u32 = u32::MAX;

/// The largest history of a `GCell` on a layer, in 1/[`UNIT`] per overflowed iteration: 2^12
/// iterations of overflow.
pub const MAX_HISTORY: u32 = 1 << 20;

/// The fixed point of the ratio table: the ratio `(d + 1) / c` in steps of 1/1024.
const RATIO_STEPS: u64 = 1024;

/// The ratio at which the table ends; above it the end value holds. At 16 the fifth power is
/// 2^20, above [`NEGOTIATED_MAX_UNIT`] for every history.
const RATIO_MAX: u64 = 16;

/// The fraction bits of the fifth power in the ratio table, and 2 to their power.
const POW_BITS: u32 = 32;
const POW_SCALE: f64 = 4_294_967_296.0;

/// The fraction bits of the per-history factor of an iteration, and 2 to their power.
const FACTOR_BITS: u32 = 16;
const FACTOR_SCALE: f64 = 65_536.0;

/// The exponent `k1` of the penalty `((d + 1) / c)^k1`: NTHU-Route 2.0 sets it to 5 (Y.-J.
/// Chang, Y.-T. Lee, J.-R. Gao, P.-C. Wu, T.-C. Wang, "NTHU-Route 2.0: A Robust Global Router
/// for Modern Designs", IEEE TCAD 29(12), 2010, doi 10.1109/TCAD.2010.2061590, p. 1935, eq.
/// (8)).
const K1: i32 = 5;

/// The `k2` of the amplifier `f` of the penalty: without the adjustment `f` is at most
/// `k2 / (k2 - 1)`, which is 3 for 1.5, and with it at most `(k2 + adj) / (k2 + adj - 1)` (TCAD
/// 2010, p. 1938, after eq. (12) and eq. (13)).
const K2: f64 = 1.5;

/// The weight `k3` of the adjustment `adj(i) = k3 b(i)` of `k2`: 3 (TCAD 2010, p. 1938, eq. (14)
/// and the text after it).
const K3: f64 = 3.0;

/// The `beta` of the base cost `b(i) = 1 - exp(-beta exp(-gamma i))`: 5 (TCAD 2010, p. 1937, eq.
/// (10) and the text after it).
const BETA: f64 = 5.0;

/// The `gamma` of the base cost: 0.1 (TCAD 2010, p. 1937, eq. (10)).
const GAMMA: f64 = 0.1;

/// The fifth power of the ratio `r = k / 1024`, for `k` from 0 to `RATIO_MAX * 1024 + 1`, with
/// [`POW_BITS`] fraction bits. The same on every host: `libm`.
fn ratio_table() -> &'static [u64] {
    static TABLE: std::sync::OnceLock<Vec<u64>> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        (0..=RATIO_MAX * RATIO_STEPS + 1)
            .map(|k| {
                #[allow(clippy::cast_precision_loss, reason = "small table indices")]
                let r = k as f64 / RATIO_STEPS as f64;
                let v = libm::pow(r, f64::from(K1)) * POW_SCALE;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "finite, at most 2^52"
                )]
                let v = v.round_ties_even() as u64;
                v
            })
            .collect()
    })
}

/// The cost of NTHU-Route 2.0 (TCAD 2010, pp. 1935 to 1938), the history-based form of
/// `PathFinder` (L. `McMurchie`, C. Ebeling, FPGA 1995, doi 10.1145/201310.201328): an edge and
/// layer costs `b + h p + vc` per DBU of wire in iteration `i` (from 1), with
///
/// - `b(i) = 1 - exp(-5 exp(-0.1 i))`, the base cost (eq. (10)), which falls with the
///   iteration so that late iterations take detours over overflow;
/// - `h`, the history: 1 at the first iteration, plus 1 for every earlier iteration that ended
///   with the edge and layer overflowed (eq. (7));
/// - `p = ((d + 1) / c)^5 f(h, i)`, with `d` the demand and `c` the capacity in tracks (eqs.
///   (8) and (11));
/// - `f(h, i) = i (k2 + adj) / (i (k2 + adj) - (h - 1))`, `adj = k3 b(i)`, `k2 = 1.5`,
///   `k3 = 3` (eqs. (13), (14)), which amplifies `p` as the history grows;
/// - `vc = v c b` for a via (eq. (15)), `v c` being the cost of a via in wire.
///
/// The costs are in the units of the paper, in fixed point with 16 fraction bits
/// ([`NTHU_ONE`] is 1 per DBU), and not divided by `b(i)`. `b(i)` falls below one fixed point
/// step (2^-16) from iteration 126 on and is held at that step, so the cheapest wire step costs
/// at least one step and the search heuristic, the distance times that least multiplier
/// ([`CostModel::min_unit`]), stays a lower bound at every iteration. Costs are held at
/// [`NEGOTIATED_MAX_UNIT`], a paper cost of 65536 per DBU, which `h p` reaches at a ratio
/// `(d + 1) / c` of about 3.6 at a history of 60 and iteration 90: an edge full by one wire and
/// an edge over by 2 to 3 times its capacity still cost different amounts.
///
/// The term per layer of the estimate (the resistance weight, in 1/[`UNIT`] of the cost of an
/// empty wire) multiplies `b(i)`: a layer with the term `e` costs `b (1 + e / UNIT)` where the
/// penalty is nil. It keeps its ratio to the empty wire, which the paper has no term for.
///
/// Integer and the same on every host: the table of the fifth power of the ratio is built with
/// `libm`, and the factor per history count of the iteration as well; a call looks both up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NthuCost {
    iteration: u32,
    /// `b(i)` in 1/[`NTHU_ONE`], at least 1.
    base: u32,
    /// `h f(h, i)` in [`NTHU_ONE`] with [`FACTOR_BITS`] fraction bits, for the history count
    /// `h - 1` from 0 to `iteration`.
    factor: Vec<u64>,
    via: u64,
    /// What one DBU of wire costs more on each layer, in 1/[`UNIT`] of `b`; empty for none.
    layer_extra: Vec<u32>,
}

impl NthuCost {
    /// The cost of iteration `iteration` (from 1) over `base`: its via cost and its term per
    /// layer.
    #[must_use]
    #[allow(clippy::many_single_char_names, reason = "the notation of the paper")]
    pub fn new(base: &LogisticCost, iteration: u32) -> NthuCost {
        let i = f64::from(iteration.max(1));
        let b = 1.0 - libm::exp(-BETA * libm::exp(-GAMMA * i));
        let ik = i * (K2 + K3 * b);
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "between 1 and 2^16"
        )]
        let b_fixed = (b * f64::from(NTHU_ONE))
            .round_ties_even()
            .clamp(1.0, f64::from(NTHU_ONE)) as u32;
        let factor = (0..=iteration.max(1))
            .map(|past| {
                let h = f64::from(past);
                let f = ik / (ik - h);
                let v = (h + 1.0) * f * f64::from(NTHU_ONE) * FACTOR_SCALE;
                #[allow(
                    clippy::cast_possible_truncation,
                    clippy::cast_sign_loss,
                    reason = "clamped to 1e18 first"
                )]
                let v = v.round_ties_even().clamp(0.0, 1.0e18) as u64;
                v
            })
            .collect();
        let via = u64::try_from(u128::from(base.via()) * u128::from(b_fixed) / u128::from(UNIT))
            .unwrap_or(u64::MAX);
        NthuCost {
            iteration,
            base: b_fixed,
            factor,
            via,
            layer_extra: base.layer_extra().to_vec(),
        }
    }

    /// The iteration of the cost.
    #[must_use]
    pub fn iteration(&self) -> u32 {
        self.iteration
    }

    /// The fifth power of the ratio `num / den` with [`POW_BITS`] fraction bits, linear between
    /// the steps of the table, held at the end of it.
    fn ratio5(num: u64, den: u64) -> u64 {
        let table = ratio_table();
        let end = RATIO_MAX * RATIO_STEPS;
        // The ratio in 1/2^20: the steps of the table are 2^10 apart.
        let r = if den == 0 {
            end << 10
        } else {
            u64::try_from(((u128::from(num) << 20) / u128::from(den)).min(u128::from(end << 10)))
                .unwrap_or(end << 10)
        };
        let (k, frac) = ((r >> 10) as usize, r & 1023);
        let (lo, hi) = (table[k], table[(k + 1).min(table.len() - 1)]);
        lo + (((hi - lo) * frac) >> 10)
    }
}

impl CostModel for NthuCost {
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32, history: u32) -> u32 {
        // Demand in 1/256 track: DBU of wire over the length of the `GCell` along the tracks.
        let used = (i64::from(demand) << TRACK_FRAC) / along.max(1);
        let num = (used + (1 << TRACK_FRAC)).unsigned_abs();
        let r5 = Self::ratio5(num, u64::from(tracks));
        // The history count: whole overflowed iterations, held at the table.
        let past = (history.min(MAX_HISTORY) / UNIT) as usize;
        let f = self.factor[past.min(self.factor.len() - 1)];
        let term = (u128::from(f) * u128::from(r5)) >> (POW_BITS + FACTOR_BITS);
        let extra = u128::from(self.base)
            * u128::from(self.layer_extra.get(layer).copied().unwrap_or(0))
            / u128::from(UNIT);
        let v = u128::from(self.base)
            .saturating_add(extra)
            .saturating_add(term);
        u32::try_from(v.min(u128::from(NEGOTIATED_MAX_UNIT))).unwrap_or(NEGOTIATED_MAX_UNIT)
    }

    fn via(&self) -> u64 {
        self.via
    }

    fn min_unit(&self) -> u32 {
        self.base
    }

    fn max_step(&self, along: i64) -> u64 {
        (u64::from(NEGOTIATED_MAX_UNIT) * along.max(0).unsigned_abs()).max(self.via)
    }

    fn max_unit(&self) -> u32 {
        NEGOTIATED_MAX_UNIT
    }
}

/// The multiplier of an edge that one more wire would overflow in [`RefineCost`]: 4096 times
/// that of a free edge ([`UNIT`]), so one step over an overflowed edge costs as much as 4096
/// steps over free ones.
pub const REFINE_OVER: u32 = 1 << 20;

/// The cost of the refinement stage of NTHU-Route 2.0 (TCAD 2010, p. 1934): an edge costs 1 if it
/// has overflow and 0 otherwise. A free edge of the paper costs 0, which leaves the length of a
/// path undecided; here a free edge costs [`UNIT`] per DBU of wire (the term of the layer
/// added, as in [`NthuCost`]) and an edge that one more wire would overflow [`REFINE_OVER`]
/// per DBU, so the search finds a path with the fewest overflowed edges and, among those, the
/// shortest (proposed: the tie-break and the factor are ours). An edge with no track costs
/// [`BLOCKED_UNIT`], as in every cost: the paper's test counts it as one overflowed edge, so a
/// path across a macro would cost as many units as a detour of the same count of overflowed
/// edges round it. The via costs what it does in the base. The history plays no part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefineCost {
    via: u64,
    layer_extra: Vec<u32>,
}

impl RefineCost {
    /// The cost over `base`: its via cost and its term per layer.
    #[must_use]
    pub fn new(base: &LogisticCost) -> RefineCost {
        RefineCost {
            via: base.via(),
            layer_extra: base.layer_extra().to_vec(),
        }
    }
}

impl CostModel for RefineCost {
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32, _history: u32) -> u32 {
        // No track at all: a wall, priced as in the other costs, so the stage does not trade
        // a crossing of a wall for a detour over overflowed edges.
        if tracks == 0 {
            return BLOCKED_UNIT;
        }
        let used = (i64::from(demand) << TRACK_FRAC) / along.max(1);
        if used + (1 << TRACK_FRAC) > i64::from(tracks) {
            REFINE_OVER
        } else {
            UNIT.saturating_add(self.layer_extra.get(layer).copied().unwrap_or(0))
        }
    }

    fn via(&self) -> u64 {
        self.via
    }

    fn min_unit(&self) -> u32 {
        UNIT
    }

    fn max_step(&self, along: i64) -> u64 {
        (u64::from(REFINE_OVER) * along.max(0).unsigned_abs()).max(self.via)
    }

    /// The cost of a wall ([`BLOCKED_UNIT`]): only a step over a wall counts as saturated.
    fn max_unit(&self) -> u32 {
        BLOCKED_UNIT
    }
}

#[cfg(test)]
mod tests {
    use super::{
        BLOCKED_UNIT, CostModel, LogisticCost, NEGOTIATED_MAX_UNIT, NTHU_ONE, NthuCost, UNIT,
    };

    #[test]
    fn the_multiplier_falls_with_free_tracks() {
        let c = LogisticCost::new(4.0, 1.0, 0);
        // f = 0: 1 + 4 / 2 = 3.
        assert_eq!(c.multiplier(0), 3 * UNIT);
        // Far above: 1; far below: 1 + w.
        assert_eq!(c.multiplier(1000 << 8), UNIT);
        assert_eq!(c.multiplier(-1000 << 8), 5 * UNIT);
        // Monotone.
        let mut last = u32::MAX;
        for f in -300..300 {
            let m = c.multiplier(f << 6);
            assert!(m <= last);
            last = m;
        }
        // Two free tracks: 1 + 4 / (1 + e^2) = 1.4768..., times 256 is 378.06.
        assert_eq!(c.multiplier(2 << 8), 378);
    }

    #[test]
    fn the_unit_counts_demand_in_tracks() {
        let c = LogisticCost::new(4.0, 1.0, 7);
        // Four free tracks of a 100 DBU GCell, 400 DBU of wire in it: none left.
        assert_eq!(c.wire_unit(0, 4 << 8, 100, 400, 0), 3 * UNIT);
        assert_eq!(c.via(), 7 * u64::from(UNIT));
        assert_eq!(c.max_step(100), u64::from(BLOCKED_UNIT) * 100);
    }

    #[test]
    fn the_term_of_a_layer_adds_to_the_unit_and_to_the_bounds() {
        let c = LogisticCost::new(4.0, 1.0, 7).with_layer_extra(vec![100, 0]);
        // Free tracks far above: 1 + the term of the layer; a layer beyond the list has none.
        assert_eq!(c.wire_unit(0, 100 << 8, 100, 0, 0), UNIT + 100);
        assert_eq!(c.wire_unit(1, 100 << 8, 100, 0, 0), UNIT);
        assert_eq!(c.wire_unit(2, 100 << 8, 100, 0, 0), UNIT);
        // No free track: 1 + 4 / 2 + the term.
        assert_eq!(c.wire_unit(0, 4 << 8, 100, 400, 0), 3 * UNIT + 100);
        // The largest step and multiplier are those of a GCell with no track.
        assert_eq!(c.wire_unit(0, 0, 100, 0, 0), BLOCKED_UNIT);
        assert_eq!(c.max_unit(), BLOCKED_UNIT);
        assert_eq!(c.max_step(100), u64::from(BLOCKED_UNIT) * 100);
        // The negotiated cost scales the term of the layer with its base cost b and the via of
        // its base with b (eq. (15)): the ratios to the empty wire stay.
        let n = NthuCost::new(&c, 1);
        let b = n.min_unit();
        assert_eq!(n.wire_unit(0, 100 << 8, 100, 0, 0), b + b * 100 / UNIT);
        assert_eq!(n.wire_unit(1, 100 << 8, 100, 0, 0), b);
        assert_eq!(n.via(), 7 * u64::from(b));
    }

    /// The cost of NTHU-Route 2.0 in floating point, written from the equations of the paper
    /// (TCAD 2010, eqs. (7), (8), (10), (13), (14)), in units of one DBU of wire. `past` is
    /// `h - 1`, `d` and `c` are in wires.
    #[allow(clippy::many_single_char_names, reason = "the notation of the paper")]
    fn reference(i: f64, past: f64, d: f64, c: f64) -> f64 {
        let b = 1.0 - (-5.0 * (-0.1 * i).exp()).exp();
        let adj = 3.0 * b;
        let f = i * (1.5 + adj) / (i * (1.5 + adj) - past);
        let p = ((d + 1.0) / c).powi(5) * f;
        b + (past + 1.0) * p
    }

    /// The cost of one DBU of wire on a `GCell` of 100 DBU with `c` tracks, `d` wires and
    /// `past` overflowed iterations, in units of the paper.
    fn nthu_at(i: u32, past: u32, d: u32, c: u32) -> f64 {
        let n = NthuCost::new(&LogisticCost::new(0.0, 1.0, 5), i);
        f64::from(n.wire_unit(0, c << 8, 100, d * 100, past * UNIT)) / f64::from(NTHU_ONE)
    }

    #[test]
    fn the_nthu_cost_is_the_published_form() {
        // (iteration, past overflowed iterations, wires, tracks): below, at and above capacity,
        // early and late, none and many past overflows; none reach the cap.
        for (i, past, d, c) in [
            (1, 0, 9, 10),
            (10, 4, 3, 4),
            (20, 19, 1, 4),
            (60, 30, 11, 10),
            (5, 2, 0, 3),
            (30, 12, 6, 5),
            (2, 1, 2, 2),
            (90, 60, 3, 4),
            (100, 70, 1, 4),
            (120, 90, 0, 2),
        ] {
            let want = reference(f64::from(i), f64::from(past), f64::from(d), f64::from(c));
            let got = nthu_at(i, past, d, c);
            assert!(
                (got - want).abs() <= 0.002 * want + 2.0 / 65536.0,
                "i {i} past {past} d {d} c {c}: {got} against {want}"
            );
        }
    }

    #[test]
    fn late_in_a_run_a_full_edge_and_one_far_over_cost_different_amounts() {
        // At iteration 90 the base cost is 0.00062. Held at 65536 times it, as a cost divided by
        // the base would be, both edges would cost the same; in the units of the paper they
        // differ by the fifth power of the ratio, about 525 times.
        let full = nthu_at(90, 60, 3, 4);
        let over = nthu_at(90, 60, 13, 4);
        assert!(full > 100.0 && over < 65535.0, "{full} {over}");
        assert!(over > 100.0 * full, "{full} {over}");
        for (d, got) in [(3, full), (13, over)] {
            let want = reference(90.0, 60.0, f64::from(d), 4.0);
            assert!(
                (got - want).abs() <= 0.002 * want,
                "d {d}: {got} against {want}"
            );
        }
    }

    #[test]
    fn the_base_cost_is_held_at_one_step_and_is_the_least_multiplier() {
        let c = LogisticCost::new(0.0, 1.0, 5);
        // b(5) = 0.9518...: 62 378 of 65 536.
        assert_eq!(NthuCost::new(&c, 5).min_unit(), 62_378);
        // b is 0 in floating point from about iteration 380; the step holds it.
        assert_eq!(NthuCost::new(&c, 1000).min_unit(), 1);
        // A step never costs less than the least multiplier, so the search heuristic is a lower
        // bound, and a cost rises with demand and history.
        for i in [1, 2, 7, 30, 100, 1000] {
            let n = NthuCost::new(&c, i);
            for tracks in [0_u32, 1, 3, 25] {
                let mut last = (0, 0);
                for d in 0..40_u32 {
                    let v = n.wire_unit(0, tracks << 8, 100, d * 100, 0);
                    assert!(v >= n.min_unit(), "i {i} c {tracks} d {d}");
                    assert!(v >= last.0, "demand: i {i} c {tracks} d {d}");
                    last.0 = v;
                }
                for past in 0..i.min(40) {
                    let v = n.wire_unit(0, tracks << 8, 100, 300, past * UNIT);
                    assert!(v >= last.1, "history: i {i} c {tracks} past {past}");
                    last.1 = v;
                }
            }
        }
    }

    #[test]
    fn the_nthu_cost_is_held_at_its_cap_and_counts_a_full_edge_as_expensive() {
        let c = LogisticCost::new(0.0, 1.0, 5);
        let n = NthuCost::new(&c, 3);
        // No capacity: the cap. A huge demand: the cap.
        assert_eq!(n.wire_unit(0, 0, 100, 0, 0), NEGOTIATED_MAX_UNIT);
        assert_eq!(
            n.wire_unit(0, 1 << 8, 100, u32::MAX, u32::MAX),
            NEGOTIATED_MAX_UNIT
        );
        assert_eq!(n.max_unit(), NEGOTIATED_MAX_UNIT);
        assert_eq!(n.iteration(), 3);
        // An empty edge with room costs the base cost; a full one, with one more wire over
        // (ratio 5/4, fifth power 3.05, base 0.975 at the third iteration), costs 4.03.
        assert_eq!(n.wire_unit(0, 25 << 8, 100, 0, 0), n.min_unit());
        let full = n.wire_unit(0, 4 << 8, 100, 400, 0);
        assert!(
            (4 * NTHU_ONE..4 * NTHU_ONE + NTHU_ONE / 10).contains(&full),
            "{full}"
        );
    }

    #[test]
    fn the_nthu_bounds_hold_the_largest_step() {
        let n = NthuCost::new(&LogisticCost::new(0.0, 1.0, 5), 4);
        assert_eq!(n.via(), 5 * u64::from(n.min_unit()));
        assert_eq!(n.max_step(100), u64::from(NEGOTIATED_MAX_UNIT) * 100);
        assert_eq!(n.max_step(0), n.via());
    }

    #[test]
    fn the_ratio_table_is_exact_at_one_and_held_at_its_end() {
        assert_eq!(NthuCost::ratio5(7, 7), 1 << 32);
        assert_eq!(NthuCost::ratio5(0, 7), 0);
        assert_eq!(NthuCost::ratio5(1, 2), (1 << 32) / 32);
        let end = NthuCost::ratio5(16, 1);
        assert_eq!(end, 16_u64.pow(5) << 32);
        assert_eq!(NthuCost::ratio5(1000, 1), end);
        assert_eq!(NthuCost::ratio5(1, 0), end);
    }

    #[test]
    fn the_refinement_cost_is_the_overflow_test_with_a_length_tie_break() {
        use super::{BLOCKED_UNIT, REFINE_OVER, RefineCost};
        let c = RefineCost::new(&LogisticCost::new(4.0, 1.0, 7).with_layer_extra(vec![100, 0]));
        // Ten free tracks of a 100 DBU GCell: nine used leaves room for one more wire.
        assert_eq!(c.wire_unit(0, 10 << 8, 100, 900, 0), UNIT + 100);
        assert_eq!(c.wire_unit(1, 10 << 8, 100, 900, 0), UNIT);
        // Ten used: one more overflows, whatever the history.
        assert_eq!(c.wire_unit(1, 10 << 8, 100, 1000, 0), REFINE_OVER);
        assert_eq!(c.wire_unit(1, 10 << 8, 100, 1000, 99 * UNIT), REFINE_OVER);
        // No track: a wall, above any overflowed edge.
        assert_eq!(c.wire_unit(1, 0, 100, 0, 0), BLOCKED_UNIT);
        // A fraction of a track left still overflows with one more wire.
        assert_eq!(c.wire_unit(1, 1, 100, 0, 0), REFINE_OVER);
        assert_eq!(c.via(), 7 * u64::from(UNIT));
        assert_eq!(c.min_unit(), UNIT);
        assert_eq!(c.max_unit(), u32::MAX);
    }
}
