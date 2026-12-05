//! The hold repair: the pass `repair_hold` (`pass.rs`) and its body.
//!
//! `rounds.rs` is the body (the rounds of delay buffers, the placement of the changed cells and
//! the removal of surplus buffers; its module page has the method), `guard.rs` the endpoints a
//! round must not harm and the timer reads that judge it, `place.rs` the bounded placement of the
//! changed cells and the bisection over the kept rounds, `rows.rs` the rows of a repair loop on
//! the live channel and `report.rs` the figures and the report. The setup repair of `optimize`
//! reports with the same figures, rows and report. The body takes the database and the
//! environment (`sc_kernel::Cx`), so the pass and the command `opt.repair_timing` call it alike.

#![allow(
    clippy::missing_errors_doc,
    reason = "the body of a pass: the errors are the codes of its metadata"
)]

pub mod guard;
pub mod pass;
pub mod place;
pub mod report;
pub mod rounds;
pub mod rows;

pub use guard::{HoldHarm, bins_of, check_ripple, hold_base, hold_harm, read_figures};
pub use pass::RepairHold;
pub use place::{Bounded, bisect_prefix, place_bounded};
pub use report::{Figures, Fp, HoldRoundOut, LeftOut, RepairTimingOut, RoundOut, Stop};
pub use rounds::{HoldOut, HoldParams, InsertedBuffer};
pub use rows::{Round, Rows};
