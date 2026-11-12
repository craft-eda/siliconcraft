//! The tile decoder. It never panics and never allocates by a count read from the input.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "values are zigzag mapped or checked against the limits and the remaining bytes before they are used"
)]

use std::io::Read;

use crate::encode::VERSION;
use crate::{Feature, Kind, Layer, RASTER_LEN, Tile, TileId};

/// What a decoder accepts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Largest uncompressed payload in bytes.
    pub max_decompressed: usize,
    /// Most features in one block.
    pub max_features: usize,
    /// Most vector blocks or raster blocks in one tile.
    pub max_layers: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_decompressed: 64 << 20,
            max_features: 1 << 22,
            max_layers: 1 << 12,
        }
    }
}

/// Why a tile did not decode.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// The compressed frame is invalid, truncated or followed by extra bytes.
    #[error("compressed frame: {0}")]
    Frame(String),
    /// The payload is larger than the limit.
    #[error("payload exceeds the limit")]
    TooLarge,
    /// The payload ends early.
    #[error("payload ends early")]
    Truncated,
    /// Bytes remain after the payload.
    #[error("trailing bytes after the payload")]
    Trailing,
    /// A varint is too long or not minimal.
    #[error("bad varint")]
    Varint,
    /// A count does not fit the bytes left or the limit.
    #[error("count {count} is not possible")]
    Count {
        /// The count read.
        count: u64,
    },
    /// A field has a value the format does not allow.
    #[error("invalid {0}")]
    Invalid(&'static str),
}

pub(crate) struct Reader<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Reader { b, pos: 0 }
    }
    pub(crate) fn left(&self) -> usize {
        self.b.len() - self.pos
    }
    pub(crate) fn u8(&mut self) -> Result<u8, DecodeError> {
        let v = *self.b.get(self.pos).ok_or(DecodeError::Truncated)?;
        self.pos += 1;
        Ok(v)
    }
    pub(crate) fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if n > self.left() {
            return Err(DecodeError::Truncated);
        }
        let s = &self.b[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub(crate) fn varint(&mut self) -> Result<u64, DecodeError> {
        let mut v = 0u64;
        for i in 0..10 {
            let b = self.u8()?;
            let bits = u64::from(b & 0x7f);
            if i == 9 && bits > 1 {
                return Err(DecodeError::Varint);
            }
            v |= bits << (7 * i);
            if b & 0x80 == 0 {
                if i > 0 && b == 0 {
                    return Err(DecodeError::Varint);
                }
                return Ok(v);
            }
        }
        Err(DecodeError::Varint)
    }
    pub(crate) fn signed(&mut self) -> Result<i64, DecodeError> {
        let v = self.varint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }
    pub(crate) fn count(&mut self, per_item: usize, limit: usize) -> Result<usize, DecodeError> {
        let n = self.varint()?;
        let ok = usize::try_from(n)
            .ok()
            .filter(|n| *n <= limit && n.saturating_mul(per_item) <= self.left());
        ok.ok_or(DecodeError::Count { count: n })
    }
}

fn layer(r: &mut Reader<'_>) -> Result<Layer, DecodeError> {
    let kind = Kind::from_tag(r.u8()?).ok_or(DecodeError::Invalid("layer"))?;
    if !kind.has_tech() {
        return Ok(Layer::placement(kind));
    }
    // The index plus one, 0 for none; the top value would be an index of `Layer::NONE`.
    let tech = match r.varint()? {
        0 => Layer::NONE,
        v if v <= u64::from(Layer::NONE) => (v - 1) as u16,
        _ => return Err(DecodeError::Invalid("technology layer")),
    };
    Ok(Layer::on(kind, tech))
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
pub fn decode_raw(raw: &[u8], limits: &Limits) -> Result<Tile, DecodeError> {
    let mut r = Reader { b: raw, pos: 0 };
    if r.u8()? != VERSION {
        return Err(DecodeError::Invalid("version"));
    }
    let z = u8::try_from(r.varint()?).map_err(|_| DecodeError::Invalid("level"))?;
    let id = TileId {
        z,
        x: small(r.varint()?, "x")?,
        y: small(r.varint()?, "y")?,
    };
    let origin = [r.signed()?, r.signed()?];
    let nblocks = r.count(2, limits.max_layers)?;
    let mut vectors = Vec::with_capacity(nblocks);
    for _ in 0..nblocks {
        let l = layer(&mut r)?;
        // Five columns of at least one byte each.
        let n = r.count(5, limits.max_features)?;
        let mut objects = Vec::with_capacity(n);
        let mut prev = 0u64;
        for _ in 0..n {
            prev = prev.wrapping_add(r.signed()? as u64);
            objects.push(prev);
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
        let mut size = [Vec::with_capacity(n), Vec::with_capacity(n)];
        for col in &mut size {
            for _ in 0..n {
                col.push(r.signed()?);
            }
        }
        let mut feats = Vec::with_capacity(n);
        for i in 0..n {
            if size[0][i] < 0 || size[1][i] < 0 {
                return Err(DecodeError::Invalid("size"));
            }
            let end = |axis: usize| {
                i64::from(lo[axis][i])
                    .checked_add(size[axis][i])
                    .ok_or(DecodeError::Invalid("coordinate"))
                    .and_then(coord)
            };
            let (x1, y1) = (end(0)?, end(1)?);
            feats.push(Feature {
                layer: l,
                object: objects[i],
                rect: [lo[0][i], lo[1][i], x1, y1],
            });
        }
        vectors.push((l, feats));
    }
    let nr = r.count(1 + RASTER_LEN / 2, limits.max_layers)?;
    let mut rasters = Vec::with_capacity(nr);
    for _ in 0..nr {
        let l = layer(&mut r)?;
        let bytes = r.take(RASTER_LEN / 2)?;
        let mut data = crate::zeroed_raster();
        for (pair, b) in data.as_chunks_mut::<2>().0.iter_mut().zip(bytes) {
            // 4-bit level q reads back as q * 17, so 15 is 255 and the encoding is idempotent.
            pair[0] = (b >> 4) * 17;
            pair[1] = (b & 15) * 17;
        }
        rasters.push((l, data));
    }
    let nl = r.count(2, limits.max_features)?;
    let mut labels = Vec::with_capacity(nl);
    let mut prev = 0u64;
    for _ in 0..nl {
        prev = prev.wrapping_add(r.signed()? as u64);
        let len = r.varint()?;
        let len = usize::try_from(len).map_err(|_| DecodeError::Count { count: len })?;
        let text = r.take(len)?;
        let text = std::str::from_utf8(text).map_err(|_| DecodeError::Invalid("label text"))?;
        labels.push((prev, text.to_owned()));
    }
    if r.left() != 0 {
        return Err(DecodeError::Trailing);
    }
    Ok(Tile {
        id,
        vectors,
        rasters,
        labels,
    })
}

/// Decodes a compressed tile.
///
/// # Errors
/// A [`DecodeError`] for any malformed input.
pub fn decode(bytes: &[u8], limits: &Limits) -> Result<Tile, DecodeError> {
    decode_raw(&inflate(bytes, limits)?, limits)
}

/// The payload of a compressed frame, at most `limits.max_decompressed` bytes.
pub(crate) fn inflate(bytes: &[u8], limits: &Limits) -> Result<Vec<u8>, DecodeError> {
    let frame = zstd::zstd_safe::find_frame_compressed_size(bytes)
        .map_err(|code| DecodeError::Frame(zstd::zstd_safe::get_error_name(code).to_owned()))?;
    if frame != bytes.len() {
        return Err(DecodeError::Trailing);
    }
    // A frame that states a content size over the limit is too large, whatever its window.
    if let Ok(Some(n)) = zstd::zstd_safe::get_frame_content_size(bytes)
        && n > limits.max_decompressed as u64
    {
        return Err(DecodeError::TooLarge);
    }
    let mut decoder = zstd::stream::read::Decoder::new(bytes)
        .map_err(|e| DecodeError::Frame(e.to_string()))?
        .single_frame();
    // A frame header names the window the decoder allocates. A payload of at most
    // `max_decompressed` bytes needs no more than that, so a larger window is refused.
    let mut window_log = 10u32;
    while window_log < 27 && (1usize << window_log) < limits.max_decompressed {
        window_log += 1;
    }
    decoder
        .window_log_max(window_log)
        .map_err(|e| DecodeError::Frame(e.to_string()))?;
    let mut raw = Vec::new();
    let cap = limits.max_decompressed as u64;
    (&mut decoder)
        .take(cap.saturating_add(1))
        .read_to_end(&mut raw)
        .map_err(|e| DecodeError::Frame(e.to_string()))?;
    if raw.len() as u64 > cap {
        return Err(DecodeError::TooLarge);
    }
    Ok(raw)
}
