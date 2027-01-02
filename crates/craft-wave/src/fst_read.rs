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
//! - **Sampling** ([`Wave::fst_sample`]): the signals (handles) of the selected variables, in
//!   the order of their numbers, are cut into runs by the packed bytes of their chains in the
//!   first sections ([`RUN_BYTES`]) and by the bits that show them ([`RUN_BITS`]), both functions
//!   of the file and the selection. A signal is in one run, so it is read once, whatever the
//!   number of variables that share it. A run has a sampler of its own for the variables of its
//!   signals, and a section is given to it as it is read: the runs of a section run in parallel,
//!   and the clock, which every sampler wants, is read once per section into a list that all
//!   runs share. A task of the load is the clock or one run in one section: it reads and unpacks
//!   its chains. The tasks of a window of sections run in parallel while the caller gives the
//!   sections before to the runs (`rayon::in_place_scope`, so no task waits for another). A
//!   section is given in slices of [`SLICE_STEPS`] time steps: each run walks its chains for the
//!   slice, merged with the clock up to the last time of the slice, then the blocks that every
//!   run has are copied into the blocks of the chunks (see `ChunkLayout`) and the blocks that
//!   every chunk has are delivered. An error of a run is raised at its slice, one of the clock
//!   before the section is given, so the blocks before it, and the error, are the same whatever
//!   the window and the threads.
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
//! fewer when the cells of a section times that exceed [`ACTIVITY_BUDGET`].
//!
//! Sampling: the unit of work is a section. The window is at most [`SAMPLE_WINDOW`] sections
//! and one when the pool has one thread; the window being given and the one being loaded are
//! alive together, so `A` sections are alive, with `A` = 1 at one thread and `SAMPLE_WINDOW + 1`
//! above. A section holds the list of the changes of the clock (16 bytes per change), per run a
//! table of 4 bytes per time step of the section, and the unpacked chains of the selection (a
//! byte per change, whatever the number of runs).
//!
//! The chains are loaded in groups of runs. The runs of a section are loaded in order, `threads`
//! at a time (a batch), and a group closes at the first batch that brings its unpacked chains
//! to `slot`, the budget of the groups divided by `A`. The budget is the one the caller gives
//! (`SampleOptions::group_bytes`), by default `threads x` [`GROUP_BYTES`]. A section whose first
//! group holds every run is given in slices with all runs together: each slice goes to every
//! run, the blocks are joined and delivered, and the next slice follows. Otherwise the
//! unpacked chains are estimated for the whole section (the first group, scaled by the packed
//! bytes of all runs) and compared with the samples that the groups would keep, which are
//! `rows x clock changes / 4` bytes (2 bits per bit and cycle at most). When the samples are
//! fewer, or a test cut the groups, the section is read group by group: a group runs through
//! the whole section, in parallel over its runs, its chains are freed, and the next group is
//! loaded. When they are not, the rest of the runs is loaded and the section is read in slices:
//! the samples would cost more than the chains.
//!
//! A read by groups gives the same blocks and the same error as the read in slices. The runs
//! are independent (each has its own sampler and walks the shared clock list), so a group
//! gives the blocks of its runs alone; they wait in the runs until the last group is done, and
//! are then joined and delivered slice by slice from the count of blocks each run had after
//! each slice. An error of a run, or of its sampler, is kept with its slice, phase and run, and
//! the first by that order is the error of the section: the blocks of the slices before it are
//! delivered, as in the read in slices. A group stops at the slice of the first error found.
//!
//! Memory of the chains in flight. With groups: at most the budget `+ A x threads x
//! U`, where `U` is the unpacked size of the largest run (a run ends at [`RUN_BYTES`] packed
//! bytes or [`RUN_BITS`] bits, so `U` is a function of the file and the selection, never of the
//! threads); a group is `slot` plus the overshoot of one batch of `threads` runs, and one group
//! of each of the `A` sections is alive. The blocks the groups keep are at most the samples of
//! the selection for the cycles of the section, and only when they are fewer than the chains.
//! Without groups (the samples would cost more): the unpacked chains of the `A` sections. The
//! blocks of the slices are, in both, one slice per run. One chain holds at most 1 GiB
//! unpacked. No list of changes is kept: a run walks its chains itself. Every allocation goes
//! through `try_reserve`.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use craft_api::diag::Diagnostic;
use fst_reader::{
    Blackout, Chains, FstMeta, FstSignalValue, ReadSignalsError, ReaderError, SectionIndex,
};
use rayon::prelude::*;

use crate::acc::Cell;
use crate::activity::{CELL_BYTES, CHUNK_BITS, cells, threads};
use crate::codes::{WAV0104, WAV0123, WAV0142};
use crate::fst::{Stage, error};
use crate::sample::{ChunkLayout, SampleBlock, Sampler};
use crate::stream::{Ev, PassOut, State};
use crate::vcd::header::MAX_ERRORS;
use crate::wave::{Wave, errors_of};

/// The packed bytes of the chains of a unit: a unit ends at the first signal that reaches it.
pub const UNIT_BYTES: u64 = 1 << 20;
/// The bits of a unit of an activity read.
pub const UNIT_BITS: usize = CHUNK_BITS;
/// The most memory the cells of the sections of a window of an activity read may hold.
pub const ACTIVITY_BUDGET: usize = 1 << 30;
/// The most sections of a window of a sampling read.
pub const SAMPLE_WINDOW: usize = 2;
/// The unpacked chain bytes of a sampling read per thread: the groups of the runs of a section
/// close at this many bytes times the threads, divided by the sections that are alive, unless
/// the caller gives a budget ([`SampleOptions::group_bytes`](crate::SampleOptions::group_bytes)).
pub const GROUP_BYTES: usize = 16 << 20;
/// The time steps of a slice of a sampling read: the runs do a slice and the blocks that are
/// complete are delivered before the next.
pub const SLICE_STEPS: usize = 4096;
/// The packed bytes of the chains of a run of a sampling read: a run ends at the first variable
/// that reaches it.
pub const RUN_BYTES: u64 = 1 << 20;
/// The bits of a run of a sampling read: a run ends at the first variable that reaches it.
pub const RUN_BITS: usize = 1 << 10;
/// The sections whose tables size the runs of a sampling read.
const PLAN_SECTIONS: usize = SAMPLE_WINDOW;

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
fn dump_bounds(meta: &FstMeta, count: usize) -> Result<Vec<(usize, usize)>, Diagnostic> {
    let list = meta.blackouts();
    let mut lo: Vec<usize> = Vec::new();
    lo.try_reserve_exact(count)
        .map_err(|_| no_memory("the dump events of the sections"))?;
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
    let mut bounds: Vec<(usize, usize)> = Vec::new();
    bounds
        .try_reserve_exact(count)
        .map_err(|_| no_memory("the dump events of the sections"))?;
    bounds.extend((0..count).map(|k| (lo[k], lo.get(k + 1).copied().unwrap_or(list.len()))));
    Ok(bounds)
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

/// The error of a list of faults in the order of the file: the first with the others related, at
/// most [`MAX_ERRORS`], and a note when the list was cut.
fn errors_in_order(mut errors: Vec<Diagnostic>, name: &str) -> Diagnostic {
    let more = errors.len() > MAX_ERRORS;
    errors.truncate(MAX_ERRORS);
    errors_of(errors, more, name)
}

/// Runs `read` on the windows of `window` sections of `sections`, in order, until it says stop.
fn each_window(
    sections: usize,
    window: usize,
    mut read: impl FnMut(Range<usize>) -> Result<bool, Diagnostic>,
) -> Result<(), Diagnostic> {
    let mut k0 = 0usize;
    while k0 < sections {
        let ks = k0..(k0 + window.max(1)).min(sections);
        k0 = ks.end;
        if read(ks)? {
            break;
        }
    }
    Ok(())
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

    /// The packed bytes of the chains of every signal of `signals` in the first sections of the
    /// file: the cost of reading it, which sizes the runs of a sampling. A section that cannot be
    /// read has no cost here; the read raises its error at its place.
    pub(crate) fn fst_costs(&self, signals: &[u32]) -> Vec<u64> {
        let meta = self.fst_meta();
        let n = meta.section_count().min(PLAN_SECTIONS);
        let indexes: Vec<SectionIndex> = (0..n)
            .into_par_iter()
            .filter_map(|k| self.fst_section(k).ok())
            .collect();
        let mut costs: Vec<u64> = Vec::new();
        if costs.try_reserve_exact(signals.len()).is_err() {
            return costs;
        }
        costs.par_extend(signals.par_iter().map(|&signal| {
            indexes
                .iter()
                .map(|ix| u64::from(ix.chain_bytes(signal).ok().flatten().unwrap_or(0)))
                .sum::<u64>()
        }));
        costs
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
        let bounds = dump_bounds(meta, sections)?;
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
        each_window(sections, window, |ks| {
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
                    join_units(&mut acc, &offs, &units, section_outs, begin, &mut run)?;
                }
            }
            // No more windows are read once the list is longer than it is shown.
            Ok(errors.len() > MAX_ERRORS)
        })?;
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

    /// The read of an FST for the sampler: every run of bits is read section by section, and the
    /// blocks of its chunk go to `on_block` in the order of the file. See the module docs. The
    /// edge that is pending at the end completes and the last blocks are delivered here too.
    #[allow(
        clippy::too_many_arguments,
        clippy::too_many_lines,
        reason = "one read: the plan of the runs, the windows, the slices, the dump events and the errors"
    )]
    pub(crate) fn fst_sample<F: FnMut(&SampleBlock)>(
        &self,
        runs: &mut [Sampler],
        specs: &[RunSpec],
        layout: &[ChunkLayout],
        clock: u32,
        stop: Option<u64>,
        end: Option<u64>,
        (group, budget): (usize, usize),
        on_block: &mut F,
    ) -> Result<PassOut, Diagnostic> {
        let meta = self.fst_meta();
        let sections = sections_until(meta, stop);
        let bounds = dump_bounds(meta, sections)?;
        let mut out = PassOut::default();
        let mut ready: Vec<VecDeque<SampleBlock>> = Vec::new();
        ready
            .try_reserve_exact(layout.len())
            .map_err(|_| no_memory("the blocks of the chunks"))?;
        ready.resize_with(layout.len(), VecDeque::new);
        if sections == 0 {
            // No section is read: the dump events alone.
            for b in meta.blackouts() {
                if stop.is_some_and(|e| b.time > e) {
                    break;
                }
                for s in runs.iter_mut() {
                    if b.active {
                        s.advance(b.time);
                    } else {
                        s.off(b.time);
                    }
                }
            }
        } else {
            let pool = threads();
            let window = pool.min(SAMPLE_WINDOW);
            let ahead = pool > 1;
            // The sections that are alive together share the budget of the groups.
            let alive = if ahead { window + 1 } else { 1 };
            let total = if group > 0 {
                group
            } else if budget > 0 {
                budget
            } else {
                pool.saturating_mul(GROUP_BYTES)
            };
            let plan = Plan {
                specs,
                clock,
                bounds: &bounds,
                stop,
                slot: (total / alive).max(1),
                // A test that cuts the groups gets one run per batch and always the groups.
                batch: if group > 0 { 1 } else { pool },
                rows: layout.iter().map(ChunkLayout::bits).sum(),
                forced: group > 0,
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
                            self.consume_section(
                                runs, &plan, layout, &mut ready, l, &mut out, on_block,
                            )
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
        }
        // The edge that is pending at the end completes if it is inside the window.
        runs.par_iter_mut().for_each(|s| s.finish(end));
        assemble(runs, layout, &mut ready);
        deliver_queues(&mut ready, on_block);
        if let Some(e) = runs.iter_mut().find_map(|s| s.failed.take()) {
            return Err(e);
        }
        Ok(out)
    }

    /// Gives the runs the changes of one section, a slice of time steps at a time, and delivers
    /// the blocks that are complete after each slice. `Ok(true)` when the window ended in it. A
    /// section whose chains do not fit the budget is read by groups of runs instead (see the
    /// module docs): the result is the same.
    #[allow(
        clippy::too_many_arguments,
        reason = "the runs, their plan, the queues of the chunks and the way out"
    )]
    fn consume_section<'a, F: FnMut(&SampleBlock)>(
        &'a self,
        runs: &mut [Sampler],
        plan: &Plan<'_>,
        layout: &[ChunkLayout],
        ready: &mut [VecDeque<SampleBlock>],
        mut loaded: Loaded<'a>,
        out: &mut PassOut,
        on_block: &mut F,
    ) -> Result<bool, Diagnostic> {
        let specs = plan.specs;
        if loaded.runs.len() < specs.len() {
            if plan.use_groups(&loaded) {
                return self.consume_grouped(runs, plan, layout, ready, loaded, out, on_block);
            }
            // The groups would keep more than the chains: load the rest, the section is read
            // in slices with all runs together.
            while loaded.runs.len() < specs.len() {
                let more = self.load_group(
                    &loaded.index,
                    plan,
                    loaded.dumps,
                    loaded.runs.len(),
                    usize::MAX,
                )?;
                loaded
                    .runs
                    .try_reserve(more.len())
                    .map_err(|_| no_memory("a section"))?;
                loaded.runs.extend(more);
            }
        }
        let name = self.src.name();
        let Loaded {
            index,
            clock,
            runs: mut data,
            ..
        } = loaded;
        let slices = index.times().len().div_ceil(SLICE_STEPS).max(1);
        for j in 0..slices {
            if j == 0
                && let Some(e) = clock.error.clone()
            {
                return Err(e);
            }
            let section = SectionView {
                index: &index,
                clock: &clock,
                // Every run gets the clock up to the last time of the slice: the same for all.
                until: slice_end(&index, j, slices),
            };
            let results: Vec<Result<(), Diagnostic>> = runs
                .par_iter_mut()
                .zip(data.par_iter_mut())
                .zip(specs.par_iter())
                .map(|((sampler, d), spec)| d.apply(self, &section, sampler, spec, &name))
                .collect();
            for r in results {
                r?;
            }
            assemble(runs, layout, ready);
            deliver_queues(ready, on_block);
            if let Some(e) = runs.iter_mut().find_map(|s| s.failed.take()) {
                return Err(e);
            }
        }
        let mut stopped = clock.stopped;
        out.other += clock.other;
        out.first_other = lowest(out.first_other, clock.first_other);
        for d in &data {
            let (other, first, stop) = d.tally();
            out.other += other;
            out.first_other = lowest(out.first_other, first);
            stopped |= stop;
        }
        Ok(stopped)
    }

    /// One section read by groups of runs: a group runs through all the slices, its chains are
    /// freed, and the next group is loaded. The blocks are kept in the runs and joined and
    /// delivered at the end, slice by slice as the read in slices does, so the blocks before an
    /// error and the error are the same (see the module docs).
    #[allow(
        clippy::too_many_arguments,
        reason = "the runs, their plan, the queues of the chunks and the way out"
    )]
    fn consume_grouped<'a, F: FnMut(&SampleBlock)>(
        &'a self,
        runs: &mut [Sampler],
        plan: &Plan<'_>,
        layout: &[ChunkLayout],
        ready: &mut [VecDeque<SampleBlock>],
        loaded: Loaded<'a>,
        out: &mut PassOut,
        on_block: &mut F,
    ) -> Result<bool, Diagnostic> {
        let name = self.src.name();
        let specs = plan.specs;
        let Loaded {
            index,
            clock,
            runs: first,
            dumps,
        } = loaded;
        if let Some(e) = clock.error.clone() {
            return Err(e);
        }
        let slices = index.times().len().div_ceil(SLICE_STEPS).max(1);
        // The blocks each run holds after each slice.
        let mut counts: Vec<Vec<usize>> = Vec::new();
        counts
            .try_reserve_exact(specs.len())
            .map_err(|_| no_memory("the counts of the blocks"))?;
        for _ in 0..specs.len() {
            let mut c = Vec::new();
            c.try_reserve_exact(slices)
                .map_err(|_| no_memory("the counts of the blocks"))?;
            counts.push(c);
        }
        let first_event: Mutex<Option<Event>> = Mutex::new(None);
        let cap = AtomicUsize::new(usize::MAX);
        let mut stopped = clock.stopped;
        let (mut other, mut first_other) = (clock.other, clock.first_other);
        let mut from = 0usize;
        let mut group = first;
        loop {
            let to = from + group.len();
            runs[from..to]
                .par_iter_mut()
                .zip(counts[from..to].par_iter_mut())
                .zip(group.par_iter_mut())
                .zip(specs[from..to].par_iter())
                .enumerate()
                .for_each(|(i, (((sampler, count), d), spec))| {
                    let view = Through {
                        index: &index,
                        clock: &clock,
                        slices,
                        name: &name,
                        cap: &cap,
                        first: &first_event,
                    };
                    self.run_through(from + i, sampler, count, d, spec, &view);
                });
            for d in &group {
                let (o, f, s) = d.tally();
                other += o;
                first_other = lowest(first_other, f);
                stopped |= s;
            }
            from = to;
            if from >= specs.len() {
                break;
            }
            drop(group);
            group = self.load_group(&index, plan, dumps, from, plan.slot)?;
        }
        let event = first_event
            .into_inner()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // The read in slices, replayed from the counts: the slices before the first error, and
        // for an error of the sampler the blocks of its slice too.
        let end = event.as_ref().map_or(slices, |e| e.slice);
        let mut done = 0usize;
        for j in 0..end {
            replay_slice(runs, layout, ready, &counts, j, &mut done, on_block)?;
        }
        if let Some(e) = event {
            if e.phase == Phase::Apply {
                return Err(e.diag);
            }
            runs[e.run].failed = Some(e.diag);
            replay_slice(runs, layout, ready, &counts, e.slice, &mut done, on_block)?;
        }
        out.other += other;
        out.first_other = lowest(out.first_other, first_other);
        Ok(stopped)
    }

    /// A run through all the slices of a section, for the read by groups: the blocks go to the
    /// sampler, the count of them after each slice to `count`, and the first error to the shared
    /// event. A run stops at the slice of an error found so far.
    fn run_through(
        &self,
        run: usize,
        sampler: &mut Sampler,
        count: &mut Vec<usize>,
        d: &mut RunData<'_>,
        spec: &RunSpec,
        v: &Through<'_>,
    ) {
        for j in 0..v.slices {
            if j > v.cap.load(Ordering::Relaxed) {
                return;
            }
            let section = SectionView {
                index: v.index,
                clock: v.clock,
                until: slice_end(v.index, j, v.slices),
            };
            if let Err(diag) = d.apply(self, &section, sampler, spec, v.name) {
                v.note(Event {
                    slice: j,
                    phase: Phase::Apply,
                    run,
                    diag,
                });
                return;
            }
            count.push(sampler.out.len());
            if let Some(diag) = sampler.failed.take() {
                v.note(Event {
                    slice: j,
                    phase: Phase::Sampler,
                    run,
                    diag,
                });
                return;
            }
        }
    }

    /// Reads the sections `ks` and, for each, the clock and the first group of runs: the tasks
    /// of all the sections, the clock and the runs of a batch run in parallel.
    fn load_window(
        &self,
        ks: Range<usize>,
        plan: &Plan<'_>,
    ) -> Vec<Result<Loaded<'_>, Diagnostic>> {
        ks.clone()
            .into_par_iter()
            .map(|k| {
                let index = self.fst_section(k)?;
                let dumps = plan.bounds[k];
                let (clock, runs) = rayon::join(
                    || self.load_clock(&index, plan.clock, dumps, plan.stop),
                    || self.load_group(&index, plan, dumps, 0, plan.slot),
                );
                Ok(Loaded {
                    index,
                    clock,
                    runs: runs?,
                    dumps,
                })
            })
            .collect()
    }

    /// The chains of the runs from `from` in one section, a batch at a time, until the unpacked
    /// bytes of the group reach `limit` (the runs of a batch are loaded in parallel, so a group
    /// holds at most `limit` and a batch of the largest runs).
    fn load_group(
        &self,
        index: &SectionIndex,
        plan: &Plan<'_>,
        dumps: (usize, usize),
        from: usize,
        limit: usize,
    ) -> Result<Vec<RunData<'_>>, Diagnostic> {
        let mut group: Vec<RunData<'_>> = Vec::new();
        let mut bytes = 0usize;
        let mut next = from;
        while next < plan.specs.len() && bytes < limit {
            let to = next.saturating_add(plan.batch).min(plan.specs.len());
            group
                .try_reserve(to - next)
                .map_err(|_| no_memory("the chains of a section"))?;
            let part: Vec<RunData<'_>> = (next..to)
                .into_par_iter()
                .map(|r| self.load_run(index, &plan.specs[r], dumps, plan.stop))
                .collect();
            bytes = bytes.saturating_add(part.iter().map(RunData::raw_bytes).sum::<usize>());
            group.extend(part);
            next = to;
        }
        Ok(group)
    }

    /// The changes of the clock in one section, in the order of time.
    fn load_clock(
        &self,
        index: &SectionIndex,
        clock: u32,
        dumps: (usize, usize),
        stop: Option<u64>,
    ) -> ClockList {
        let meta = self.fst_meta();
        let name = self.src.name();
        let signals = [clock];
        let mut list = ClockList::default();
        let fail = |e: ReaderError| read_error(&e, &name, 1, &self.first_name(&signals));
        let mut input = match self.src.open_seek() {
            Ok(i) => i,
            Err(e) => return ClockList::failed(crate::fst::open_error(&name, &e)),
        };
        let mut chains = Chains::default();
        let mut scratch = Vec::new();
        if let Err(e) = index.load_chains(meta, &mut input, &signals, &mut chains, &mut scratch) {
            return ClockList::failed(fail(e));
        }
        drop(scratch);
        if let Err(e) = chains.start(meta, index) {
            return ClockList::failed(fail(e));
        }
        let mut walker = Walker::new(meta.blackouts(), dumps, stop);
        let mut sink = |t: u64, ev: Ev<'_>| -> Result<(), Halt> {
            // The dump events are the runs' own; only the changes of the clock are kept.
            if let Ev::Change { states, .. } = ev
                && let Some(&s) = states.first()
            {
                list.push(t, s)?;
            }
            Ok(())
        };
        let mut r: Result<bool, ReadSignalsError<Halt>> = Ok(false);
        if index.has_frame() {
            r = frame_into(meta, index, &signals, &mut walker, &mut sink).map(|()| false);
        }
        if r.is_ok() {
            r = chains.walk_steps(meta, index, usize::MAX, u64::MAX, &mut |t, sig, slot, v| {
                walker.value(&mut sink, t, sig, slot, &v)
            });
        }
        match self.step_end(r, &signals, &name) {
            Ok(Step::Stopped) => list.stopped = true,
            Ok(_) => {}
            Err(e) => list.error = Some(e),
        }
        list.other = walker.other;
        list.first_other = walker.first_other;
        list
    }

    /// The chains of a run in one section, ready to be walked.
    fn load_run(
        &self,
        index: &SectionIndex,
        spec: &RunSpec,
        dumps: (usize, usize),
        stop: Option<u64>,
    ) -> RunData<'_> {
        let meta = self.fst_meta();
        let name = self.src.name();
        let fail = |e: ReaderError| {
            RunData::Failed(Box::new(Some(read_error(
                &e,
                &name,
                spec.load.len(),
                &self.first_name(&spec.load),
            ))))
        };
        let mut input = match self.src.open_seek() {
            Ok(i) => i,
            Err(e) => return RunData::Failed(Box::new(Some(crate::fst::open_error(&name, &e)))),
        };
        let mut chains = Chains::default();
        let mut scratch = Vec::new();
        if let Err(e) = index.load_chains(meta, &mut input, &spec.load, &mut chains, &mut scratch) {
            return fail(e);
        }
        drop(scratch);
        if let Err(e) = chains.start(meta, index) {
            return fail(e);
        }
        RunData::Live(Box::new(Live {
            chains,
            walker: Walker::new(meta.blackouts(), dumps, stop),
            done: false,
            stopped: false,
            framed: index.has_frame(),
            clock_at: 0,
        }))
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

/// The lower of two optional signal numbers.
fn lowest(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

/// The last time of slice `j` of `slices` of a section: the clock is given up to it. The last
/// slice has no end.
fn slice_end(index: &SectionIndex, j: usize, slices: usize) -> u64 {
    if j + 1 >= slices {
        return u64::MAX;
    }
    index
        .times()
        .get((j + 1) * SLICE_STEPS - 1)
        .copied()
        .unwrap_or(u64::MAX)
}

/// How a walk of some time steps ended.
enum Step {
    More,
    Done,
    Stopped,
}

/// One run of bits of a sampling read, for the whole file.
pub(crate) struct RunSpec {
    /// The signals the run reads from their own chains (all of `signals` but the clock), sorted.
    pub(crate) load: Vec<u32>,
    /// The place of the clock in `signals`.
    clock_slot: usize,
    /// For each of `load`: its place in `signals`, the slot the sampler names it by.
    place: Vec<u32>,
}

impl RunSpec {
    pub(crate) fn new(signals: &[u32], clock: u32) -> Self {
        let load: Vec<u32> = signals.iter().copied().filter(|&s| s != clock).collect();
        let place = signals
            .iter()
            .enumerate()
            .filter(|&(_, &s)| s != clock)
            .map(|(i, _)| u32::try_from(i).unwrap_or(u32::MAX))
            .collect();
        let clock_slot = signals.binary_search(&clock).unwrap_or(0);
        Self {
            load,
            clock_slot,
            place,
        }
    }
}

/// What the load needs to know of the read.
struct Plan<'a> {
    specs: &'a [RunSpec],
    clock: u32,
    bounds: &'a [(usize, usize)],
    stop: Option<u64>,
    /// The unpacked bytes at which a group of runs of a section closes.
    slot: usize,
    /// The runs of a batch of a load.
    batch: usize,
    /// The bits of the selection (the rows of the blocks).
    rows: usize,
    /// A test cut the groups: the groups are used whatever they keep.
    forced: bool,
}

impl Plan<'_> {
    /// Whether a section whose first group does not hold every run is read by groups: when what
    /// the groups keep (the samples of the selection for the cycles of the section, 2 bits per
    /// bit and cycle) is less than the unpacked chains, which are estimated from the first group
    /// by the packed bytes of its runs and of all runs.
    fn use_groups(&self, loaded: &Loaded<'_>) -> bool {
        if self.forced {
            return true;
        }
        let packed = |specs: &[RunSpec]| -> u64 {
            specs
                .iter()
                .flat_map(|s| s.load.iter())
                .map(|&sig| u64::from(loaded.index.chain_bytes(sig).ok().flatten().unwrap_or(0)))
                .sum()
        };
        let first = packed(self.specs.get(..loaded.runs.len()).unwrap_or(self.specs));
        let all = packed(self.specs);
        let raw: u64 = loaded.runs.iter().map(|r| as_u64(r.raw_bytes())).sum();
        let unpacked = if first == 0 {
            raw
        } else {
            u64::try_from(u128::from(raw) * u128::from(all) / u128::from(first)).unwrap_or(u64::MAX)
        };
        let kept = as_u64(self.rows).saturating_mul(as_u64(loaded.clock.items.len())) / 4;
        groups_win(unpacked, kept)
    }
}

/// A group read keeps the samples instead of the chains: it wins when they are fewer.
fn groups_win(unpacked: u64, kept: u64) -> bool {
    kept < unpacked
}

fn as_u64(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

/// Which step of a slice raised an event: the runs' own steps come before the samplers' checks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    /// The run could not give the slice to its sampler.
    Apply,
    /// The sampler failed while it took the slice (its memory).
    Sampler,
}

/// The first error of a section read by groups, in the order of the read in slices: the slice,
/// the phase and the run.
struct Event {
    slice: usize,
    phase: Phase,
    run: usize,
    diag: Diagnostic,
}

impl Event {
    fn key(&self) -> (usize, Phase, usize) {
        (self.slice, self.phase, self.run)
    }
}

/// What the runs of a group share while they run through a section.
struct Through<'a> {
    index: &'a SectionIndex,
    clock: &'a ClockList,
    slices: usize,
    name: &'a str,
    /// The slice of the first error found so far (a run stops after it).
    cap: &'a AtomicUsize,
    first: &'a Mutex<Option<Event>>,
}

impl Through<'_> {
    /// Keeps the event when it comes before the one kept.
    fn note(&self, e: Event) {
        note_event(self.first, self.cap, e);
    }
}

/// Keeps `e` in `first` when it comes before the event kept, and lowers `cap` to its slice.
fn note_event(first: &Mutex<Option<Event>>, cap: &AtomicUsize, e: Event) {
    let mut kept = first
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if kept.as_ref().is_none_or(|k| e.key() < k.key()) {
        cap.fetch_min(e.slice, Ordering::Relaxed);
        *kept = Some(e);
    }
}

/// The blocks that the read in slices has joined and delivered after slice `j`: the ones that
/// every run has after it (`counts`), and the failure the join raised.
fn replay_slice<F: FnMut(&SampleBlock)>(
    runs: &mut [Sampler],
    layout: &[ChunkLayout],
    ready: &mut [VecDeque<SampleBlock>],
    counts: &[Vec<usize>],
    j: usize,
    done: &mut usize,
    on_block: &mut F,
) -> Result<(), Diagnostic> {
    let upto = counts
        .iter()
        .map(|c| c.get(j).copied().unwrap_or(0))
        .min()
        .unwrap_or(0);
    assemble_limit(runs, layout, ready, upto.saturating_sub(*done));
    *done = (*done).max(upto);
    deliver_queues(ready, on_block);
    match runs.iter_mut().find_map(|s| s.failed.take()) {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

/// A section, its clock and the data of every run in it.
struct Loaded<'a> {
    index: SectionIndex,
    clock: ClockList,
    /// The runs of the first group (every run when the section is read in slices).
    runs: Vec<RunData<'a>>,
    /// The dump events of the section.
    dumps: (usize, usize),
}

/// What the runs see of a section while a slice is given.
struct SectionView<'a> {
    index: &'a SectionIndex,
    clock: &'a ClockList,
    /// The runs have the clock up to this time at the end of the slice.
    until: u64,
}

/// The changes of the clock in one section, shared by all runs.
#[derive(Default)]
struct ClockList {
    /// The time and the state character of every change.
    items: Vec<(u64, u8)>,
    /// The read stopped at a change after the window.
    stopped: bool,
    error: Option<Diagnostic>,
    other: u64,
    first_other: Option<u32>,
}

impl ClockList {
    fn failed(e: Diagnostic) -> Self {
        Self {
            error: Some(e),
            ..Self::default()
        }
    }

    fn push(&mut self, t: u64, state: u8) -> Result<(), Halt> {
        if self.items.len() == self.items.capacity() {
            let more = self.items.len().max(1 << 10);
            self.items.try_reserve(more).map_err(|_| Halt::Mem)?;
        }
        self.items.push((t, state));
        Ok(())
    }
}

/// What one run got from one section.
enum RunData<'a> {
    /// The load failed.
    Failed(Box<Option<Diagnostic>>),
    /// The chains, walked by the run slice by slice.
    Live(Box<Live<'a>>),
}

/// The chains of a run in a section and the state of their walk.
struct Live<'a> {
    chains: Chains,
    walker: Walker<'a>,
    done: bool,
    stopped: bool,
    /// The frame of the section is still to be given (slice 0).
    framed: bool,
    /// The next change of the clock list to give.
    clock_at: usize,
}

/// The values of the frame of the section, for the signals of a run.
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

/// The sampler of a run, and how an event of the walk reaches it.
struct RunFeed<'a> {
    sampler: &'a mut Sampler,
    /// The slot of the sampler of each signal the run reads from its own chain.
    place: &'a [u32],
    clock_slot: usize,
}

impl RunFeed<'_> {
    /// An event of the walk goes to the sampler.
    #[allow(
        clippy::unnecessary_wraps,
        reason = "the sink of a walk returns a result"
    )]
    fn event(&mut self, t: u64, ev: Ev<'_>) -> Result<(), Halt> {
        match ev {
            Ev::Change { slot, states } => {
                let at = self.place.get(slot).map_or(0, |&p| p as usize);
                self.sampler.change(t, at, states);
            }
            Ev::Off => self.sampler.off(t),
            Ev::On => self.sampler.advance(t),
        }
        Ok(())
    }

    /// Gives the changes of the clock up to `t` (all of them for `u64::MAX`), each after the
    /// dump events that come before it.
    fn clock_to(
        &mut self,
        walker: &mut Walker,
        list: &ClockList,
        at: &mut usize,
        t: u64,
    ) -> Result<(), Halt> {
        while let Some(&(tc, state)) = list.items.get(*at)
            && tc <= t
        {
            *at += 1;
            walker.dumps_before(&mut |t, ev| self.event(t, ev), tc)?;
            self.sampler.change(tc, self.clock_slot, &[state]);
        }
        Ok(())
    }
}

impl RunData<'_> {
    /// The unpacked bytes of the chains of the run.
    fn raw_bytes(&self) -> usize {
        match self {
            RunData::Failed(_) => 0,
            RunData::Live(l) => l.chains.raw_bytes(),
        }
    }

    /// Slice of the section for the sampler of the run.
    fn apply(
        &mut self,
        wave: &Wave,
        section: &SectionView<'_>,
        sampler: &mut Sampler,
        spec: &RunSpec,
        name: &str,
    ) -> Result<(), Diagnostic> {
        let live = match self {
            RunData::Failed(e) => return e.take().map_or(Ok(()), Err),
            RunData::Live(live) => live,
        };
        if live.done {
            return Ok(());
        }
        let meta = wave.fst_meta();
        let index = section.index;
        let Live {
            chains,
            walker,
            done,
            stopped,
            framed,
            clock_at,
        } = &mut **live;
        let mut feed = RunFeed {
            sampler,
            place: &spec.place,
            clock_slot: spec.clock_slot,
        };
        if *framed {
            *framed = false;
            let r = frame_into(meta, index, &spec.load, walker, &mut |t, ev| {
                feed.event(t, ev)
            });
            if wave
                .step_end(r.map(|()| false), &spec.load, name)?
                .is_stopped()
            {
                *done = true;
                *stopped = true;
                return Ok(());
            }
        }
        let r = chains.walk_steps(
            meta,
            index,
            SLICE_STEPS,
            u64::MAX,
            &mut |t, sig, slot, v| {
                feed.clock_to(walker, section.clock, clock_at, t)?;
                walker.value(&mut |t, ev| feed.event(t, ev), t, sig, slot, &v)
            },
        );
        let step = wave.step_end(r, &spec.load, name)?;
        // The clock up to the end of the slice, whatever the data did.
        let end = match step {
            Step::More => section.until,
            Step::Done | Step::Stopped => u64::MAX,
        };
        let r = feed.clock_to(walker, section.clock, clock_at, end);
        match (step, r) {
            (Step::More, Ok(())) => {}
            (Step::Done, Ok(())) => {
                *done = true;
                // The dump events after the last change of the section.
                if let Err(Halt::Stop) = walker.tail(&mut |t, ev| feed.event(t, ev)) {
                    *stopped = true;
                }
            }
            (Step::Stopped, _) | (_, Err(Halt::Stop)) => {
                *done = true;
                *stopped = true;
            }
            (_, Err(h)) => {
                return Err(
                    halt_error(h, name, spec.load.len(), &wave.first_name(&spec.load))
                        .unwrap_or_else(|| no_memory("the changes")),
                );
            }
        }
        Ok(())
    }

    /// The values of the other states, the first signal that had one, and whether the window
    /// ended in the section.
    fn tally(&self) -> (u64, Option<u32>, bool) {
        match self {
            RunData::Failed(_) => (0, None, false),
            RunData::Live(l) => (l.walker.other, l.walker.first_other, l.stopped),
        }
    }
}

impl Step {
    fn is_stopped(&self) -> bool {
        matches!(self, Step::Stopped)
    }
}

/// Makes the blocks of the chunks from the blocks that every run has. A run holds the bits of
/// its own signals, in the order of the variables, as rows of its block; a chunk block is those
/// rows copied to their places (the planes are bit-major, so a span of rows is one copy). The
/// chunks are assembled in parallel.
fn assemble(runs: &mut [Sampler], layout: &[ChunkLayout], ready: &mut [VecDeque<SampleBlock>]) {
    assemble_limit(runs, layout, ready, usize::MAX);
}

/// [`assemble`] for at most `rounds` blocks of every run.
fn assemble_limit(
    runs: &mut [Sampler],
    layout: &[ChunkLayout],
    ready: &mut [VecDeque<SampleBlock>],
    rounds: usize,
) {
    let mut taken = 0usize;
    while taken < rounds && !runs.is_empty() && runs.iter().all(|r| !r.out.is_empty()) {
        taken += 1;
        let mut blocks: Vec<SampleBlock> = Vec::new();
        if blocks.try_reserve_exact(runs.len()).is_err() {
            runs[0]
                .failed
                .get_or_insert(no_memory("the blocks of the runs"));
            return;
        }
        blocks.extend(runs.iter_mut().filter_map(|r| r.out.pop_front()));
        let built: Vec<Result<SampleBlock, Diagnostic>> = layout
            .par_iter()
            .map(|chunk| chunk.build(&blocks))
            .collect();
        for (queue, b) in ready.iter_mut().zip(built) {
            match b {
                Ok(b) => queue.push_back(b),
                Err(e) => {
                    runs[0].failed.get_or_insert(e);
                    return;
                }
            }
        }
    }
}

/// Delivers the blocks that every chunk has, in the order of the cycles, then the bits.
fn deliver_queues<F: FnMut(&SampleBlock)>(ready: &mut [VecDeque<SampleBlock>], on_block: &mut F) {
    while ready.iter().all(|q| !q.is_empty()) && !ready.is_empty() {
        for q in ready.iter_mut() {
            if let Some(b) = q.pop_front() {
                on_block(&b);
            }
        }
    }
}

/// The walk of one run in one section: the dump events between its changes, and the states of
/// its values.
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

    /// The dump events before a change at `t`.
    fn dumps_before(
        &mut self,
        sink: &mut impl FnMut(u64, Ev<'_>) -> Result<(), Halt>,
        t: u64,
    ) -> Result<(), Halt> {
        while let Some(b) = self.dumps.before(t) {
            self.dump(sink, b)?;
        }
        Ok(())
    }

    /// A value of `signal` at `t`: the dump events before it, then the change. `slot` is the
    /// place of the signal in the list of the walk.
    fn value(
        &mut self,
        sink: &mut impl FnMut(u64, Ev<'_>) -> Result<(), Halt>,
        t: u64,
        signal: u32,
        slot: u32,
        value: &FstSignalValue<'_>,
    ) -> Result<(), Halt> {
        self.dumps_before(sink, t)?;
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
) -> Result<(), Diagnostic> {
    let mut parts: Vec<(&mut [Cell], &UnitOut)> = Vec::new();
    parts
        .try_reserve_exact(units.len())
        .map_err(|_| no_memory("the units of a section"))?;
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
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_are_read_in_order_and_no_more_after_a_stop() {
        let mut seen: Vec<Range<usize>> = Vec::new();
        each_window(10, 4, |ks| {
            seen.push(ks);
            Ok(false)
        })
        .unwrap();
        assert_eq!(seen, vec![0..4, 4..8, 8..10]);
        // A window of 0 sections is one section.
        seen.clear();
        each_window(3, 0, |ks| {
            seen.push(ks);
            Ok(false)
        })
        .unwrap();
        assert_eq!(seen, vec![0..1, 1..2, 2..3]);
        // The read that says stop is the last one.
        seen.clear();
        each_window(10, 3, |ks| {
            seen.push(ks.clone());
            Ok(ks.start >= 3)
        })
        .unwrap();
        assert_eq!(seen, vec![0..3, 3..6]);
        // An error ends the windows and is the result.
        seen.clear();
        let e = each_window(10, 3, |ks| {
            seen.push(ks);
            Err(no_memory("a test"))
        })
        .unwrap_err();
        assert_eq!(seen, vec![0..3]);
        assert!(e.message.contains("a test"), "{}", e.message);
        // No section, no window.
        each_window(0, 3, |_| panic!("no window")).unwrap();
    }

    #[test]
    fn groups_are_used_when_the_samples_they_keep_are_fewer_than_the_chains() {
        // 2000 bytes of samples against 3000 of chains: the groups win.
        assert!(groups_win(3000, 2000));
        // As many: the chains stay, nothing is kept.
        assert!(!groups_win(2000, 2000));
        // More samples than chains: the groups would raise the peak.
        assert!(!groups_win(1000, 2000));
    }

    #[test]
    fn the_first_error_of_a_section_comes_before_by_slice_phase_and_run() {
        let ev = |slice, phase, run| Event {
            slice,
            phase,
            run,
            diag: Diagnostic::new(WAV0104, format!("{slice} {run}")),
        };
        let cap = AtomicUsize::new(usize::MAX);
        let first = Mutex::new(None);
        let note = |e: Event| note_event(&first, &cap, e);
        note(ev(3, Phase::Sampler, 0));
        note(ev(3, Phase::Apply, 5));
        note(ev(3, Phase::Apply, 2));
        note(ev(4, Phase::Apply, 0));
        let kept = first.lock().unwrap().take().unwrap();
        assert_eq!(kept.key(), (3, Phase::Apply, 2));
        assert_eq!(cap.load(Ordering::Relaxed), 3);
    }
}
