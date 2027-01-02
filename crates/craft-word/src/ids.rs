//! Typed IDs of the Word IR.
//!
//! IDs are row indexes in the tables of one [`WordIr`](crate::WordIr). They follow creation
//! order and are not reused.

use craft_core::define_id;

define_id!(
    /// Identifies a module of a Word IR.
    WModuleId, "wmod"
);
define_id!(
    /// Identifies an op of a Word IR.
    OpId, "wop"
);
define_id!(
    /// Identifies a value: one result of an op.
    ValueId, "wval"
);
define_id!(
    /// Identifies an interned string of a Word IR.
    StrId, "wstr"
);

/// The value of a column entry that holds no ID.
pub const NONE: u32 = u32::MAX;

/// The widest value, in bits.
pub const MAX_WIDTH: u32 = 1 << 24;
