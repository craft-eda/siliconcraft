// Copyright 2023 The Regents of the University of California
// Copyright 2024-2026 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
// One data section: its index (time table, table of chains, frame), the load of the chains of a
// set of signals and the walk over their values. A section is read independently of every
// other, so many sections, and many sets of signals of one section, are read in parallel, each
// with its own input.
//
// Memory: the index is 8 bytes per time step, 12 bytes per signal of the file and, for the
// first section, the frame. A set of chains is the unpacked values of its signals, 24 bytes per
// chain and 4 bytes per time step of the section; one group of packed chains of at most
// `GROUP_MAX` bytes (or one chain, when that is longer) is read at a time. One chain holds at
// most `CHAIN_MAX` bytes unpacked, whatever the packing. A zlib or FastLZ chain is decoded into a
// vector of its own and then copied into the set, so for a moment such a chain takes twice its
// size; an LZ4 chain is decoded in place.

use std::io::{Read, Seek, SeekFrom};

use crate::error::{ReadSignalsError, ReaderError, Result, corrupt};
use crate::fastlz;
use crate::io::{
    Bytes, add, append, lz4_append, multi_bit_time_delta, one_bit_time_delta, read_append, read_u8,
    read_u64, read_zlib_bytes, seek, sub, to_usize, zlib_bytes,
};
use crate::meta::{
    FstMeta, FstSignalValue, Table, digital_to_chars, one_bit_char, read_signal_locs,
    read_time_table, read_varint_u64,
};
use crate::types::{DataSection, FloatEndian, PackType, SignalInfo};

/// Chains whose bytes are this close in the file are read with one read.
const GAP: u64 = 64 << 10;
/// The most bytes of packed chains one read gets (a chain longer than this is read alone).
const GROUP_MAX: u64 = 4 << 20;
/// The most bytes one chain may hold unpacked, for every packing.
const CHAIN_MAX: u64 = 1 << 30;

/// One read of a group of chains: the jobs `first..last` (of the list given to
/// [`group_reads`]) and the bytes `start..end` of the block that holds them.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadGroup {
    pub first: usize,
    pub last: usize,
    pub start: u64,
    pub end: u64,
}

/// Groups chains `(offset, length)`, sorted by offset, into reads: a chain joins the group when
/// it starts at most `gap` bytes after the end of the group so far and the group stays at most
/// `max` bytes (a chain longer than that is a group of its own). Public for the tests, which
/// use small limits.
#[doc(hidden)]
#[must_use]
pub fn group_reads(spans: &[(u64, u32)], gap: u64, max: u64) -> Vec<ReadGroup> {
    let mut groups = Vec::new();
    let mut i = 0usize;
    while i < spans.len() {
        let start = spans[i].0;
        let mut end = start.saturating_add(u64::from(spans[i].1));
        let mut j = i + 1;
        while let Some(&(offset, len)) = spans.get(j) {
            let next_end = end.max(offset.saturating_add(u64::from(len)));
            if offset > end.saturating_add(gap) || next_end.saturating_sub(start) > max {
                break;
            }
            end = next_end;
            j += 1;
        }
        groups.push(ReadGroup {
            first: i,
            last: j,
            start,
            end,
        });
        i = j;
    }
    groups
}

/// The values at the start of the file, for the first section when it has no change at its
/// start time.
#[derive(Debug)]
struct Frame {
    bytes: Vec<u8>,
    /// The start of every signal in `bytes`, and the end of the last one.
    pos: Vec<u64>,
}

/// The index of one data section. Read by [`FstMeta::read_section`].
#[derive(Debug)]
pub struct SectionIndex {
    start_time: u64,
    end_time: u64,
    times: Vec<u64>,
    /// The offset of the first chain.
    vc_start: u64,
    pack: PackType,
    table: Table,
    frame: Option<Frame>,
}

fn float(raw: &[u8], endian: FloatEndian) -> Result<f64> {
    let Ok(b8) = <[u8; 8]>::try_from(raw) else {
        return corrupt("a block ends inside a value");
    };
    Ok(match endian {
        FloatEndian::Little => f64::from_le_bytes(b8),
        FloatEndian::Big => f64::from_be_bytes(b8),
    })
}

impl SectionIndex {
    pub(crate) fn read<R: Read + Seek>(
        meta: &FstMeta,
        input: &mut R,
        section: &DataSection,
        first: bool,
    ) -> Result<Self> {
        seek(input, section.offset)?;
        let section_length = read_u64(input)?;
        let start_time = read_u64(input)?;
        let end_time = read_u64(input)?;
        if start_time != section.start_time || end_time != section.end_time {
            return corrupt("a data block changed while it was read");
        }
        let (time_section_length, times) = read_time_table(input, section.offset, section_length)?;
        if let (Some(&first_time), Some(&last)) = (times.first(), times.last()) {
            if first_time < start_time || last > end_time {
                return corrupt(format!(
                    "the time table of the data block at byte {} runs from {first_time} to {last}, outside {start_time} to {end_time}",
                    section.offset
                ));
            }
        }
        // The frame holds the values at the start of the first section, for signals that have
        // no change at that time.
        let want_frame = first && times.first().is_none_or(|&t| t > start_time);
        seek(input, add(section.offset, 4 * 8)?)?;
        let (frame_uncompressed, _) = read_varint_u64(input)?;
        let (frame_compressed, _) = read_varint_u64(input)?;
        let (frame_handles, _) = read_varint_u64(input)?;
        let frame = if want_frame {
            if frame_compressed > section_length {
                return corrupt("a frame is longer than its block");
            }
            if frame_handles != meta.signals.len() as u64 {
                return corrupt("a frame has another number of signals");
            }
            let bytes = read_zlib_bytes(input, frame_uncompressed, frame_compressed, true)?;
            Some(Frame::new(meta, bytes)?)
        } else {
            // Skip the frame: its lengths are after the section header.
            input
                .seek(SeekFrom::Current(i64::try_from(frame_compressed).map_err(
                    |_| ReaderError::Corrupt("a frame is longer than 2^63 bytes".to_owned()),
                )?))
                .map_err(ReaderError::from)?;
            None
        };
        let (max_handle, _) = read_varint_u64(input)?;
        let vc_start = input.stream_position().map_err(ReaderError::from)?;
        if max_handle != meta.signals.len() as u64 {
            return corrupt(format!(
                "a data block has {max_handle} signals, the geometry {}",
                meta.signals.len()
            ));
        }
        let pack = PackType::from_u8(read_u8(input)?);
        let chain_len_offset = sub(
            add(section.offset, section_length)?,
            add(time_section_length, 8)?,
        )?;
        let table = read_signal_locs(
            input,
            chain_len_offset,
            section.kind,
            meta.signals.len(),
            vc_start,
        )?;
        Ok(Self {
            start_time,
            end_time,
            times,
            vc_start,
            pack,
            table,
            frame,
        })
    }

    /// The first time of the section.
    #[must_use]
    pub fn start_time(&self) -> u64 {
        self.start_time
    }

    /// The last time of the section.
    #[must_use]
    pub fn end_time(&self) -> u64 {
        self.end_time
    }

    /// The times of the section, in order, one per time step.
    #[must_use]
    pub fn times(&self) -> &[u64] {
        &self.times
    }

    /// The packed length in bytes of the data of `signal`, or `None` when the section has no
    /// data for it. The length is the cost of reading the signal.
    ///
    /// # Errors
    ///
    /// [`ReaderError::Corrupt`] for an alias that does not point to a signal with data.
    pub fn chain_bytes(&self, signal: u32) -> Result<Option<u32>> {
        Ok(self.table.entry(signal as usize)?.map(|e| e.len))
    }

    /// True when the section has a frame: the first section of the file, when it has no change
    /// at its start time.
    #[must_use]
    pub fn has_frame(&self) -> bool {
        self.frame.is_some()
    }

    /// The value of `signal` at the start of the section, from the frame; `None` when the
    /// section has no frame and for a signal of variable length, which has no value in it.
    ///
    /// # Errors
    ///
    /// [`ReaderError::Corrupt`] for a signal outside the file.
    pub fn frame_value(&self, meta: &FstMeta, signal: u32) -> Result<Option<FstSignalValue<'_>>> {
        let Some(frame) = &self.frame else {
            return Ok(None);
        };
        let idx = signal as usize;
        let Some(info) = meta.signals.get(idx) else {
            return Err(signal_outside(signal, meta));
        };
        if info.len() == 0 {
            return Ok(None);
        }
        let (Some(&a), Some(&b)) = (frame.pos.get(idx), frame.pos.get(idx + 1)) else {
            return Err(signal_outside(signal, meta));
        };
        let Some(raw) = frame.bytes.get(a as usize..b as usize) else {
            return corrupt("a block ends inside a value");
        };
        Ok(Some(if info.is_real() {
            FstSignalValue::Real(float(raw, meta.float_endian)?)
        } else {
            FstSignalValue::String(raw)
        }))
    }

    /// Reads and unpacks the chains of `signals` into `chains` (whatever it held is dropped),
    /// with `scratch` as the buffer for the packed bytes. Chains that lie close together in the
    /// file are read with one read, in the order of the file. The chains are in the order of
    /// `signals`; a signal without data in the section has none. The slot of a chain is the
    /// position of its signal in `signals`.
    ///
    /// # Errors
    ///
    /// The errors of a block that is cut or not valid, and of a signal outside the file.
    pub fn load_chains<R: Read + Seek>(
        &self,
        meta: &FstMeta,
        input: &mut R,
        signals: &[u32],
        chains: &mut Chains,
        scratch: &mut Vec<u8>,
    ) -> Result<()> {
        chains.clear();
        struct Job {
            offset: u64,
            len: u32,
            chain: u32,
        }
        let mut jobs: Vec<Job> = Vec::new();
        for (pos, &s) in signals.iter().enumerate() {
            if s as usize >= meta.signals.len() {
                return Err(signal_outside(s, meta));
            }
            let Some(entry) = self.table.entry(s as usize)? else {
                continue;
            };
            let no_memory = || ReaderError::NoMemory("no memory for the chains of a block".into());
            jobs.try_reserve(1).map_err(|_| no_memory())?;
            chains.list.try_reserve(1).map_err(|_| no_memory())?;
            let chain = u32::try_from(chains.list.len())
                .map_err(|_| ReaderError::Limit("more than 2^32 signals".into()))?;
            let slot = u32::try_from(pos)
                .map_err(|_| ReaderError::Limit("more than 2^32 signals".into()))?;
            chains.list.push(Chain {
                signal: s,
                slot,
                first: 0,
                head: 0,
                end: 0,
                scatter: 0,
            });
            jobs.push(Job {
                offset: entry.offset,
                len: entry.len,
                chain,
            });
        }
        jobs.sort_unstable_by_key(|j| (j.offset, j.chain));
        let mut spans: Vec<(u64, u32)> = Vec::new();
        spans
            .try_reserve_exact(jobs.len())
            .map_err(|_| ReaderError::NoMemory("no memory for the chains of a block".into()))?;
        spans.extend(jobs.iter().map(|j| (j.offset, j.len)));
        for g in group_reads(&spans, GAP, GROUP_MAX) {
            scratch.clear();
            seek(input, add(self.vc_start, g.start)?)?;
            read_append(input, g.end - g.start, scratch)?;
            for job in &jobs[g.first..g.last] {
                let a = to_usize(job.offset - g.start, "a chain")?;
                let Some(packed) = scratch.get(a..a + job.len as usize) else {
                    return corrupt("a chain is outside its block");
                };
                let head = chains.mu.len();
                self.unpack(packed, &mut chains.mu)?;
                let chain = &mut chains.list[job.chain as usize];
                chain.first = head;
                chain.head = head;
                chain.end = chains.mu.len();
            }
        }
        Ok(())
    }

    /// Appends the values of the packed chain to `mu`.
    fn unpack(&self, chain: &[u8], mu: &mut Vec<u8>) -> Result<()> {
        let mut b = Bytes::new(chain);
        let (value, skiplen) = b.varint_u32()?;
        let rest = &chain[skiplen as usize..];
        if value == 0 {
            return append(mu, rest);
        }
        let uncompressed = u64::from(value);
        if uncompressed > CHAIN_MAX {
            return Err(ReaderError::Limit(format!(
                "a chain states {uncompressed} bytes of output, the most read is {CHAIN_MAX}"
            )));
        }
        match self.pack {
            PackType::Lz4 => lz4_append(rest, uncompressed, mu),
            PackType::FastLz => {
                let v = fastlz::decompress(rest, to_usize(uncompressed, "a block")?)?;
                append(mu, &v)
            }
            PackType::Zlib => {
                // The compressed length counts the length number too, as the standard has it;
                // the length number is at the start of the block and not part of the zlib
                // data. Signals are always decompressed, also when both lengths are equal.
                let v = zlib_bytes(rest, uncompressed)?;
                append(mu, &v)
            }
        }
    }
}

fn signal_outside(s: u32, meta: &FstMeta) -> ReaderError {
    ReaderError::Corrupt(format!("signal {s} of {} signals", meta.signals.len()))
}

impl Frame {
    fn new(meta: &FstMeta, bytes: Vec<u8>) -> Result<Self> {
        let n = meta.signals.len();
        let mut pos: Vec<u64> = Vec::new();
        pos.try_reserve_exact(n + 1)
            .map_err(|_| ReaderError::NoMemory("no memory for a frame".into()))?;
        let mut at = 0u64;
        for info in &meta.signals {
            pos.push(at);
            at = add(at, u64::from(info.len()))?;
        }
        pos.push(at);
        if at > bytes.len() as u64 {
            return corrupt("a block ends inside a value");
        }
        Ok(Self { bytes, pos })
    }
}

/// One chain of a set: its signal, its slot, the place of its unpacked bytes and the state of
/// its walk.
#[derive(Debug)]
struct Chain {
    signal: u32,
    slot: u32,
    /// The first byte of the chain in `mu`; `head` is where a walk in steps is.
    first: usize,
    head: usize,
    end: usize,
    scatter: u32,
}

/// The unpacked chains of a set of signals of one section, and the buffers of their walk. It is
/// filled by [`SectionIndex::load_chains`].
#[derive(Debug, Default)]
pub struct Chains {
    mu: Vec<u8>,
    list: Vec<Chain>,
    tc_head: Vec<u32>,
    buffer: Vec<u8>,
    /// The first time step that `walk_steps` has not done.
    step: usize,
}

/// Calls `callback` with the value that follows the number `vli` in `at`; returns the bytes of
/// the value after the number.
fn emit<E>(
    endian: FloatEndian,
    info: SignalInfo,
    at: &mut Bytes<'_>,
    vli: u32,
    buffer: &mut Vec<u8>,
    callback: impl FnOnce(FstSignalValue<'_>) -> std::result::Result<(), E>,
) -> std::result::Result<u32, ReadSignalsError<E>> {
    Ok(match info.len() {
        _ if info.is_real() => {
            let v = float(at.take(8)?, endian)?;
            callback(FstSignalValue::Real(v)).map_err(ReadSignalsError::Callback)?;
            8
        }
        1 => {
            let c = one_bit_char(vli);
            callback(FstSignalValue::String(&[c])).map_err(ReadSignalsError::Callback)?;
            0
        }
        0 => {
            let (len, skiplen2) = at.varint_u32()?;
            let value = at.take(len as usize)?;
            callback(FstSignalValue::String(value)).map_err(ReadSignalsError::Callback)?;
            len.checked_add(skiplen2)
                .ok_or_else(|| ReaderError::Corrupt("a value is too long".into()))?
        }
        n => {
            let n = n as usize;
            if vli & 1 == 0 {
                let read_len = n.div_ceil(8);
                let raw = at.take(read_len)?;
                digital_to_chars(raw, n, buffer)?;
                callback(FstSignalValue::String(&buffer[..]))
                    .map_err(ReadSignalsError::Callback)?;
                read_len as u32
            } else {
                let value = at.take(n)?;
                callback(FstSignalValue::String(value)).map_err(ReadSignalsError::Callback)?;
                n as u32
            }
        }
    })
}

impl Chains {
    /// Drops the chains and keeps the buffers.
    pub fn clear(&mut self) {
        self.mu.clear();
        self.list.clear();
        self.tc_head.clear();
        self.step = 0;
    }

    /// The bytes of the unpacked values: the memory the chains hold.
    #[must_use]
    pub fn raw_bytes(&self) -> usize {
        self.mu.len()
    }

    /// The number of chains.
    #[must_use]
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// True when no signal has data.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The slot of chain `i` (the position of its signal in the list the load was given, plus
    /// its slot base) and the signal.
    #[must_use]
    pub fn chain(&self, i: usize) -> Option<(u32, u32)> {
        self.list.get(i).map(|c| (c.slot, c.signal))
    }

    fn bytes_of(&self, c: &Chain) -> Result<&[u8]> {
        self.mu
            .get(c.first..c.end)
            .ok_or_else(|| ReaderError::Corrupt("a chain is outside its block".into()))
    }

    /// Calls `callback` with every change of chain `i` up to `end`, in the order of time. Chains
    /// are independent, so the chains of a set may be read in any order or in parallel (each with
    /// its own `buffer`). The walk starts at the first byte of the chain, also after
    /// [`Chains::start`] and [`Chains::walk_steps`], which do not change the chains.
    ///
    /// # Errors
    ///
    /// The error of the callback, and [`ReaderError::Corrupt`] for a chain that is not valid.
    pub fn walk_chain<E>(
        &self,
        meta: &FstMeta,
        index: &SectionIndex,
        i: usize,
        end: u64,
        buffer: &mut Vec<u8>,
        callback: &mut impl FnMut(u64, FstSignalValue<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), ReadSignalsError<E>> {
        let Some(chain) = self.list.get(i) else {
            return Ok(());
        };
        let times = &index.times;
        if times.is_empty() {
            return Ok(());
        }
        let info = meta.signals[chain.signal as usize];
        let bytes = self.bytes_of(chain)?;
        let mut pos = 0usize;
        let mut time_id = 0usize;
        while pos < bytes.len() {
            let mut at = Bytes::new(&bytes[pos..]);
            let (vli, skiplen) = at.varint_u32()?;
            let tdelta = if info.len() == 1 {
                (vli >> (2u32 << (vli & 1))) as usize
            } else {
                (vli >> 1) as usize
            };
            time_id = time_id
                .checked_add(tdelta)
                .filter(|&t| t < times.len())
                .ok_or_else(|| ReaderError::Corrupt("a change is after the time table".into()))?;
            let time = times[time_id];
            if time > end {
                break;
            }
            let value_len = emit(meta.float_endian, info, &mut at, vli, buffer, |v| {
                callback(time, v)
            })?;
            let total = skiplen
                .checked_add(value_len)
                .ok_or_else(|| ReaderError::Corrupt("a value is too long".into()))?
                as usize;
            if total > bytes.len() - pos {
                return Err(ReaderError::Corrupt("a value is longer than its chain".into()).into());
            }
            pos += total;
        }
        Ok(())
    }

    /// Calls `callback` with every change of the chains up to `end`, in the order of time: the
    /// time, the signal, the slot and the value. The chains are used up.
    ///
    /// # Errors
    ///
    /// The error of the callback, and [`ReaderError::Corrupt`] for a chain that is not valid.
    pub fn walk<E>(
        &mut self,
        meta: &FstMeta,
        index: &SectionIndex,
        end: u64,
        callback: &mut impl FnMut(u64, u32, u32, FstSignalValue<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), ReadSignalsError<E>> {
        self.start(meta, index)?;
        self.walk_steps(meta, index, usize::MAX, end, callback)
            .map(|_| ())
    }

    /// Starts a walk in steps: puts every chain at its first change. A walk in steps is
    /// [`Chains::start`] and then [`Chains::walk_steps`] until it returns `Ok(true)`.
    ///
    /// # Errors
    ///
    /// [`ReaderError::Corrupt`] for a chain that is not valid.
    pub fn start(&mut self, meta: &FstMeta, index: &SectionIndex) -> Result<()> {
        let Self {
            mu,
            list,
            tc_head,
            step,
            ..
        } = self;
        *step = 0;
        let times = &index.times;
        let steps = times.len().max(1);
        tc_head.clear();
        tc_head
            .try_reserve_exact(steps)
            .map_err(|_| ReaderError::NoMemory("no memory for a time table".into()))?;
        tc_head.resize(steps, 0);
        for (ci, chain) in list.iter_mut().enumerate() {
            let bytes = mu
                .get(chain.head..chain.end)
                .ok_or_else(|| ReaderError::Corrupt("a chain is outside its block".into()))?;
            let tdelta = if meta.signals[chain.signal as usize].len() == 1 {
                one_bit_time_delta(bytes, 0)?
            } else {
                multi_bit_time_delta(bytes, 0)?
            };
            let Some(slot) = tc_head.get_mut(tdelta) else {
                return corrupt("a change is after the time table");
            };
            chain.scatter = *slot;
            *slot = u32::try_from(ci + 1)
                .map_err(|_| ReaderError::Limit("more than 2^32 signals".into()))?;
        }
        Ok(())
    }

    /// The time steps of the section that are still to do after [`Chains::start`] and the
    /// steps done.
    #[must_use]
    pub fn steps_left(&self, index: &SectionIndex) -> usize {
        index.times.len().saturating_sub(self.step)
    }

    /// Calls `callback` with every change of the next `count` time steps up to `end`, in the
    /// order of time. Returns `Ok(true)` when the section is done (its last step, or a time
    /// after `end`, was reached).
    ///
    /// # Errors
    ///
    /// The error of the callback, and [`ReaderError::Corrupt`] for a chain that is not valid.
    pub fn walk_steps<E>(
        &mut self,
        meta: &FstMeta,
        index: &SectionIndex,
        count: usize,
        end: u64,
        callback: &mut impl FnMut(u64, u32, u32, FstSignalValue<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<bool, ReadSignalsError<E>> {
        let Self {
            mu,
            list,
            tc_head,
            buffer,
            step,
        } = self;
        let times = &index.times;
        let stop = step.saturating_add(count).min(times.len());
        let outside = || ReaderError::Corrupt("a chain is outside its block".into());
        let part_bytes = |c: &Chain| -> std::result::Result<&[u8], ReaderError> {
            mu.get(c.head..c.end).ok_or_else(outside)
        };
        if *step < stop && tc_head.len() < times.len().max(1) {
            return Err(ReaderError::Corrupt("the chains are not started".into()).into());
        }
        while *step < stop {
            let time_id = *step;
            let time = times[time_id];
            if time > end {
                *step = times.len();
                return Ok(true);
            }
            while tc_head[time_id] != 0 {
                let ci = (tc_head[time_id] - 1) as usize;
                let Some(chain) = list.get_mut(ci) else {
                    return Err(ReaderError::Corrupt("a chain is not in the set".into()).into());
                };
                // The value is read from this chain only: a corrupt length cannot reach the
                // bytes of the next chain.
                let bytes = part_bytes(chain)?;
                let mut at = Bytes::new(bytes);
                let (vli, skiplen) = at.varint_u32()?;
                let info = meta.signals[chain.signal as usize];
                let (signal, slot) = (chain.signal, chain.slot);
                let value_len = emit(meta.float_endian, info, &mut at, vli, buffer, |v| {
                    callback(time, signal, slot, v)
                })?;
                let total = skiplen
                    .checked_add(value_len)
                    .ok_or_else(|| ReaderError::Corrupt("a value is too long".into()))?
                    as usize;
                if total > chain.end - chain.head {
                    return Err(
                        ReaderError::Corrupt("a value is longer than its chain".into()).into(),
                    );
                }
                chain.head += total;
                tc_head[time_id] = chain.scatter;
                chain.scatter = 0;
                if chain.head < chain.end {
                    let bytes = part_bytes(chain)?;
                    let tdelta = if info.len() == 1 {
                        one_bit_time_delta(bytes, 0)?
                    } else {
                        multi_bit_time_delta(bytes, 0)?
                    };
                    let target = time_id.checked_add(tdelta).filter(|&t| t < tc_head.len());
                    let Some(target) = target else {
                        return Err(ReaderError::Corrupt(
                            "a change is after the time table".into(),
                        )
                        .into());
                    };
                    chain.scatter = tc_head[target];
                    tc_head[target] = (ci + 1) as u32;
                }
            }
            *step += 1;
        }
        Ok(*step >= times.len())
    }
}
