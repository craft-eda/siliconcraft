//! The use index: the slots that read a chosen set of nodes, so that an edit costs by the
//! readers of the nodes it touches and not by the design.
//!
//! A pass that splices many optimisation jobs builds the index once (one scan of the
//! design, which splits into parts that run in parallel) for the nodes its jobs read and
//! replace. Each edit then reads the lists of the nodes it changes, and keeps the lists of
//! the tracked nodes true: a slot that now reads a tracked node is added to its list. A
//! list may hold entries that are stale (the row is dead or the slot reads another node
//! now) or twice; every read checks each entry against the tables, sorts the list and
//! drops the repeats and the stale entries.

use std::collections::{BTreeMap, HashMap};

use sc_api::diag::Diagnostic;
use sc_db::error::DB0002;

use super::{BitIr, BitMark, NONE, Owner, Slot, bit0101};
use crate::codes::BIT0003;
use crate::ids::{BModuleId, NodeId};
use crate::kind::NodeKind;
use crate::lit::Lit;

#[cfg(test)]
thread_local! {
    /// The list entries that edits read on this thread, for the tests that pin their cost.
    static ENTRIES_READ: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

#[inline]
fn read_entries(n: usize) {
    #[cfg(test)]
    ENTRIES_READ.with(|c| c.set(c.get() + n as u64));
    #[cfg(not(test))]
    let _ = n;
}

/// The list entries the edits read on this thread so far (tests only).
#[cfg(test)]
pub(crate) fn entries_read() -> u64 {
    ENTRIES_READ.with(std::cell::Cell::get)
}

/// The slots that read tracked nodes, found by one part of a scan. See
/// [`UseIndex::scan_part`].
#[derive(Debug, Default)]
pub struct Hits(Vec<(u32, Slot)>);

/// The readers of a set of tracked nodes. See the module documentation.
#[derive(Debug, Default)]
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

    /// Tracks `nodes` too (the constant is never tracked). For an index built in parts.
    pub fn track(&mut self, nodes: impl IntoIterator<Item = NodeId>) {
        for n in nodes.into_iter().filter(|n| n.raw() != 0) {
            self.lists.entry(n.raw()).or_default();
        }
    }

    /// The number of tracked nodes.
    #[must_use]
    pub fn tracked(&self) -> usize {
        self.lists.len()
    }

    /// Whether `n` is tracked.
    #[must_use]
    pub fn is_tracked(&self, n: NodeId) -> bool {
        self.lists.contains_key(&n.raw())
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

    /// One scan of the whole design, for a caller that does not split it.
    pub fn scan(&mut self, ir: &BitIr) {
        let h = self.scan_part(ir, 0, 1);
        self.absorb(h);
    }

    /// Scans the design again for the tracked nodes, dropping what the lists held. For a
    /// caller that changed the design by an edit that does not keep the index.
    pub fn rescan(&mut self, ir: &BitIr) {
        for l in self.lists.values_mut() {
            l.clear();
        }
        self.scan(ir);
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
        read_entries(l.len());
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

    /// [`BitIr::and`] that also records the readers of the new node's operands.
    ///
    /// # Errors
    /// As [`BitIr::and`].
    pub fn and_indexed(
        &mut self,
        idx: &mut UseIndex,
        m: BModuleId,
        a: Lit,
        b: Lit,
        dp: Option<sc_core::id::DpRegionId>,
    ) -> Result<Lit, Diagnostic> {
        let l = self.and(m, a, b, dp)?;
        let i = l.node().raw();
        idx.lists.entry(i).or_default();
        let f = *self.nodes.fanin.get(i);
        for (k, &u) in f.iter().enumerate() {
            if u != NONE {
                idx.push(u >> 1, Slot::Fanin(i, k));
            }
        }
        Ok(l)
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

    /// [`BitIr::kill_unused_gates`] with the readers from `idx`. Every node must be tracked.
    ///
    /// # Errors
    /// As `kill_unused_gates`, and `BIT0101` for a node that is not tracked.
    pub(crate) fn kill_unused_gates_indexed(
        &mut self,
        idx: &mut UseIndex,
        nodes: &[NodeId],
    ) -> Result<u32, Diagnostic> {
        let mut uses: HashMap<u32, u32> = HashMap::with_capacity(nodes.len());
        for n in nodes {
            let r = n.raw();
            if uses.contains_key(&r) {
                continue;
            }
            if !idx.lists.contains_key(&r) {
                return Err(bit0101(format!("{n} is not tracked by the use index")));
            }
            let c = idx
                .readers(self, r)
                .into_iter()
                .filter(|s| !matches!(s, Slot::Fanin(i, _) if *i == r))
                .count();
            uses.insert(r, u32::try_from(c).unwrap_or(u32::MAX));
        }
        let mut killed = 0;
        for &n in nodes.iter().rev() {
            if n.raw() >= self.nodes.alive.len() {
                return Err(Diagnostic::new(DB0002, format!("{n} is out of range")));
            }
            if n.raw() == 0 {
                return Err(Diagnostic::new(
                    BIT0003,
                    "node 0 is the constant and cannot be removed",
                ));
            }
            self.check_node(n)?;
            if !matches!(self.node_kind(n), NodeKind::And | NodeKind::Xor) {
                return Err(bit0101(format!("{n} is not an and or xor node")));
            }
            if uses.get(&n.raw()).copied().unwrap_or(0) > 0 {
                continue;
            }
            let fanins = *self.nodes.fanin.get(n.raw());
            self.nodes.alive.set(n.raw(), false);
            killed += 1;
            for f in fanins {
                if f != NONE
                    && f >> 1 != n.raw()
                    && let Some(c) = uses.get_mut(&(f >> 1))
                {
                    *c = c.saturating_sub(1);
                }
            }
        }
        Ok(killed)
    }
}
