// Copyright 2023 The Regents of the University of California
// Copyright 2024-2026 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
// Primitives of the read path. Every length that comes from the file is checked against the
// bytes that are there before anything is allocated for it.

use std::io::{Read, Seek, SeekFrom};

use crate::error::{ReaderError, Result, corrupt};

/// The most an LZ4 block can expand: one length byte of 255 gives 255 bytes.
const LZ4_MAX_RATIO: u64 = 255;
/// The most output of one LZ4 block: one block is a hierarchy or the values of one signal in one
/// section, and the ratio check alone lets a block of 255 MB state 65 GB.
const LZ4_MAX_OUT: u64 = 1 << 30;
/// The first allocation for a block whose length the file states. More follows only as bytes
/// arrive.
const FIRST_ALLOC: u64 = 1 << 16;

/// A cursor over bytes that were read and checked: every read is bounds checked.
pub(crate) struct Bytes<'a> {
    buf: &'a [u8],
}

impl<'a> Bytes<'a> {
    pub(crate) fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }

    pub(crate) fn len(&self) -> usize {
        self.buf.len()
    }

    pub(crate) fn peek(&self) -> Result<u8> {
        match self.buf.first() {
            Some(&b) => Ok(b),
            None => corrupt("a block ends inside a value"),
        }
    }

    pub(crate) fn u8(&mut self) -> Result<u8> {
        let b = self.peek()?;
        self.buf = &self.buf[1..];
        Ok(b)
    }

    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.buf.len() {
            return corrupt("a block ends inside a value");
        }
        let (a, b) = self.buf.split_at(n);
        self.buf = b;
        Ok(a)
    }

    /// An unsigned LEB128 number of at most 32 bits; returns it and its length in bytes.
    pub(crate) fn varint_u32(&mut self) -> Result<(u32, u32)> {
        let mut res = 0u32;
        for ii in 0..5u32 {
            let b = self.u8()?;
            let v = u32::from(b & 0x7f);
            if ii == 4 && v > 0xf {
                return Err(ReaderError::Corrupt(
                    "a number of more than 32 bits".to_owned(),
                ));
            }
            res |= v << (7 * ii);
            if b & 0x80 == 0 {
                return Ok((res, ii + 1));
            }
        }
        corrupt("a number of more than 32 bits")
    }

    /// An unsigned LEB128 number of at most 64 bits; returns it and its length in bytes.
    pub(crate) fn varint_u64(&mut self) -> Result<(u64, usize)> {
        let mut res = 0u64;
        for ii in 0..10usize {
            let b = self.u8()?;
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

    /// A signed LEB128 number of at most 64 bits.
    pub(crate) fn varint_i64(&mut self) -> Result<i64> {
        let mut res = 0u64;
        let mut shift = 0u32;
        for _ in 0..10 {
            let b = self.u8()?;
            res |= u64::from(b & 0x7f) << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if b & 0x40 != 0 && shift < 64 {
                    res |= u64::MAX << shift;
                }
                return Ok(res as i64);
            }
        }
        corrupt("a number of more than 64 bits")
    }

    /// A zero terminated string of fewer than `max_len` bytes.
    pub(crate) fn c_str(&mut self, max_len: usize) -> Result<String> {
        let window = &self.buf[..self.buf.len().min(max_len)];
        let Some(end) = window.iter().position(|&b| b == 0) else {
            return corrupt(format!(
                "a string is longer than {max_len} bytes or has no end"
            ));
        };
        let s = std::str::from_utf8(&window[..end])
            .map_err(|_| ReaderError::Corrupt("a name is not UTF-8 text".to_owned()))?
            .to_owned();
        self.buf = &self.buf[end + 1..];
        Ok(s)
    }
}

pub(crate) fn read_u8(input: &mut impl Read) -> Result<u8> {
    let mut b = [0u8; 1];
    input.read_exact(&mut b)?;
    Ok(b[0])
}

pub(crate) fn read_u64(input: &mut impl Read) -> Result<u64> {
    let mut b = [0u8; 8];
    input.read_exact(&mut b)?;
    Ok(u64::from_be_bytes(b))
}

pub(crate) fn read_i8(input: &mut impl Read) -> Result<i8> {
    Ok(read_u8(input)? as i8)
}

/// A number of the file as `usize`, or the limit error.
pub(crate) fn to_usize(v: u64, what: &str) -> Result<usize> {
    usize::try_from(v).map_err(|_| ReaderError::Limit(format!("{what} of {v} is too large")))
}

/// `len` bytes from the input. The vector grows with the bytes that arrive, so a length the
/// file states but the file does not hold costs nothing.
pub(crate) fn read_bytes(input: &mut impl Read, len: u64) -> Result<Vec<u8>> {
    let mut buf: Vec<u8> = Vec::new();
    buf.try_reserve(len.min(FIRST_ALLOC) as usize)
        .map_err(|_| ReaderError::NoMemory("no memory to read a block".to_owned()))?;
    input.take(len).read_to_end(&mut buf)?;
    if buf.len() as u64 != len {
        return corrupt("the file ends inside a block");
    }
    Ok(buf)
}

/// A block of `compressed` bytes that holds `uncompressed` bytes in zlib form, or the bytes as
/// they are when both lengths are equal and `allow_uncompressed` is set.
pub(crate) fn read_zlib_bytes(
    input: &mut impl Read,
    uncompressed: u64,
    compressed: u64,
    allow_uncompressed: bool,
) -> Result<Vec<u8>> {
    let packed = read_bytes(input, compressed)?;
    if uncompressed == compressed && allow_uncompressed {
        return Ok(packed);
    }
    zlib_bytes(&packed, uncompressed)
}

/// The zlib block `packed` that holds `uncompressed` bytes.
pub(crate) fn zlib_bytes(packed: &[u8], uncompressed: u64) -> Result<Vec<u8>> {
    let limit = to_usize(uncompressed, "a block")?;
    // The output vector starts at twice the input and doubles up to the limit: it follows the
    // data, not the length the file states.
    let out = miniz_oxide::inflate::decompress_to_vec_zlib_with_limit(packed, limit)
        .map_err(|e| ReaderError::Corrupt(format!("a zlib block does not decompress: {e:?}")))?;
    if out.len() != limit {
        return corrupt("a zlib block has another length than its header says");
    }
    Ok(out)
}

/// A block of raw deflate bytes behind a gzip header of 10 bytes.
pub(crate) fn read_gzip_bytes(
    input: &mut impl Read,
    uncompressed: u64,
    compressed: u64,
) -> Result<Vec<u8>> {
    let Some(rest) = compressed.checked_sub(10) else {
        return corrupt("a gzip block is shorter than its header");
    };
    let header = read_bytes(input, 10)?;
    if header[0] != 0x1f || header[1] != 0x8b {
        return corrupt(format!(
            "expected the gzip magic bytes (0x1f, 0x8b), got {:02x?}",
            &header[..2]
        ));
    }
    if header[2] != 8 {
        return corrupt(format!(
            "expected deflate (8) in a gzip header, got {}",
            header[2]
        ));
    }
    if header[3] != 0 {
        return Err(ReaderError::Unsupported(format!(
            "a gzip header with flags {}",
            header[3]
        )));
    }
    let data = read_bytes(input, rest)?;
    let limit = to_usize(uncompressed, "a block")?;
    let out = miniz_oxide::inflate::decompress_to_vec_with_limit(&data, limit)
        .map_err(|e| ReaderError::Corrupt(format!("a gzip block does not decompress: {e:?}")))?;
    if out.len() != limit {
        return corrupt("a gzip block has another length than its header says");
    }
    Ok(out)
}

/// An LZ4 block of `compressed` bytes that holds `uncompressed` bytes.
pub(crate) fn lz4_bytes(packed: &[u8], uncompressed: u64) -> Result<Vec<u8>> {
    // The decoder allocates the length that is asked: bound it by what the data can hold.
    if uncompressed
        > (packed.len() as u64)
            .saturating_mul(LZ4_MAX_RATIO)
            .saturating_add(64)
    {
        return corrupt("an LZ4 block states more output than its size can hold");
    }
    if uncompressed > LZ4_MAX_OUT {
        return Err(ReaderError::Limit(format!(
            "an LZ4 block states {uncompressed} bytes of output, the most read is {LZ4_MAX_OUT}"
        )));
    }
    let limit = to_usize(uncompressed, "a block")?;
    // The output is reserved before it is decoded, so a failure is an error and not an abort.
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve_exact(limit).map_err(|_| {
        ReaderError::NoMemory(format!("no memory for an LZ4 block of {limit} bytes"))
    })?;
    out.resize(limit, 0);
    let n = lz4_flex::block::decompress_into(packed, &mut out)
        .map_err(|e| ReaderError::Corrupt(format!("an LZ4 block does not decompress: {e}")))?;
    if n != limit {
        return corrupt("an LZ4 block has another length than its header says");
    }
    Ok(out)
}

/// The time delta (in steps) that starts the change data of a one bit signal at `offset`.
pub(crate) fn one_bit_time_delta(bytes: &[u8], offset: usize) -> Result<usize> {
    let mut b = Bytes::new(bytes.get(offset..).unwrap_or_default());
    let (vli, _) = b.varint_u32()?;
    let shift = 2u32 << (vli & 1);
    Ok((vli >> shift) as usize)
}

/// The time delta that starts the change data of a signal of more than one bit at `offset`.
pub(crate) fn multi_bit_time_delta(bytes: &[u8], offset: usize) -> Result<usize> {
    let mut b = Bytes::new(bytes.get(offset..).unwrap_or_default());
    let (vli, _) = b.varint_u32()?;
    Ok((vli >> 1) as usize)
}

pub(crate) fn seek(input: &mut impl Seek, pos: u64) -> Result<()> {
    input.seek(SeekFrom::Start(pos))?;
    Ok(())
}

/// `a + b`, or the corrupt error.
pub(crate) fn add(a: u64, b: u64) -> Result<u64> {
    match a.checked_add(b) {
        Some(v) => Ok(v),
        None => corrupt("a position or time overflows 64 bits"),
    }
}

/// `a - b`, or the corrupt error.
pub(crate) fn sub(a: u64, b: u64) -> Result<u64> {
    match a.checked_sub(b) {
        Some(v) => Ok(v),
        None => corrupt("a block is shorter than its header says"),
    }
}

/// Appends the `uncompressed` bytes of the LZ4 block `packed` to `out`. The checks are those of
/// [`lz4_bytes`]; on an error `out` is as it was.
pub(crate) fn lz4_append(packed: &[u8], uncompressed: u64, out: &mut Vec<u8>) -> Result<()> {
    if uncompressed
        > (packed.len() as u64)
            .saturating_mul(LZ4_MAX_RATIO)
            .saturating_add(64)
    {
        return corrupt("an LZ4 block states more output than its size can hold");
    }
    if uncompressed > LZ4_MAX_OUT {
        return Err(ReaderError::Limit(format!(
            "an LZ4 block states {uncompressed} bytes of output, the most read is {LZ4_MAX_OUT}"
        )));
    }
    let limit = to_usize(uncompressed, "a block")?;
    let old = out.len();
    out.try_reserve(limit).map_err(|_| {
        ReaderError::NoMemory(format!("no memory for an LZ4 block of {limit} bytes"))
    })?;
    out.resize(old + limit, 0);
    let result = lz4_flex::block::decompress_into(packed, &mut out[old..]);
    match result {
        Ok(n) if n == limit => Ok(()),
        Ok(_) => {
            out.truncate(old);
            corrupt("an LZ4 block has another length than its header says")
        }
        Err(e) => {
            out.truncate(old);
            corrupt(format!("an LZ4 block does not decompress: {e}"))
        }
    }
}

/// Appends `src` to `out`, or the error for no memory.
pub(crate) fn append(out: &mut Vec<u8>, src: &[u8]) -> Result<()> {
    out.try_reserve(src.len())
        .map_err(|_| ReaderError::NoMemory("no memory for the values of a block".to_owned()))?;
    out.extend_from_slice(src);
    Ok(())
}

/// Appends `len` bytes from the input to `out`. The vector grows with the bytes that arrive, so
/// a length the file states but the file does not hold costs nothing.
pub(crate) fn read_append(input: &mut impl Read, len: u64, out: &mut Vec<u8>) -> Result<()> {
    let old = out.len();
    out.try_reserve(len.min(FIRST_ALLOC) as usize)
        .map_err(|_| ReaderError::NoMemory("no memory to read a block".to_owned()))?;
    input.take(len).read_to_end(out)?;
    if (out.len() - old) as u64 != len {
        out.truncate(old);
        return corrupt("the file ends inside a block");
    }
    Ok(())
}
