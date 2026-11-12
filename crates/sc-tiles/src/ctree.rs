//! The clock tree layer of a tile: the edges of a clock tree that cross the tile and the sinks in
//! it, each with the node it belongs to and its arrival, so a viewer colours them and picks a
//! subtree by the node numbers.
//!
//! Payload (format v1): version u8, z, x, y (varints), origin x and y (zigzag varints, the
//! minimum corner of the geometry), the segments, the points. Segments: count, then columns: tree
//! (varint), node (zigzag delta), x0 and y0 relative to the origin (zigzag delta), the vector to
//! the end (zigzag), and four arrivals as f32 little endian (`NaN` where there is none). Points:
//! count, then tree, node, x and y the same way and four arrivals. A segment is the edge from the
//! parent of its node to it. The payload is one zstd frame with a checksum, like the tiles of
//! the layout.
//!
//! The arrivals are in ps in the order early rise, early fall, late rise, late fall.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    reason = "values are zigzag mapped or checked against the limits and the bytes left"
)]

use crate::TileId;
use crate::decode::{DecodeError, Limits, Reader, inflate};
use crate::encode::{put_varint, zigzag};

/// The version of the clock tree tile format.
pub const CTREE_VERSION: u8 = 1;

/// The most features of one kind in a tile that the encoder keeps: with 16 bytes of arrivals and
/// a few of geometry, a tile stays far below the 4 MiB of a blob.
pub const MAX_FEATURES: usize = 1 << 17;

/// An edge of a tree: from the parent of `node` to `node`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Segment {
    /// The tree in the record.
    pub tree: u32,
    /// The child node.
    pub node: u32,
    /// The parent's position and the node's, in DBU: `[x0, y0, x1, y1]`.
    pub at: [i32; 4],
    /// The arrival of the node in ps: early rise, early fall, late rise, late fall.
    pub arrival: [f32; 4],
}

/// A sink.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Point {
    /// The tree in the record.
    pub tree: u32,
    /// The sink node.
    pub node: u32,
    /// The position in DBU.
    pub at: [i32; 2],
    /// The arrival in ps, as for a segment.
    pub arrival: [f32; 4],
}

/// The clock tree content of one tile.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CtreeTile {
    /// The tile.
    pub id: Option<TileId>,
    /// The edges, sorted by (tree, node).
    pub segments: Vec<Segment>,
    /// The sinks, sorted by (tree, node).
    pub points: Vec<Point>,
}

fn put_signed(out: &mut Vec<u8>, v: i64) {
    put_varint(out, zigzag(v));
}

fn put_arrivals(out: &mut Vec<u8>, a: &[[f32; 4]]) {
    for k in 0..4 {
        for x in a {
            out.extend_from_slice(&x[k].to_le_bytes());
        }
    }
}

/// The uncompressed payload of `t`: at most [`MAX_FEATURES`] of each kind (the caller thins).
#[must_use]
pub fn encode_raw(t: &CtreeTile) -> Vec<u8> {
    let id = t.id.unwrap_or(TileId { z: 0, x: 0, y: 0 });
    let segs = &t.segments[..t.segments.len().min(MAX_FEATURES)];
    let pts = &t.points[..t.points.len().min(MAX_FEATURES)];
    let mut out = Vec::with_capacity(64 + 24 * (segs.len() + pts.len()));
    out.push(CTREE_VERSION);
    put_varint(&mut out, u64::from(id.z));
    put_varint(&mut out, u64::from(id.x));
    put_varint(&mut out, u64::from(id.y));
    let mut origin = [i64::MAX; 2];
    for at in segs
        .iter()
        .flat_map(|s| [[s.at[0], s.at[1]], [s.at[2], s.at[3]]])
        .chain(pts.iter().map(|p| p.at))
    {
        for (o, c) in origin.iter_mut().zip(at) {
            *o = (*o).min(i64::from(c));
        }
    }
    if origin[0] == i64::MAX {
        origin = [0, 0];
    }
    put_signed(&mut out, origin[0]);
    put_signed(&mut out, origin[1]);
    put_varint(&mut out, segs.len() as u64);
    let mut prev = 0i64;
    for s in segs {
        put_varint(&mut out, u64::from(s.tree));
        put_signed(&mut out, i64::from(s.node) - prev);
        prev = i64::from(s.node);
    }
    for (axis, base) in origin.iter().enumerate() {
        let mut prev = 0i64;
        for s in segs {
            let v = i64::from(s.at[axis]) - base;
            put_signed(&mut out, v - prev);
            prev = v;
        }
    }
    for axis in 0..2 {
        for s in segs {
            put_signed(&mut out, i64::from(s.at[axis + 2]) - i64::from(s.at[axis]));
        }
    }
    put_arrivals(
        &mut out,
        &segs.iter().map(|s| s.arrival).collect::<Vec<_>>(),
    );
    put_varint(&mut out, pts.len() as u64);
    let mut prev = 0i64;
    for p in pts {
        put_varint(&mut out, u64::from(p.tree));
        put_signed(&mut out, i64::from(p.node) - prev);
        prev = i64::from(p.node);
    }
    for (axis, base) in origin.iter().enumerate() {
        let mut prev = 0i64;
        for p in pts {
            let v = i64::from(p.at[axis]) - base;
            put_signed(&mut out, v - prev);
            prev = v;
        }
    }
    put_arrivals(&mut out, &pts.iter().map(|p| p.arrival).collect::<Vec<_>>());
    out
}

/// The compressed tile.
#[must_use]
pub fn encode(t: &CtreeTile) -> Vec<u8> {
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

fn arrivals(r: &mut Reader<'_>, n: usize) -> Result<Vec<[f32; 4]>, DecodeError> {
    let mut out = vec![[0f32; 4]; n];
    for k in 0..4 {
        let bytes = r.take(n.checked_mul(4).ok_or(DecodeError::Truncated)?)?;
        for (o, b) in out.iter_mut().zip(bytes.as_chunks::<4>().0) {
            o[k] = f32::from_le_bytes(*b);
        }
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
pub fn decode_raw(raw: &[u8], limits: &Limits) -> Result<CtreeTile, DecodeError> {
    let mut r = Reader::new(raw);
    if r.u8()? != CTREE_VERSION {
        return Err(DecodeError::Invalid("version"));
    }
    let z = u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("level"))?;
    let id = TileId {
        z,
        x: small(r.varint()?, "x")?,
        y: small(r.varint()?, "y")?,
    };
    let origin = [r.signed()?, r.signed()?];
    // Segments: tree and node (2 bytes), four coordinates (4), four arrivals (16).
    let n = r.count(22, limits.max_features)?;
    let mut tree = Vec::with_capacity(n);
    let mut node = Vec::with_capacity(n);
    let mut prev = 0i64;
    for _ in 0..n {
        tree.push(small(r.varint()?, "tree")?);
        prev = prev
            .checked_add(r.signed()?)
            .ok_or(DecodeError::Invalid("node"))?;
        node.push(small(
            u64::try_from(prev).map_err(|_| DecodeError::Invalid("node"))?,
            "node",
        )?);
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
    let mut to = [Vec::with_capacity(n), Vec::with_capacity(n)];
    for (axis, col) in to.iter_mut().enumerate() {
        for &from in &lo[axis] {
            let v = i64::from(from)
                .checked_add(r.signed()?)
                .ok_or(DecodeError::Invalid("coordinate"))?;
            col.push(coord(v)?);
        }
    }
    let arr = arrivals(&mut r, n)?;
    let segments = (0..n)
        .map(|i| Segment {
            tree: tree[i],
            node: node[i],
            at: [lo[0][i], lo[1][i], to[0][i], to[1][i]],
            arrival: arr[i],
        })
        .collect();
    // Points: tree and node (2 bytes), two coordinates (2), four arrivals (16).
    let m = r.count(20, limits.max_features)?;
    let mut ptree = Vec::with_capacity(m);
    let mut pnode = Vec::with_capacity(m);
    let mut prev = 0i64;
    for _ in 0..m {
        ptree.push(small(r.varint()?, "tree")?);
        prev = prev
            .checked_add(r.signed()?)
            .ok_or(DecodeError::Invalid("node"))?;
        pnode.push(small(
            u64::try_from(prev).map_err(|_| DecodeError::Invalid("node"))?,
            "node",
        )?);
    }
    let mut pat = [Vec::with_capacity(m), Vec::with_capacity(m)];
    for (axis, col) in pat.iter_mut().enumerate() {
        let mut prev = 0i64;
        for _ in 0..m {
            prev = prev
                .checked_add(r.signed()?)
                .ok_or(DecodeError::Invalid("coordinate"))?;
            let v = origin[axis]
                .checked_add(prev)
                .ok_or(DecodeError::Invalid("coordinate"))?;
            col.push(coord(v)?);
        }
    }
    let parr = arrivals(&mut r, m)?;
    let points = (0..m)
        .map(|i| Point {
            tree: ptree[i],
            node: pnode[i],
            at: [pat[0][i], pat[1][i]],
            arrival: parr[i],
        })
        .collect();
    if r.left() != 0 {
        return Err(DecodeError::Trailing);
    }
    Ok(CtreeTile {
        id: Some(id),
        segments,
        points,
    })
}

/// Decodes a compressed tile.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<CtreeTile, DecodeError> {
    decode_raw(&inflate(bytes, limits)?, limits)
}
