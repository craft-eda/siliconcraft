//! The clock network: the trees of one clock from its source, joined at the clock gates.
//!
//! The record has one tree per gated domain: the tree of a clock port ends in gate leaves, and the
//! tree below a gate has the gate output as its root (`TreeMeta::parent_gate` names the gate input
//! pin). A viewer wants one picture from the port down through the gates, so a network joins
//! them: the nodes of the trees of a network are numbered one after the other in tree order (the
//! global number of a node is the offset of its tree plus its number in the tree), the root of a
//! tree below a gate is a child of the gate node, and a gate node counts everything below it.
//!
//! This file knows the record only: which trees form a network, their offsets, and which gate
//! holds which tree. The scan for gates reads the role column of each tree once, in parallel
//! over the trees (a scan of bytes, not of nodes' data); everything else is the number of trees
//! and gates.

use std::collections::BTreeMap;

use sc_ctree::record::Role;
use sc_ctree::{ClockTreeRecord, Obj};

/// The networks of a record.
#[derive(Debug, Default, Clone)]
pub struct Networks {
    /// The root tree of the network of each tree (a tree without a gate above is its own root).
    pub root: Vec<u32>,
    /// The global number of node 0 of each tree within its network.
    pub offset: Vec<u32>,
    /// The tree below the gate node `(tree, node)`.
    pub below: BTreeMap<(u32, u32), u32>,
    /// The gate node `(tree, node)` above each tree, if any.
    pub above: Vec<Option<(u32, u32)>>,
    /// The trees of each network by root: the root tree first, then the others in tree order.
    pub members: BTreeMap<u32, Vec<u32>>,
}

impl Networks {
    /// The networks of `rec`.
    #[must_use]
    pub fn of(rec: &ClockTreeRecord) -> Networks {
        use rayon::prelude::*;
        let trees = rec.trees();
        let n = trees.len();
        let by_pin: BTreeMap<u32, u32> = trees
            .iter()
            .enumerate()
            .filter_map(|(k, t)| {
                t.meta()
                    .parent_gate
                    .map(|g| (g, u32::try_from(k).unwrap_or(u32::MAX)))
            })
            .collect();
        let mut below = BTreeMap::new();
        let mut above: Vec<Option<(u32, u32)>> = vec![None; n];
        if !by_pin.is_empty() {
            let found: Vec<Vec<(u32, u32, u32)>> = trees
                .par_iter()
                .enumerate()
                .map(|(k, t)| {
                    (0..t.len())
                        .filter(|&i| t.role(i) == Role::Gate)
                        .filter_map(|i| match t.obj(i) {
                            Obj::Pin(p) => by_pin
                                .get(&p.raw())
                                .map(|&c| (u32::try_from(k).unwrap_or(u32::MAX), i, c)),
                            _ => None,
                        })
                        .collect()
                })
                .collect();
            for (k, i, c) in found.into_iter().flatten() {
                if (c as usize) < n && c != k && above[c as usize].is_none() {
                    below.insert((k, i), c);
                    above[c as usize] = Some((k, i));
                }
            }
        }
        // The root of each tree: up the gates, with a bound against a loop in bad data.
        let mut root: Vec<u32> = (0..n).map(|k| u32::try_from(k).unwrap_or(0)).collect();
        for (k, r) in root.iter_mut().enumerate() {
            let mut at = k;
            for _ in 0..=n {
                match above[at] {
                    Some((p, _)) => at = p as usize,
                    None => break,
                }
            }
            *r = u32::try_from(at).unwrap_or(0);
        }
        // The root tree first (its node 0 is the source of the network), the others in tree order.
        let mut members: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
        for (k, &r) in root.iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(0);
            let m = members.entry(r).or_insert_with(|| vec![r]);
            if k != r {
                m.push(k);
            }
        }
        let mut offset = vec![0u32; n];
        for m in members.values() {
            let mut at = 0u32;
            for &k in m {
                offset[k as usize] = at;
                at = at.saturating_add(trees[k as usize].len());
            }
        }
        Networks {
            root,
            offset,
            below,
            above,
            members,
        }
    }

    /// The root tree of the network of tree `k`.
    #[must_use]
    pub fn root_of(&self, k: u32) -> u32 {
        self.root.get(k as usize).copied().unwrap_or(k)
    }

    /// The trees of the network of tree `k`: its root first, then the others in tree order.
    #[must_use]
    pub fn trees_of(&self, k: u32) -> &[u32] {
        self.members
            .get(&self.root_of(k))
            .map_or(&[][..], Vec::as_slice)
    }

    /// The nodes of the network of tree `k`.
    #[must_use]
    pub fn total(&self, rec: &ClockTreeRecord, k: u32) -> u32 {
        self.trees_of(k)
            .iter()
            .map(|&t| rec.trees()[t as usize].len())
            .fold(0, u32::saturating_add)
    }

    /// The tree and the node in it of the global node `g` of the network of tree `k`.
    #[must_use]
    pub fn locate(&self, rec: &ClockTreeRecord, k: u32, g: u32) -> Option<(u32, u32)> {
        let m = self.trees_of(k);
        let at = m.partition_point(|&t| self.offset[t as usize] <= g);
        let t = *m.get(at.checked_sub(1)?)?;
        let local = g - self.offset[t as usize];
        (local < rec.trees()[t as usize].len()).then_some((t, local))
    }

    /// The levels from the source to the deepest node of tree `k`: the repeaters and gates on the
    /// path of each gate above it, then its own levels.
    #[must_use]
    #[allow(
        clippy::many_single_char_names,
        reason = "k the tree, p the tree above, g its gate, t that tree, n and i nodes"
    )]
    pub fn depth(&self, rec: &ClockTreeRecord, k: u32, own_levels: u32) -> u32 {
        let mut total = own_levels;
        let mut at = k;
        for _ in 0..=self.root.len() {
            let Some((p, g)) = self.above.get(at as usize).copied().flatten() else {
                break;
            };
            let t = &rec.trees()[p as usize];
            let mut i = Some(g);
            while let Some(n) = i {
                if matches!(t.role(n), Role::Buffer | Role::Inverter | Role::Gate) {
                    total = total.saturating_add(1);
                }
                i = t.parent(n);
            }
            at = p;
        }
        total
    }
}

/// What a served view keeps of its networks, so a request does not find them again: the networks
/// of the record (one scan of the roles of its nodes) and, for each network, the composed
/// aggregates of its trees. It lives in the timer model (`TimerModel::cached`), so it lives and
/// dies with the timer and the record it was made from. A session without a served view makes
/// one for the call.
#[derive(Default)]
pub struct NetCache {
    networks: std::sync::OnceLock<std::sync::Arc<Networks>>,
    nets: std::sync::Mutex<std::collections::HashMap<u32, std::sync::Arc<super::cut::Net>>>,
    /// How many times a scan or a composition was made; a test reads it.
    built: std::sync::atomic::AtomicUsize,
}

impl NetCache {
    /// The networks of `rec`, found once.
    pub fn networks(&self, rec: &ClockTreeRecord) -> std::sync::Arc<Networks> {
        std::sync::Arc::clone(self.networks.get_or_init(|| {
            self.built.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::sync::Arc::new(Networks::of(rec))
        }))
    }

    /// The composed net of the network with root tree `root`, made by `make` the first time.
    ///
    /// # Errors
    /// The error of `make`.
    pub fn net(
        &self,
        root: u32,
        make: impl FnOnce() -> Result<super::cut::Net, craft_api::diag::Diagnostic>,
    ) -> Result<std::sync::Arc<super::cut::Net>, craft_api::diag::Diagnostic> {
        if let Some(n) = self
            .nets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&root)
        {
            return Ok(std::sync::Arc::clone(n));
        }
        let fresh = std::sync::Arc::new(make()?);
        self.built.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut m = self
            .nets
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(std::sync::Arc::clone(m.entry(root).or_insert(fresh)))
    }

    /// The scans and compositions made so far.
    #[cfg(test)]
    #[must_use]
    pub fn built(&self) -> usize {
        self.built.load(std::sync::atomic::Ordering::SeqCst)
    }
}
