//! The regime the timer reads for a view of a netlist: the delay model and the wire model that
//! one [`crate::view::Timing`] is built with.
//!
//! The gain regime times each arc with the fitted line at its actual stage gain, unclamped; a
//! net whose load is above `timing.gain_target` times the input capacitance of the largest cell
//! of its driver's sizing family is an ideal tree of the smallest buffer (Sutherland, Sproull and
//! Harris 1999), and any other net is timed unbuffered at its real gain; a flop output reads its
//! table, or a tree where that is faster, and the output slew follows the input slew. It has no
//! wire and no buffered-net model. A netlist without a placement is read in this regime.

use sc_db::Design;

use crate::TimingKnobs;

/// The regime of a view.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Regime {
    /// The gain mode of the timer, no wire, no buffered-net model.
    Gain,
}

/// The regime a netlist is read in: every netlist, placed or not, reads in the gain regime.
#[must_use]
pub fn regime(_d: &Design) -> Regime {
    Regime::Gain
}

impl Regime {
    /// The knobs of the timer of this regime: `timing.delay_calc` and `timing.wire` are the
    /// regime's, every other knob is the caller's.
    #[must_use]
    pub fn knobs(self, knobs: &TimingKnobs) -> TimingKnobs {
        let mut k = knobs.clone();
        match self {
            Regime::Gain => {
                "none".clone_into(&mut k.wire);
                "gain".clone_into(&mut k.delay_calc);
            }
        }
        k
    }
}
