//! The replay of a simulation trace on a netlist (layer 3). See `AGENTS.md`.
//!
//! - [`mapping`]: the pairing of the flops and ports with the bits of a trace, one copy for the
//!   command and the bench.
//! - [`trace`]: the bits of a trace below a scope.
//! - [`netlist`] and [`plan`]: the flat netlist and the graph, with the class of every net.
//! - [`run`]: the evaluation of the blocks of cycles and the counts of every simulated net.

#![allow(
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "nets, cells, pins and words are named by one letter or by a short pair, as in the rules they follow"
)]
#![allow(
    clippy::cast_possible_truncation,
    reason = "rows, nets, pins and nodes are u32 ids of the design and the graph, so their counts and positions fit"
)]

mod annotate;
pub mod codes;
pub mod counted;
pub mod mapping;
pub mod netlist;
pub mod plan;
pub mod run;
pub mod trace;

pub use codes::CODES;
pub use counted::{CellWords, CountedReport};
pub use mapping::{Mapping, OtherSeq, TraceBit, map_names};
pub use netlist::Netlist;
pub use plan::{NetClass, Plan};
pub use run::{
    MIN_GROUP_BYTES, NetCount, Params, Replay, Sizing, Unknown, check_min_share, fit, memory_bound,
    replay,
};
pub use trace::{Trace, bit_toggles, read_trace};
