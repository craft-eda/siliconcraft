//! Window sampling: how far the logic of a module is from the exact optimum, window by window.
//!
//! A window is a cut of a logic node (the root) with its maximum fanout-free cone inside the
//! cut: the nodes that only the root uses, down to the leaves of the cut. The cone is computed
//! in the Bit IR of the module, so it counts XAG gates (an AND and an XOR each cost 1), the
//! basis of [`super::optimum`]. The cuts are the priority cuts of the mapper's cut
//! enumeration (`map::cuts::enumerate`: 8 kept per node, Mishchenko, Chatterjee and Brayton,
//! ICCAD 2007), the same set a cut-based rewrite tries.
//!
//! `gain = |cone| - optimum`. The cone can be replaced by a circuit of `optimum` gates over the
//! leaves, and nothing outside the cone reads a cone node but the root, so a positive gain is a
//! proven missed improvement. With reuse of nodes outside the cone a replacement could cost
//! even less, so the gain is a lower bound of what a DAG-aware rewrite saves. A window whose
//! optimum is not decided within the budget is `open`; it has no gain, only a bound.
//!
//! Parallel: the roots are cut in parallel (one task per root, results in root order); the
//! optimum is computed once for each NPN class of the table over its support, one task per
//! class with its own [`Job::child`], tasks in class order; the rows are put together serially
//! in root order. The result is the same at any thread count. Memory: the cut store of the
//! module plus one solver per running task (the clauses of one question).

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::{BModuleId, BitIr, NodeId, NodeKind};
use sc_kernel::{Job, map_range};

use super::{Class, ExactOpts, Optimum, class_of, optimum};
use crate::map::cuts::{Cuts, enumerate};

/// What to sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WindowOpts {
    /// The number of roots drawn (all of them when the module has fewer).
    pub count: usize,
    /// The seed of the draw.
    pub seed: u64,
    /// The fewest leaves of a cut that makes a window.
    pub min_leaves: u8,
    /// The most leaves, at most 6.
    pub max_leaves: u8,
    /// The priority cuts kept per node.
    pub keep: u16,
}

impl Default for WindowOpts {
    fn default() -> Self {
        WindowOpts {
            count: 1000,
            seed: 0,
            min_leaves: 4,
            max_leaves: 6,
            keep: 8,
        }
    }
}

/// One window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Window {
    /// The root.
    pub root: NodeId,
    /// The leaves of the cut, ascending.
    pub leaves: Vec<NodeId>,
    /// The table of the root over the leaves.
    pub tt: u64,
    /// The gates of the cone.
    pub cone: u32,
}

/// What is known of the optimum of a window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Known {
    /// The least number of gates, proved.
    Exact(u32),
    /// No circuit below this number of gates exists (proved); the optimum itself is not known.
    AtLeast(u32),
}

/// The best window of one root and one leaf count.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The root.
    pub root: NodeId,
    /// The leaf count of the cuts of this row.
    pub k: u8,
    /// The cuts of this root with `k` leaves that were tried.
    pub tried: u32,
    /// The window of the largest proven gain (the first of equals).
    pub window: Window,
    /// What is known of the optimum of that window.
    pub known: Known,
    /// The proven gain of the row: the largest `cone - optimum` over the exact windows, 0 when
    /// there is none.
    pub gain: u32,
    /// Whether some window of the row is open and could have a gain above `gain`.
    pub open: bool,
}

/// The result of one run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// The roots drawn.
    pub roots: usize,
    /// One row for each root and leaf count that has a cut.
    pub rows: Vec<Row>,
    /// The NPN classes asked.
    pub classes: usize,
    /// The classes whose optimum is not decided.
    pub open_classes: usize,
}

/// The `SplitMix64` step.
fn mix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// `count` of the logic nodes (AND and XOR) of module `m`, drawn without repeats from `seed`,
/// ascending. All of them when there are at most `count`.
#[must_use]
pub fn sample_roots(ir: &BitIr, m: BModuleId, count: usize, seed: u64) -> Vec<NodeId> {
    let logic: Vec<NodeId> = ir
        .nodes_of(m)
        .into_iter()
        .filter(|&n| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor))
        .collect();
    if count >= logic.len() {
        return logic;
    }
    // Floyd's sampling: `count` distinct indices.
    let mut state = seed;
    let mut chosen: BTreeSet<usize> = BTreeSet::new();
    for j in logic.len() - count..logic.len() {
        let t = (mix(&mut state) % (j as u64 + 1)) as usize;
        if !chosen.insert(t) {
            chosen.insert(j);
        }
    }
    chosen.into_iter().map(|i| logic[i]).collect()
}

/// The gates of the maximum fanout-free cone of `root` inside `leaves` (ascending): the root
/// and every logic node under it, above the leaves, that only the cone reads. `uses` is the
/// number of readers of a node (edges of logic nodes and every other consumer).
#[must_use]
pub fn cone_size(ir: &BitIr, uses: &dyn Fn(NodeId) -> u32, root: NodeId, leaves: &[NodeId]) -> u32 {
    let is_leaf = |n: NodeId| leaves.binary_search_by_key(&n.raw(), |l| l.raw()).is_ok();
    let logic = |n: NodeId| matches!(ir.node_kind(n), NodeKind::And | NodeKind::Xor);
    let mut refs: BTreeMap<u32, u32> = BTreeMap::new();
    let mut stack = vec![root];
    let mut count = 0;
    while let Some(n) = stack.pop() {
        count += 1;
        for f in ir.fanins(n) {
            let c = f.node();
            if is_leaf(c) || !logic(c) {
                continue;
            }
            let left = refs.entry(c.raw()).or_insert_with(|| uses(c));
            *left = left.saturating_sub(1);
            if *left == 0 {
                stack.push(c);
            }
        }
    }
    count
}

/// Every window of the sampled roots: each kept cut with `min_leaves` to `max_leaves` leaves,
/// in root order and then the order of the cut set.
#[must_use]
pub fn windows(ir: &BitIr, cuts: &Cuts, roots: &[NodeId], o: &WindowOpts) -> Vec<Vec<Window>> {
    map_range(roots.len(), |i| {
        let root = roots[i];
        cuts.mappable(root)
            .iter()
            .filter(|c| (o.min_leaves..=o.max_leaves).contains(&c.size()))
            .map(|c| Window {
                root,
                leaves: c.leaves().to_vec(),
                tt: c.tt(),
                cone: cone_size(ir, &|n| cuts.uses(n), root, c.leaves()),
            })
            .collect()
    })
}

/// Samples the windows of module `m` and finds their optima.
///
/// # Errors
/// The errors of the job (`KRN0002`, `KRN0003`).
pub fn analyse(
    ir: &BitIr,
    m: BModuleId,
    o: &WindowOpts,
    ex: &ExactOpts,
    job: &Job,
) -> Result<Report, Diagnostic> {
    let roots = sample_roots(ir, m, o.count, o.seed);
    let cuts = enumerate(ir, m, o.max_leaves.min(6), o.keep);
    let wins = windows(ir, &cuts, &roots, o);
    let classes: BTreeSet<Class> = wins
        .iter()
        .flatten()
        .map(|w| class_of(w.tt, w.leaves.len() as u8))
        .collect();
    let list: Vec<Class> = classes.into_iter().collect();
    let solved: Vec<Result<Optimum, Diagnostic>> = map_range(list.len(), |i| {
        let c = list[i];
        optimum(c.tt, c.k, ex, &job.child(None))
    });
    let mut known: BTreeMap<Class, Known> = BTreeMap::new();
    let mut open_classes = 0;
    for (c, r) in list.iter().zip(solved) {
        known.insert(
            *c,
            match r? {
                Optimum::Exact { gates, .. } => Known::Exact(gates),
                Optimum::Open { lower } => {
                    open_classes += 1;
                    Known::AtLeast(lower)
                }
            },
        );
    }
    let mut rows = Vec::new();
    for per_root in &wins {
        for k in o.min_leaves..=o.max_leaves {
            let of_k: Vec<&Window> = per_root
                .iter()
                .filter(|w| w.leaves.len() == usize::from(k))
                .collect();
            if of_k.is_empty() {
                continue;
            }
            let mut best: Option<(&Window, Known, u32)> = None;
            let mut open = false;
            let mut open_best: Option<(&Window, Known)> = None;
            for w in &of_k {
                let kn = known[&class_of(w.tt, k)];
                match kn {
                    Known::Exact(opt) => {
                        let g = w.cone.saturating_sub(opt);
                        if best.is_none_or(|b| g > b.2) {
                            best = Some((w, kn, g));
                        }
                    }
                    Known::AtLeast(lo) => {
                        if w.cone > lo {
                            open = true;
                        }
                        if open_best.is_none() {
                            open_best = Some((w, kn));
                        }
                    }
                }
            }
            let (window, kn, gain) = match (best, open_best) {
                (Some((w, kn, g)), _) => (w.clone(), kn, g),
                (None, Some((w, kn))) => (w.clone(), kn, 0),
                (None, None) => continue,
            };
            // An open window counts only where it could beat the proven gain.
            let open = open
                && of_k.iter().any(|w| match known[&class_of(w.tt, k)] {
                    Known::AtLeast(lo) => w.cone.saturating_sub(lo) > gain,
                    Known::Exact(_) => false,
                });
            rows.push(Row {
                root: window.root,
                k,
                tried: of_k.len() as u32,
                window,
                known: kn,
                gain,
                open,
            });
        }
    }
    Ok(Report {
        roots: roots.len(),
        rows,
        classes: list.len(),
        open_classes,
    })
}
