//! Netlist edits of the design-rule stage: module segments of a flat net, the buffer and resize
//! edit API and the independent self-check of an edit (the stage `buffer`).
//!
//! - `segment`: [`Hier`] and the [`Segments`] of a flat net.
//! - `plan`: [`BufferPlan`] and [`ResizePlan`].
//! - `port`: [`port_buffer()`], the buffer behind an input port.
//! - `names`: [`Names`], the next `g<k>` and `sc_hfn<k>`.
//! - `edit`: [`apply()`].
//! - `guard`: the `set_dont_touch` check of every edit ([`Guard`], [`Blocked`]).
//! - `verify`: [`verify()`].
//! - `remove`: taking inserted buffers out again, and the check of that edit.
//! - `buffers`: [`usable_buffers`].
//! - `knobs`: [`OptKnobs`], [`OptBufferKnobs`] and [`OptRepairTimingKnobs`].
//! - `tree`: the input and result of the tree builder of one flat net.
//! - `setup`: the setup candidates of one path stage (plain data, no timer).
//! - `run`: [`build_net`], the tree of one flat net, with the clustering, the buffer choice and
//!   the dynamic program of `sc-buffer`.

pub mod area;
pub mod buffered;
pub mod buffering;
pub mod buffers;
pub mod codes;
pub mod datapath;
pub mod edit;
pub mod engine;
pub mod guard;
pub mod hier_state;
pub mod hold;
pub mod hooks;
pub mod host;
mod isolate;
pub mod joint;
pub mod knobs;
pub mod late_cofactor;
pub mod names;
pub mod pass_placer;
pub mod plan;
pub mod port;
pub mod rebuffer;
pub mod recover;
pub mod recover_buffers;
mod recover_search;
pub mod relax_area;
pub mod remap;
pub mod remove;
pub mod remove_guard;
pub mod restructure;
pub mod rewrite;
pub mod run;
pub mod segment;
pub mod setup;
pub mod size;
pub mod swap;
pub mod tree;
pub mod trial;
pub(crate) mod trial_map;
pub mod units;
pub mod verify;

pub use buffers::{site_widths, usable_buffers, width_in_sites};
pub use codes::CODES;
pub use edit::{Applied, apply, buffer_pins};
pub use engine::drv::RepairDesign;
pub use guard::{Blocked, Fix, Guard, Object};
pub use hier_state::{Commit, HierState};
pub use knobs::{
    OptBufferKnobs, OptKnobs, OptRebufferKnobs, OptRecoveryKnobs, OptRemapTimingKnobs,
    OptRepairDesignKnobs, OptRepairTimingKnobs, OptRestructureKnobs, OptSizingKnobs,
};
pub use names::Names;
pub use plan::{BufferPlan, NetRef, NewBuffer, PinMove, PortMove, Punch, ResizePlan};
pub use port::port_buffer;
pub use run::{build_net, stage_over};
pub use sc_buffer::cluster::Over;
pub use segment::{
    Entry, Hier, HierDelta, HierWork, Link, NetSegments, PinEdge, PortEdge, SegError, Segment,
    Segments,
};
pub use swap::commutative;
pub use tree::{CritNet, NetBuild, NetInput, SegInput};
pub use verify::{Verified, verify};
