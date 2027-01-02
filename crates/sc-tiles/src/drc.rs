//! The rule check layer of a tile: the markers of a rule check that meet the tile, or at coarse
//! levels the bins of a fixed raster with the count of markers of each rule kind in them.
//!
//! Payload (format v1): version u8, z, x, y (varints), origin x and y (zigzag varints, the
//! minimum lower corner of the markers), the markers, the bin size, the bins. Markers: count,
//! then columns: marker number (zigzag delta, ascending), rule kind (varint), layer (varint),
//! lower corner x and y relative to the origin (zigzag delta), width and height (varints). Bins:
//! the bin edge in DBU (varint), count, then per bin its column and row (zigzag delta of the
//! column, zigzag row), the number of rule kinds in it (varint) and per kind the kind and the
//! count (varints), kinds ascending. The payload is one zstd frame with a checksum, like the
//! tiles of the layout.
//!
//! A rule kind is its position in the list of rule kinds of the checker (`sc_drc::Rule::ALL`);
//! bin `(c, r)` covers `[c * bin, (c + 1) * bin)` along x and the same along y.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "values are zigzag mapped or checked against the limits and the bytes left"
)]

use crate::TileId;
use crate::decode::{DecodeError, Limits, Reader, inflate};
use crate::encode::{put_varint, zigzag};

/// The short names of the rule kinds by their number in a tile: the order of the rule kinds of
/// the checker (`sc_drc::Rule::ALL`, checked against it where both are seen).
pub const RULES: [&str; 28] = [
    "short",
    "cut_short",
    "min_width",
    "metal_spacing",
    "eol_spacing",
    "cut_spacing",
    "enclosure",
    "min_area",
    "min_enclosed_area",
    "min_step",
    "off_grid",
    "ns_metal",
    "lef58_eol",
    "eol_keepout",
    "corner_spacing",
    "rect_only",
    "cut_class_spacing",
    "cut_class_enclosure",
    "minimum_cut",
    "right_way_on_grid",
    "cut_join",
    "line_end_enclosure",
    "cut_layer_spacing",
    "adjacent_cut_spacing",
    "no_mask",
    "track_mask",
    "open_port",
    "via_in_pin",
];

/// The version of the rule check tile format.
pub const DRC_VERSION: u8 = 1;

/// The most markers or bins of one tile that the encoder keeps: a tile stays far below the 4
/// MiB of a blob.
pub const MAX_FEATURES: usize = 1 << 17;

/// A marker: the rectangle of a violation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Marker {
    /// The number of the marker in the result of the check.
    pub id: u32,
    /// The rule kind.
    pub rule: u8,
    /// The library layer.
    pub layer: u16,
    /// The rectangle in DBU: `[x0, y0, x1, y1]`.
    pub rect: [i32; 4],
}

/// A bin of the raster with the markers in it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bin {
    /// The column and the row.
    pub at: [i32; 2],
    /// The count of each rule kind with markers in the bin, kinds ascending.
    pub counts: Vec<(u8, u32)>,
}

impl Bin {
    /// The markers in the bin.
    #[must_use]
    pub fn total(&self) -> u64 {
        self.counts.iter().map(|c| u64::from(c.1)).sum()
    }
}

/// The rule check content of one tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrcTile {
    /// The tile.
    pub id: Option<TileId>,
    /// The markers, sorted by number.
    pub markers: Vec<Marker>,
    /// The bin edge in DBU; 0 without bins.
    pub bin: u32,
    /// The bins, sorted by (column, row).
    pub bins: Vec<Bin>,
}

fn put_signed(out: &mut Vec<u8>, v: i64) {
    put_varint(out, zigzag(v));
}

/// The uncompressed payload of `t`: at most [`MAX_FEATURES`] markers and bins (the caller
/// thins).
#[must_use]
pub fn encode_raw(t: &DrcTile) -> Vec<u8> {
    let id = t.id.unwrap_or(TileId { z: 0, x: 0, y: 0 });
    let ms = &t.markers[..t.markers.len().min(MAX_FEATURES)];
    let bins = &t.bins[..t.bins.len().min(MAX_FEATURES)];
    let mut out = Vec::with_capacity(64 + 12 * ms.len() + 8 * bins.len());
    out.push(DRC_VERSION);
    put_varint(&mut out, u64::from(id.z));
    put_varint(&mut out, u64::from(id.x));
    put_varint(&mut out, u64::from(id.y));
    let mut origin = [i64::MAX; 2];
    for m in ms {
        origin[0] = origin[0].min(i64::from(m.rect[0]));
        origin[1] = origin[1].min(i64::from(m.rect[1]));
    }
    if origin[0] == i64::MAX {
        origin = [0, 0];
    }
    put_signed(&mut out, origin[0]);
    put_signed(&mut out, origin[1]);
    put_varint(&mut out, ms.len() as u64);
    let mut prev = 0i64;
    for m in ms {
        put_signed(&mut out, i64::from(m.id) - prev);
        prev = i64::from(m.id);
    }
    for m in ms {
        put_varint(&mut out, u64::from(m.rule));
    }
    for m in ms {
        put_varint(&mut out, u64::from(m.layer));
    }
    for (axis, base) in origin.iter().enumerate() {
        let mut prev = 0i64;
        for m in ms {
            let v = i64::from(m.rect[axis]) - base;
            put_signed(&mut out, v - prev);
            prev = v;
        }
    }
    for axis in 0..2 {
        for m in ms {
            let d = i64::from(m.rect[axis + 2]) - i64::from(m.rect[axis]);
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
        put_varint(&mut out, b.counts.len() as u64);
        for &(k, n) in &b.counts {
            put_varint(&mut out, u64::from(k));
            put_varint(&mut out, u64::from(n));
        }
    }
    out
}

/// The compressed tile.
#[must_use]
pub fn encode(t: &DrcTile) -> Vec<u8> {
    let raw = encode_raw(t);
    zstd::bulk::Compressor::new(3)
        .ok()
        .and_then(|mut z| {
            let _ = z.include_checksum(true);
            z.compress(&raw).ok()
        })
        .unwrap_or_default()
}

fn small(v: u64, what: &'static str) -> Result<u32, DecodeError> {
    u32::try_from(v).map_err(|_| DecodeError::Invalid(what))
}

fn coord(v: i64) -> Result<i32, DecodeError> {
    i32::try_from(v).map_err(|_| DecodeError::Invalid("coordinate"))
}

/// Decodes an uncompressed payload.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
#[allow(
    clippy::many_single_char_names,
    reason = "z, x, y and the reader are the format terms"
)]
pub fn decode_raw(raw: &[u8], limits: &Limits) -> Result<DrcTile, DecodeError> {
    let mut r = Reader::new(raw);
    if r.u8()? != DRC_VERSION {
        return Err(DecodeError::Invalid("version"));
    }
    let z = u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("level"))?;
    let id = TileId {
        z,
        x: small(r.varint()?, "x")?,
        y: small(r.varint()?, "y")?,
    };
    let origin = [r.signed()?, r.signed()?];
    // Markers: number, rule, layer, two corners and two sizes: six bytes at least.
    let n = r.count(6, limits.max_features)?;
    let mut ids = Vec::with_capacity(n);
    let mut prev = 0i64;
    for _ in 0..n {
        prev = prev
            .checked_add(r.signed()?)
            .ok_or(DecodeError::Invalid("marker"))?;
        ids.push(small(
            u64::try_from(prev).map_err(|_| DecodeError::Invalid("marker"))?,
            "marker",
        )?);
    }
    let mut rules = Vec::with_capacity(n);
    for _ in 0..n {
        rules.push(u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("rule"))?);
    }
    let mut layers = Vec::with_capacity(n);
    for _ in 0..n {
        layers.push(u16::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("layer"))?);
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
    let markers = (0..n)
        .map(|i| Marker {
            id: ids[i],
            rule: rules[i],
            layer: layers[i],
            rect: [lo[0][i], lo[1][i], hi[0][i], hi[1][i]],
        })
        .collect();
    let bin = small(r.varint()?, "bin")?;
    // Bins: column, row, the number of kinds and one kind with its count: four bytes at least.
    let m = r.count(4, limits.max_features)?;
    let mut bins = Vec::with_capacity(m);
    let mut prev = 0i64;
    for _ in 0..m {
        prev = prev
            .checked_add(r.signed()?)
            .ok_or(DecodeError::Invalid("bin"))?;
        let at = [coord(prev)?, coord(r.signed()?)?];
        // A kind and its count: two bytes at least; at most one entry per kind.
        let k = r.count(2, usize::from(u8::MAX) + 1)?;
        let mut counts = Vec::with_capacity(k);
        for _ in 0..k {
            let kind = u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("rule"))?;
            counts.push((kind, small(r.varint()?, "count")?));
        }
        bins.push(Bin { at, counts });
    }
    if r.left() != 0 {
        return Err(DecodeError::Trailing);
    }
    Ok(DrcTile {
        id: Some(id),
        markers,
        bin,
        bins,
    })
}

/// Decodes a compressed tile.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<DrcTile, DecodeError> {
    decode_raw(&inflate(bytes, limits)?, limits)
}
