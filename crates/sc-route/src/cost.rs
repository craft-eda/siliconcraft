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
//! `route.estimate.congestion_weight`, `slope` and `via_um`), not the paper's.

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
    /// DBU of wire.
    fn wire_unit(&self, layer: usize, tracks: u32, along: i64, demand: u32) -> u32;

    /// The cost of one via level, in DBU times [`UNIT`].
    fn via(&self) -> u64;

    /// The largest cost one step of a route can add: one `GCell` of wire of length `along`
    /// at the highest multiplier, or one via level. A search with a bucket queue sizes its
    /// ring by it.
    fn max_step(&self, along: i64) -> u64;
}

/// The logistic cost of the module docs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogisticCost {
    /// The multiplier per quarter track of free tracks, from `-SPAN` to `SPAN` tracks.
    table: Vec<u32>,
    via: u64,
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
        }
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
    fn wire_unit(&self, _layer: usize, tracks: u32, along: i64, demand: u32) -> u32 {
        // Demand in 1/256 track: DBU of wire over the length of the GCell along the tracks.
        let used = (i64::from(demand) << TRACK_FRAC) / along.max(1);
        self.multiplier(i64::from(tracks) - used)
    }

    fn via(&self) -> u64 {
        self.via
    }

    fn max_step(&self, along: i64) -> u64 {
        let top = self.table.iter().copied().max().unwrap_or(UNIT);
        (u64::from(top) * along.max(0).unsigned_abs()).max(self.via)
    }
}

#[cfg(test)]
mod tests {
    use super::{CostModel, LogisticCost, UNIT};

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
        assert_eq!(c.wire_unit(0, 4 << 8, 100, 400), 3 * UNIT);
        assert_eq!(c.via(), 7 * u64::from(UNIT));
        assert_eq!(c.max_step(100), 5 * u64::from(UNIT) * 100);
    }
}
