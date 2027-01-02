//! The text form of the Bit IR.
//!
//! [`print()`] writes a [`BitIr`](crate::BitIr) in one canonical form and [`parse()`] reads it
//! back. The form is line based:
//!
//! ```text
//! sc.bit 1
//! dp_region #0 "mac_0"
//! module "top" {
//!   %1 = input "a" 0
//!   %2 = input "b" 0
//!   %3 = and %1, ~%2 #0
//!   output "y" 0 %3
//! }
//! ```
//!
//! The printer lists live modules in ID order and live nodes of a module in ID order. The
//! constant node is `%0`; the other nodes of a module are `%1`, `%2`, ... in print order, and a
//! line that makes several nodes (a cell or an instance) names them in order. A literal is
//! `%k` or `~%k`. Regions that live nodes and cells use are `#k`, numbered densely in region ID
//! order. A fixed cell that is a boundary pin cell (see `BitIr::pin_cell_of`) ends in
//! `pin "port" bit in` or `pin "port" bit out` (`scalar` in place of the bit for a scalar port) after its output pins, before `scope`; its scope
//! is the scope of the row. The reader takes only this form, with forward references to nodes (a sequential
//! element may read a node that comes later) and to modules. A parsed value goes through the
//! verifier.

mod parse;
mod print;

use craft_irtext::Dialect;

use crate::codes::BIT0601;
use crate::kind::CellKind;

pub use parse::parse;
pub use print::print;

/// The longest text [`parse()`] reads, in bytes: `u32::MAX - 1`, the most that the `u32` offsets
/// of a span hold without the clamp (`craft_irtext::MAX_TEXT_BYTES`). A longer text gives `BIT0605`.
pub const MAX_TEXT_BYTES: usize = craft_irtext::MAX_TEXT_BYTES;

/// The lexer and the layout check of the Bit IR text form.
pub(crate) fn dialect() -> Dialect {
    Dialect {
        syntax: BIT0601,
        tilde: true,
        arrow: true,
        angle: false,
    }
}

/// The text name of a cell kind.
pub(crate) fn cell_kind_text(kind: CellKind) -> &'static str {
    match kind {
        CellKind::FullAdder => "full_adder",
        CellKind::HalfAdder => "half_adder",
        CellKind::Compressor42 => "compressor_4_2",
        CellKind::Fixed => "fixed",
    }
}

/// The kind with the text name `s`.
pub(crate) fn cell_kind_from_text(s: &str) -> Option<CellKind> {
    CellKind::ALL.into_iter().find(|k| cell_kind_text(*k) == s)
}

#[cfg(test)]
mod tests;
