//! A module session: the rows of one module of a [`BitIr`] as a network with dense local ids.
//!
//! The session is what `sc-logic` runs its algorithms on (`BitNet` implements the `Storage`
//! trait over it). It is a checkout: the open copies what the algorithms read and write out of
//! the columns of the IR into arrays sized by the module, the edits change only those arrays,
//! and [`BitBody::commit`] writes the difference back. The IR is not touched in between, so
//! [`BitBody::ir`] is the IR as at open.
//!
//! - the local ids: local 0 is node 0 (the constant), local `i` is the row `ModRows.nodes[i - 1]`,
//!   so a session sizes its arrays by its own nodes; new gates are appended at the end. A
//!   renumbering ([`BitBody::permute`]) only changes the local ids; the rows keep their ids. A
//!   local id names an identity (`Ident`): the row of a row live at open, or [`MADE`] and the
//!   number of the gate for a gate made in the session, which has no row until the commit gives
//!   it one. Before a renumbering the identities are runs of contiguous rows and the gates made
//!   follow the open ids (no storage); a renumbering writes them out as one `u32` for each id.
//! - `ops`, one `[u32; 2]` for each local id: the operands as local literals, the kind and the
//!   state. An AND is `[a, b]` with `a < b`. An XOR is `[b, a]` with `b > a` over uncomplemented
//!   operands (the rule of the XOR network of mockturtle, `networks/xag.hpp`, `a3f817de`;
//!   [`BitBody::view`] swaps it back). Not a gate, two sentinels in `ops[l][0]`: `u32::MAX` is a
//!   buffer with its literal in `ops[l][1]`; `u32::MAX - 1` is not a gate with `ops[l][1]` saying
//!   constant, leaf, dead, floating or floating buffer. `2 * MAX_NODES` is `u32::MAX - 1`, so no
//!   literal of a session is a sentinel. Decoding reads the sentinel first, then compares.
//!   Operands of a row are distinct literals. The IR stores `x & x` and `x ^ x` unsimplified; the
//!   open reports them ([`Opened::ties`]) with the literal that replaces them and keeps the
//!   equal operands in a small list until the network has replaced them (an XOR that reads such
//!   a row keeps it alive); no edit of the session makes one.
//! - the region tag of every gate: a flag when no gate of the module has a region, else a dense
//!   array. The origin is not copied: it is read from the IR, or from the gates made in the
//!   session.
//! - the readers of every local node, in the order of [`crate::fan`]: a gate is a reader of each
//!   of its operands (the lower node first) and an output slot is a reader of its driver. The
//!   slots are the places of the module that read a literal and are not an operand of a gate:
//!   output port drivers, the controls and data of registers, cell and instance pins and
//!   tri-state pins. Their drivers are checked out as local literals too.
//! - the table of the gates by local operands ([`crate::hash`]).
//!
//! An XOR row has no parity in the session: its operands are uncomplemented. A row of the IR
//! whose operands carry an odd number of complements is normalised at open. The session value of
//! an XOR `X` is the XOR of the session values of its operands, so it is the value of the row
//! complemented by `odd(X) = raw(X) ^ odd(op0) ^ odd(op1)` (`raw` is the parity of the
//! complements of the row, `odd` of an operand that is not an XOR is 0). The open computes it
//! for every XOR when any row has a raw parity, by a parallel memoised walk (an explicit stack
//! and two bits of state for each node; a path longer than the number of XOR nodes is a loop,
//! `BIT0101`). Every AND operand and slot driver that names an odd XOR is complemented (an AND
//! pair that names the same node twice is sorted again), a self-flip `(X, !X)` is journalled for
//! each odd XOR, and the rows with a raw parity and the rows and slots that changed are written
//! at commit in normal form. An XOR row that reads an odd XOR needs no change: the complement
//! goes into its own parity. Odd rows stay legal in the IR (`BitIr::replace_uses` may make one);
//! the next open normalises them.
//!
//! Every role entry of the arithmetic regions of the module is one reference on the local node
//! that holds it ([`BitBody::pinned`]): an edit-sized sorted list of (local id, count), built at
//! open. A replacement ([`BitBody::note_replace`]) moves the count to the node of the
//! replacement and a renumbering moves it with the node, so the network can leave a pinned node
//! out of every delete path. At commit the roles are resolved by a reverse composition over the
//! journal on identities (a self-flip, a repeated old and a chain are one case).
//!
//! Commit validates everything first (room for the new rows, operands that are live nodes of
//! the module, no change of kind, no buffer or floating node left) and then writes only what
//! changed: the operand fields of the rows that were edited, the drivers of the slots that were
//! set, `alive` of the rows that died, through `Column::chunks_mut`, which makes unique only the
//! chunks that hold a changed value; the rows of the gates made in the session that are alive are
//! appended in one `Column::extend` for each column, in the order they were made (a gate made
//! and deleted, or dropped by a renumbering, gets no row). The journal of the replacements is on
//! identities: a chain is followed to its end, the role of an arithmetic region moves to the row
//! it ends at and is dropped when it ends at a gate that got no row. A failed commit has written
//! nothing. Rows are never removed or reused, so a session leaves dead rows behind (no
//! compaction).
//!
//! The open is parallel through a [`Par`] and the result is the same at any thread count: the
//! copy of the row ids, the map from row ids to local ids (cut in blocks of rows, or a bucket
//! sort by range of rows when the rows are not ascending and close), the row scan with the
//! translation of the operands to local literals (written in place into `ops`, one part for each
//! block), the search for the slots (the ports, registers, cells, instances and tri-states cut in
//! ranges of 1,024 objects, joined in the order of the ranges), the translation of the slot
//! drivers, the joins of the leaf, odd row and tie lists (offsets are prefix sums of the lengths of
//! the blocks), the hashing (in shards) and the reader lists (a bucket sort by range of readers,
//! stable in the order of the gates) run in tasks. Serial parts, each small against the work
//! around it: the lists of tasks (one entry for each block), the joins of lists whose length is
//! the number of rows with equal operands (`ties`: edit-sized), the self-flip loop (one lookup
//! in the role references for each odd XOR) and the copy of the list of rows with a raw parity
//! (`raw_odd`, joined for the commit), the role references
//! (one lookup for each role entry, a few for each arithmetic region), the reader lists
//! (`Vec<FanList>`) are joined from the ranges by a move, and the table of the duplicates is
//! sorted once. The levels and phases that `BitNet` computes after the open are serial, and
//! inherently ordered (a level is one above the higher operand: a chain as long as the depth).
//! The row ids are cut in blocks to find where the rows are contiguous (the breaks
//! are joined in block order) and freed at once when the rows form few runs. `permute` and the
//! commit are serial: the commit costs the edits and the gates made; the renumbering is a pass
//! over every local id (it also records where each gate made went).
//!
//! Peak memory of the open: the IR, the session arrays (8 bytes of operands for each node, the
//! identity runs, a reader list of 40 bytes and the table), the row ids and the map of row ids
//! while they live (4 bytes for
//! each row in the span of the module, at most `4 n + 1024` entries, or two copies of the 8 byte
//! pairs while its buckets are cut), the slots while they are joined (twice 16 bytes each) and,
//! for each running thread, the lists of one block of 16,384 rows (leaves, registers, odd rows and
//! ties, at most 16,384 entries each) and one range of 1,024 objects, and, when a row has a raw
//! parity, the parity array (2 bits for each id) and for each thread the stack of the walk (up
//! to the longest path of XORs): the peak is the IR, the session and threads times that unit
//! (plus those stacks). Measured on a random AIG of 400000 gates, live (fixed
//! mmap threshold, so freed blocks go back): 52.7 MB serial, 51.7 MB on 1 thread and 53.2 MB on
//! 8; the glibc default (a mmap threshold that grows, an arena for each thread) keeps freed
//! blocks between runs and reads as 3 to 7 times that.

#![allow(
    clippy::cast_possible_truncation,
    reason = "local ids and row counts are below MAX_NODES, which is below 2^31"
)]
#![allow(
    clippy::wildcard_imports,
    reason = "the session reads the private tables and builders of its parent module"
)]
#![allow(
    clippy::needless_range_loop,
    reason = "the loops walk local ids that index several arrays"
)]

use std::borrow::BorrowMut;
use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::id::DpRegionId;

use super::*;
use crate::fan::{FanList, pack_gate, pack_slot};
use crate::flat::{Par, Serial};
use crate::hash::{HashTable, Key, tag_of};
use crate::mem::Bytes;

/// `ops[l][0]` of a buffer; `ops[l][1]` is its literal.
const BUF: u32 = u32::MAX;
/// `ops[l][0]` of a node that is not a gate; `ops[l][1]` is one of the codes below.
const NOGATE: u32 = u32::MAX - 1;
const LEAF: u32 = 0;
const DEAD: u32 = 1;
const FLOAT: u32 = 2;
const FLOAT_BUF: u32 = 3;
const CONST: u32 = 4;

/// A node that is not a gate: set with [`BitBody::set_state`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// A buffer of the local literal.
    Buf(u32),
    /// Disconnected and waiting; `buf` says whether it was a buffer.
    Float {
        /// Whether the node was a buffer.
        buf: bool,
    },
    /// Deleted.
    Dead,
}

/// What a local node is, as a session reads it. Operands are local literals, the lower node
/// first.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum View {
    /// The constant 0.
    Const,
    /// A node in a state that is not a gate.
    State(State),
    /// An input, a register, a clock gate, a cell or an instance output: it has no operands in
    /// the network.
    Leaf,
    /// An AND.
    And([u32; 2]),
    /// An XOR over uncomplemented operands.
    Xor([u32; 2]),
}

#[inline]
fn encode(s: State) -> [u32; 2] {
    match s {
        State::Buf(l) => [BUF, l],
        State::Float { buf: false } => [NOGATE, FLOAT],
        State::Float { buf: true } => [NOGATE, FLOAT_BUF],
        State::Dead => [NOGATE, DEAD],
    }
}

/// The view of an entry whose first word is a sentinel. Inputs are the common case here (every
/// leaf a walk reaches), so it is inlined.
#[inline]
fn decode_special(a: u32, b: u32) -> View {
    if a == BUF {
        return View::State(State::Buf(b));
    }
    match b {
        DEAD => View::State(State::Dead),
        FLOAT => View::State(State::Float { buf: false }),
        FLOAT_BUF => View::State(State::Float { buf: true }),
        CONST => View::Const,
        _ => View::Leaf,
    }
}

/// A state a commit cannot leave behind.
#[inline]
fn is_open_state(e: [u32; 2]) -> bool {
    e[0] == BUF || (e[0] == NOGATE && (e[1] == FLOAT || e[1] == FLOAT_BUF))
}

/// A node that no row can read: a buffer, a floating or a dead node.
#[inline]
fn is_gone(e: [u32; 2]) -> bool {
    is_open_state(e) || (e[0] == NOGATE && e[1] == DEAD)
}

/// The part boundaries that cut `len` elements in blocks of `block`: `len.div_ceil(block) + 1`
/// entries, the last one `len`.
fn block_bounds(len: usize, block: usize) -> Vec<usize> {
    (0..=len.div_ceil(block))
        .map(|b| (b * block).min(len))
        .collect()
}

/// The lists of the parts joined in part order: the offsets are prefix sums of the lengths and
/// every part is copied to its place by one task. `T::default()` is the all-zero word for the
/// integer types used here, so the output is allocated zeroed (no pass over it) and first
/// written by the tasks. Memory: the parts and the joined list.
fn join<P: Par, T: Copy + Default + Send + Sync>(par: &P, parts: &[Vec<T>]) -> Vec<T> {
    join_with(par, parts, T::default())
}

/// [`join`] for a type with no default: `fill` is the value the output starts with (one
/// sequential pass over it, 16 bytes per slot, before the tasks overwrite it).
fn join_with<P: Par, T: Copy + Send + Sync>(par: &P, parts: &[Vec<T>], fill: T) -> Vec<T> {
    let mut bounds = Vec::with_capacity(parts.len() + 1);
    bounds.push(0);
    for p in parts {
        bounds.push(bounds[bounds.len() - 1] + p.len());
    }
    let mut out = vec![fill; bounds[bounds.len() - 1]];
    par.parts_mut(&mut out, &bounds, |k, dst| dst.copy_from_slice(&parts[k]));
    out
}

/// Where the id of a row is found among the local ids. It lives only during the open.
#[derive(Clone, Debug)]
enum G2l {
    /// `v[row - base]`, [`G2l::NONE`] for a row of another module. The rows of the module are
    /// ascending and close together.
    Dense { base: u32, v: Vec<u32> },
    /// Pairs (row, local) in buckets by range of rows: bucket `t` holds the rows `r` with
    /// `split[t - 1] <= r < split[t]`, sorted.
    Sorted {
        split: Vec<u32>,
        buckets: Vec<Vec<(u32, u32)>>,
    },
}

impl G2l {
    /// No local id is 0 in the map (local 0 is the constant, which is not in it), so a zeroed
    /// table is empty and needs no pass to make.
    const NONE: u32 = 0;

    /// The map of `glob` (`glob[0] == 0` is not in it), made in parallel with the same content at
    /// any thread count. Dense: the table is cut in blocks of rows, and the task of a block
    /// writes the entries of the rows in it, found by two binary searches (the rows are
    /// ascending), so every entry has one writer. Sorted: a bucket sort by range of rows, with
    /// the cuts taken from an evenly spaced sample of `glob`, a function of `glob` only. Memory:
    /// Dense one `u32` for each row in the span (at most `4 n + 1024`); Sorted two copies of the
    /// pairs (8 bytes each) while the buckets are cut.
    fn build<P: Par>(par: &P, glob: &[u32]) -> G2l {
        let n = glob.len();
        let blocks = n.div_ceil(BLOCK);
        let sorted = par
            .map(blocks, |b| {
                (((b * BLOCK).max(2))..((b + 1) * BLOCK).min(n)).all(|l| glob[l - 1] < glob[l])
            })
            .into_iter()
            .all(|x| x);
        if n >= 2 && sorted {
            let lo = glob[1];
            let hi = glob[n - 1];
            let span = (hi as usize + 1).saturating_sub(lo as usize);
            if span <= 4 * n + 1024 {
                let mut v = vec![0u32; span];
                let bounds = block_bounds(span, BLOCK);
                par.parts_mut(&mut v, &bounds, |k, part| {
                    let r0 = lo as usize + bounds[k];
                    let r1 = r0 + part.len();
                    let a = 1 + glob[1..].partition_point(|&g| (g as usize) < r0);
                    let b = 1 + glob[1..].partition_point(|&g| (g as usize) < r1);
                    for l in a..b {
                        part[glob[l] as usize - r0] = l as u32;
                    }
                });
                return G2l::Dense { base: lo, v };
            }
        }
        // the cuts: evenly spaced entries of a sample, sorted
        let m = n.saturating_sub(1);
        let k = m.div_ceil(BLOCK).max(1);
        let samples = (k * 16).min(m);
        let mut sample: Vec<u32> = (0..samples).map(|i| glob[1 + i * m / samples]).collect();
        sample.sort_unstable();
        let mut split: Vec<u32> = (1..k).map(|j| sample[j * samples / k]).collect();
        split.dedup();
        let nb = split.len() + 1;
        let cut: Vec<Vec<Vec<(u32, u32)>>> = par.map(blocks, |b| {
            let mut by = vec![Vec::new(); nb];
            for l in (b * BLOCK).max(1)..((b + 1) * BLOCK).min(n) {
                let g = glob[l];
                by[split.partition_point(|&s| s <= g)].push((g, l as u32));
            }
            by
        });
        let buckets = par.map(nb, |t| {
            let mut v: Vec<(u32, u32)> = Vec::with_capacity(cut.iter().map(|c| c[t].len()).sum());
            for c in &cut {
                v.extend_from_slice(&c[t]);
            }
            v.sort_unstable();
            v
        });
        G2l::Sorted { split, buckets }
    }

    #[inline]
    fn get(&self, g: u32) -> u32 {
        match self {
            G2l::Dense { base, v } => v
                .get(g.wrapping_sub(*base) as usize)
                .copied()
                .unwrap_or(G2l::NONE),
            G2l::Sorted { split, buckets } => {
                let p = &buckets[split.partition_point(|&s| s <= g)];
                p.binary_search_by_key(&g, |e| e.0)
                    .map_or(G2l::NONE, |i| p[i].1)
            }
        }
    }
}

/// The local literal of a row literal, or none for a row that is not in the session.
#[inline]
fn to_local(g2l: &G2l, raw: u32) -> Option<u32> {
    let g = raw >> 1;
    if g == 0 {
        return Some(raw);
    }
    let l = g2l.get(g);
    (l != G2l::NONE).then_some(l << 1 | (raw & 1))
}

/// The region tags of the gates: no array while no gate has a region.
#[derive(Clone, Debug)]
enum Tags {
    Flag,
    Dense(Vec<u32>),
}

impl Tags {
    #[inline]
    fn get(&self, l: u32) -> u32 {
        match self {
            Tags::Flag => 0,
            Tags::Dense(v) => v[l as usize],
        }
    }

    /// Records the tag of the node that is about to be pushed after `len` others.
    fn push(&mut self, len: usize, tag: u32) {
        match self {
            Tags::Flag if tag == 0 => {}
            Tags::Flag => {
                let mut v = vec![0; len];
                v.push(tag);
                *self = Tags::Dense(v);
            }
            Tags::Dense(v) => v.push(tag),
        }
    }

    fn bytes(&self) -> Bytes {
        match self {
            Tags::Flag => Bytes::default(),
            Tags::Dense(v) => Bytes::of_vec(v),
        }
    }
}

/// The identity of a gate made in the session is [`MADE`] and its number: the `k`-th gate made
/// is `MADE | k`. A row that was live at open is its row id (below `MAX_NODES`, so below
/// [`MADE`]). A made gate has no row until the commit gives it one.
const MADE: u32 = 1 << 31;

/// Which row or made gate each local id is.
///
/// Before any renumbering the open rows are a few stretches of contiguous rows (a body built in
/// one go is one), so the map is the runs (local start, row start); the gates made in the session
/// follow the open ids and are `MADE | (local - n_open)`, which needs no storage. A renumbering
/// ([`BitBody::permute`]) writes the map out as one `u32` for each local id.
#[derive(Clone, Debug)]
enum Ident {
    Runs { runs: Vec<(u32, u32)>, n_open: u32 },
    Dense(Vec<u32>),
}

impl Ident {
    /// The identity of local id `l`.
    #[inline]
    fn get(&self, l: u32) -> u32 {
        match self {
            Ident::Runs { runs, n_open } => {
                if l >= *n_open {
                    return MADE | (l - n_open);
                }
                let (lo, row) = runs[runs.partition_point(|r| r.0 <= l) - 1];
                row + (l - lo)
            }
            Ident::Dense(v) => v[l as usize],
        }
    }

    /// The identity of every local id below `len`.
    fn to_dense(&self, len: usize) -> Vec<u32> {
        match self {
            Ident::Dense(v) => v.clone(),
            Ident::Runs { .. } => (0..len as u32).map(|l| self.get(l)).collect(),
        }
    }

    /// The map of the open: runs when they are fewer than half the ids, else one entry for each id.
    /// The breaks are found in blocks, in parallel, and joined in block order.
    fn of_open<P: Par>(par: &P, glob: Vec<u32>) -> Ident {
        let n = glob.len();
        let breaks: Vec<Vec<u32>> = par.map(n.div_ceil(BLOCK), |b| {
            let mut v = Vec::new();
            for l in b * BLOCK..((b + 1) * BLOCK).min(n) {
                if l == 0 || glob[l] != glob[l - 1].wrapping_add(1) {
                    v.push(l as u32);
                }
            }
            v
        });
        let count: usize = breaks.iter().map(Vec::len).sum();
        if count * 2 > n {
            return Ident::Dense(glob);
        }
        let runs = breaks
            .into_iter()
            .flatten()
            .map(|l| (l, glob[l as usize]))
            .collect();
        Ident::Runs {
            runs,
            n_open: n as u32,
        }
    }

    fn bytes(&self) -> Bytes {
        match self {
            Ident::Runs { runs, .. } => Bytes::of_vec(runs),
            Ident::Dense(v) => Bytes::of_vec(v),
        }
    }

    /// Records the gate pushed after `len` others.
    #[inline]
    fn push_made(&mut self, k: u32) {
        if let Ident::Dense(v) = self {
            v.push(MADE | k);
        }
    }
}

/// One replacement of the journal, on identities: `old` was replaced by `new`, complemented when
/// `compl`.
#[derive(Copy, Clone, Debug)]
struct Repl {
    old: u32,
    new: u32,
    compl: bool,
}

/// What an open found besides the session.
#[derive(Clone, Debug, Default)]
pub struct Opened {
    /// The gates that have the same key as an earlier gate, as (local id, local id of the
    /// earlier gate that holds the key), in id order. They are not in the table; merge them with
    /// the replace of the network.
    pub duplicates: Vec<(u32, u32)>,
    /// The gates whose operands are the same node (`x & x`, `x & x` with both complemented,
    /// `x ^ x`), as (local id, local literal that it is equal to), in id order. An XOR is the
    /// constant 0 (the session value of `x ^ x`; a raw parity of the row is in the complement
    /// of its readers, see the module doc). They are not in the table; replace them with that
    /// literal.
    pub ties: Vec<(u32, u32)>,
}

/// What a commit wrote.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Committed {
    /// Rows that were live when the session opened and are dead now.
    pub killed: u32,
    /// Rows made in the session: the gates made that are alive.
    pub made: u32,
    /// Gates made in the session and dead at commit (replaced and deleted, or dropped by a
    /// renumbering): they get no row.
    pub discarded: u32,
    /// Roles of arithmetic regions that moved to the replacement of their node.
    pub moved: u32,
    /// Roles of arithmetic regions that a replacement carried to a gate that did not survive:
    /// the role is dropped.
    pub roles_dropped: u32,
}

/// A session on the rows of one module. `B` is the handle on the IR: `&mut BitIr` for a pass,
/// `Box<BitIr>` for a session that owns its value.
#[derive(Clone, Debug)]
pub struct BitBody<B> {
    ir: B,
    module: BModuleId,
    /// Operands, kind and state of every local id (see the module doc).
    ops: Vec<[u32; 2]>,
    /// Local id to row or made gate ([`Ident`]); local 0 is row 0.
    ident: Ident,
    /// The number of rows of the IR at open: the rows made in the session go after them.
    base: u32,
    /// The most rows the IR holds, as at open.
    limit: u32,
    tags: Tags,
    /// The number of gates made.
    n_made: u32,
    /// (number of a gate made, origin) for the ones with an origin, ascending.
    origins: Vec<(u32, u32)>,
    /// The kind (XOR) of a gate made that was put in a state that is not a gate, so it can be a
    /// gate again.
    made_kind: BTreeMap<u32, bool>,
    /// The local ids that are leaves (no operands), ascending.
    leaves: Vec<u32>,
    fan: Vec<FanList>,
    /// The places of the IR that the slots are, in slot order.
    slot_ir: Vec<Slot>,
    /// The driver of every slot as a local literal: the places of the IR, then the scratch slots
    /// that are dropped at commit.
    drv: Vec<u32>,
    /// Per slot: the number of local ids when it was made (the numbering of the outputs of the
    /// AIG of ABC).
    out_at: Vec<u32>,
    /// The slots of the IR that were set.
    slot_dirty: Vec<u32>,
    /// The local ids whose operands were set.
    touched: Vec<u32>,
    /// The local ids that were put in the dead state.
    died: Vec<u32>,
    /// The local ids that were put in the buffer or floating state.
    special: Vec<u32>,
    /// The rows with equal operands (local id, xor), ascending, from the open.
    ties: Vec<(u32, bool)>,
    /// The role references: every role entry of the module is one reference on the local node
    /// that holds it now, as (local id, count) sorted by id. Edit-sized: a replacement moves
    /// the count of the old node to the node of its replacement.
    pins: BTreeMap<u32, u32>,
    table: HashTable,
    /// The identities that no local id names any more (dropped by a renumbering): a row dies at
    /// commit, a gate made in the session gets no row.
    dropped: Vec<u32>,
    /// The journal of the replacements on identities, in order.
    replaced: Vec<Repl>,
    /// After a renumbering: the local id of each gate made, `u32::MAX` for one that was dropped.
    /// Empty before it (the gate made `k` is local `n_open + k`).
    made_at: Vec<u32>,
    edits: u64,
    permuted: bool,
    /// A gate was made past the node limit: the commit gives `BIT0002`.
    full: bool,
}

/// The form of the identity map, for the tests.
#[cfg(test)]
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum IdentKind {
    /// This many runs.
    Runs(usize),
    /// One entry for each local id.
    Dense,
}

/// What an open made (see [`BitBody::open_state`]).
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenState {
    pub(crate) glob: Vec<u32>,
    pub(crate) ops: Vec<[u32; 2]>,
    pub(crate) tags: Vec<u32>,
    pub(crate) leaves: Vec<u32>,
    pub(crate) slots: Vec<Slot>,
    pub(crate) drv: Vec<u32>,
    pub(crate) out_at: Vec<u32>,
    pub(crate) readers: Vec<Vec<u32>>,
    pub(crate) ties: Vec<(u32, bool)>,
}

/// The bytes of the structures of a session, each with its slack (see [`BitBody::footprint`]).
#[derive(Copy, Clone, Debug, Default)]
pub struct BodyBytes {
    /// Operands, kind and state of every local id.
    pub ops: Bytes,
    /// Local id to row id.
    pub glob: Bytes,
    /// The region tags (nothing while no gate has one).
    pub tags: Bytes,
    /// The leaf list.
    pub leaves: Bytes,
    /// The reader lists as structs (inline entries).
    pub fan_lists: Bytes,
    /// The heap vectors of the reader lists with more than three entries.
    pub fan_heap: Bytes,
    /// The slots: places, drivers and the slot numbering.
    pub slots: Bytes,
    /// The table of the gates.
    pub table: Bytes,
    /// The lists of what the session changed and the rows it made.
    pub edits: Bytes,
    /// The journal: dropped rows and replacements.
    pub journal: Bytes,
}

impl BodyBytes {
    /// The parts by name, in a fixed order.
    #[must_use]
    pub fn parts(&self) -> [(&'static str, Bytes); 10] {
        [
            ("ops", self.ops),
            ("glob", self.glob),
            ("tags", self.tags),
            ("leaves", self.leaves),
            ("fan_lists", self.fan_lists),
            ("fan_heap", self.fan_heap),
            ("slots", self.slots),
            ("table", self.table),
            ("edits", self.edits),
            ("journal", self.journal),
        ]
    }
}

/// Rows per block of the parallel open.
const BLOCK: usize = 16_384;

/// What one block of rows gives the open.
#[derive(Default)]
struct Part {
    any_tag: bool,
    leaves: Vec<u32>,
    seqs: Vec<u32>,
    /// The XOR rows with an odd number of complements, ascending.
    raw_odd: Vec<u32>,
    ties: Vec<(u32, bool)>,
}

/// The lists of readers from the operands and the drivers: the gates in local id order, each
/// pushed to its lower then its higher operand, then the slots in slot order. This is the order
/// in which a network made gate by gate and output by output has them. Bucket sort by range of
/// target nodes: every block of gates cuts its entries by range, and every range then takes the
/// entries of the blocks in block order, so the lists are the same at any thread count.
fn build_readers<P: Par>(par: &P, ops: &[[u32; 2]], drv: &[u32]) -> Vec<FanList> {
    let n = ops.len();
    let range = BLOCK.max(n.div_ceil(64));
    let ranges = n.div_ceil(range).max(1);
    let gate_blocks = n.div_ceil(BLOCK);
    let slot_blocks = drv.len().div_ceil(BLOCK);
    let parts: Vec<Vec<Vec<(u32, u32)>>> = par.map(gate_blocks + slot_blocks, |b| {
        let mut by: Vec<Vec<(u32, u32)>> = vec![Vec::new(); ranges];
        if b < gate_blocks {
            for l in (b * BLOCK).max(1)..((b + 1) * BLOCK).min(n) {
                let [a, c] = ops[l];
                if a >= NOGATE {
                    continue;
                }
                let (lo, hi) = (a.min(c) >> 1, a.max(c) >> 1);
                by[lo as usize / range].push((lo, pack_gate(l as u32)));
                by[hi as usize / range].push((hi, pack_gate(l as u32)));
            }
        } else {
            let s0 = (b - gate_blocks) * BLOCK;
            for s in s0..(s0 + BLOCK).min(drv.len()) {
                let t = drv[s] >> 1;
                by[t as usize / range].push((t, pack_slot(s as u32)));
            }
        }
        by
    });
    let lists: Vec<Vec<FanList>> = par.map(ranges, |t| {
        let (t0, t1) = (t * range, ((t + 1) * range).min(n));
        let mut v = vec![FanList::default(); t1.saturating_sub(t0)];
        for p in &parts {
            for &(target, packed) in &p[t] {
                v[target as usize - t0].push(packed);
            }
        }
        v
    });
    let mut fan = Vec::with_capacity(n);
    for v in lists {
        fan.extend(v);
    }
    fan
}

/// A row made in the session: operands, kind, region tag and origin.
type NewRow = ([u32; 2], NodeKind, u32, u32);

/// The row of every local node of a module, copied in blocks (`glob[0]` is the constant).
fn open_glob<P: Par>(par: &P, ir: &BitIr, m: BModuleId, n: usize) -> Vec<u32> {
    let mut glob = vec![0u32; n];
    let rows = &ir.rows_of(m).nodes;
    par.parts_mut(&mut glob[1..], &block_bounds(n - 1, BLOCK), |b, dst| {
        dst.copy_from_slice(&rows[b * BLOCK..b * BLOCK + dst.len()]);
    });
    glob
}

/// The entry of `ops` of every local node, and the lists of leaves, odd rows and ties, per block.
/// The error is the row of an operand that is a node of another module.
fn open_scan<P: Par>(
    par: &P,
    r: &BitIr,
    glob: &[u32],
    g2l: &G2l,
    ops: &mut [[u32; 2]],
) -> Result<Vec<Part>, u32> {
    let n = ops.len();
    let parts: Vec<Result<Part, u32>> = par.parts_mut(ops, &block_bounds(n, BLOCK), |b, chunk| {
        let lo = b * BLOCK;
        let mut p = Part::default();
        for (i, out) in chunk.iter_mut().enumerate() {
            let l = lo + i;
            if l == 0 {
                *out = [NOGATE, CONST];
                continue;
            }
            let g = glob[l];
            if !*r.nodes.alive.get(g) {
                *out = [NOGATE, DEAD];
                continue;
            }
            let kind = *r.nodes.kind.get(g);
            if !matches!(kind, NodeKind::And | NodeKind::Xor) {
                p.leaves.push(l as u32);
                if kind.is_seq() {
                    p.seqs.push(l as u32);
                }
                *out = [NOGATE, LEAF];
                continue;
            }
            let f = *r.nodes.fanin.get(g);
            let a = to_local(g2l, f[0]).ok_or(f[0] >> 1)?;
            let c = to_local(g2l, f[1]).ok_or(f[1] >> 1)?;
            p.any_tag |= tag_of(*r.nodes.dp_region.get(g)) != 0;
            if kind == NodeKind::And {
                let (a, c) = if a <= c { (a, c) } else { (c, a) };
                if a == c {
                    p.ties.push((l as u32, false));
                }
                *out = [a, c];
            } else {
                if (a ^ c) & 1 == 1 {
                    p.raw_odd.push(l as u32);
                }
                let (a, c) = (a & !1, c & !1);
                let (a, c) = if a <= c { (a, c) } else { (c, a) };
                if a == c {
                    p.ties.push((l as u32, true));
                }
                *out = [c, a];
            }
        }
        Ok(p)
    });
    parts.into_iter().collect()
}

/// The slots of the module and their drivers as local literals. The sequential nodes the scan
/// found are taken out of the parts. The error is the row of a driver of another module.
fn open_slots<P: Par>(
    par: &P,
    r: &BitIr,
    m: BModuleId,
    parts: &mut [Part],
    glob: &[u32],
    g2l: &G2l,
) -> Result<(Vec<Slot>, Vec<u32>), u32> {
    let seq_rows = join(
        par,
        &parts
            .iter_mut()
            .map(|p| std::mem::take(&mut p.seqs))
            .collect::<Vec<_>>(),
    );
    let slot_ir = find_slots(par, r, m, &seq_rows, glob);
    let mut drv = vec![0u32; slot_ir.len()];
    let drv_parts: Vec<Result<(), u32>> =
        par.parts_mut(&mut drv, &block_bounds(slot_ir.len(), BLOCK), |b, dst| {
            for (i, d) in dst.iter_mut().enumerate() {
                let raw = r.read(slot_ir[b * BLOCK + i]);
                *d = to_local(g2l, raw).ok_or(raw >> 1)?;
            }
            Ok(())
        });
    drv_parts.into_iter().collect::<Result<(), u32>>()?;
    Ok((slot_ir, drv))
}

/// The tag of every gate, in a second pass over the blocks (only when a region exists).
fn open_tags<P: Par>(par: &P, r: &BitIr, ops: &[[u32; 2]], glob: &[u32]) -> Vec<u32> {
    let n = ops.len();
    let mut tag_all = vec![0u32; n];
    par.parts_mut(&mut tag_all, &block_bounds(n, BLOCK), |b, dst| {
        for (i, t) in dst.iter_mut().enumerate() {
            let l = b * BLOCK + i;
            if ops[l][0] < NOGATE {
                *t = tag_of(*r.nodes.dp_region.get(glob[l]));
            }
        }
    });
    tag_all
}

/// Faults of the open for the unit tests: each turns off one rule of the normal form of odd XORs.
#[derive(Copy, Clone, Debug, Default)]
pub(crate) struct OpenFaults {
    /// An AND pair that names one odd XOR twice is not sorted again.
    pub(crate) no_resort: bool,
    /// The parity of an XOR is its own raw parity only, not that of its operands.
    pub(crate) odd_no_propagate: bool,
}

/// What the normal form of the odd XORs changed.
#[derive(Default)]
struct Canon {
    /// The odd XORs, ascending.
    odd: Vec<u32>,
    /// The rows that the commit writes: the XOR rows with a raw parity and the ANDs that were
    /// complemented.
    rows: Vec<u32>,
    /// The slots whose driver was complemented.
    slots: Vec<u32>,
}

/// Two bits for each local id: known, and odd.
struct Parity(Vec<std::sync::atomic::AtomicU32>);

impl Parity {
    fn new(n: usize) -> Parity {
        Parity(
            std::iter::repeat_with(|| std::sync::atomic::AtomicU32::new(0))
                .take(n.div_ceil(16))
                .collect(),
        )
    }

    /// The parity of `l` when it is known.
    fn get(&self, l: u32) -> Option<bool> {
        let w = self.0[(l >> 4) as usize].load(std::sync::atomic::Ordering::Relaxed)
            >> ((l & 15) * 2)
            & 3;
        (w & 1 == 1).then_some(w & 2 != 0)
    }

    /// Both bits in one step; two threads that compute the same node write the same bits.
    fn set(&self, l: u32, odd: bool) {
        let bits = (1 | u32::from(odd) << 1) << ((l & 15) * 2);
        self.0[(l >> 4) as usize].fetch_or(bits, std::sync::atomic::Ordering::Relaxed);
    }

    fn odd(&self, l: u32) -> bool {
        self.get(l) == Some(true)
    }
}

/// The normal form of the odd XORs (see the module doc), for a module with an XOR row of a raw
/// parity. A parallel memoised walk gives `odd(X)` for every XOR, then a parallel pass over the
/// blocks of `ops` and of the slot drivers complements what names an odd XOR.
///
/// Cost: O(n) to find the XORs, and for the walk O(#XOR) in total on one thread and at worst
/// threads times #XOR (two threads can walk the same path before either records it; the result
/// is the same). Memory: 2 bits for each id (n/4 bytes) and, for each running thread, a stack of
/// at most the longest path of XORs. Serial: the lists of tasks and the joins of the lists (the
/// odd XORs and what changed).
///
/// # Errors
/// `BIT0101` for XOR rows that read each other in a loop.
fn canonical_xors<P: Par>(
    par: &P,
    glob: &[u32],
    ops: &mut [[u32; 2]],
    drv: &mut [u32],
    ties: &[(u32, bool)],
    raw_odd: &[u32],
    faults: OpenFaults,
) -> Result<Canon, Diagnostic> {
    let n = ops.len();
    let (state, odd) = parity_walk(par, glob, ops, ties, raw_odd, faults)?;
    // the operands and drivers that name an odd XOR
    let row_parts: Vec<Vec<u32>> = par.parts_mut(ops, &block_bounds(n, BLOCK), |b, chunk| {
        let mut changed = Vec::new();
        for (i, e) in chunk.iter_mut().enumerate() {
            let l = (b * BLOCK + i) as u32;
            let [x, y] = *e;
            if x >= NOGATE || x > y || (x == y && is_tie_xor(ties, l)) {
                continue;
            }
            let (fx, fy) = (u32::from(state.odd(x >> 1)), u32::from(state.odd(y >> 1)));
            if fx | fy == 0 {
                continue;
            }
            let (x, y) = (x ^ fx, y ^ fy);
            // `x & !x` swaps its operands when complemented
            *e = if x <= y || faults.no_resort {
                [x, y]
            } else {
                [y, x]
            };
            changed.push(l);
        }
        changed
    });
    let slot_parts: Vec<Vec<u32>> =
        par.parts_mut(drv, &block_bounds(drv.len(), BLOCK), |b, chunk| {
            let mut changed = Vec::new();
            for (i, d) in chunk.iter_mut().enumerate() {
                if state.odd(*d >> 1) {
                    *d ^= 1;
                    changed.push((b * BLOCK + i) as u32);
                }
            }
            changed
        });
    let mut rows = join(par, &row_parts);
    rows.extend_from_slice(raw_odd);
    Ok(Canon {
        odd,
        rows,
        slots: join(par, &slot_parts),
    })
}

/// Whether the row `l` with equal operands is an XOR.
fn is_tie_xor(ties: &[(u32, bool)], l: u32) -> bool {
    ties.binary_search_by_key(&l, |t| t.0)
        .is_ok_and(|i| ties[i].1)
}

/// The parity of every XOR (the memo, and the odd ones ascending): the walk of
/// [`canonical_xors`]. Reads `ops` only.
fn parity_walk<P: Par>(
    par: &P,
    glob: &[u32],
    ops: &[[u32; 2]],
    ties: &[(u32, bool)],
    raw_odd: &[u32],
    faults: OpenFaults,
) -> Result<(Parity, Vec<u32>), Diagnostic> {
    let n = ops.len();
    let is_xor = |l: u32| {
        let [a, b] = ops[l as usize];
        a < NOGATE && (a > b || (a == b && is_tie_xor(ties, l)))
    };
    let blocks = n.div_ceil(BLOCK);
    let n_xor: usize = par
        .map(blocks, |b| {
            (b * BLOCK..((b + 1) * BLOCK).min(n))
                .filter(|&l| is_xor(l as u32))
                .count()
        })
        .into_iter()
        .sum();
    let state = Parity::new(n);
    let walked: Vec<Result<Vec<u32>, u32>> = par.map(blocks, |b| {
        let mut odd = Vec::new();
        let mut stack: Vec<u32> = Vec::new();
        for l in (b * BLOCK..((b + 1) * BLOCK).min(n)).map(|l| l as u32) {
            if !is_xor(l) {
                continue;
            }
            stack.push(l);
            while let Some(&t) = stack.last() {
                if state.get(t).is_some() {
                    stack.pop();
                    continue;
                }
                let [x, y] = ops[t as usize];
                let (u, v) = (x >> 1, y >> 1);
                let mut value = raw_odd.binary_search(&t).is_ok();
                let mut pending = None;
                if u != v && !faults.odd_no_propagate {
                    for o in [u, v] {
                        if !is_xor(o) {
                            continue;
                        }
                        if let Some(odd) = state.get(o) {
                            value ^= odd;
                        } else {
                            pending = Some(o);
                            break;
                        }
                    }
                }
                if let Some(o) = pending {
                    // a path of distinct XORs is at most all of them: longer is a loop
                    if stack.len() >= n_xor {
                        return Err(o);
                    }
                    stack.push(o);
                } else {
                    state.set(t, value);
                    stack.pop();
                }
            }
            if state.odd(l) {
                odd.push(l);
            }
        }
        Ok(odd)
    });
    let mut lists = Vec::with_capacity(walked.len());
    for w in walked {
        lists.push(w.map_err(|l| {
            bit0101(format!(
                "the XOR rows loop through row {}",
                glob[l as usize]
            ))
        })?);
    }
    Ok((state, join(par, &lists)))
}

impl<B: BorrowMut<BitIr>> BitBody<B> {
    /// Opens a session on every row of module `m`.
    ///
    /// # Errors
    /// `DB0001` or `DB0002` for a dead or missing module, `BIT0101` for an operand or a driver
    /// that is a node of another module.
    pub fn open<P: Par>(ir: B, m: BModuleId, par: &P) -> Result<(BitBody<B>, Opened), Diagnostic> {
        Self::open_with(ir, m, par, OpenFaults::default())
    }

    /// [`BitBody::open`] with the faults of the tests.
    pub(crate) fn open_with<P: Par>(
        ir: B,
        m: BModuleId,
        par: &P,
        faults: OpenFaults,
    ) -> Result<(BitBody<B>, Opened), Diagnostic> {
        ir.borrow().check_module(m)?;
        let n = ir.borrow().rows_of(m).nodes.len() + 1;
        let glob = open_glob(par, ir.borrow(), m, n);
        let g2l = G2l::build(par, &glob);
        let mut ops: Vec<[u32; 2]> = vec![[0, 0]; n];
        let (parts, slot_ir, mut drv, pins) = {
            let r: &BitIr = ir.borrow();
            let mut ok = open_scan(par, r, &glob, &g2l, &mut ops).map_err(foreign)?;
            let (slot_ir, drv) = open_slots(par, r, m, &mut ok, &glob, &g2l).map_err(foreign)?;
            (ok, slot_ir, drv, role_pins(r, m, &g2l))
        };
        drop(g2l);
        let any_tag = parts.iter().any(|p| p.any_tag);
        let (mut lv, mut fl, mut ti) = (Vec::new(), Vec::new(), Vec::new());
        for p in parts {
            lv.push(p.leaves);
            fl.push(p.raw_odd);
            ti.push(p.ties);
        }
        let leaves = join(par, &lv);
        let raw_odd = join(par, &fl);
        let ties = join(par, &ti);
        let canon = if raw_odd.is_empty() {
            Canon::default()
        } else {
            canonical_xors(par, &glob, &mut ops, &mut drv, &ties, &raw_odd, faults)?
        };
        let tags = if any_tag {
            Tags::Dense(open_tags(par, ir.borrow(), &ops, &glob))
        } else {
            Tags::Flag
        };
        let (table, dups) = {
            let (ops, tags) = (&ops, &tags);
            HashTable::build(par, n.saturating_sub(1), |i| {
                let l = i + 1;
                let key = gate_key(ops[l], tags.get(l as u32))?;
                Some((key, l as u32))
            })
        };
        let fan = build_readers(par, &ops, &drv);
        let tie_lits: Vec<(u32, u32)> = ties
            .iter()
            // an XOR of equal nodes is the constant 0 in the session
            .map(|&(l, xor)| (l, if xor { 0 } else { ops[l as usize][0] }))
            .collect();
        let base = ir.borrow().nodes.alive.len();
        let limit = ir.borrow().node_limit();
        let mut out_at = vec![0u32; slot_ir.len()];
        let at = u32::try_from(leaves.len() + 1).unwrap_or(u32::MAX);
        par.parts_mut(
            &mut out_at,
            &block_bounds(slot_ir.len(), BLOCK),
            |_, dst| {
                dst.fill(at);
            },
        );
        let ident = Ident::of_open(par, glob);
        let mut body = BitBody {
            ir,
            module: m,
            ops,
            ident,
            base,
            limit,
            tags,
            n_made: 0,
            origins: Vec::new(),
            made_kind: BTreeMap::new(),
            leaves,
            fan,
            slot_ir,
            drv,
            out_at,
            slot_dirty: canon.slots,
            touched: canon.rows,
            died: Vec::new(),
            special: Vec::new(),
            ties,
            pins,
            table,
            dropped: Vec::new(),
            replaced: Vec::new(),
            made_at: Vec::new(),
            edits: 0,
            permuted: false,
            full: false,
        };
        body.journal_self_flips(&canon.odd);
        // the lists that the joins made have no slack to keep; the room to grow is the reserve
        body.slot_ir.shrink_to_fit();
        body.leaves.shrink_to_fit();
        body.reserve_arrays(n / 16 + 256);
        Ok((
            body,
            Opened {
                duplicates: dups,
                ties: tie_lits,
            },
        ))
    }

    /// The self-flip of every odd XOR that holds a role (its readers were complemented at open;
    /// the journal only moves roles, so a node with none needs no entry). Serial, one lookup in
    /// the role references for each odd XOR.
    fn journal_self_flips(&mut self, odd: &[u32]) {
        for &l in odd {
            if !self.pins.contains_key(&l) {
                continue;
            }
            let id = self.ident.get(l);
            self.replaced.push(Repl {
                old: id,
                new: id,
                compl: true,
            });
        }
    }

    /// Makes room for `extra` more gates in the arrays that grow with every gate made, so a pass
    /// that makes gates does not move them one doubling at a time. The open reserves a share of
    /// the module; a builder that knows its count asks for more. The room is counted as slack by
    /// [`BitBody::footprint`].
    pub fn reserve_gates(&mut self, extra: usize) {
        self.reserve_arrays(extra);
    }

    /// The arrays of [`BitBody::reserve_gates`], exactly (`reserve` would double a vector that
    /// the open made with no slack).
    fn reserve_arrays(&mut self, extra: usize) {
        self.ops.reserve_exact(extra);
        self.fan.reserve_exact(extra);
        if let Tags::Dense(v) = &mut self.tags {
            v.reserve_exact(extra);
        }
        if let Ident::Dense(v) = &mut self.ident {
            v.reserve_exact(extra);
            self.made_at.reserve_exact(extra);
        }
    }

    /// The IR as at open: the session changes its own arrays and writes the IR only at commit.
    #[must_use]
    pub fn ir(&self) -> &BitIr {
        self.ir.borrow()
    }

    /// The IR, to change. The session does not see what is changed through it: for tests.
    #[cfg(test)]
    #[must_use]
    #[allow(dead_code, reason = "a test hook")]
    pub(crate) fn ir_mut(&mut self) -> &mut BitIr {
        self.ir.borrow_mut()
    }

    /// Everything the open made, for the tests that compare opens at several thread counts.
    #[cfg(test)]
    pub(crate) fn open_state(&self) -> OpenState {
        let n = self.ops.len() as u32;
        OpenState {
            glob: self.ident.to_dense(self.ops.len()),
            ops: self.ops.clone(),
            tags: (0..n).map(|l| self.tags.get(l)).collect(),
            leaves: self.leaves.clone(),
            slots: self.slot_ir.clone(),
            drv: self.drv.clone(),
            out_at: self.out_at.clone(),
            readers: (0..n).map(|l| self.fan[l as usize].to_vec()).collect(),
            ties: self.ties.clone(),
        }
    }

    /// The form of the identity map, for the tests.
    #[cfg(test)]
    pub(crate) fn ident_kind(&self) -> IdentKind {
        match &self.ident {
            Ident::Runs { runs, .. } => IdentKind::Runs(runs.len()),
            Ident::Dense(_) => IdentKind::Dense,
        }
    }

    /// The raw entry of `ops` (see the module doc), for the tests of the encoding.
    #[cfg(test)]
    pub(crate) fn raw_ops(&self, l: u32) -> [u32; 2] {
        self.ops[l as usize]
    }

    /// Writes an entry of `ops` and marks the row as edited, for the tests of the checks.
    #[cfg(test)]
    pub(crate) fn set_raw_ops(&mut self, l: u32, e: [u32; 2]) {
        self.ops[l as usize] = e;
        self.touched.push(l);
    }

    /// The bytes of the structures of the session, for the measurements that explain its peak
    /// memory. It reads lengths and capacities and changes nothing; the IR is not counted (see
    /// [`BitIr::column_bytes`]).
    #[must_use]
    pub fn footprint(&self) -> BodyBytes {
        let mut heap = Bytes::default();
        for f in &self.fan {
            heap += f.heap_bytes();
        }
        BodyBytes {
            ops: Bytes::of_vec(&self.ops),
            glob: self.ident.bytes(),
            tags: self.tags.bytes(),
            leaves: Bytes::of_vec(&self.leaves),
            fan_lists: Bytes::of_vec(&self.fan),
            fan_heap: heap,
            slots: Bytes::of_vec(&self.slot_ir)
                + Bytes::of_vec(&self.drv)
                + Bytes::of_vec(&self.out_at),
            table: self.table.bytes(),
            edits: Bytes::of_vec(&self.slot_dirty)
                + Bytes::of_vec(&self.touched)
                + Bytes::of_vec(&self.died)
                + Bytes::of_vec(&self.special)
                + Bytes::of_vec(&self.ties)
                + Bytes {
                    used: self.pins.len() as u64 * 8,
                    cap: self.pins.len() as u64 * 8,
                }
                + Bytes::of_vec(&self.origins),
            journal: Bytes::of_vec(&self.dropped) + Bytes::of_vec(&self.replaced),
        }
    }

    /// The module.
    #[must_use]
    pub fn module(&self) -> BModuleId {
        self.module
    }

    /// The number of local ids, the constant, dead rows and the gates made in the session
    /// included.
    #[must_use]
    pub fn id_bound(&self) -> u32 {
        u32::try_from(self.ops.len()).unwrap_or(u32::MAX)
    }

    /// The row of a local node, none for a gate made in the session (it gets its row at commit).
    #[must_use]
    pub fn row_of(&self, l: u32) -> Option<u32> {
        let g = self.ident.get(l);
        (g & MADE == 0).then_some(g)
    }

    /// The leaves (cut points: inputs, registers, cell and instance outputs), ascending.
    #[must_use]
    pub fn leaves(&self) -> &[u32] {
        &self.leaves
    }

    /// The number of replacements and other counted edits of the session.
    #[must_use]
    pub fn edits(&self) -> u64 {
        self.edits
    }

    /// Counts `n` edits.
    pub fn count_edits(&mut self, n: u64) {
        self.edits += n;
    }

    /// Whether a gate was made past the node limit (the commit gives `BIT0002`).
    #[must_use]
    pub fn is_full(&self) -> bool {
        self.full
    }

    fn tie_is_xor(&self, l: u32) -> bool {
        self.ties
            .binary_search_by_key(&l, |e| e.0)
            .is_ok_and(|i| self.ties[i].1)
    }

    /// Whether the row of local node `l` is an XOR, from the IR or from the gates made.
    fn row_is_xor(&self, l: u32) -> bool {
        let g = self.ident.get(l);
        if g & MADE != 0 {
            let [a, b] = self.ops[l as usize];
            if a < NOGATE {
                a > b
            } else {
                self.made_kind.get(&(g & !MADE)).copied().unwrap_or(false)
            }
        } else {
            *self.ir().nodes.kind.get(g) == NodeKind::Xor
        }
    }

    /// What local node `l` is.
    #[inline]
    #[must_use]
    pub fn view(&self, l: u32) -> View {
        let [a, b] = self.ops[l as usize];
        if a >= NOGATE {
            return decode_special(a, b);
        }
        if a < b {
            View::And([a, b])
        } else if a > b {
            View::Xor([b, a])
        } else if self.tie_is_xor(l) {
            View::Xor([a, a])
        } else {
            View::And([a, a])
        }
    }

    /// The operands of local node `l` when it is a gate (an AND or an XOR), as local literals,
    /// the lower first; `None` for any other node. One read of the row, no kind and no tag: the
    /// read of the walks (`fanins`, DFS, levels), the same operands as [`BitBody::view`].
    #[inline]
    #[must_use]
    pub fn fanin_lits(&self, l: u32) -> Option<[u32; 2]> {
        let [a, b] = self.ops[l as usize];
        if a >= NOGATE {
            None
        } else {
            Some([a.min(b), a.max(b)])
        }
    }

    /// The region tag of a node (0 for none).
    #[inline]
    #[must_use]
    pub fn tag(&self, l: u32) -> u32 {
        self.tags.get(l)
    }

    /// The origin of a row.
    #[must_use]
    pub fn origin(&self, l: u32) -> u32 {
        let g = self.ident.get(l);
        if g & MADE != 0 {
            let k = g & !MADE;
            self.origins
                .binary_search_by_key(&k, |e| e.0)
                .map_or(0, |i| self.origins[i].1)
        } else {
            *self.ir().nodes.origin.get(g)
        }
    }

    /// Writes the operands of the gate `l` (local literals, any order). The kind of the row
    /// stays; an XOR takes its operands uncomplemented.
    ///
    /// # Panics
    /// When the operands are equal, or an operand of an XOR is complemented.
    pub fn set_fanins(&mut self, l: u32, f: [u32; 2]) {
        assert_ne!(f[0], f[1], "the operands of a gate are distinct literals");
        let [a, b] = self.ops[l as usize];
        let xor = if a >= NOGATE {
            self.row_is_xor(l)
        } else {
            a > b || (a == b && self.tie_is_xor(l))
        };
        self.ops[l as usize] = if xor {
            assert!(
                (f[0] | f[1]) & 1 == 0,
                "the operands of an XOR are uncomplemented"
            );
            [f[0].max(f[1]), f[0].min(f[1])]
        } else {
            [f[0].min(f[1]), f[0].max(f[1])]
        };
        self.touched.push(l);
    }

    /// Makes a gate over local literals at the next local id. An XOR takes its operands
    /// uncomplemented. Past the node limit it makes nothing, sets the flag [`BitBody::is_full`]
    /// (the commit gives `BIT0002`) and returns 0.
    ///
    /// # Panics
    /// When the operands are equal, or an operand of an XOR is complemented.
    pub fn push_gate(&mut self, xor: bool, f: [u32; 2], tag: u32, origin: u32) -> u32 {
        assert_ne!(f[0], f[1], "the operands of a gate are distinct literals");
        if self.full || self.ops.len() >= self.limit as usize {
            self.full = true;
            return 0;
        }
        let e = if xor {
            assert!(
                (f[0] | f[1]) & 1 == 0,
                "the operands of an XOR are uncomplemented"
            );
            [f[0].max(f[1]), f[0].min(f[1])]
        } else {
            [f[0].min(f[1]), f[0].max(f[1])]
        };
        let l = u32::try_from(self.ops.len()).unwrap_or(u32::MAX);
        let k = self.n_made;
        self.tags.push(self.ops.len(), tag);
        self.ops.push(e);
        self.ident.push_made(k);
        if matches!(self.ident, Ident::Dense(_)) {
            self.made_at.push(l);
        }
        self.n_made += 1;
        if origin != 0 {
            self.origins.push((k, origin));
        }
        self.fan.push(FanList::default());
        l
    }

    /// Puts local node `l` in a state that is not a gate.
    pub fn set_state(&mut self, l: u32, s: State) {
        let [a, b] = self.ops[l as usize];
        if a < NOGATE {
            let g = self.ident.get(l);
            if g & MADE != 0 {
                self.made_kind.insert(g & !MADE, a > b);
            }
        }
        self.ops[l as usize] = encode(s);
        match s {
            State::Dead => self.died.push(l),
            State::Buf(_) | State::Float { .. } => self.special.push(l),
        }
    }

    /// The readers of `l`, packed ([`pack_gate`], [`pack_slot`]), in order.
    #[must_use]
    #[inline]
    pub fn readers(&self, l: u32) -> &[u32] {
        &self.fan[l as usize]
    }

    /// Adds a reader at the end of the list of `of`.
    #[inline]
    pub fn reader_push(&mut self, of: u32, packed: u32) {
        self.fan[of as usize].push(packed);
    }

    /// Removes the first entry `packed` of `of`.
    #[inline]
    pub fn reader_remove(&mut self, of: u32, packed: u32) {
        self.fan[of as usize].remove_first(packed);
    }

    /// The node of the gate with `key` over local literals.
    #[must_use]
    #[inline]
    pub fn table_get(&self, key: &Key) -> Option<u32> {
        self.table.get(key)
    }

    /// Records the node of a key.
    #[inline]
    pub fn table_insert(&mut self, key: Key, l: u32) {
        self.table.insert(key, l);
    }

    /// Forgets a key.
    #[inline]
    pub fn table_remove(&mut self, key: &Key) {
        self.table.remove(key);
    }

    /// The number of slots.
    #[must_use]
    pub fn num_slots(&self) -> u32 {
        u32::try_from(self.drv.len()).unwrap_or(u32::MAX)
    }

    /// The local literal that slot `s` reads.
    #[must_use]
    #[inline]
    pub fn driver(&self, s: u32) -> u32 {
        self.drv[s as usize]
    }

    /// Makes slot `s` read `l`; the reader lists are not touched.
    pub fn set_driver(&mut self, s: u32, l: u32) {
        self.drv[s as usize] = l;
        if (s as usize) < self.slot_ir.len() {
            self.slot_dirty.push(s);
        }
    }

    /// Adds a slot that is not a place of the IR (a scratch output): it reads `l` and is
    /// dropped at commit.
    pub fn push_slot(&mut self, l: u32) -> u32 {
        self.drv.push(l);
        self.out_at
            .push(u32::try_from(self.ops.len()).unwrap_or(u32::MAX));
        u32::try_from(self.drv.len() - 1).unwrap_or(u32::MAX)
    }

    /// The number of ids when slot `s` was made.
    #[must_use]
    pub fn slot_at(&self, s: u32) -> u32 {
        self.out_at[s as usize]
    }

    /// How many slots were made at or before id `id`.
    #[must_use]
    pub fn slots_before(&self, id: u32) -> u32 {
        u32::try_from(self.out_at.partition_point(|&p| p <= id)).unwrap_or(u32::MAX)
    }

    /// The row literal of a local literal, with `made_row` the row of each gate made in the
    /// session (see [`BitBody::commit`]).
    #[inline]
    fn global(&self, l: u32, made_row: &[u32]) -> u32 {
        let g = self.ident.get(l >> 1);
        let row = if g & MADE != 0 {
            made_row[(g & !MADE) as usize]
        } else {
            g
        };
        row << 1 | (l & 1)
    }

    /// Records that `old` is replaced by the local literal `new`, so the roles of the
    /// arithmetic regions follow at commit, and counts one edit. The role references on `old`
    /// move to the node of `new`.
    pub fn note_replace(&mut self, old: u32, new: u32) {
        self.note_replace_pins(old, new, true);
    }

    /// [`BitBody::note_replace`], with the role references left where they are when
    /// `move_pins` is false (a fault for the tests of the invariant).
    #[doc(hidden)]
    pub fn note_replace_pins(&mut self, old: u32, new: u32, move_pins: bool) {
        self.edits += 1;
        if !self.ir().arith.is_empty() {
            self.replaced.push(Repl {
                old: self.ident.get(old),
                new: self.ident.get(new >> 1),
                compl: new & 1 == 1,
            });
        }
        if move_pins {
            self.move_pins(old, new >> 1);
        }
    }

    /// Moves the role references of local node `from` to `to` (nothing when they are the same
    /// node or `from` holds none). O(log P) for P pinned nodes.
    fn move_pins(&mut self, from: u32, to: u32) {
        if from == to {
            return;
        }
        if let Some(count) = self.pins.remove(&from) {
            *self.pins.entry(to).or_insert(0) += count;
        }
    }

    /// Whether local node `l` holds a role reference: a role of an arithmetic region of the
    /// module names it (it was moved here by a replacement, or it named the node at open). A
    /// node that is pinned must not be deleted by the edits of the session.
    #[inline]
    #[must_use]
    pub fn pinned(&self, l: u32) -> bool {
        self.pins.contains_key(&l)
    }

    /// The journal of the replacements as (old, new, complemented) on identities, for the tests.
    #[cfg(test)]
    pub(crate) fn journal(&self) -> Vec<(u32, u32, bool)> {
        self.replaced
            .iter()
            .map(|r| (r.old, r.new, r.compl))
            .collect()
    }

    /// The rows that the commit writes besides the gates made, ascending, for the tests.
    #[cfg(test)]
    pub(crate) fn touched_rows(&self) -> Vec<u32> {
        let mut t = self.touched.clone();
        t.sort_unstable();
        t.dedup();
        t
    }

    /// The role references as (local id, count), ascending, for the tests.
    #[cfg(test)]
    pub(crate) fn pin_list(&self) -> Vec<(u32, u32)> {
        self.pins.iter().map(|(&l, &c)| (l, c)).collect()
    }

    /// Renumbers in place: local `o` becomes `new_of[o]` (`u32::MAX`: the node is dropped and
    /// dies at commit) in a session of `bound` ids. Entries of dropped gates leave the reader
    /// lists, the order of the rest is kept, the table is made again and the leaves are the
    /// leaves of the new ids. Every pair of operands is sorted again by the rules of `ops`.
    /// Slots stay as they are (a driver that read a dropped node reads the constant until it is
    /// set).
    pub fn permute(&mut self, new_of: &[u32], bound: u32) {
        let n = bound as usize;
        let map = |l: u32| -> u32 {
            let nl = new_of[(l >> 1) as usize];
            if nl == u32::MAX { 0 } else { nl << 1 | (l & 1) }
        };
        let old_ident = self.ident.to_dense(self.ops.len());
        let mut made_at = vec![u32::MAX; self.n_made as usize];
        let mut glob = vec![0u32; n];
        let mut ops = vec![[NOGATE, LEAF]; n];
        let mut fan = vec![FanList::default(); n];
        let mut tags = match self.tags {
            Tags::Flag => Tags::Flag,
            Tags::Dense(_) => Tags::Dense(vec![0; n]),
        };
        let mut old_fan = std::mem::take(&mut self.fan);
        for (o, &nw) in new_of.iter().enumerate() {
            if nw == u32::MAX {
                if o != 0 {
                    self.dropped.push(old_ident[o]);
                }
                continue;
            }
            let nw = nw as usize;
            glob[nw] = old_ident[o];
            if old_ident[o] & MADE != 0 {
                made_at[(old_ident[o] & !MADE) as usize] = nw as u32;
            }
            let [a, b] = self.ops[o];
            ops[nw] = if a == BUF {
                [BUF, map(b)]
            } else if a == NOGATE {
                [a, b]
            } else if a < b {
                let (x, y) = (map(a), map(b));
                [x.min(y), x.max(y)]
            } else if a > b {
                let (x, y) = (map(a), map(b));
                [x.max(y), x.min(y)]
            } else {
                let x = map(a);
                [x, x]
            };
            if let Tags::Dense(v) = &mut tags {
                v[nw] = self.tags.get(o as u32);
            }
            let list = std::mem::take(&mut old_fan[o]);
            for &p in &*list {
                if p & 1 == 0 {
                    let g = new_of[(p >> 1) as usize];
                    if g != u32::MAX {
                        fan[nw].push(pack_gate(g));
                    }
                } else {
                    fan[nw].push(p);
                }
            }
        }
        let keep = |v: &mut Vec<u32>| {
            let mut w: Vec<u32> = v
                .iter()
                .map(|&l| new_of[l as usize])
                .filter(|&l| l != u32::MAX)
                .collect();
            w.sort_unstable();
            w.dedup();
            *v = w;
        };
        keep(&mut self.leaves);
        keep(&mut self.touched);
        keep(&mut self.died);
        keep(&mut self.special);
        self.remap_pins(new_of);
        let mut ties: Vec<(u32, bool)> = self
            .ties
            .iter()
            .map(|&(l, x)| (new_of[l as usize], x))
            .filter(|e| e.0 != u32::MAX)
            .collect();
        ties.sort_unstable();
        self.ties = ties;
        for d in &mut self.drv {
            *d = map(*d);
        }
        self.ident = Ident::Dense(glob);
        self.made_at = made_at;
        self.ops = ops;
        self.fan = fan;
        self.tags = tags;
        self.out_at
            .fill(u32::try_from(self.leaves.len() + 1).unwrap_or(u32::MAX));
        self.permuted = true;
        self.rehash();
    }

    /// The role references after a renumbering: a reference on a node that is dropped goes with
    /// it (the commit leaves the role as it was; a role on a dead row is allowed).
    fn remap_pins(&mut self, new_of: &[u32]) {
        self.pins = std::mem::take(&mut self.pins)
            .into_iter()
            .filter_map(|(l, c)| {
                let nl = new_of[l as usize];
                (nl != u32::MAX).then_some((nl, c))
            })
            .collect();
    }

    /// The table from the gates.
    fn rehash(&mut self) {
        let mut t = HashTable::new();
        for l in 1..self.ops.len() as u32 {
            if let Some(key) = gate_key(self.ops[l as usize], self.tags.get(l)) {
                t.insert(key, l);
            }
        }
        self.table = t;
    }

    /// Clears every reader list and builds them again from the gates and the slots.
    ///
    /// # Errors
    /// None today (the operands are local); the result is kept so a caller does not change.
    pub fn rebuild_fanouts(&mut self) -> Result<(), Diagnostic> {
        self.fan = build_readers(&Serial, &self.ops, &self.drv);
        Ok(())
    }

    /// The row operands of local node `l` as the literals of the IR, in literal order. An XOR
    /// row is written in normal form (no complement).
    fn row_lits(&self, l: u32, made_row: &[u32]) -> [u32; 2] {
        let [a, b] = self.ops[l as usize];
        let (ga, gb) = (self.global(a, made_row), self.global(b, made_row));
        if a < b {
            return [ga.min(gb), ga.max(gb)];
        }
        let (x, y) = (ga.min(gb), ga.max(gb));
        [x, y]
    }

    /// Checks that a gate may read local node `o`.
    fn check_reads(&self, row: u32, o: u32) -> Result<(), Diagnostic> {
        match self.ops.get((o >> 1) as usize) {
            None => Err(bit0101(format!(
                "row {row} reads local node {}, which is not in the session",
                o >> 1
            ))),
            Some(&e) if is_gone(e) => Err(bit0101(format!(
                "row {row} reads local node {}, which is dead or not a gate",
                o >> 1
            ))),
            Some(_) => Ok(()),
        }
    }

    /// Writes the session back: kills the rows that died, writes the operands and slot drivers
    /// that changed, appends the rows of the gates made that are alive, moves the roles along
    /// the replacements and returns the handle. Dead rows stay (no compaction); the slots that
    /// the session made are dropped.
    ///
    /// The gates made in the session get their rows here, in the order they were made, the ones
    /// that are dead (made, then replaced and deleted, or dropped by a renumbering) left out, so
    /// the rows follow creation order and no dead row is made. A role that a replacement chain
    /// carries to such a gate is dropped. Everything is checked before the first write, so a
    /// failed commit has written nothing.
    ///
    /// Serial, and sized by the edits and the gates made.
    ///
    /// # Errors
    /// `BIT0002` when the rows made do not fit. `BIT0101` when a buffer or a floating node is
    /// left (the session has to propagate them first), a node that is not a gate died, an
    /// edited row changed its kind or a row or slot reads a node that is dead.
    pub fn commit(self) -> Result<(B, Committed), Diagnostic> {
        if self.full {
            return Err(Diagnostic::new(
                BIT0002,
                format!("a Bit IR holds at most {} nodes", self.limit),
            ));
        }
        // nothing is written below until every check has passed
        self.check_open_state()?;
        let (made_local, made_row, n_rows) = self.made_rows();
        self.ir().room(n_rows)?;
        let n_made = self.n_made as usize;
        let discarded = u32::try_from(n_made).unwrap_or(u32::MAX) - n_rows;
        let kill = self.rows_to_kill()?;
        let fanin_edits = self.edited_operands(&made_row)?;
        let new_rows = self.new_rows(&made_local, &made_row, n_rows)?;
        let slot_edits = self.edited_slots(&made_row)?;
        let (shifts, lost) = self.role_moves(&made_row);
        let killed = u32::try_from(kill.len()).unwrap_or(u32::MAX);
        // write
        let BitBody {
            mut ir,
            module,
            base,
            ..
        } = self;
        let irm: &mut BitIr = ir.borrow_mut();
        irm.nodes.fanin.set_sorted(&fanin_edits);
        let kills: Vec<(u32, bool)> = kill.iter().map(|&g| (g, false)).collect();
        irm.nodes.alive.set_sorted(&kills);
        write_slots(irm, &slot_edits);
        if !new_rows.is_empty() {
            irm.nodes
                .alive
                .extend(std::iter::repeat_n(true, new_rows.len()));
            irm.nodes.fanin.extend(new_rows.iter().map(|r| r.0));
            irm.nodes.kind.extend(new_rows.iter().map(|r| r.1));
            irm.nodes
                .module
                .extend(std::iter::repeat_n(module.raw(), new_rows.len()));
            irm.nodes.dp_region.extend(
                new_rows
                    .iter()
                    .map(|r| r.2.checked_sub(1).map(DpRegionId::new)),
            );
            irm.nodes.origin.extend(new_rows.iter().map(|r| r.3));
            if let Some(r) = irm.rows_mut(module.index()) {
                r.nodes.extend(base..base + n_rows);
            }
        }
        let moved = irm.follow_arith(&shifts);
        let roles_dropped = irm.drop_arith(&lost);
        Ok((
            ir,
            Committed {
                killed,
                made: n_rows,
                discarded,
                moved,
                roles_dropped,
            },
        ))
    }

    /// Fails for a node that is still a buffer or floating at commit.
    fn check_open_state(&self) -> Result<(), Diagnostic> {
        let mut special = self.special.clone();
        special.sort_unstable();
        special.dedup();
        for &l in &special {
            let e = self.ops[l as usize];
            if is_open_state(e) {
                return Err(bit0101(format!(
                    "local node {l} is still {:?} at commit; propagate the buffers first",
                    decode_special(e[0], e[1])
                )));
            }
        }
        Ok(())
    }

    /// The local id of every gate made, the row of each (`u32::MAX` for one that is dead) and
    /// the number of rows made.
    fn made_rows(&self) -> (Vec<u32>, Vec<u32>, u32) {
        let n_made = self.n_made as usize;
        let made_local: Vec<u32> = match &self.ident {
            Ident::Runs { n_open, .. } => (0..n_made as u32).map(|k| n_open + k).collect(),
            Ident::Dense(_) => self.made_at.clone(),
        };
        let mut made_row = vec![u32::MAX; n_made];
        let mut n_rows = 0u32;
        for (k, &l) in made_local.iter().enumerate() {
            if l != u32::MAX && self.ops[l as usize][0] < NOGATE {
                made_row[k] = self.base + n_rows;
                n_rows += 1;
            }
        }
        (made_local, made_row, n_rows)
    }

    /// The rows of the IR that die, sorted; fails for a row that is not a gate.
    fn rows_to_kill(&self) -> Result<Vec<u32>, Diagnostic> {
        let mut kill: Vec<u32> = Vec::new();
        let mut died = self.died.clone();
        died.sort_unstable();
        died.dedup();
        for &l in &died {
            let g = self.ident.get(l);
            if self.ops[l as usize] == [NOGATE, DEAD] && g & MADE == 0 {
                kill.push(g);
            }
        }
        kill.extend(self.dropped.iter().copied().filter(|&g| g & MADE == 0));
        kill.sort_unstable();
        kill.dedup();
        let ir: &BitIr = self.ir.borrow();
        kill.retain(|&g| *ir.nodes.alive.get(g));
        for &g in &kill {
            if !matches!(ir.nodes.kind.get(g), NodeKind::And | NodeKind::Xor) {
                return Err(bit0101(format!("row {g} is not a gate and cannot die")));
            }
        }
        Ok(kill)
    }

    /// The operands of the rows that were edited, by row; fails for a row that changed its kind
    /// or reads a dead node.
    fn edited_operands(&self, made_row: &[u32]) -> Result<Vec<(u32, [u32; 2])>, Diagnostic> {
        let ir: &BitIr = self.ir.borrow();
        let mut touched = self.touched.clone();
        touched.sort_unstable();
        touched.dedup();
        let mut fanin_edits: Vec<(u32, [u32; 2])> = Vec::new();
        for &l in &touched {
            let g = self.ident.get(l);
            let [a, b] = self.ops[l as usize];
            if g & MADE != 0 || a >= NOGATE {
                continue;
            }
            let xor = a > b || (a == b && self.tie_is_xor(l));
            let want = if xor { NodeKind::Xor } else { NodeKind::And };
            if *ir.nodes.kind.get(g) != want {
                return Err(bit0101(format!(
                    "row {g} is {:?} and the session made it {want:?}: a row keeps its kind",
                    ir.nodes.kind.get(g)
                )));
            }
            self.check_reads(g, a)?;
            self.check_reads(g, b)?;
            fanin_edits.push((g, self.row_lits(l, made_row)));
        }
        fanin_edits.sort_unstable_by_key(|e| e.0);
        Ok(fanin_edits)
    }

    /// The rows made that are alive, in the order they were made: operands, tag and origin.
    fn new_rows(
        &self,
        made_local: &[u32],
        made_row: &[u32],
        n_rows: u32,
    ) -> Result<Vec<NewRow>, Diagnostic> {
        let mut new_rows: Vec<NewRow> = Vec::with_capacity(n_rows as usize);
        for k in 0..self.n_made as usize {
            if made_row[k] == u32::MAX {
                continue;
            }
            let l = made_local[k];
            let row = made_row[k];
            let [a, b] = self.ops[l as usize];
            let kind = if a > b { NodeKind::Xor } else { NodeKind::And };
            self.check_reads(row, a)?;
            self.check_reads(row, b)?;
            new_rows.push((
                self.row_lits(l, made_row),
                kind,
                self.tags.get(l),
                self.origins
                    .binary_search_by_key(&(k as u32), |e| e.0)
                    .map_or(0, |i| self.origins[i].1),
            ));
        }
        Ok(new_rows)
    }

    /// The slots that were set to a driver that differs from the IR, sorted.
    fn edited_slots(&self, made_row: &[u32]) -> Result<Vec<(Slot, u32)>, Diagnostic> {
        let ir: &BitIr = self.ir.borrow();
        let mut sd = self.slot_dirty.clone();
        sd.sort_unstable();
        sd.dedup();
        let mut slot_edits: Vec<(Slot, u32)> = Vec::new();
        for &s in &sd {
            let d = self.drv[s as usize];
            self.check_reads(u32::MAX, d)?;
            let raw = self.global(d, made_row);
            let slot = self.slot_ir[s as usize];
            if ir.read(slot) != raw {
                slot_edits.push((slot, raw));
            }
        }
        slot_edits.sort_unstable();
        Ok(slot_edits)
    }

    /// The roles, by a reverse composition over the journal. The identities that the journal
    /// names (row ids and gates made, which survive a renumbering) are a sorted list; walking the
    /// entries from the last to the first, the final place of `old` is the final place of the
    /// node of `new` (as it stands after the later entries), complemented as `new` is. So a
    /// self-flip, a repeated `old` and a chain are all one case. A role that ends at a row moves
    /// to it with the polarity; one that ends at a gate made that got no row is dropped.
    ///
    /// Memory: two entries for each replacement. Time: O(J log J) for J replacements, a sort and
    /// one walk of the journal: edit-sized, and serial because the commit has no `Par`.
    fn role_moves(&self, made_row: &[u32]) -> (Vec<(Lit, Lit)>, Vec<Lit>) {
        let mut shifts: Vec<(Lit, Lit)> = Vec::new();
        let mut lost: Vec<Lit> = Vec::new();
        if self.replaced.is_empty() {
            return (shifts, lost);
        }
        let mut keys: Vec<u32> = Vec::with_capacity(2 * self.replaced.len());
        for r in &self.replaced {
            keys.push(r.old);
            keys.push(r.new);
        }
        keys.sort_unstable();
        keys.dedup();
        // where each identity ends: (identity, complemented), the identity of itself to start
        let mut end: Vec<(u32, bool)> = keys.iter().map(|&k| (k, false)).collect();
        let mut is_old = vec![false; keys.len()];
        for r in self.replaced.iter().rev() {
            // every identity of the journal is a key, so the partition point is its place
            let o = keys.partition_point(|&k| k < r.old);
            let n = keys.partition_point(|&k| k < r.new);
            let (id, c) = end[n];
            end[o] = (id, c ^ r.compl);
            is_old[o] = true;
        }
        for (i, &o) in keys.iter().enumerate() {
            // a role names a row of the open, never a gate made
            if !is_old[i] || o & MADE != 0 {
                continue;
            }
            let (n, c) = end[i];
            if n == o && !c {
                continue;
            }
            let row = if n & MADE != 0 {
                made_row[(n & !MADE) as usize]
            } else {
                n
            };
            if row == u32::MAX {
                lost.push(Lit::from_raw(o << 1));
            } else {
                shifts.push((
                    Lit::from_raw(o << 1),
                    Lit::from_raw(row << 1 | u32::from(c)),
                ));
            }
        }
        (shifts, lost)
    }
}

/// The role references of module `m` at open: each role entry of its arithmetic regions is one
/// reference on the local node that its literal names, as (local id, count). A literal of a row
/// of another module or the constant holds nothing. Serial, one lookup in the map of row ids for
/// each role entry: the entries are a few for each arithmetic region, against the work of the
/// open that is done for every row.
fn role_pins(ir: &BitIr, m: BModuleId, g2l: &G2l) -> BTreeMap<u32, u32> {
    let mut pins = BTreeMap::new();
    for (_, ports) in ir.arith_regions_of(m) {
        for (_, l) in ports {
            if let Some(local) = to_local(g2l, l.raw()).filter(|&x| x >> 1 != 0) {
                *pins.entry(local >> 1).or_insert(0) += 1;
            }
        }
    }
    pins
}

/// The table key of the gate in `e` at local id `l`, none for a node that is not hashed: not a
/// gate, or equal operands.
#[inline]
fn gate_key(e: [u32; 2], tag: u32) -> Option<Key> {
    let [a, b] = e;
    if a >= NOGATE {
        None
    } else if a < b {
        Some(Key::and(a, b, tag))
    } else if a > b {
        Some(Key::xor(b, a, tag).0)
    } else {
        None
    }
}

/// Objects per task of [`find_slots`]. Small, so a table whose objects have many pins (cells)
/// still splits into many tasks for work stealing.
const SLOT_BLOCK: usize = 1024;

/// The places of the module that hold a literal, in the order of the slots: output port
/// drivers, the places of the live registers (given by local id, `glob` gives the row), cells,
/// instances and tri-state pins; one that holds no literal is left out.
///
/// Parallel: the lists of ports, registers, cells, instances and tri-states are cut in ranges of
/// [`SLOT_BLOCK`] objects, a task finds the slots of one range, and the results are joined in
/// the order of the ranges (prefix sums give the offsets), so the answer is the serial walk's at
/// any thread count. Memory: the slots found (16 bytes each) twice while joined, and one list of
/// ranges.
fn find_slots<P: Par>(par: &P, ir: &BitIr, m: BModuleId, seqs: &[u32], glob: &[u32]) -> Vec<Slot> {
    let rows = ir.rows_of(m);
    let lists = [
        rows.ports.len(),
        seqs.len(),
        rows.cells.len(),
        rows.insts.len(),
        rows.tris.len(),
    ];
    let mut tasks: Vec<(usize, usize, usize)> = Vec::new();
    for (kind, &len) in lists.iter().enumerate() {
        for b in 0..len.div_ceil(SLOT_BLOCK) {
            tasks.push((kind, b * SLOT_BLOCK, ((b + 1) * SLOT_BLOCK).min(len)));
        }
    }
    let parts: Vec<Vec<Slot>> = par.map(tasks.len(), |t| {
        let (kind, lo, hi) = tasks[t];
        let mut slots = Vec::new();
        let mut take = |s: Slot| {
            if ir.read(s) != NONE {
                slots.push(s);
            }
        };
        match kind {
            0 => {
                for &p in &rows.ports[lo..hi] {
                    if *ir.ports.dir.get(p) == BitPortDir::Out {
                        take(Slot::PortDriver(p));
                    }
                }
            }
            1 => {
                for &l in &seqs[lo..hi] {
                    let s = ir.nodes.fanin.get(glob[l as usize])[0];
                    take(Slot::SeqCtrl(s, 0));
                    take(Slot::SeqCtrl(s, 1));
                    take(Slot::SeqData(s));
                    take(Slot::SeqAsync(s));
                    take(Slot::SeqSync(s));
                }
            }
            2 => {
                for &c in &rows.cells[lo..hi] {
                    if *ir.cells.alive.get(c) {
                        let [start, count] = *ir.cells.pins.get(c);
                        for p in start..start + count {
                            take(Slot::CellPin(p));
                        }
                    }
                }
            }
            3 => {
                for &i in &rows.insts[lo..hi] {
                    if *ir.insts.alive.get(i) {
                        let [start, count] = *ir.insts.pins.get(i);
                        for p in start..start + count {
                            take(Slot::InstPin(p));
                        }
                    }
                }
            }
            _ => {
                for &t in &rows.tris[lo..hi] {
                    if *ir.tris.alive.get(t) {
                        take(Slot::TriEn(t));
                        take(Slot::TriData(t));
                    }
                }
            }
        }
        slots
    });
    join_with(par, &parts, Slot::PortDriver(0))
}

/// Writes the slot values (sorted by slot) in the columns that hold them.
fn write_slots(ir: &mut BitIr, edits: &[(Slot, u32)]) {
    let mut ctrl: Vec<(u32, [u32; 2])> = Vec::new();
    let (mut data, mut asyn, mut sync) = (Vec::new(), Vec::new(), Vec::new());
    let (mut cell, mut inst, mut port) = (Vec::new(), Vec::new(), Vec::new());
    let (mut en, mut tdata) = (Vec::new(), Vec::new());
    for &(s, v) in edits {
        match s {
            Slot::Fanin(..) => {}
            Slot::SeqCtrl(i, k) => {
                if ctrl.last().is_none_or(|e| e.0 != i) {
                    ctrl.push((i, *ir.seqs.ctrl.get(i)));
                }
                if let Some(e) = ctrl.last_mut() {
                    e.1[k] = v;
                }
            }
            Slot::SeqData(i) => data.push((i, v)),
            Slot::SeqAsync(i) => asyn.push((i, v)),
            Slot::SeqSync(i) => sync.push((i, v)),
            Slot::CellPin(i) => cell.push((i, v)),
            Slot::InstPin(i) => inst.push((i, v)),
            Slot::PortDriver(i) => port.push((i, v)),
            Slot::TriEn(i) => en.push((i, v)),
            Slot::TriData(i) => tdata.push((i, v)),
        }
    }
    ir.seqs.ctrl.set_sorted(&ctrl);
    ir.seqs.data.set_sorted(&data);
    ir.seqs.async_.set_sorted(&asyn);
    ir.seqs.sync.set_sorted(&sync);
    ir.cells.pin_lit.set_sorted(&cell);
    ir.insts.pin_lit.set_sorted(&inst);
    ir.ports.driver.set_sorted(&port);
    ir.tris.en.set_sorted(&en);
    ir.tris.data.set_sorted(&tdata);
}

fn foreign(row: u32) -> Diagnostic {
    bit0101(format!(
        "row {row} is read by a row of the module but is not in it"
    ))
}
