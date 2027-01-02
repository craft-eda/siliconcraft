//! The candidates of the cover: for every logic node the ways to implement it from its cuts,
//! one matcher for all of them.
//!
//! A candidate is a reduced cut with a library cell (or a wire) for it, stored as an 8-byte
//! [`Packed`] entry. The candidates of a node depend on its own cuts and the library only,
//! never on another node or on the order of the visits, so they are made in parallel: the nodes
//! are cut by cost (the number of cuts) into chunks, a batch of chunks runs at a time, and a
//! chunk keeps the list it made. The list of a chunk is never copied or merged into one big
//! list: a node reads its candidates through its chunk and an offset, so the memory is the
//! lists themselves (each shrunk to its length) and three small tables per node. The cell table
//! and the numbering are those of a serial walk in local order, at any chunk cost and thread
//! count.
//!
//! Memory: the lists, plus the outputs of the batch that is being made (which become lists).
//! The memo of matches of each matcher holds one entry per distinct function; the matchers are
//! shared by the chunks that run on a thread in turn.
//!
//! What is serial: the merge of the cell tables of a batch (one step per distinct cell of a
//! chunk, the table has at most the cells of the library) and the three table entries per node
//! of a batch. The renumbering of a chunk's cells runs in parallel.

#![allow(
    clippy::cast_possible_truncation,
    clippy::expect_used,
    reason = "a cut has at most six leaves, a node has at most u16::MAX cuts and every node a lookup asks for is in the sorted ID list that the cuts built"
)]

use std::collections::BTreeMap;
use std::sync::Mutex;

use craft_bit::{Lit, NodeId};
use craft_core::id::LibCellId;
use craft_kernel::{
    BATCH_CHUNKS_PER_THREAD, cost_ranges_by, for_ranges_mut, map_range, row_offsets, threads,
};

use crate::map::engine::cuts::{Cut, CutMatcher, Cuts};
use crate::matchlib::{Excluded, MatchLib, MultiCell};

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
/// was made from, and the cell an entry of [`Candidates::cells`], so a candidate takes 8 bytes
/// and not the 48 of a [`Cand`]. A node has tens of candidates.
#[derive(Clone, Copy, Debug)]
pub(in crate::map) struct Packed {
    /// The entry of the cell in `Candidates::cells`; 0 for a wire.
    cell: u16,
    /// The position of the cut in the cuts of the node.
    cut: u16,
    /// The inputs in the low 24 bits: four bits per input, in master pin order: the position of
    /// its leaf in the cut (three bits), then whether it is negated; for a wire to a leaf, the
    /// position of the leaf. The flags in the top byte: the input count (bits 0 to 2), a wire
    /// (`WIRE`), the output negation of a cell or the complement of a wire (`NEG`), a wire to
    /// the constant (`CONST`).
    bits: u32,
}

impl Packed {
    pub(in crate::map) const WIRE: u8 = 1 << 3;
    pub(in crate::map) const NEG: u8 = 1 << 4;
    pub(in crate::map) const CONST: u8 = 1 << 5;

    /// A candidate. `ins` has at most 24 bits (six inputs of four bits).
    pub(in crate::map) fn new(cell: u32, ins: u32, cut: u16, flags: u8) -> Packed {
        debug_assert!(ins < 1 << 24, "six inputs of four bits");
        Packed {
            cell: u16::try_from(cell)
                .expect("MatchLib::new refuses libraries of more than MAX_CELLS cells"),
            cut,
            bits: ins | u32::from(flags) << 24,
        }
    }

    /// The entry of the cell in `Candidates::cells`.
    pub(in crate::map) fn cell(self) -> u32 {
        u32::from(self.cell)
    }

    /// Replaces the entry of the cell.
    pub(in crate::map) fn set_cell(&mut self, cell: u32) {
        self.cell = u16::try_from(cell)
            .expect("MatchLib::new refuses libraries of more than MAX_CELLS cells");
    }

    /// The position of the cut in the cuts of the node.
    pub(in crate::map) fn cut(self) -> u16 {
        self.cut
    }

    /// Four bits per input: the position of its leaf in the cut, then whether it is negated.
    pub(in crate::map) fn ins(self) -> u32 {
        self.bits & 0x00ff_ffff
    }

    /// The input count (bits 0 to 2), `WIRE`, `NEG` and `CONST`.
    pub(in crate::map) fn flags(self) -> u8 {
        (self.bits >> 24) as u8
    }
}

const _: () = assert!(std::mem::size_of::<Packed>() == 8);

/// The candidates of the nodes of a module, in local order.
pub(in crate::map) struct Candidates {
    /// The cells that the candidates name, in the order first seen in local node order.
    cells: Vec<LibCellId>,
    /// The candidates, one list for each chunk of nodes as it was made and never copied: the
    /// list grows by whole chunks, so the peak is the lists themselves and no copy or doubling
    /// of one big list stands beside them. The candidates of node `n` are
    /// `chunks[chunk_of[n]][start[n]..]` up to the start of the next node of the chunk (the
    /// end of the chunk for its last node).
    chunks: Vec<Vec<Packed>>,
    chunk_of: Vec<u32>,
    start: Vec<u32>,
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
            chunks: Vec::new(),
            chunk_of: Vec::new(),
            start: Vec::new(),
            first_cut: Vec::new(),
        }
    }

    /// The candidates of the nodes `ids` (ascending IDs; `logic[i]` says that node `i` gets
    /// candidates from the mappable cuts of `cuts`), in chunks of about `chunk_cost` cuts.
    pub(in crate::map) fn build<L: CellSet + ?Sized>(
        cuts: &Cuts,
        lib: &L,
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
                lib.candidates(
                    cuts.mappable(node(i)),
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
            chunks: Vec::with_capacity(ranges.len()),
            chunk_of: Vec::with_capacity(n),
            start: Vec::with_capacity(n),
            first_cut: Vec::with_capacity(n),
        };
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
                    if p.flags() & Packed::WIRE == 0 {
                        p.set_cell(maps[k][p.cell() as usize]);
                    }
                }
            });
            for mut o in outs {
                let chunk = u32::try_from(st.chunks.len()).expect("fewer than 2^32 chunks");
                let mut at = 0_u32;
                for &c in &o.count {
                    st.chunk_of.push(chunk);
                    st.start.push(at);
                    at += c;
                }
                st.first_cut.extend(o.first_cut);
                o.cands.shrink_to_fit();
                st.chunks.push(o.cands);
            }
        }
        debug_assert_eq!(st.start.len(), n);
        st
    }

    /// The chunks the candidates were made in.
    pub(in crate::map) fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// The cells the candidates name, in the order first seen.
    pub(in crate::map) fn cells(&self) -> &[LibCellId] {
        &self.cells
    }

    /// All candidates of all nodes, in node order.
    pub(in crate::map) fn all(&self) -> impl Iterator<Item = &Packed> {
        self.chunks.iter().flatten()
    }

    /// The number of candidates of node `n`.
    pub(in crate::map) fn count(&self, n: usize) -> usize {
        let c = self.chunk_of[n] as usize;
        let from = self.start[n] as usize;
        // The gap to the next node of the chunk, or to the end of the chunk for its last node.
        let to = match self.chunk_of.get(n + 1) {
            Some(&next) if next as usize == c => self.start[n + 1] as usize,
            _ => self.chunks[c].len(),
        };
        to - from
    }

    /// Candidate `i` of node `n`, packed.
    pub(in crate::map) fn packed(&self, n: usize, i: usize) -> Packed {
        self.chunks[self.chunk_of[n] as usize][self.start[n] as usize + i]
    }

    /// Where the cuts of node `n` start in the list of all cuts.
    pub(in crate::map) fn first_cut(&self, n: usize) -> usize {
        self.first_cut[n]
    }

    /// The bytes the candidates take: the list, the offsets and the first cuts.
    pub(in crate::map) fn bytes(&self) -> usize {
        self.chunks.iter().map(Vec::len).sum::<usize>() * std::mem::size_of::<Packed>()
            + self.first_cut.len() * std::mem::size_of::<usize>()
            + (self.chunk_of.len() + self.start.len()) * std::mem::size_of::<u32>()
    }

    /// Candidate `i` of node `n`, read from the cut it was made from.
    pub(in crate::map) fn cand(&self, cuts: &Cuts, n: usize, i: usize) -> Cand {
        let p = self.packed(n, i);
        let cut = cuts.at(self.first_cut[n] + usize::from(p.cut()));
        let leaf = |slot: usize| cut.leaves()[(p.ins() >> (4 * slot) & 0b111) as usize];
        let neg = p.flags() & Packed::NEG != 0;
        let mut ins = [Lit::FALSE; 6];
        if p.flags() & Packed::WIRE != 0 {
            let leaf = if p.flags() & Packed::CONST != 0 {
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
        let len = p.flags() & 0b111;
        for (slot, x) in ins.iter_mut().enumerate().take(usize::from(len)) {
            *x = Lit::new(leaf(slot), p.ins() >> (4 * slot + 3) & 1 == 1);
        }
        let cell = self.cells[p.cell() as usize];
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

/// The distinct ways found so far for one node: the output phase (`None` for a wire) and the
/// sorted leaf literals.
pub(in crate::map) type Seen = Vec<(Option<bool>, Vec<u32>)>;

/// What a cover reads of the cells it chooses from: the library of the cell mapper
/// ([`MatchLib`]) or the virtual cells of another cover (the LUT cover), which gives the one
/// candidate per cut. The state, the candidates and the passes know nothing else of the cells.
pub(in crate::map) trait CellSet: Sync {
    /// Whether the cover reads the table of the cut of a chosen gate (`State::tables`).
    const TABLES: bool;
    /// The cell of the inverter on the other phase of a node.
    fn inverter_cell(&self) -> LibCellId;
    /// The cell with several outputs `cell`, if the set has it.
    fn multi_cell(&self, cell: LibCellId) -> Option<&MultiCell>;
    /// The area of `cell`.
    fn area_of(&self, cell: LibCellId) -> Option<f64>;
    /// The area of the inverter.
    fn inverter_area(&self) -> f64;
    /// The cells that implement `tt` of `k` inputs and are kept out, for the error of a node
    /// that nothing covers.
    fn excluded_for(&self, tt: u64, k: u8) -> &[Excluded];
    /// The candidates of one node from its cuts, added to `out`; `intern` gives the entry of a
    /// cell in the cell table.
    fn candidates<F: FnMut(LibCellId) -> u32>(
        &self,
        cuts: &[Cut],
        memo: &mut CutMatcher,
        intern: &mut F,
        out: &mut Vec<Packed>,
    );
}

impl CellSet for MatchLib {
    const TABLES: bool = false;

    fn inverter_cell(&self) -> LibCellId {
        self.inverter().0
    }

    fn multi_cell(&self, cell: LibCellId) -> Option<&MultiCell> {
        self.multi_cells().iter().find(|c| c.cell == cell)
    }

    fn area_of(&self, cell: LibCellId) -> Option<f64> {
        self.cell_area(cell)
    }

    fn inverter_area(&self) -> f64 {
        self.inverter().1
    }

    fn excluded_for(&self, tt: u64, k: u8) -> &[Excluded] {
        self.excluded(tt, k)
    }

    fn candidates<F: FnMut(LibCellId) -> u32>(
        &self,
        cuts: &[Cut],
        memo: &mut CutMatcher,
        intern: &mut F,
        out: &mut Vec<Packed>,
    ) {
        let lib = self;
        node_candidates(cuts, out, |ci, keep, leaves, tt, seen, out| {
            let k = leaves.len();
            let found = memo.all(tt, k as u8, lib);
            for mt in found {
                // Every matched cell is a combinational cell whose variables are its pins: `k`
                // of them, or `k + 1` for a tied form, where one leaf feeds two pins.
                let pins = lib
                    .var_pins(mt.cell)
                    .filter(|p| p.len() == k || p.len() == k + 1);
                debug_assert!(pins.is_some(), "no pins for the matched cell {:?}", mt.cell);
                let Some(pins) = pins else {
                    continue;
                };
                let n = pins.len();
                let mut vars: Vec<usize> = (0..n).collect();
                vars.sort_by_key(|&i| pins[i]);
                let mut ins = [Lit::FALSE; 6];
                let mut packed = 0u32;
                for (slot, &i) in vars.iter().enumerate() {
                    let leaf = usize::from(mt.perm[i]);
                    let neg = mt.in_neg >> i & 1 == 1;
                    ins[slot] = Lit::new(leaves[leaf], neg);
                    packed |= (keep[leaf] as u32 | u32::from(neg) << 3) << (4 * slot);
                }
                let mut key: Vec<u32> = ins[..n].iter().map(|l| l.raw()).collect();
                key.sort_unstable();
                let key = (Some(mt.out_neg), key);
                if seen.contains(&key) {
                    continue;
                }
                seen.push(key);
                out.push(Packed::new(
                    intern(mt.cell),
                    packed,
                    u16::try_from(ci).expect("a node has at most u16::MAX cuts"),
                    n as u8 | if mt.out_neg { Packed::NEG } else { 0 },
                ));
            }
        });
    }
}

/// The ways to implement a node from its cuts, in the order of the cuts, added to `out`. One
/// candidate per distinct way: the same wire, or what `gate` adds for a cut of two or more
/// leaves (it gets the position of the cut, the positions of the leaves kept, the leaves, the
/// function over them, the ways seen so far and `out`).
pub(in crate::map) fn node_candidates(
    cuts: &[Cut],
    out: &mut Vec<Packed>,
    mut gate: impl FnMut(usize, &[usize], &[NodeId], u64, &mut Seen, &mut Vec<Packed>),
) {
    let mut seen: Seen = Vec::new();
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
            _ => gate(ci, &keep, &leaves, tt, &mut seen, out),
        }
    }
}

/// A wire from cut `cut` to the leaf at position `leaf` of it, or to the constant (`None`),
/// complemented when `flip`.
fn alias(cut: usize, leaf: Option<usize>, flip: bool) -> Packed {
    Packed::new(
        0,
        leaf.unwrap_or(0) as u32,
        u16::try_from(cut).expect("a node has at most u16::MAX cuts"),
        1 | Packed::WIRE
            | if flip { Packed::NEG } else { 0 }
            | if leaf.is_none() { Packed::CONST } else { 0 },
    )
}
