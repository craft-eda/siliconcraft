// Copyright 2023 The Regents of the University of California
// Copyright 2024-2026 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
// The description of a file (`FstMeta`), the hierarchy and the passes over the values.
//
// Memory of a pass: the signal set (1 bit per signal), the table of the data of the signals of
// one section (12 bytes per signal of the file), the packed values of the selected signals of
// one section, and 4 bytes per time step of that section for the time table and the chains.

use std::io::{Read, Seek, SeekFrom};

use crate::error::{ReadSignalsError, ReaderError, Result, corrupt};
use crate::io::{
    Bytes, add, lz4_bytes, read_bytes, read_gzip_bytes, read_i8, read_u8, read_u64,
    read_zlib_bytes, seek, sub, to_usize,
};
use crate::section::{Chains, SectionIndex};
use crate::types::{
    ATTRIBUTE_MAX, BitMask, Blackout, BlockType, DataSection, DataSectionKind, FloatEndian,
    FstHeader, FstHierarchyEntry, FstVarKind, HierarchyCompression, NAME_MAX, SignalInfo,
};

/// The length of the header block, with its section length.
const HEADER_LENGTH: u64 = 329;
const VERSION_LEN: usize = 128;
const DATE_LEN: usize = 119;
const ENDIAN_TEST: f64 = std::f64::consts::E;
/// The most signals: handles are 32 bit numbers.
const MAX_SIGNALS: u64 = u32::MAX as u64 - 1;

/// What a pass reads: all changes up to `end`, of the signals in `include`.
pub struct FstFilter<'a> {
    /// The last time to read (default: the end of the file).
    pub end: Option<u64>,
    /// The signals, by index from 0.
    pub include: &'a [u32],
}

/// A value of a signal.
pub enum FstSignalValue<'a> {
    /// The characters of a bit vector, most significant first: `0 1 x z h u w l -`.
    String(&'a [u8]),
    /// A real.
    Real(f64),
}

/// The description of an FST file: its header, geometry, blackouts and data sections. Read once
/// with [`FstMeta::read`]; passes over the file take it by reference.
#[derive(Debug)]
pub struct FstMeta {
    header: FstHeader,
    pub(crate) signals: Vec<SignalInfo>,
    blackouts: Vec<Blackout>,
    pub(crate) sections: Vec<DataSection>,
    pub(crate) float_endian: FloatEndian,
    hierarchy: (HierarchyCompression, u64),
}

#[derive(Default)]
struct Scan {
    header: Option<(FstHeader, FloatEndian)>,
    signals: Option<Vec<SignalInfo>>,
    blackouts: Option<Vec<Blackout>>,
    hierarchy: Option<(HierarchyCompression, u64)>,
}

impl FstMeta {
    /// Reads the blocks of the file. The values are not read.
    ///
    /// # Errors
    ///
    /// [`ReaderError::Corrupt`] for a file that is not FST, is cut or is incomplete,
    /// [`ReaderError::Unsupported`] for a file in a gzip wrapper, and the other errors.
    pub fn read<R: Read + Seek>(input: &mut R) -> Result<Self> {
        let file_len = input.seek(SeekFrom::End(0))?;
        seek(input, 0)?;
        let mut scan = Scan::default();
        let mut sections: Vec<DataSection> = Vec::new();
        let mut pos = 0u64;
        while pos < file_len {
            seek(input, pos)?;
            let tpe = read_u8(input)?;
            let Some(block) = BlockType::from_u8(tpe) else {
                return corrupt(format!("block type {tpe} at byte {pos} is not known"));
            };
            let section_length = read_u64(input)?;
            if block == BlockType::Skip && section_length == 0 {
                break;
            }
            if block == BlockType::GZipWrapper {
                return Err(ReaderError::Unsupported(
                    "an FST file in a gzip wrapper".to_owned(),
                ));
            }
            // The section length counts its own 8 bytes and not the type byte.
            let end = add(pos + 1, section_length)?;
            if section_length < 8 {
                return corrupt(format!(
                    "the block at byte {pos} has the length {section_length}, shorter than its own length field"
                ));
            }
            if end > file_len {
                return corrupt(format!(
                    "the block at byte {pos} has the length {section_length} and the file {file_len} bytes: the file is cut"
                ));
            }
            match block {
                BlockType::Header => {
                    if scan.header.is_some() {
                        return corrupt("the file has two header blocks");
                    }
                    scan.header = Some(read_header(input, section_length)?);
                }
                BlockType::VcData
                | BlockType::VcDataDynamicAlias
                | BlockType::VcDataDynamicAlias2 => {
                    let kind = match block {
                        BlockType::VcData => DataSectionKind::Standard,
                        BlockType::VcDataDynamicAlias => DataSectionKind::DynamicAlias,
                        _ => DataSectionKind::DynamicAlias2,
                    };
                    if section_length < 32 {
                        return corrupt("a data block is shorter than its header");
                    }
                    let start_time = read_u64(input)?;
                    let end_time = read_u64(input)?;
                    if end_time < start_time {
                        return corrupt(format!(
                            "the data block at byte {pos} ends at {end_time}, before it starts at {start_time}"
                        ));
                    }
                    if let Some(prev) = sections.last() {
                        if start_time < prev.end_time {
                            return corrupt(format!(
                                "the data block at byte {pos} starts at {start_time}, before the block before it ends at {}",
                                prev.end_time
                            ));
                        }
                    }
                    sections.push(DataSection {
                        offset: pos + 1,
                        start_time,
                        end_time,
                        kind,
                    });
                }
                BlockType::Blackout => {
                    scan.blackouts = Some(read_blackout(input, section_length)?);
                }
                BlockType::Geometry => {
                    if scan.signals.is_some() {
                        return corrupt("the file has two geometry blocks");
                    }
                    scan.signals = Some(read_geometry(input, section_length)?);
                }
                BlockType::Hierarchy | BlockType::HierarchyLz4 | BlockType::HierarchyLz4Duo => {
                    if scan.hierarchy.is_some() {
                        return corrupt("the file has two hierarchy blocks");
                    }
                    let c = match block {
                        BlockType::Hierarchy => HierarchyCompression::ZLib,
                        BlockType::HierarchyLz4 => HierarchyCompression::Lz4,
                        _ => HierarchyCompression::Lz4Duo,
                    };
                    scan.hierarchy = Some((c, pos + 1));
                }
                BlockType::GZipWrapper | BlockType::Skip => {}
            }
            pos = end;
        }
        let Some((mut header, float_endian)) = scan.header else {
            return corrupt("the file has no header block: it is not an FST file");
        };
        let Some(signals) = scan.signals else {
            return Err(ReaderError::Corrupt(
                "the file is incomplete: it has no geometry block (the side file `.fst.hier` is not read)"
                    .to_owned(),
            ));
        };
        let Some(hierarchy) = scan.hierarchy else {
            return corrupt(
                "the file is incomplete: it has no hierarchy block (the side file `.fst.hier` is not read)",
            );
        };
        // A writer that did not finish leaves the times of the header at 0.
        if let (Some(first), Some(last)) = (sections.first(), sections.last()) {
            if header.start_time == 0 && header.end_time == 0 {
                header.start_time = first.start_time;
            }
            header.end_time = header.end_time.max(last.end_time);
        }
        if header.max_handle != signals.len() as u64 {
            header.max_handle = signals.len() as u64;
        }
        Ok(Self {
            header,
            signals,
            blackouts: scan.blackouts.unwrap_or_default(),
            sections,
            float_endian,
            hierarchy,
        })
    }

    /// What the header says about the file.
    #[must_use]
    pub fn header(&self) -> &FstHeader {
        &self.header
    }

    /// The number of signals (handles) of the file.
    #[must_use]
    pub fn signal_count(&self) -> usize {
        self.signals.len()
    }

    /// The length in bits of the signal with index `idx` (from 0), or `None` for a real, a
    /// variable length signal or an index outside the file.
    #[must_use]
    pub fn signal_bits(&self, idx: u32) -> Option<u32> {
        match self.signals.get(idx as usize)? {
            SignalInfo::Bits(n) if *n > 0 => Some(*n),
            _ => None,
        }
    }

    /// The points where the writer turned the dump off and on, in file order.
    #[must_use]
    pub fn blackouts(&self) -> &[Blackout] {
        &self.blackouts
    }

    /// Reads the hierarchy and calls `callback` for every item.
    ///
    /// # Errors
    ///
    /// The errors of a block that is cut or not valid.
    pub fn read_hierarchy<R: Read + Seek>(
        &self,
        input: &mut R,
        mut callback: impl FnMut(FstHierarchyEntry) -> Result<()>,
    ) -> Result<()> {
        let (compression, offset) = self.hierarchy;
        seek(input, offset)?;
        let section_length = read_u64(input)?;
        let uncompressed_length = read_u64(input)?;
        let compressed_length = sub(section_length, 16)?;
        let bytes = match compression {
            HierarchyCompression::ZLib => {
                read_gzip_bytes(input, uncompressed_length, compressed_length)?
            }
            HierarchyCompression::Lz4 => {
                let packed = read_bytes(input, compressed_length)?;
                lz4_bytes(&packed, uncompressed_length)?
            }
            HierarchyCompression::Lz4Duo => {
                let packed = read_bytes(input, compressed_length)?;
                let mut b = Bytes::new(&packed);
                let (len1, _) = b.varint_u64()?;
                let rest = b.take(b.len())?;
                let level1 = lz4_bytes(rest, len1)?;
                lz4_bytes(&level1, uncompressed_length)?
            }
        };
        let mut b = Bytes::new(&bytes);
        let mut handles = 0u32;
        while !b.is_empty() {
            let entry = read_hierarchy_entry(&mut b, &mut handles, self.signals.len())?;
            callback(entry)?;
        }
        Ok(())
    }

    /// One pass over the values of the signals in `filter`: calls `callback` with the time, the
    /// signal index and the value, in the order of time, up to the end of the filter.
    ///
    /// # Errors
    ///
    /// The errors of a block that is cut or not valid, and the error of the callback.
    pub fn read_signals<R: Read + Seek, E>(
        &self,
        input: &mut R,
        filter: &FstFilter<'_>,
        mut callback: impl FnMut(u64, u32, FstSignalValue<'_>) -> std::result::Result<(), E>,
    ) -> std::result::Result<(), ReadSignalsError<E>> {
        let mut mask = BitMask::new(self.signals.len())?;
        for &s in filter.include {
            if s as usize >= self.signals.len() {
                return Err(ReaderError::Corrupt(format!(
                    "signal {s} of {} signals",
                    self.signals.len()
                ))
                .into());
            }
            mask.set(s as usize);
        }
        let end = filter.end.unwrap_or(self.header.end_time);
        let signals: Vec<u32> = mask.iter().map(|s| s as u32).collect();
        let mut first = true;
        let mut scratch: Vec<u8> = Vec::new();
        let mut chains = Chains::default();
        for (i, section) in self.sections.iter().enumerate() {
            if section.start_time > end {
                continue;
            }
            let index = self.read_section(input, i, first)?;
            first = false;
            for &s in &signals {
                if let Some(v) = index.frame_value(self, s)? {
                    callback(index.start_time(), s, v).map_err(ReadSignalsError::Callback)?;
                }
            }
            index.load_chains(self, input, &signals, &mut chains, &mut scratch)?;
            chains.walk(self, &index, end, &mut |t, s, _slot, v| callback(t, s, v))?;
        }
        Ok(())
    }

    /// The number of data sections of the file.
    #[must_use]
    pub fn section_count(&self) -> usize {
        self.sections.len()
    }

    /// The first and the last time of data section `i`, or `None` for an index outside the
    /// file.
    #[must_use]
    pub fn section_span(&self, i: usize) -> Option<(u64, u64)> {
        self.sections.get(i).map(|s| (s.start_time, s.end_time))
    }

    /// Reads the time table and the table of the chains of data section `i`, and, when
    /// `first` is set and the section has no change at its start time, its frame (the values
    /// at the start of the file). The values of the chains are not read.
    ///
    /// # Errors
    ///
    /// [`ReaderError::Corrupt`] for an index outside the file and for a block that is cut or
    /// not valid, and the other errors of a read.
    pub fn read_section<R: Read + Seek>(
        &self,
        input: &mut R,
        i: usize,
        first: bool,
    ) -> Result<SectionIndex> {
        let Some(section) = self.sections.get(i) else {
            return corrupt(format!(
                "data section {i} of {} sections",
                self.sections.len()
            ));
        };
        SectionIndex::read(self, input, section, first)
    }
}

pub(crate) fn read_varint_u64(input: &mut impl Read) -> Result<(u64, usize)> {
    let mut res = 0u64;
    for ii in 0..10usize {
        let b = read_u8(input)?;
        let v = u64::from(b & 0x7f);
        if ii == 9 && v > 1 {
            return corrupt("a number of more than 64 bits");
        }
        res |= v << (7 * ii);
        if b & 0x80 == 0 {
            return Ok((res, ii + 1));
        }
    }
    corrupt("a number of more than 64 bits")
}

const RCV_STR: [u8; 8] = *b"xzhuwl-?";

pub(crate) fn one_bit_char(vli: u32) -> u8 {
    if vli & 1 == 0 {
        (((vli >> 1) & 1) as u8) | b'0'
    } else {
        RCV_STR[((vli >> 1) & 7) as usize]
    }
}

/// The characters of a two state value of `len` bits in `bytes` (most significant first).
pub(crate) fn digital_to_chars(bytes: &[u8], len: usize, out: &mut Vec<u8>) -> Result<()> {
    if bytes.len() < len.div_ceil(8) {
        return corrupt("a value is shorter than its signal");
    }
    out.clear();
    out.try_reserve(len)
        .map_err(|_| ReaderError::NoMemory("no memory for a value".into()))?;
    for ii in 0..len {
        let bit = (bytes[ii / 8] >> (7 - (ii & 7))) & 1;
        out.push(bit | b'0');
    }
    Ok(())
}

fn read_header(input: &mut impl Read, section_length: u64) -> Result<(FstHeader, FloatEndian)> {
    if section_length != HEADER_LENGTH {
        return corrupt(format!(
            "the header block has the length {section_length}, it needs {HEADER_LENGTH}"
        ));
    }
    let start_time = read_u64(input)?;
    let end_time = read_u64(input)?;
    let raw = read_bytes(input, 8)?;
    let mut b8 = [0u8; 8];
    b8.copy_from_slice(&raw);
    let endian = if f64::from_le_bytes(b8) == ENDIAN_TEST {
        FloatEndian::Little
    } else if f64::from_be_bytes(b8) == ENDIAN_TEST {
        FloatEndian::Big
    } else {
        return corrupt("the header has no endian test value: it is not an FST file");
    };
    let _memory_used_by_writer = read_u64(input)?;
    let _scope_count = read_u64(input)?;
    let var_count = read_u64(input)?;
    let max_handle = read_u64(input)?;
    let _vc_section_count = read_u64(input)?;
    let timescale_exponent = read_i8(input)?;
    // The version and date strings are not used.
    read_bytes(input, (VERSION_LEN + DATE_LEN) as u64)?;
    let _file_type = read_u8(input)?;
    let time_zero = read_u64(input)?;
    Ok((
        FstHeader {
            start_time,
            end_time,
            var_count,
            max_handle,
            timescale_exponent,
            time_zero: time_zero as i64,
        },
        endian,
    ))
}

fn read_geometry(input: &mut impl Read, section_length: u64) -> Result<Vec<SignalInfo>> {
    let uncompressed_length = read_u64(input)?;
    let max_handle = read_u64(input)?;
    let compressed_length = sub(section_length, 3 * 8)?;
    let bytes = read_zlib_bytes(input, uncompressed_length, compressed_length, true)?;
    // Every signal takes at least one byte.
    if max_handle > bytes.len() as u64 || max_handle > MAX_SIGNALS {
        return Err(ReaderError::Limit(format!(
            "the geometry states {max_handle} signals, its data holds {} bytes",
            bytes.len()
        )));
    }
    let n = to_usize(max_handle, "the number of signals")?;
    let mut signals: Vec<SignalInfo> = Vec::new();
    signals
        .try_reserve_exact(n)
        .map_err(|_| ReaderError::NoMemory(format!("no memory for {n} signals")))?;
    let mut b = Bytes::new(&bytes);
    for _ in 0..n {
        let (v, _) = b.varint_u32()?;
        signals.push(SignalInfo::from_file(v));
    }
    Ok(signals)
}

fn read_blackout(input: &mut impl Read, section_length: u64) -> Result<Vec<Blackout>> {
    let bytes = read_bytes(input, sub(section_length, 8)?)?;
    let mut b = Bytes::new(&bytes);
    let (n, _) = b.varint_u32()?;
    // Every blackout takes at least two bytes.
    if u64::from(n) > bytes.len() as u64 / 2 {
        return Err(ReaderError::Limit(format!(
            "{n} blackouts do not fit in a block of {} bytes",
            bytes.len()
        )));
    }
    let mut out: Vec<Blackout> = Vec::new();
    out.try_reserve_exact(n as usize)
        .map_err(|_| ReaderError::NoMemory("no memory for the blackouts".into()))?;
    let mut time = 0u64;
    for _ in 0..n {
        let active = b.u8()? != 0;
        let (delta, _) = b.varint_u64()?;
        time = add(time, delta)?;
        out.push(Blackout { time, active });
    }
    Ok(out)
}

pub(crate) fn read_time_table(
    input: &mut (impl Read + Seek),
    section_start: u64,
    section_length: u64,
) -> Result<(u64, Vec<u64>)> {
    // The meta data of the time table are the last 24 bytes of the section.
    let end = add(section_start, section_length)?;
    seek(input, sub(end, 3 * 8)?)?;
    let uncompressed_length = read_u64(input)?;
    let compressed_length = read_u64(input)?;
    let number_of_items = read_u64(input)?;
    if compressed_length > section_length {
        return corrupt("a time table is longer than its block");
    }
    seek(input, sub(end, add(3 * 8, compressed_length)?)?)?;
    let bytes = read_zlib_bytes(input, uncompressed_length, compressed_length, true)?;
    // Every time step takes at least one byte.
    if number_of_items > bytes.len() as u64 {
        return Err(ReaderError::Limit(format!(
            "a time table of {number_of_items} steps has {} bytes",
            bytes.len()
        )));
    }
    let n = to_usize(number_of_items, "a time table")?;
    let mut table: Vec<u64> = Vec::new();
    table
        .try_reserve_exact(n)
        .map_err(|_| ReaderError::NoMemory(format!("no memory for {n} time steps")))?;
    let mut b = Bytes::new(&bytes);
    let mut t = 0u64;
    for _ in 0..n {
        let (d, _) = b.varint_u64()?;
        t = add(t, d)?;
        table.push(t);
    }
    Ok((add(compressed_length, 3 * 8)?, table))
}

/// Where the data of a signal is inside a data block.
#[derive(Clone, Copy, Debug)]
enum Loc {
    None,
    Alias(u32),
    Offset(u32, u32),
}

#[derive(Debug)]
pub(crate) struct Table {
    locs: Vec<Loc>,
}

pub(crate) struct Entry {
    pub(crate) offset: u64,
    pub(crate) len: u32,
}

impl Table {
    pub(crate) fn entry(&self, idx: usize) -> Result<Option<Entry>> {
        let Some(loc) = self.locs.get(idx) else {
            return Ok(None);
        };
        let at = |o: u32, l: u32| Entry {
            offset: u64::from(o),
            len: l,
        };
        match *loc {
            Loc::None => Ok(None),
            Loc::Offset(o, l) => Ok(Some(at(o, l))),
            Loc::Alias(a) => match self.locs.get(a as usize) {
                Some(&Loc::Offset(o, l)) => Ok(Some(at(o, l))),
                _ => corrupt("an alias does not point to a signal with data"),
            },
        }
    }
}

fn locs_vec(n: usize) -> Result<Vec<Loc>> {
    let mut v: Vec<Loc> = Vec::new();
    v.try_reserve_exact(n)
        .map_err(|_| ReaderError::NoMemory(format!("no memory for the table of {n} signals")))?;
    v.resize(n, Loc::None);
    Ok(v)
}

/// The offset of a data chain: the previous one plus a step, never 0.
fn step_offset(prev: Option<u32>, step: i64) -> Result<u32> {
    let base = i64::from(prev.unwrap_or(0));
    match base.checked_add(step).and_then(|v| u32::try_from(v).ok()) {
        Some(v) if v > 0 => Ok(v),
        _ => corrupt("the offset of a signal is not valid"),
    }
}

/// The length of the chain that began at `prev`, ending at `next`.
fn chain_len(prev: u32, next: u32) -> Result<u32> {
    match next.checked_sub(prev) {
        Some(l) if l > 0 => Ok(l),
        _ => corrupt("the data of a signal has no length"),
    }
}

pub(crate) fn read_signal_locs(
    input: &mut (impl Read + Seek),
    chain_len_offset: u64,
    kind: DataSectionKind,
    max_handle: usize,
    start: u64,
) -> Result<Table> {
    seek(input, chain_len_offset)?;
    let chain_compressed_length = read_u64(input)?;
    let chain_start = sub(chain_len_offset, chain_compressed_length)?;
    seek(input, chain_start)?;
    let chain_bytes = read_bytes(input, chain_compressed_length)?;
    let last = u32::try_from(sub(chain_start, start)?)
        .map_err(|_| ReaderError::Limit("a data block of more than 4 GiB".into()))?;
    let mut table = Table {
        locs: locs_vec(max_handle)?,
    };
    let mut b = Bytes::new(&chain_bytes);
    let mut idx = 0usize;
    let mut offset: Option<u32> = None;
    let mut prev_idx = 0usize;
    let mut prev_alias = 0u32;
    let too_many = || ReaderError::Corrupt("a chain table has more signals than the file".into());
    if kind == DataSectionKind::DynamicAlias2 {
        while !b.is_empty() {
            if b.peek()? & 1 == 1 {
                let shval = b.varint_i64()? >> 1;
                match shval.cmp(&0) {
                    std::cmp::Ordering::Greater => {
                        let new = step_offset(offset, shval)?;
                        if let Some(p) = offset {
                            table.locs[prev_idx] = Loc::Offset(p, chain_len(p, new)?);
                        }
                        offset = Some(new);
                        prev_idx = idx;
                        if idx >= max_handle {
                            return Err(too_many());
                        }
                        idx += 1;
                    }
                    std::cmp::Ordering::Less => {
                        prev_alias = u32::try_from(-shval - 1)
                            .map_err(|_| ReaderError::Corrupt("an alias is not valid".into()))?;
                        *table.locs.get_mut(idx).ok_or_else(too_many)? = Loc::Alias(prev_alias);
                        idx += 1;
                    }
                    std::cmp::Ordering::Equal => {
                        *table.locs.get_mut(idx).ok_or_else(too_many)? = Loc::Alias(prev_alias);
                        idx += 1;
                    }
                }
            } else {
                let (value, _) = b.varint_u32()?;
                idx = idx
                    .checked_add((value >> 1) as usize)
                    .ok_or_else(too_many)?;
            }
            if idx > max_handle {
                return Err(too_many());
            }
        }
    } else {
        while !b.is_empty() {
            let (raw, _) = b.varint_u32()?;
            if raw == 0 {
                let (raw_alias, _) = b.varint_u32()?;
                let alias = raw_alias
                    .checked_sub(1)
                    .ok_or_else(|| ReaderError::Corrupt("an alias is not valid".into()))?;
                *table.locs.get_mut(idx).ok_or_else(too_many)? = Loc::Alias(alias);
                idx += 1;
            } else if raw & 1 == 1 {
                let new = step_offset(offset, i64::from(raw >> 1))?;
                if let Some(p) = offset {
                    table.locs[prev_idx] = Loc::Offset(p, chain_len(p, new)?);
                }
                offset = Some(new);
                prev_idx = idx;
                if idx >= max_handle {
                    return Err(too_many());
                }
                idx += 1;
            } else {
                idx = idx.checked_add((raw >> 1) as usize).ok_or_else(too_many)?;
                if idx > max_handle {
                    return Err(too_many());
                }
            }
        }
    }
    if let Some(p) = offset {
        table.locs[prev_idx] = Loc::Offset(p, chain_len(p, last)?);
    }
    Ok(table)
}

const TPE_SCOPE: u8 = 254;
const TPE_UP_SCOPE: u8 = 255;
const TPE_ATTRIBUTE_BEGIN: u8 = 252;
const TPE_ATTRIBUTE_END: u8 = 253;

/// The number of scope types (module to SV array) and variable types.
const SCOPE_TYPES: u8 = 23;
const VAR_TYPES: u8 = 30;
const VAR_DIRECTIONS: u8 = 6;
const PORT: u8 = 18;
const EVENT: u8 = 0;
const GENERIC_STRING: u8 = 21;

fn var_kind(tpe: u8, length: u32) -> FstVarKind {
    match tpe {
        3 | 4 | 20 | 29 => FstVarKind::Real,
        PORT => FstVarKind::Port,
        GENERIC_STRING => FstVarKind::Text,
        EVENT => FstVarKind::Event,
        _ if length == 0 => FstVarKind::Event,
        _ => FstVarKind::Bits,
    }
}

fn read_hierarchy_entry(
    b: &mut Bytes<'_>,
    handles: &mut u32,
    signals: usize,
) -> Result<FstHierarchyEntry> {
    let tpe = b.u8()?;
    Ok(match tpe {
        TPE_SCOPE => {
            let scope_type = b.u8()?;
            if scope_type >= SCOPE_TYPES {
                return corrupt(format!("scope type {scope_type} is not known"));
            }
            let name = b.c_str(NAME_MAX)?;
            let _component = b.c_str(NAME_MAX)?;
            FstHierarchyEntry::Scope { name }
        }
        0..VAR_TYPES => {
            let direction = b.u8()?;
            if direction >= VAR_DIRECTIONS {
                return corrupt(format!("variable direction {direction} is not known"));
            }
            let name = b.c_str(NAME_MAX)?;
            let (raw_length, _) = b.varint_u32()?;
            let length = raw_length;
            let (alias, _) = b.varint_u32()?;
            let (signal, is_alias) = if alias == 0 {
                *handles = handles
                    .checked_add(1)
                    .ok_or_else(|| ReaderError::Limit("more than 2^32 signals".into()))?;
                (*handles - 1, false)
            } else {
                (alias - 1, true)
            };
            if signal as usize >= signals || (is_alias && signal >= *handles) {
                return corrupt(format!(
                    "variable `{name}` has the signal {} of {signals} signals",
                    signal + 1
                ));
            }
            FstHierarchyEntry::Var {
                kind: var_kind(tpe, length),
                name,
                length,
                signal,
                is_alias,
            }
        }
        TPE_UP_SCOPE => FstHierarchyEntry::UpScope,
        TPE_ATTRIBUTE_BEGIN => {
            let attr = b.u8()?;
            let subtype = b.u8()?;
            match attr {
                0 => {
                    if subtype > 8 {
                        return corrupt(format!("attribute subtype {subtype} is not known"));
                    }
                    if subtype == 4 || subtype == 5 {
                        // The second argument is stored where the name goes.
                        b.varint_u64()?;
                        if b.u8()? != 0 {
                            return corrupt("an attribute argument has no end");
                        }
                    } else {
                        b.c_str(ATTRIBUTE_MAX)?;
                    }
                    b.varint_u64()?;
                }
                1..=3 => {
                    b.c_str(NAME_MAX)?;
                    b.varint_u64()?;
                }
                _ => return corrupt(format!("attribute type {attr} is not known")),
            }
            FstHierarchyEntry::Attribute
        }
        TPE_ATTRIBUTE_END => FstHierarchyEntry::Attribute,
        other => return corrupt(format!("hierarchy entry type {other} is not known")),
    })
}
