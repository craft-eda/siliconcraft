//! The logic view of a netlist: three-valued constant propagation, the SAT check that a net is
//! constant, and the backward trace of a clock or an asynchronous control to a top input.
//!
//! [`model::Model`] reads the design per module on dense local indices, [`propagate`] spreads
//! constants over it, and [`trace::Tracer`] follows a net back through buffers, inverters, clock
//! gates and logic that is transparent under the constants, across module boundaries.

#![allow(
    clippy::must_use_candidate,
    clippy::return_self_not_must_use,
    clippy::missing_errors_doc,
    clippy::should_implement_trait,
    reason = "the code moved from `sc-dft` as it was; its items are small readers and V3 has its own `not`"
)]

pub mod cone;
pub mod function;
pub mod model;
pub mod propagate;
pub mod trace;
pub mod value;
