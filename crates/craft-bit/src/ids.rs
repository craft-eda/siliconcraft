//! Identifiers of Bit IR objects.
//!
//! Every ID is a row index in a table of one [`BitIr`](crate::BitIr). A row is not reused
//! until the compaction of its module numbers the live rows in session order
//! ([`BitIr::compact_module`](crate::BitIr::compact_module)); before it IDs follow creation order.

use craft_core::define_id;

define_id!(
    /// Identifies a Bit IR module.
    BModuleId, "bmod"
);
define_id!(
    /// Identifies a node of a Bit IR module.
    NodeId, "bnode"
);
define_id!(
    /// Identifies a sequential element (`bit.dff`, `bit.latch` or `bit.clock_gate`).
    SeqId, "bseq"
);
define_id!(
    /// Identifies a multi-output cell node.
    CellId, "bcell"
);
define_id!(
    /// Identifies an instance of a module in another module.
    BInstId, "binst"
);
define_id!(
    /// Identifies a tri-state port node.
    TriId, "btri"
);
define_id!(
    /// Identifies a one-bit port of a module.
    BPortId, "bport"
);
define_id!(
    /// Identifies a string of the Bit IR string pool.
    BStrId, "bstr"
);

/// The absent value in a `u32` column.
pub const NONE: u32 = u32::MAX;

/// The most nodes a [`BitIr`](crate::BitIr) holds, including node 0.
///
/// A literal is `node << 1 | complement`, so with node numbers below this limit the largest
/// literal is `u32::MAX - 2` and [`NONE`] is never a real literal.
pub const MAX_NODES: u32 = (1 << 31) - 1;
