//! Sampling: the value of signals at the edges of a clock, in blocks of words per bit.
//!
//! For the replay of a trace. A sample at an edge at time `t` holds the value each bit had
//! just before `t`, the value a flop captures: a change at `t` itself is not in it. A bit
//! without a value, or at X or Z, has its bit set in the unknown plane and clear in the
//! value plane.
//!
//! # Clock rules
//!
//! An edge is a change of the clock from 0 to 1 (rising) or from 1 to 0 (falling) at a time
//! inside `[begin, end]`. Several edges at one time are one cycle. A change to or from X or Z
//! is no edge (`WAV0120`). A change from no value, which is the first value of the clock or the
//! first one after the dump was off, is no edge either, because no earlier level is known. The
//! value at the first time of the file is the initial level of the clock. A first value at a
//! later time, or the first one after the dump was off, inside the window, that goes to the
//! level an edge of the chosen kind goes to (1 for rising, 0 for falling, either for both) is
//! counted and reported (`WAV0150`), so a missed first cycle is never silent.
//!
//! # Order, memory and parallelism
//!
//! The bits are cut into chunks of whole variables of [`CHUNK_BITS`] bits (a function of the
//! selection, never of the threads), and the blocks go to `on_block` from the calling thread in
//! the order of `first_cycle`, then `first_bit`.
//!
//! A VCD is parsed in order by one pass over the selected bits and the clock. The pass collects
//! its changes into a batch and gives them to the chunks, which run in parallel on the pool of
//! the caller, each on its own bits. A batch ends when the clock has completed a block of
//! cycles, or at [`BATCH_EVENTS`] changes or [`BATCH_BYTES`] bytes of values, so at the end of
//! a batch every chunk has the same block and the reorder buffer is one block per chunk. The
//! clock goes to every chunk, so a change of the clock costs one entry per chunk in the batch.
//! A selection of one chunk has no batch, no routing and no tracker: the pass feeds the chunk
//! directly.
//!
//! An FST is read by section and by run of bits, in parallel (see `fst_read`): a chunk is cut
//! into runs of whole variables, each with a sampler of its own, and a section is given to the
//! runs as it is read, with the clock, which is read once per section. There is no batch and no
//! tracker; a section is given to the runs in slices of time steps, the blocks of the runs of a
//! chunk are joined into one block of the chunk (the planes are bit-major, so that is a copy of
//! rows), and after a slice the blocks that every chunk has go to `on_block`. A run is at most
//! one slice ahead of another, so the reorder buffer is the blocks of one slice per run. The
//! runs of a section are loaded in groups: a section whose chains do not fit the budget of
//! the groups ([`SampleOptions::group_bytes`], by default `threads x GROUP_BYTES`, 16 MiB per
//! thread) is read group by group when the samples the groups keep are fewer than the chains
//! (see `fst_read`).
//!
//! A pass fills the words of a bit with runs: a change of a bit ends the run of its old value,
//! and the run is written with masks over whole words (`64 * words` cycles per block), so the
//! work is per change and per word, not per cycle and bit. The memory is, per selected bit,
//! 13 bytes of state, 8 bytes to find its output bits, the two planes of the block being filled
//! and the two planes of a block waiting for delivery (`32 * words` bytes), plus the batch (a
//! VCD) or the unpacked chains of the groups of runs held and, for a read by groups, the blocks
//! they keep (an FST), plus the data of the signals.
//!
use craft_api::diag::Diagnostic;
use rayon::prelude::*;

use crate::codes::{
    WAV0111, WAV0113, WAV0118, WAV0120, WAV0121, WAV0122, WAV0142, WAV0145, WAV0150, WAV0152,
};
pub use crate::fst_read::GROUP_BYTES;
use crate::fst_read::{RUN_BITS, RUN_BYTES, RunSpec};
use crate::stream::{Ev, Flow, State};
use crate::wave::{VarKind, Wave};

/// The most words per bit of a block (a larger request is this many).
pub const MAX_WORDS: usize = 1 << 20;
/// The bits of one chunk: it ends at the first variable that reaches this many bits.
pub const CHUNK_BITS: usize = 1 << 14;
/// The most changes of a batch.
pub const BATCH_EVENTS: usize = 1 << 14;
/// The most bytes of values of a batch.
pub const BATCH_BYTES: usize = 8 << 20;

/// Which edge of the clock starts a cycle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    /// 0 to 1.
    Rising,
    /// 1 to 0.
    Falling,
    /// Both.
    Both,
}

/// The options of [`Wave::sample`].
#[derive(Clone, Copy, Debug)]
pub struct SampleOptions {
    /// The index of the clock variable in [`Wave::vars`]; it must have one bit.
    pub clock: usize,
    /// The edge that starts a cycle.
    pub edge: Edge,
    /// The words per bit of a block: a block holds `64 * words` cycles. At least 1, at most
    /// [`MAX_WORDS`].
    pub words: usize,
    /// The first time of an edge to sample, in ticks (default 0).
    pub begin: Option<u64>,
    /// The last time of an edge to sample (default the end of the file).
    pub end: Option<u64>,
    /// The bits of a chunk (a run of whole variables, at least this many bits); 0 is
    /// [`CHUNK_BITS`]. A small value cuts a small file for tests. The chunks never depend on
    /// the threads.
    pub chunk_bits: usize,
    /// The unpacked bytes of the chains that the groups of the runs of an FST section close at,
    /// over all threads and shared by the sections that are alive (see `fst_read`); 0 is the
    /// threads times [`GROUP_BYTES`]. A caller that bounds its memory gives its budget here, so
    /// the budget does not grow with the pool. The result never depends on it. A VCD has no
    /// groups.
    pub group_bytes: usize,
}

/// A block of sampled cycles for a range of bits. The blocks reach `on_block` in the order of
/// `first_cycle`, then `first_bit`.
///
/// Bit `first_bit + k` (the bits are those of the sampled variables in order, each from its
/// least significant bit) of cycle `first_cycle + 64 * w + c` is bit `c` of word `w` of
/// `value[k * words + w]` and `unknown[k * words + w]`. Cycles past `cycles` are zero.
#[derive(Clone, Debug, Default)]
pub struct SampleBlock {
    /// The number of the first cycle of the block, from 0.
    pub first_cycle: u64,
    /// The cycles in the block (at most `64 * words`).
    pub cycles: usize,
    /// The index of the first bit of the block among the bits of all sampled variables.
    pub first_bit: usize,
    /// The bits of the block (the bits per cycle of this chunk).
    pub bits: usize,
    /// The words per bit.
    pub words: usize,
    /// 1 where the bit was 1.
    pub value: Vec<u64>,
    /// 1 where the bit was X, Z or had no value.
    pub unknown: Vec<u64>,
}

/// The result of [`Wave::sample`].
#[derive(Clone, Debug, Default)]
pub struct SampleReport {
    /// The cycles sampled.
    pub cycles: u64,
    /// The bits per cycle, all chunks.
    pub bits: usize,
    /// The bits of all cycles that were X, Z or without a value.
    pub unknown_samples: u64,
    /// Changes of the clock to or from X or Z, which are not edges.
    pub clock_unknown_changes: u64,
    /// First values of the clock (or the first after the dump was off) at the level of an
    /// edge, which are no edge.
    pub clock_first_values: u64,
    /// The time of the first edge sampled, in ticks (`None` when no edge was).
    pub first_edge: Option<u64>,
    /// The time of the last edge sampled, in ticks (0 when no edge was).
    pub last_edge: u64,
    /// What was not exact, with its codes.
    pub diagnostics: Vec<Diagnostic>,
}

fn no_memory_runs() -> Diagnostic {
    Diagnostic::new(
        WAV0142,
        "the memory for the runs of a sampling is not available",
    )
}

/// A span of rows: the rows `from..from + len` of the block of run `run` are the rows
/// `to..to + len` of the block of a chunk.
pub(crate) struct Span {
    run: u32,
    from: u32,
    to: u32,
    len: u32,
}

/// Where the bits of a chunk of an FST sampling come from: spans of the blocks of the runs.
pub(crate) struct ChunkLayout {
    first_bit: usize,
    bits: usize,
    spans: Vec<Span>,
}

impl ChunkLayout {
    /// The bits of the chunk.
    pub(crate) fn bits(&self) -> usize {
        self.bits
    }

    /// The block of the chunk from the blocks of the runs, which have the same cycles (the
    /// planes are bit-major: row `k` is the words `k * words..(k + 1) * words`).
    pub(crate) fn build(&self, blocks: &[SampleBlock]) -> Result<SampleBlock, Diagnostic> {
        let head = blocks.first();
        let words = head.map_or(1, |b| b.words);
        let n = self.bits.saturating_mul(words);
        let mut value = plane(n)?;
        let mut unknown = plane(n)?;
        for sp in &self.spans {
            let Some(b) = blocks.get(sp.run as usize) else {
                continue;
            };
            let (from, to, len) = (
                sp.from as usize * words,
                sp.to as usize * words,
                sp.len as usize * words,
            );
            if let (Some(src), Some(dst)) =
                (b.value.get(from..from + len), value.get_mut(to..to + len))
            {
                dst.copy_from_slice(src);
            }
            if let (Some(src), Some(dst)) = (
                b.unknown.get(from..from + len),
                unknown.get_mut(to..to + len),
            ) {
                dst.copy_from_slice(src);
            }
        }
        Ok(SampleBlock {
            first_cycle: head.map_or(0, |b| b.first_cycle),
            cycles: head.map_or(0, |b| b.cycles),
            first_bit: self.first_bit,
            bits: self.bits,
            words,
            value,
            unknown,
        })
    }
}

/// What a sampling found, from the chunks.
struct Totals {
    cycles: u64,
    unknown_samples: u64,
    clock_unknown_changes: u64,
    clock_first_values: u64,
    first_edge: Option<u64>,
    last_edge: u64,
}

/// What one chunk found.
#[derive(Default)]
struct ChunkReport {
    cycles: u64,
    unknown_samples: u64,
    clock_unknown_changes: u64,
    clock_first_values: u64,
    first_edge: Option<u64>,
    last_edge: u64,
}

/// The planes of a block, or `WAV0142`.
fn plane(n: usize) -> Result<Vec<u64>, Diagnostic> {
    let mut v: Vec<u64> = Vec::new();
    v.try_reserve_exact(n).map_err(|_| {
        Diagnostic::new(
            WAV0142,
            format!(
                "{} bytes for one plane of a block of sampled bits are not available",
                n.saturating_mul(8)
            ),
        )
    })?;
    v.resize(n, 0);
    Ok(v)
}

/// An empty vector with room for `n` entries, or `WAV0142`.
fn room<T>(n: usize) -> Result<Vec<T>, Diagnostic> {
    let mut v: Vec<T> = Vec::new();
    v.try_reserve_exact(n).map_err(|_| {
        Diagnostic::new(
            WAV0142,
            format!(
                "{} bytes for the runs of a sampling are not available",
                n.saturating_mul(std::mem::size_of::<T>())
            ),
        )
    })?;
    Ok(v)
}

/// `len` entries of `fill`, or `WAV0142`.
fn table<T: Clone>(len: usize, fill: T) -> Result<Vec<T>, Diagnostic> {
    let mut v: Vec<T> = Vec::new();
    v.try_reserve_exact(len).map_err(|_| {
        Diagnostic::new(
            WAV0142,
            format!(
                "{} bytes for the state of {len} sampled bits are not available",
                len.saturating_mul(std::mem::size_of::<T>())
            ),
        )
    })?;
    v.resize(len, fill);
    Ok(v)
}

/// A copy of `b`, or `WAV0142`.
fn copy_block(b: &SampleBlock) -> Result<SampleBlock, Diagnostic> {
    let fail = || {
        Diagnostic::new(
            WAV0142,
            format!(
                "{} bytes for a block of sampled bits are not available",
                b.value.len().saturating_mul(16)
            ),
        )
    };
    let mut value: Vec<u64> = Vec::new();
    let mut unknown: Vec<u64> = Vec::new();
    value.try_reserve_exact(b.value.len()).map_err(|_| fail())?;
    unknown
        .try_reserve_exact(b.unknown.len())
        .map_err(|_| fail())?;
    value.extend_from_slice(&b.value);
    unknown.extend_from_slice(&b.unknown);
    Ok(SampleBlock {
        first_cycle: b.first_cycle,
        cycles: b.cycles,
        first_bit: b.first_bit,
        bits: b.bits,
        words: b.words,
        value,
        unknown,
    })
}

/// The state of one chunk: its unique bits and its blocks.
pub(crate) struct Sampler {
    edge: Edge,
    words: usize,
    begin: u64,
    end: Option<u64>,
    /// Position in the pass of the clock signal.
    clock_slot: usize,
    /// A bit of the output shows the clock (the clock is a selected variable).
    clock_shown: bool,
    /// First unique bit and width of each signal of the pass.
    slots: Vec<(usize, usize)>,
    /// For every unique bit the output bits (of the chunk) that show it: `out_idx[out_start[u]
    /// .. out_start[u + 1]]`.
    out_start: Vec<u32>,
    out_idx: Vec<u32>,
    cur: Vec<State>,
    /// The cycle of the block from which `cur` holds.
    since: Vec<u32>,
    /// The time of the last change of the bit.
    last_t: Vec<u64>,
    /// The bits that changed at the time `step_t`, with their value before it.
    step: Vec<(u32, State)>,
    step_t: u64,
    clock_state: State,
    /// The clock has had no value since the dump went off.
    clock_off: bool,
    pending: Option<u64>,
    /// Cycles of the block so far, and the number of the first cycle of the block.
    local: usize,
    block: SampleBlock,
    cycle_base: u64,
    report: ChunkReport,
    /// The first time of the file: a first value of the clock there is the initial level.
    first_time: u64,
    /// The blocks that are complete and not delivered.
    pub(crate) out: std::collections::VecDeque<SampleBlock>,
    /// The memory for a block was not available.
    pub(crate) failed: Option<Diagnostic>,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "cycles of a block are at most 64 * MAX_WORDS and bits of a chunk are below 2^32 (checked)"
)]
impl Sampler {
    fn block_cycles(&self) -> usize {
        64 * self.words
    }

    /// Sets the cycles `[a, b)` of the block for unique bit `u` to the state `st`.
    #[allow(
        clippy::many_single_char_names,
        reason = "a bit, a state and a range of cycles"
    )]
    fn fill(&mut self, u: usize, st: State, a: usize, b: usize) {
        if a >= b {
            return;
        }
        let target_unknown = match st {
            State::Zero => return,
            State::One => false,
            State::X | State::Z | State::Unset => true,
        };
        let (wa, wb) = (a / 64, (b - 1) / 64);
        let n = (b - a) as u64;
        let (from, to) = (self.out_start[u] as usize, self.out_start[u + 1] as usize);
        for oi in from..to {
            let k = self.out_idx[oi] as usize;
            let plane = if target_unknown {
                &mut self.block.unknown
            } else {
                &mut self.block.value
            };
            for w in wa..=wb {
                let lo = if w == wa { a % 64 } else { 0 };
                let hi = if w == wb { (b - 1) % 64 } else { 63 };
                plane[k * self.words + w] |= (!0u64 >> (63 - (hi - lo))) << lo;
            }
            if target_unknown {
                self.report.unknown_samples += n;
            }
        }
    }

    /// Hands the block to the callback and starts the next one: every bit's run is written to
    /// the end of the block first.
    fn flush(&mut self) {
        if self.local == 0 {
            return;
        }
        let len = self.local;
        for u in 0..self.cur.len() {
            let (st, a) = (self.cur[u], self.since[u] as usize);
            self.fill(u, st, a, len);
            self.since[u] = 0;
        }
        self.block.cycles = len;
        match copy_block(&self.block) {
            Ok(b) => self.out.push_back(b),
            Err(e) => {
                self.failed.get_or_insert(e);
            }
        }
        self.cycle_base += len as u64;
        self.block.first_cycle = self.cycle_base;
        self.block.cycles = 0;
        self.block.value.fill(0);
        self.block.unknown.fill(0);
        self.local = 0;
    }

    /// The edge at `tp` is complete: no more changes at its time are to come.
    fn complete(&mut self) {
        self.local += 1;
        self.report.cycles += 1;
        if self.local == self.block_cycles() {
            self.flush();
        }
    }

    /// Completes a pending edge that is before `t`.
    pub(crate) fn advance(&mut self, t: u64) {
        if self.pending.is_some_and(|tp| t > tp) {
            self.pending = None;
            self.complete();
        }
    }

    /// The number of cycles of the block whose edge is at or before `t`: those that see the
    /// value held until `t`.
    fn cycles_at(&self, t: u64) -> usize {
        self.local + usize::from(self.pending.is_some_and(|tp| tp <= t))
    }

    #[allow(
        clippy::many_single_char_names,
        reason = "time, bit and state of one change"
    )]
    pub(crate) fn change(&mut self, t: u64, slot: usize, bv: &[u8]) {
        self.advance(t);
        if t != self.step_t {
            self.step.clear();
            self.step_t = t;
        }
        let (base, width) = self.slots[slot];
        if slot == self.clock_slot {
            if let Some(&c) = bv.first() {
                self.clock(t, State::of(c));
            }
            // No bit shows the clock: its state is of no use to the blocks.
            if !self.clock_shown {
                return;
            }
        }
        let n = self.cycles_at(t);
        for (p, &bit) in bv.iter().take(width).enumerate() {
            let u = base + p;
            let s = State::of(bit);
            let old = self.cur[u];
            if s == old {
                continue;
            }
            if self.last_t[u] != t {
                self.step.push((u as u32, old));
                self.last_t[u] = t;
            }
            let a = self.since[u] as usize;
            self.fill(u, old, a, n);
            self.cur[u] = s;
            self.since[u] = n as u32;
        }
    }

    /// A first value of the clock at `t` is a missed edge when it is not the initial level of
    /// the file and is inside the window.
    fn first_counts(&self, t: u64) -> bool {
        (t > self.first_time || self.clock_off)
            && t >= self.begin
            && self.end.is_none_or(|e| t <= e)
    }

    /// The clock changes to `new` at `t`.
    fn clock(&mut self, t: u64, new: State) {
        let old = self.clock_state;
        let (rising, falling) = (self.edge != Edge::Falling, self.edge != Edge::Rising);
        let edge = match (old, new) {
            (State::Zero, State::One) => rising,
            (State::One, State::Zero) => falling,
            (State::Unset, State::One) => {
                // The value at the first time of the file is the initial level, not a change.
                self.report.clock_first_values += u64::from(rising && self.first_counts(t));
                false
            }
            (State::Unset, State::Zero) => {
                self.report.clock_first_values += u64::from(falling && self.first_counts(t));
                false
            }
            (a, b) if a != b && a != State::Unset => {
                if matches!(a, State::X | State::Z) || matches!(b, State::X | State::Z) {
                    self.report.clock_unknown_changes += 1;
                }
                false
            }
            _ => false,
        };
        self.clock_state = new;
        self.clock_off = false;
        if edge && t >= self.begin && self.pending.is_none() {
            self.pending = Some(t);
            self.report.first_edge.get_or_insert(t);
            self.report.last_edge = t;
            // The bits that changed at this time before the edge was seen hold their old value
            // for this cycle: the value before the edge.
            let c = self.local;
            for i in 0..self.step.len() {
                let (u, old) = self.step[i];
                let u = u as usize;
                if self.since[u] as usize == c && self.last_t[u] == t {
                    self.fill(u, old, c, c + 1);
                    self.since[u] = (c + 1) as u32;
                }
            }
        }
    }

    /// The dump goes off at `t`: every bit and the clock have no value from here on.
    pub(crate) fn off(&mut self, t: u64) {
        self.advance(t);
        let n = self.cycles_at(t);
        for u in 0..self.cur.len() {
            let (st, a) = (self.cur[u], self.since[u] as usize);
            if st != State::Unset {
                self.fill(u, st, a, n);
                self.cur[u] = State::Unset;
                self.since[u] = n as u32;
            }
        }
        // The step list is stale: no bit has a value to patch.
        self.step.clear();
        self.step_t = t;
        self.clock_state = State::Unset;
        self.clock_off = true;
    }
}

/// One change of the pass, as the chunks see it.
#[derive(Clone, Copy)]
enum RecKind {
    /// A signal (by its place in the pass) changed; the states are `len` bytes from `off`.
    Change {
        off: u32,
        len: u32,
    },
    Off,
    On,
}

#[derive(Clone, Copy)]
struct Rec {
    t: u64,
    kind: RecKind,
}

/// The changes of a pass since the last batch, and for every chunk the ones it takes.
struct Batch {
    recs: Vec<Rec>,
    bytes: Vec<u8>,
    /// Per chunk: the index of a record and the place of its signal in the chunk.
    lists: Vec<Vec<(u32, u32)>>,
}

impl Batch {
    fn full(&self) -> bool {
        self.recs.len() >= BATCH_EVENTS || self.bytes.len() >= BATCH_BYTES
    }

    fn clear(&mut self) {
        self.recs.clear();
        self.bytes.clear();
        self.lists.iter_mut().for_each(Vec::clear);
    }
}

/// Where the signals of the pass go: for every signal of the pass the chunks that hold it and
/// its place there, in one table.
struct Route {
    start: Vec<u32>,
    to: Vec<(u32, u32)>,
}

impl Route {
    fn of(&self, signal: usize) -> &[(u32, u32)] {
        &self.to[self.start[signal] as usize..self.start[signal + 1] as usize]
    }
}

/// A chunk of the selection: the variables of `vars` (counted), the first bit among all.
struct Chunk {
    vars: std::ops::Range<usize>,
    first_bit: usize,
}

impl Wave {
    /// Samples the bits of `vars` at the edges of the clock, calling `on_block` for every full
    /// block and for the last partial one, in the order of `first_cycle`, then `first_bit` (see
    /// the module docs for the chunks, the order and the threads).
    ///
    /// # Errors
    ///
    /// `WAV0121` for a clock that is not a variable of one bit, `WAV0118` for an index not in
    /// the file, `WAV0113` for a window that ends before it begins, `WAV0145` for more than
    /// 2^32 bits, `WAV0142` when the memory for a chunk is not available, and the errors of a
    /// pass (`WAV0104`, `WAV0123`, `WAV0146`, `WAV0148` for an FST; `WAV0134` to `WAV0137`,
    /// `WAV0140`, `WAV0141`, `WAV0144` for a VCD). The blocks before the error were delivered.
    pub fn sample<F: FnMut(&SampleBlock)>(
        &self,
        vars: &[usize],
        opts: &SampleOptions,
        on_block: F,
    ) -> Result<SampleReport, Diagnostic> {
        self.sample_runs(vars, opts, 0, on_block)
    }

    /// [`Wave::sample`] with the runs of an FST cut at `run_limit` bits and bytes (0 is
    /// [`RUN_BITS`](crate::fst_read::RUN_BITS) and [`RUN_BYTES`](crate::fst_read::RUN_BYTES)): a
    /// small value cuts a small file into runs, for tests. The result never depends on it.
    ///
    /// # Errors
    ///
    /// The errors of [`Wave::sample`].
    #[doc(hidden)]
    pub fn sample_runs<F: FnMut(&SampleBlock)>(
        &self,
        vars: &[usize],
        opts: &SampleOptions,
        run_limit: usize,
        on_block: F,
    ) -> Result<SampleReport, Diagnostic> {
        self.sample_groups(vars, opts, run_limit, 0, on_block)
    }

    /// [`Wave::sample_runs`] with the runs of a section loaded in groups that close at
    /// `group_limit` unpacked bytes (0 is [`GROUP_BYTES`](crate::fst_read::GROUP_BYTES) per
    /// thread): a small value cuts a small file into groups, for tests. The result never depends
    /// on it.
    ///
    /// # Errors
    ///
    /// The errors of [`Wave::sample`].
    #[doc(hidden)]
    #[allow(
        clippy::too_many_lines,
        clippy::cast_possible_truncation,
        reason = "one call: checks, chunks, the pass and the notes; the chunks and slots are below 2^32 (the bits are checked), a batch holds at most BATCH_EVENTS changes and BATCH_BYTES plus one value of at most 2^20 bytes"
    )]
    pub fn sample_groups<F: FnMut(&SampleBlock)>(
        &self,
        vars: &[usize],
        opts: &SampleOptions,
        run_limit: usize,
        group_limit: usize,
        mut on_block: F,
    ) -> Result<SampleReport, Diagnostic> {
        let n_vars = self.vars().len();
        if let Some(&v) = vars.iter().find(|&&v| v >= n_vars) {
            return Err(Diagnostic::new(
                WAV0118,
                format!("variable {v} of {n_vars} variables"),
            ));
        }
        let clock = self.vars().get(opts.clock).ok_or_else(|| {
            Diagnostic::new(
                WAV0121,
                format!("clock variable {} is not in the file", opts.clock),
            )
        })?;
        if clock.kind() != VarKind::Bits || clock.width() != 1 {
            return Err(Diagnostic::new(
                WAV0121,
                format!(
                    "clock {} is not a variable of one bit with values",
                    self.full_file_name(opts.clock)
                ),
            ));
        }
        let begin = opts.begin.unwrap_or(0);
        if let Some(end) = opts.end
            && begin > end
        {
            return Err(Diagnostic::new(
                WAV0113,
                format!("begin {begin} is after end {end}"),
            ));
        }
        let mut diagnostics = self.uncounted(vars);
        if let Some(file_end) = self.end_time()
            && begin > file_end
        {
            diagnostics.push(Diagnostic::new(
                WAV0152,
                format!(
                    "the window begins at {begin}, the file ends at {file_end}: no edge is sampled"
                ),
            ));
        }
        let counted: Vec<usize> = vars
            .iter()
            .copied()
            .filter(|&v| self.vars()[v].kind() == VarKind::Bits)
            .collect();
        let total: usize = counted
            .iter()
            .map(|&v| self.vars()[v].width() as usize)
            .sum();
        if u32::try_from(total).is_err() {
            return Err(Diagnostic::new(
                WAV0145,
                format!("{total} bits are sampled, the limit is 2^32 - 1"),
            ));
        }
        let words = opts.words.clamp(1, MAX_WORDS);
        let plan = self.sample_chunks(&counted, opts.chunk_bits);

        let end = opts.end;
        let fst = self.format() == crate::wave::Format::Fst;
        let (out, totals) = if fst {
            // The runs (see `fst_read`): every run reads its own signals, and the clock is read
            // once per section for all.
            let (run_vars, layout) = self.fst_plan(&counted, &plan, run_limit, clock.signal())?;
            let mut runs: Vec<Sampler> = room(run_vars.len())?;
            let mut specs: Vec<RunSpec> = room(run_vars.len())?;
            for vs in &run_vars {
                let (sampler, signals) = self.sampler(vs, 0, opts, words)?;
                runs.push(sampler);
                specs.push(RunSpec::new(&signals, clock.signal()));
            }
            drop(run_vars);
            let out = self.fst_sample(
                &mut runs,
                &specs,
                &layout,
                clock.signal(),
                opts.end,
                end,
                (group_limit, opts.group_bytes),
                &mut on_block,
            )?;
            // Every run saw the clock alike: the first one reports it.
            let totals = Totals {
                cycles: runs[0].report.cycles,
                unknown_samples: runs.iter().map(|c| c.report.unknown_samples).sum(),
                clock_unknown_changes: runs[0].report.clock_unknown_changes,
                clock_first_values: runs[0].report.clock_first_values,
                first_edge: runs[0].report.first_edge,
                last_edge: runs[0].report.last_edge,
            };
            (out, totals)
        } else {
            // The samplers of the chunks, and the signals of the pass: every signal of a chunk
            // and the clock, sorted.
            let mut chunks: Vec<Sampler> = Vec::with_capacity(plan.len());
            let mut chunk_signals: Vec<Vec<u32>> = Vec::with_capacity(plan.len());
            for c in &plan {
                let (sampler, signals) =
                    self.sampler(&counted[c.vars.clone()], c.first_bit, opts, words)?;
                chunks.push(sampler);
                chunk_signals.push(signals);
            }
            // The clock alone: it finds the cycles and where blocks complete.
            let (mut tracker, _) = self.sampler(&[], 0, opts, words)?;
            // One chunk is the whole selection: no batch, no routing and no tracker, the pass
            // feeds it directly (its signals are the signals of the pass, in the same order).
            let direct = chunks.len() == 1;
            let mut all: Vec<u32> = chunk_signals.iter().flatten().copied().collect();
            all.sort_unstable();
            all.dedup();
            let mut count = vec![0u32; all.len() + 1];
            for sigs in &chunk_signals {
                for &s in sigs {
                    if let Ok(i) = all.binary_search(&s) {
                        count[i + 1] += 1;
                    }
                }
            }
            for i in 0..all.len() {
                count[i + 1] += count[i];
            }
            let mut fill = count.clone();
            let mut to = vec![(0u32, 0u32); count.last().copied().unwrap_or(0) as usize];
            for (c, sigs) in chunk_signals.iter().enumerate() {
                for (slot, &s) in sigs.iter().enumerate() {
                    if let Ok(i) = all.binary_search(&s) {
                        to[fill[i] as usize] = (c as u32, slot as u32);
                        fill[i] += 1;
                    }
                }
            }
            let route = Route { start: count, to };
            let clock_all = all.binary_search(&clock.signal()).unwrap_or(0);
            let mut batch = Batch {
                recs: Vec::new(),
                bytes: Vec::new(),
                lists: vec![Vec::new(); chunks.len()],
            };
            let mut failure: Option<Diagnostic> = None;
            // One chunk is the whole selection: no batch, no routing and no tracker, the pass feeds
            // it directly (its signals are the signals of the pass, in the same order).
            let out = {
                let chunks = &mut chunks;
                let batch = &mut batch;
                let tracker = &mut tracker;
                let failure = &mut failure;
                let on_block = &mut on_block;
                self.vcd_pass(&all, |t, ev| {
                    if end.is_some_and(|e| t > e) {
                        return Flow::Stop;
                    }
                    if direct {
                        let s = &mut chunks[0];
                        match ev {
                            Ev::Change { slot, states } => s.change(t, slot, states),
                            Ev::Off => s.off(t),
                            Ev::On => s.advance(t),
                        }
                        if let Some(e) = s.failed.take() {
                            *failure = Some(e);
                            return Flow::Stop;
                        }
                        deliver(chunks, &mut *on_block);
                        return Flow::Continue;
                    }
                    let idx = batch.recs.len() as u32;
                    match ev {
                        Ev::Change { slot, states } => {
                            let off = batch.bytes.len() as u32;
                            batch.bytes.extend_from_slice(states);
                            batch.recs.push(Rec {
                                t,
                                kind: RecKind::Change {
                                    off,
                                    len: states.len() as u32,
                                },
                            });
                            for &(c, cslot) in route.of(slot) {
                                batch.lists[c as usize].push((idx, cslot));
                            }
                            if slot == clock_all {
                                tracker.change(t, 0, states);
                            } else {
                                tracker.advance(t);
                            }
                        }
                        Ev::Off => {
                            batch.recs.push(Rec {
                                t,
                                kind: RecKind::Off,
                            });
                            for l in &mut batch.lists {
                                l.push((idx, u32::MAX));
                            }
                            tracker.off(t);
                        }
                        Ev::On => {
                            batch.recs.push(Rec {
                                t,
                                kind: RecKind::On,
                            });
                            for l in &mut batch.lists {
                                l.push((idx, u32::MAX));
                            }
                            tracker.advance(t);
                        }
                    }
                    // A batch ends where the clock completed a block, so the chunks complete
                    // theirs in the same batch.
                    let cut = !tracker.out.is_empty() || batch.full();
                    tracker.out.clear();
                    if cut && let Err(e) = apply_batch(chunks, batch, &mut *on_block) {
                        *failure = Some(e);
                        return Flow::Stop;
                    }
                    Flow::Continue
                })?
            };
            if let Some(e) = failure {
                return Err(e);
            }
            apply_batch(&mut chunks, &mut batch, &mut on_block)?;
            // The edge that is pending at the end completes if it is inside the window.
            for s in chunks.iter_mut().chain(std::iter::once(&mut tracker)) {
                s.finish(end);
            }
            deliver(&mut chunks, &mut on_block);
            if let Some(e) = chunks
                .iter_mut()
                .chain(std::iter::once(&mut tracker))
                .find_map(|s| s.failed.take())
            {
                return Err(e);
            }
            // The clock was read by the chunk itself, or by the tracker.
            let clock_report = if direct {
                &chunks[0].report
            } else {
                &tracker.report
            };
            let totals = Totals {
                cycles: clock_report.cycles,
                unknown_samples: chunks.iter().map(|c| c.report.unknown_samples).sum(),
                clock_unknown_changes: clock_report.clock_unknown_changes,
                clock_first_values: clock_report.clock_first_values,
                first_edge: clock_report.first_edge,
                last_edge: clock_report.last_edge,
            };
            (out, totals)
        };
        let mut report = SampleReport {
            cycles: totals.cycles,
            bits: total,
            unknown_samples: totals.unknown_samples,
            clock_unknown_changes: totals.clock_unknown_changes,
            clock_first_values: totals.clock_first_values,
            first_edge: totals.first_edge,
            last_edge: totals.last_edge,
            diagnostics: Vec::new(),
        };
        diagnostics.extend(out.diagnostics);
        if out.other > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0111,
                format!(
                    "{} values outside 0, 1, X, Z, counted as X, first in {}",
                    out.other,
                    out.first_other
                        .map_or_else(String::new, |s| self.signal_name(s))
                ),
            ));
        }
        if report.clock_unknown_changes > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0120,
                format!(
                    "{} changes of clock {} to or from X or Z are not edges",
                    report.clock_unknown_changes,
                    self.full_file_name(opts.clock)
                ),
            ));
        }
        if report.clock_first_values > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0150,
                format!(
                    "clock {} got a value from no value {} times inside the window, at the level of an edge: it is no edge, as no earlier level is known",
                    self.full_file_name(opts.clock),
                    report.clock_first_values
                ),
            ));
        }
        if report.unknown_samples > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0122,
                format!(
                    "{} sampled bits of {} cycles are X, Z or without a value",
                    report.unknown_samples, report.cycles
                ),
            ));
        }
        report.diagnostics = diagnostics;
        Ok(report)
    }

    /// The runs of an FST sampling and where their bits go in the chunks. The signals of the
    /// counted variables, in the order of their numbers (which is the order of their chains in
    /// the file), are cut into runs that end at the first signal that makes `max_bits` bits (the
    /// bits of all the variables that show it) or `max_bytes` packed bytes in the first sections
    /// of the file (`limit` bits and bytes when it is not 0, for a test). A function of the file
    /// and the selection, never of the threads. Returns, for each run, its variables (indices
    /// of the file, in order), and the layout of the chunks. There is at least one run.
    #[allow(
        clippy::cast_possible_truncation,
        reason = "the signals of a file are below 2^32 and the bits of a selection too (checked)"
    )]
    fn fst_plan(
        &self,
        counted: &[usize],
        chunks: &[Chunk],
        limit: usize,
        clock: u32,
    ) -> Result<(Vec<Vec<usize>>, Vec<ChunkLayout>), Diagnostic> {
        let (max_bits, max_bytes) = if limit > 0 {
            (limit, limit as u64)
        } else {
            (RUN_BITS, RUN_BYTES)
        };
        let n_signals = self.fst_meta().signal_count();
        // The bits that show each signal.
        let mut rows: Vec<u32> = table(n_signals, 0u32)?;
        for &v in counted {
            let var = &self.vars()[v];
            if let Some(r) = rows.get_mut(var.signal() as usize) {
                *r = r.saturating_add(var.width());
            }
        }
        // The signals of the selection, and the run of each.
        let mut signals: Vec<u32> = Vec::new();
        signals
            .try_reserve_exact(n_signals.min(counted.len()))
            .map_err(|_| no_memory_runs())?;
        signals.extend(
            rows.iter()
                .enumerate()
                .filter(|&(_, &r)| r > 0)
                .map(|(s, _)| s as u32),
        );
        let costs = self.fst_costs(&signals);
        let mut run_of: Vec<u32> = table(n_signals, 0u32)?;
        let (mut run, mut bits, mut bytes) = (0u32, 0usize, 0u64);
        for (i, &s) in signals.iter().enumerate() {
            run_of[s as usize] = run;
            bits += rows[s as usize] as usize;
            if s != clock {
                bytes += costs.get(i).copied().unwrap_or(0);
            }
            if bits >= max_bits || bytes >= max_bytes {
                run += 1;
                bits = 0;
                bytes = 0;
            }
        }
        let n_runs = if bits > 0 || signals.is_empty() {
            run as usize + 1
        } else {
            (run as usize).max(1)
        };
        // The variables of each run, in order, and the rows they take there.
        let mut run_vars: Vec<Vec<usize>> = room(n_runs)?;
        run_vars.resize_with(n_runs, Vec::new);
        let mut next_row: Vec<u32> = table(n_runs, 0u32)?;
        let mut layout: Vec<ChunkLayout> = room(chunks.len())?;
        for c in chunks {
            let mut spans: Vec<Span> = Vec::new();
            let mut to = 0u32;
            for i in c.vars.clone() {
                let var = &self.vars()[counted[i]];
                let r = run_of[var.signal() as usize];
                let width = var.width();
                let from = next_row[r as usize];
                next_row[r as usize] += width;
                run_vars[r as usize]
                    .try_reserve(1)
                    .map_err(|_| no_memory_runs())?;
                run_vars[r as usize].push(counted[i]);
                // A variable that follows the one before in its run and in the chunk is part of
                // one span: one copy.
                match spans.last_mut() {
                    Some(last)
                        if last.run == r
                            && last.from + last.len == from
                            && last.to + last.len == to =>
                    {
                        last.len += width;
                    }
                    _ => {
                        spans.try_reserve(1).map_err(|_| no_memory_runs())?;
                        spans.push(Span {
                            run: r,
                            from,
                            to,
                            len: width,
                        });
                    }
                }
                to += width;
            }
            layout.push(ChunkLayout {
                first_bit: c.first_bit,
                bits: to as usize,
                spans,
            });
        }
        Ok((run_vars, layout))
    }

    /// The chunks of the counted variables: runs of whole variables that end at the first
    /// variable that makes `chunk_bits` bits (0 is [`CHUNK_BITS`]). A selection with no bits is
    /// one empty chunk, which still reads the clock. The chunks are a function of the selection.
    fn sample_chunks(&self, counted: &[usize], chunk_bits: usize) -> Vec<Chunk> {
        let target = if chunk_bits > 0 {
            chunk_bits
        } else {
            CHUNK_BITS
        };
        let mut chunks = Vec::new();
        let (mut from, mut bits, mut first_bit) = (0usize, 0usize, 0usize);
        for (i, &v) in counted.iter().enumerate() {
            bits += self.vars()[v].width() as usize;
            if bits >= target {
                chunks.push(Chunk {
                    vars: from..i + 1,
                    first_bit,
                });
                first_bit += bits;
                from = i + 1;
                bits = 0;
            }
        }
        if from < counted.len() || chunks.is_empty() {
            chunks.push(Chunk {
                vars: from..counted.len(),
                first_bit,
            });
        }
        chunks
    }

    /// The sampler of one chunk: the variables `vars` (counted) and the clock; and the signals
    /// of the chunk, sorted, which are the places its changes name.
    fn sampler(
        &self,
        vars: &[usize],
        first_bit: usize,
        opts: &SampleOptions,
        words: usize,
    ) -> Result<(Sampler, Vec<u32>), Diagnostic> {
        let clock = &self.vars()[opts.clock];
        let mut uniq: Vec<(u32, u32)> = vars
            .iter()
            .map(|&v| (self.vars()[v].signal(), self.vars()[v].width()))
            .collect();
        uniq.push((clock.signal(), 1));
        uniq.sort_unstable();
        uniq.dedup();
        let signals: Vec<u32> = uniq.iter().map(|&(s, _)| s).collect();
        let mut slots = Vec::with_capacity(uniq.len());
        let mut unique_bits = 0usize;
        for &(_, w) in &uniq {
            slots.push((unique_bits, w as usize));
            unique_bits += w as usize;
        }
        let slot_of = |sig: u32| signals.binary_search(&sig).unwrap_or(0);
        // The output bits of every unique bit, by counting and placing.
        let bits: usize = vars.iter().map(|&v| self.vars()[v].width() as usize).sum();
        let mut out_start: Vec<u32> = table(unique_bits + 1, 0u32)?;
        for &v in vars {
            let var = &self.vars()[v];
            let (base, _) = slots[slot_of(var.signal())];
            for p in 0..var.width() as usize {
                out_start[base + p + 1] += 1;
            }
        }
        for u in 0..unique_bits {
            out_start[u + 1] += out_start[u];
        }
        let mut out_idx: Vec<u32> = table(bits, 0u32)?;
        let mut fillp: Vec<u32> = out_start[..unique_bits].to_vec();
        let mut k = 0u32;
        for &v in vars {
            let var = &self.vars()[v];
            let (base, _) = slots[slot_of(var.signal())];
            for p in 0..var.width() as usize {
                let u = base + p;
                out_idx[fillp[u] as usize] = k;
                fillp[u] += 1;
                k += 1;
            }
        }
        drop(fillp);
        let s = Sampler {
            edge: opts.edge,
            words,
            begin: opts.begin.unwrap_or(0),
            end: opts.end,
            clock_slot: slot_of(clock.signal()),
            clock_shown: {
                let (b, _) = slots[slot_of(clock.signal())];
                out_start[b + 1] > out_start[b]
            },
            slots,
            out_start,
            out_idx,
            cur: table(unique_bits, State::Unset)?,
            since: table(unique_bits, 0u32)?,
            last_t: table(unique_bits, u64::MAX)?,
            step: Vec::new(),
            step_t: u64::MAX,
            clock_state: State::Unset,
            clock_off: false,
            pending: None,
            local: 0,
            block: SampleBlock {
                first_cycle: 0,
                cycles: 0,
                first_bit,
                bits,
                words,
                value: plane(bits * words)?,
                unknown: plane(bits * words)?,
            },
            cycle_base: 0,
            report: ChunkReport::default(),
            first_time: self.start_time(),
            out: std::collections::VecDeque::new(),
            failed: None,
        };
        Ok((s, signals))
    }
}

impl Sampler {
    /// The end of the pass: an edge that is pending completes if it is inside the window, and
    /// the last block, which may be partial, is complete.
    pub(crate) fn finish(&mut self, end: Option<u64>) {
        if let Some(tp) = self.pending.take()
            && end.is_none_or(|e| tp <= e)
        {
            self.complete();
        }
        self.flush();
    }
}

/// Gives every chunk the changes of the batch (in parallel, each on its own bits), completes
/// the pending edges at the last time of the batch, and delivers the blocks that every chunk
/// has.
fn apply_batch<F: FnMut(&SampleBlock)>(
    chunks: &mut [Sampler],
    batch: &mut Batch,
    on_block: &mut F,
) -> Result<(), Diagnostic> {
    if batch.recs.is_empty() {
        return Ok(());
    }
    let last = batch.recs.last().map_or(0, |r| r.t);
    let (recs, bytes) = (&batch.recs, &batch.bytes);
    chunks
        .par_iter_mut()
        .zip(batch.lists.par_iter())
        .for_each(|(s, list)| {
            for &(i, slot) in list {
                let r = recs[i as usize];
                match r.kind {
                    RecKind::Change { off, len } => {
                        s.change(
                            r.t,
                            slot as usize,
                            &bytes[off as usize..(off + len) as usize],
                        );
                    }
                    RecKind::Off => s.off(r.t),
                    RecKind::On => s.advance(r.t),
                }
            }
            s.advance(last);
        });
    batch.clear();
    if let Some(e) = chunks.iter_mut().find_map(|s| s.failed.take()) {
        return Err(e);
    }
    deliver(chunks, on_block);
    Ok(())
}

/// Delivers the blocks that every chunk has, in the order of the cycles, then the bits.
pub(crate) fn deliver<F: FnMut(&SampleBlock)>(chunks: &mut [Sampler], on_block: &mut F) {
    while chunks.iter().all(|c| !c.out.is_empty()) {
        for c in chunks.iter_mut() {
            if let Some(b) = c.out.pop_front() {
                on_block(&b);
            }
        }
    }
}
