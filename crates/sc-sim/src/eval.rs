//! Evaluation of a levelled graph over rows of words.

use sc_kernel::{for_chunks_mut, for_ranges_mut};

use crate::graph::{Graph, Kind, Node};
use crate::prog::{AND, ANDN, NOT, REGS, XOR, ZERO};

/// The values of every node of a graph: one row of `words` words per slot, 64 lanes per word.
///
/// Memory: `nodes x words x 8` bytes, allocated once; an evaluation allocates nothing else
/// that grows with the graph.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Values {
    words: usize,
    rows: usize,
    data: Vec<u64>,
    /// Per row, the value of its last cycle of the block before: 0 or 1, or [`NO_CARRY`] before
    /// the first block. Read by the `prev` nodes.
    carry: Vec<u8>,
}

/// The carry of a row that has no block before it.
const NO_CARRY: u8 = 2;

impl Values {
    /// Zeros for every node of `graph`. `None` when the size does not fit. With 0 words the
    /// rows are empty.
    #[must_use]
    pub fn new(graph: &Graph, words: usize) -> Option<Values> {
        let size = graph.len().checked_mul(words)?;
        Some(Values {
            words,
            rows: graph.len(),
            data: vec![0; size],
            carry: vec![NO_CARRY; graph.len()],
        })
    }

    /// [`Values::new`] that reports a size that cannot be allocated (or that overflows) instead
    /// of aborting.
    ///
    /// # Errors
    /// The allocator's refusal, or a capacity overflow.
    pub fn try_new(
        graph: &Graph,
        words: usize,
    ) -> Result<Values, std::collections::TryReserveError> {
        let mut data: Vec<u64> = Vec::new();
        match graph.len().checked_mul(words) {
            Some(size) => {
                data.try_reserve_exact(size)?;
                data.resize(size, 0);
            }
            None => data.try_reserve_exact(usize::MAX)?,
        }
        let mut carry: Vec<u8> = Vec::new();
        carry.try_reserve_exact(graph.len())?;
        carry.resize(graph.len(), NO_CARRY);
        Ok(Values {
            words,
            rows: graph.len(),
            data,
            carry,
        })
    }

    /// The words per row.
    #[must_use]
    pub fn words(&self) -> usize {
        self.words
    }

    /// The number of rows.
    #[must_use]
    pub fn rows(&self) -> usize {
        self.rows
    }

    /// The row of a slot.
    ///
    /// # Panics
    /// When `slot` is not a row.
    #[must_use]
    pub fn row(&self, slot: usize) -> &[u64] {
        &self.data[slot * self.words..(slot + 1) * self.words]
    }

    /// The row of a slot, to fill an input.
    ///
    /// # Panics
    /// When `slot` is not a row.
    pub fn row_mut(&mut self, slot: usize) -> &mut [u64] {
        &mut self.data[slot * self.words..(slot + 1) * self.words]
    }

    /// The value of the last cycle of the block before in the row of `slot` (what a `prev` node
    /// reads as the cycle before lane 0), `None` before the first block ends.
    ///
    /// # Panics
    /// When `slot` is not a row.
    #[must_use]
    pub fn carry(&self, slot: usize) -> Option<bool> {
        match self.carry[slot] {
            NO_CARRY => None,
            c => Some(c == 1),
        }
    }

    /// All rows, slot after slot.
    #[must_use]
    pub fn as_slice(&self) -> &[u64] {
        &self.data
    }

    /// All rows, slot after slot, to fill many inputs at once (in parallel by rows).
    pub fn as_mut_slice(&mut self) -> &mut [u64] {
        &mut self.data
    }

    /// Ends a block of `valid` cycles: the last of them becomes the cycle before the first of
    /// the next block for the `prev` nodes. Call it after every evaluation of a run of blocks
    /// that follow each other; lanes above `valid` are ignored. In parallel over rows.
    ///
    /// # Panics
    /// When `valid` is more than the lanes of a row.
    pub fn finish_block(&mut self, valid: usize) {
        assert!(valid <= self.words * 64, "more lanes than a row has");
        if valid == 0 {
            return;
        }
        let (w, j, b) = (self.words, (valid - 1) / 64, (valid - 1) % 64);
        let data = &self.data;
        for_chunks_mut(&mut self.carry, 4096, |start, chunk| {
            for (i, c) in chunk.iter_mut().enumerate() {
                *c = u8::from(data[(start + i) * w + j] >> b & 1 == 1);
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn data_mut(&mut self) -> &mut [u64] {
        &mut self.data
    }
}

#[inline(always)]
fn fanin(done: &[u64], e: u32, w: usize) -> (&[u64], u64) {
    let s = (e >> 1) as usize * w;
    (&done[s..s + w], if e & 1 == 1 { u64::MAX } else { 0 })
}

/// The program of a table over `N` words at once.
#[inline(always)]
fn table_chunk<const N: usize>(
    prog: &[u32],
    res: usize,
    k: usize,
    ins: &[(&[u64], u64); 6],
    at: usize,
    out: &mut [u64],
) {
    let mut r = [[0u64; N]; REGS];
    for i in 0..k {
        let (row, m) = ins[i];
        for t in 0..N {
            r[i][t] = row[at + t] ^ m;
        }
    }
    for &o in prog {
        let (d, a, b) = (
            (o >> 3 & 31) as usize,
            (o >> 8 & 31) as usize,
            (o >> 13 & 31) as usize,
        );
        let (x, y) = (r[a], r[b]);
        match o & 7 {
            AND => {
                for t in 0..N {
                    r[d][t] = x[t] & y[t];
                }
            }
            XOR => {
                for t in 0..N {
                    r[d][t] = x[t] ^ y[t];
                }
            }
            NOT => {
                for t in 0..N {
                    r[d][t] = !x[t];
                }
            }
            ANDN => {
                for t in 0..N {
                    r[d][t] = !x[t] & y[t];
                }
            }
            ZERO => r[d] = [0; N],
            _ => r[d] = [u64::MAX; N],
        }
    }
    out.copy_from_slice(&r[res]);
}

#[inline(always)]
fn eval_node(
    node: &Node,
    g: (&[u32], &[u32]),
    done: &[u64],
    carry: &[u8],
    out: &mut [u64],
    w: usize,
) {
    let (fan, progs) = g;
    let f: &[u32] = if node.kind == Kind::Table {
        &fan[node.fan[0] as usize..node.fan[0] as usize + node.k as usize]
    } else {
        &node.fan
    };
    match node.kind {
        Kind::Input => {}
        Kind::Zero => out.fill(0),
        Kind::And => {
            let ((a, ma), (b, mb)) = (fanin(done, f[0], w), fanin(done, f[1], w));
            for ((o, &x), &y) in out.iter_mut().zip(a).zip(b) {
                *o = (x ^ ma) & (y ^ mb);
            }
        }
        Kind::Xor => {
            let ((a, ma), (b, mb)) = (fanin(done, f[0], w), fanin(done, f[1], w));
            for ((o, &x), &y) in out.iter_mut().zip(a).zip(b) {
                *o = (x ^ ma) ^ (y ^ mb);
            }
        }
        Kind::Mux => {
            let ((s, ms), (a, ma), (b, mb)) = (
                fanin(done, f[0], w),
                fanin(done, f[1], w),
                fanin(done, f[2], w),
            );
            for (((o, &c), &x), &y) in out.iter_mut().zip(s).zip(a).zip(b) {
                let c = c ^ ms;
                *o = (c & (x ^ ma)) | (!c & (y ^ mb));
            }
        }
        Kind::Prev => {
            let (a, m) = fanin(done, f[0], w);
            let at = (f[0] >> 1) as usize;
            let c = carry.get(at).copied().unwrap_or(NO_CARRY);
            // The raw value of the lane before the block; the first block reads its own lane 0.
            let mut before = if c == NO_CARRY {
                a[0] & 1
            } else {
                u64::from(c)
            };
            for (o, &x) in out.iter_mut().zip(a) {
                *o = ((x << 1) | before) ^ m;
                before = x >> 63;
            }
        }
        Kind::Table => {
            let k = node.k as usize;
            let mut ins: [(&[u64], u64); 6] = [(&[], 0); 6];
            for (slot, &e) in ins.iter_mut().zip(f) {
                *slot = fanin(done, e, w);
            }
            let prog = &progs[node.prog as usize..node.prog as usize + node.plen as usize];
            let res = node.res as usize;
            let mut at = 0;
            while w - at >= 8 {
                table_chunk::<8>(prog, res, k, &ins, at, &mut out[at..at + 8]);
                at += 8;
            }
            if w - at >= 4 {
                table_chunk::<4>(prog, res, k, &ins, at, &mut out[at..at + 4]);
                at += 4;
            }
            while at < w {
                table_chunk::<1>(prog, res, k, &ins, at, &mut out[at..=at]);
                at += 1;
            }
        }
    }
}

/// The nodes of one task: node `i` writes `out[i * w..(i + 1) * w]`.
#[inline(always)]
pub(crate) fn task_body(
    nodes: &[Node],
    g: (&[u32], &[u32]),
    done: &[u64],
    carry: &[u8],
    out: &mut [u64],
    w: usize,
) {
    for (node, row) in nodes.iter().zip(out.chunks_exact_mut(w)) {
        eval_node(node, g, done, carry, row, w);
    }
}

fn task(
    nodes: &[Node],
    g: (&[u32], &[u32]),
    done: &[u64],
    carry: &[u8],
    out: &mut [u64],
    w: usize,
) {
    crate::simd::task(nodes, g, done, carry, out, w);
}

/// The nodes of an ordered graph: node `i` reads rows before `i` and writes row `i`.
#[inline(always)]
pub(crate) fn ordered_body(
    nodes: &[Node],
    g: (&[u32], &[u32]),
    carry: &[u8],
    data: &mut [u64],
    w: usize,
) {
    for (i, node) in nodes.iter().enumerate() {
        let (done, rest) = data.split_at_mut(i * w);
        eval_node(node, g, done, carry, &mut rest[..w], w);
    }
}

impl Graph {
    /// Evaluates only the nodes at `slots` (strictly ascending), in that order, on the calling
    /// thread: the re-simulation of a cone after some input rows changed. An input row is left
    /// as it is. The rows the nodes read must be current: `slots` is closed under the fanins
    /// that depend on a changed input (the transitive fanin of the cone, inputs aside), or the
    /// rows outside it are untouched since the last evaluation. Ascending slots are a valid
    /// order for an ordered graph and for a placed one (a fanin is on an earlier level, so on a
    /// lower slot). The cost is the nodes named, not the graph.
    ///
    /// The values at the slots are those a full [`Graph::evaluate`] gives when the closure
    /// condition holds.
    ///
    /// # Panics
    /// When `values` is not of this graph, a slot is not a node of it, or the slots do not ascend.
    pub fn evaluate_slots(&self, values: &mut Values, slots: &[usize]) {
        let w = values.words;
        assert_eq!(values.rows, self.len(), "values of another graph");
        if w == 0 {
            return;
        }
        let carry: &[u8] = &values.carry;
        let g = (&self.fan[..], &self.progs[..]);
        let mut last = None;
        for &s in slots {
            assert!(last.is_none_or(|l| l < s), "slots must ascend");
            last = Some(s);
            let (done, rest) = values.data.split_at_mut(s * w);
            eval_node(&self.nodes[s], g, done, carry, &mut rest[..w], w);
        }
    }

    /// Evaluates every node above the inputs into `values`, level by level; the rows of the
    /// inputs are as the caller filled them.
    ///
    /// A level is cut by the cost of its nodes into tasks of about `TASK_COST` units of
    /// one word (so `TASK_COST / words` here), which the pool balances by stealing; a level
    /// that is one task runs on the calling thread. The cut is made on the first call for a
    /// number of words and kept. The tasks of a level read rows of the levels before and write
    /// rows of their own, so the values are the same at any thread count. An ordered graph
    /// runs in its order on the calling thread.
    ///
    /// # Panics
    /// When `values` is not of this graph.
    pub fn evaluate(&self, values: &mut Values) {
        let w = values.words;
        assert_eq!(values.rows, self.len(), "values of another graph");
        if w == 0 {
            return;
        }
        let carry: &[u8] = &values.carry;
        if self.ordered {
            crate::simd::ordered(
                &self.nodes,
                (&self.fan, &self.progs),
                carry,
                &mut values.data,
                w,
            );
            return;
        }
        let plan = self.plan(w);
        let mut wide = plan.wide.iter().peekable();
        for l in 1..self.depth() {
            let (s, e) = (self.start[l] as usize, self.start[l + 1] as usize);
            let nodes = &self.nodes[s..e];
            let (done, rest) = values.data.split_at_mut(s * w);
            let out = &mut rest[..(e - s) * w];
            let Some((_, ranges, bounds)) = wide.next_if(|x| x.0 == l) else {
                task(nodes, (&self.fan, &self.progs), done, carry, out, w);
                continue;
            };
            let done: &[u64] = done;
            for_ranges_mut(out, bounds, |t, slice| {
                task(
                    &nodes[ranges[t].clone()],
                    (&self.fan, &self.progs),
                    done,
                    carry,
                    slice,
                    w,
                );
            });
        }
    }
}
