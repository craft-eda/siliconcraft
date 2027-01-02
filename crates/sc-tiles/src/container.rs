//! The `.sctiles` archive.
//!
//! Header of 128 bytes (little endian): magic `SCTILES\0`, version u32, the length of the layer
//! section u32, content id (32), origin x and y (i32), log2 side, zmax, 0, die flag (u8 each), the
//! database units per micron u32 (0 when the design has no library), die rect (4 x i32), tile count
//! u64, directory offset u64, blob offset u64, file length u64, zero padding. Then the layer section: the layers present (count u16, then kind u8
//! and technology index u16 each; `u16::MAX` for none) and the technology layers in library order
//! (count u16, then name length u8, the name, kind u8 and direction u8 each), then the notes of
//! the build (count u16, then the code of 7 bytes, the text length u16 and the text each). Then the
//! directory, 40 bytes per blob sorted by `(z, x, y, group)`: z u8, group u16, 1 zero byte, x u32,
//! y u32, length u32, offset u64 (absolute), blake3 prefix (16). A tile is one blob per group:
//! the placement layers, or one technology layer (its pins, obstructions, wires and vias). Then
//! the blobs. Empty tiles and groups are absent.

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

use craft_api::diag::Diagnostic;
use craft_mmap::Mapped;

use crate::{Kind, Layer, TechDirection, TechKind, TechLayer, TileId, World};

pub(crate) const MAGIC: [u8; 8] = *b"SCTILES\0";
pub(crate) const VERSION: u32 = 1;
/// The bytes of a diagnostic code.
const CODE_LEN: usize = 7;
/// Most layers and most technology layers an archive lists.
const MAX_LAYERS: usize = 1 << 13;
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
    /// Database units per micron of the design's library; 0 when it has none.
    pub dbu_per_micron: u32,
    /// The groups with at least one blob: technology layer indices, and [`crate::PLACEMENT`].
    pub groups: Vec<u16>,
    /// The layers present.
    pub layers: Vec<Layer>,
    /// The typical size of a rectangle of each layer in DBU (width, height), parallel to
    /// `layers`: the median, from a histogram with eight steps per octave.
    pub layer_sizes: Vec<[u32; 2]>,
    /// The number of shapes of each layer, parallel to `layers`.
    pub layer_counts: Vec<u64>,
    /// The bytes of the blobs of each group, parallel to `groups`: what a client downloads for it.
    pub group_bytes: Vec<u64>,
    /// The technology layers, in library order; the layers refer to them by index.
    pub tech: Vec<TechLayer>,
    /// Number of tiles.
    pub tile_count: u64,
    /// What the build says about the design: data that has no geometry and limits it met.
    pub notes: Vec<Note>,
}

/// One note of the build of an archive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Note {
    /// The diagnostic code, one of [`crate::codes::CODES`].
    pub code: String,
    /// The message.
    pub text: String,
}

impl Note {
    /// The note as a diagnostic; `None` when this version of the program has no such code.
    #[must_use]
    pub fn diagnostic(&self) -> Option<Diagnostic> {
        let info = crate::codes::CODES
            .iter()
            .find(|c| c.code.as_str() == self.code)?;
        Some(Diagnostic::new(info.code.clone(), self.text.clone()))
    }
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
    pub group: u16,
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
    let section = layer_section(meta);
    let dir = (HEADER + section.len()) as u64;
    let blob = dir + (entries.len() * ENTRY) as u64;
    let total: u64 = blob + blobs.iter().map(|b| b.len() as u64).sum::<u64>();
    let mut h = Vec::with_capacity(HEADER);
    h.extend_from_slice(&MAGIC);
    h.extend_from_slice(&VERSION.to_le_bytes());
    h.extend_from_slice(&(section.len() as u32).to_le_bytes());
    h.extend_from_slice(&meta.content_id);
    h.extend_from_slice(&meta.world.origin[0].to_le_bytes());
    h.extend_from_slice(&meta.world.origin[1].to_le_bytes());
    h.push(meta.world.log2_side);
    h.push(meta.world.zmax);
    h.push(0);
    h.push(u8::from(meta.die.is_some()));
    h.extend_from_slice(&meta.dbu_per_micron.to_le_bytes());
    for v in meta.die.unwrap_or([0; 4]) {
        h.extend_from_slice(&v.to_le_bytes());
    }
    h.extend_from_slice(&(entries.len() as u64).to_le_bytes());
    h.extend_from_slice(&dir.to_le_bytes());
    h.extend_from_slice(&blob.to_le_bytes());
    h.extend_from_slice(&total.to_le_bytes());
    h.resize(HEADER, 0);
    out.write_all(&h)?;
    out.write_all(&section)?;
    let mut offset = blob;
    let mut d = Vec::with_capacity(entries.len() * ENTRY);
    for e in entries {
        d.push(e.id.z);
        d.extend_from_slice(&e.group.to_le_bytes());
        d.push(0);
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

/// The layer section of `meta`: the layers present, the technology layers and the notes.
#[cfg(feature = "build")]
fn layer_section(meta: &Meta) -> Vec<u8> {
    let mut s = Vec::new();
    s.extend_from_slice(&(meta.layers.len() as u16).to_le_bytes());
    for ((l, size), count) in meta
        .layers
        .iter()
        .zip(&meta.layer_sizes)
        .zip(&meta.layer_counts)
    {
        s.push(l.kind as u8);
        s.extend_from_slice(&l.tech.to_le_bytes());
        s.extend_from_slice(&size[0].to_le_bytes());
        s.extend_from_slice(&size[1].to_le_bytes());
        s.extend_from_slice(&count.to_le_bytes());
    }
    s.extend_from_slice(&(meta.tech.len() as u16).to_le_bytes());
    for t in &meta.tech {
        let name = t.name.as_bytes();
        let len = name.len().min(255);
        s.push(len as u8);
        s.extend_from_slice(&name[..len]);
        s.push(t.kind as u8);
        s.push(t.direction as u8);
    }
    s.extend_from_slice(&(meta.notes.len() as u16).to_le_bytes());
    for n in &meta.notes {
        debug_assert_eq!(n.code.len(), CODE_LEN, "{}", n.code);
        let text = n.text.as_bytes();
        s.extend_from_slice(n.code.as_bytes());
        s.extend_from_slice(&(text.len() as u16).to_le_bytes());
        s.extend_from_slice(text);
    }
    s
}

/// A cursor over the layer section; every read is checked against the section.
struct Section<'a> {
    b: &'a [u8],
    at: usize,
}

impl Section<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.b.get(self.at..self.at.checked_add(n)?)?;
        self.at += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|s| s[0])
    }
    fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|s| u16::from_le_bytes([s[0], s[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        self.take(4)
            .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
}

/// The layers, technology layers and notes of a section.
struct LayerSection {
    layers: Vec<Layer>,
    sizes: Vec<[u32; 2]>,
    counts: Vec<u64>,
    tech: Vec<TechLayer>,
    notes: Vec<Note>,
}

/// The layer section `b`; `None` when it is malformed or has bytes left.
fn parse_layer_section(b: &[u8]) -> Option<LayerSection> {
    let mut r = Section { b, at: 0 };
    let n = usize::from(r.u16()?);
    // Nineteen bytes each: the count cannot exceed what the section holds.
    if n > MAX_LAYERS || n * 19 > b.len() {
        return None;
    }
    let mut layers = Vec::with_capacity(n);
    let mut sizes = Vec::with_capacity(n);
    let mut counts = Vec::with_capacity(n);
    for _ in 0..n {
        let kind = Kind::from_tag(r.u8()?)?;
        let tech = r.u16()?;
        layers.push(Layer { kind, tech });
        sizes.push([r.u32()?, r.u32()?]);
        counts.push(u64::from(r.u32()?) | u64::from(r.u32()?) << 32);
    }
    let m = usize::from(r.u16()?);
    if m > MAX_LAYERS || m * 3 > b.len() {
        return None;
    }
    let mut tech = Vec::with_capacity(m);
    for _ in 0..m {
        let len = usize::from(r.u8()?);
        let name = String::from_utf8(r.take(len)?.to_vec()).ok()?;
        let kind = TechKind::from_tag(r.u8()?)?;
        let direction = TechDirection::from_tag(r.u8()?)?;
        tech.push(TechLayer {
            name,
            kind,
            direction,
        });
    }
    let count = usize::from(r.u16()?);
    if count * (CODE_LEN + 2) > b.len() {
        return None;
    }
    let mut notes = Vec::with_capacity(count);
    for _ in 0..count {
        let code = String::from_utf8(r.take(CODE_LEN)?.to_vec()).ok()?;
        let len = usize::from(r.u16()?);
        let text = String::from_utf8(r.take(len)?.to_vec()).ok()?;
        let note = Note { code, text };
        note.diagnostic()?;
        notes.push(note);
    }
    (r.at == b.len()).then_some(LayerSection {
        layers,
        sizes,
        counts,
        tech,
        notes,
    })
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
    /// Opens the file at `path` by mapping a private copy of it. The copy is an unlinked file
    /// in the directory of `path` (the same file system, never a memory-backed temporary
    /// directory), so another process that truncates or rewrites the original cannot fault the
    /// reader. Resident memory is the pages the reader touches, not the size of the archive;
    /// the disk holds one extra copy while the archive is open.
    ///
    /// # Errors
    /// `Io` when the file is not a regular file or cannot be read or copied, `Malformed` when
    /// it does not follow the format.
    pub fn open(path: &Path) -> Result<Archive, ArchiveError> {
        let scratch = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let map = Mapped::copy_of(path, scratch)?;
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

    #[allow(
        clippy::too_many_lines,
        reason = "one pass over the header, the sections and the directory, each checked"
    )]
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
        let (log2_side, zmax, die_flag) = (b[56], b[57], b[59]);
        if log2_side > 40 || zmax > log2_side || b[58] != 0 || die_flag > 1 {
            return bad("header field out of range");
        }
        let section = u64::from(u32_at(b, 12));
        let count = u64_at(b, 80);
        let (dir, blob, total) = (u64_at(b, 88), u64_at(b, 96), u64_at(b, 104));
        if total != b.len() as u64 {
            return bad("length does not match the header");
        }
        if dir != HEADER as u64 + section || dir > total {
            return bad("directory offset");
        }
        let Some(LayerSection {
            layers,
            sizes: layer_sizes,
            counts: layer_counts,
            tech,
            notes,
        }) = parse_layer_section(&b[HEADER..dir as usize])
        else {
            return bad("layer section");
        };
        if layers.iter().any(|l| {
            l.kind.has_tech() && l.tech != Layer::NONE && usize::from(l.tech) >= tech.len()
        }) {
            return bad("layer outside the technology table");
        }
        let dir_len = count.checked_mul(ENTRY as u64);
        if dir_len.and_then(|l| l.checked_add(dir)) != Some(blob) || blob > total {
            return bad("directory does not fit");
        }
        let count = count as usize;
        let dir = dir as usize;
        let mut prev: Option<(TileId, u16)> = None;
        let mut groups = std::collections::BTreeMap::<u16, u64>::new();
        let mut next = blob;
        for i in 0..count {
            let at = dir + i * ENTRY;
            let id = TileId {
                z: b[at],
                x: u32_at(b, at + 4),
                y: u32_at(b, at + 8),
            };
            let group = u16::from_le_bytes([b[at + 1], b[at + 2]]);
            if b[at + 3] != 0 {
                return bad("directory entry");
            }
            if id.z > zmax || (u64::from(id.x) | u64::from(id.y)) >= 1u64 << id.z {
                return bad("tile outside the grid");
            }
            if group != crate::PLACEMENT && usize::from(group) >= tech.len() {
                return bad("group outside the technology table");
            }
            if prev.is_some_and(|p| p >= (id, group)) {
                return bad("directory not sorted");
            }
            prev = Some((id, group));
            let (len, off) = (u64::from(u32_at(b, at + 12)), u64_at(b, at + 16));
            *groups.entry(group).or_insert(0) += len;
            if groups.len() > MAX_LAYERS {
                return bad("too many groups");
            }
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
            dbu_per_micron: u32_at(b, 60),
            group_bytes: groups.values().copied().collect(),
            groups: groups.keys().copied().collect(),
            layers,
            layer_sizes,
            layer_counts,
            tech,
            tile_count: count as u64,
            notes,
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

    fn entry(&self, i: usize) -> (TileId, u16, usize, usize, [u8; 16]) {
        let b = self.data();
        let at = self.dir + i * ENTRY;
        let id = TileId {
            z: b[at],
            x: u32_at(b, at + 4),
            y: u32_at(b, at + 8),
        };
        let group = u16::from_le_bytes([b[at + 1], b[at + 2]]);
        let len = u32_at(b, at + 12) as usize;
        let off = u64_at(b, at + 16) as usize;
        let mut hash = [0u8; 16];
        hash.copy_from_slice(&b[at + 24..at + 40]);
        (id, group, off, len, hash)
    }

    fn find(&self, id: TileId, group: u16) -> Option<usize> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = usize::midpoint(lo, hi);
            let e = self.entry(mid);
            match (e.0, e.1).cmp(&(id, group)) {
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// The compressed blob of `group` of tile `id`, or `None` when it is empty.
    #[must_use]
    pub fn get(&self, id: TileId, group: u16) -> Option<&[u8]> {
        let (_, _, off, len, _) = self.entry(self.find(id, group)?);
        self.data().get(off..off + len)
    }

    /// The first 16 bytes of the `blake3` hash of the blob (its `ETag`).
    #[must_use]
    pub fn hash(&self, id: TileId, group: u16) -> Option<[u8; 16]> {
        Some(self.entry(self.find(id, group)?).4)
    }

    /// Every blob address in `(z, x, y, group)` order.
    pub fn ids(&self) -> impl Iterator<Item = (TileId, u16)> + '_ {
        (0..self.count).map(|i| {
            let e = self.entry(i);
            (e.0, e.1)
        })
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
        let layers: Vec<String> = self
            .layers
            .iter()
            .zip(&self.layer_sizes)
            .zip(&self.layer_counts)
            .map(|((l, s), n)| {
                if l.tech == Layer::NONE {
                    format!(
                        "{{\"kind\":\"{}\",\"w\":{},\"h\":{},\"count\":{}}}",
                        l.kind.name(),
                        s[0],
                        s[1],
                        n
                    )
                } else {
                    format!(
                        "{{\"kind\":\"{}\",\"tech\":{},\"w\":{},\"h\":{},\"count\":{}}}",
                        l.kind.name(),
                        l.tech,
                        s[0],
                        s[1],
                        n
                    )
                }
            })
            .collect();
        let dbu = if self.dbu_per_micron == 0 {
            "null".to_owned()
        } else {
            self.dbu_per_micron.to_string()
        };
        let groups: Vec<String> = self
            .groups
            .iter()
            .map(|g| format!("\"{}\"", group_name(*g)))
            .collect();
        let tech: Vec<String> = self
            .tech
            .iter()
            .enumerate()
            .map(|(i, t)| {
                format!(
                    "{{\"index\":{i},\"name\":{},\"kind\":\"{}\",\"direction\":\"{}\"}}",
                    json_string(&t.name),
                    t.kind.name(),
                    t.direction.name()
                )
            })
            .collect();
        let notes: Vec<String> = self
            .notes
            .iter()
            .map(|n| {
                format!(
                    "{{\"code\":{},\"text\":{}}}",
                    json_string(&n.code),
                    json_string(&n.text)
                )
            })
            .collect();
        format!(
            "{{\"content_id\":\"{hex}\",\"origin\":[{},{}],\"log2_side\":{},\"zmax\":{},\"die\":{die},\"dbu_per_micron\":{dbu},\"layers\":[{}],\"tech_layers\":[{}],\"groups\":[{}],\"group_bytes\":[{}],\"tiles\":{},\"tile_px\":{},\"raster\":{},\"notes\":[{}]}}",
            self.world.origin[0],
            self.world.origin[1],
            self.world.log2_side,
            self.world.zmax,
            layers.join(","),
            tech.join(","),
            groups.join(","),
            self.group_bytes
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(","),
            self.tile_count,
            crate::TILE_PX,
            crate::RASTER,
            notes.join(","),
        )
    }
}

/// `s` as a JSON string.
fn json_string(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The group as the URL and the metadata write it: `p` for the placement layers, else the
/// technology layer index.
#[must_use]
pub fn group_name(group: u16) -> String {
    if group == crate::PLACEMENT {
        "p".to_owned()
    } else {
        group.to_string()
    }
}

/// The group named `name` (`p` or a technology layer index).
#[must_use]
pub fn parse_group(name: &str) -> Option<u16> {
    if name == "p" {
        return Some(crate::PLACEMENT);
    }
    // No sign, no leading zero: one spelling per group.
    let g: u16 = name.parse().ok().filter(|g| *g != crate::PLACEMENT)?;
    (g.to_string() == name).then_some(g)
}
