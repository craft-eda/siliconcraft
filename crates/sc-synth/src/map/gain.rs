//! The forward and backward phases of the gain-based mapper (Hu, Watanabe, Kondratyev and
//! Marek-Sadowska, "Gain-based technology mapping for discrete-size cell libraries", DAC 2003,
//! section 3.1 p. 576 to 577, sections 3.2.1 and 3.2.3 p. 577 to 578; key `hu03`). The backward
//! phase is the last part of this file.
//!
//! Every node phase keeps the set of non-inferior solutions `(D, L)`: the arrival `D` in ps and
//! the maximum load `L` in fF that the driver of the solution can take at that arrival. A match
//! of a gain class `c` (see `matchlib/gain.rs`) on leaf solutions `s_i` gives
//!
//! - `D = max_i D(s_i) + d(c)`, with `d(c)` the class delay;
//! - `L = C_L[j](c)` for the largest `j` with `L(s_i) > C_IN[j](c) + C_2pin` for every `i`
//!   (EQ5 with EQ6). No such `j`: the match has no solution for these leaf solutions.
//!
//! Departure from Hu: the matches are the cut matches of our cut enumeration (NPN classes),
//! not tree patterns; [`GainMatch::from_cut_match`] turns a `matchlib::Match` into one.
//!
//! Departure from Hu (our reading, not Hu's): Hu builds buffer solutions from buffer cells
//! (p. 577). Here an inverter pair also acts as a buffer: the inverter classes give a phase from
//! the other phase and the step repeats, so two inverters in a row appear when they are
//! non-inferior.
//!
//! - A match is evaluated by folding its leaves one at a time. The partial state is the pair
//!   (largest `D`, smallest `L`) and only the non-inferior partial pairs are kept, so the product
//!   of the leaf fronts is never built. This is exact: `D` of the match grows with the largest leaf
//!   `D` and `j` grows with the smallest leaf `L`.
//! - Solutions through the single-input cells of the library are added at the end of a node:
//!   an inverter gives a phase from the other phase, a buffer gives a phase from itself.
//!   They are kept only when they are non-inferior, and the step repeats until nothing is
//!   added (a buffer chain, an inverter pair). It ends: a solution is kept only when its `L`
//!   exceeds the `L` of every solution it came from, `L` takes values in the finite `C_L` lists
//!   of the classes, and `D` grows along a chain.
//! - A solution `a` dominates `b` when `a.D <= b.D` and `a.L >= b.L`. A front is sorted by `D`
//!   ascending and so has `L` strictly ascending. Equal pairs keep the first in candidate order:
//!   the input drive, then the matches in the order given, then the inverter and buffer
//!   classes in class order. The caller sorts the matches by class and cell ID.
//! - No area is recorded (Hu p. 576).
//!
//! Primary inputs and register outputs come as [`Drive`] values per phase: arrival and
//! maximum load: the engine (`gain_engine.rs`) takes the arrival from the module times and the max
//! load from the driving cell of the input or the flop of the register. The constant
//! `C_2pin`, the capacitance of a two-pin wire, is a parameter; the wire-load model gives it.
//!
//! Size of a front: the `L` values are strictly ascending and each is a `C_L` value of a class
//! the node can use (a matched class or an inverter or buffer class) or the input drive of
//! its phase, so a front has at most that many solutions. [`GainLib::front_bound`] counts the
//! distinct `C_L` values over all classes of the library and so bounds every node, plus 1 for the
//! drive; it is a bound over all classes, not per node. The bound is derived from the data;
//! nothing is capped. A partial pair of a match has `L` among the leaf `L` values, so a partial
//! front has at most the sum of the leaf front sizes.
//!
//! Parallel by level: a node's level is one more than the highest level of its leaves, and the
//! nodes of a level run in parallel (`sc_kernel::map_range`, costliest node first by leaf count), each
//! reading only fronts of lower levels. Results are written back per level in node order, so
//! the fronts are identical at any thread count. The serial parts are the level scan (linear in
//! the nodes and leaves) and the write-back (one move per node). Memory: the fronts of the
//! nodes given, indexed by the dense local index of the caller, plus per task the partial
//! fronts of one node.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::Lit;
use sc_core::id::LibCellId;

use super::cover::Gate;
use crate::codes::{SYN0438, SYN0459, SYN0460};
use crate::matchlib::Match;
use crate::matchlib::gain::{GainClass, GainLib};

/// Arrival and maximum load of a driver, for a primary input or a register output phase.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Drive {
    /// Arrival time in ps.
    pub arrival_ps: f64,
    /// The largest load in fF that keeps that arrival.
    pub max_load_ff: f64,
}

/// A leaf of a match: a node of the network and the phase of it that the cell input reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Leaf {
    /// Dense index of the node.
    pub node: u32,
    /// 0 for the node, 1 for its complement.
    pub phase: u8,
}

/// A cell class placed at a node: it gives the node when `phase` is 0 and its complement when 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GainMatch {
    /// Index into `GainLib::classes`.
    pub class: u32,
    /// The phase of the node that the class output gives.
    pub phase: u8,
    /// The leaf of each input of the class, in input order.
    pub leaves: Vec<Leaf>,
}

/// Cell to class index of a [`GainLib`].
#[derive(Clone, Debug)]
pub struct ClassIndex {
    by_cell: BTreeMap<LibCellId, u32>,
}

impl ClassIndex {
    /// Indexes the members of every class.
    #[must_use]
    pub fn new(lib: &GainLib) -> ClassIndex {
        let mut by_cell = BTreeMap::new();
        for (i, c) in lib.classes.iter().enumerate() {
            for m in &c.members {
                by_cell.insert(m.cell, u32::try_from(i).unwrap_or(u32::MAX));
            }
        }
        ClassIndex { by_cell }
    }

    /// The class of a cell, `None` when it is in no class.
    #[must_use]
    pub fn class_of(&self, cell: LibCellId) -> Option<u32> {
        self.by_cell.get(&cell).copied()
    }
}

impl GainMatch {
    /// The gain match of a cut match (`matchlib::Match`) whose cut has the leaves `leaves`
    /// (dense node indices, in cut order). Input `i` of the cell reads leaf `perm[i]`, negated
    /// when bit `i` of `in_neg` is set; the output is the complement of the node when `out_neg`
    /// is set. `None` when the cell is in no class, or the match names a leaf the cut lacks.
    #[must_use]
    pub fn from_cut_match(
        index: &ClassIndex,
        lib: &GainLib,
        m: &Match,
        leaves: &[u32],
    ) -> Option<GainMatch> {
        let class = index.class_of(m.cell)?;
        let k = usize::from(lib.classes.get(usize::try_from(class).ok()?)?.inputs);
        let mut out = Vec::with_capacity(k);
        for i in 0..k {
            let node = *leaves.get(usize::from(*m.perm.get(i)?))?;
            out.push(Leaf {
                node,
                phase: (m.in_neg >> i) & 1,
            });
        }
        Some(GainMatch {
            class,
            phase: u8::from(m.out_neg),
            leaves: out,
        })
    }
}

/// One node of the network, in topological order: the drives of its phases when it is a source,
/// and the matches that give a phase of it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GainNode {
    /// Drive of phase 0 and phase 1 of a source (primary input, register output).
    pub inputs: [Option<Drive>; 2],
    /// The matches, sorted by class and cell by the caller.
    pub matches: Vec<GainMatch>,
}

/// Where a solution comes from, for the selection phase.
#[derive(Clone, Debug, PartialEq)]
pub enum Origin {
    /// The drive of a source.
    Input,
    /// Match number `index` of the node, member `j` of its class, the solution chosen at each
    /// leaf (an index into the final front of that leaf phase).
    Match {
        /// Index in `GainNode::matches`.
        index: u32,
        /// Member of the class (EQ5).
        j: u32,
        /// Index of the chosen solution in the front of each leaf, in leaf order.
        picks: Box<[u32]>,
    },
    /// An inverter or a buffer class on a solution of the same node: member `j` of `class`
    /// on the solution `(D, L) = from` of the front of phase `from_phase` (it is in the final
    /// front: a solution derived from a dropped one is dropped too).
    Single {
        /// Index into `GainLib::classes`.
        class: u32,
        /// Member of the class.
        j: u32,
        /// The phase read.
        from_phase: u8,
        /// `(D, L)` of the solution read.
        from: (f64, f64),
    },
}

/// A non-inferior solution of a node phase.
#[derive(Clone, Debug, PartialEq)]
pub struct Solution {
    /// Arrival in ps.
    pub d_ps: f64,
    /// Maximum load in fF.
    pub l_ff: f64,
    /// How it is made.
    pub origin: Origin,
}

/// Why the forward phase refused its input. The caller maps these to diagnostics.
#[derive(Clone, Debug, PartialEq)]
pub enum GainError {
    /// `C_2pin` is negative or not finite.
    BadWireCap(f64),
    /// A drive with a value that is not finite or a negative maximum load.
    BadDrive {
        /// The node.
        node: u32,
    },
    /// A match names a class that does not exist, a phase above 1, or has a number of leaves
    /// other than the inputs of its class.
    BadMatch {
        /// The node.
        node: u32,
        /// Index of the match.
        index: u32,
    },
    /// A leaf is not an earlier node.
    NotTopological {
        /// The node.
        node: u32,
        /// The leaf.
        leaf: u32,
    },
    /// A class with a delay that is not finite and above 0: the buffer and inverter step
    /// would not end.
    BadClass {
        /// Index into `GainLib::classes`.
        class: u32,
    },
}

/// The fronts of every node phase.
#[derive(Clone, Debug, PartialEq)]
pub struct Fronts {
    fronts: Vec<[Vec<Solution>; 2]>,
}

impl Fronts {
    /// The front of a node phase: `D` ascending, `L` strictly ascending.
    #[must_use]
    pub fn front(&self, node: u32, phase: u8) -> &[Solution] {
        self.fronts
            .get(node as usize)
            .and_then(|f| f.get(usize::from(phase)))
            .map_or(&[], Vec::as_slice)
    }

    /// The nodes with no solution in either phase, ascending. A node that logic reads has to
    /// have one; the caller decides what the others mean.
    #[must_use]
    pub fn unmapped(&self) -> Vec<u32> {
        self.fronts
            .iter()
            .enumerate()
            .filter(|(_, f)| f[0].is_empty() && f[1].is_empty())
            .map(|(i, _)| u32::try_from(i).unwrap_or(u32::MAX))
            .collect()
    }

    /// The longest front of any node phase.
    #[must_use]
    pub fn max_len(&self) -> usize {
        self.fronts
            .iter()
            .flat_map(|f| f.iter().map(Vec::len))
            .max()
            .unwrap_or(0)
    }
}

/// `(class index, is_inverter)` of the single-input classes: inverters (`!x`) and buffers (`x`).
fn singles(lib: &GainLib) -> Vec<(u32, bool)> {
    lib.classes
        .iter()
        .enumerate()
        .filter(|(_, c)| c.inputs == 1 && (c.bits == 0b01 || c.bits == 0b10))
        .map(|(i, c)| (u32::try_from(i).unwrap_or(u32::MAX), c.bits == 0b01))
        .collect()
}

/// Sorts by `D` ascending, `L` descending (stable: candidate order breaks ties), and keeps a
/// solution only when its `L` is above every earlier one.
fn prune(mut v: Vec<Solution>) -> Vec<Solution> {
    v.sort_by(|a, b| a.d_ps.total_cmp(&b.d_ps).then(b.l_ff.total_cmp(&a.l_ff)));
    let mut best = f64::NEG_INFINITY;
    v.retain(|s| {
        let keep = s.l_ff > best;
        if keep {
            best = s.l_ff;
        }
        keep
    });
    v
}

/// EQ5 with EQ6: the largest member `j` of `class` with `C_IN[j] + C_2pin < l_min`.
fn eq5(class: &GainClass, c2pin: f64, l_min: f64) -> Option<usize> {
    class
        .c_in_ff
        .partition_point(|&c| c + c2pin < l_min)
        .checked_sub(1)
}

/// A partial match: the largest `D` and smallest `L` over the leaves so far, and the picks.
struct Partial {
    d: f64,
    l: f64,
    picks: Vec<u32>,
}

fn match_solutions(
    lib: &GainLib,
    gm: &GainMatch,
    index: u32,
    c2pin: f64,
    fronts: &[[Vec<Solution>; 2]],
) -> Vec<Solution> {
    let Some(class) = lib.classes.get(gm.class as usize) else {
        return Vec::new();
    };
    let mut partial = vec![Partial {
        d: f64::NEG_INFINITY,
        l: f64::INFINITY,
        picks: Vec::new(),
    }];
    for leaf in &gm.leaves {
        let leaf_front = &fronts[leaf.node as usize][usize::from(leaf.phase)];
        let mut next = Vec::with_capacity(partial.len() * leaf_front.len());
        for p in &partial {
            for (k, s) in leaf_front.iter().enumerate() {
                let mut picks = p.picks.clone();
                picks.push(u32::try_from(k).unwrap_or(u32::MAX));
                next.push(Partial {
                    d: p.d.max(s.d_ps),
                    l: p.l.min(s.l_ff),
                    picks,
                });
            }
        }
        // Non-inferior partial pairs only (the order of `next` breaks ties).
        next.sort_by(|a, b| a.d.total_cmp(&b.d).then(b.l.total_cmp(&a.l)));
        let mut best = f64::NEG_INFINITY;
        next.retain(|p| {
            let keep = p.l > best;
            if keep {
                best = p.l;
            }
            keep
        });
        partial = next;
    }
    partial
        .into_iter()
        .filter_map(|p| {
            let j = eq5(class, c2pin, p.l)?;
            Some(Solution {
                d_ps: p.d + class.delay_ps,
                l_ff: class.c_l_ff[j],
                origin: Origin::Match {
                    index,
                    j: u32::try_from(j).unwrap_or(u32::MAX),
                    picks: p.picks.into_boxed_slice(),
                },
            })
        })
        .collect()
}

/// A solution made through a single-input class names the solution it read as `(D, L)`. That
/// solution can be dropped later from the front (a better one arrived with the same `D`), so
/// after the last round each `from` goes to the first solution of its front with the same `D`
/// and an `L` at least as large: the one that replaced it, which gives the same member.
#[allow(
    clippy::float_cmp,
    reason = "`from` is a copy of a value of the front, so equal D is exact"
)]
fn repoint(own: &mut [Vec<Solution>; 2]) {
    let fronts = own.clone();
    for s in own.iter_mut().flatten() {
        if let Origin::Single {
            from_phase, from, ..
        } = &mut s.origin
        {
            let src = &fronts[usize::from(*from_phase)];
            if let Some(t) = src.iter().find(|t| t.d_ps == from.0 && t.l_ff >= from.1) {
                *from = (t.d_ps, t.l_ff);
            }
        }
    }
}

fn node_fronts(
    lib: &GainLib,
    singles: &[(u32, bool)],
    node: &GainNode,
    c2pin: f64,
    fronts: &[[Vec<Solution>; 2]],
) -> [Vec<Solution>; 2] {
    let mut cand: [Vec<Solution>; 2] = [Vec::new(), Vec::new()];
    for (p, drive) in node.inputs.iter().enumerate() {
        if let Some(d) = drive {
            cand[p].push(Solution {
                d_ps: d.arrival_ps,
                l_ff: d.max_load_ff,
                origin: Origin::Input,
            });
        }
    }
    for (i, gm) in node.matches.iter().enumerate() {
        let sols = match_solutions(lib, gm, u32::try_from(i).unwrap_or(u32::MAX), c2pin, fronts);
        cand[usize::from(gm.phase)].extend(sols);
    }
    let [c0, c1] = cand;
    let mut own = [prune(c0), prune(c1)];
    loop {
        let mut changed = false;
        for p in 0..2usize {
            for &(ci, inverter) in singles {
                let from_phase = if inverter { 1 - p } else { p };
                let class = &lib.classes[ci as usize];
                let mut cand = own[p].clone();
                for s in &own[from_phase] {
                    if let Some(j) = eq5(class, c2pin, s.l_ff) {
                        cand.push(Solution {
                            d_ps: s.d_ps + class.delay_ps,
                            l_ff: class.c_l_ff[j],
                            origin: Origin::Single {
                                class: ci,
                                j: u32::try_from(j).unwrap_or(u32::MAX),
                                from_phase: u8::try_from(from_phase).unwrap_or(0),
                                from: (s.d_ps, s.l_ff),
                            },
                        });
                    }
                }
                let next = prune(cand);
                if next != own[p] {
                    own[p] = next;
                    changed = true;
                }
            }
        }
        if !changed {
            repoint(&mut own);
            return own;
        }
    }
}

/// Runs the forward phase over `nodes` (topological order, leaves before the node that reads
/// them) with the classes of `lib` and the two-pin wire capacitance `c2pin_ff`.
///
/// # Errors
/// [`GainError`] for an input that is not well formed.
pub fn forward(lib: &GainLib, nodes: &[GainNode], c2pin_ff: f64) -> Result<Fronts, GainError> {
    if !(c2pin_ff.is_finite() && c2pin_ff >= 0.0) {
        return Err(GainError::BadWireCap(c2pin_ff));
    }
    for (i, c) in lib.classes.iter().enumerate() {
        if !(c.delay_ps.is_finite() && c.delay_ps > 0.0) {
            return Err(GainError::BadClass {
                class: u32::try_from(i).unwrap_or(u32::MAX),
            });
        }
    }
    let mut level = vec![0u32; nodes.len()];
    for (n, node) in nodes.iter().enumerate() {
        let n32 = u32::try_from(n).unwrap_or(u32::MAX);
        for d in node.inputs.iter().flatten() {
            if !(d.arrival_ps.is_finite() && d.max_load_ff.is_finite() && d.max_load_ff >= 0.0) {
                return Err(GainError::BadDrive { node: n32 });
            }
        }
        let mut lv = 0;
        for (i, m) in node.matches.iter().enumerate() {
            let ok = lib
                .classes
                .get(m.class as usize)
                .is_some_and(|c| usize::from(c.inputs) == m.leaves.len())
                && m.phase <= 1
                && m.leaves.iter().all(|l| l.phase <= 1);
            if !ok {
                return Err(GainError::BadMatch {
                    node: n32,
                    index: u32::try_from(i).unwrap_or(u32::MAX),
                });
            }
            for l in &m.leaves {
                if l.node >= n32 {
                    return Err(GainError::NotTopological {
                        node: n32,
                        leaf: l.node,
                    });
                }
                lv = lv.max(level[l.node as usize] + 1);
            }
        }
        level[n] = lv;
    }
    let depth = level.iter().copied().max().map_or(0, |m| m as usize + 1);
    let mut by_level: Vec<Vec<u32>> = vec![Vec::new(); depth];
    for (n, &l) in level.iter().enumerate() {
        by_level[l as usize].push(u32::try_from(n).unwrap_or(u32::MAX));
    }
    let singles = singles(lib);
    let mut fronts: Vec<[Vec<Solution>; 2]> = vec![[Vec::new(), Vec::new()]; nodes.len()];
    for ids in &by_level {
        // Costliest first, so no thread is left with a long node behind short ones; the
        // results are written back by node, so the order does not matter for the output.
        let mut order: Vec<(u64, u32)> = ids
            .iter()
            .map(|&n| {
                let cost: u64 = nodes[n as usize]
                    .matches
                    .iter()
                    .map(|m| m.leaves.len() as u64 + 1)
                    .sum();
                (cost, n)
            })
            .collect();
        order.sort_unstable_by_key(|&(c, n)| (std::cmp::Reverse(c), n));
        let done = &fronts;
        let out = sc_kernel::map_range(order.len(), |i| {
            node_fronts(lib, &singles, &nodes[order[i].1 as usize], c2pin_ff, done)
        });
        for (&(_, n), f) in order.iter().zip(out) {
            fronts[n as usize] = f;
        }
    }
    Ok(Fronts { fronts })
}

// ---------------------------------------------------------------------------------------------
// The backward phase: selection (Hu section 3.2.1) and refinement (section 3.2.3).
//
// Selection runs from the outputs, most critical first. Under a constraint `(L, R)` a node phase
// takes, among the solutions of its front with `D <= R` and `L(s) > L`, the one with the
// largest max load (the maximum max-load heuristic). The solution passes `(L', R')` to its
// fanins, `L'` the input capacitance of its cell member and `R'` the required time less the
// delay of its class. A node phase that is reached again reuses a selected solution that meets
// the new constraint, and otherwise selects again; two selected solutions of one node phase are
// two copies (a duplication in the sense of section 3.2.2; `gain_time.rs` makes the others and
// merges them).
//
// Refinement visits the node phases from the outputs to the inputs in reverse topological
// order and tries every other solution that meets the constraints of the selected one, on the
// built network, with the conditions and EQ8, EQ9 of section 3.2.3.
//
// Our readings where Hu is silent or ambiguous (also in the plan, section 3):
//
// - Hu writes `R' = R - D(s)`. A solution's `D` is an arrival, so a fanin held to `R - D(s)`
//   would be required before it can arrive; `R'` is `R` less the delay of the class of the
//   selected cell (`d(c)`, the term `D` adds at that gate). A source drive has no fanins.
// - A buffer or inverter solution (`Origin::Single`) reads the other phase of its own node.
//   Hu picks each fanin as the solution of the largest max load within `R'`; here that can be
//   a solution that reads this one, and the node then has no solution. The fanin of such a
//   solution is held to the arrival of the solution as well as to `R'`: the forward phase
//   built it from a fanin of a smaller arrival, so this never excludes the derivation, and
//   no loop forms. It can pick a weaker fanin than Hu's largest max load when `R'` is later
//   than the arrival of the solution.
// - An output whose load is above the max load of every solution (a wide fan-out; Hu assumes
//   that one exists, p. 577, and leaves a max load violation to the refinement and the
//   duplication, section 3.2.1) takes the solution of the largest max load, with that
//   solution's arrival as its smallest arrival. The selection asks the node for a max load
//   just below the largest one, so that solution is eligible. The instance keeps the real
//   load as `ext_load` of copy 0, and nothing in the gain mapper removes it: duplication
//   cannot split the demands of an output (one group, it does not fit and is not empty),
//   merging needs a load below the max load, and sizing keeps the member. The violation
//   reaches the netlist and is left to `opt.buffer` and `timing.drc`; the warning `SYN0459`
//   says so. A given required time earlier than the arrival of that solution holds the
//   selection to the arrival (nothing meets the given one), the timer keeps the given one,
//   and the note `SYN0460` says so.
// - A source is copy 0 of its node phase: a buffer tree on it (a `Single` solution on a
//   source) has its gates as copies 1 up in the cover (`gain_time.rs`).
// - The criticality of an output is its slack: the required time less the smallest `D` among
//   the solutions whose max load exceeds the load of the output. The most critical comes first,
//   ties by the order of the outputs. The required time is the later of the given one and that
//   minimum (a given one that is earlier gives `SYN0438`); an output without a required time
//   takes Hu's target delay (p. 578), the largest such minimum over all outputs. Only the
//   smallest arrival of an output is the arrival of a solution; its required time is the
//   given one or the target.
// - A front has `L` strictly ascending with `D`, so the solution of the largest max load that
//   meets `D <= R` is unique: no tie order is needed. The comparison `D <= R` has a relative
//   tolerance of 1e-9, because `R - d - d` and `max D + d + d` differ by rounding.
// - A reuse is tested on the realised arrival of the selected instance (its class delay plus
//   the latest realised arrival of its fanins), not on `D` of the solution, which is the arrival
//   of the tree the forward phase built. A new instance has a realised arrival of at most the
//   `R` it was selected under. The realised arrival under the class delays is not the timing of
//   the mapped network; J5's timer is.
// - Several selected instances of a node phase are tried in selection order for a reuse.
// - A selected instance holds the tightest constraint of its readers: the largest `L` and the
//   smallest `R` that were asked of it. A refinement candidate has to meet both.
// - The load of an instance is the sum over its reader pins of the input capacitance of the
//   reader's member plus `C_2pin`, plus the load given for an output; it is kept on the
//   instance and changes with each pin read that comes or goes. The load asked of a fanin is
//   `L' = C_IN + C_2pin` (Hu: the input capacitance; the wire of EQ6 is the same one that the
//   load counts, so a fanin that drives the cell but not its wire is not eligible). An instance
//   drives all its fanouts when its max load is above its load (p. 577: a violation is a max
//   load that is not larger).
// - The fanout-free region of an instance is the instance and, recursively, every fanin that
//   has one read (this pin) and no output on it. This is the standard fanout-free region of
//   section 3.2.3: a node with several fanouts roots a region of its own; a source drive never
//   joins. `FA` is the sum of the
//   Liberty areas of the member cells of the region. `FC` is the sum, over the pins of the
//   region that read a leaf (a fanin that did not join), of the input capacitance of the
//   member that owns the pin. `FD` is the sum, over the leaf pins, of the max load less the
//   load of the driver, at least 0 (a solution that feeds two pins of the region counts twice:
//   our reading). An `FD` of 0 gives an infinite cost; when both costs have an
//   `FD` of 0 the numerators `FA * FC` (EQ9: over `L(s)`) are compared instead, so a region
//   whose leaves are all saturated is still ordered. A candidate has to be strictly better to
//   replace the selected solution, so a tie keeps it.
// - A candidate is tried by acquiring its fanins on the network, changing the instance and
//   releasing the old fanins that nothing else reads, with a journal; a candidate that loses,
//   closes a loop through the single-input classes of its node, or has a realised arrival above
//   its constraint is undone. Candidates are tried in front order, each against the best so far.
//   After the last replacement the arrivals are made again in one sweep from the sources, so a
//   reader of a replaced instance shows the arrival it now has.
// - The cell of an instance is the member the solution names (EQ5, the largest that its leaves
//   can drive). Hu's sizing (3.2.4), duplication (3.2.2) and merging (3.2.5) are in
//   `gain_time.rs`, which reads the selected network (`Net::from_selection`).
//
// Selection and refinement are ordered by nature, so they are serial: each node phase is chosen
// under the constraint its readers sent (and a node reached twice under the tightest of
// them), and each refinement reads the network that the replacements before it left. They run
// per module cover, so modules run in parallel as for the other covers. Every step is
// deterministic: no hash order, instances in creation order, readers in instance order.
//
// Cost. Selection costs the selected instances times the front length per node phase. The load
// of an instance, a read added or removed and the region totals are not recomputed from the
// fanout: the load is kept per instance, readers are a map by instance, and `FA`, `FC` and `FD`
// of a region are memoised per instance, built from the memos of the fanins that join (one
// visit per pin, constant memory per memo). A change of an instance, or of the number of reads
// of a fanin, drops the memo of the instance and of the instances above it that took it in;
// refinement goes from the outputs to the inputs, so the memos below the instance in hand stay.
// The spare drive of a leaf in a memo is its value when the memo was made: it is not refreshed
// when another region that reads the same leaf changes the leaf's load (that would visit every
// reader of the leaf on each change, quadratic in the fanout). The instance in hand is measured
// at the loads of its own leaf pins at that moment, and only the memos of regions below it that
// share a leaf with it, or with a region changed since, can be out of date. `Selection::work`
// counts the pin visits. Memory: two lists per node, one instance and one memo per selected
// solution, by the dense local index of the caller. Selection and the walks use explicit stacks.

/// A sink of the network that the selection starts from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Output {
    /// Dense index of the node.
    pub node: u32,
    /// The phase of the node that the sink reads.
    pub phase: u8,
    /// The load in fF that the sink puts on the driver (pin capacitances, `set_load`, wire).
    pub load_ff: f64,
    /// The required arrival in ps. `None` takes the target delay of the forward phase.
    pub required_ps: Option<f64>,
}

/// What the backward phase reads.
pub struct Problem<'a> {
    /// The gain classes.
    pub lib: &'a GainLib,
    /// The network the fronts were made for.
    pub nodes: &'a [GainNode],
    /// The fronts of [`forward`].
    pub fronts: &'a Fronts,
    /// The capacitance of a two-pin wire in fF, as given to [`forward`].
    pub c2pin_ff: f64,
    /// The sinks.
    pub outputs: &'a [Output],
    /// The Liberty area of a cell.
    pub area: &'a dyn Fn(LibCellId) -> f64,
}

/// Why the backward phase refused its input or could not select.
#[derive(Clone, Debug, PartialEq)]
pub enum SelectError {
    /// An output names a node that does not exist, a phase above 1, a load that is negative or
    /// not finite, or a required time that is not finite.
    BadOutput {
        /// Index of the output.
        index: u32,
    },
    /// No solution of the node phase meets the constraint: a reader pin whose load no solution
    /// drives, or an output node phase whose front is empty (an output load above every max
    /// load is not an error, see `SYN0459`).
    NoSolution {
        /// The node.
        node: u32,
        /// The phase.
        phase: u8,
    },
}

/// The name of an instance: node, phase and copy number among the instances of that node phase.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct InstRef {
    /// Dense index of the node.
    pub node: u32,
    /// The phase.
    pub phase: u8,
    /// The copy, from 0 in selection order.
    pub copy: u16,
}

/// A selected solution.
#[derive(Clone, Debug, PartialEq)]
pub struct Instance {
    /// The node phase it gives.
    pub at: InstRef,
    /// Index of the solution in the front of the node phase.
    pub sol: u32,
    /// The cell, `None` for the drive of a source.
    pub cell: Option<LibCellId>,
    /// The class of the cell (index into `GainLib::classes`), `None` for a source.
    pub class: Option<u32>,
    /// The member of the class (index into its `members`); 0 for a source.
    pub member: u32,
    /// The instances on its input pins, in pin order. Empty for a source.
    pub inputs: Vec<InstRef>,
    /// The arrival in ps under the class delays, from the selected fanins.
    pub arrival_ps: f64,
    /// Its max load in fF.
    pub max_load_ff: f64,
    /// The load of its readers in fF.
    pub load_ff: f64,
}

/// The terms of EQ8 and EQ9 of a selected solution.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolutionCost {
    /// The max load of the solution is above its load.
    pub drives_all: bool,
    /// The area of its fanout-free region in um2.
    pub fa: f64,
    /// The input capacitance at the leaves of the region in fF.
    pub fc: f64,
    /// The spare drive of the leaves in fF.
    pub fd: f64,
    /// Its max load `L(s)` in fF.
    pub l: f64,
}

impl SolutionCost {
    /// EQ8: `FA * FC / FD`; infinite without spare drive.
    #[must_use]
    pub fn eq8(&self) -> f64 {
        if self.fd > 0.0 {
            self.fa * self.fc / self.fd
        } else {
            f64::INFINITY
        }
    }

    /// EQ9: `FA * FC / (FD * L)`; infinite without spare drive.
    #[must_use]
    pub fn eq9(&self) -> f64 {
        if self.fd > 0.0 && self.l > 0.0 {
            self.fa * self.fc / (self.fd * self.l)
        } else {
            f64::INFINITY
        }
    }

    /// The order key of EQ8 (`l_div` false) or EQ9: a region with spare drive first, by the
    /// cost; one without by the numerator `FA * FC` (over `L` for EQ9).
    fn key(&self, l_div: bool) -> (bool, f64) {
        let num = if l_div && self.l > 0.0 {
            self.fa * self.fc / self.l
        } else {
            self.fa * self.fc
        };
        if self.fd > 0.0 {
            (false, num / self.fd)
        } else {
            (true, num)
        }
    }

    /// Hu's order (section 3.2.3): condition 1, then EQ8 when both drive all fanouts, else EQ9.
    /// Strict: equal costs are not better. When both `FD` are 0 the numerators are compared.
    #[must_use]
    pub fn better_than(&self, other: &SolutionCost) -> bool {
        let less = |a: (bool, f64), b: (bool, f64)| (!a.0 & b.0) || (a.0 == b.0 && a.1 < b.1);
        match (self.drives_all, other.drives_all) {
            (true, false) => true,
            (false, true) => false,
            (true, true) => less(self.key(false), other.key(false)),
            (false, false) => less(self.key(true), other.key(true)),
        }
    }
}

/// `a <= b` with a relative tolerance for the rounding of chained sums.
pub(super) fn le(a: f64, b: f64) -> bool {
    a <= b + 1e-9 * (1.0 + b.abs())
}

struct Inst {
    node: u32,
    phase: u8,
    sol: u32,
    l_req: f64,
    r_req: f64,
    arr: f64,
    /// `C_IN` of the member of the solution, 0 for a source drive.
    cin: f64,
    /// The load of the readers, kept up to date edge by edge.
    load: f64,
    fanin: Vec<usize>,
    /// The readers with the number of pins each reads this instance with.
    readers: BTreeMap<usize, u32>,
    n_reads: u32,
    ext_refs: u32,
    ext_load: f64,
    alive: bool,
}

/// The journal of a trial. Every entry keeps what it needs to restore the exact value.
enum Jr {
    Created(usize),
    /// A pin read added: fanin, reader, the load of the fanin before.
    Edge(usize, usize, f64),
    /// A pin read removed: fanin, reader, the load of the fanin before.
    EdgeGone(usize, usize, f64),
    Dead(usize),
    Req(usize, f64, f64),
    /// Solution, fanins, arrival and `C_IN` of an instance before.
    Sol(usize, u32, Vec<usize>, f64, f64),
}

/// The totals of the fanout-free region of an instance (a fanin joins when its only read is
/// this pin and no output reads it): area, input capacitance at the leaf pins, and the spare
/// drive of the driver of each leaf pin, summed over the pins.
struct Memo {
    fa: f64,
    fc: f64,
    fd: f64,
}

struct Frame {
    node: u32,
    phase: u8,
    sol: u32,
    l: f64,
    r: f64,
    cin: f64,
    d: f64,
    spec: Vec<(u32, u8)>,
    fanin: Vec<usize>,
}

enum Pick {
    Reuse(usize),
    Fresh(u32),
}

/// The selected network and the notes of the selection.
pub struct Selection {
    insts: Vec<Inst>,
    at: Vec<Vec<usize>>,
    outputs: Vec<usize>,
    /// The required time each output was held to, in the order of the outputs.
    out_req: Vec<f64>,
    journal: Vec<Jr>,
    logging: bool,
    notes: Vec<Diagnostic>,
    replaced: u32,
    c2pin: f64,
    memo: RefCell<Vec<Option<Memo>>>,
    work: Cell<u64>,
}

/// The class and member of the cell of a solution; `None` for a source drive.
fn gate_of(p: &Problem<'_>, node: u32, s: &Solution) -> Option<(usize, usize)> {
    match &s.origin {
        Origin::Input => None,
        Origin::Match { index, j, .. } => {
            let m = p.nodes.get(node as usize)?.matches.get(*index as usize)?;
            Some((m.class as usize, *j as usize))
        }
        Origin::Single { class, j, .. } => Some((*class as usize, *j as usize)),
    }
}

/// The node phases that a solution reads, in pin order.
fn spec_of(p: &Problem<'_>, node: u32, s: &Solution) -> Vec<(u32, u8)> {
    match &s.origin {
        Origin::Input => Vec::new(),
        Origin::Match { index, .. } => p
            .nodes
            .get(node as usize)
            .and_then(|n| n.matches.get(*index as usize))
            .map(|m| m.leaves.iter().map(|l| (l.node, l.phase)).collect())
            .unwrap_or_default(),
        Origin::Single { from_phase, .. } => vec![(node, *from_phase)],
    }
}

/// `(C_IN, d)` of the member and class of a solution; `(0, 0)` for a source drive.
fn cin_delay(p: &Problem<'_>, node: u32, s: &Solution) -> (f64, f64) {
    gate_of(p, node, s)
        .and_then(|(c, j)| {
            let c = p.lib.classes.get(c)?;
            Some((*c.c_in_ff.get(j)?, c.delay_ps))
        })
        .unwrap_or((0.0, 0.0))
}

/// `(slack, output, R of the selection, R for the timer)` of each output, with the notes of a
/// given required time that no solution meets.
fn required_times(
    p: &Problem<'_>,
    mins: &[f64],
    over: &[bool],
    target: f64,
    notes: &mut Vec<Diagnostic>,
) -> Vec<(f64, usize, f64, f64)> {
    let mut order: Vec<(f64, usize, f64, f64)> = Vec::with_capacity(mins.len());
    for (i, o) in p.outputs.iter().enumerate() {
        let min_d = mins[i];
        let (r, given) = match o.required_ps {
            Some(r) if le(min_d, r) => (r, r),
            // The output took the largest-max-load solution: its arrival is not the smallest
            // of the front. The selection is held to it, the timer keeps the given time.
            Some(r) if over[i] => {
                notes.push(
                    Diagnostic::new(
                        SYN0460,
                        format!(
                            "the required time {r} ps of node {} phase {} is earlier than the arrival {min_d} ps of the solution of the largest max load that the output takes; the selection takes {min_d} ps and the required time stays {r} ps",
                            o.node, o.phase
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "node": o.node, "phase": o.phase, "required_ps": r, "arrival_ps": min_d
                    })),
                );
                (min_d, r)
            }
            Some(r) => {
                notes.push(
                    Diagnostic::new(
                        SYN0438,
                        format!(
                            "the required time {r} ps of node {} phase {} is earlier than the smallest arrival {min_d} ps of its solutions; the output takes {min_d} ps",
                            o.node, o.phase
                        ),
                    )
                    .with_payload(serde_json::json!({
                        "node": o.node, "phase": o.phase, "required_ps": r, "minimum_ps": min_d
                    })),
                );
                (min_d, min_d)
            }
            None => (target, target),
        };
        order.push((r - min_d, i, r, given));
    }
    order
}

/// Selection under the load and required time of the outputs (Hu section 3.2.1).
///
/// # Errors
/// [`SelectError`] for a malformed output, or a node phase that no solution serves.
pub fn select(p: &Problem<'_>) -> Result<Selection, SelectError> {
    let n = p.nodes.len();
    let mut mins = Vec::with_capacity(p.outputs.len());
    let mut over = vec![false; p.outputs.len()];
    let mut loads = Vec::with_capacity(p.outputs.len());
    let mut notes = Vec::new();
    let mut target = 0.0f64;
    for (i, o) in p.outputs.iter().enumerate() {
        let index = u32::try_from(i).unwrap_or(u32::MAX);
        if o.node as usize >= n
            || o.phase > 1
            || !(o.load_ff.is_finite() && o.load_ff >= 0.0)
            || o.required_ps.is_some_and(|r| !r.is_finite())
        {
            return Err(SelectError::BadOutput { index });
        }
        // `L` ascends along the front, so the first solution above the load is the fastest.
        let front = p.fronts.front(o.node, o.phase);
        let no_solution = SelectError::NoSolution {
            node: o.node,
            phase: o.phase,
        };
        let (first, eff) = if let Some(s) = front.iter().find(|s| s.l_ff > o.load_ff) {
            (s, o.load_ff)
        } else {
            // The load is above the max load of every solution. Hu assumes that a solution
            // meets the load of an output (p. 577); when none does, the output takes the
            // solution of the largest max load and the violation is left to the
            // duplication and sizing of the later phases (our reading, see the readings).
            let last = front.last().ok_or(no_solution)?;
            notes.push(
                Diagnostic::new(
                    SYN0459,
                    format!(
                        "the load {} fF of node {} phase {} is not below the largest max load {} fF of its solutions; the output takes that solution and the violation is left to the later phases",
                        o.load_ff, o.node, o.phase, last.l_ff
                    ),
                )
                .with_payload(serde_json::json!({
                    "node": o.node, "phase": o.phase, "load_ff": o.load_ff, "max_load_ff": last.l_ff
                })),
            );
            over[i] = true;
            (last, last.l_ff.next_down())
        };
        loads.push(eff);
        mins.push(first.d_ps);
        target = target.max(first.d_ps);
    }
    let mut order = required_times(p, &mins, &over, target, &mut notes);
    order.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut sel = Selection {
        insts: Vec::new(),
        at: vec![Vec::new(); n * 2],
        outputs: vec![usize::MAX; p.outputs.len()],
        out_req: vec![0.0; p.outputs.len()],
        journal: Vec::new(),
        logging: false,
        notes,
        replaced: 0,
        c2pin: p.c2pin_ff,
        memo: RefCell::new(Vec::new()),
        work: Cell::new(0),
    };
    for &(_, i, r, given) in &order {
        let o = &p.outputs[i];
        let id = sel.acquire(p, o.node, o.phase, loads[i], r, &[])?;
        sel.insts[id].ext_refs += 1;
        sel.insts[id].ext_load += o.load_ff;
        sel.insts[id].load += o.load_ff;
        sel.outputs[i] = id;
        sel.out_req[i] = given;
    }
    Ok(sel)
}

impl Selection {
    fn slot(node: u32, phase: u8) -> usize {
        node as usize * 2 + usize::from(phase)
    }

    fn sol<'a>(&self, p: &'a Problem<'_>, id: usize) -> &'a Solution {
        let i = &self.insts[id];
        &p.fronts.front(i.node, i.phase)[i.sol as usize]
    }

    fn refs(&self, id: usize) -> usize {
        self.insts[id].n_reads as usize + self.insts[id].ext_refs as usize
    }

    fn log(&mut self, j: Jr) {
        if self.logging {
            self.journal.push(j);
        }
    }

    fn live(&self, node: u32, phase: u8) -> Vec<usize> {
        self.at[Self::slot(node, phase)]
            .iter()
            .copied()
            .filter(|&i| self.insts[i].alive)
            .collect()
    }

    /// Drops the memo of `id` and of the instances above it that took it into their region.
    /// Stops at an instance without a memo: nothing above it has one either (a memo is made
    /// from the memos of its region).
    fn invalidate(&self, id: usize) {
        let mut memo = self.memo.borrow_mut();
        let mut cur = id;
        while memo.get_mut(cur).and_then(Option::take).is_some() {
            let i = &self.insts[cur];
            match i.readers.keys().next() {
                Some(&up) if i.n_reads == 1 && i.ext_refs == 0 => cur = up,
                _ => break,
            }
        }
    }

    /// After a read of `f` by `r` came or went: the region of `r` changes, and so does the
    /// region of every reader of `f` when `f` has at most two reads (it joins or leaves).
    fn touch_edge(&self, f: usize, r: usize) {
        self.invalidate(r);
        if self.refs(f) <= 2 {
            for &q in self.insts[f].readers.keys() {
                self.invalidate(q);
            }
        }
    }

    fn add_edge(&mut self, f: usize, r: usize) {
        let old = self.insts[f].load;
        self.log(Jr::Edge(f, r, old));
        let amount = self.insts[r].cin + self.c2pin;
        let fi = &mut self.insts[f];
        *fi.readers.entry(r).or_insert(0) += 1;
        fi.n_reads += 1;
        fi.load += amount;
        self.touch_edge(f, r);
    }

    fn pick(
        &mut self,
        p: &Problem<'_>,
        onstack: &BTreeSet<(u32, u8, u32)>,
        at: (u32, u8),
        l: f64,
        r: f64,
    ) -> Result<Pick, SelectError> {
        let (node, phase) = at;
        let front = p.fronts.front(node, phase);
        for id in self.live(node, phase) {
            let sol = &front[self.insts[id].sol as usize];
            if sol.l_ff > l && le(self.insts[id].arr, r) {
                let (ol, or) = (self.insts[id].l_req, self.insts[id].r_req);
                self.log(Jr::Req(id, ol, or));
                self.insts[id].l_req = ol.max(l);
                self.insts[id].r_req = or.min(r);
                return Ok(Pick::Reuse(id));
            }
        }
        // The largest max load within the required time: `L` ascends along the front.
        for (k, s) in front.iter().enumerate().rev() {
            let k32 = u32::try_from(k).unwrap_or(u32::MAX);
            if !le(s.d_ps, r) || onstack.contains(&(node, phase, k32)) {
                continue;
            }
            if s.l_ff > l {
                return Ok(Pick::Fresh(k32));
            }
            break;
        }
        Err(SelectError::NoSolution { node, phase })
    }

    /// The instance that gives `(node, phase)` under `(min_load, req)`: a reuse, or a new one
    /// with its fanins acquired the same way. `seed` are solutions that may not be selected
    /// (the solution being tried in a refinement). The load asked of a fanin is the input
    /// capacitance of the member plus `C_2pin` (EQ6). Explicit stack, no recursion.
    fn acquire(
        &mut self,
        prob: &Problem<'_>,
        node: u32,
        phase: u8,
        min_load: f64,
        req: f64,
        seed: &[(u32, u8, u32)],
    ) -> Result<usize, SelectError> {
        let mut frames: Vec<Frame> = Vec::new();
        let mut onstack: BTreeSet<(u32, u8, u32)> = seed.iter().copied().collect();
        let mut want = (node, phase, min_load, req);
        loop {
            let (wn, wph, wl, wr) = want;
            let mut done = match self.pick(prob, &onstack, (wn, wph), wl, wr)? {
                Pick::Reuse(id) => Some(id),
                Pick::Fresh(pk) => {
                    let sol = &prob.fronts.front(wn, wph)[pk as usize];
                    let (cin, d) = cin_delay(prob, wn, sol);
                    onstack.insert((wn, wph, pk));
                    frames.push(Frame {
                        node: wn,
                        phase: wph,
                        sol: pk,
                        l: wl,
                        r: wr,
                        cin,
                        d,
                        spec: spec_of(prob, wn, sol),
                        fanin: Vec::new(),
                    });
                    None
                }
            };
            loop {
                if let Some(id) = done.take() {
                    match frames.last_mut() {
                        None => return Ok(id),
                        Some(top) => top.fanin.push(id),
                    }
                }
                let Some(top) = frames.last() else {
                    return Err(SelectError::NoSolution { node, phase });
                };
                if top.fanin.len() < top.spec.len() {
                    let (wn, wph) = top.spec[top.fanin.len()];
                    // A buffer or inverter reads the other phase of its own node. Its solution
                    // was built (forward) on one of a smaller arrival, so the fanin is held to
                    // that arrival as well as to `R'`: with a loose `R'` the largest max load
                    // could be a solution that itself reads this one, and the selection would
                    // find no solution for the node it is in.
                    let sol = &prob.fronts.front(top.node, top.phase)[top.sol as usize];
                    let r = if matches!(sol.origin, Origin::Single { .. }) {
                        top.r.min(sol.d_ps)
                    } else {
                        top.r
                    };
                    want = (wn, wph, top.cin + self.c2pin, r - top.d);
                    break;
                }
                let Some(fr) = frames.pop() else {
                    return Err(SelectError::NoSolution { node, phase });
                };
                onstack.remove(&(fr.node, fr.phase, fr.sol));
                done = Some(self.finish(prob, &fr));
            }
        }
    }

    fn finish(&mut self, p: &Problem<'_>, f: &Frame) -> usize {
        let arr = if f.spec.is_empty() {
            p.fronts.front(f.node, f.phase)[f.sol as usize].d_ps
        } else {
            f.d + f
                .fanin
                .iter()
                .map(|&i| self.insts[i].arr)
                .fold(f64::NEG_INFINITY, f64::max)
        };
        let id = self.insts.len();
        self.at[Self::slot(f.node, f.phase)].push(id);
        self.log(Jr::Created(id));
        self.insts.push(Inst {
            node: f.node,
            phase: f.phase,
            sol: f.sol,
            l_req: f.l,
            r_req: f.r,
            arr,
            cin: f.cin,
            load: 0.0,
            fanin: f.fanin.clone(),
            readers: BTreeMap::new(),
            n_reads: 0,
            ext_refs: 0,
            ext_load: 0.0,
            alive: true,
        });
        self.memo.borrow_mut().push(None);
        for &x in &f.fanin {
            self.add_edge(x, id);
        }
        id
    }

    /// Removes one read of `f` by `reader`, which took `amount` fF of load; an instance that
    /// nothing reads any more dies and releases its own reads.
    fn release_edge(&mut self, f: usize, reader: usize, amount: f64) {
        let mut work = vec![(f, reader, amount)];
        while let Some((f, r, amount)) = work.pop() {
            let old = self.insts[f].load;
            let fi = &mut self.insts[f];
            let removed = match fi.readers.get_mut(&r) {
                Some(c) => {
                    *c -= 1;
                    if *c == 0 {
                        fi.readers.remove(&r);
                    }
                    fi.n_reads -= 1;
                    fi.load -= amount;
                    true
                }
                None => false,
            };
            if removed {
                self.log(Jr::EdgeGone(f, r, old));
                self.touch_edge(f, r);
            }
            if self.refs(f) == 0 && self.insts[f].alive {
                self.insts[f].alive = false;
                self.log(Jr::Dead(f));
                let per_pin = self.insts[f].cin + self.c2pin;
                for &g in &self.insts[f].fanin {
                    work.push((g, f, per_pin));
                }
            }
        }
    }

    fn undo(&mut self) {
        while let Some(j) = self.journal.pop() {
            match j {
                Jr::Created(id) => {
                    if let Some(i) = self.insts.pop() {
                        self.at[Self::slot(i.node, i.phase)].pop();
                    }
                    self.memo.borrow_mut().pop();
                    debug_assert_eq!(self.insts.len(), id);
                }
                Jr::Edge(f, r, load) => {
                    let fi = &mut self.insts[f];
                    if let Some(c) = fi.readers.get_mut(&r) {
                        *c -= 1;
                        if *c == 0 {
                            fi.readers.remove(&r);
                        }
                        fi.n_reads -= 1;
                    }
                    fi.load = load;
                    self.touch_edge(f, r);
                }
                Jr::EdgeGone(f, r, load) => {
                    let fi = &mut self.insts[f];
                    *fi.readers.entry(r).or_insert(0) += 1;
                    fi.n_reads += 1;
                    fi.load = load;
                    self.touch_edge(f, r);
                }
                Jr::Dead(id) => self.insts[id].alive = true,
                Jr::Req(id, l, r) => {
                    self.insts[id].l_req = l;
                    self.insts[id].r_req = r;
                }
                Jr::Sol(id, sol, fanin, arr, cin) => {
                    self.insts[id].sol = sol;
                    self.insts[id].fanin = fanin;
                    self.insts[id].arr = arr;
                    self.insts[id].cin = cin;
                    self.invalidate(id);
                }
            }
        }
    }

    /// Whether `f` joins the region of its reader: a gate with one read and no output on it.
    fn joins(&self, p: &Problem<'_>, f: usize) -> bool {
        self.refs(f) == 1
            && self.insts[f].ext_refs == 0
            && gate_of(p, self.insts[f].node, self.sol(p, f)).is_some()
    }

    /// Makes the memo of `id` and of the instances of its region that lack one, each from the
    /// memos of its fanins: one visit per pin, no walk of a region twice. Explicit stack.
    fn fill_memo(&self, p: &Problem<'_>, id: usize) {
        let mut stack = vec![id];
        while let Some(&top) = stack.last() {
            if self.memo.borrow()[top].is_some() {
                stack.pop();
                continue;
            }
            let mut ready = true;
            for &f in &self.insts[top].fanin {
                if self.joins(p, f) && self.memo.borrow()[f].is_none() {
                    stack.push(f);
                    ready = false;
                }
            }
            if !ready {
                continue;
            }
            let mut fa = gate_of(p, self.insts[top].node, self.sol(p, top))
                .and_then(|(c, j)| p.lib.classes.get(c)?.members.get(j))
                .map_or(0.0, |m| (p.area)(m.cell));
            let (mut fc, mut fd) = (0.0, 0.0);
            {
                let memo = self.memo.borrow();
                for &f in &self.insts[top].fanin {
                    if self.joins(p, f) {
                        if let Some(m) = &memo[f] {
                            fa += m.fa;
                            fc += m.fc;
                            fd += m.fd;
                        }
                    } else {
                        fc += self.insts[top].cin;
                        fd += (self.sol(p, f).l_ff - self.insts[f].load).max(0.0);
                    }
                }
            }
            self.work
                .set(self.work.get() + self.insts[top].fanin.len() as u64);
            self.memo.borrow_mut()[top] = Some(Memo { fa, fc, fd });
            stack.pop();
        }
    }

    /// The terms of EQ8 and EQ9 of an instance on the network as it is, from its memo.
    fn metrics(&self, p: &Problem<'_>, id: usize) -> SolutionCost {
        self.fill_memo(p, id);
        let (fa, fc, fd) = self.memo.borrow()[id]
            .as_ref()
            .map_or((0.0, 0.0, 0.0), |m| (m.fa, m.fc, m.fd));
        let l = self.sol(p, id).l_ff;
        SolutionCost {
            drives_all: l > self.insts[id].load,
            fa,
            fc,
            fd,
            l,
        }
    }

    /// The units of work done on regions so far: one per fanin pin visited. The
    /// tests bound its growth on a deep chain.
    #[must_use]
    pub fn work(&self) -> u64 {
        self.work.get()
    }

    /// Whether the instance `target` is read by the chain of single-input solutions of its node
    /// that starts at `from`.
    fn reaches(&self, from: &[usize], target: usize) -> bool {
        let node = self.insts[target].node;
        let mut seen = BTreeSet::new();
        let mut work: Vec<usize> = from.to_vec();
        while let Some(i) = work.pop() {
            if i == target {
                return true;
            }
            if self.insts[i].node == node && seen.insert(i) {
                work.extend(self.insts[i].fanin.iter().copied());
            }
        }
        false
    }

    /// Gives instance `id` the solution `cand` of its front, with the journal on.
    fn try_swap(&mut self, prob: &Problem<'_>, id: usize, cand: u32) -> bool {
        let (node, phase) = (self.insts[id].node, self.insts[id].phase);
        let sol = &prob.fronts.front(node, phase)[cand as usize];
        let (cin, d) = cin_delay(prob, node, sol);
        let req = self.insts[id].r_req;
        let mut fanin = Vec::new();
        for (sn, sph) in spec_of(prob, node, sol) {
            match self.acquire(
                prob,
                sn,
                sph,
                cin + self.c2pin,
                req - d,
                &[(node, phase, cand)],
            ) {
                Ok(fi) => fanin.push(fi),
                Err(_) => return false,
            }
        }
        if self.reaches(&fanin, id) {
            return false;
        }
        let arr = if fanin.is_empty() {
            sol.d_ps
        } else {
            d + fanin
                .iter()
                .map(|&i| self.insts[i].arr)
                .fold(f64::NEG_INFINITY, f64::max)
        };
        if !le(arr, req) {
            return false;
        }
        let old = std::mem::replace(&mut self.insts[id].fanin, fanin.clone());
        let (old_sol, old_arr, old_cin) =
            (self.insts[id].sol, self.insts[id].arr, self.insts[id].cin);
        self.log(Jr::Sol(id, old_sol, old.clone(), old_arr, old_cin));
        self.insts[id].sol = cand;
        self.insts[id].arr = arr;
        self.insts[id].cin = cin;
        self.invalidate(id);
        for &fi in &fanin {
            self.add_edge(fi, id);
        }
        for fi in old {
            self.release_edge(fi, id, old_cin + self.c2pin);
        }
        true
    }

    /// Refinement (Hu section 3.2.3): from the outputs to the inputs, every selected solution is
    /// replaced by another that meets its constraints when that one is better by the conditions
    /// and EQ8 or EQ9. The arrivals are made again from the sources at the end.
    pub fn refine(&mut self, p: &Problem<'_>) {
        for node in (0..p.nodes.len()).rev() {
            let node = u32::try_from(node).unwrap_or(u32::MAX);
            for phase in 0..2u8 {
                for id in self.live(node, phase) {
                    if self.insts[id].alive {
                        self.refine_one(p, id);
                    }
                }
            }
        }
        self.recompute_arrivals(p);
    }

    /// One forward sweep over the live instances: the arrival of an instance is the delay of
    /// its class plus the latest arrival of its fanins (a source drive keeps its own).
    fn recompute_arrivals(&mut self, p: &Problem<'_>) {
        let n = self.insts.len();
        let mut done = vec![false; n];
        for start in 0..n {
            if !self.insts[start].alive || done[start] {
                continue;
            }
            let mut stack = vec![start];
            while let Some(&top) = stack.last() {
                if done[top] {
                    stack.pop();
                    continue;
                }
                let mut ready = true;
                for &f in &self.insts[top].fanin {
                    if !done[f] {
                        stack.push(f);
                        ready = false;
                    }
                }
                if !ready {
                    continue;
                }
                let s = self.sol(p, top);
                let arr = if self.insts[top].fanin.is_empty() {
                    s.d_ps
                } else {
                    cin_delay(p, self.insts[top].node, s).1
                        + self.insts[top]
                            .fanin
                            .iter()
                            .map(|&f| self.insts[f].arr)
                            .fold(f64::NEG_INFINITY, f64::max)
                };
                self.insts[top].arr = arr;
                done[top] = true;
                stack.pop();
            }
        }
    }

    fn refine_one(&mut self, p: &Problem<'_>, id: usize) {
        let (node, phase) = (self.insts[id].node, self.insts[id].phase);
        let front = p.fronts.front(node, phase);
        // The loads of its leaves are not those of the memo of an earlier region that held it.
        self.invalidate(id);
        let mut best = self.metrics(p, id);
        for (k, s) in front.iter().enumerate() {
            let k = u32::try_from(k).unwrap_or(u32::MAX);
            if k == self.insts[id].sol
                || !(le(s.d_ps, self.insts[id].r_req) && s.l_ff > self.insts[id].l_req)
            {
                continue;
            }
            self.journal.clear();
            self.logging = true;
            let mut keep = false;
            if self.try_swap(p, id, k) {
                let m = self.metrics(p, id);
                if m.better_than(&best) {
                    best = m;
                    keep = true;
                }
            }
            if keep {
                self.replaced += 1;
            } else {
                self.undo();
            }
            self.journal.clear();
            self.logging = false;
        }
    }

    /// The notes of the selection, in the order of the outputs.
    #[must_use]
    pub fn notes(&self) -> &[Diagnostic] {
        &self.notes
    }

    /// How many selected solutions the refinement replaced.
    #[must_use]
    pub fn replaced(&self) -> u32 {
        self.replaced
    }

    /// The name of every live instance by arena index.
    fn names(&self) -> Vec<Option<InstRef>> {
        let mut out = vec![None; self.insts.len()];
        for (slot, ids) in self.at.iter().enumerate() {
            let mut copy = 0u16;
            for &id in ids {
                if self.insts[id].alive {
                    out[id] = Some(InstRef {
                        node: u32::try_from(slot / 2).unwrap_or(u32::MAX),
                        phase: u8::try_from(slot % 2).unwrap_or(0),
                        copy,
                    });
                    copy = copy.saturating_add(1);
                }
            }
        }
        out
    }

    /// The required time that each output was held to, in the order of the outputs: the given
    /// one, the forward minimum when the given one is earlier (`SYN0438`), the target delay when
    /// none was given.
    #[must_use]
    pub fn output_required(&self) -> &[f64] {
        &self.out_req
    }

    /// The instance that each output reads, in the order of the outputs.
    #[must_use]
    pub fn output_refs(&self) -> Vec<InstRef> {
        let names = self.names();
        self.outputs
            .iter()
            .filter_map(|&i| names.get(i).copied().flatten())
            .collect()
    }

    /// The live instances, ascending by node, phase and copy.
    #[must_use]
    pub fn instances(&self, p: &Problem<'_>) -> Vec<Instance> {
        let names = self.names();
        let mut out = Vec::new();
        for ids in &self.at {
            for &id in ids {
                let Some(at) = names[id] else { continue };
                let s = self.sol(p, id);
                let cj = gate_of(p, at.node, s);
                out.push(Instance {
                    at,
                    sol: self.insts[id].sol,
                    cell: cj
                        .and_then(|(c, j)| p.lib.classes.get(c)?.members.get(j))
                        .map(|m| m.cell),
                    class: cj.and_then(|(c, _)| u32::try_from(c).ok()),
                    member: cj.and_then(|(_, j)| u32::try_from(j).ok()).unwrap_or(0),
                    inputs: self.insts[id]
                        .fanin
                        .iter()
                        .filter_map(|&f| names[f])
                        .collect(),
                    arrival_ps: self.insts[id].arr,
                    max_load_ff: s.l_ff,
                    load_ff: self.insts[id].load,
                });
            }
        }
        out
    }

    /// The terms of EQ8 and EQ9 of the live instance `at`, `None` when there is none.
    #[must_use]
    pub fn cost(&self, p: &Problem<'_>, at: InstRef) -> Option<SolutionCost> {
        let names = self.names();
        let id = names.iter().position(|n| *n == Some(at))?;
        Some(self.metrics(p, id))
    }

    /// The selected cells as gates of the cover data model, ascending by (root, copy). A source
    /// drive is no gate. `node_lit` gives the literal of each dense node; phase 1 is its
    /// complement. A gate reads the copy of each of its inputs in `input_copies`, left empty
    /// when all are copy 0.
    #[must_use]
    pub fn gates(&self, p: &Problem<'_>, node_lit: &[Lit]) -> Vec<Gate> {
        let lit = |n: u32, ph: u8| {
            let l = node_lit[n as usize];
            if ph == 1 { l.not() } else { l }
        };
        let mut gates: Vec<Gate> = Vec::new();
        for i in self.instances(p) {
            let Some(cell) = i.cell else { continue };
            let mut g = Gate::single(
                lit(i.at.node, i.at.phase),
                cell,
                i.inputs.iter().map(|r| lit(r.node, r.phase)).collect(),
            );
            g.copy = i.at.copy;
            if i.inputs.iter().any(|r| r.copy != 0) {
                g.input_copies = i.inputs.iter().map(|r| r.copy).collect();
            }
            gates.push(g);
        }
        gates.sort_by_key(|g| (g.root, g.copy));
        gates
    }
}

/// Selection followed by refinement.
///
/// # Errors
/// [`SelectError`] as for [`select`].
pub fn select_refined(p: &Problem<'_>) -> Result<Selection, SelectError> {
    let mut s = select(p)?;
    s.refine(p);
    Ok(s)
}
