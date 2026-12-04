//! The Bit IR: bit-level circuits (an XAG with complemented edges) for synthesis.
//!
//! A [`BitIr`] holds modules of AND and XOR nodes, sequential cells (`bit.dff`, `bit.latch`,
//! `bit.clock_gate`), multi-output cell nodes, instances and ports. It is stored in a design
//! as the extension [`BIT`] and is strictly 2-state. The [`aiger`] module reads and writes the
//! AIGER exchange format and converts combinational AIGs to and from modules.

pub mod aiger;
pub mod codes;
pub mod cut;
pub mod digest;
pub mod ext;
pub mod fan;
pub mod flat;
#[cfg(any(test, feature = "testing"))]
#[doc(hidden)]
pub mod fuzz;
pub mod hash;
pub mod ids;
pub mod ir;
pub mod kind;
pub mod lit;
pub mod mem;
pub mod merge;
pub mod names;
pub mod order;
pub mod origin;
pub mod text;
pub mod verify;
mod verify_rows;
pub mod wires;

#[cfg(test)]
mod apply_tests;
#[cfg(test)]
mod body_tests;
#[cfg(test)]
mod compact_tests;
#[cfg(test)]
mod ext_tests;
#[cfg(test)]
mod flat_arcs_tests;
#[cfg(test)]
mod flat_par_tests;
#[cfg(test)]
mod flat_refusal_tests;
#[cfg(test)]
mod flat_tests;
#[cfg(test)]
mod ir_tests;
#[cfg(test)]
mod kill_tests;
#[cfg(test)]
mod origin_tests;
#[cfg(test)]
mod unit_tests;
#[cfg(test)]
mod verify_rows_tests;
#[cfg(test)]
mod verify_tests;
#[cfg(test)]
mod wires_tests;

pub use codes::{
    BIT0001, BIT0002, BIT0003, BIT0004, BIT0005, BIT0006, BIT0007, BIT0008, BIT0101, BIT0102,
    BIT0103, BIT0104, BIT0105, BIT0106, BIT0107, BIT0108, BIT0109, BIT0110, BIT0111, BIT0112,
    BIT0113, BIT0114, BIT0115, BIT0116, BIT0117, BIT0118, BIT0119, BIT0120, BIT0121, BIT0201,
    BIT0202, BIT0203, BIT0204, BIT0205, BIT0206, BIT0207, BIT0208, BIT0209, BIT0210, BIT0211,
    BIT0212, BIT0213, BIT0214, BIT0301, BIT0302, BIT0303, BIT0304, BIT0305, BIT0401, BIT0402,
    BIT0403, BIT0404, BIT0405, BIT0406, BIT0601, BIT0602, BIT0603, BIT0604, BIT0605, BIT0606,
    BIT0607, CODES,
};
pub use cut::{CutPoint, SeqPin, TriPin, is_cut_point};
pub use digest::{ModuleDigests, definition_name};
pub use ext::BIT;
pub use ids::{BInstId, BModuleId, BPortId, BStrId, CellId, MAX_NODES, NONE, NodeId, SeqId, TriId};
pub use ir::{ARITH_UNIT, COLUMNS, column_name};
pub use ir::{
    Applied, ApplyFaults, Batch, BitBody, BitIr, BitMark, BodyBytes, Committed, Counts, DffSpec,
    FanMode, Hits, NewGate, NodeMap, Opened, PassView, Probes, Readers, SeqInfo, SetReset, State,
    UseIndex, View,
};
pub use kind::{ASYNC_SETS, BitPortDir, CellKind, NodeKind, SEQ_KEEP, SYNC_SETS};
pub use lit::Lit;
pub use mem::{Bytes, ColumnBytes};
pub use merge::{MergeReport, merge_equal};
pub use names::{name_key, name_key_in};
pub use order::{Loop, post_order};
pub use origin::{FlatScopes, ModuleScopes, ParentRows, ScopeTree, lca, pick_origin};
pub use verify::{ReadsAll, Report, verify, verify_with};
pub use wires::{BitHier, Wire, WireMember};
