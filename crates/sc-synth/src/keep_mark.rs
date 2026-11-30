//! The keep mark: the one rule of which state stays, shared by the removal of unread logic on
//! the Bit IR (`dce`, the walk of the mapper) and on the netlist (`netlist_dce`).
//!
//! The RTL attribute `(* keep *)` is the flag `keep` of a register or latch in the Word IR and of
//! a sequential element in the Bit IR; the mapper writes it onto the instance (`insts.keep`),
//! where it is the same don't-touch mark as `set_dont_touch` (`sc_db::dont_touch::DontTouch`,
//! read through `sc_timing::ctx::dont_touch_marks`). The rule:
//!
//! - a kept element is read: it is a root of the walk that finds unread logic, so it stays and
//!   so does everything it reads;
//! - an element that is not kept is removed when nothing reads it, and so is what only it reads.
//!
//! [`kept_roots`] is the rule on the Bit IR; [`unread_instances`] is the same rule on the
//! netlist, over the graph that the caller describes.

use sc_bit::{BitIr, NodeId};

/// The live sequential nodes of `ir` that carry the keep flag, in node order: the roots that a
/// removal of unread logic counts as read.
#[must_use]
pub fn kept_roots(ir: &BitIr) -> Vec<NodeId> {
    (0..ir.node_count())
        .map(NodeId::new)
        .filter(|&n| ir.is_alive(n) && ir.seq_of(n).is_some_and(|s| ir.seq_info(s).keep))
        .collect()
}

/// The graph of a removal on the netlist: what each object reads and which ones are read for
/// their own sake.
pub trait ReadGraph {
    /// The objects, in a fixed order.
    fn count(&self) -> usize;
    /// Whether the object is read whatever reads it: a kept or don't-touch object, or one that
    /// is not logic (a macro, a pad, an instance of a module, a special cell).
    fn is_root(&self, i: usize) -> bool;
    /// Pushes the objects that object `i` reads (its drivers) onto `out`.
    fn reads(&self, i: usize, out: &mut Vec<usize>);
}

/// The objects of `g` that nothing reads: those that no root reaches through `reads`. One
/// backward marking pass with an explicit stack, linear in the objects and the reads.
#[must_use]
pub fn unread_instances(g: &impl ReadGraph) -> Vec<usize> {
    let mut live = vec![false; g.count()];
    let mut stack: Vec<usize> = (0..g.count()).filter(|&i| g.is_root(i)).collect();
    for &i in &stack {
        live[i] = true;
    }
    let mut reads = Vec::new();
    while let Some(i) = stack.pop() {
        reads.clear();
        g.reads(i, &mut reads);
        for &j in &reads {
            if !live[j] {
                live[j] = true;
                stack.push(j);
            }
        }
    }
    (0..g.count()).filter(|&i| !live[i]).collect()
}
