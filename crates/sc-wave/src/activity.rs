//! Time at each value and toggles per bit, for a window of the trace.
//!
//! # Definitions
//!
//! The window is `[begin, end]` in ticks of the file. A bit has one of five states at a tick:
//! 0, 1, X, Z, or `unset` (no value). The time of a state runs from its change to the next
//! change, or to `end`; `zero + one + x + z + unset` is the length of the window for every bit.
//!
//! - **Which changes count.** The value of a bit at `begin` is its last value given at or before
//!   `begin`; such a change is no toggle and has no time. A change at a time in `(begin, end]`
//!   counts, a change at `end` included (it has no time after it). A change after `end` is
//!   dropped, whether or not the end of the file is known. Several changes of a bit at one time
//!   all count. A value given again without a change is nothing.
//! - **Unset.** A bit is `unset` before its first value and while the dump is off (`$dumpoff`
//!   of a VCD, a blackout of an FST). The values that a `$dumpoff` command lists are not read:
//!   they say that dumping stopped, not that the variables are X. The time is unobserved, as
//!   before the first value, and it is not X time. A dump off forgets the known value: the
//!   value before the off is not carried over it, so 1, off, 0 and 1, off, X, 0 make no toggle
//!   and no excursion, and a value that ends the off is no toggle.
//! - **Toggles.** `transitions` counts the changes from 0 to 1 and from 1 to 0, and the changes
//!   from a known value to the other known value across X or Z (0, X, 1 is one). The toggle is
//!   counted at the change that completes it, so one that began before `begin` counts when it
//!   ends in the window. `excursions` counts the changes back to the same known value after X
//!   or Z (0, X, 0 is one), a field of its own. A bit that has no known value before X or Z has
//!   neither. `xz_transitions` counts every change with X or Z at either end, apart from both.
//! - **SAIF.** In terms of Annex I of IEEE Std 1801-2018 (p. 522): `T0 = zero`, `T1 = one`,
//!   `TX = x + unset`, `TZ = z`, `TC = transitions`. The annex defines TX as the time the
//!   object has an unknown value; the time before the first value and the time of a dump off
//!   (unobserved) is such time, so it goes to TX, and `T0 + T1 + TX + TZ` is the length of the
//!   window. The probability `T1 / (T0 + T1)` and the density `TC / duration` do not use it.
//!   The annex defines TC as the number of 0 to 1 and 1 to 0 transitions and says nothing about
//!   X or Z (counting across X or Z is a convention of this crate). It defines IG as inertial
//!   glitch edges, which a trace of values cannot show: `excursions` is not IG and has no SAIF
//!   field.
//!
//! # Memory and parallelism
//!
//! A VCD is read in byte ranges of the body, in parallel on the pool of the caller (the global
//! pool unless the call runs inside `ThreadPool::install`). A range starts at a line that starts
//! a time stamp, and its bits keep the state the join needs (see `acc`), so the result is the
//! one of a single read of the file for any cut. If a range finds an error, ends inside a
//! command, or starts with a time stamp below the end of the range before it, the whole body
//! is read again by one range: the result and its errors are those of a serial read.
//!
//! The first range holds one cell of [`CELL_BYTES`] bytes per selected bit; it is the
//! accumulator. Every other range holds cells only for the signals its bytes change: a table of
//! 4 bytes per declared identifier code (zero pages stay untouched until used) and
//! [`CELL_BYTES`] per bit of a touched signal, which is at most the bits of the selection and at
//! most a third of the bytes of the range (a change takes at least three bytes). A `$dumpoff`
//! is kept for the signals not touched yet as its first and last time, so it costs nothing per
//! bit. The ranges of a batch are joined into the accumulator in file order, in parallel over
//! stripes of whole signals. The number of ranges in flight is the threads, or fewer when the
//! worst case of one range (4 bytes per declared code, and for each of at most a third of its
//! bytes, a touched signal and bit with the room that a growing vector keeps), times that
//! number, is over [`RANGE_BUDGET`]. So the peak is the
//! accumulator, the result (64 bytes per selected bit, built after the ranges), the table of the
//! identifier codes, and at most `RANGE_BUDGET` plus one read window of 1 MiB per range in
//! flight; nothing grows with the length of the trace. An FST is read in chunks of bits, one
//! pass per chunk, in parallel, each pass reading only the data of its signals (see `stream`
//! and `fst`); a chunk holds one cell per bit and the sections of its signals. The chunks do not
//! depend on the threads, so the errors of an FST read and their order do not either.
//!
use rayon::prelude::*;
use sc_api::diag::Diagnostic;

use crate::acc::Cell;
use crate::codes::{
    WAV0111, WAV0113, WAV0114, WAV0115, WAV0116, WAV0118, WAV0119, WAV0139, WAV0142,
};
use crate::stream::{Ev, Flow, State, undeclared_note};
use crate::vcd::body::{self, ScanInfo, Sink};
use crate::wave::{VarKind, Wave, errors_of, find_stamp_line};

/// The threads of the pool the call runs in (the global pool unless the call is inside
/// `ThreadPool::install`): the size of batches and chunks. A result never depends on it.
#[allow(
    clippy::disallowed_methods,
    reason = "sizing batches by the pool; the results do not depend on it"
)]
pub(crate) fn threads() -> usize {
    rayon::current_num_threads().max(1)
}

/// The bits of one chunk of an FST read (it ends at the first signal that reaches it).
pub const CHUNK_BITS: usize = 1 << 14;
/// The size of the state of one bit while it is read.
pub const CELL_BYTES: usize = std::mem::size_of::<Cell>();
/// How many names a message lists.
const NAMES: usize = 3;
/// The smallest and the largest byte range of a parallel scan of a VCD.
const MIN_RANGE: u64 = 1 << 20;
const MAX_RANGE: u64 = 8 << 20;
/// The most memory the ranges in flight may hold in their cells, in the worst case.
pub const RANGE_BUDGET: usize = 2 << 30;
/// The bits of one stripe of the join of the ranges.
const STRIPE_BITS: usize = 1 << 12;
/// How far from the target a range may start to find a line with a time stamp.
const SEARCH: u64 = 4 << 20;
/// A signal that is not selected.
const NO_SLOT: u32 = u32::MAX;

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
    /// Toggles: changes between 0 and 1, also across X or Z (0, X, 1 is one).
    pub transitions: u64,
    /// Excursions through X or Z that return to the value they left (0, X, 0 is one).
    pub excursions: u64,
    /// Changes with X or Z at either end.
    pub xz_transitions: u64,
}

/// The options of [`Wave::activity`].
#[derive(Clone, Copy, Debug, Default)]
pub struct ActivityOptions {
    /// The begin of the window in ticks (default 0).
    pub begin: Option<u64>,
    /// The end of the window in ticks (default the end of the file).
    pub end: Option<u64>,
    /// The size of the byte ranges of a VCD read; 0 chooses it from the size of the file and
    /// the threads. A small value cuts a small file for tests.
    pub range_bytes: usize,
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

/// Cuts the sorted unique signals into chunks of `CHUNK_BITS` bits, between signals. The chunks
/// are a function of the signals only, never of the threads.
fn split_chunks(uniq: &[(u32, u32)]) -> Vec<&[(u32, u32)]> {
    let target = CHUNK_BITS;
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

/// `n` cells that start at `begin` (`first`) or as a range, or `WAV0142`.
fn cells(n: usize, first: bool, begin: u64) -> Result<Vec<Cell>, Diagnostic> {
    let mut v: Vec<Cell> = Vec::new();
    v.try_reserve_exact(n).map_err(|_| {
        Diagnostic::new(
            WAV0142,
            format!(
                "{} bytes for the {n} bits of the read are not available",
                n.saturating_mul(CELL_BYTES)
            ),
        )
    })?;
    v.resize(
        n,
        if first {
            Cell::new(begin)
        } else {
            Cell::range()
        },
    );
    Ok(v)
}

/// The variables of a result, their bits and the note about the bits without a value.
type Expanded = (Vec<VarSpan>, Vec<BitActivity>, Option<Diagnostic>);

/// The bits of a read: cells that wait for the end of the window (a VCD), or bits that are
/// finished (an FST, whose window end is known before the read).
enum Done {
    Cells(Vec<Cell>),
    Bits(Vec<BitActivity>),
}

/// What the read of the values gives, for a VCD or an FST.
struct Run {
    /// The state of every bit of the unique signals, in order.
    cells: Done,
    /// The last time seen.
    seen: u64,
    /// Values of the other states of a nine state signal (FST), and the first signal.
    other: u64,
    first_other: Option<u32>,
    notes: Vec<Diagnostic>,
    /// `$dumpoff` and `$dumpon` commands (VCD).
    dumps: Vec<(bool, u64)>,
}

/// The cells of the signals a range touched.
struct Sparse {
    /// Per declared signal: the index of its first cell plus one, 0 when it is not touched.
    local: Vec<u32>,
    touched: Vec<Touched>,
    cells: Vec<Cell>,
    /// The first and the last `$dumpoff` time seen: a signal touched later had them first.
    pending_off: Option<(u64, u64)>,
    /// The bytes asked when the memory was not available.
    failed: Option<usize>,
}

/// A signal touched by a range: its first bit among the selected bits, its width and the index
/// of its first cell in [`Sparse::cells`].
#[derive(Clone, Copy)]
struct Touched {
    first: u32,
    width: u32,
    local: u32,
}

/// The state of a range: one cell per selected bit for the range that begins the file, cells
/// of the touched signals for the others.
enum Store {
    Dense(Vec<Cell>),
    Sparse(Sparse),
}

/// What a range gives to the join.
enum RangeCells {
    Dense(Vec<Cell>),
    /// The touched signals sorted by their first bit, their cells, and the cell of a bit that
    /// the range did not touch when the range had a `$dumpoff` (its head is the off).
    Sparse(Vec<Touched>, Vec<Cell>, Option<Cell>),
}

/// The sink of one range of a VCD for activity.
struct ActSink<'a> {
    slots: &'a [u32],
    widths: &'a [crate::vcd::header::Sig],
    store: Store,
    begin: u64,
    end: Option<u64>,
    t: u64,
}

impl ActSink<'_> {
    /// The cells of a range, or the bytes that were not available.
    fn finish(self) -> Result<RangeCells, usize> {
        match self.store {
            Store::Dense(c) => Ok(RangeCells::Dense(c)),
            Store::Sparse(mut sp) => {
                if let Some(b) = sp.failed {
                    return Err(b);
                }
                sp.touched.sort_unstable_by_key(|t| t.first);
                let off = sp.pending_off.map(|(a, b)| off_cell(self.begin, a, b));
                Ok(RangeCells::Sparse(sp.touched, sp.cells, off))
            }
        }
    }
}

impl Sink for ActSink<'_> {
    fn time(&mut self, t: u64) -> Flow {
        self.t = t;
        if self.end.is_some_and(|e| t > e) {
            Flow::Stop
        } else {
            Flow::Continue
        }
    }

    #[inline]
    fn change(&mut self, sig: u32, states: &[u8]) -> Flow {
        let base = self.slots[sig as usize];
        if base == NO_SLOT {
            return Flow::Continue;
        }
        let (begin, t) = (self.begin, self.t);
        match &mut self.store {
            Store::Dense(cells) => {
                let base = base as usize;
                for (i, &s) in states.iter().enumerate() {
                    cells[base + i].event(begin, t, State::of(s));
                }
            }
            Store::Sparse(sp) => {
                let w = self.widths[sig as usize].size as usize;
                let first = match sp.local[sig as usize] {
                    0 => {
                        let Some(local) = sp.touch(sig, base, w, begin) else {
                            return Flow::Stop;
                        };
                        local
                    }
                    l => l as usize - 1,
                };
                for (i, &s) in states.iter().take(w).enumerate() {
                    sp.cells[first + i].event(begin, t, State::of(s));
                }
            }
        }
        Flow::Continue
    }

    fn dump(&mut self, off: bool, t: u64) -> Flow {
        if off {
            if self.end.is_some_and(|e| t > e) {
                return Flow::Stop;
            }
            let begin = self.begin;
            match &mut self.store {
                Store::Dense(cells) => {
                    for c in cells {
                        c.off(begin, t);
                    }
                }
                Store::Sparse(sp) => {
                    for c in &mut sp.cells {
                        c.off(begin, t);
                    }
                    sp.pending_off = Some(match sp.pending_off {
                        None => (t, t),
                        Some((a, _)) => (a, t),
                    });
                }
            }
        }
        Flow::Continue
    }
}

/// The cell of a bit of a range that was off at `first` and `last` and had no change.
fn off_cell(begin: u64, first: u64, last: u64) -> Cell {
    let mut cell = Cell::range();
    cell.off(begin, first);
    if last != first {
        cell.off(begin, last);
    }
    cell
}

impl Sparse {
    /// Starts the cells of signal `sig` (`w` bits from selected bit `first`) as the range saw
    /// them: with the `$dumpoff` commands so far. `None` when the memory is not available.
    fn touch(&mut self, sig: u32, first: u32, w: usize, begin: u64) -> Option<usize> {
        if self.cells.try_reserve(w).is_err() || self.touched.try_reserve(1).is_err() {
            self.failed = Some(w.saturating_mul(CELL_BYTES));
            return None;
        }
        let local = self.cells.len();
        let cell = self
            .pending_off
            .map_or_else(Cell::range, |(a, b)| off_cell(begin, a, b));
        self.cells.extend(std::iter::repeat_n(cell, w));
        self.local[sig as usize] = u32::try_from(local + 1).unwrap_or(u32::MAX);
        self.touched.push(Touched {
            first,
            width: u32::try_from(w).unwrap_or(u32::MAX),
            local: u32::try_from(local).unwrap_or(u32::MAX),
        });
        Some(local)
    }
}

/// `n` zero entries, or `WAV0142`.
fn zeroed(n: usize) -> Result<Vec<u32>, Diagnostic> {
    let mut v: Vec<u32> = Vec::new();
    v.try_reserve_exact(n).map_err(|_| {
        Diagnostic::new(
            WAV0142,
            format!(
                "{} bytes for the table of the signals of a range are not available",
                n.saturating_mul(4)
            ),
        )
    })?;
    v.resize(n, 0);
    Ok(v)
}

/// A range of the join: the touched signals, their cells and the cell of the others.
type SparseRange<'a> = (&'a [Touched], &'a [Cell], Option<Cell>);

/// Joins the ranges of `sparse` (in file order) into `acc`, in parallel over stripes of whole
/// signals: a bit is joined by one thread, ranges in order, so the result is the serial one.
fn join_sparse(acc: &mut [Cell], uniq: &[(u32, u32)], begin: u64, sparse: &[SparseRange<'_>]) {
    if sparse.is_empty() {
        return;
    }
    // Stripes: runs of whole signals of at least STRIPE_BITS bits, as (first bit, cells).
    let mut parts: Vec<(usize, &mut [Cell])> = Vec::new();
    let mut rest: &mut [Cell] = acc;
    let (mut lo, mut bits) = (0usize, 0usize);
    for &(_, w) in uniq {
        bits += w as usize;
        if bits >= STRIPE_BITS {
            let (head, tail) = rest.split_at_mut(bits);
            parts.push((lo, head));
            rest = tail;
            lo += bits;
            bits = 0;
        }
    }
    if !rest.is_empty() {
        parts.push((lo, rest));
    }
    parts.par_iter_mut().for_each(|(lo, slice)| {
        let (lo, hi) = (*lo, *lo + slice.len());
        for &(touched, cells, off) in sparse {
            let a = touched.partition_point(|t| (t.first as usize) < lo);
            let b = touched.partition_point(|t| (t.first as usize) < hi);
            match off {
                None => {
                    for t in &touched[a..b] {
                        for i in 0..t.width as usize {
                            slice[t.first as usize - lo + i]
                                .join(begin, &cells[t.local as usize + i]);
                        }
                    }
                }
                Some(off) => {
                    // A range with a `$dumpoff`: a bit it did not touch was off too.
                    let (mut bit, mut next) = (lo, a);
                    while bit < hi {
                        if next < b && touched[next].first as usize == bit {
                            let t = touched[next];
                            for i in 0..t.width as usize {
                                slice[bit - lo + i].join(begin, &cells[t.local as usize + i]);
                            }
                            bit += t.width as usize;
                            next += 1;
                        } else {
                            slice[bit - lo].join(begin, &off);
                            bit += 1;
                        }
                    }
                }
            }
        }
    });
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
    /// file, `WAV0142` when the memory for the bits is not available, the errors of the values
    /// of a VCD (`WAV0134` to `WAV0137`, `WAV0140`, `WAV0141`, `WAV0144`) and the errors of a
    /// pass over an FST (`WAV0104`, `WAV0123`, `WAV0146`, `WAV0148`).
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
        let threads = threads();

        let run = match self.format() {
            crate::wave::Format::Vcd => self.vcd_run(&uniq, begin, opts, threads)?,
            crate::wave::Format::Fst => {
                // The end of the file is in the header, and no change is after it (the
                // reader checks the time table of every section against it).
                let (end, _) = self.resolve_end(begin, opts.end, 0);
                self.fst_run(&uniq, begin, opts, end)?
            }
        };
        diagnostics.extend(run.notes);

        let (end, note) = self.resolve_end(begin, opts.end, run.seen);
        diagnostics.extend(note);
        diagnostics.extend(dump_note(&run.dumps, begin, end));

        // Finish every bit.
        let unique_bits: Vec<BitActivity> = match run.cells {
            Done::Bits(b) => b,
            Done::Cells(cells) => {
                let mut out: Vec<BitActivity> = Vec::new();
                out.try_reserve_exact(cells.len()).map_err(|_| {
                    Diagnostic::new(
                        WAV0142,
                        format!(
                            "{} bytes for the result are not available",
                            cells.len() * std::mem::size_of::<BitActivity>()
                        ),
                    )
                })?;
                out.extend(cells.into_iter().map(|c| c.finish(end)));
                out
            }
        };
        if run.other > 0 {
            diagnostics.push(Diagnostic::new(
                WAV0111,
                format!(
                    "{} values outside 0, 1, X, Z, counted as X, first in {}",
                    run.other,
                    run.first_other
                        .map_or_else(String::new, |s| self.signal_name(s))
                ),
            ));
        }
        let (spans, bits, unset) = self.expand(&counted, &uniq, &unique_bits)?;
        diagnostics.extend(unset);
        // WAV0119 is raised on opening; it is repeated here when the end was not known.
        if self.end_time().is_none() {
            diagnostics.push(Diagnostic::new(
                WAV0119,
                format!(
                    "the end of the trace is taken as its last time stamp at {}",
                    run.seen
                ),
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

    /// The read of a VCD in byte ranges.
    #[allow(
        clippy::too_many_lines,
        reason = "one scan: ranges, joins and the serial fallback"
    )]
    fn vcd_run(
        &self,
        uniq: &[(u32, u32)],
        begin: u64,
        opts: &ActivityOptions,
        threads: usize,
    ) -> Result<Run, Diagnostic> {
        let v = self.vcd_info();
        let n: usize = uniq.iter().map(|&(_, w)| w as usize).sum();
        let mut slots = vec![NO_SLOT; v.sigs.len()];
        let mut off = 0u32;
        for &(sig, w) in uniq {
            slots[sig as usize] = off;
            off = off.saturating_add(w);
        }
        let ranges = self.plan_ranges(threads, opts.range_bytes)?;
        let one_range = |s: u64, e: u64| -> Result<(RangeCells, ScanInfo), Diagnostic> {
            let store = if s == v.body_offset {
                Store::Dense(cells(n, true, begin)?)
            } else {
                Store::Sparse(Sparse {
                    local: zeroed(v.sigs.len())?,
                    touched: Vec::new(),
                    cells: Vec::new(),
                    pending_off: None,
                    failed: None,
                })
            };
            let mut sink = ActSink {
                slots: &slots,
                widths: &v.sigs,
                store,
                begin,
                end: opts.end,
                t: 0,
            };
            let info = body::scan(&self.src, &v.ids, &v.sigs, s, e, e == v.len, &mut sink)?;
            let cells = sink.finish().map_err(|bytes| {
                Diagnostic::new(
                    WAV0142,
                    format!("{bytes} bytes for the cells of a range of the read are not available"),
                )
            })?;
            Ok((cells, info))
        };
        // Ranges in flight: the threads, or fewer when the worst case of one range is large.
        let longest = ranges.iter().map(|&(s, e)| e - s).max().unwrap_or(0);
        // A change takes at least three bytes, so a range touches at most `longest / 3`
        // signals and bits; the vectors of its cells may hold twice what they use.
        let touched = usize::try_from(longest / 3).unwrap_or(usize::MAX);
        let worst = v
            .sigs
            .len()
            .saturating_mul(4)
            .saturating_add(
                v.sigs
                    .len()
                    .min(touched)
                    .saturating_mul(2 * std::mem::size_of::<Touched>()),
            )
            .saturating_add(n.min(touched).saturating_mul(2 * CELL_BYTES))
            .max(1);
        let batch = threads.min((RANGE_BUDGET / worst).max(1));

        let mut acc: Option<Vec<Cell>> = None;
        let mut infos: Vec<ScanInfo> = Vec::new();
        let mut serial = false;
        'waves: for (w, wave) in ranges.chunks(batch).enumerate() {
            let results: Vec<_> = wave.par_iter().map(|&(s, e)| one_range(s, e)).collect();
            let mut cs_list = Vec::with_capacity(results.len());
            let mut info_list = Vec::with_capacity(results.len());
            for r in results {
                let (c, i) = r?;
                cs_list.push(c);
                info_list.push(i);
            }
            // The checks of the cut, in file order.
            let mut prev_max = infos.iter().filter_map(|i| i.max_stamp).max();
            for (k, info) in info_list.iter().enumerate() {
                let is_last = w * batch + k + 1 == ranges.len();
                let regress = matches!(
                    (prev_max, info.first_stamp),
                    (Some(m), Some((t, _))) if t < m
                );
                if !info.errors.is_empty()
                    || (!is_last && !info.stopped && !info.idle_end)
                    || regress
                {
                    serial = true;
                    break 'waves;
                }
                prev_max = prev_max.max(info.max_stamp);
            }
            // A range that stopped at the end of the window saw the last stamp that counts; the
            // ranges after it in the batch hold nothing the serial read would have seen.
            let stop_at = info_list.iter().position(|i| i.stopped);
            if let Some(k) = stop_at {
                info_list.truncate(k + 1);
                cs_list.truncate(k + 1);
            }
            infos.extend(info_list);
            let mut sparse: Vec<SparseRange<'_>> = Vec::new();
            for cs in &mut cs_list {
                match cs {
                    RangeCells::Dense(c) => acc = Some(std::mem::take(c)),
                    RangeCells::Sparse(touched, cells, off) => sparse.push((touched, cells, *off)),
                }
            }
            if let Some(a) = acc.as_mut() {
                join_sparse(a, uniq, begin, &sparse);
            }
            if stop_at.is_some() {
                break;
            }
        }
        if serial {
            let (cs, info) = one_range(v.body_offset, v.len)?;
            if !info.errors.is_empty() {
                return Err(errors_of(info.errors, info.more_errors, &self.src.name()));
            }
            let RangeCells::Dense(cs) = cs else {
                return Err(Diagnostic::new(
                    WAV0142,
                    "the serial read of the file has no accumulator".to_owned(),
                ));
            };
            acc = Some(cs);
            infos = vec![info];
        }
        let mut run = Run {
            cells: Done::Cells(acc.unwrap_or_default()),
            seen: infos.iter().filter_map(|i| i.max_stamp).max().unwrap_or(0),
            other: 0,
            first_other: None,
            notes: Vec::new(),
            dumps: Vec::new(),
        };
        let mut undeclared = 0u64;
        let mut first: Vec<String> = Vec::new();
        for i in infos {
            undeclared += i.undeclared;
            for c in i.undeclared_first {
                if first.len() < NAMES && !first.contains(&c) {
                    first.push(c);
                }
            }
            run.dumps.extend(i.dumps);
        }
        run.notes.extend(undeclared_note(undeclared, &first));
        Ok(run)
    }

    /// The byte ranges `[start, end)` of the body of a VCD, each after the first starting at
    /// a line that starts a time stamp.
    fn plan_ranges(
        &self,
        threads: usize,
        range_bytes: usize,
    ) -> Result<Vec<(u64, u64)>, Diagnostic> {
        let v = self.vcd_info();
        let body = v.len.saturating_sub(v.body_offset);
        let size = if range_bytes > 0 {
            range_bytes as u64
        } else if threads <= 1 {
            u64::MAX
        } else {
            (body / (threads as u64 * 4)).clamp(MIN_RANGE, MAX_RANGE)
        };
        let mut cuts = vec![v.body_offset];
        let mut target = v.body_offset.saturating_add(size);
        while target < v.len {
            let to = target.saturating_add(SEARCH.max(size)).min(v.len);
            match find_stamp_line(&self.src, target, to)? {
                Some(p) => {
                    cuts.push(p);
                    target = p.saturating_add(size);
                }
                None => break,
            }
        }
        let mut ranges = Vec::with_capacity(cuts.len());
        for (i, &s) in cuts.iter().enumerate() {
            ranges.push((s, cuts.get(i + 1).copied().unwrap_or(v.len)));
        }
        Ok(ranges)
    }

    /// The read of an FST in chunks of bits.
    fn fst_run(
        &self,
        uniq: &[(u32, u32)],
        begin: u64,
        opts: &ActivityOptions,
        end: u64,
    ) -> Result<Run, Diagnostic> {
        let chunks = split_chunks(uniq);
        let results: Vec<Result<ChunkOut, Diagnostic>> = chunks
            .par_iter()
            .map(|chunk| self.run_chunk(chunk, begin, opts.end, end))
            .collect();
        let mut ok = Vec::with_capacity(results.len());
        let mut errors: Vec<Diagnostic> = Vec::new();
        for o in results {
            match o {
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
        let mut bits: Vec<BitActivity> = Vec::new();
        bits.try_reserve_exact(uniq.iter().map(|&(_, w)| w as usize).sum())
            .map_err(|_| {
                Diagnostic::new(
                    WAV0142,
                    "the memory for the bits of the read is not available".to_owned(),
                )
            })?;
        let mut run = Run {
            cells: Done::Bits(Vec::new()),
            seen: ok.iter().map(|c| c.max_time).max().unwrap_or(0),
            other: 0,
            first_other: None,
            notes: Vec::new(),
            dumps: self
                .fst_meta()
                .blackouts()
                .iter()
                .map(|b| (!b.active, b.time))
                .collect(),
        };
        for c in ok {
            run.other += c.other;
            run.first_other = match (run.first_other, c.first_other) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            bits.extend(c.acc);
        }
        run.cells = Done::Bits(bits);
        Ok(run)
    }

    /// The end of the window and the note about it, if any. The end of the file is the one
    /// found on opening, or the last time stamp `seen` when there was none; a read that
    /// stopped early saw nothing after the window. A window end is kept when the end of the
    /// file is not known.
    fn resolve_end(&self, begin: u64, asked: Option<u64>, seen: u64) -> (u64, Vec<Diagnostic>) {
        let mut notes = Vec::new();
        let file_end = self.end_time().map_or(seen, |e| e.max(seen));
        let end = match asked {
            Some(e) if self.end_time().is_some() && e > file_end => {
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
    ) -> Result<Expanded, Diagnostic> {
        let mut offsets: Vec<(u32, usize)> = Vec::with_capacity(uniq.len());
        let mut o = 0usize;
        for &(s, w) in uniq {
            offsets.push((s, o));
            o += w as usize;
        }
        let mut spans = Vec::with_capacity(counted.len());
        let want: usize = counted
            .iter()
            .map(|&v| self.vars()[v].width() as usize)
            .sum();
        let mut out_bits: Vec<BitActivity> = Vec::new();
        out_bits.try_reserve_exact(want).map_err(|_| {
            Diagnostic::new(
                WAV0142,
                format!(
                    "{} bytes for the result of {want} bits are not available",
                    want.saturating_mul(std::mem::size_of::<BitActivity>())
                ),
            )
        })?;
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
        Ok((spans, out_bits, note))
    }

    /// One pass over an FST for `chunk`, a list of unique signals with their widths, sorted.
    fn run_chunk(
        &self,
        chunk: &[(u32, u32)],
        begin: u64,
        stop_after: Option<u64>,
        end: u64,
    ) -> Result<ChunkOut, Diagnostic> {
        let signals: Vec<u32> = chunk.iter().map(|&(s, _)| s).collect();
        let mut offs: Vec<usize> = Vec::with_capacity(chunk.len());
        let mut n = 0usize;
        for &(_, w) in chunk {
            offs.push(n);
            n += w as usize;
        }
        let mut acc = cells(n, true, begin)?;
        let mut max_time = 0u64;
        let out = self.pass(&signals, |t, ev| {
            if let Some(stop) = stop_after
                && t > stop
            {
                return Flow::Stop;
            }
            match ev {
                Ev::Change { slot, states } => {
                    max_time = max_time.max(t);
                    let base = offs[slot];
                    for (p, &s) in states.iter().take(chunk[slot].1 as usize).enumerate() {
                        acc[base + p].event(begin, t, State::of(s));
                    }
                }
                Ev::Off => {
                    for c in &mut acc {
                        c.off(begin, t);
                    }
                }
                Ev::On => {}
            }
            Flow::Continue
        })?;
        Ok(ChunkOut {
            acc: acc.into_iter().map(|c| c.finish(end)).collect(),
            max_time,
            other: out.other,
            first_other: out.first_other,
        })
    }
}

/// What an FST chunk gives back.
struct ChunkOut {
    acc: Vec<BitActivity>,
    max_time: u64,
    other: u64,
    first_other: Option<u32>,
}

/// The note about the periods in which the dump was off inside the window `[begin, end]`: the
/// periods from a `$dumpoff` (a blackout of an FST) to the next `$dumpon` (or the end), clipped
/// to the window.
fn dump_note(dumps: &[(bool, u64)], begin: u64, end: u64) -> Option<Diagnostic> {
    let (mut periods, mut ticks) = (0u64, 0u64);
    let mut add = |from: u64, to: u64| {
        let (lo, hi) = (from.max(begin), to.min(end));
        if hi > lo {
            periods += 1;
            ticks += hi - lo;
        }
    };
    let mut off: Option<u64> = None;
    for &(is_off, t) in dumps {
        if is_off {
            off.get_or_insert(t);
        } else if let Some(o) = off.take() {
            add(o, t);
        }
    }
    if let Some(o) = off {
        add(o, end);
    }
    (periods > 0).then(|| {
        Diagnostic::new(
            WAV0139,
            format!(
                "{periods} periods of {ticks} ticks in the window have the dump off: the time is unset, not X"
            ),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_are_the_ones_of_the_docs() {
        assert_eq!(std::mem::size_of::<BitActivity>(), 64);
        assert_eq!(CELL_BYTES, 88);
    }
}
