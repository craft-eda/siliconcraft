//! The candidates of the cover: for every logic node the ways to implement it from its cuts,
//! one matcher for all of them.
//!
//! A candidate is a reduced cut with a library cell (or a wire) for it. The candidates of all
//! nodes are one list of 12-byte [`Packed`] entries with offsets per node, so a node costs its
//! candidates and two table entries and no list of its own. The candidates of a node depend on
//! its own cuts and the library only, never on another node or on the order of the visits, so
//! they are made in parallel: the nodes are cut by cost (the number of cuts) into chunks, a
//! batch of chunks runs at a time, and the chunks of a batch are appended in chunk order. The
//! result is the list of a serial walk in local order, byte for byte, at any thread count.
//!
//! Memory: the list itself (design-sized, the cover reads it to the end), plus the outputs of
//! one batch (threads times [`BATCH_CHUNKS_PER_THREAD`] chunks of about `chunk_cost` cuts) and
//! the memo of matches of each scratch (one entry per distinct function, shared by the
//! chunks that run on a thread in turn).
//!
//! What is serial: the append of a batch (a copy of the candidates of its chunks, linear in
//! them) and the interning of the cells (one step per distinct cell of a chunk, the table has
//! at most the cells of the library). The renumbering of a chunk's cells runs in parallel.

#![allow(
    clippy::cast_possible_truncation,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a node has at most u16::MAX cuts and every node a lookup asks for is in the sorted ID list that the cuts built"
)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use sc_bit::{Lit, NodeId};
use sc_core::id::LibCellId;
use sc_kernel::{
    BATCH_CHUNKS_PER_THREAD, cost_ranges_by, for_ranges_mut, map_range, row_offsets, threads,
};

use crate::map::cuts::{Cut, CutMatcher, Cuts};
use crate::matchlib::MatchLib;

/// How a candidate implements a phase of a node.
#[derive(Clone, Copy, Debug)]
pub(in crate::map) enum Kind {
    /// A library cell. It gives the node when `out_neg` is false and its complement when true.
    Gate { cell: LibCellId, out_neg: bool },
    /// A wire to `leaf`, complemented when `flip`. A constant is a wire to node 0.
    Alias { leaf: u32, flip: bool },
}

/// One way to implement a node: a reduced cut and a cell (or wire) for it, as
/// [`Candidates::cand`] reads it from a [`Packed`].
#[derive(Clone, Copy, Debug)]
pub(in crate::map) struct Cand {
    pub(in crate::map) kind: Kind,
    pub(in crate::map) len: u8,
    /// The literals that feed the cell, in master pin order. For a wire, the leaf.
    pub(in crate::map) ins: [Lit; 6],
}

impl Cand {
    pub(in crate::map) fn inputs(&self) -> &[Lit] {
        &self.ins[..usize::from(self.len)]
    }
}

/// A [`Cand`] as the cover stores it: the leaves are positions in the cut of the node that it
/// was made from, and the cell an entry of [`Candidates::cells`], so a candidate takes 12 bytes
/// and not the 48 of a [`Cand`]. A node has tens of candidates.
#[derive(Clone, Copy, Debug)]
pub(in crate::map) struct Packed {
    /// The entry of the cell in `Candidates::cells`; 0 for a wire.
    pub(in crate::map) cell: u32,
    /// Four bits per input, in master pin order: the position of its leaf in the cut (three
    /// bits), then whether it is negated. For a wire to a leaf, the position of the leaf.
    pub(in crate::map) ins: u32,
    /// The position of the cut in the cuts of the node.
    pub(in crate::map) cut: u16,
    /// The input count (bits 0 to 2), a wire (`WIRE`), the output negation of a cell or the
    /// complement of a wire (`NEG`), a wire to the constant (`CONST`).
    pub(in crate::map) flags: u8,
}

impl Packed {
    pub(in crate::map) const WIRE: u8 = 1 << 3;
    pub(in crate::map) const NEG: u8 = 1 << 4;
    pub(in crate::map) const CONST: u8 = 1 << 5;
}

const _: () = assert!(std::mem::size_of::<Packed>() == 12);

/// The candidates of the nodes of a module, in local order.
pub(in crate::map) struct Candidates {
    /// The cells that the candidates name, in the order first seen in local node order.
    cells: Vec<LibCellId>,
    /// The candidates of the nodes, one after the other: those of node `n` are
    /// `cands[at[n]..at[n + 1]]`.
    cands: Vec<Packed>,
    at: Vec<usize>,
    /// Where the cuts of each logic node start in the list of all cuts (`Cuts::first`).
    first_cut: Vec<usize>,
}

/// What a chunk made, in the order of its nodes, with the cells numbered in its own table.
struct Out {
    cands: Vec<Packed>,
    /// The number of candidates of each node of the chunk.
    count: Vec<u32>,
    first_cut: Vec<usize>,
    /// The cells of the chunk in the order first seen.
    cells: Vec<LibCellId>,
}

/// The matchers of the chunks that are done, taken again by the next chunk, so that a memo of
/// matches lives for a whole pass on a thread and not for one chunk. A matcher is a memo of
/// pure functions of the table and its size, so which chunk gets which matcher changes no
/// result. This is the one matcher of the mapper: the candidates and the flop pricing read it.
#[derive(Default)]
pub(in crate::map) struct Matchers {
    pool: Mutex<Vec<CutMatcher>>,
}

impl Matchers {
    /// A matcher: one that is free, else a new one.
    pub(in crate::map) fn take(&self) -> CutMatcher {
        self.pool
            .lock()
            .ok()
            .and_then(|mut p| p.pop())
            .unwrap_or_default()
    }

    /// Gives a matcher back for the next chunk.
    pub(in crate::map) fn give(&self, m: CutMatcher) {
        if let Ok(mut p) = self.pool.lock() {
            p.push(m);
        }
    }
}

impl Candidates {
    /// No candidates.
    pub(in crate::map) fn empty() -> Candidates {
        Candidates {
            cells: Vec::new(),
            cands: Vec::new(),
            at: vec![0],
            first_cut: Vec::new(),
        }
    }

    /// The candidates of the nodes `ids` (ascending IDs; `logic[i]` says that node `i` gets
    /// candidates from the mappable cuts of `cuts`), in chunks of about `chunk_cost` cuts.
    pub(in crate::map) fn build(
        cuts: &Cuts,
        lib: &MatchLib,
        ids: &[u32],
        logic: &[bool],
        chunk_cost: u64,
    ) -> Candidates {
        let n = ids.len();
        let node = |i: usize| NodeId::new(ids[i]);
        // The cost of a node is its cuts: each is reduced and matched.
        let prefix = row_offsets(n, |i| {
            if logic[i] {
                u32::try_from(cuts.mappable(node(i)).len()).unwrap_or(u32::MAX)
            } else {
                0
            }
        })
        .expect("the cuts of a module fit u32");
        let ranges = cost_ranges_by(&prefix, chunk_cost);
        let pool = Matchers::default();
        let make = |r: std::ops::Range<usize>| -> Out {
            let mut memo = pool.take();
            let mut out = Out {
                cands: Vec::new(),
                count: Vec::with_capacity(r.len()),
                first_cut: Vec::with_capacity(r.len()),
                cells: Vec::new(),
            };
            let mut local: BTreeMap<LibCellId, u32> = BTreeMap::new();
            for i in r {
                if !logic[i] {
                    out.count.push(0);
                    out.first_cut.push(0);
                    continue;
                }
                let before = out.cands.len();
                out.first_cut
                    .push(cuts.first(node(i)).expect("a logic node has cuts"));
                let cells = &mut out.cells;
                let mut intern = |cell: LibCellId| {
                    *local.entry(cell).or_insert_with(|| {
                        cells.push(cell);
                        (cells.len() - 1) as u32
                    })
                };
                node_candidates(
                    cuts.mappable(node(i)),
                    lib,
                    &mut memo,
                    &mut intern,
                    &mut out.cands,
                );
                out.count.push((out.cands.len() - before) as u32);
            }
            pool.give(memo);
            out
        };
        let mut st = Candidates {
            cells: Vec::new(),
            cands: Vec::new(),
            at: Vec::with_capacity(n + 1),
            first_cut: Vec::with_capacity(n),
        };
        st.at.push(0);
        let mut global: BTreeMap<LibCellId, u32> = BTreeMap::new();
        let batch = (threads() * BATCH_CHUNKS_PER_THREAD).max(1);
        for group in ranges.chunks(batch) {
            let mut outs = map_range(group.len(), |k| make(group[k].clone()));
            // The cells in the order of the chunks, then each chunk's candidates renumbered.
            let maps: Vec<Vec<u32>> = outs
                .iter()
                .map(|o| {
                    o.cells
                        .iter()
                        .map(|&c| {
                            *global.entry(c).or_insert_with(|| {
                                st.cells.push(c);
                                (st.cells.len() - 1) as u32
                            })
                        })
                        .collect()
                })
                .collect();
            let bounds: Vec<usize> = (0..=outs.len()).collect();
            for_ranges_mut(&mut outs, &bounds, |k, s| {
                for p in &mut s[0].cands {
                    if p.flags & Packed::WIRE == 0 {
                        p.cell = maps[k][p.cell as usize];
                    }
                }
            });
            for o in outs {
                for c in o.count {
                    let last = st.at.last().copied().unwrap_or(0);
                    st.at.push(last + c as usize);
                }
                st.first_cut.extend(o.first_cut);
                st.cands.extend(o.cands);
            }
        }
        st.cands.shrink_to_fit();
        debug_assert_eq!(st.at.len(), n + 1);
        st
    }

    /// The cells the candidates name, in the order first seen.
    pub(in crate::map) fn cells(&self) -> &[LibCellId] {
        &self.cells
    }

    /// All candidates of all nodes, in node order.
    pub(in crate::map) fn all(&self) -> &[Packed] {
        &self.cands
    }

    /// The number of candidates of node `n`.
    pub(in crate::map) fn count(&self, n: usize) -> usize {
        self.at[n + 1] - self.at[n]
    }

    /// Candidate `i` of node `n`, packed.
    pub(in crate::map) fn packed(&self, n: usize, i: usize) -> Packed {
        self.cands[self.at[n] + i]
    }

    /// The bytes the candidates take: the list, the offsets and the first cuts.
    pub(in crate::map) fn bytes(&self) -> usize {
        self.cands.len() * std::mem::size_of::<Packed>()
            + (self.at.len() + self.first_cut.len()) * std::mem::size_of::<usize>()
    }

    /// Candidate `i` of node `n`, read from the cut it was made from.
    pub(in crate::map) fn cand(&self, cuts: &Cuts, n: usize, i: usize) -> Cand {
        let p = self.packed(n, i);
        let cut = cuts.at(self.first_cut[n] + usize::from(p.cut));
        let leaf = |slot: usize| cut.leaves()[(p.ins >> (4 * slot) & 0b111) as usize];
        let neg = p.flags & Packed::NEG != 0;
        let mut ins = [Lit::FALSE; 6];
        if p.flags & Packed::WIRE != 0 {
            let leaf = if p.flags & Packed::CONST != 0 {
                NodeId::new(0)
            } else {
                leaf(0)
            };
            ins[0] = Lit::new(leaf, false);
            return Cand {
                kind: Kind::Alias {
                    leaf: leaf.raw(),
                    flip: neg,
                },
                len: 1,
                ins,
            };
        }
        let len = p.flags & 0b111;
        for (slot, x) in ins.iter_mut().enumerate().take(usize::from(len)) {
            *x = Lit::new(leaf(slot), p.ins >> (4 * slot + 3) & 1 == 1);
        }
        let cell = self.cells[p.cell as usize];
        Cand {
            kind: Kind::Gate { cell, out_neg: neg },
            len,
            ins,
        }
    }
}

/// A cut with the leaves its function does not depend on removed: the positions in the cut of
/// the leaves kept, and the function over them.
pub(in crate::map) fn reduce(c: &Cut) -> (Vec<usize>, u64) {
    let k = usize::from(c.size());
    let tt = c.tt();
    let depends = |i: usize| {
        (0..1usize << k)
            .filter(|r| r >> i & 1 == 0)
            .any(|r| tt >> r & 1 != tt >> (r | 1 << i) & 1)
    };
    let keep: Vec<usize> = (0..k).filter(|&i| depends(i)).collect();
    if keep.len() == k {
        return (keep, tt);
    }
    let mut t = 0u64;
    for r in 0..1usize << keep.len() {
        let row = keep
            .iter()
            .enumerate()
            .fold(0usize, |acc, (j, &i)| acc | (r >> j & 1) << i);
        t |= (tt >> row & 1) << r;
    }
    (keep, t)
}

/// The ways to implement a node from its cuts, cheapest cells first within a cut, added to
/// `out`. One candidate per distinct way: the same wire, or the same output phase on the same
/// leaf literals (the first, hence the smallest, cell wins). `intern` gives the entry of a
/// cell in the cell table.
fn node_candidates(
    cuts: &[Cut],
    lib: &MatchLib,
    memo: &mut CutMatcher,
    intern: &mut impl FnMut(LibCellId) -> u32,
    out: &mut Vec<Packed>,
) {
    let mut seen: Vec<(Option<bool>, Vec<u32>)> = Vec::new();
    for (ci, c) in cuts.iter().enumerate() {
        let (keep, tt) = reduce(c);
        let leaves: Vec<NodeId> = keep.iter().map(|&i| c.leaves()[i]).collect();
        match leaves.len() {
            0 => {
                let key = (None, vec![0, u32::from(tt & 1 == 1)]);
                if !seen.contains(&key) {
                    seen.push(key);
                    out.push(alias(ci, None, tt & 1 == 1));
                }
            }
            1 => {
                let flip = tt & 0b11 == 0b01;
                let key = (None, vec![leaves[0].raw(), u32::from(flip)]);
                if !seen.contains(&key) {
                    seen.push(key);
                    out.push(alias(ci, Some(keep[0]), flip));
                }
            }
            k => {
                let found = memo.all(tt, k as u8, lib);
                for mt in found.iter() {
                    // Every matched cell is a combinational cell of `k` variables, each a pin.
                    let pins = lib.var_pins(mt.cell).filter(|p| p.len() == k);
                    debug_assert!(pins.is_some(), "no pins for the matched cell {:?}", mt.cell);
                    let Some(pins) = pins else {
                        continue;
                    };
                    let mut vars: Vec<usize> = (0..k).collect();
                    vars.sort_by_key(|&i| pins[i]);
                    let mut ins = [Lit::FALSE; 6];
                    let mut packed = 0u32;
                    for (slot, &i) in vars.iter().enumerate() {
                        let leaf = usize::from(mt.perm[i]);
                        let neg = mt.in_neg >> i & 1 == 1;
                        ins[slot] = Lit::new(leaves[leaf], neg);
                        packed |= (keep[leaf] as u32 | u32::from(neg) << 3) << (4 * slot);
                    }
                    let mut key: Vec<u32> = ins[..k].iter().map(|l| l.raw()).collect();
                    key.sort_unstable();
                    let key = (Some(mt.out_neg), key);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                    out.push(Packed {
                        cell: intern(mt.cell),
                        ins: packed,
                        cut: u16::try_from(ci).expect("a node has at most u16::MAX cuts"),
                        flags: k as u8 | if mt.out_neg { Packed::NEG } else { 0 },
                    });
                }
            }
        }
    }
}

/// A wire from cut `cut` to the leaf at position `leaf` of it, or to the constant (`None`),
/// complemented when `flip`.
fn alias(cut: usize, leaf: Option<usize>, flip: bool) -> Packed {
    Packed {
        cell: 0,
        ins: leaf.unwrap_or(0) as u32,
        cut: u16::try_from(cut).expect("a node has at most u16::MAX cuts"),
        flags: 1
            | Packed::WIRE
            | if flip { Packed::NEG } else { 0 }
            | if leaf.is_none() { Packed::CONST } else { 0 },
    }
}
