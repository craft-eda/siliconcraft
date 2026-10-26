//! The Bit IR: bit-level circuits (an XAG with complemented edges) for synthesis.
//!
//! A [`BitIr`] holds modules of AND and XOR nodes, sequential cells (`bit.dff`, `bit.latch`,
//! `bit.clock_gate`), multi-output cell nodes, instances and ports. It is stored in a design
//! as the extension [`BIT`] and is strictly 2-state.

pub mod codes;
pub mod ext;
pub mod ids;
pub mod ir;
pub mod kind;
pub mod lit;
pub mod verify;

#[cfg(test)]
mod ext_tests;
#[cfg(test)]
mod ir_tests;
#[cfg(test)]
mod verify_tests;

pub use codes::{
    BIT0001, BIT0002, BIT0003, BIT0101, BIT0102, BIT0103, BIT0104, BIT0105, BIT0106, BIT0107,
    BIT0108, BIT0109, BIT0110, BIT0111, BIT0112, BIT0113, CODES,
};
pub use ext::BIT;
pub use ids::{BInstId, BModuleId, BPortId, BStrId, CellId, MAX_NODES, NONE, NodeId, SeqId, TriId};
pub use ir::{BitIr, DffSpec, SeqInfo, SetReset};
pub use kind::{ASYNC_SETS, BitPortDir, CellKind, NodeKind, SYNC_SETS};
pub use lit::Lit;
pub use verify::{Report, verify};
