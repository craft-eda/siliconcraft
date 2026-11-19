//! Power analysis: the activity of every net, and from it the power of every instance.
//!
//! - `prob`: the signal probability and the transition density of one logic function.
//! - `activity`: [`Activity`] and [`propagate`], the activity of every net from the clocks,
//!   the defaults of the input ports, user values and the cell functions.
//! - `knobs`: [`PowerKnobs`].
//! - `codes`: the `PWR` diagnostic codes.
//!
//! Results are bit-identical at any thread count.

pub mod activity;
pub mod codes;
pub mod knobs;
pub mod prob;

pub use activity::{Activities, Activity, ActivitySource, propagate};
pub use codes::CODES;
pub use knobs::PowerKnobs;
pub use prob::{Table, signal_prob, transition_density};
