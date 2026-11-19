//! Time at each value and transitions per bit, for a window of the trace.
//!
//! # Definitions
//!
//! The window is `[begin, end]` in ticks of the file. The value of a bit at `begin` is its last
//! value given at or before `begin`. A change at a time in `(begin, end]` is a transition when
//! the value differs from the one before. A change from a known value (0 or 1) to the other is
//! a transition; a change with X or Z at either end is a transition through X or Z (counted
//! apart, not in `transitions`). A value dumped again without a change is not a transition.
//! Several changes of a bit at one time are all counted: a glitch inside a time step is a
//! transition. The time of a value runs from its change to the next change (or to `end`). A
//! bit without a value for the first part of the window has that part as `unset`.
//! `zero + one + x + z + unset` is the length of the window for every bit.
//!
//! # Memory and parallelism
//!
//! The bits are split in chunks by their count. A chunk is one pass over the file (see
//! `stream`); the chunks run in parallel on a pool of `threads` threads. A VCD is text that
//! only one reader can parse in order, so every chunk parses the whole file and a pass costs
//! the time of a parse whatever its size; the number of chunks is therefore the number of
//! threads unless a chunk would hold more than [`MAX_CHUNK_BITS`] bits. A running pass holds
//! one copy of the header, a table of 4 bytes per signal of the file and one accumulator of
//! [`ACC_BYTES`] bytes per bit of its chunk; the accumulators of a finished chunk stay until
//! the join. So the peak is `threads` times (header plus table) plus, in proportion to the
//! answer and not to the trace, at most 184 bytes per selected bit at the join (the
//! accumulators, the joined bits and the result of the variables). The result does not depend
//! on the chunks: each bit is
//! accumulated alone, and the chunks are joined in order.

use rayon::prelude::*;
use sc_api::diag::Diagnostic;

use crate::codes::{WAV0111, WAV0113, WAV0114, WAV0115, WAV0116, WAV0118, WAV0119};
use crate::stream::{Flow, State, state_of};
use crate::wave::{VarKind, Wave};

/// The most bits of one chunk.
pub const MAX_CHUNK_BITS: usize = 1 << 20;
/// The fewest bits worth a pass of their own.
const MIN_CHUNK_BITS: usize = 1 << 12;
/// The size of the accumulator of one bit.
pub const ACC_BYTES: usize = std::mem::size_of::<Acc>();
/// How many names a message lists.
const NAMES: usize = 3;

/// The activity of one bit in the window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BitActivity {
    /// Ticks at 0.
    pub zero: u64,
    /// Ticks at 1.
    pub one: u64,
    /// Ticks at X.
    pub x: u64,
    /// Ticks at Z.
    pub z: u64,
    /// Ticks before the first value of the bit.
    pub unset: u64,
    /// Changes between 0 and 1.
    pub transitions: u64,
    /// Changes with X or Z at either end.
    pub xz_transitions: u64,
}

/// What a pass keeps per bit.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Acc {
    cur: State,
    last: u64,
    a: BitActivity,
}

impl Acc {
    fn new(begin: u64) -> Self {
        Self {
            cur: State::Unset,
            last: begin,
            a: BitActivity::default(),
        }
    }

    fn add_time(&mut self, until: u64) {
        let dt = until.saturating_sub(self.last);
        let slot = match self.cur {
            State::Zero => &mut self.a.zero,
            State::One => &mut self.a.one,
            State::X => &mut self.a.x,
            State::Z => &mut self.a.z,
            State::Unset => &mut self.a.unset,
        };
        *slot += dt;
    }

    #[inline]
    fn apply(&mut self, begin: u64, t: u64, v: State) {
        if t <= begin {
            self.cur = v;
            return;
        }
        self.add_time(t);
        if self.cur != State::Unset && self.cur != v {
            match (self.cur, v) {
                (State::Zero, State::One) | (State::One, State::Zero) => self.a.transitions += 1,
                _ => self.a.xz_transitions += 1,
            }
        }
        self.cur = v;
        self.last = t;
    }

    fn finish(mut self, end: u64) -> BitActivity {
        self.add_time(end);
        self.a
    }
}

/// The options of [`Wave::activity`].
#[derive(Clone, Copy, Debug)]
pub struct ActivityOptions {
    /// The begin of the window in ticks (default 0).
    pub begin: Option<u64>,
    /// The end of the window in ticks (default the end of the file).
    pub end: Option<u64>,
    /// The threads of the pool; 0 is one.
    pub threads: usize,
}

impl Default for ActivityOptions {
    fn default() -> Self {
        Self {
            begin: None,
            end: None,
            threads: 1,
        }
    }
}

/// Where the bits of a variable are in [`Activity::bits`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VarSpan {
    /// The index of the variable in [`Wave::vars`].
    pub var: usize,
    /// The index of its first bit (the least significant) in [`Activity::bits`].
    pub first: usize,
    /// The number of bits.
    pub width: u32,
}

/// The result of [`Wave::activity`].
#[derive(Clone, Debug)]
pub struct Activity {
    /// The begin of the window in ticks.
    pub begin: u64,
    /// The end of the window in ticks.
    pub end: u64,
    /// The counted variables in the order of the selection.
    pub vars: Vec<VarSpan>,
    /// The bits, variable after variable, each from the least significant bit.
    pub bits: Vec<BitActivity>,
    /// What was not counted or not exact, with its codes.
    pub diagnostics: Vec<Diagnostic>,
}

impl Activity {
    /// The bits of the variable at `span`.
    #[must_use]
    pub fn of(&self, span: &VarSpan) -> &[BitActivity] {
        &self.bits[span.first..span.first + span.width as usize]
    }
}

/// Cuts the sorted unique signals into chunks of about equal bit counts, between signals. The
/// number of chunks is `threads`, unless that would make chunks under `MIN_CHUNK_BITS` or over
/// `MAX_CHUNK_BITS`.
fn split_chunks(uniq: &[(u32, u32)], threads: usize) -> Vec<&[(u32, u32)]> {
    let total: usize = uniq.iter().map(|&(_, w)| w as usize).sum();
    let target = total
        .div_ceil(threads)
        .clamp(MIN_CHUNK_BITS, MAX_CHUNK_BITS);
    let mut chunks = Vec::new();
    let mut from = 0;
    let mut bits = 0usize;
    for (i, &(_, w)) in uniq.iter().enumerate() {
        bits += w as usize;
        if bits >= target {
            chunks.push(&uniq[from..=i]);
            from = i + 1;
            bits = 0;
        }
    }
    if from < uniq.len() {
        chunks.push(&uniq[from..]);
    }
    chunks
}

/// What a chunk gives back.
struct ChunkOut {
    acc: Vec<Acc>,
    /// The last time seen in the chunk.
    max_time: u64,
    /// Values of the other states of a nine state signal, and the first signal with one.
    other: u64,
    first_other: Option<u32>,
}

impl Wave {
    /// The activity of the bits of `vars` in the window of `opts`.
    ///
    /// A variable that is not a bit vector is not counted and has a diagnostic (see
    /// [`Wave::uncounted`]).
    ///
    /// # Errors
    ///
    /// `WAV0113` for a window that ends before it begins, `WAV0118` for an index not in the
    /// file, and the errors of a pass (`WAV0104`, `WAV0105`, `WAV0123`); the first of the
    /// chunks in order is given.
    pub fn activity(&self, vars: &[usize], opts: &ActivityOptions) -> Result<Activity, Diagnostic> {
        let mut diagnostics = Vec::new();
        for &v in vars {
            if v >= self.vars().len() {
                return Err(Diagnostic::new(
                    WAV0118,
                    format!("variable {v} of {} variables", self.vars().len()),
                ));
            }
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
        diagnostics.extend(self.uncounted(vars));

        // The counted variables, the unique signals among them (aliases share one), sorted.
        let counted: Vec<usize> = vars
            .iter()
            .copied()
            .filter(|&v| self.vars()[v].kind() == VarKind::Bits)
            .collect();
        let mut uniq: Vec<(u32, u32)> = counted
            .iter()
            .map(|&v| (self.vars()[v].signal(), self.vars()[v].width()))
            .collect();
        uniq.sort_unstable();
        uniq.dedup();
        let threads = opts.threads.max(1);
        let chunks = split_chunks(&uniq, threads);

        // With a window end and a known end of the file a pass stops after the window.
        let stop_after = opts.end.filter(|_| self.file_end.is_some());
        let (ok, regressions) = self.run_chunks(&chunks, begin, stop_after, threads)?;
        diagnostics.extend(regressions);

        let seen = ok.iter().map(|c| c.max_time).max().unwrap_or(0);
        let (end, note) = self.resolve_end(begin, opts.end, seen);
        diagnostics.extend(note);

        // Finish every bit and join the chunks in order.
        let mut other = 0u64;
        let mut first_other: Option<u32> = None;
        let mut unique_bits: Vec<BitActivity> =
            Vec::with_capacity(uniq.iter().map(|&(_, w)| w as usize).sum());
        for c in ok {
            other += c.other;
            first_other = match (first_other, c.first_other) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            unique_bits.extend(c.acc.into_iter().map(|a| a.finish(end)));
        }
        if other > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0111,
                format!(
                    "{other} values outside 0, 1, X, Z, counted as X, first in {}",
                    first_other.map_or_else(String::new, |s| self.signal_name(s))
                ),
            ));
        }
        let (spans, bits, unset) = self.expand(&counted, &uniq, &unique_bits);
        diagnostics.extend(unset);
        // WAV0119 is raised on opening; it is repeated here when the end was not known.
        if self.file_end.is_none() {
            diagnostics.push(Diagnostic::new(
                WAV0119,
                format!("the end of the trace is taken as its last change at {seen}"),
            ));
        }
        Ok(Activity {
            begin,
            end,
            vars: spans,
            bits,
            diagnostics,
        })
    }

    /// Runs the chunks on a pool of `threads` threads, with the scan of the time stamps as one
    /// more task. The first error of the chunks in order is given, with the others related.
    fn run_chunks(
        &self,
        chunks: &[&[(u32, u32)]],
        begin: u64,
        stop_after: Option<u64>,
        threads: usize,
    ) -> Result<(Vec<ChunkOut>, Option<Diagnostic>), Diagnostic> {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .build()
            .map_err(|e| Diagnostic::new(crate::codes::WAV0105, format!("thread pool: {e}")))?;
        let (outs, scan): (Vec<Result<ChunkOut, Diagnostic>>, _) = pool.install(|| {
            rayon::join(
                || {
                    chunks
                        .par_iter()
                        .map(|chunk| self.run_chunk(chunk, begin, stop_after))
                        .collect()
                },
                || self.time_regressions(),
            )
        });
        let regressions = scan?;
        let mut ok = Vec::with_capacity(outs.len());
        let mut errors: Vec<Diagnostic> = Vec::new();
        for o in outs {
            match o {
                Ok(c) => ok.push(c),
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() {
            let first = errors.remove(0);
            return Err(first.with_related(&errors));
        }
        Ok((ok, regressions))
    }

    /// The end of the window and the note about it, if any. The end of the file is the one
    /// found on opening, or the last change `seen` when there was none; a pass that stopped
    /// early saw nothing after the window.
    fn resolve_end(&self, begin: u64, asked: Option<u64>, seen: u64) -> (u64, Vec<Diagnostic>) {
        let mut notes = Vec::new();
        let file_end = self.file_end.map_or(seen, |e| e.max(seen));
        let end = match asked {
            Some(e) if self.file_end.is_some() && e > file_end => {
                notes.push(Diagnostic::new(
                    WAV0114,
                    format!(
                        "window end {e} is after the end of the file at {file_end}, taken as {file_end}"
                    ),
                ));
                file_end
            }
            Some(e) => e,
            None => file_end,
        };
        if begin >= file_end {
            notes.push(Diagnostic::new(
                WAV0115,
                format!(
                    "window begins at {begin}, the file ends at {file_end}: nothing is counted"
                ),
            ));
        }
        (end.max(begin), notes)
    }

    /// The bits of the counted variables from the bits of the unique signals, and the note
    /// about the bits that have no value for part of the window.
    fn expand(
        &self,
        counted: &[usize],
        uniq: &[(u32, u32)],
        unique_bits: &[BitActivity],
    ) -> (Vec<VarSpan>, Vec<BitActivity>, Option<Diagnostic>) {
        let mut offsets: Vec<(u32, usize)> = Vec::with_capacity(uniq.len());
        let mut o = 0usize;
        for &(s, w) in uniq {
            offsets.push((s, o));
            o += w as usize;
        }
        let mut spans = Vec::with_capacity(counted.len());
        let mut out_bits: Vec<BitActivity> = Vec::with_capacity(
            counted
                .iter()
                .map(|&v| self.vars()[v].width() as usize)
                .sum(),
        );
        let mut unset_bits = 0usize;
        let mut unset_names: Vec<String> = Vec::new();
        for &v in counted {
            let var = &self.vars()[v];
            let off = offsets
                .binary_search_by_key(&var.signal(), |&(s, _)| s)
                .map_or(0, |i| offsets[i].1);
            let first = out_bits.len();
            let slice = &unique_bits[off..off + var.width() as usize];
            out_bits.extend_from_slice(slice);
            let n = slice.iter().filter(|a| a.unset > 0).count();
            if n > 0 {
                unset_bits += n;
                if unset_names.len() < NAMES {
                    unset_names.push(self.full_file_name(v));
                }
            }
            spans.push(VarSpan {
                var: v,
                first,
                width: var.width(),
            });
        }
        let note = (unset_bits > 0).then(|| {
            Diagnostic::new(
                WAV0116,
                format!(
                    "{unset_bits} bits have no value for part of the window, first in {}",
                    unset_names.join(", ")
                ),
            )
        });
        (spans, out_bits, note)
    }

    /// One pass for `chunk`, a list of unique signals with their widths, sorted.
    fn run_chunk(
        &self,
        chunk: &[(u32, u32)],
        begin: u64,
        stop_after: Option<u64>,
    ) -> Result<ChunkOut, Diagnostic> {
        let signals: Vec<u32> = chunk.iter().map(|&(s, _)| s).collect();
        let mut offs: Vec<usize> = Vec::with_capacity(chunk.len());
        let mut n = 0usize;
        for &(_, w) in chunk {
            offs.push(n);
            n += w as usize;
        }
        let mut acc = vec![Acc::new(begin); n];
        let mut max_time = 0u64;
        let mut other = 0u64;
        let mut first_other: Option<u32> = None;
        self.pass(&signals, |t, i, bv| {
            if let Some(stop) = stop_after
                && t > stop
            {
                return Flow::Stop;
            }
            max_time = max_time.max(t);
            let w = chunk[i].1 as usize;
            let base = offs[i];
            for (p, bit) in bv.iter_lsb_to_msb().take(w).enumerate() {
                let (s, is_other) = state_of(u8::from(bit));
                if is_other {
                    other += 1;
                    first_other = Some(first_other.map_or(chunk[i].0, |f| f.min(chunk[i].0)));
                }
                acc[base + p].apply(begin, t, s);
            }
            Flow::Continue
        })?;
        Ok(ChunkOut {
            acc,
            max_time,
            other,
            first_other,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_the_ones_of_the_docs() {
        assert_eq!(std::mem::size_of::<BitActivity>(), 56);
        assert_eq!(ACC_BYTES, 72);
    }
}
