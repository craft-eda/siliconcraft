//! The forward phase of the gain-based mapper (Hu, Watanabe, Kondratyev and Marek-Sadowska,
//! "Gain-based technology mapping for discrete-size cell libraries", DAC 2003, section 3.1,
//! p. 576 to 577; key `hu03`). Not wired into a flow yet.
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
//! maximum load, taken from the SDC and the driving cells by the caller (J6). The constant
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

use std::collections::BTreeMap;

use sc_core::id::LibCellId;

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
    for p in 0..2 {
        for s in &mut own[p] {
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
