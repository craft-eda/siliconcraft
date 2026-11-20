// Copyright 2023 The Regents of the University of California
// Copyright 2024 Cornell University
// released under BSD 3-Clause License
// author: Kevin Laeufer <laeufer@cornell.edu>
//
// Simple Rust implementation of FastLZ: https://github.com/ariya/FastLZ
// Only reading is supported. Every offset and length is checked; the output never grows past
// the length that the caller states.

use crate::error::{Result, corrupt};
use crate::io::Bytes;

const MAX_L2_DISTANCE: usize = 8191;

/// Decompresses `input` into exactly `expected` bytes.
pub(crate) fn decompress(input: &[u8], expected: usize) -> Result<Vec<u8>> {
    let mut out: Vec<u8> = Vec::new();
    out.try_reserve(expected.min(1 << 16))
        .map_err(|_| crate::error::ReaderError::NoMemory("no memory for a block".to_owned()))?;
    let Some(&header) = input.first() else {
        return corrupt("an empty FastLZ block");
    };
    match (header >> 5) + 1 {
        1 => level1(input, expected, &mut out)?,
        2 => level2(input, expected, &mut out)?,
        other => return corrupt(format!("FastLZ level {other} is not known")),
    }
    if out.len() != expected {
        return corrupt("a FastLZ block has another length than its header says");
    }
    Ok(out)
}

fn level1(input: &[u8], expected: usize, out: &mut Vec<u8>) -> Result<()> {
    let mut b = Bytes::new(input);
    while !b.is_empty() {
        let byte0 = b.u8()?;
        if byte0 >= 32 {
            let mut length = usize::from(byte0 >> 5) + 2;
            let offset = 256 * usize::from(byte0 & 0x1f);
            if length == 7 + 2 {
                length += usize::from(b.u8()?);
            }
            let back = offset + 1 + usize::from(b.u8()?);
            copy_match(out, back, length, expected)?;
        } else {
            literal_run(&mut b, byte0, out, expected)?;
        }
    }
    Ok(())
}

fn level2(input: &[u8], expected: usize, out: &mut Vec<u8>) -> Result<()> {
    let mut b = Bytes::new(input);
    let mut byte0 = b.u8()? & 0x1f;
    loop {
        if byte0 >= 32 {
            let mut length = usize::from(byte0 >> 5) + 2;
            let offset = 256 * usize::from(byte0 & 0x1f);
            if length == 7 + 2 {
                loop {
                    let code = b.u8()?;
                    length += usize::from(code);
                    if code != 255 {
                        break;
                    }
                }
            }
            let offset_code = b.u8()?;
            let back = if offset_code == 255 && byte0 & 0x1f == 31 {
                let hi = usize::from(b.u8()?) << 8;
                hi + usize::from(b.u8()?) + MAX_L2_DISTANCE + 1
            } else {
                offset + 1 + usize::from(offset_code)
            };
            copy_match(out, back, length, expected)?;
        } else {
            literal_run(&mut b, byte0, out, expected)?;
        }
        if b.is_empty() {
            return Ok(());
        }
        byte0 = b.u8()?;
    }
}

fn literal_run(b: &mut Bytes<'_>, byte0: u8, out: &mut Vec<u8>, expected: usize) -> Result<()> {
    let run = usize::from(byte0) + 1;
    if out.len() + run > expected {
        return corrupt("a FastLZ block has more output than its header says");
    }
    out.extend_from_slice(b.take(run)?);
    Ok(())
}

fn copy_match(out: &mut Vec<u8>, back: usize, length: usize, expected: usize) -> Result<()> {
    let Some(start) = out.len().checked_sub(back) else {
        return corrupt("a FastLZ match points before the start of the output");
    };
    if out.len() + length > expected {
        return corrupt("a FastLZ block has more output than its header says");
    }
    out.try_reserve(length)
        .map_err(|_| crate::error::ReaderError::NoMemory("no memory for a block".to_owned()))?;
    for ii in start..start + length {
        out.push(out[ii]);
    }
    Ok(())
}
