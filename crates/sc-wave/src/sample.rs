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
//! value at time 0 is the initial level of the clock. A first value at a later time, or the
//! first one after the dump was off, that goes to the level an edge of the chosen kind goes to
//! (1 for rising, 0 for falling, either for both) is counted and reported (`WAV0150`), so a
//! missed first cycle is never silent.
//!
//! # Memory and parallelism
//!
//! The bits are cut into chunks of whole variables, by bit count (at most [`MAX_CHUNK_BITS`],
//! at least [`MIN_CHUNK_BITS_VCD`] or [`MIN_CHUNK_BITS_FST`], about one per thread of the pool of the caller). Every chunk
//! is one pass over the file for its own signals and the clock, run in parallel; its cycles
//! come from the same clock, so every chunk has the same cycles. A VCD is parsed once per
//! chunk (the parse is serial and the chunks run side by side, so the work is the parse times
//! the chunks); an FST loads only the data of the chunk's signals. A pass fills the words of a
//! bit with runs: a change of a bit ends the run of its old value, and the run is written
//! with masks over whole words (`64 * words` cycles per block), so the work is per change and
//! per word, not per cycle and bit. A chunk holds 13 bytes of state per bit, the two planes of
//! one block (`16 * words` bytes per bit) and 8 bytes per output bit to find its
//! bits; its peak is `bits * (21 + 16 * words)` bytes plus the data of its signals, and the
//! call holds at most one chunk per thread at once.
//!
//! The blocks are handed to `on_block` from the threads of the pool, so `on_block` is `Fn` and
//! `Sync`. The order of the calls differs between runs; the blocks do not: a block is named by
//! `first_cycle` and `first_bit`, and the blocks of one chunk come in cycle order.

use rayon::prelude::*;
use sc_api::diag::Diagnostic;

use crate::activity::threads;
use crate::codes::{WAV0111, WAV0118, WAV0120, WAV0121, WAV0122, WAV0142, WAV0145, WAV0150};
use crate::stream::{Ev, Flow, State};
use crate::wave::{VarKind, Wave};

/// The most words per bit of a block (a larger request is this many).
pub const MAX_WORDS: usize = 1 << 20;
/// The most bits of one chunk.
pub const MAX_CHUNK_BITS: usize = 1 << 16;
/// The fewest bits of a chunk of a VCD: every chunk parses the whole file, so a chunk must hold
/// enough bits for its share of the work to be more than a parse.
pub const MIN_CHUNK_BITS_VCD: usize = 1 << 14;
/// The fewest bits of a chunk of an FST: a pass loads only the data of its signals.
pub const MIN_CHUNK_BITS_FST: usize = 64;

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
    /// The bits of a chunk (a run of whole variables, at most this many bits unless one
    /// variable is wider); 0 chooses it from the threads and the format. A small value cuts a
    /// small file for tests.
    pub chunk_bits: usize,
}

/// A block of sampled cycles for a range of bits.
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
    /// What was not exact, with its codes.
    pub diagnostics: Vec<Diagnostic>,
}

/// What one chunk found.
#[derive(Default)]
struct ChunkReport {
    cycles: u64,
    unknown_samples: u64,
    clock_unknown_changes: u64,
    clock_first_values: u64,
    /// Values of the other states of a nine state signal (FST), and the first signal.
    other: u64,
    first_other: Option<u32>,
    /// Notes of the pass (a VCD: identifier codes that no variable declares).
    notes: Vec<Diagnostic>,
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

/// The state of one chunk: its unique bits and its blocks.
struct Sampler<'a, F: Fn(&SampleBlock)> {
    edge: Edge,
    words: usize,
    begin: u64,
    end: Option<u64>,
    /// Position in the pass of the clock signal.
    clock_slot: usize,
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
    on_block: &'a F,
}

#[allow(
    clippy::cast_possible_truncation,
    reason = "cycles of a block are at most 64 * MAX_WORDS and bits of a chunk are below 2^32 (checked)"
)]
impl<F: Fn(&SampleBlock)> Sampler<'_, F> {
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
        (self.on_block)(&self.block);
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
    fn advance(&mut self, t: u64) {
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
    fn change(&mut self, t: u64, slot: usize, bv: &[u8]) {
        self.advance(t);
        if t != self.step_t {
            self.step.clear();
            self.step_t = t;
        }
        let (base, width) = self.slots[slot];
        if slot == self.clock_slot {
            self.clock(t, State::of(bv[0]));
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

    /// The clock changes to `new` at `t`.
    fn clock(&mut self, t: u64, new: State) {
        let old = self.clock_state;
        let (rising, falling) = (self.edge != Edge::Falling, self.edge != Edge::Rising);
        let edge = match (old, new) {
            (State::Zero, State::One) => rising,
            (State::One, State::Zero) => falling,
            (State::Unset, State::One) => {
                // The value at time 0 is the initial level, not a change.
                self.report.clock_first_values += u64::from(rising && (t > 0 || self.clock_off));
                false
            }
            (State::Unset, State::Zero) => {
                self.report.clock_first_values += u64::from(falling && (t > 0 || self.clock_off));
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
    fn off(&mut self, t: u64) {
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

impl Wave {
    /// Samples the bits of `vars` at the edges of the clock, calling `on_block` for every full
    /// block and for the last partial one of each chunk of bits (see the module docs for the
    /// chunks, the order and the threads).
    ///
    /// # Errors
    ///
    /// `WAV0121` for a clock that is not a variable of one bit, `WAV0118` for an index not in
    /// the file, `WAV0145` for more than 2^32 bits, `WAV0142` when the memory for a chunk is not
    /// available, and the errors of a pass (`WAV0104`, `WAV0123`, `WAV0146`, `WAV0148` for an
    /// FST; `WAV0134` to `WAV0137`, `WAV0140`, `WAV0141`, `WAV0144` for a VCD).
    #[allow(
        clippy::too_many_lines,
        reason = "one call: checks, chunks, merge and notes"
    )]
    pub fn sample<F: Fn(&SampleBlock) + Sync>(
        &self,
        vars: &[usize],
        opts: &SampleOptions,
        on_block: F,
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
        let mut diagnostics = self.uncounted(vars);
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
        let chunks = self.sample_chunks(&counted, total, opts.chunk_bits);
        let words = opts.words.clamp(1, MAX_WORDS);
        let results: Vec<Result<ChunkReport, Diagnostic>> = chunks
            .par_iter()
            .map(|c| {
                self.sample_chunk(
                    &counted[c.vars.clone()],
                    c.first_bit,
                    opts,
                    words,
                    &on_block,
                )
            })
            .collect();
        let mut ok: Vec<ChunkReport> = Vec::with_capacity(results.len());
        let mut errors: Vec<Diagnostic> = Vec::new();
        for r in results {
            match r {
                Ok(c) => ok.push(c),
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() {
            let first = errors.remove(0);
            return Err(if errors.is_empty() {
                first
            } else {
                first.with_related(&errors)
            });
        }
        // Every chunk saw the same clock: the cycles and the clock counts are those of the
        // first.
        let (cycles, unknown_changes, first_values) = ok.first().map_or((0, 0, 0), |c| {
            (c.cycles, c.clock_unknown_changes, c.clock_first_values)
        });
        let mut report = SampleReport {
            cycles,
            bits: total,
            unknown_samples: ok.iter().map(|c| c.unknown_samples).sum(),
            clock_unknown_changes: unknown_changes,
            clock_first_values: first_values,
            diagnostics: Vec::new(),
        };
        if let Some(c) = ok.first_mut() {
            diagnostics.append(&mut c.notes);
        }
        let other: u64 = ok.iter().map(|c| c.other).sum();
        if other > 0 {
            let first = ok.iter().filter_map(|c| c.first_other).min();
            diagnostics.push(Diagnostic::new(
                WAV0111,
                format!(
                    "{other} values outside 0, 1, X, Z, counted as X, first in {}",
                    first.map_or_else(String::new, |s| self.signal_name(s))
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
                    "clock {} got a value from no value {} times, at the level of an edge: it is no edge, as no earlier level is known",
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

    /// The chunks of the counted variables: runs of whole variables of about `total / threads`
    /// bits, between the least and the most bits of a chunk. A selection with no bits is one
    /// empty chunk, which still reads the clock.
    fn sample_chunks(&self, counted: &[usize], total: usize, chunk_bits: usize) -> Vec<Chunk> {
        let min = match self.format() {
            crate::wave::Format::Vcd => MIN_CHUNK_BITS_VCD,
            crate::wave::Format::Fst => MIN_CHUNK_BITS_FST,
        };
        let target = if chunk_bits > 0 {
            chunk_bits
        } else {
            total.div_ceil(threads()).clamp(min, MAX_CHUNK_BITS)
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

    /// One pass for a chunk: the variables `vars` (counted) and the clock.
    fn sample_chunk<F: Fn(&SampleBlock) + Sync>(
        &self,
        vars: &[usize],
        first_bit: usize,
        opts: &SampleOptions,
        words: usize,
        on_block: &F,
    ) -> Result<ChunkReport, Diagnostic> {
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
        let mut s = Sampler {
            edge: opts.edge,
            words,
            begin: opts.begin.unwrap_or(0),
            end: opts.end,
            clock_slot: slot_of(clock.signal()),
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
            on_block,
        };
        let end = s.end;
        let out = self.pass(&signals, |t, ev| {
            if end.is_some_and(|e| t > e) {
                return Flow::Stop;
            }
            match ev {
                Ev::Change { slot, states } => s.change(t, slot, states),
                Ev::Off => s.off(t),
                Ev::On => s.advance(t),
            }
            Flow::Continue
        })?;
        if let Some(tp) = s.pending.take()
            && s.end.is_none_or(|e| tp <= e)
        {
            s.complete();
        }
        s.flush();
        s.report.other = out.other;
        s.report.first_other = out.first_other;
        s.report.notes = out.diagnostics;
        Ok(s.report)
    }
}

/// A run of counted variables sampled by one pass.
struct Chunk {
    vars: std::ops::Range<usize>,
    first_bit: usize,
}
