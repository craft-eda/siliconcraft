//! The read of the values of an FST: by section, in parallel.
//!
//! A data section holds, for every signal, the chain of its changes in the section, and the
//! time table of the section. Sections and chains are read independently of each other, so the
//! work is cut into units and run on the pool of the caller.
//!
//! - **Activity** ([`Wave::fst_run`]): a unit is a run of signals in one section, sized by the
//!   packed bytes of their chains ([`UNIT_BYTES`]) and by their bits ([`UNIT_BITS`]), both
//!   functions of the file and the selection, never of the threads (`range_bytes` of the
//!   options sets both for a test). A unit reads and unpacks its chains in a few reads and walks
//!   them one signal after the other, which gives the range cells (see `acc`) of its bits for
//!   the section. The sections of a window are read together (one task per unit); their cells
//!   are joined into the accumulator in the order of the sections, and the units of one
//!   section in parallel (they hold different bits). The result is the one of a single serial
//!   read, because a cell sees its own changes and the dump events in the order of the file,
//!   cut at the section. A unit that has no chain, no frame and no dump event gives no cells.
//! - **Sampling** ([`Wave::fst_sample`]): the sampler of a chunk wants the changes of its bits
//!   and of the clock in the order of time. A task is one chunk in one section: it loads the
//!   chains of the signals of the chunk and the clock, walks them in the order of time into a
//!   list of items (a change or a dump event, 16 bytes) and keeps the list, or, when the lists
//!   of the window would pass [`EVENT_BUDGET`], keeps the chains and walks them when the chunk
//!   takes them. The tasks of a window of sections run in parallel while the caller gives the
//!   sections of the window before to the chunks (`rayon::in_place_scope`, so no task waits for
//!   another). A section is given in slices of [`SLICE_STEPS`] time steps, the chunks in parallel,
//!   and after a slice the blocks that every chunk has are delivered; both ways give the sampler
//!   the same events in the same order, and an error of a chunk is raised at its slice, so the
//!   blocks before it, and the error, are the same whatever the window, the budget or the
//!   threads.
//!
//! # Dump events
//!
//! A blackout of the file (a dump off or on) goes to a cell before the first change whose time
//! is after it (a dump on also before a change at its own time). Section `k` owns the blackouts
//! that a change at the start of section `k` has not yet passed (`lo`) up to those that a change
//! at the start of the next section passes (`hi`; the last section owns all that remain), so
//! the events of a cell are the same in the unit as in the serial read, cut at the section.
//!
//! # Memory
//!
//! Activity: the cells of the units of a window (at most the selected bits per section of the
//! window, [`CELL_BYTES`] each; a unit with nothing to say gives none), the chains of the units
//! being read (the unpacked chains of at most [`UNIT_BYTES`] packed, and one read buffer of at
//! most 4 MiB plus a chain) and the accumulator. The window is as many sections as the threads,
//! fewer when the cells of a section times that exceed [`ACTIVITY_BUDGET`]. Sampling: the
//! items of the tasks of a window, at most [`EVENT_BUDGET`] (16 bytes per byte of unpacked
//! chain is the estimate), the unpacked chains of the other tasks, for at most twice the window
//! of sections (the window being given and the one being loaded), the window being at most
//! [`SAMPLE_WINDOW`] sections and one when the pool has one thread. One chain holds at most
//! 1 GiB unpacked (the limit of the reader of an LZ4 block). Every allocation goes through
//! `try_reserve`.

use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};

use fst_reader::{
    Blackout, Chains, FstMeta, FstSignalValue, ReadSignalsError, ReaderError, SectionIndex,
};
use rayon::prelude::*;
use sc_api::diag::Diagnostic;

use crate::acc::Cell;
use crate::activity::{CELL_BYTES, CHUNK_BITS, cells, threads};
use crate::codes::{WAV0104, WAV0123, WAV0142, WAV0144};
use crate::fst::{Stage, error};
use crate::sample::{SampleBlock, Sampler, deliver};
use crate::stream::{Ev, PassOut, State};
use crate::vcd::header::MAX_ERRORS;
use crate::wave::Wave;

/// The packed bytes of the chains of a unit: a unit ends at the first signal that reaches it.
pub const UNIT_BYTES: u64 = 1 << 20;
/// The bits of a unit of an activity read.
pub const UNIT_BITS: usize = CHUNK_BITS;
/// The most memory the cells of the sections of a window of an activity read may hold.
pub const ACTIVITY_BUDGET: usize = 1 << 30;
/// The most sections of a window of a sampling read.
pub const SAMPLE_WINDOW: usize = 4;
/// The time steps of a slice of a sampling read: the chunks do a slice and the blocks that are
/// complete are delivered before the next.
pub const SLICE_STEPS: usize = 4096;
/// The bytes of items that one change of a chain can make (at most, for a one bit signal, an
/// item of 16 bytes for a byte of the chain), used to size a chunk of a section against the
/// budget.
const EVENT_FACTOR: usize = 16;
/// The most bytes of items that the chunks of a window of a sampling read hold; a chunk whose
/// chains would not fit keeps its chains and is read when it is applied.
pub static EVENT_BUDGET: AtomicUsize = AtomicUsize::new(1 << 28);

/// Why the callback of a read stopped it.
#[derive(Clone, Copy)]
enum Halt {
    Stop,
    Kind,
    Char(u8),
    /// The memory for the changes is not available.
    Mem,
}

/// The dump events of a section: the blackouts `next..hi` are still to come.
struct Dumps<'a> {
    list: &'a [Blackout],
    next: usize,
    hi: usize,
}

impl Dumps<'_> {
    /// The next blackout of the section, when it comes before a change at `t`.
    fn before(&mut self, t: u64) -> Option<Blackout> {
        if self.next >= self.hi {
            return None;
        }
        let b = *self.list.get(self.next)?;
        if b.time < t || (b.time == t && b.active) {
            self.next += 1;
            Some(b)
        } else {
            None
        }
    }

    /// The next blackout of the section, whatever its time (the end of the section).
    fn rest(&mut self) -> Option<Blackout> {
        if self.next >= self.hi {
            return None;
        }
        let b = *self.list.get(self.next)?;
        self.next += 1;
        Some(b)
    }

    /// True when the next blackout (of any section) is a dump off at `t`.
    fn off_at(&self, t: u64) -> bool {
        self.list
            .get(self.next)
            .is_some_and(|b| b.time == t && !b.active)
    }
}

/// The blackouts of each of the first `count` sections: `(lo, hi)`. See the module docs.
fn dump_bounds(meta: &FstMeta, count: usize) -> Vec<(usize, usize)> {
    let list = meta.blackouts();
    let mut lo = Vec::with_capacity(count);
    let mut at = 0usize;
    for k in 0..count {
        let start = meta.section_span(k).map_or(0, |s| s.0);
        // Only blackouts that a change at `start` passes, in the order of the list.
        while let Some(b) = list.get(at)
            && (b.time < start || (b.time == start && b.active))
        {
            at += 1;
        }
        lo.push(if k == 0 { 0 } else { at });
    }
    (0..count)
        .map(|k| (lo[k], lo.get(k + 1).copied().unwrap_or(list.len())))
        .collect()
}

/// The unique signals of `uniq` cut into units for the section `index`: a unit ends at the first
/// signal that makes [`UNIT_BYTES`] packed bytes or [`UNIT_BITS`] bits.
fn plan_units(
    index: &SectionIndex,
    uniq: &[(u32, u32)],
    limit: Option<usize>,
) -> Vec<Range<usize>> {
    let (max_bytes, max_bits) = limit.map_or((UNIT_BYTES, UNIT_BITS), |l| (l as u64, l));
    let mut units = Vec::new();
    let (mut from, mut bytes, mut bits) = (0usize, 0u64, 0usize);
    for (i, &(sig, w)) in uniq.iter().enumerate() {
        bytes += index.chain_bytes(sig).ok().flatten().map_or(0, u64::from);
        bits += w as usize;
        if bytes >= max_bytes || bits >= max_bits {
            units.push(from..i + 1);
            from = i + 1;
            bytes = 0;
            bits = 0;
        }
    }
    if from < uniq.len() {
        units.push(from..uniq.len());
    }
    units
}

/// The sections that hold changes up to `stop`: those that start at or before it.
fn sections_until(meta: &FstMeta, stop: Option<u64>) -> usize {
    (0..meta.section_count())
        .take_while(|&k| {
            meta.section_span(k)
                .is_some_and(|s| stop.is_none_or(|e| s.0 <= e))
        })
        .count()
}

/// What a unit of an activity read gives back.
struct UnitOut {
    /// The cells of its bits, or none when it saw nothing.
    cells: Option<Vec<Cell>>,
    max_time: u64,
    other: u64,
    first_other: Option<u32>,
}

/// The cells of one signal while a unit feeds them from the frame, the chain and the dump
/// events of its section.
struct Feed<'a> {
    cells: &'a mut [Cell],
    dumps: Dumps<'a>,
    begin: u64,
    stop: Option<u64>,
    signal: u32,
    states: &'a mut Vec<u8>,
    max_time: &'a mut u64,
    other: &'a mut u64,
    first_other: &'a mut Option<u32>,
}

/// The states of the characters of a value (least significant bit first), and how many were
/// not one of 0 1 x z.
fn states_of(chars: &[u8], out: &mut Vec<u8>) -> Result<u64, u8> {
    out.clear();
    let mut other = 0u64;
    for &c in chars.iter().rev() {
        out.push(match c {
            b'0' => 0,
            b'1' => 1,
            b'x' | b'X' => 2,
            b'z' | b'Z' => 3,
            b'h' | b'u' | b'w' | b'l' | b'-' | b'?' | b'H' | b'U' | b'W' | b'L' => {
                other += 1;
                2
            }
            c => return Err(c),
        });
    }
    Ok(other)
}

impl Feed<'_> {
    /// The dump events before a change at `t`, as the cells see them.
    fn dumps_before(&mut self, t: u64) -> Result<(), Halt> {
        while let Some(b) = self.dumps.before(t) {
            self.dump(b)?;
        }
        Ok(())
    }

    fn dump(&mut self, b: Blackout) -> Result<(), Halt> {
        if self.stop.is_some_and(|e| b.time > e) {
            return Err(Halt::Stop);
        }
        if !b.active {
            for c in self.cells.iter_mut() {
                c.off(self.begin, b.time);
            }
        }
        Ok(())
    }

    fn value(&mut self, t: u64, value: &FstSignalValue<'_>) -> Result<(), Halt> {
        self.dumps_before(t)?;
        let FstSignalValue::String(chars) = value else {
            return Err(Halt::Kind);
        };
        // The X that a writer dumps for every variable when it turns the dump off is the
        // listing of that command, as in a VCD: it is not read. A blackout of the file at the
        // time of the change is the mark of it.
        if chars.iter().all(|&c| c == b'x' || c == b'X') && self.dumps.off_at(t) {
            return Ok(());
        }
        if self.stop.is_some_and(|e| t > e) {
            return Err(Halt::Stop);
        }
        let other = states_of(chars, self.states).map_err(Halt::Char)?;
        if other > 0 {
            *self.other += other;
            *self.first_other = Some(self.first_other.map_or(self.signal, |x| x.min(self.signal)));
        }
        *self.max_time = (*self.max_time).max(t);
        for (cell, &s) in self.cells.iter_mut().zip(self.states.iter()) {
            cell.event(self.begin, t, State::of(s));
        }
        Ok(())
    }

    /// The dump events after the last change of the section.
    fn tail(&mut self) -> Result<(), Halt> {
        while let Some(b) = self.dumps.rest() {
            self.dump(b)?;
        }
        Ok(())
    }
}

/// The diagnostic for a read that the callback ended: an error of the file, or `None` for a
/// stop.
fn halt_error(h: Halt, name: &str, count: usize, first: &str) -> Option<Diagnostic> {
    match h {
        Halt::Stop => None,
        Halt::Mem => Some(no_memory("the changes")),
        Halt::Kind => Some(Diagnostic::new(
            WAV0123,
            format!("a value of the wrong kind in {name}"),
        )),
        Halt::Char(c) => Some(Diagnostic::new(
            WAV0104,
            format!(
                "the value character {:?} is none of 0 1 x z h u w l - in {name} while reading {count} signals, the first is {first}",
                c as char
            ),
        )),
    }
}

/// The result of one read of `Result<(), ReadSignalsError<Halt>>`: `Ok(true)` when the callback
/// stopped it.
fn finish(
    r: Result<(), ReadSignalsError<Halt>>,
    name: &str,
    count: usize,
    first: impl FnOnce() -> String,
) -> Result<bool, Diagnostic> {
    match r {
        Ok(()) => Ok(false),
        Err(ReadSignalsError::Callback(Halt::Stop)) => Ok(true),
        Err(ReadSignalsError::Callback(h)) => match halt_error(h, name, count, &first()) {
            None => Ok(true),
            Some(d) => Err(d),
        },
        Err(ReadSignalsError::Read(e)) => Err(read_error(&e, name, count, &first())),
    }
}

fn read_error(e: &ReaderError, name: &str, count: usize, first: &str) -> Diagnostic {
    let mut d = error(e, Stage::Values, name);
    d.message = format!(
        "{}; while reading {count} signals, the first is {first}",
        d.message
    );
    d
}

/// The errors of a list in order: the first with the others related, at most [`MAX_ERRORS`].
fn errors_in_order(mut errors: Vec<Diagnostic>, name: &str) -> Diagnostic {
    let more = errors.len() > MAX_ERRORS;
    errors.truncate(MAX_ERRORS);
    if more {
        errors.push(Diagnostic::new(
            WAV0144,
            format!("more errors in {name}, the list stops at {MAX_ERRORS}"),
        ));
    }
    let first = errors.remove(0);
    first.with_related(&errors)
}

impl Wave {
    /// Section `k` of the file with its own handle.
    fn fst_section(&self, k: usize) -> Result<SectionIndex, Diagnostic> {
        let name = self.src.name();
        let mut input = self
            .src
            .open_seek()
            .map_err(|e| crate::fst::open_error(&name, &e))?;
        self.fst_meta()
            .read_section(&mut input, k, k == 0)
            .map_err(|e| error(&e, Stage::Values, &name))
    }

    /// The first variable that has `signal`, for a message.
    fn first_name(&self, signals: &[u32]) -> String {
        self.signal_name(signals.first().copied().unwrap_or(0))
    }

    /// The activity read of an FST: see the module docs.
    #[allow(
        clippy::too_many_lines,
        reason = "one read: the windows, the units, the joins and the errors"
    )]
    pub(crate) fn fst_run(
        &self,
        uniq: &[(u32, u32)],
        begin: u64,
        stop: Option<u64>,
        end: u64,
        limit: Option<usize>,
    ) -> Result<crate::activity::Run, Diagnostic> {
        let meta = self.fst_meta();
        let name = self.src.name();
        let sections = sections_until(meta, stop);
        let bounds = dump_bounds(meta, sections);
        let mut offs: Vec<usize> = Vec::new();
        offs.try_reserve_exact(uniq.len() + 1)
            .map_err(|_| no_memory("the bits of the read"))?;
        let mut n = 0usize;
        for &(_, w) in uniq {
            offs.push(n);
            n += w as usize;
        }
        offs.push(n);
        let mut acc = cells(n, true, begin)?;
        let mut run = crate::activity::Run::new(
            meta.blackouts()
                .iter()
                .map(|b| (!b.active, b.time))
                .collect(),
        );
        if sections == 0 {
            // Nothing is read, but the dump events up to the end of the window are.
            let list = meta.blackouts();
            acc.par_chunks_mut(UNIT_BITS).for_each(|chunk| {
                for b in list {
                    if stop.is_some_and(|e| b.time > e) {
                        break;
                    }
                    if !b.active {
                        for c in chunk.iter_mut() {
                            c.off(begin, b.time);
                        }
                    }
                }
            });
        }
        let window = (ACTIVITY_BUDGET / n.saturating_mul(CELL_BYTES).max(1)).clamp(1, threads());
        let mut errors: Vec<Diagnostic> = Vec::new();
        let mut k0 = 0usize;
        while k0 < sections {
            let ks = k0..(k0 + window).min(sections);
            k0 = ks.end;
            let indexes: Vec<Result<SectionIndex, Diagnostic>> = ks
                .clone()
                .into_par_iter()
                .map(|k| self.fst_section(k))
                .collect();
            let mut jobs: Vec<(usize, Range<usize>)> = Vec::new();
            for (w, ix) in indexes.iter().enumerate() {
                if let Ok(ix) = ix {
                    for r in plan_units(ix, uniq, limit) {
                        jobs.try_reserve(1)
                            .map_err(|_| no_memory("the units of the read"))?;
                        jobs.push((w, r));
                    }
                }
            }
            let outs: Vec<Result<UnitOut, Diagnostic>> = jobs
                .par_iter()
                .map(|(w, r)| {
                    let Ok(ix) = &indexes[*w] else {
                        return Ok(UnitOut::empty());
                    };
                    let (lo, hi) = bounds[ks.start + w];
                    self.activity_unit(ix, (lo, hi), &uniq[r.clone()], begin, stop)
                })
                .collect();
            // The errors in the order of the file; the cells of the window are joined in the
            // order of the sections when there is none.
            let mut at = 0usize;
            for (w, ix) in indexes.iter().enumerate() {
                if let Err(e) = ix {
                    let mut d = e.clone();
                    d.message = format!(
                        "{}; while reading {} signals, the first is {}",
                        d.message,
                        uniq.len(),
                        self.signal_name(uniq.first().map_or(0, |u| u.0))
                    );
                    errors.push(d);
                    continue;
                }
                let units: Vec<&Range<usize>> = jobs[at..]
                    .iter()
                    .take_while(|j| j.0 == w)
                    .map(|j| &j.1)
                    .collect();
                let section_outs = &outs[at..at + units.len()];
                at += units.len();
                for o in section_outs {
                    if let Err(e) = o {
                        errors.push(e.clone());
                    }
                }
                if errors.is_empty() {
                    join_units(&mut acc, &offs, &units, section_outs, begin, &mut run);
                }
            }
        }
        if !errors.is_empty() {
            return Err(errors_in_order(errors, &name));
        }
        let mut bits: Vec<crate::activity::BitActivity> = Vec::new();
        bits.try_reserve_exact(n)
            .map_err(|_| no_memory("the bits of the read"))?;
        bits.par_extend(acc.par_iter().map(|c| c.finish(end)));
        run.cells = crate::activity::Done::Bits(bits);
        Ok(run)
    }

    /// One unit of an activity read: the signals `sigs` in section `index`, whose dump events
    /// are the blackouts `dumps`.
    fn activity_unit(
        &self,
        index: &SectionIndex,
        dumps: (usize, usize),
        sigs: &[(u32, u32)],
        begin: u64,
        stop: Option<u64>,
    ) -> Result<UnitOut, Diagnostic> {
        let meta = self.fst_meta();
        let name = self.src.name();
        let signals: Vec<u32> = sigs.iter().map(|&(s, _)| s).collect();
        // A section that starts after the window holds nothing of it.
        let data = stop.is_none_or(|e| index.start_time() <= e);
        let mut chains = Chains::default();
        if data {
            let mut input = self
                .src
                .open_seek()
                .map_err(|e| crate::fst::open_error(&name, &e))?;
            let mut scratch = Vec::new();
            index
                .load_chains(meta, &mut input, &signals, &mut chains, &mut scratch)
                .map_err(|e| read_error(&e, &name, signals.len(), &self.first_name(&signals)))?;
        }
        let framed = data && index.has_frame();
        if chains.is_empty() && !framed && dumps.0 >= dumps.1 {
            return Ok(UnitOut::empty());
        }
        let n: usize = sigs.iter().map(|&(_, w)| w as usize).sum();
        let mut acc = cells(n, false, begin)?;
        let mut out = UnitOut::empty();
        let (mut states, mut buffer): (Vec<u8>, Vec<u8>) = (Vec::new(), Vec::new());
        let mut ci = 0usize;
        let mut base = 0usize;
        for (slot, &(sig, w)) in sigs.iter().enumerate() {
            let w = w as usize;
            let mut feed = Feed {
                cells: &mut acc[base..base + w],
                dumps: Dumps {
                    list: meta.blackouts(),
                    next: dumps.0,
                    hi: dumps.1,
                },
                begin,
                stop,
                signal: sig,
                states: &mut states,
                max_time: &mut out.max_time,
                other: &mut out.other,
                first_other: &mut out.first_other,
            };
            base += w;
            let mut stopped = false;
            if framed {
                let r = index
                    .frame_value(meta, sig)
                    .map_err(|e| read_error(&e, &name, signals.len(), &self.first_name(&signals)))?
                    .map_or(Ok(()), |v| feed.value(index.start_time(), &v));
                stopped = finish(
                    r.map_err(ReadSignalsError::Callback),
                    &name,
                    signals.len(),
                    || self.first_name(&signals),
                )?;
            }
            if !stopped && chains.chain(ci).is_some_and(|(s, _)| s as usize == slot) {
                let r = chains.walk_chain(meta, index, ci, u64::MAX, &mut buffer, &mut |t, v| {
                    feed.value(t, &v)
                });
                stopped = finish(r, &name, signals.len(), || self.first_name(&signals))?;
                ci += 1;
            }
            if !stopped {
                let r = feed.tail();
                finish(
                    r.map_err(ReadSignalsError::Callback),
                    &name,
                    signals.len(),
                    || self.first_name(&signals),
                )?;
            }
        }
        out.cells = Some(acc);
        Ok(out)
    }

    /// The read of an FST for the sampler: every chunk reads its own signals and the clock, section
    /// by section, and its blocks go to `on_block` in the order of the file. See the module docs.
    #[allow(
        clippy::too_many_lines,
        reason = "one read: the windows, the slices, the dump events and the errors"
    )]
    pub(crate) fn fst_sample<F: FnMut(&SampleBlock)>(
        &self,
        chunks: &mut [Sampler],
        chunk_signals: &[Vec<u32>],
        stop: Option<u64>,
        on_block: &mut F,
    ) -> Result<PassOut, Diagnostic> {
        let meta = self.fst_meta();
        let sections = sections_until(meta, stop);
        let bounds = dump_bounds(meta, sections);
        let mut out = PassOut::default();
        if sections == 0 {
            // No section is read: the dump events alone.
            for b in meta.blackouts() {
                if stop.is_some_and(|e| b.time > e) {
                    break;
                }
                for s in chunks.iter_mut() {
                    if b.active {
                        s.advance(b.time);
                    } else {
                        s.off(b.time);
                    }
                }
            }
            return Ok(out);
        }
        let pool = threads();
        let window = pool.min(SAMPLE_WINDOW);
        let ahead = pool > 1;
        let plan = Plan {
            chunk_signals,
            bounds: &bounds,
            stop,
        };
        let mut k0 = 0usize;
        let mut loaded = Some(self.load_window(0..window.min(sections), &plan));
        let mut failure: Option<Diagnostic> = None;
        let mut stopped = false;
        while let Some(current) = loaded.take() {
            let ks = k0..k0 + current.len();
            k0 = ks.end;
            let next = k0..(k0 + window).min(sections);
            let more = !next.is_empty();
            let mut upcoming: Option<Vec<Result<Loaded<'_>, Diagnostic>>> = None;
            rayon::in_place_scope(|s| {
                if ahead && more {
                    let (next, plan, upcoming) = (next.clone(), &plan, &mut upcoming);
                    s.spawn(move |_| *upcoming = Some(self.load_window(next, plan)));
                }
                for section in current {
                    let r = section.and_then(|l| {
                        self.consume_section(chunks, chunk_signals, l, &mut out, on_block)
                    });
                    match r {
                        Ok(true) => {
                            stopped = true;
                            return;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            failure = Some(e);
                            return;
                        }
                    }
                }
            });
            if let Some(e) = failure {
                return Err(e);
            }
            if stopped {
                break;
            }
            loaded = match upcoming {
                Some(l) => Some(l),
                None if more => Some(self.load_window(next, &plan)),
                None => None,
            };
        }
        Ok(out)
    }

    /// Gives the chunks the changes of one section, a slice of time steps at a time, and delivers
    /// the blocks that are complete after each slice. `Ok(true)` when the window ended in it.
    fn consume_section<F: FnMut(&SampleBlock)>(
        &self,
        chunks: &mut [Sampler],
        chunk_signals: &[Vec<u32>],
        loaded: Loaded<'_>,
        out: &mut PassOut,
        on_block: &mut F,
    ) -> Result<bool, Diagnostic> {
        let name = self.src.name();
        let Loaded {
            index,
            chunks: mut data,
        } = loaded;
        let slices = index.times().len().div_ceil(SLICE_STEPS).max(1);
        for j in 0..slices {
            let results: Vec<Result<(), Diagnostic>> = chunks
                .par_iter_mut()
                .zip(data.par_iter_mut())
                .zip(chunk_signals.par_iter())
                .map(|((sampler, d), signals)| d.apply(self, &index, sampler, j, signals, &name))
                .collect();
            for r in results {
                r?;
            }
            deliver(chunks, on_block);
            if let Some(e) = chunks.iter_mut().find_map(|s| s.failed.take()) {
                return Err(e);
            }
        }
        let mut stopped = false;
        for d in &data {
            let (other, first, stop) = d.tally();
            out.other += other;
            out.first_other = match (out.first_other, first) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            };
            stopped |= stop;
        }
        Ok(stopped)
    }

    /// Reads the sections `ks` and, for each, the chains of every chunk: the tasks of all the
    /// sections and chunks run in parallel.
    fn load_window(
        &self,
        ks: Range<usize>,
        plan: &Plan<'_>,
    ) -> Vec<Result<Loaded<'_>, Diagnostic>> {
        let indexes: Vec<Result<SectionIndex, Diagnostic>> = ks
            .clone()
            .into_par_iter()
            .map(|k| self.fst_section(k))
            .collect();
        let chunks = plan.chunk_signals.len();
        let used = AtomicUsize::new(0);
        let jobs: Vec<(usize, usize)> = indexes
            .iter()
            .enumerate()
            .filter(|(_, ix)| ix.is_ok())
            .flat_map(|(w, _)| (0..chunks).map(move |c| (w, c)))
            .collect();
        let outs: Vec<ChunkData> = jobs
            .par_iter()
            .map(|&(w, c)| {
                let Ok(ix) = &indexes[w] else {
                    return ChunkData::Failed(Some(no_memory("a section")));
                };
                let dumps = plan.bounds[ks.start + w];
                self.decode_chunk(ix, &plan.chunk_signals[c], dumps, plan.stop, &used)
            })
            .collect();
        let mut outs = outs.into_iter();
        indexes
            .into_iter()
            .map(|ix| {
                let index = ix?;
                Ok(Loaded {
                    index,
                    chunks: outs.by_ref().take(chunks).collect(),
                })
            })
            .collect()
    }

    /// The task of one chunk in one section: load its chains and, when they fit the budget,
    /// walk them into a list of items.
    fn decode_chunk(
        &self,
        index: &SectionIndex,
        signals: &[u32],
        dumps: (usize, usize),
        stop: Option<u64>,
        used: &AtomicUsize,
    ) -> ChunkData<'_> {
        let meta = self.fst_meta();
        let name = self.src.name();
        let fail = |e: ReaderError| {
            ChunkData::Failed(Some(read_error(
                &e,
                &name,
                signals.len(),
                &self.first_name(signals),
            )))
        };
        let mut input = match self.src.open_seek() {
            Ok(i) => i,
            Err(e) => return ChunkData::Failed(Some(crate::fst::open_error(&name, &e))),
        };
        let mut chains = Chains::default();
        let mut scratch = Vec::new();
        if let Err(e) = index.load_chains(meta, &mut input, signals, &mut chains, &mut scratch) {
            return fail(e);
        }
        drop(scratch);
        if let Err(e) = chains.start(meta, index) {
            return fail(e);
        }
        let mut walker = Walker::new(meta.blackouts(), dumps, stop);
        let estimate = chains.raw_bytes().saturating_mul(EVENT_FACTOR);
        let budget = EVENT_BUDGET.load(Ordering::Relaxed);
        if estimate > budget || used.fetch_add(estimate, Ordering::Relaxed) + estimate > budget {
            return ChunkData::Direct(Box::new(Direct {
                chains,
                walker,
                done: false,
                stopped: false,
                framed: index.has_frame(),
            }));
        }
        let mut events = Events::default();
        if index.has_frame() {
            let r = frame_into(meta, index, signals, &mut walker, &mut |t, ev| {
                events.push(t, ev)
            });
            match self.step_end(r.map(|()| false), signals, &name) {
                Ok(Step::Stopped) => {
                    events.stopped = true;
                    events.end_slice();
                    events.other = walker.other;
                    events.first_other = walker.first_other;
                    return ChunkData::Events(events);
                }
                Ok(_) => {}
                Err(d) => {
                    events.error = Some((0, d));
                    return ChunkData::Events(events);
                }
            }
        }
        loop {
            let r = chains.walk_steps(
                meta,
                index,
                SLICE_STEPS,
                u64::MAX,
                &mut |t, sig, slot, v| {
                    walker.value(&mut |t, ev| events.push(t, ev), t, sig, slot, &v)
                },
            );
            match self.step_end(r, signals, &name) {
                Ok(Step::More) => events.end_slice(),
                Ok(Step::Done) => {
                    // The dump events after the last change of the section.
                    match walker.tail(&mut |t, ev| events.push(t, ev)) {
                        Ok(()) => {}
                        Err(Halt::Stop) => events.stopped = true,
                        Err(_) => {
                            events.error = Some((events.ends.len(), no_memory("the changes")));
                        }
                    }
                    events.end_slice();
                    break;
                }
                Ok(Step::Stopped) => {
                    events.stopped = true;
                    events.end_slice();
                    break;
                }
                Err(d) => {
                    events.error = Some((events.ends.len(), d));
                    break;
                }
            }
        }
        events.other = walker.other;
        events.first_other = walker.first_other;
        ChunkData::Events(events)
    }

    /// How a walk of some steps ended: more to do, done, stopped by the window, or an error.
    fn step_end(
        &self,
        r: Result<bool, ReadSignalsError<Halt>>,
        signals: &[u32],
        name: &str,
    ) -> Result<Step, Diagnostic> {
        match r {
            Ok(true) => Ok(Step::Done),
            Ok(false) => Ok(Step::More),
            Err(ReadSignalsError::Callback(Halt::Stop)) => Ok(Step::Stopped),
            Err(ReadSignalsError::Callback(h)) => {
                Err(
                    halt_error(h, name, signals.len(), &self.first_name(signals))
                        .unwrap_or_else(|| no_memory("the changes")),
                )
            }
            Err(ReadSignalsError::Read(e)) => Err(read_error(
                &e,
                name,
                signals.len(),
                &self.first_name(signals),
            )),
        }
    }
}

/// How a walk of some time steps ended.
enum Step {
    More,
    Done,
    Stopped,
}

impl Step {
    fn is_stopped(&self) -> bool {
        matches!(self, Step::Stopped)
    }
}

/// What the load needs to know of the read.
struct Plan<'a> {
    chunk_signals: &'a [Vec<u32>],
    bounds: &'a [(usize, usize)],
    stop: Option<u64>,
}

/// A section and the data of every chunk in it.
struct Loaded<'a> {
    index: SectionIndex,
    chunks: Vec<ChunkData<'a>>,
}

/// What one chunk got from one section.
enum ChunkData<'a> {
    /// The load failed.
    Failed(Option<Diagnostic>),
    /// The changes, walked in the load.
    Events(Events),
    /// The chains, to be walked when the chunk takes them (the changes did not fit the budget).
    Direct(Box<Direct<'a>>),
}

/// The marks of an item that is not a change.
const ITEM_OFF: u32 = u32::MAX;
const ITEM_ON: u32 = u32::MAX - 1;
/// A change of one bit: the state is in the low bits of the value, not in the bytes.
const INLINE: u32 = 1 << 31;

/// One change or dump event of a chunk.
#[derive(Clone, Copy)]
struct Item {
    t: u64,
    slot: u32,
    /// An inline state, or the place in the bytes of the length and the states of a vector.
    val: u32,
}

/// The changes of a chunk in a section, in the order of the file, cut into slices.
#[derive(Default)]
struct Events {
    items: Vec<Item>,
    bytes: Vec<u8>,
    /// The end of every slice in `items`.
    ends: Vec<usize>,
    /// The read stopped at a change after the window: nothing follows.
    stopped: bool,
    /// The slice that failed, and why.
    error: Option<(usize, Diagnostic)>,
    other: u64,
    first_other: Option<u32>,
}

impl Events {
    fn push(&mut self, t: u64, ev: Ev<'_>) -> Result<(), Halt> {
        if self.items.len() == self.items.capacity() {
            let more = self.items.len().max(1 << 12);
            self.items.try_reserve(more).map_err(|_| Halt::Mem)?;
        }
        let item = match ev {
            Ev::Off => Item {
                t,
                slot: ITEM_OFF,
                val: 0,
            },
            Ev::On => Item {
                t,
                slot: ITEM_ON,
                val: 0,
            },
            Ev::Change { slot, states } => {
                let slot = u32::try_from(slot).map_err(|_| Halt::Mem)?;
                let val = if let &[s] = states {
                    INLINE | u32::from(s)
                } else {
                    let at = u32::try_from(self.bytes.len()).map_err(|_| Halt::Mem)?;
                    if at >= INLINE {
                        return Err(Halt::Mem);
                    }
                    let len = u32::try_from(states.len()).map_err(|_| Halt::Mem)?;
                    self.bytes
                        .try_reserve(4 + states.len())
                        .map_err(|_| Halt::Mem)?;
                    self.bytes.extend_from_slice(&len.to_le_bytes());
                    self.bytes.extend_from_slice(states);
                    at
                };
                Item { t, slot, val }
            }
        };
        self.items.push(item);
        Ok(())
    }

    fn end_slice(&mut self) {
        self.ends.push(self.items.len());
    }

    /// The items of slice `j`.
    fn slice(&self, j: usize) -> &[Item] {
        let lo = j
            .checked_sub(1)
            .map_or(0, |p| self.ends.get(p).copied().unwrap_or(self.items.len()));
        let hi = self.ends.get(j).copied().unwrap_or(self.items.len());
        self.items.get(lo..hi).unwrap_or_default()
    }

    fn apply(&self, j: usize, s: &mut Sampler) {
        for it in self.slice(j) {
            match it.slot {
                ITEM_OFF => s.off(it.t),
                ITEM_ON => s.advance(it.t),
                slot => {
                    if it.val & INLINE != 0 {
                        s.change(it.t, slot as usize, &[(it.val & 3) as u8]);
                    } else {
                        let at = it.val as usize;
                        let len = self
                            .bytes
                            .get(at..at + 4)
                            .and_then(|b| <[u8; 4]>::try_from(b).ok())
                            .map_or(0, |b| u32::from_le_bytes(b) as usize);
                        let states = self.bytes.get(at + 4..at + 4 + len).unwrap_or_default();
                        s.change(it.t, slot as usize, states);
                    }
                }
            }
        }
    }
}

/// The chains of a chunk in a section that are walked by the chunk, slice by slice.
struct Direct<'a> {
    chains: Chains,
    walker: Walker<'a>,
    done: bool,
    stopped: bool,
    /// The frame of the section is still to be given (slice 0).
    framed: bool,
}

/// The values of the frame of the section, for the signals of the chunk.
fn frame_into(
    meta: &FstMeta,
    index: &SectionIndex,
    signals: &[u32],
    walker: &mut Walker<'_>,
    sink: &mut impl FnMut(u64, Ev<'_>) -> Result<(), Halt>,
) -> Result<(), ReadSignalsError<Halt>> {
    for (slot, &sig) in signals.iter().enumerate() {
        if let Some(v) = index.frame_value(meta, sig)? {
            walker
                .value(
                    sink,
                    index.start_time(),
                    sig,
                    u32::try_from(slot).unwrap_or(u32::MAX),
                    &v,
                )
                .map_err(ReadSignalsError::Callback)?;
        }
    }
    Ok(())
}

/// An event of the walk goes to the sampler.
#[allow(
    clippy::unnecessary_wraps,
    reason = "the sink of a walk returns a result"
)]
fn feed(s: &mut Sampler, t: u64, ev: Ev<'_>) -> Result<(), Halt> {
    match ev {
        Ev::Change { slot, states } => s.change(t, slot, states),
        Ev::Off => s.off(t),
        Ev::On => s.advance(t),
    }
    Ok(())
}

impl ChunkData<'_> {
    /// Slice `j` of the section for the sampler of the chunk.
    fn apply(
        &mut self,
        wave: &Wave,
        index: &SectionIndex,
        sampler: &mut Sampler,
        j: usize,
        signals: &[u32],
        name: &str,
    ) -> Result<(), Diagnostic> {
        match self {
            ChunkData::Failed(e) => match e.take() {
                Some(d) => Err(d),
                None => Ok(()),
            },
            ChunkData::Events(e) => {
                if e.error.as_ref().is_some_and(|(at, _)| *at == j)
                    && let Some((_, d)) = e.error.take()
                {
                    return Err(d);
                }
                e.apply(j, sampler);
                Ok(())
            }
            ChunkData::Direct(d) => {
                if d.done {
                    return Ok(());
                }
                let meta = wave.fst_meta();
                if d.framed {
                    d.framed = false;
                    let r = frame_into(meta, index, signals, &mut d.walker, &mut |t, ev| {
                        feed(sampler, t, ev)
                    });
                    if wave
                        .step_end(r.map(|()| false), signals, name)?
                        .is_stopped()
                    {
                        d.done = true;
                        d.stopped = true;
                        return Ok(());
                    }
                }
                let Direct { chains, walker, .. } = &mut **d;
                let r = chains.walk_steps(
                    meta,
                    index,
                    SLICE_STEPS,
                    u64::MAX,
                    &mut |t, sig, slot, v| {
                        walker.value(&mut |t, ev| feed(sampler, t, ev), t, sig, slot, &v)
                    },
                );
                match wave.step_end(r, signals, name)? {
                    Step::More => {}
                    Step::Done => {
                        d.done = true;
                        if let Err(Halt::Stop) = d.walker.tail(&mut |t, ev| feed(sampler, t, ev)) {
                            d.stopped = true;
                        }
                    }
                    Step::Stopped => {
                        d.done = true;
                        d.stopped = true;
                    }
                }
                Ok(())
            }
        }
    }

    /// The values of the other states, the first signal that had one, and whether the window
    /// ended in the section.
    fn tally(&self) -> (u64, Option<u32>, bool) {
        match self {
            ChunkData::Failed(_) => (0, None, false),
            ChunkData::Events(e) => (e.other, e.first_other, e.stopped),
            ChunkData::Direct(d) => (d.walker.other, d.walker.first_other, d.stopped),
        }
    }
}

/// The walk of one chunk in one section: the dump events between its changes, and the states
/// of its values.
struct Walker<'a> {
    dumps: Dumps<'a>,
    states: Vec<u8>,
    other: u64,
    first_other: Option<u32>,
    stop: Option<u64>,
}

impl<'a> Walker<'a> {
    fn new(list: &'a [Blackout], dumps: (usize, usize), stop: Option<u64>) -> Self {
        Self {
            dumps: Dumps {
                list,
                next: dumps.0,
                hi: dumps.1,
            },
            states: Vec::new(),
            other: 0,
            first_other: None,
            stop,
        }
    }

    /// A value of `signal` at `t`: the dump events before it, then the change.
    fn value(
        &mut self,
        sink: &mut impl FnMut(u64, Ev<'_>) -> Result<(), Halt>,
        t: u64,
        signal: u32,
        slot: u32,
        value: &FstSignalValue<'_>,
    ) -> Result<(), Halt> {
        while let Some(b) = self.dumps.before(t) {
            self.dump(sink, b)?;
        }
        let FstSignalValue::String(chars) = value else {
            return Err(Halt::Kind);
        };
        // The X that a writer dumps for every variable when it turns the dump off is the
        // listing of that command, as in a VCD: it is not read. A blackout of the file at the
        // time of the change is the mark of it.
        if chars.iter().all(|&c| c == b'x' || c == b'X') && self.dumps.off_at(t) {
            return Ok(());
        }
        if self.stop.is_some_and(|e| t > e) {
            return Err(Halt::Stop);
        }
        let other = states_of(chars, &mut self.states).map_err(Halt::Char)?;
        if other > 0 {
            self.other += other;
            self.first_other = Some(self.first_other.map_or(signal, |x| x.min(signal)));
        }
        sink(
            t,
            Ev::Change {
                slot: slot as usize,
                states: &self.states,
            },
        )
    }

    fn dump(
        &mut self,
        sink: &mut impl FnMut(u64, Ev<'_>) -> Result<(), Halt>,
        b: Blackout,
    ) -> Result<(), Halt> {
        if self.stop.is_some_and(|e| b.time > e) {
            return Err(Halt::Stop);
        }
        sink(b.time, if b.active { Ev::On } else { Ev::Off })
    }

    /// The dump events after the last change of the section.
    fn tail(&mut self, sink: &mut impl FnMut(u64, Ev<'_>) -> Result<(), Halt>) -> Result<(), Halt> {
        while let Some(b) = self.dumps.rest() {
            self.dump(sink, b)?;
        }
        Ok(())
    }
}

fn no_memory(what: &str) -> Diagnostic {
    Diagnostic::new(WAV0142, format!("the memory for {what} is not available"))
}

impl UnitOut {
    fn empty() -> Self {
        Self {
            cells: None,
            max_time: 0,
            other: 0,
            first_other: None,
        }
    }
}

/// Joins the units of one section into `acc`, in parallel over the units (they hold different
/// bits), and adds their counts to `run`.
fn join_units(
    acc: &mut [Cell],
    offs: &[usize],
    units: &[&Range<usize>],
    outs: &[Result<UnitOut, Diagnostic>],
    begin: u64,
    run: &mut crate::activity::Run,
) {
    let mut parts: Vec<(&mut [Cell], &UnitOut)> = Vec::with_capacity(units.len());
    let mut rest: &mut [Cell] = acc;
    let mut at = 0usize;
    for (r, o) in units.iter().zip(outs) {
        let (a, b) = (offs[r.start], offs[r.end]);
        let (skip, tail) = rest.split_at_mut(a - at);
        let _ = skip;
        let (mine, tail) = tail.split_at_mut(b - a);
        rest = tail;
        at = b;
        if let Ok(o) = o {
            parts.push((mine, o));
        }
    }
    parts.par_iter_mut().for_each(|(slice, o)| {
        if let Some(cells) = &o.cells {
            for (a, b) in slice.iter_mut().zip(cells) {
                a.join(begin, b);
            }
        }
    });
    for (_, o) in &parts {
        run.seen = run.seen.max(o.max_time);
        run.other += o.other;
        run.first_other = match (run.first_other, o.first_other) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
    }
}
