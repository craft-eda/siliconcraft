//! Netlist edits of the design-rule stage: module segments of a flat net, the buffer and resize
//! edit API and the independent self-check of an edit (`opt.buffer`, stage C).
//!
//! - `segment`: [`Hier`] and the [`Segments`] of a flat net.
//! - `plan`: [`BufferPlan`] and [`ResizePlan`].
//! - `names`: [`Names`], the next `g<k>` and `sc_hfn<k>`.
//! - `edit`: [`apply()`].
//! - `verify`: [`verify()`].
//! - `buffers`: [`usable_buffers`].
//! - `knobs`: [`OptKnobs`] and [`OptBufferKnobs`].

pub mod buffers;
pub mod codes;
pub mod edit;
pub mod knobs;
pub mod names;
pub mod plan;
pub mod segment;
pub mod verify;

pub use buffers::usable_buffers;
pub use codes::CODES;
pub use edit::{Applied, apply, buffer_pins};
pub use knobs::{OptBufferKnobs, OptKnobs};
pub use names::Names;
pub use plan::{BufferPlan, NetRef, NewBuffer, PinMove, ResizePlan};
pub use segment::{Entry, Hier, Link, PinEdge, PortEdge, SegError, Segment, Segments};
pub use verify::{Verified, verify};
