//! The cost of wire and vias: the [`CostModel`] trait and its first implementation,
//! [`LogisticCost`].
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

/// The cost of routing resources.
///
/// The determinism contract: every method is a pure function of its arguments, so a route
/// does not depend on the thread count or on the order in which nets are costed.
pub trait CostModel: Sync {
    /// The multiplier (in 1/[`UNIT`]) of one DBU of wire on `layer` in a `GCell` with
    /// `tracks` free tracks (1/256 track) of length `along` DBU that already holds `demand`
    /// DBU of wire and has the history `history` (in 1/[`UNIT`] per DBU, 0 outside rip-up and
    /// reroute).
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32, history: u32) -> u32;

    /// The cost of one via level, in DBU times [`UNIT`].
    fn via(&self) -> u64;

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

    fn extra(&self, layer: usize) -> u32 {
        self.layer_extra.get(layer).copied().unwrap_or(0)
    }

    fn max_extra(&self) -> u32 {
        self.layer_extra.iter().copied().max().unwrap_or(0)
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
        self.table
            .iter()
            .copied()
            .max()
            .unwrap_or(UNIT)
            .saturating_add(self.max_extra())
    }
}

/// The largest multiplier of [`NegotiatedCost`]: 2^16 times the cost of wire in an empty
/// `GCell`. A higher product is held at it, and the search counts such steps.
pub const NEGOTIATED_MAX_UNIT: u32 = 1 << 24;

/// The largest history of a `GCell` on a layer, in 1/[`UNIT`] per DBU: 2^12 times the cost
/// of wire in an empty `GCell`.
pub const MAX_HISTORY: u32 = 1 << 20;

/// The negotiated congestion cost of rip-up and reroute, in the form of `PathFinder` (L.
/// `McMurchie`, C. Ebeling, "`PathFinder`: A Negotiation-Based Performance-Driven Router for
/// FPGAs", FPGA 1995, doi 10.1145/201310.201328): one DBU of wire costs `(b + h) p`, with
///
/// - `b` the base cost: the logistic multiplier of [`LogisticCost`], which already rises as
///   a `GCell` runs out of free tracks (the resource cost of CUGR);
/// - `h` the history of the `GCell` on the layer, which grows by its overflow after every
///   iteration and never falls;
/// - `p` the present cost: `1 + present * over`, where `over` is the overuse in tracks the
///   `GCell` would have with one more track of wire, and `present` grows with the iteration.
///
/// All integer: `p` is exact in 1/256 track, the product is held at
/// [`NEGOTIATED_MAX_UNIT`]. The constants (`present` at the first iteration, its growth and
/// the history step) are our own knobs (`route.global.*`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NegotiatedCost {
    base: LogisticCost,
    /// The present factor per track of overuse, in 1/[`UNIT`].
    present: u64,
}

impl NegotiatedCost {
    /// The present factor per track of overuse, in 1/[`UNIT`].
    #[must_use]
    pub fn present(&self) -> u64 {
        self.present
    }

    /// The cost over `base` with `present` per track of overuse (rounded to 1/[`UNIT`]).
    #[must_use]
    pub fn new(base: LogisticCost, present: f64) -> NegotiatedCost {
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "clamped to a small range first"
        )]
        let present = (present * f64::from(UNIT))
            .round_ties_even()
            .clamp(0.0, f64::from(NEGOTIATED_MAX_UNIT)) as u64;
        NegotiatedCost { base, present }
    }

    /// The present factor of iteration `k` (from 1): `start * growth^(k - 1)`, by `libm`, so
    /// it has the same bits on every host.
    #[must_use]
    pub fn present_at(start: f64, growth: f64, k: u32) -> f64 {
        start * libm::pow(growth, f64::from(k.saturating_sub(1)))
    }
}

impl CostModel for NegotiatedCost {
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32, history: u32) -> u32 {
        let used = (i64::from(demand) << TRACK_FRAC) / along.max(1);
        let b = u64::from(self.base.wire_unit(layer, tracks, along, demand, 0));
        // The overuse with one more track of wire, in 1/256 track.
        let over = (used + (1 << TRACK_FRAC) - i64::from(tracks))
            .max(0)
            .unsigned_abs();
        let p = u64::from(UNIT).saturating_add(self.present.saturating_mul(over) >> TRACK_FRAC);
        let h = u64::from(history.min(MAX_HISTORY));
        let v = (b + h).saturating_mul(p) / u64::from(UNIT);
        #[allow(
            clippy::cast_possible_truncation,
            reason = "held below NEGOTIATED_MAX_UNIT"
        )]
        let v = v.min(u64::from(NEGOTIATED_MAX_UNIT)) as u32;
        v
    }

    fn via(&self) -> u64 {
        self.base.via()
    }

    fn max_step(&self, along: i64) -> u64 {
        (u64::from(NEGOTIATED_MAX_UNIT) * along.max(0).unsigned_abs()).max(self.base.via())
    }

    fn max_unit(&self) -> u32 {
        NEGOTIATED_MAX_UNIT
    }
}

#[cfg(test)]
mod tests {
    use super::{CostModel, LogisticCost, NEGOTIATED_MAX_UNIT, NegotiatedCost, UNIT};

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
        assert_eq!(c.max_step(100), 5 * u64::from(UNIT) * 100);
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
        // The largest step and multiplier hold it, so the ring of the queue is large enough.
        assert_eq!(c.max_unit(), 5 * UNIT + 100);
        assert_eq!(c.max_step(100), u64::from(5 * UNIT + 100) * 100);
        // The negotiated cost keeps it in its base.
        let n = NegotiatedCost::new(c, 0.0);
        assert_eq!(n.wire_unit(0, 100 << 8, 100, 0, 0), UNIT + 100);
    }

    #[test]
    fn the_negotiated_unit_is_base_plus_history_times_present() {
        // No congestion term: base 1. Ten free tracks of a 100 DBU GCell.
        let base = LogisticCost::new(0.0, 1.0, 5);
        let c = NegotiatedCost::new(base, 0.5);
        // Empty: one more track leaves 9 free, no overuse: (1 + 0) * 1.
        assert_eq!(c.wire_unit(0, 10 << 8, 100, 0, 0), UNIT);
        // History 1: (1 + 1) * 1.
        assert_eq!(c.wire_unit(0, 10 << 8, 100, 0, UNIT), 2 * UNIT);
        // Ten tracks used (1000 DBU): one more is 1 track over: p = 1 + 0.5.
        assert_eq!(c.wire_unit(0, 10 << 8, 100, 1000, 0), UNIT + UNIT / 2);
        // Twelve used: 3 over, history 1: (1 + 1) * 2.5 = 5.
        assert_eq!(c.wire_unit(0, 10 << 8, 100, 1200, UNIT), 5 * UNIT);
        // Far over: held at the cap.
        assert_eq!(
            c.wire_unit(0, 0, 100, u32::MAX, u32::MAX),
            NEGOTIATED_MAX_UNIT
        );
        assert_eq!(c.via(), 5 * u64::from(UNIT));
        assert_eq!(c.max_unit(), NEGOTIATED_MAX_UNIT);
        // The schedule: start times growth^(k - 1).
        assert!((NegotiatedCost::present_at(0.5, 2.0, 1) - 0.5).abs() < 1e-12);
        assert!((NegotiatedCost::present_at(0.5, 2.0, 3) - 2.0).abs() < 1e-12);
    }
}
