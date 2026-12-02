//! The route map layer of a tile: the capacity and the demand of the routing grid per `GCell`
//! and routing layer, in the `GCell`s whose lower left corner is in the tile, or, where a tile
//! holds more `GCell`s than a tile may carry, in blocks of `factor` by `factor` `GCell`s whose
//! values are summed.
//!
//! Payload (format v1): version u8, z, x, y (varints), the number of layers (varint, 1 to 255),
//! `factor` (varint, at least 1), a flag that says whether capacity follows (u8, 0 or 1), the first
//! block column and row of the span (varints), the column edges (count, then the first edge as a
//! zigzag varint and the others as varint steps) and the row edges the same way, then the cells:
//! count, then the block columns (zigzag deltas, cells ascending by column then row), the block
//! rows (varints), the demand of every cell and layer (varints, cell by cell, DBU of wire) and,
//! with capacity, the free track length of every cell and layer (varints, DBU times 2^8, see
//! `sc_grid::capacity::TRACK_FRAC_BITS`) and the overflow of every cell and layer (varints, DBU
//! times 2^8). The payload is one zstd frame with a checksum, like the tiles of the layout.
//!
//! The block `(c, r)` covers the edges `xs[c - first column]` to the next one along x and the same
//! along y. The edges are DBU as the layout has them. The demand and the capacity are those of the
//! edge into each `GCell` along its layer (the convention of the demand map of the router). The
//! overflow of a `GCell` and layer is `max(0, demand * 2^8 - capacity)` on that edge, and a block
//! holds the sum of those of its `GCell`s, so the overflow of a block is what the router counts
//! and never the difference of sums (an over layer and a free layer do not cancel).

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "values are zigzag mapped or checked against the limits and the bytes left"
)]

use crate::TileId;
use crate::decode::{DecodeError, Limits, Reader, inflate};
use crate::encode::{put_varint, zigzag};

/// The version of the route map tile format.
pub const HEAT_VERSION: u8 = 1;

/// The most cells of one tile that the encoder keeps; the builder blocks cells below it.
pub const MAX_CELLS: usize = 1 << 15;

/// The fractional bits of a capacity (the `GCell` capacity of `sc_grid::capacity`).
pub const TRACK_FRAC_BITS: u32 = 8;

/// The use that is drawn at full strength at most: a cell above it counts as this much.
pub const USE_CAP_PERMILLE: u64 = 2000;

/// What a heat value measures.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HeatMode {
    /// The demand over the capacity, in thousandths, at most [`USE_CAP_PERMILLE`].
    #[default]
    Use,
    /// The demand above the capacity, in DBU of wire.
    Overflow,
    /// The demand in DBU of wire; the only mode of a route that has no capacity.
    Demand,
}

/// The route map content of one tile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeatTile {
    /// The tile.
    pub id: Option<TileId>,
    /// The routing layers, lowest first.
    pub layers: u8,
    /// The `GCell`s per block along each axis; 1 is one cell per block.
    pub factor: u32,
    /// Whether `cap` is filled; a route read from guides has none.
    pub has_cap: bool,
    /// The first block column and row of the span the edges cover.
    pub first: [u32; 2],
    /// The edges of the block columns of the span in DBU, ascending: one more than the columns.
    pub xs: Vec<i32>,
    /// The edges of the block rows of the span in DBU, ascending.
    pub ys: Vec<i32>,
    /// The blocks with a value, by (column, row), as block indices.
    pub cells: Vec<[u32; 2]>,
    /// The demand per cell and layer, `layers` values per cell, in DBU.
    pub demand: Vec<u64>,
    /// The free track length per cell and layer, in DBU times 2^8; empty without capacity.
    pub cap: Vec<u64>,
    /// The overflow per cell and layer, in DBU times 2^8: the sum over the `GCell`s of the cell
    /// of `max(0, demand * 2^8 - capacity)`; empty without capacity.
    pub over: Vec<u64>,
}

/// The value of a demand, a capacity and an overflow (DBU, DBU times 2^8 and DBU times 2^8) in
/// `mode`. The overflow is carried per `GCell` and layer, never made from the sums.
#[must_use]
pub fn value_of(mode: HeatMode, demand: u64, cap: u64, over: u64) -> u64 {
    match mode {
        HeatMode::Demand => demand,
        HeatMode::Overflow => over >> TRACK_FRAC_BITS,
        HeatMode::Use => {
            if cap == 0 {
                return if demand > 0 { USE_CAP_PERMILLE } else { 0 };
            }
            let p = u128::from(demand) * 1000 * (1 << TRACK_FRAC_BITS) / u128::from(cap);
            u64::try_from(p).unwrap_or(u64::MAX).min(USE_CAP_PERMILLE)
        }
    }
}

/// Every layer: the mask that has a bit for each layer of up to 64, and so for any tile.
pub const ALL_LAYERS: u64 = u64::MAX;

impl HeatTile {
    /// The demand and the capacity of cell `k` summed over the layers whose bit is set in `mask`
    /// (layer `l` is bit `l`, and every layer from the 64th on is bit 63). The capacity is 0
    /// without one.
    #[must_use]
    pub fn at(&self, k: usize, mask: u64) -> (u64, u64) {
        let n = usize::from(self.layers);
        let on = |l: usize| mask >> l.min(63) & 1 == 1;
        let sum = |v: &[u64]| -> u64 {
            (0..n)
                .filter(|l| on(*l))
                .filter_map(|l| v.get(k * n + l))
                .fold(0u64, |a, b| a.saturating_add(*b))
        };
        (sum(&self.demand), sum(&self.cap))
    }

    /// The overflow of cell `k` summed over the layers of `mask`, in DBU times 2^8 (0 without
    /// capacity).
    #[must_use]
    pub fn over_at(&self, k: usize, mask: u64) -> u64 {
        let n = usize::from(self.layers);
        (0..n)
            .filter(|l| mask >> (*l).min(63) & 1 == 1)
            .filter_map(|l| self.over.get(k * n + l))
            .fold(0u64, |a, b| a.saturating_add(*b))
    }

    /// The value of cell `k` in `mode` over the layers of `mask`.
    #[must_use]
    pub fn value(&self, k: usize, mode: HeatMode, mask: u64) -> u64 {
        let (d, c) = self.at(k, mask);
        value_of(mode, d, c, self.over_at(k, mask))
    }

    /// The rectangle of cell `k` in DBU: `[x0, y0, x1, y1]`.
    #[must_use]
    pub fn rect(&self, k: usize) -> Option<[i32; 4]> {
        let c = self.cells.get(k)?;
        let i = (c[0].checked_sub(self.first[0]))? as usize;
        let j = (c[1].checked_sub(self.first[1]))? as usize;
        Some([
            *self.xs.get(i)?,
            *self.ys.get(j)?,
            *self.xs.get(i + 1)?,
            *self.ys.get(j + 1)?,
        ])
    }

    /// The largest value of `mode` over the layers of `mask` among the cells of the tile.
    #[must_use]
    pub fn max_value(&self, mode: HeatMode, mask: u64) -> u64 {
        (0..self.cells.len())
            .map(|k| self.value(k, mode, mask))
            .max()
            .unwrap_or(0)
    }

    /// The cell whose rectangle holds the point `p` (DBU), if any.
    #[must_use]
    pub fn find(&self, p: [f64; 2]) -> Option<usize> {
        (0..self.cells.len()).find(|&k| {
            self.rect(k).is_some_and(|r| {
                p[0] >= f64::from(r[0])
                    && p[0] < f64::from(r[2])
                    && p[1] >= f64::from(r[1])
                    && p[1] < f64::from(r[3])
            })
        })
    }
}

fn put_signed(out: &mut Vec<u8>, v: i64) {
    put_varint(out, zigzag(v));
}

fn put_edges(out: &mut Vec<u8>, e: &[i32]) {
    put_varint(out, e.len() as u64);
    let mut prev = 0i64;
    for (i, &v) in e.iter().enumerate() {
        if i == 0 {
            put_signed(out, i64::from(v));
        } else {
            put_varint(out, (i64::from(v) - prev).max(0) as u64);
        }
        prev = i64::from(v);
    }
}

/// The uncompressed payload of `t`: at most [`MAX_CELLS`] cells (the caller blocks).
#[must_use]
pub fn encode_raw(t: &HeatTile) -> Vec<u8> {
    let id = t.id.unwrap_or(TileId { z: 0, x: 0, y: 0 });
    let n = usize::from(t.layers);
    let cells = t.cells.len().min(MAX_CELLS);
    let mut out = Vec::with_capacity(64 + cells * (2 + 4 * n));
    out.push(HEAT_VERSION);
    put_varint(&mut out, u64::from(id.z));
    put_varint(&mut out, u64::from(id.x));
    put_varint(&mut out, u64::from(id.y));
    put_varint(&mut out, n as u64);
    put_varint(&mut out, u64::from(t.factor.max(1)));
    let cap = t.has_cap && t.cap.len() >= cells * n && t.over.len() >= cells * n;
    out.push(u8::from(cap));
    put_varint(&mut out, u64::from(t.first[0]));
    put_varint(&mut out, u64::from(t.first[1]));
    put_edges(&mut out, &t.xs);
    put_edges(&mut out, &t.ys);
    put_varint(&mut out, cells as u64);
    let mut prev = 0i64;
    for c in &t.cells[..cells] {
        put_signed(&mut out, i64::from(c[0]) - prev);
        prev = i64::from(c[0]);
    }
    for c in &t.cells[..cells] {
        put_varint(&mut out, u64::from(c[1]));
    }
    for v in &t.demand[..(cells * n).min(t.demand.len())] {
        put_varint(&mut out, *v);
    }
    if cap {
        for v in &t.cap[..cells * n] {
            put_varint(&mut out, *v);
        }
        for v in t.over.iter().take(cells * n) {
            put_varint(&mut out, *v);
        }
    }
    out
}

/// The compressed tile.
#[must_use]
pub fn encode(t: &HeatTile) -> Vec<u8> {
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

fn edges(r: &mut Reader<'_>, limits: &Limits) -> Result<Vec<i32>, DecodeError> {
    let n = r.count(1, limits.max_features)?;
    let mut out = Vec::with_capacity(n);
    let mut prev = 0i64;
    for i in 0..n {
        prev = if i == 0 {
            r.signed()?
        } else {
            prev.checked_add(i64::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("edge"))?)
                .ok_or(DecodeError::Invalid("edge"))?
        };
        out.push(i32::try_from(prev).map_err(|_| DecodeError::Invalid("edge"))?);
    }
    Ok(out)
}

/// Decodes an uncompressed payload.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
#[allow(
    clippy::many_single_char_names,
    reason = "z, x, y and the reader are the format terms"
)]
pub fn decode_raw(raw: &[u8], limits: &Limits) -> Result<HeatTile, DecodeError> {
    let mut r = Reader::new(raw);
    if r.u8()? != HEAT_VERSION {
        return Err(DecodeError::Invalid("version"));
    }
    let z = u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("level"))?;
    let id = TileId {
        z,
        x: small(r.varint()?, "x")?,
        y: small(r.varint()?, "y")?,
    };
    let layers = u8::try_from(r.varint()?)
        .ok()
        .filter(|l| *l > 0)
        .ok_or(DecodeError::Invalid("layers"))?;
    let factor = small(r.varint()?, "factor")?;
    if factor == 0 {
        return Err(DecodeError::Invalid("factor"));
    }
    let has_cap = match r.u8()? {
        0 => false,
        1 => true,
        _ => return Err(DecodeError::Invalid("capacity flag")),
    };
    let first = [small(r.varint()?, "column")?, small(r.varint()?, "row")?];
    let xs = edges(&mut r, limits)?;
    let ys = edges(&mut r, limits)?;
    if xs.windows(2).any(|w| w[0] >= w[1]) || ys.windows(2).any(|w| w[0] >= w[1]) {
        return Err(DecodeError::Invalid("edges"));
    }
    let n = usize::from(layers);
    // A cell: a column, a row and at least one byte per demand and per capacity value.
    let per = 2 + n * (1 + 2 * usize::from(has_cap));
    let count = r.count(per, limits.max_features.min(MAX_CELLS))?;
    let mut cells = Vec::with_capacity(count);
    let mut prev = 0i64;
    for _ in 0..count {
        prev = prev
            .checked_add(r.signed()?)
            .ok_or(DecodeError::Invalid("column"))?;
        cells.push([
            small(
                u64::try_from(prev).map_err(|_| DecodeError::Invalid("column"))?,
                "column",
            )?,
            0,
        ]);
    }
    for c in &mut cells {
        c[1] = small(r.varint()?, "row")?;
    }
    for c in &cells {
        let inside = |v: u32, f: u32, e: &[i32]| {
            v.checked_sub(f).is_some_and(|i| (i as usize) + 1 < e.len())
        };
        if !inside(c[0], first[0], &xs) || !inside(c[1], first[1], &ys) {
            return Err(DecodeError::Invalid("cell"));
        }
    }
    let mut demand = Vec::with_capacity(count * n);
    for _ in 0..count * n {
        demand.push(r.varint()?);
    }
    let (mut cap, mut over) = (Vec::new(), Vec::new());
    if has_cap {
        cap.reserve(count * n);
        for _ in 0..count * n {
            cap.push(r.varint()?);
        }
        over.reserve(count * n);
        for _ in 0..count * n {
            over.push(r.varint()?);
        }
    }
    if r.left() != 0 {
        return Err(DecodeError::Trailing);
    }
    Ok(HeatTile {
        id: Some(id),
        layers,
        factor,
        has_cap,
        first,
        xs,
        ys,
        cells,
        demand,
        cap,
        over,
    })
}

/// Decodes a compressed tile.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<HeatTile, DecodeError> {
    decode_raw(&inflate(bytes, limits)?, limits)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::many_single_char_names,
        reason = "test code"
    )]

    use super::*;

    fn sample() -> HeatTile {
        HeatTile {
            id: Some(TileId { z: 2, x: 1, y: 3 }),
            layers: 2,
            factor: 1,
            has_cap: true,
            first: [4, 7],
            xs: vec![4000, 5000, 6000, 7000],
            ys: vec![9000, 10_000, 11_000],
            cells: vec![[4, 7], [4, 8], [6, 7]],
            demand: vec![500, 0, 1500, 250, 0, 1000],
            cap: vec![256_000, 128_000, 256_000, 0, 256_000, 256_000],
            // max(0, demand * 256 - capacity) per cell and layer.
            over: vec![0, 0, 128_000, 64_000, 0, 0],
        }
    }

    #[test]
    fn a_tile_round_trips_with_and_without_capacity() {
        let t = sample();
        let back = decode(&encode(&t), &Limits::default()).unwrap();
        assert_eq!(back, t);
        let mut d = t;
        d.has_cap = false;
        d.cap.clear();
        d.over.clear();
        assert_eq!(decode(&encode(&d), &Limits::default()).unwrap(), d);
    }

    #[test]
    fn the_use_the_overflow_and_the_demand_of_a_cell_follow_their_definitions() {
        let t = sample();
        // Cell 0 on layer 0: 500 DBU over 1000 DBU of free track.
        assert_eq!(t.value(0, HeatMode::Use, 1), 500);
        assert_eq!(t.value(0, HeatMode::Overflow, 1), 0);
        // Cell 1 summed: 1500 + 250 over 1000 + 0 is over the capacity by 750.
        assert_eq!(t.at(1, ALL_LAYERS), (1750, 256_000));
        assert_eq!(t.value(1, HeatMode::Overflow, ALL_LAYERS), 750);
        assert_eq!(t.value(1, HeatMode::Use, ALL_LAYERS), 1750);
        // Demand on a layer with no capacity at all is drawn at the largest use.
        assert_eq!(t.value(1, HeatMode::Use, 2), USE_CAP_PERMILLE);
        assert_eq!(t.value(2, HeatMode::Demand, 2), 1000);
        // A mask of no layer has no value.
        assert_eq!(t.value(1, HeatMode::Demand, 0), 0);
        assert_eq!(t.max_value(HeatMode::Overflow, ALL_LAYERS), 750);
        assert_eq!(t.max_value(HeatMode::Demand, 2), 1000);
        assert_eq!(t.rect(2), Some([6000, 9000, 7000, 10_000]));
        assert_eq!(t.find([4500.0, 11_000.0 - 1.0]), Some(1));
        assert_eq!(t.find([100.0, 100.0]), None);
    }

    /// An overflowed layer and a free layer do not cancel: met2 is over by 5 and met3 has 20 free,
    /// and the two together are over by 5, not by 0.
    #[test]
    fn the_overflow_of_a_layer_is_not_cancelled_by_the_room_of_another() {
        let t = HeatTile {
            id: Some(TileId { z: 0, x: 0, y: 0 }),
            layers: 2,
            factor: 1,
            has_cap: true,
            first: [0, 0],
            xs: vec![0, 10],
            ys: vec![0, 10],
            cells: vec![[0, 0]],
            demand: vec![105, 0],
            cap: vec![100 << 8, 20 << 8],
            over: vec![5 << 8, 0],
        };
        assert_eq!(t.value(0, HeatMode::Overflow, ALL_LAYERS), 5);
        assert_eq!(t.value(0, HeatMode::Overflow, 1), 5);
        assert_eq!(t.value(0, HeatMode::Overflow, 2), 0);
        // The sums would hide it: 105 demand against 120 capacity.
        let (d, c) = t.at(0, ALL_LAYERS);
        assert_eq!(d.saturating_sub(c >> TRACK_FRAC_BITS), 0);
        let back = decode(&encode(&t), &Limits::default()).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn malformed_input_is_an_error_and_never_a_panic() {
        let raw = encode_raw(&sample());
        let l = Limits::default();
        // Every cut of the payload is truncated or invalid, never a panic.
        for n in 0..raw.len() {
            assert!(decode_raw(&raw[..n], &l).is_err(), "cut at {n}");
        }
        let mut extra = raw.clone();
        extra.push(0);
        assert!(matches!(decode_raw(&extra, &l), Err(DecodeError::Trailing)));
        let mut v = raw.clone();
        v[0] = 9;
        assert!(matches!(
            decode_raw(&v, &l),
            Err(DecodeError::Invalid("version"))
        ));
        // A count past the bytes left does not allocate and is refused.
        let mut big = vec![HEAT_VERSION, 0, 0, 0, 1, 1, 1, 0, 0, 2, 0, 1, 2, 0, 1];
        big.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0x0f]);
        assert!(matches!(
            decode_raw(&big, &l),
            Err(DecodeError::Count { .. })
        ));
        // A cell outside its edges is invalid.
        let mut t = sample();
        t.cells[2] = [9, 7];
        assert!(matches!(
            decode_raw(&encode_raw(&t), &l),
            Err(DecodeError::Invalid("cell"))
        ));
        // Edges that do not ascend, no layers and a bad flag.
        let mut e = sample();
        e.xs = vec![4000, 4000, 6000, 7000];
        assert!(decode_raw(&encode_raw(&e), &l).is_err());
        let mut z = sample();
        z.layers = 0;
        assert!(matches!(
            decode_raw(&encode_raw(&z), &l),
            Err(DecodeError::Invalid("layers"))
        ));
        let mut f = raw;
        f[6] = 2;
        assert!(decode_raw(&f, &l).is_err());
    }
}
