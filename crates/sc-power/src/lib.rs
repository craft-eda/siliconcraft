//! Power analysis: the activity of every net, and from it the power of every instance.
//!
//! - `prob`: the signal probability and the transition density of one logic function.
//! - `activity`: [`Activity`] and [`propagate`], the activity of every net from the clocks,
//!   the defaults of the input ports, user values and the cell functions.
//! - `rules` and `solve`: the rule of each kind of net, and the order and the sweeps of the
//!   components with register feedback.
//! - `power` and `report`: [`analyse`] gives the leakage, internal and switching power of every
//!   instance and the totals by [`Group`].
//! - `annotation`: [`annotate_saif`](annotation::annotate_saif) and
//!   [`annotate_wave`](annotation::annotate_wave) match the entries of a SAIF file or the signals
//!   of a VCD or FST file to nets with one matcher, and [`Annotation`] stores the activity in
//!   the design.
//! - `counted`: what a replay counts for a library cell (the graph of the leakage states and of
//!   the internal power groups over the values of its pins in the cycle and the cycle before).
//! - `knobs`: [`PowerKnobs`].
//! - `codes`: the `PWR` diagnostic codes.
//!
//! Results are bit-identical at any thread count.

pub mod activity;
pub mod annotation;
pub mod codes;
pub mod counted;
pub mod knobs;
pub mod power;
pub mod prob;
pub mod report;
mod rules;
mod solve;

pub use activity::{
    Activities, Activity, ActivitySource, SolveStats, propagate, propagate_uniform, propagate_with,
};
pub use annotation::{ACTIVITY, Annotation};
pub use codes::CODES;
pub use knobs::PowerKnobs;
pub use power::analyse;
pub use prob::{Table, signal_prob, transition_density};
pub use report::{Counted, Group, InstPower, PowerReport};
