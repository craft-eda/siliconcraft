//! Frozen nodes: guards on nodes of the whole body that replace the exclusions of the optimisation
//! jobs.
//!
//! A job of the logic optimisation leaves some gates out of what it rebuilds: the gates of an
//! array read, the gates of a four-way multiplexer shape (`logic_opt.keep_mux`), and, for the
//! sweep and `dc2`, the gates of an arithmetic region. A command on the whole body has no jobs, so
//! the same rules are guards on nodes. A frozen node is
//!
//! - never a root of `rewrite`, `refactor`, `resub`, `balance` or `dc2` ([`crate::dec::skips_root`]);
//! - a leaf of every cut, of every supergate and of every cone of the MFFC (the walk stops at it:
//!   [`crate::network::Network::cut_barrier`] of a session says so, and the boundary of the
//!   supergates and the stop of the MFFC walks ask [`crate::Storage::frozen`]);
//! - never merged. One rule holds the table: a frozen gate never holds an entry of the table of
//!   gates (it is taken out when it is frozen ([`crate::BitNet::freeze_marks`]), a gate made for it
//!   is never put in ([`crate::Prov::frozen`]), the renumbering takes it out again, an edit that
//!   changes its operands does not put it back). So no hashed creation finds it, no node merges
//!   into it and the cascade of `replace` does not merge it into another gate: a frozen reader
//!   stays a gate of its own. No replacement takes it as the node that takes over
//!   ([`crate::dec::may_take_over`]). The rebuilds ([`crate::balance::balance_in`],
//!   [`crate::AigPackage::aig_dup_dfs`], `dc2`) copy a frozen gate with [`crate::Prov::frozen`],
//!   and the sweeps ([`crate::fraig::fraig_in`], [`crate::par_sweep::par_fraig_in`]) leave it out
//!   of the classes of the simulation (it has a tag of its own in their copy, [`FROZEN_TAG`]) and
//!   make it again as it was.
//!
//! **Classes.** A node has class bits and a session honours the classes that are
//! [`Frozen::active`]. The caller says which node has which class (`sc-synth` gives the gates of
//! an array region and of a multiplexer shape [`EDIT`] and the gates of the other regions with
//! roles [`SWEEP`]) and which classes are active: the commands of the script make both active,
//! `expand_xor` only [`EDIT`], so it can expand the XOR rows of an arithmetic region. The caller
//! sets the active classes before the nodes are frozen ([`Frozen::set_active`]);
//! [`ACTIVE_EDIT`] and [`ACTIVE_SWEEP`] are the two sets.
//!
//! **The holder.** The set is a byte for each node id of the session ([`crate::Aux::frozen`]), so a
//! check is one load. It is made after the open ([`crate::BitNet::freeze_marks`],
//! [`crate::BitNet::freeze_mux`]) from the region marks of the module and the multiplexer
//! shapes, and follows the node through [`crate::Storage::permute`]; it is never kept across a
//! compaction or a reopen by raw id: the next session makes it again.
//!
//! **Limits.** A fold that follows from the function (an operand that becomes equal to the other
//! operand or the constant inside the cascade of `replace`) still replaces the frozen reader by
//! a literal: the function says so and the guard cannot refuse it.
//!
//! **Cost.** The marks are made by one pass over the ids that reads the region tag of each (in
//! blocks, in parallel) and only for a module that has regions; the shapes by one scan of the
//! gates in blocks. The set is one byte for each id of the session.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_bit::flat::Par;
use sc_kernel::try_map;

/// The class of the gates of an array region and of a multiplexer shape: honoured when it is
/// active, which every caller makes it.
pub const EDIT: u8 = 1;
/// The class of the gates of an arithmetic region. A session that makes it inactive
/// ([`ACTIVE_EDIT`], `expand_xor`) can edit those gates.
pub const SWEEP: u8 = 2;
/// The classes of a session that edits the gates of an arithmetic region.
pub const ACTIVE_EDIT: u8 = EDIT;
/// The classes of a session that leaves every region with roles alone.
pub const ACTIVE_SWEEP: u8 = EDIT | SWEEP;

/// The tag a frozen node has in the copy of a sweep: one region of its own. The bit is above the 31
/// bits of a region tag (`sc_bit::hash::MAX_TAG`), so no region tag reads as frozen.
pub const FROZEN_TAG: u32 = 1 << 31;

/// The tag of the frozen node `id` in the copy of a sweep.
#[inline]
#[must_use]
pub fn tag_of_frozen(id: u32) -> u32 {
    FROZEN_TAG | (id & !FROZEN_TAG)
}

/// The frozen nodes of a session: class bits for each node id and the classes the running command
/// honours.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frozen {
    bits: Vec<u8>,
    active: u8,
}

impl Frozen {
    /// Whether node `id` is frozen for the running command.
    #[inline]
    #[must_use]
    pub fn is(&self, id: u32) -> bool {
        self.active != 0
            && self
                .bits
                .get(id as usize)
                .is_some_and(|&b| b & self.active != 0)
    }

    /// Whether any node is frozen for the running command.
    #[inline]
    #[must_use]
    pub fn any(&self) -> bool {
        self.active != 0 && !self.bits.is_empty()
    }

    /// The class bits of node `id`, whatever the command honours.
    #[inline]
    #[must_use]
    pub fn class(&self, id: u32) -> u8 {
        self.bits.get(id as usize).copied().unwrap_or(0)
    }

    /// Adds `class` to node `id`.
    pub fn set(&mut self, id: u32, class: u8) {
        if class == 0 {
            return;
        }
        let at = id as usize;
        if self.bits.len() <= at {
            self.bits.resize(at + 1, 0);
        }
        self.bits[at] |= class;
    }

    /// The classes the running command honours (0: none).
    #[must_use]
    pub fn active(&self) -> u8 {
        self.active
    }

    /// Sets the classes the running command honours.
    pub fn set_active(&mut self, active: u8) {
        self.active = active;
    }

    /// Adds the class bytes `bits` (as [`classes`] made them, one for each id).
    pub fn absorb(&mut self, bits: Vec<u8>) {
        if self.bits.is_empty() {
            self.bits = bits;
            return;
        }
        if self.bits.len() < bits.len() {
            self.bits.resize(bits.len(), 0);
        }
        for (b, c) in self.bits.iter_mut().zip(bits) {
            *b |= c;
        }
    }

    /// The ids frozen for the running command, ascending.
    pub fn ids(&self) -> impl Iterator<Item = u32> + '_ {
        let active = self.active;
        self.bits
            .iter()
            .enumerate()
            .filter(move |&(_, b)| b & active != 0)
            .map(|(i, _)| u32::try_from(i).unwrap_or(u32::MAX))
    }

    /// The number of nodes with any class bit.
    #[must_use]
    pub fn count(&self) -> usize {
        self.bits.iter().filter(|&&b| b != 0).count()
    }

    /// The bytes held.
    #[must_use]
    pub fn footprint(&self) -> sc_bit::Bytes {
        sc_bit::Bytes::of_vec(&self.bits)
    }

    /// The set after [`crate::Storage::permute`]: node `o` is node `new_of[o]` (`u32::MAX`: gone)
    /// of a network of `bound` ids.
    #[must_use]
    pub fn moved(&self, new_of: &[u32], bound: u32) -> Frozen {
        if self.bits.is_empty() {
            return Frozen {
                bits: Vec::new(),
                active: self.active,
            };
        }
        let mut bits = vec![0u8; bound as usize];
        for (old, &b) in self.bits.iter().enumerate() {
            if b == 0 {
                continue;
            }
            if let Some(&new) = new_of.get(old)
                && new != u32::MAX
                && (new as usize) < bits.len()
            {
                bits[new as usize] = b;
            }
        }
        Frozen {
            bits,
            active: self.active,
        }
    }
}

/// The class that `class_of` gives each id below `bound`, as one byte for each id (the bytes are
/// made once, in blocks in parallel, each task writing its own block), and the ids that got a
/// class, ascending. The cost is the bound and the work of `class_of`.
pub fn classes<P: Par>(
    par: &P,
    bound: u32,
    class_of: &(dyn Fn(u32) -> u8 + Sync),
) -> (Vec<u8>, Vec<u32>) {
    let mut bits = vec![0u8; bound as usize];
    let block = FILL_BLOCK as usize;
    let mut bounds: Vec<usize> = (0..bound as usize).step_by(block).collect();
    bounds.push(bound as usize);
    let found: Vec<Vec<u32>> = par.parts_mut(&mut bits, &bounds, |k, part| {
        let lo = u32::try_from(bounds[k]).unwrap_or(u32::MAX);
        let mut ids = Vec::new();
        for (i, b) in part.iter_mut().enumerate() {
            let id = lo + u32::try_from(i).unwrap_or(0);
            *b = class_of(id);
            if *b != 0 {
                ids.push(id);
            }
        }
        ids
    });
    (bits, found.into_iter().flatten().collect())
}

// The four-way multiplexer shapes -----------------------------------------------------------------

/// The ids a task of [`classes`] reads.
const FILL_BLOCK: u32 = 16_384;

/// The gates of a block of the scan.
const BLOCK: usize = 4096;

/// The most gates and leaves of a two-way multiplexer cone.
const MUX_GATES: usize = 3;
const MUX_LEAVES: usize = 3;

/// The variable masks of up to six leaves, as rows of a 64-row truth table.
const VAR: [u64; 6] = [
    0xAAAA_AAAA_AAAA_AAAA,
    0xCCCC_CCCC_CCCC_CCCC,
    0xF0F0_F0F0_F0F0_F0F0,
    0xFF00_FF00_FF00_FF00,
    0xFFFF_0000_FFFF_0000,
    0xFFFF_FFFF_0000_0000,
];

/// A gate as the scan of the shapes reads it: its kind and its two operands as (node, complement).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ConeGate {
    /// Whether the gate is an XOR (else an AND).
    pub xor: bool,
    /// The operands.
    pub fanins: [(u32, bool); 2],
}

/// What the scan of the shapes reads of a body: a session ([`crate::BitNet`]) or a module of the
/// Bit IR (`sc-synth` `logic_opt::keep`), one scan for both.
pub trait ConeSource: Sync {
    /// The ids of the gates (AND and XOR), ascending.
    fn gate_ids(&self) -> Vec<u32>;
    /// The gate of `id`, none for the constant and for a node that is not a gate.
    fn gate(&self, id: u32) -> Option<ConeGate>;
    /// How many times `id` is read: as an operand of a gate or as an output.
    fn reads(&self, id: u32) -> u32;
}

/// A cone: leaves ascending and the gates between them and the root.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Cone {
    leaves: Vec<u32>,
    gates: Vec<u32>,
}

/// A two-way multiplexer over a cone: the select and the two data leaves.
struct Mux2 {
    sel: u32,
    data: [u32; 2],
    gates: Vec<u32>,
}

/// One shape found in the scan: its gates (the root among them) and its function over its six
/// leaves.
struct Shape {
    gates: Vec<u32>,
    tt: u64,
}

/// The cones of `root` of at most `MUX_GATES` gates and `MUX_LEAVES` leaves. The constant is not
/// a leaf.
fn small_cones<C: ConeSource + ?Sized>(src: &C, root: u32) -> BTreeSet<Cone> {
    let mut out = BTreeSet::new();
    let mut seen: BTreeSet<Cone> = BTreeSet::new();
    let mut stack = vec![Cone {
        leaves: vec![root],
        gates: Vec::new(),
    }];
    while let Some(c) = stack.pop() {
        if !seen.insert(c.clone()) {
            continue;
        }
        if !c.gates.is_empty() {
            out.insert(c.clone());
        }
        if c.gates.len() == MUX_GATES {
            continue;
        }
        for &l in &c.leaves {
            let Some(g) = src.gate(l) else {
                continue;
            };
            let mut leaves: BTreeSet<u32> = c.leaves.iter().copied().filter(|&x| x != l).collect();
            for (n, _) in g.fanins {
                // A gate that the cone has expanded already is inside it (a reconvergence).
                if n != 0 && c.gates.binary_search(&n).is_err() {
                    leaves.insert(n);
                }
            }
            if leaves.len() > MUX_LEAVES {
                continue;
            }
            let mut gates = c.gates.clone();
            gates.push(l);
            gates.sort_unstable();
            stack.push(Cone {
                leaves: leaves.into_iter().collect(),
                gates,
            });
        }
    }
    out
}

/// The function of `root` over `leaves` (ascending, at most six), row `r` giving the leaf `i` the
/// value of bit `i` of `r`; only the low `2^len` rows are meaningful.
fn eval<C: ConeSource + ?Sized>(src: &C, root: u32, leaves: &[u32], gates: &[u32]) -> u64 {
    let mut val: BTreeMap<u32, u64> = BTreeMap::new();
    for (i, &l) in leaves.iter().enumerate() {
        val.insert(l, VAR[i]);
    }
    val.insert(0, 0);
    // From the root, fanins first, whatever the order of the node ids; a cone has at most nine
    // gates. A source that is neither a leaf nor a gate of the cone does not occur (the caller
    // built the cone from them) and reads as 0.
    let mut stack = vec![root];
    while let Some(&g) = stack.last() {
        if val.contains_key(&g) {
            stack.pop();
            continue;
        }
        let Some(gate) = src.gate(g) else {
            val.insert(g, 0);
            stack.pop();
            continue;
        };
        let mut ready = true;
        for (k, _) in gate.fanins {
            if !val.contains_key(&k) && gates.contains(&k) {
                ready = false;
                stack.push(k);
            } else {
                val.entry(k).or_insert(0);
            }
        }
        if ready {
            let lit = |(n, c): (u32, bool)| {
                let v = val.get(&n).copied().unwrap_or(0);
                if c { !v } else { v }
            };
            let [a, b] = gate.fanins;
            let r = if gate.xor {
                lit(a) ^ lit(b)
            } else {
                lit(a) & lit(b)
            };
            val.insert(g, r);
            stack.pop();
        }
    }
    let v = val.get(&root).copied().unwrap_or(0);
    if leaves.len() >= 6 {
        v
    } else {
        v & ((1u64 << (1u32 << leaves.len())) - 1)
    }
}

/// The two-way multiplexers that a cone makes of its root: the cone has three leaves, and for some
/// leaf `i` one cofactor is a literal of one other leaf and the other cofactor a literal of the
/// third.
fn as_mux2<C: ConeSource + ?Sized>(src: &C, root: u32, c: &Cone) -> Option<Mux2> {
    if c.leaves.len() != 3 {
        return None;
    }
    let tt = eval(src, root, &c.leaves, &c.gates);
    for i in 0..3usize {
        let (j, k) = match i {
            0 => (1, 2),
            1 => (0, 2),
            _ => (0, 1),
        };
        // The cofactor of `i` at `v` as a table over (j, k): bit `a + 2 b`.
        let cof = |v: usize| -> u8 {
            let mut f = 0u8;
            for b in 0..2usize {
                for a in 0..2usize {
                    let mut row = 0usize;
                    row |= v << i;
                    row |= a << j;
                    row |= b << k;
                    f |= (((tt >> row) & 1) as u8) << (a + 2 * b);
                }
            }
            f
        };
        let (c0, c1) = (cof(0), cof(1));
        // A literal of j is 0b1010 or 0b0101, of k 0b1100 or 0b0011.
        let which = |f: u8| match f {
            0b1010 | 0b0101 => Some(j),
            0b1100 | 0b0011 => Some(k),
            _ => None,
        };
        if let (Some(w0), Some(w1)) = (which(c0), which(c1))
            && w0 != w1
        {
            return Some(Mux2 {
                sel: c.leaves[i],
                data: [c.leaves[w0], c.leaves[w1]],
                gates: c.gates.clone(),
            });
        }
    }
    None
}

/// The shape rooted at `root`, if any: the first one in cone order.
fn shape_at<C: ConeSource + ?Sized>(src: &C, root: u32) -> Option<Shape> {
    let cones = small_cones(src, root);
    for top in &cones {
        let Some(t) = as_mux2(src, root, top) else {
            continue;
        };
        let [x, y] = t.data;
        if t.sel == x || t.sel == y || x == y {
            continue;
        }
        if src.gate(x).is_none() || src.gate(y).is_none() {
            continue;
        }
        let lower = |n: u32| -> Vec<Mux2> {
            small_cones(src, n)
                .iter()
                .filter_map(|c| as_mux2(src, n, c))
                .collect()
        };
        let (mx, my) = (lower(x), lower(y));
        for a in &mx {
            for b in &my {
                if a.sel != b.sel {
                    continue;
                }
                let mut leaves: Vec<u32> =
                    vec![t.sel, a.sel, a.data[0], a.data[1], b.data[0], b.data[1]];
                leaves.sort_unstable();
                leaves.dedup();
                if leaves.len() != 6 {
                    continue;
                }
                let mut gates: Vec<u32> = t
                    .gates
                    .iter()
                    .chain(&a.gates)
                    .chain(&b.gates)
                    .copied()
                    .collect();
                gates.sort_unstable();
                gates.dedup();
                // Every leaf is a source of the shape, never one of its gates.
                if leaves.iter().any(|l| gates.binary_search(l).is_ok()) {
                    continue;
                }
                // No gate but the root is read from outside the shape.
                let mut inside: BTreeMap<u32, u32> = BTreeMap::new();
                for &g in &gates {
                    if let Some(gate) = src.gate(g) {
                        for (n, _) in gate.fanins {
                            *inside.entry(n).or_default() += 1;
                        }
                    }
                }
                let closed = gates
                    .iter()
                    .filter(|&&g| g != root)
                    .all(|&g| inside.get(&g).copied().unwrap_or(0) == src.reads(g));
                if !closed {
                    continue;
                }
                let tt = eval(src, root, &leaves, &gates);
                return Some(Shape { gates, tt });
            }
        }
    }
    None
}

/// The gates (node ids of `src`) of the four-way multiplexer shapes of a body that `has_cell`
/// accepts the function of (the six-input table: a cell of the library has it in some input order
/// and phase).
///
/// A shape is a root gate `r` with a cut of three leaves (`s1`, `x`, `y`) in which `r` is a two-way
/// multiplexer, where `x` and `y` are gates that are each a two-way multiplexer (cut of at most
/// three gates and three leaves) with the same select `s0` and two data leaves of their own. The
/// six leaves are distinct and no gate of the shape except the root is read from outside it (a
/// shared interior stays in the optimisation). The mapper can match the six-input shape to one cell,
/// but only while the shape exists; the optimiser would merge its gates with the logic around them.
///
/// The scan is a read of the body in parallel by blocks of gates; the choice among shapes that
/// overlap (none in a design without shared interiors) is a serial pass over the candidates, of
/// the size of the number of shapes.
///
/// # Errors
/// The error of a parallel step (none in practice).
pub fn mux_shapes<C: ConeSource + ?Sized>(
    src: &C,
    has_cell: &(dyn Fn(u64) -> bool + Sync),
) -> Result<BTreeSet<u32>, Diagnostic> {
    let gates = src.gate_ids();
    let blocks: Vec<&[u32]> = gates.chunks(BLOCK).collect();
    let found: Vec<Vec<Shape>> = try_map(&blocks, |_, block| {
        Ok(block.iter().filter_map(|&g| shape_at(src, g)).collect())
    })?;
    // Serial and small: one entry per shape. Shapes that overlap give way to the lower root.
    let mut cell: BTreeMap<u64, bool> = BTreeMap::new();
    let mut taken: BTreeSet<u32> = BTreeSet::new();
    for s in found.into_iter().flatten() {
        let ok = *cell.entry(s.tt).or_insert_with(|| has_cell(s.tt));
        if ok && s.gates.iter().all(|g| !taken.contains(g)) {
            taken.extend(s.gates);
        }
    }
    Ok(taken)
}
