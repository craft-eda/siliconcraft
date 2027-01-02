//! The colours and the selection of the hierarchy of one view: pure state and the operations on
//! it, and the store that the server keeps per content id.
//!
//! A hierarchy is drawn in its own colour, else in that of its nearest coloured ancestor, else
//! uncoloured; a deeper colour wins. The state is a map from node to colour slot (0 to 11, the 12
//! hues of the palette) with a hidden flag, and the selected nodes. Its digest names the tile group
//! `hier-<digest>`, so a tile never stands for two contents. The store keeps the current state, a
//! version that changes with it and the last [`RECENT`] states by digest, so tiles in flight for an
//! older state are still served.

#![allow(
    clippy::many_single_char_names,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::needless_range_loop,
    reason = "passes over the nodes by row index: the nodes and the cells are counted in u32 and a design has far fewer than 2^32 of them"
)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::{Arc, OnceLock};

use craft_api::diag::Diagnostic;
use sc_tiles::hier::{DIMMED, SELECTED};

use super::index::{HierIndex, Sort};
use craft_cmd_base::codes::INSPECT_INVALID;

/// The hues of the palette.
pub const SLOTS: u8 = 12;
/// The bits of a class that are the hue.
const HUE: u8 = sc_tiles::hier::HUE_MASK;
/// The states the store keeps besides the current one.
pub const RECENT: usize = 8;

/// The colour of one node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Colour {
    /// The hue, 0 to 11.
    pub slot: u8,
    /// A hidden colour draws its cells uncoloured.
    pub hidden: bool,
}

/// The colours and the selection.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ColourState {
    /// Own colours by node.
    pub colours: BTreeMap<u32, Colour>,
    /// The selected nodes.
    pub selection: BTreeSet<u32>,
}

/// What `view.colour` does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Op {
    /// The state as it is.
    Get,
    /// Colour `node` with `slot`.
    Set(u32, u8),
    /// Colour the children of `node`, the hues their siblings do not use first.
    Children(u32),
    /// Colour every node at the depth: below the node (`Some`) after clearing the colours below it,
    /// else of the whole tree after clearing every colour.
    Depth(u32, Option<u32>),
    /// Clear the colour of `node`.
    Clear(u32),
    /// Clear the colours below `node`.
    ClearBelow(u32),
    /// Clear every colour.
    ClearAll,
    /// Show or hide the colour of `node`.
    Visible(u32, bool),
    /// Show or hide every colour.
    VisibleAll(bool),
}

fn invalid(m: impl Into<String>) -> Diagnostic {
    Diagnostic::new(INSPECT_INVALID, m.into())
}

impl ColourState {
    /// The state after `op` on the hierarchy `h`.
    #[allow(clippy::too_many_lines, reason = "one arm per operation")]
    ///
    /// # Errors
    /// `APP1415` for a node that is not in the hierarchy, a slot above 11, a node without
    /// children, or a depth the hierarchy does not reach.
    pub fn apply(&self, h: &HierIndex, op: Op) -> Result<ColourState, Diagnostic> {
        let mut s = self.clone();
        let node = |n: u32| {
            if n < h.len() {
                Ok(n)
            } else {
                Err(invalid(format!(
                    "the hierarchy has {} nodes, no node {n}",
                    h.len()
                )))
            }
        };
        match op {
            Op::Get => {}
            Op::Set(n, slot) => {
                node(n)?;
                if slot >= SLOTS {
                    return Err(invalid(format!(
                        "the palette has {SLOTS} colours, no slot {slot}"
                    )));
                }
                let hidden = s.colours.get(&n).is_some_and(|c| c.hidden);
                s.colours.insert(n, Colour { slot, hidden });
            }
            Op::Children(n) => {
                node(n)?;
                let kids = h.children(n, Sort::Area);
                if kids.is_empty() {
                    return Err(invalid("the node has no children to colour"));
                }
                let mut used = [0u32; SLOTS as usize];
                for k in kids {
                    if let Some(c) = s.colours.get(k) {
                        used[usize::from(c.slot)] += 1;
                    }
                }
                // The children without an own colour take the least used hue first, the lowest
                // index among equals; with more children than hues the hues repeat.
                for &k in kids {
                    if s.colours.contains_key(&k) {
                        continue;
                    }
                    let slot = (0..SLOTS)
                        .min_by_key(|i| used[usize::from(*i)])
                        .unwrap_or(0);
                    used[usize::from(slot)] += 1;
                    s.colours.insert(
                        k,
                        Colour {
                            slot,
                            hidden: false,
                        },
                    );
                }
            }
            Op::Depth(depth, Some(n)) => {
                node(n)?;
                let end = h.end(n);
                let reach = (n..end).map(|i| h.depth(i)).max().unwrap_or(0) - h.depth(n);
                if depth == 0 || depth > reach {
                    return Err(invalid(format!(
                        "the node has levels 1 to {reach} below it, not {depth}"
                    )));
                }
                s.colours.retain(|k, _| !(*k > n && *k < end));
                let mut used = [0u32; SLOTS as usize];
                for c in s.colours.values() {
                    used[usize::from(c.slot)] += 1;
                }
                let mut at = vec![n];
                for _ in 0..depth {
                    at = at
                        .iter()
                        .flat_map(|&p| h.children(p, Sort::Area).iter().copied())
                        .collect();
                }
                for k in at {
                    let slot = (0..SLOTS)
                        .min_by_key(|i| used[usize::from(*i)])
                        .unwrap_or(0);
                    used[usize::from(slot)] += 1;
                    s.colours.insert(
                        k,
                        Colour {
                            slot,
                            hidden: false,
                        },
                    );
                }
            }
            Op::Depth(depth, None) => {
                if depth == 0 || depth >= h.levels() {
                    return Err(invalid(format!(
                        "the hierarchy has levels 1 to {}, not {depth}",
                        h.levels() - 1
                    )));
                }
                s.colours.clear();
                // Tree order by area: the largest hierarchies take the first hues.
                let mut at = vec![0u32];
                for _ in 0..depth {
                    at = at
                        .iter()
                        .flat_map(|&p| h.children(p, Sort::Area).iter().copied())
                        .collect();
                }
                for (i, n) in at.into_iter().enumerate() {
                    s.colours.insert(
                        n,
                        Colour {
                            slot: (i % usize::from(SLOTS)) as u8,
                            hidden: false,
                        },
                    );
                }
            }
            Op::Clear(n) => {
                node(n)?;
                s.colours.remove(&n);
            }
            Op::ClearBelow(n) => {
                node(n)?;
                let end = h.end(n);
                s.colours.retain(|k, _| !(*k > n && *k < end));
            }
            Op::ClearAll => s.colours.clear(),
            Op::VisibleAll(on) => {
                for c in s.colours.values_mut() {
                    c.hidden = !on;
                }
            }
            Op::Visible(n, on) => {
                node(n)?;
                match s.colours.get_mut(&n) {
                    Some(c) => c.hidden = !on,
                    None => return Err(invalid("the node has no colour of its own")),
                }
            }
        }
        Ok(s)
    }

    /// The selection after a change: `Some(nodes)` replaces it (or adds to it with `add`), `None`
    /// clears it.
    ///
    /// # Errors
    /// `APP1415` for a node that is not in the hierarchy.
    pub fn select(
        &self,
        h: &HierIndex,
        nodes: Option<&[u32]>,
        add: bool,
    ) -> Result<ColourState, Diagnostic> {
        let mut s = self.clone();
        let Some(nodes) = nodes else {
            s.selection.clear();
            return Ok(s);
        };
        if let Some(n) = nodes.iter().find(|n| **n >= h.len()) {
            return Err(invalid(format!(
                "the hierarchy has {} nodes, no node {n}",
                h.len()
            )));
        }
        if !add {
            s.selection.clear();
        }
        let mut seen = BTreeSet::new();
        for &n in nodes.iter().filter(|n| seen.insert(**n)) {
            // A second pick of a selected node takes it out, as a toggle of an added pick.
            if add && !s.selection.insert(n) {
                s.selection.remove(&n);
            } else if !add {
                s.selection.insert(n);
            }
        }
        Ok(s)
    }

    /// The node whose colour `n` shows: itself or the nearest coloured ancestor.
    #[must_use]
    pub fn source(&self, h: &HierIndex, n: u32) -> Option<u32> {
        let mut at = Some(n);
        while let Some(a) = at {
            if self.colours.contains_key(&a) {
                return Some(a);
            }
            at = h.parent(a);
        }
        None
    }

    /// The class of every node for the tiles: the hue (0 uncoloured, else the slot plus one) with
    /// [`SELECTED`] for a node inside the selection and [`DIMMED`] for one outside it while a
    /// selection exists. The hue is kept under the selection. One pass over the nodes: the cost is
    /// the hierarchy, not the cells.
    #[must_use]
    pub fn classes(&self, h: &HierIndex) -> Vec<u8> {
        let n = h.len() as usize;
        let mut out = vec![0u8; n];
        let mut sel = vec![false; n];
        let any = !self.selection.is_empty();
        for i in 0..n {
            let p = h.parent(i as u32).map(|p| p as usize);
            sel[i] = self.selection.contains(&(i as u32)) || p.is_some_and(|p| sel[p]);
            let inherited = p.map_or(0, |p| out[p] & HUE);
            let hue = match self.colours.get(&(i as u32)) {
                Some(c) if c.hidden => 0,
                Some(c) => c.slot + 1,
                None => inherited,
            };
            let state = if !any {
                0
            } else if sel[i] {
                SELECTED
            } else {
                DIMMED
            };
            out[i] = hue | state;
        }
        out
    }

    /// The digest that names the tile group: the first 8 bytes of the hash of the canonical
    /// bytes, in lower-case hex; `0` for no colour and no selection.
    #[must_use]
    pub fn digest(&self) -> String {
        if self.colours.is_empty() && self.selection.is_empty() {
            return "0".to_owned();
        }
        let mut h = blake3::Hasher::new();
        for (n, c) in &self.colours {
            h.update(&n.to_le_bytes());
            h.update(&[c.slot, u8::from(c.hidden)]);
        }
        h.update(&[0xff; 4]);
        for n in &self.selection {
            h.update(&n.to_le_bytes());
        }
        sc_tiles::hex(&h.finalize().as_bytes()[..8])
    }
}

/// The numbers of a state that every answer of `view.colour` and `view.select` carries, made once
/// per state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Summary {
    /// The own cells of the nodes that show no colour.
    pub uncoloured_cells: u64,
    /// The cells of the selected hierarchies, a nested one counted once.
    pub selected_cells: u64,
    /// The hues in use, ascending.
    pub used: Vec<u8>,
    /// The level of every colour, when they are all on one.
    pub depth: Option<u32>,
    /// How many colours are shown (not hidden).
    pub visible_total: u32,
}

/// Nodes per task of the summary.
const SUMMARY_CHUNK: usize = 16 * 1024;

impl Summary {
    /// The summary of `state` over `h`, with the classes of its nodes `classes`: the uncoloured
    /// cells in parallel chunks of nodes (an integer sum, the same at any thread count), the rest
    /// one pass over the colours and the selection.
    fn of(h: &HierIndex, state: &ColourState, classes: &[u8]) -> Summary {
        let n = classes.len();
        let uncoloured_cells = craft_kernel::map_range(n.div_ceil(SUMMARY_CHUNK), |c| {
            (c * SUMMARY_CHUNK..n.min((c + 1) * SUMMARY_CHUNK))
                .filter(|&i| classes[i] & HUE == 0)
                .map(|i| u64::from(h.own(i as u32).cells))
                .sum::<u64>()
        })
        .into_iter()
        .sum();
        let mut end = 0;
        let mut selected_cells = 0u64;
        for &s in &state.selection {
            if s >= end {
                selected_cells += u64::from(h.sub(s).cells);
                end = h.end(s);
            }
        }
        let used: std::collections::BTreeSet<u8> = state.colours.values().map(|c| c.slot).collect();
        let mut depths = state.colours.keys().map(|k| h.depth(*k));
        let depth = depths
            .next()
            .and_then(|d| depths.all(|e| e == d).then_some(d));
        Summary {
            uncoloured_cells,
            selected_cells,
            used: used.into_iter().collect(),
            depth,
            visible_total: u32::try_from(state.colours.values().filter(|c| !c.hidden).count())
                .unwrap_or(u32::MAX),
        }
    }
}

/// A state with the classes of its nodes and its summary, each made once on the first request
/// that needs it.
#[derive(Debug)]
pub struct Entry {
    /// The state.
    pub state: ColourState,
    /// The digest of the state.
    pub digest: String,
    classes: OnceLock<Arc<[u8]>>,
    summary: OnceLock<Summary>,
    /// Counts the summaries made, shared with the store, for the tests.
    #[cfg(test)]
    made: Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for Entry {
    fn default() -> Self {
        let state = ColourState::default();
        Entry {
            digest: state.digest(),
            state,
            classes: OnceLock::new(),
            summary: OnceLock::new(),
            #[cfg(test)]
            made: Arc::default(),
        }
    }
}

impl Entry {
    /// The classes of the nodes of `h` (`ColourState::classes`), made once.
    pub fn classes(&self, h: &HierIndex) -> &Arc<[u8]> {
        self.classes
            .get_or_init(|| Arc::from(self.state.classes(h)))
    }

    /// The summary of the state over `h`, made once from the classes.
    pub fn summary(&self, h: &HierIndex) -> &Summary {
        self.summary.get_or_init(|| {
            #[cfg(test)]
            self.made.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Summary::of(h, &self.state, self.classes(h))
        })
    }

    /// An entry of `state` named `digest`, for the tests.
    #[cfg(test)]
    pub(crate) fn named(state: ColourState, digest: &str) -> Entry {
        Entry {
            state,
            digest: digest.to_owned(),
            ..Entry::default()
        }
    }
}

/// The state of a view: the current colours and the recent ones by digest.
#[derive(Debug, Default)]
pub struct Store {
    version: u64,
    current: Arc<Entry>,
    recent: VecDeque<(String, Arc<Entry>)>,
    /// Counts the summaries the entries of the store made, for the tests: one counter per store,
    /// so tests that run at the same time in one process do not share it.
    #[cfg(test)]
    pub(crate) made: Arc<std::sync::atomic::AtomicUsize>,
}

impl Store {
    /// The version: it grows with every change.
    #[must_use]
    pub fn version(&self) -> u64 {
        self.version
    }

    /// The current state.
    #[must_use]
    pub fn current(&self) -> &ColourState {
        &self.current.state
    }

    /// The current state with its classes and summary, to read after the lock is released.
    #[must_use]
    pub fn current_entry(&self) -> Arc<Entry> {
        Arc::clone(&self.current)
    }

    /// Makes `s` current; the version grows when it differs. The state is kept by digest, the
    /// oldest of [`RECENT`] dropped.
    pub fn set(&mut self, s: ColourState) {
        if s == self.current.state {
            return;
        }
        let digest = s.digest();
        let e = Arc::new(Entry {
            state: s,
            digest: digest.clone(),
            classes: OnceLock::new(),
            summary: OnceLock::new(),
            #[cfg(test)]
            made: Arc::clone(&self.made),
        });
        self.version += 1;
        self.current = Arc::clone(&e);
        self.recent.retain(|(d, _)| *d != digest);
        self.recent.push_back((digest, e));
        while self.recent.len() > RECENT {
            self.recent.pop_front();
        }
    }

    /// The state of `digest`, if it is current or recent.
    #[must_use]
    pub fn by_digest(&self, digest: &str) -> Option<Arc<Entry>> {
        if self.current.digest == digest {
            return Some(Arc::clone(&self.current));
        }
        self.recent
            .iter()
            .find(|(d, _)| d == digest)
            .map(|(_, e)| Arc::clone(e))
    }
}
