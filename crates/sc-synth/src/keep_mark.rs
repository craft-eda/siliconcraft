//! The keep mark: the one rule of which state stays, in the removal of unread logic on the Bit IR
//! (`dce`, the walk of the mapper).
//!
//! The RTL attribute `(* keep *)` is the flag `keep` of a register or latch in the Word IR and of
//! a sequential element in the Bit IR; the mapper writes it onto the instance (`insts.keep`),
//! where it is the same don't-touch mark as `set_dont_touch` (`craft_db::dont_touch::DontTouch`,
//! read through `sc_timing::ctx::dont_touch_marks`). The rule:
//!
//! - a kept element is read: it is a root of the walk that finds unread logic, so it stays and
//!   so does everything it reads;
//! - an element that is not kept is removed when nothing reads it, and so is what only it reads.
//!
//! [`kept_roots`] is the rule on the Bit IR.

use craft_bit::{BitIr, NodeId};

/// The live sequential nodes of `ir` that carry the keep flag, in node order: the roots that a
/// removal of unread logic counts as read.
#[must_use]
pub fn kept_roots(ir: &BitIr) -> Vec<NodeId> {
    (0..ir.node_count())
        .map(NodeId::new)
        .filter(|&n| ir.is_alive(n) && ir.seq_of(n).is_some_and(|s| ir.seq_info(s).keep))
        .collect()
}
