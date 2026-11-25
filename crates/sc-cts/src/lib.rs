//! Clock tree building on plain data: the sinks of one clock tree with their places, loads and
//! offsets in; a buffered, embedded tree out.
//!
//! The default builder ([`GreedyDme`]) clusters the sinks by recursive bisection, builds a
//! zero-skew subtree per cluster by deferred-merge embedding (DME) under the Elmore delay
//! \[@chao92; @boese92; @tsay93; @elmore48\], drives each cluster by one buffer, merges the
//! cluster buffers by greedy DME \[@edahiro93\] with buffers inserted per merge where a stage
//! would break the slew or capacitance limit \[@chen96\], and embeds the tree top down. The
//! crate reads no design and no timer: the caller (`sc-app`) characterises the clock cells
//! through its timer and hands them over as a [`DelayModel`]. See the design page
//! `design/cts/tree-building`.

#![allow(
    clippy::many_single_char_names,
    reason = "the names of the published formulas: r, c, l, t, x"
)]

pub mod build;
pub mod cluster;
pub mod codes;
pub mod dme;
pub mod eval;
pub mod geom;
pub mod knobs;
pub mod level;
pub mod merge;
pub mod model;
pub mod refine;
pub mod tune;

pub use build::{Built, BuiltNode, GreedyDme, NodeKind, Sink, Stage, TreeBuilder, TreeInput};
pub use codes::CODES;
pub use eval::{Evaluation, NodeTimes, evaluate, node_times};
pub use geom::Trr;
pub use knobs::{CtsClusterKnobs, CtsKnobs, CtsRefineKnobs};
pub use level::LevelCluster;
pub use model::{BuildLimits, CellModel, DelayModel, Linear, StageTable, Tabled, WireRc};
pub use tune::{Corr, Rule, TuneOut, below_change, sink_latencies, tune, tune_to};
