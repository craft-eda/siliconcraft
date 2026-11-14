//! The hierarchy colour layer of a tile: the cells (and macros) that meet the tile with the class
//! of the hierarchy they are in, or at coarse levels the bins of a fixed raster with the class
//! that owns most of each bin.
//!
//! Payload (format v1): version u8, z, x, y (varints), origin x and y (zigzag varints, the minimum
//! lower corner of the cells), the cells, the bin size, the bins. Cells: count, then columns: class
//! (varint; bit 7 marks a macro), lower corner x and y relative to the origin (zigzag delta), width
//! and height (varints). Bins: the bin edge in DBU (varint), count, then per bin its column
//! (zigzag delta), its row (zigzag), its class and its coverage 1 to 255 (varints). The payload is
//! one zstd frame with a checksum, like the tiles of the layout.
//!
//! A class says how the cell is drawn: the low four bits are the colour slot plus one (0 for none,
//! 1 to 12), [`SELECTED`] marks a cell of a selected hierarchy and [`DIMMED`] a cell outside the
//! selection while one exists; the hue is kept under both. Bin
//! `(c, r)` covers `[c * bin, (c + 1) * bin)` along x and the same along y; a bin whose largest
//! share is uncoloured is not listed.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "values are zigzag mapped or checked against the limits and the bytes left"
)]

use crate::TileId;
use crate::decode::{DecodeError, Limits, Reader, inflate};
use crate::encode::{put_varint, zigzag};

/// The version of the hierarchy tile format.
pub const HIER_VERSION: u8 = 1;
/// The bits of a class that are the hue: the colour slot plus one, 0 for none.
pub const HUE_MASK: u8 = 0x0f;
/// The bit of a class of a cell of a selected hierarchy.
pub const SELECTED: u8 = 0x10;
/// The bit of a class of a cell outside the selection while a selection exists.
pub const DIMMED: u8 = 0x20;
/// The highest hue.
pub const MAX_HUE: u8 = 12;
/// The flag of a macro in the class column.
pub const MACRO: u8 = 0x80;

/// Whether `class` (the macro flag aside) is one the format knows: a hue of at most 12, not both
/// selected and dimmed.
#[must_use]
pub fn valid_class(class: u8) -> bool {
    let c = class & !MACRO;
    c & HUE_MASK <= MAX_HUE
        && c & !(HUE_MASK | SELECTED | DIMMED) == 0
        && c & (SELECTED | DIMMED) != (SELECTED | DIMMED)
}
/// The most cells or bins of one tile that the encoder keeps.
pub const MAX_FEATURES: usize = 1 << 17;

/// A cell or macro.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HCell {
    /// The class, with [`MACRO`] for a macro.
    pub class: u8,
    /// The rectangle in DBU: `[x0, y0, x1, y1]`.
    pub rect: [i32; 4],
}

/// A bin of the raster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HBin {
    /// The column and the row.
    pub at: [i32; 2],
    /// The class that owns most of the bin.
    pub class: u8,
    /// How much of the bin the cells cover, 1 to 255.
    pub cover: u8,
}

/// The content of one tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HierTile {
    /// The tile.
    pub id: Option<TileId>,
    /// The cells and macros, sorted by (y, x, class).
    pub cells: Vec<HCell>,
    /// The bin edge in DBU; 0 without bins.
    pub bin: u32,
    /// The bins, sorted by (column, row).
    pub bins: Vec<HBin>,
}

fn put_signed(out: &mut Vec<u8>, v: i64) {
    put_varint(out, zigzag(v));
}

/// The uncompressed payload of `t`: at most [`MAX_FEATURES`] cells and bins (the caller thins).
#[must_use]
pub fn encode_raw(t: &HierTile) -> Vec<u8> {
    let id = t.id.unwrap_or(TileId { z: 0, x: 0, y: 0 });
    let cs = &t.cells[..t.cells.len().min(MAX_FEATURES)];
    let bins = &t.bins[..t.bins.len().min(MAX_FEATURES)];
    let mut out = Vec::with_capacity(64 + 8 * cs.len() + 4 * bins.len());
    out.push(HIER_VERSION);
    put_varint(&mut out, u64::from(id.z));
    put_varint(&mut out, u64::from(id.x));
    put_varint(&mut out, u64::from(id.y));
    let mut origin = [i64::MAX; 2];
    for c in cs {
        origin[0] = origin[0].min(i64::from(c.rect[0]));
        origin[1] = origin[1].min(i64::from(c.rect[1]));
    }
    if origin[0] == i64::MAX {
        origin = [0, 0];
    }
    put_signed(&mut out, origin[0]);
    put_signed(&mut out, origin[1]);
    put_varint(&mut out, cs.len() as u64);
    for c in cs {
        put_varint(&mut out, u64::from(c.class));
    }
    for (axis, base) in origin.iter().enumerate() {
        let mut prev = 0i64;
        for c in cs {
            let v = i64::from(c.rect[axis]) - base;
            put_signed(&mut out, v - prev);
            prev = v;
        }
    }
    for axis in 0..2 {
        for c in cs {
            let d = i64::from(c.rect[axis + 2]) - i64::from(c.rect[axis]);
            put_varint(&mut out, d.max(0) as u64);
        }
    }
    put_varint(&mut out, u64::from(t.bin));
    put_varint(&mut out, bins.len() as u64);
    let mut prev = 0i64;
    for b in bins {
        put_signed(&mut out, i64::from(b.at[0]) - prev);
        prev = i64::from(b.at[0]);
        put_signed(&mut out, i64::from(b.at[1]));
        put_varint(&mut out, u64::from(b.class));
        put_varint(&mut out, u64::from(b.cover));
    }
    out
}

/// The compressed tile.
///
/// # Errors
/// The error of the compressor.
pub fn encode(t: &HierTile) -> Result<Vec<u8>, std::io::Error> {
    let raw = encode_raw(t);
    let mut z = zstd::bulk::Compressor::new(3)?;
    z.include_checksum(true)?;
    z.compress(&raw)
}

fn small(v: u64, what: &'static str) -> Result<u32, DecodeError> {
    u32::try_from(v).map_err(|_| DecodeError::Invalid(what))
}

fn coord(v: i64) -> Result<i32, DecodeError> {
    i32::try_from(v).map_err(|_| DecodeError::Invalid("coordinate"))
}

fn byte(v: u64, what: &'static str) -> Result<u8, DecodeError> {
    u8::try_from(v).map_err(|_| DecodeError::Invalid(what))
}

/// Decodes an uncompressed payload.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
#[allow(
    clippy::many_single_char_names,
    reason = "z, x, y and the reader are the format terms"
)]
pub fn decode_raw(raw: &[u8], limits: &Limits) -> Result<HierTile, DecodeError> {
    let mut r = Reader::new(raw);
    if r.u8()? != HIER_VERSION {
        return Err(DecodeError::Invalid("version"));
    }
    let z = u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("level"))?;
    let id = TileId {
        z,
        x: small(r.varint()?, "x")?,
        y: small(r.varint()?, "y")?,
    };
    let origin = [r.signed()?, r.signed()?];
    // A cell: class, two corner coordinates and two sizes, five bytes at least.
    let n = r.count(5, limits.max_features)?;
    let mut class = Vec::with_capacity(n);
    for _ in 0..n {
        let c = byte(r.varint()?, "class")?;
        if !valid_class(c) {
            return Err(DecodeError::Invalid("class"));
        }
        class.push(c);
    }
    let mut lo = [Vec::with_capacity(n), Vec::with_capacity(n)];
    for (axis, col) in lo.iter_mut().enumerate() {
        let mut prev = 0i64;
        for _ in 0..n {
            prev = prev
                .checked_add(r.signed()?)
                .ok_or(DecodeError::Invalid("coordinate"))?;
            let v = origin[axis]
                .checked_add(prev)
                .ok_or(DecodeError::Invalid("coordinate"))?;
            col.push(coord(v)?);
        }
    }
    let mut hi = [Vec::with_capacity(n), Vec::with_capacity(n)];
    for (axis, col) in hi.iter_mut().enumerate() {
        for &from in &lo[axis] {
            let d = i64::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("size"))?;
            let v = i64::from(from)
                .checked_add(d)
                .ok_or(DecodeError::Invalid("coordinate"))?;
            col.push(coord(v)?);
        }
    }
    let cells = (0..n)
        .map(|i| HCell {
            class: class[i],
            rect: [lo[0][i], lo[1][i], hi[0][i], hi[1][i]],
        })
        .collect();
    let bin = small(r.varint()?, "bin")?;
    // A bin: column, row, class and cover, four bytes at least.
    let m = r.count(4, limits.max_features)?;
    let mut bins = Vec::with_capacity(m);
    let mut prev = 0i64;
    for _ in 0..m {
        prev = prev
            .checked_add(r.signed()?)
            .ok_or(DecodeError::Invalid("bin"))?;
        let at = [coord(prev)?, coord(r.signed()?)?];
        let class = byte(r.varint()?, "class")?;
        if class == 0 || class & MACRO != 0 || !valid_class(class) {
            return Err(DecodeError::Invalid("class"));
        }
        let cover = byte(r.varint()?, "cover")?;
        if cover == 0 {
            return Err(DecodeError::Invalid("cover"));
        }
        bins.push(HBin { at, class, cover });
    }
    if r.left() != 0 {
        return Err(DecodeError::Trailing);
    }
    Ok(HierTile {
        id: Some(id),
        cells,
        bin,
        bins,
    })
}

/// Decodes a compressed tile.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<HierTile, DecodeError> {
    decode_raw(&inflate(bytes, limits)?, limits)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> HierTile {
        HierTile {
            id: Some(TileId { z: 3, x: 5, y: 2 }),
            cells: vec![
                HCell {
                    class: 1,
                    rect: [100, 200, 160, 480],
                },
                HCell {
                    class: SELECTED | 3 | MACRO,
                    rect: [-50, 10, 900, 70],
                },
                HCell {
                    class: DIMMED | 5,
                    rect: [300, 0, 310, 20],
                },
            ],
            bin: 4096,
            bins: vec![
                HBin {
                    at: [0, 7],
                    class: 2,
                    cover: 255,
                },
                HBin {
                    at: [3, 1],
                    class: DIMMED | 5,
                    cover: 9,
                },
            ],
        }
    }

    #[test]
    fn a_tile_round_trips_with_every_field() {
        let t = sample();
        let back = decode(&encode(&t).unwrap(), &Limits::default()).unwrap();
        assert_eq!(back, t);
        let raw = decode_raw(&encode_raw(&t), &Limits::default()).unwrap();
        assert_eq!(raw, t);
    }

    #[test]
    fn a_class_above_the_last_is_refused() {
        let mut t = sample();
        t.cells[0].class = 13;
        let e = decode_raw(&encode_raw(&t), &Limits::default()).unwrap_err();
        assert_eq!(e, DecodeError::Invalid("class"));
        let mut t = sample();
        t.bins[0].class = 0;
        let e = decode_raw(&encode_raw(&t), &Limits::default()).unwrap_err();
        assert_eq!(e, DecodeError::Invalid("class"));
        let mut t = sample();
        t.cells[0].class = SELECTED | DIMMED | 1;
        let e = decode_raw(&encode_raw(&t), &Limits::default()).unwrap_err();
        assert_eq!(
            e,
            DecodeError::Invalid("class"),
            "selected and dimmed are not both"
        );
    }

    #[test]
    fn a_count_that_the_bytes_cannot_hold_is_refused_without_allocating() {
        let mut raw = vec![HIER_VERSION, 0, 0, 0, 0, 0];
        put_varint(&mut raw, 1 << 40);
        let e = decode_raw(&raw, &Limits::default()).unwrap_err();
        assert!(matches!(e, DecodeError::Count { .. }), "{e:?}");
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut raw = encode_raw(&sample());
        raw.push(0);
        assert_eq!(
            decode_raw(&raw, &Limits::default()).unwrap_err(),
            DecodeError::Trailing
        );
    }
}
