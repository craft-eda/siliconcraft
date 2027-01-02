//! The frozen set of a session ([`crate::frozen`]): made after the open from the region marks of
//! the module and the multiplexer shapes.
//!
//! One rule holds the table of gates: a frozen gate holds no entry. Freezing a node takes its entry
//! out ([`BitNet::freeze`]), and the renumbering of the session takes out the entries that it
//! builds again for the frozen gates ([`BitNet::unhash_frozen`]). The command sets the active
//! classes ([`BitNet::set_frozen_active`]) before it freezes: only a node frozen for the running
//! command leaves the table, so the gates of another class keep their entry and stay shared.

use std::borrow::BorrowMut;

use craft_api::diag::Diagnostic;
use craft_bit::BitIr;
use craft_bit::flat::Par;

use super::BitNet;
use crate::frozen::{ConeGate, EDIT, classes, mux_shapes};
use crate::net::Kind;
use crate::network::{Fanouts, Network};
use crate::strash::StrashKey;

/// The class bytes of the gates of the listed regions.
fn classes_of<B: BorrowMut<BitIr> + Sync, P: Par>(
    net: &BitNet<B>,
    par: &P,
    bound: u32,
    class_of: &(dyn Fn(u32) -> u8 + Sync),
) -> (Vec<u8>, Vec<u32>) {
    classes(par, bound, &|id| {
        let tag = net.body.tag(id);
        if tag == 0 {
            return 0;
        }
        let c = class_of(tag);
        if c != 0 && net.gate_of(id).is_some() {
            c
        } else {
            0
        }
    })
}

impl<B: BorrowMut<BitIr> + Sync> BitNet<B> {
    /// Freezes the gates of the regions that `classes` lists, as (region tag, class) ascending by
    /// tag: every gate whose region tag is listed gets the class. A module with no listed region
    /// costs nothing; else the region tag of each id is read once, in blocks in parallel, and the
    /// entries of the frozen gates leave the table in one serial pass of the size of the marked
    /// gates (an edit-sized part: a removal for each marked gate, small against the commands
    /// that follow).
    ///
    /// The set is made from the rows as they are: call it again after any open; ids are not kept
    /// across a compaction or a reopen. Set the active classes first.
    pub fn freeze_marks<P: Par>(&mut self, par: &P, classes: &[(u32, u8)]) {
        debug_assert!(
            classes.windows(2).all(|w| w[0].0 < w[1].0),
            "classes by tag"
        );
        if classes.is_empty() {
            return;
        }
        let class_of = |tag: u32| -> u8 {
            classes
                .binary_search_by_key(&tag, |c| c.0)
                .map_or(0, |i| classes[i].1)
        };
        let bound = self.body.id_bound();
        let this: &Self = self;
        let (bits, ids) = classes_of(this, par, bound, &class_of);
        self.aux.frozen.absorb(bits);
        for id in ids {
            self.unhash_if_frozen(id);
        }
    }

    /// Freezes the gates of the four-way multiplexer shapes of the module ([`mux_shapes`]) with
    /// the class [`EDIT`]; `has_cell` says whether the library has a cell for a six-input
    /// function. The number of gates frozen.
    ///
    /// # Errors
    /// The error of a parallel step (none in practice).
    pub fn freeze_mux(
        &mut self,
        has_cell: &(dyn Fn(u64) -> bool + Sync),
    ) -> Result<usize, Diagnostic> {
        let shapes = mux_shapes(&*self, has_cell)?;
        for &g in &shapes {
            self.freeze(g, EDIT);
        }
        Ok(shapes.len())
    }
}

impl<B: BorrowMut<BitIr> + Sync> BitNet<B> {
    /// Freezes the node `id` with `class` and, when the running command honours the class, takes
    /// its entry out of the table of gates (only its own entry: a gate that was merged into
    /// another one holds none).
    pub fn freeze(&mut self, id: u32, class: u8) {
        self.aux.frozen.set(id, class);
        self.unhash_if_frozen(id);
    }

    fn unhash_if_frozen(&mut self, id: u32) {
        if self.aux.frozen.is(id) && !self.aux.faults.frozen_strash_merge {
            self.unhash(id);
        }
    }

    /// Sets the classes the running command honours ([`crate::frozen::Frozen::set_active`]).
    pub fn set_frozen_active(&mut self, active: u8) {
        self.aux.frozen.set_active(active);
    }

    /// Takes the entry of the gate `id` out of the table when it holds one.
    fn unhash(&mut self, id: u32) {
        let Some(g) = self.gate_of(id) else { return };
        let key = match g.kind {
            Kind::And => StrashKey::and(g.fanins[0], g.fanins[1], g.tag),
            Kind::Xor => StrashKey::xor(g.fanins[0], g.fanins[1], g.tag).0,
        };
        if self.body.table_get(&key.raw()) == Some(id) {
            self.body.table_remove(&key.raw());
        }
    }

    /// Takes out the entries of the frozen gates again: the renumbering builds the table from every
    /// gate. One scan of the set, as long as the renumbering that it follows.
    pub(super) fn unhash_frozen(&mut self) {
        if self.aux.faults.frozen_strash_merge || !self.aux.frozen.any() {
            return;
        }
        let ids: Vec<u32> = self.aux.frozen.ids().collect();
        for id in ids {
            self.unhash(id);
        }
    }
}

// What the scan of the multiplexer shapes reads of a session (the gates, a gate, the reads of a node). The ids of the gates are one serial filter
/// of the ids (a load of the row kind for each), small against the cone work of the scan that
/// follows in parallel by blocks of these ids.
impl<B: BorrowMut<BitIr> + Sync> BitNet<B> {
    pub(crate) fn gate_ids(&self) -> Vec<u32> {
        (1..self.body.id_bound())
            .filter(|&id| self.gate_of(id).is_some())
            .collect()
    }

    pub(crate) fn gate(&self, id: u32) -> Option<ConeGate> {
        let g = self.gate_of(id)?;
        Some(ConeGate {
            xor: g.kind == Kind::Xor,
            fanins: g.fanins.map(|l| (l.node(), l.is_compl())),
        })
    }

    pub(crate) fn reads(&self, id: u32) -> u32 {
        u32::try_from(self.fanouts(id).len()).unwrap_or(u32::MAX)
    }
}
