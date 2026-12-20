//! Buffering shared by the optimiser and clock tree synthesis: the stage model, the buffer cell
//! record, terminal clustering, the choice of a buffer, the van Ginneken dynamic program and the
//! sizes of a cell. Plain data and the trait [`StageModel`]; no timer, no design.
//!
//! - `stage`: [`StageModel`], [`BufferCell`], [`Term`] and the other plain data of a builder.
//! - `cluster`: one level of a tree, the order of the terminals and their cut into clusters.
//! - `choose`: the buffer of a cluster.
//! - `tree`: the model of a tree of stages ([`tree::evaluate`]).
//! - `vg`: the dynamic program ([`vg::Vg`]) for moderate nets and repeater chains.
//! - `sizes`: [`Sizes`], the strictly larger and smaller cells that can stand for a cell.
//! - `buffered`: the buffered-net model, [`buffered::Characterised`] behind
//!   [`buffered::BufferedModel`].

pub mod buffered;
pub mod choose;
pub mod cluster;
pub mod codes;
pub mod sizes;
pub mod stage;
pub mod tree;
pub mod vg;

pub use codes::CODES;

/// The fanout bound of a cluster of untimed terminals of a buffer tree when the constraints, the
/// library and `opt.max_fanout` give none (`cluster::untimed_fanout`). It is a bound of the trees
/// only: the design-rule repair of `sc-opt` checks fanout only where a limit exists.
pub const FANOUT_BACKSTOP: f64 = 50.0;
pub use sizes::Sizes;
pub use stage::{
    BufferCell, BuildKnobs, DriverIn, NO_DRIVER, Q_FREE, SinkWire, Src, StageDetail, StageEst,
    StageModel, StageSink, Term, WireHandle,
};
