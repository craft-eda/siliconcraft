//! The tile encoding (format v1).
//!
//! Payload: version u8, z, x, y (varints), origin x and y (zigzag varints, the minimum corner of
//! the vector features), the vector blocks, the raster blocks, the labels. A vector block is
//! layer, count, then five columns: object ids (zigzag delta), x0 and y0 relative to the
//! origin (zigzag delta), width and height (zigzag). A layer is the kind u8 and, for a kind on a
//! technology layer, the index plus one as a varint (0 for none). A raster block is its layer and the
//! `RASTER_LEN` samples as 4-bit levels, two per byte (high nibble first); a level `q` reads back
//! as `q * 17`. The payload is compressed as one zstd frame with a checksum.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "values are zigzag mapped or bounded by the format (varints, u8 layer ids)"
)]

use std::cell::RefCell;

use crate::{Feature, Layer, Tile};

pub(crate) const VERSION: u8 = 1;
const LEVEL: i32 = 9;

/// Coverage to 4 bits: `round(v * 15 / 255)`, at least 1 where anything covers.
pub(crate) fn quant4(v: u8) -> u8 {
    if v == 0 {
        return 0;
    }
    (((u32::from(v) * 15 + 127) / 255) as u8).max(1)
}

pub(crate) fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

pub(crate) fn zigzag(v: i64) -> u64 {
    ((v << 1) ^ (v >> 63)) as u64
}

fn put_signed(out: &mut Vec<u8>, v: i64) {
    put_varint(out, zigzag(v));
}

/// The kind, then for a kind on a technology layer the index plus one (0 for none).
fn put_layer(out: &mut Vec<u8>, layer: Layer) {
    out.push(layer.kind as u8);
    if layer.kind.has_tech() {
        let v = if layer.tech == Layer::NONE {
            0
        } else {
            u64::from(layer.tech) + 1
        };
        put_varint(out, v);
    }
}

fn block(out: &mut Vec<u8>, feats: &[Feature], origin: [i64; 2]) {
    put_varint(out, feats.len() as u64);
    let mut prev = 0u64;
    for f in feats {
        put_signed(out, f.object.wrapping_sub(prev) as i64);
        prev = f.object;
    }
    for (axis, base) in origin.iter().enumerate() {
        let mut prev = 0i64;
        for f in feats {
            let v = i64::from(f.rect[axis]) - base;
            put_signed(out, v - prev);
            prev = v;
        }
    }
    for axis in 0..2 {
        for f in feats {
            put_signed(out, i64::from(f.rect[axis + 2]) - i64::from(f.rect[axis]));
        }
    }
}

/// The uncompressed payload of `t`.
#[must_use]
pub fn encode_raw(t: &Tile) -> Vec<u8> {
    let mut out = Vec::with_capacity(256);
    out.push(VERSION);
    put_varint(&mut out, u64::from(t.id.z));
    put_varint(&mut out, u64::from(t.id.x));
    put_varint(&mut out, u64::from(t.id.y));
    let mut origin = [i64::MAX; 2];
    for (_, feats) in &t.vectors {
        for f in feats {
            for (axis, o) in origin.iter_mut().enumerate() {
                *o = (*o).min(i64::from(f.rect[axis]));
            }
        }
    }
    if origin[0] == i64::MAX {
        origin = [0, 0];
    }
    put_signed(&mut out, origin[0]);
    put_signed(&mut out, origin[1]);
    put_varint(&mut out, t.vectors.len() as u64);
    for (layer, feats) in &t.vectors {
        put_layer(&mut out, *layer);
        block(&mut out, feats, origin);
    }
    put_varint(&mut out, t.rasters.len() as u64);
    for (layer, raster) in &t.rasters {
        put_layer(&mut out, *layer);
        out.extend(
            raster
                .as_chunks::<2>()
                .0
                .iter()
                .map(|[a, b]| quant4(*a) << 4 | quant4(*b)),
        );
    }
    put_varint(&mut out, t.labels.len() as u64);
    let mut prev = 0u64;
    for (object, text) in &t.labels {
        put_signed(&mut out, object.wrapping_sub(prev) as i64);
        prev = *object;
        put_varint(&mut out, text.len() as u64);
        out.extend_from_slice(text.as_bytes());
    }
    out
}

thread_local! {
    static COMPRESSOR: RefCell<Option<zstd::bulk::Compressor<'static>>> = const { RefCell::new(None) };
}

/// The compressed tile.
#[must_use]
pub fn encode(t: &Tile) -> Vec<u8> {
    let raw = encode_raw(t);
    COMPRESSOR.with(|c| {
        let mut c = c.borrow_mut();
        if c.is_none() {
            // Level 3 is always a valid level, so this does not fail.
            let mut z = zstd::bulk::Compressor::new(LEVEL).ok();
            if let Some(z) = z.as_mut() {
                let _ = z.include_checksum(true);
            }
            *c = z;
        }
        c.as_mut()
            .and_then(|z| z.compress(&raw).ok())
            .unwrap_or_default()
    })
}
