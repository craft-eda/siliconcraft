//! The use index: the slots that read a chosen set of nodes, so that an edit costs by the
//! readers of the nodes it touches and not by the design.
//!
//! A pass that replaces many nodes at once builds the index once (one scan of the design,
//! which splits into parts that run in parallel) for the nodes it replaces. The edit then
//! reads the lists of the nodes it changes, and keeps the lists of the tracked nodes true: a
//! slot that now reads a tracked node is added to its list. A
//! list may hold entries that are stale (the row is dead or the slot reads another node
//! now) or twice; every read checks each entry against the tables, sorts the list and
//! drops the repeats and the stale entries.

use std::collections::{BTreeMap, HashMap};

use craft_api::diag::Diagnostic;

use super::{BitIr, BitMark, NONE, Owner, Slot, bit0101};
use crate::ids::{BModuleId, NodeId};
use crate::lit::Lit;

/// The slots that read tracked nodes, found by one part of a scan. See
/// [`UseIndex::scan_part`].
#[derive(Debug, Default)]
pub struct Hits(Vec<(u32, Slot)>);

/// The readers of a set of tracked nodes. See the module documentation.
#[derive(Clone, Debug, Default)]
pub struct UseIndex {
    // Keyed by node, looked up only, never iterated.
    lists: HashMap<u32, Vec<Slot>>,
}

fn part_mark(end: BitMark, p: u32, parts: u32) -> BitMark {
    let cut = |n: u32| -> u32 {
        let v = u64::from(n) * u64::from(p) / u64::from(parts.max(1));
        u32::try_from(v).unwrap_or(n)
    };
    BitMark {
        modules: end.modules,
        nodes: cut(end.nodes),
        seqs: cut(end.seqs),
        cells: cut(end.cells),
        insts: cut(end.insts),
        ports: cut(end.ports),
        tris: cut(end.tris),
        compactions: end.compactions,
    }
}

impl UseIndex {
    /// An index that tracks `nodes` (the constant is never tracked). Its lists are empty
    /// until a scan fills them.
    #[must_use]
    pub fn new(nodes: impl IntoIterator<Item = NodeId>) -> Self {
        let lists = nodes
            .into_iter()
            .filter(|n| n.raw() != 0)
            .map(|n| (n.raw(), Vec::new()))
            .collect();
        Self { lists }
    }

    /// The readers of tracked nodes among part `part` of `parts` of the rows of the design.
    /// The parts are contiguous and cover every row once, so the parts can run in parallel
    /// and be absorbed ([`UseIndex::absorb`]) in any fixed order.
    #[must_use]
    pub fn scan_part(&self, ir: &BitIr, part: u32, parts: u32) -> Hits {
        let end = ir.mark();
        let (lo, hi) = (part_mark(end, part, parts), part_mark(end, part + 1, parts));
        let mut hits = Vec::new();
        for s in ir.slots_between(lo, hi) {
            let v = ir.read(s);
            if v != NONE && self.lists.contains_key(&(v >> 1)) {
                hits.push((v >> 1, s));
            }
        }
        Hits(hits)
    }

    /// Adds the readers one part of a scan found.
    pub fn absorb(&mut self, hits: Hits) {
        for (n, s) in hits.0 {
            if let Some(l) = self.lists.get_mut(&n) {
                l.push(s);
            }
        }
    }

    fn push(&mut self, node: u32, s: Slot) {
        if let Some(l) = self.lists.get_mut(&node) {
            l.push(s);
        }
    }

    /// The live slots that read `node`, sorted, each once. Cleans the list.
    pub(crate) fn readers(&mut self, ir: &BitIr, node: u32) -> Vec<Slot> {
        let Some(l) = self.lists.get_mut(&node) else {
            return Vec::new();
        };
        ir.probes().entries.add(l.len() as u64);
        l.retain(|&s| ir.slot_reads(s, node));
        l.sort_unstable();
        l.dedup();
        l.clone()
    }
}

impl BitIr {
    /// Whether the slot is in a live row and reads `node`. Sequential, cell, instance, port
    /// and tri-state rows are never killed by the edits that keep an index, so only gate
    /// rows can go stale.
    fn slot_reads(&self, s: Slot, node: u32) -> bool {
        let live = match s {
            Slot::Fanin(i, _) => *self.nodes.alive.get(i),
            _ => true,
        };
        live && self.uses(s, node)
    }

    /// [`BitIr::replace_uses_many`] with the readers from `idx`: the cost follows the
    /// readers of the replaced nodes. Keeps `idx` true.
    ///
    /// # Errors
    /// As `replace_uses_many`, and `BIT0101` for a replaced node that is not tracked (nothing
    /// changes).
    pub fn replace_uses_many_indexed(
        &mut self,
        idx: &mut UseIndex,
        pairs: &[(Lit, Lit)],
    ) -> Result<u32, Diagnostic> {
        let mut map: BTreeMap<u32, (Lit, Lit, Option<Owner>)> = BTreeMap::new();
        for &(old, new) in pairs {
            self.check_node(old.node())?;
            let o = old.node().raw();
            if o == 0 {
                return Err(bit0101("the constant cannot be replaced".to_owned()));
            }
            self.check_lit(BModuleId::new(*self.nodes.module.get(o)), new)?;
            if new.node() == old.node() {
                if new == old {
                    continue;
                }
                return Err(bit0101(format!(
                    "{} cannot be replaced by itself with another polarity",
                    old.node()
                )));
            }
            if !idx.lists.contains_key(&o) {
                return Err(bit0101(format!(
                    "{} is not tracked by the use index",
                    old.node()
                )));
            }
            let own = self.owner_of(new.node().raw());
            if map.insert(o, (old, new, own)).is_some() {
                return Err(bit0101(format!("{} is replaced twice", old.node())));
            }
        }
        if let Some((_, new, _)) = map.values().find(|v| map.contains_key(&v.1.node().raw())) {
            return Err(bit0101(format!(
                "{} is replaced and also a replacement",
                new.node()
            )));
        }
        let mut hits: Vec<(Slot, u32, u32)> = Vec::new();
        for (&o, &(old, new, own)) in &map {
            for s in idx.readers(self, o) {
                if own.is_some_and(|w| self.owns(w, s)) {
                    continue;
                }
                let u = self.read(s);
                hits.push((s, new.raw() ^ ((u ^ old.raw()) & 1), new.node().raw()));
            }
        }
        let count = u32::try_from(hits.len()).unwrap_or(NONE);
        let mut rows = Vec::new();
        for (s, v, to) in hits {
            self.write_raw(s, v);
            match s {
                Slot::Fanin(i, _) => rows.push(i),
                _ => idx.push(to, s),
            }
        }
        for i in rows {
            self.sort_fanin(i);
            // Sorting can swap the operands, so the slots are recorded by their new place.
            let f = *self.nodes.fanin.get(i);
            for (k, &u) in f.iter().enumerate() {
                if u != NONE {
                    idx.push(u >> 1, Slot::Fanin(i, k));
                }
            }
        }
        let moved: Vec<(Lit, Lit)> = map.values().map(|&(o, n, _)| (o, n)).collect();
        self.follow_arith(&moved);
        Ok(count)
    }
}
