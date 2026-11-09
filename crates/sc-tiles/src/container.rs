//! The `.sctiles` archive.
//!
//! Header of 128 bytes (little endian): magic `SCTILES\0`, version u32, reserved u32, content id
//! (32), origin x and y (i32), log2 side, zmax, layer count, die flag (u8 each), 4 zero bytes, die
//! rect (4 x i32), tile count u64, directory offset u64, blob offset u64, file length u64, layer
//! table (8 bytes), zero padding. Then the directory, 40 bytes per tile sorted by `(z, x, y)`:
//! z u8, 3 zero bytes, x u32, y u32, length u32, offset u64 (absolute), blake3 prefix (16).
//! Then the blobs. Empty tiles are absent.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss,
    reason = "lengths and offsets are checked against the file size before they are used"
)]

#[cfg(feature = "build")]
use std::io::Write;
use std::path::Path;

use sc_mmap::Mapped;

use crate::{Layer, TileId, World};

pub(crate) const MAGIC: [u8; 8] = *b"SCTILES\0";
pub(crate) const VERSION: u32 = 0;
pub(crate) const HEADER: usize = 128;
pub(crate) const ENTRY: usize = 40;

/// What the archive says about itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Meta {
    /// Content id: blake3 of the header fields and every directory entry, in directory order.
    pub content_id: [u8; 32],
    /// The world.
    pub world: World,
    /// The die, if the design has one.
    pub die: Option<[i32; 4]>,
    /// The layers present.
    pub layers: Vec<Layer>,
    /// Number of tiles.
    pub tile_count: u64,
}

/// Why an archive did not open.
#[derive(Debug, thiserror::Error)]
pub enum ArchiveError {
    /// The file could not be read.
    #[error("cannot read archive: {0}")]
    Io(#[from] std::io::Error),
    /// The file does not follow the format.
    #[error("malformed archive: {0}")]
    Malformed(&'static str),
}

enum Bytes {
    Map(Mapped),
    Vec(Vec<u8>),
}

/// An opened archive.
pub struct Archive {
    bytes: Bytes,
    meta: Meta,
    dir: usize,
    count: usize,
}

#[cfg(feature = "build")]
pub(crate) struct Entry {
    pub id: TileId,
    pub len: u32,
    pub hash: [u8; 16],
}

/// Writes the archive: header, directory, then `blobs` (already sorted by id).
#[cfg(feature = "build")]
pub(crate) fn write(
    out: &mut impl Write,
    meta: &Meta,
    entries: &[Entry],
    blobs: &[Vec<u8>],
) -> std::io::Result<()> {
    let dir = HEADER as u64;
    let blob = dir + (entries.len() * ENTRY) as u64;
    let total: u64 = blob + blobs.iter().map(|b| b.len() as u64).sum::<u64>();
    let mut h = Vec::with_capacity(HEADER);
    h.extend_from_slice(&MAGIC);
    h.extend_from_slice(&VERSION.to_le_bytes());
    h.extend_from_slice(&0u32.to_le_bytes());
    h.extend_from_slice(&meta.content_id);
    h.extend_from_slice(&meta.world.origin[0].to_le_bytes());
    h.extend_from_slice(&meta.world.origin[1].to_le_bytes());
    h.push(meta.world.log2_side);
    h.push(meta.world.zmax);
    h.push(meta.layers.len().min(8) as u8);
    h.push(u8::from(meta.die.is_some()));
    h.extend_from_slice(&[0; 4]);
    for v in meta.die.unwrap_or([0; 4]) {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    h.extend_from_slice(&dir.to_le_bytes());
    h.extend_from_slice(&blob.to_le_bytes());
    h.extend_from_slice(&total.to_le_bytes());
    let mut table = [0u8; 8];
    for (i, l) in meta.layers.iter().take(8).enumerate() {
        table[i] = *l as u8;
    }
    h.extend_from_slice(&table);
    h.resize(HEADER, 0);
    out.write_all(&h)?;
    let mut offset = blob;
    let mut d = Vec::with_capacity(entries.len() * ENTRY);
    for e in entries {
        d.push(e.id.z);
        d.extend_from_slice(&[0; 3]);
        d.extend_from_slice(&e.id.x.to_le_bytes());
        d.extend_from_slice(&e.id.y.to_le_bytes());
        d.extend_from_slice(&e.len.to_le_bytes());
        d.extend_from_slice(&offset.to_le_bytes());
        d.extend_from_slice(&e.hash);
        offset += u64::from(e.len);
    }
    out.write_all(&d)?;
    for b in blobs {
        out.write_all(b)?;
    }
    Ok(())
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    b.get(at..at + 4)
        .and_then(|s| s.try_into().ok())
        .map_or(0, u32::from_le_bytes)
}
fn i32_at(b: &[u8], at: usize) -> i32 {
    u32_at(b, at) as i32
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8)
        .and_then(|s| s.try_into().ok())
        .map_or(0, u64::from_le_bytes)
}

impl Archive {
    /// Opens the file at `path` by mapping it in place. The archive must never be modified in
    /// place; a new build replaces the file by rename (`OwnedWriter`).
    ///
    /// # Errors
    /// `Io` when the file cannot be read, `Malformed` when it does not follow the format.
    pub fn open(path: &Path) -> Result<Archive, ArchiveError> {
        let map = Mapped::immutable(path)?;
        Archive::parse(Bytes::Map(map))
    }

    /// Opens an archive held in memory.
    ///
    /// # Errors
    /// `Malformed` when the bytes do not follow the format.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Archive, ArchiveError> {
        Archive::parse(Bytes::Vec(bytes))
    }

    fn data(&self) -> &[u8] {
        match &self.bytes {
            Bytes::Map(m) => m.bytes(),
            Bytes::Vec(v) => v,
        }
    }

    fn parse(bytes: Bytes) -> Result<Archive, ArchiveError> {
        let bad = |m| Err(ArchiveError::Malformed(m));
        let b = match &bytes {
            Bytes::Map(m) => m.bytes(),
            Bytes::Vec(v) => v.as_slice(),
        };
        if b.len() < HEADER {
            return bad("shorter than the header");
        }
        if b[0..8] != MAGIC {
            return bad("wrong magic");
        }
        if u32_at(b, 8) != VERSION {
            return bad("unknown version");
        }
        let mut content_id = [0u8; 32];
        content_id.copy_from_slice(&b[16..48]);
        let (log2_side, zmax, nlayers, die_flag) = (b[56], b[57], usize::from(b[58]), b[59]);
        if log2_side > 40 || zmax > log2_side || nlayers > 8 || die_flag > 1 {
            return bad("header field out of range");
        }
        let mut layers = Vec::new();
        for &t in &b[112..112 + nlayers] {
            match Layer::from_tag(t) {
                Some(l) => layers.push(l),
                None => return bad("unknown layer"),
            }
        }
        let count = u64_at(b, 80);
        let (dir, blob, total) = (u64_at(b, 88), u64_at(b, 96), u64_at(b, 104));
        if total != b.len() as u64 {
            return bad("length does not match the header");
        }
        if dir != HEADER as u64 {
            return bad("directory offset");
        }
        let dir_len = count.checked_mul(ENTRY as u64);
        if dir_len.and_then(|l| l.checked_add(dir)) != Some(blob) || blob > total {
            return bad("directory does not fit");
        }
        let count = count as usize;
        let dir = dir as usize;
        let mut prev: Option<TileId> = None;
        let mut next = blob;
        for i in 0..count {
            let at = dir + i * ENTRY;
            let id = TileId {
                z: b[at],
                x: u32_at(b, at + 4),
                y: u32_at(b, at + 8),
            };
            if id.z > zmax || (u64::from(id.x) | u64::from(id.y)) >= 1u64 << id.z {
                return bad("tile outside the grid");
            }
            if prev.is_some_and(|p| p >= id) {
                return bad("directory not sorted");
            }
            prev = Some(id);
            let (len, off) = (u64::from(u32_at(b, at + 12)), u64_at(b, at + 16));
            if off != next || off + len > total {
                return bad("blob outside the file");
            }
            next = off + len;
        }
        if next != total {
            return bad("bytes after the last blob");
        }
        let meta = Meta {
            content_id,
            world: World {
                origin: [i32_at(b, 48), i32_at(b, 52)],
                log2_side,
                zmax,
            },
            die: (die_flag == 1)
                .then(|| [i32_at(b, 64), i32_at(b, 68), i32_at(b, 72), i32_at(b, 76)]),
            layers,
            tile_count: count as u64,
        };
        Ok(Archive {
            bytes,
            meta,
            dir,
            count,
        })
    }

    /// The header data.
    #[must_use]
    pub fn meta(&self) -> &Meta {
        &self.meta
    }

    fn entry(&self, i: usize) -> (TileId, usize, usize, [u8; 16]) {
        let b = self.data();
        let at = self.dir + i * ENTRY;
        let id = TileId {
            z: b[at],
            x: u32_at(b, at + 4),
            y: u32_at(b, at + 8),
        };
        let len = u32_at(b, at + 12) as usize;
        let off = u64_at(b, at + 16) as usize;
        let mut hash = [0u8; 16];
        hash.copy_from_slice(&b[at + 24..at + 40]);
        (id, off, len, hash)
    }

    fn find(&self, id: TileId) -> Option<usize> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = usize::midpoint(lo, hi);
            match self.entry(mid).0.cmp(&id) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// The compressed tile, or `None` for an empty tile.
    #[must_use]
    pub fn get(&self, id: TileId) -> Option<&[u8]> {
        let (_, off, len, _) = self.entry(self.find(id)?);
        self.data().get(off..off + len)
    }

    /// The first 16 bytes of the `blake3` hash of the tile (its `ETag`).
    #[must_use]
    pub fn hash(&self, id: TileId) -> Option<[u8; 16]> {
        Some(self.entry(self.find(id)?).3)
    }

    /// Every tile id in `(z, x, y)` order.
    pub fn ids(&self) -> impl Iterator<Item = TileId> + '_ {
        (0..self.count).map(|i| self.entry(i).0)
    }
}

impl Meta {
    /// The metadata as JSON (the `/v1/meta` body).
    #[must_use]
    pub fn to_json(&self) -> String {
        let hex = crate::hex(&self.content_id);
        let die = self.die.map_or_else(
            || "null".to_owned(),
            |d| format!("[{},{},{},{}]", d[0], d[1], d[2], d[3]),
        );
        let layers: Vec<String> = self.layers.iter().map(|l| format!("\"{l:?}\"")).collect();
        format!(
            "{{\"content_id\":\"{hex}\",\"origin\":[{},{}],\"log2_side\":{},\"zmax\":{},\"die\":{die},\"layers\":[{}],\"tiles\":{},\"tile_px\":{},\"raster\":{}}}",
            self.world.origin[0],
            self.world.origin[1],
            self.world.log2_side,
            self.world.zmax,
            layers.join(","),
            self.tile_count,
            crate::TILE_PX,
            crate::RASTER,
        )
    }
}
