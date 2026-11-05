//! Netlist edits of the design-rule stage: module segments of a flat net, the buffer and resize
//! edit API and the independent self-check of an edit (`opt.buffer`, stage C).
//!
//! - `segment`: [`Hier`] and the [`Segments`] of a flat net.
//! - `plan`: [`BufferPlan`] and [`ResizePlan`].
//! - `names`: [`Names`], the next `g<k>` and `sc_hfn<k>`.
//! - `edit`: [`apply()`].
//! - `verify`: [`verify()`].
//! - `buffers`: [`usable_buffers`].
//! - `sizes`: [`Sizes`], the strictly larger cells that can stand for a cell.
//! - `knobs`: [`OptKnobs`] and [`OptBufferKnobs`].
//! - `tree`: the types of a tree builder and the [`StageModel`] trait.
//! - `cluster`, `choose`, `run`: [`build_net`], the tree of one flat net.
//! - `vg`: the dynamic program ([`vg::Vg`]) for moderate nets and repeater chains.

pub mod buffers;
pub mod choose;
pub mod cluster;
pub mod codes;
pub mod edit;
pub mod knobs;
pub mod names;
pub mod plan;
pub mod run;
pub mod segment;
pub mod sizes;
pub mod tree;
pub mod verify;
pub mod vg;

pub use buffers::usable_buffers;
pub use codes::CODES;
pub use edit::{Applied, apply, buffer_pins};
pub use knobs::{OptBufferKnobs, OptKnobs};
pub use names::Names;
pub use plan::{BufferPlan, NetRef, NewBuffer, PinMove, Punch, ResizePlan};
pub use run::build_net;
pub use segment::{Entry, Hier, Link, PinEdge, PortEdge, SegError, Segment, Segments};
pub use sizes::Sizes;
pub use tree::{
    BufferCell, BuildKnobs, DriverIn, NetBuild, NetInput, Q_FREE, SegInput, Src, StageEst,
    StageModel, StageSink, Term,
};
pub use verify::{Verified, verify};
