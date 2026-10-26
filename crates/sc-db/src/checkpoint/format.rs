//! The checkpoint byte format: header and manifest encoding.

use super::error::CheckpointError;
use super::hash::{CheckpointHash, Digest};
use crate::db::HighWater;
use sc_api::fact::FactSet;

/// The first eight bytes of a checkpoint.
pub const MAGIC: [u8; 8] = *b"SCCHKPT\0";
/// The schema version this tool reads and writes.
pub const SCHEMA_VERSION: u32 = 1;
/// The header size in bytes.
pub const HEADER_LEN: usize = 64;
/// Section offsets are a multiple of this.
pub const ALIGN: u64 = 64;
/// Elements per hashed chunk.
pub const CHUNK_ROWS: u32 = 65_536;

/// The smallest encoded section entry: name length, kind, rows, offset.
const MIN_SECTION_LEN: usize = 2 + 1 + 8 + 8;

fn malformed(what: impl Into<String>) -> CheckpointError {
    CheckpointError::Malformed { what: what.into() }
}

/// The element type of a section.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum ElemKind {
    /// `u8`.
    U8 = 1,
    /// `u32`.
    U32 = 2,
    /// `i32`.
    I32 = 3,
    /// `u64`.
    U64 = 4,
    /// `[u32; 2]`.
    U32x2 = 5,
    /// `[i32; 2]`.
    I32x2 = 6,
}

impl ElemKind {
    /// Every element type, in code order.
    pub const ALL: [ElemKind; 6] = [
        ElemKind::U8,
        ElemKind::U32,
        ElemKind::I32,
        ElemKind::U64,
        ElemKind::U32x2,
        ElemKind::I32x2,
    ];

    /// The element size in bytes.
    #[must_use]
    pub fn size(self) -> usize {
        match self {
            ElemKind::U8 => 1,
            ElemKind::U32 | ElemKind::I32 => 4,
            ElemKind::U64 | ElemKind::U32x2 | ElemKind::I32x2 => 8,
        }
    }

    /// The Rust type name.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            ElemKind::U8 => "u8",
            ElemKind::U32 => "u32",
            ElemKind::I32 => "i32",
            ElemKind::U64 => "u64",
            ElemKind::U32x2 => "[u32; 2]",
            ElemKind::I32x2 => "[i32; 2]",
        }
    }

    /// The kind with this code, if any.
    #[must_use]
    pub fn from_code(code: u8) -> Option<ElemKind> {
        Some(match code {
            1 => ElemKind::U8,
            2 => ElemKind::U32,
            3 => ElemKind::I32,
            4 => ElemKind::U64,
            5 => ElemKind::U32x2,
            6 => ElemKind::I32x2,
            _ => return None,
        })
    }
}

/// The fixed-size checkpoint header.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Header {
    /// The schema version.
    pub schema: u32,
    /// Where the manifest starts.
    pub manifest_offset: u64,
    /// The manifest size in bytes.
    pub manifest_len: u64,
    /// The blake3 hash of the manifest bytes.
    pub manifest_hash: Digest,
}

impl Header {
    /// The header bytes.
    #[must_use]
    pub fn encode(&self) -> [u8; HEADER_LEN] {
        let mut b = [0u8; HEADER_LEN];
        b[0..8].copy_from_slice(&MAGIC);
        b[8..12].copy_from_slice(&self.schema.to_le_bytes());
        b[16..24].copy_from_slice(&self.manifest_offset.to_le_bytes());
        b[24..32].copy_from_slice(&self.manifest_len.to_le_bytes());
        b[32..64].copy_from_slice(&self.manifest_hash.0);
        b
    }

    /// Reads a header. It does not check the schema version.
    ///
    /// The `NotACheckpoint` error has an empty path. The caller must fill it in.
    ///
    /// # Errors
    /// `NotACheckpoint` for short input or a wrong magic, `Malformed` for non-zero flags.
    pub fn decode(b: &[u8]) -> Result<Header, CheckpointError> {
        let not = || CheckpointError::NotACheckpoint {
            path: String::new(),
        };
        if b.len() < HEADER_LEN || b[0..8] != MAGIC {
            return Err(not());
        }
        let mut r = Reader::new(&b[8..HEADER_LEN]);
        let schema = r.u32()?;
        if r.u32()? != 0 {
            return Err(malformed("header flags are not zero"));
        }
        let manifest_offset = r.u64()?;
        let manifest_len = r.u64()?;
        let manifest_hash = Digest(r.array()?);
        Ok(Header {
            schema,
            manifest_offset,
            manifest_len,
            manifest_hash,
        })
    }
}

/// One section of the manifest.
#[derive(Clone, Eq, PartialEq, Debug)]
pub struct SectionEntry {
    /// The section name.
    pub name: String,
    /// The element type.
    pub kind: ElemKind,
    /// The element count.
    pub rows: u64,
    /// Where the data starts, a multiple of [`ALIGN`].
    pub offset: u64,
    /// One hash per chunk of [`CHUNK_ROWS`] elements.
    pub chunks: Vec<Digest>,
}

/// The table at the end of a checkpoint.
#[derive(Clone, Eq, PartialEq, Debug)]
pub struct Manifest {
    /// The checkpoint hash.
    pub hash: CheckpointHash,
    /// The version of the tool that wrote the file. It is not part of the checkpoint hash.
    pub tool_version: String,
    /// The ID high-water marks.
    pub hwm: HighWater,
    /// The design facts that hold, as [`FactSet::bits`]. They are not part of the
    /// checkpoint hash.
    pub facts: u64,
    /// The sections, sorted by name.
    pub sections: Vec<SectionEntry>,
}

impl Manifest {
    /// The manifest bytes.
    ///
    /// # Errors
    /// `Malformed` if the result would not decode: a name or the tool version longer than
    /// 65 535 bytes, more than `u32::MAX` sections, names not strictly ascending, or a
    /// section whose hash count is not `rows.div_ceil(CHUNK_ROWS)`, a misaligned offset
    /// or a section that overflows the file.
    pub fn encode(&self) -> Result<Vec<u8>, CheckpointError> {
        self.validate()?;
        Ok(self.encode_unchecked())
    }

    fn validate(&self) -> Result<(), CheckpointError> {
        check_len("tool version", &self.tool_version)?;
        u32::try_from(self.sections.len()).map_err(|_| malformed("too many sections"))?;
        for (i, s) in self.sections.iter().enumerate() {
            check_len("section name", &s.name)?;
            if i > 0 && self.sections[i - 1].name >= s.name {
                return Err(malformed(format!("section {} is out of order", s.name)));
            }
            check_section(&s.name, s.kind, s.rows, s.offset)?;
            let want = s.rows.div_ceil(u64::from(CHUNK_ROWS));
            if s.chunks.len() as u64 != want {
                return Err(malformed(format!(
                    "section {} has the wrong hash count",
                    s.name
                )));
            }
        }
        Ok(())
    }

    fn encode_unchecked(&self) -> Vec<u8> {
        let mut o = Vec::new();
        o.extend_from_slice(&self.hash.0.0);
        put_str(&mut o, &self.tool_version);
        for v in [
            self.hwm.modules,
            self.hwm.insts,
            self.hwm.nets,
            self.hwm.pins,
            self.hwm.ports,
            self.hwm.buses,
            self.hwm.rows,
            self.hwm.tracks,
            self.hwm.iopins,
            self.hwm.blockages,
            self.hwm.regions,
            self.hwm.region_rects,
            self.hwm.groups,
            self.hwm.segs,
            self.hwm.dp_regions,
        ] {
            o.extend_from_slice(&v.to_le_bytes());
        }
        o.extend_from_slice(&CHUNK_ROWS.to_le_bytes());
        o.extend_from_slice(&self.facts.to_le_bytes());
        let n = u32::try_from(self.sections.len()).unwrap_or(u32::MAX);
        o.extend_from_slice(&n.to_le_bytes());
        for s in &self.sections {
            put_str(&mut o, &s.name);
            o.push(s.kind as u8);
            o.extend_from_slice(&s.rows.to_le_bytes());
            o.extend_from_slice(&s.offset.to_le_bytes());
            for c in &s.chunks {
                o.extend_from_slice(&c.0);
            }
        }
        o
    }

    /// Reads a manifest, checking every count against the remaining bytes first.
    ///
    /// # Errors
    /// `Malformed` for any deviation from the format.
    pub fn decode(b: &[u8]) -> Result<Manifest, CheckpointError> {
        let mut r = Reader::new(b);
        let hash = CheckpointHash(Digest(r.array()?));
        let tool_version = r.string()?;
        let hwm = HighWater {
            modules: r.u32()?,
            insts: r.u32()?,
            nets: r.u32()?,
            pins: r.u32()?,
            ports: r.u32()?,
            buses: r.u32()?,
            rows: r.u32()?,
            tracks: r.u32()?,
            iopins: r.u32()?,
            blockages: r.u32()?,
            regions: r.u32()?,
            region_rects: r.u32()?,
            groups: r.u32()?,
            segs: r.u32()?,
            dp_regions: r.u32()?,
        };
        if r.u32()? != CHUNK_ROWS {
            return Err(malformed("unsupported chunk size"));
        }
        let facts = r.u64()?;
        if FactSet::from_bits(facts).is_none() {
            return Err(malformed("unknown design fact"));
        }
        let count = to_usize(u64::from(r.u32()?))?;
        if count
            .checked_mul(MIN_SECTION_LEN)
            .is_none_or(|n| n > r.remaining())
        {
            return Err(malformed("section count exceeds the manifest size"));
        }
        let mut sections: Vec<SectionEntry> = Vec::with_capacity(count);
        for _ in 0..count {
            let name = r.string()?;
            if sections.last().is_some_and(|p| p.name >= name) {
                return Err(malformed(format!("section {name} is out of order")));
            }
            let kind = ElemKind::from_code(r.u8()?)
                .ok_or_else(|| malformed(format!("section {name} has an unknown kind")))?;
            let rows = r.u64()?;
            let offset = r.u64()?;
            check_section(&name, kind, rows, offset)?;
            let n = to_usize(rows.div_ceil(u64::from(CHUNK_ROWS)))?;
            if n.checked_mul(32).is_none_or(|len| len > r.remaining()) {
                return Err(malformed(format!(
                    "section {name} hashes exceed the manifest"
                )));
            }
            let mut chunks = Vec::with_capacity(n);
            for _ in 0..n {
                chunks.push(Digest(r.array()?));
            }
            sections.push(SectionEntry {
                name,
                kind,
                rows,
                offset,
                chunks,
            });
        }
        if r.remaining() != 0 {
            return Err(malformed("trailing bytes after the manifest"));
        }
        Ok(Manifest {
            hash,
            tool_version,
            hwm,
            facts,
            sections,
        })
    }
}

fn check_section(
    name: &str,
    kind: ElemKind,
    rows: u64,
    offset: u64,
) -> Result<(), CheckpointError> {
    // The suffix sets the limit: text pools are long, so extensions name theirs the same way.
    let max_rows = match name.rsplit_once('.') {
        Some((_, "bytes")) => u64::MAX,
        Some((_, "offsets")) => u64::from(u32::MAX) + 1,
        _ => u64::from(u32::MAX),
    };
    if rows > max_rows {
        return Err(malformed(format!("section {name} has too many rows")));
    }
    if !offset.is_multiple_of(ALIGN) {
        return Err(malformed(format!("section {name} is misaligned")));
    }
    let bytes = rows.checked_mul(kind.size() as u64);
    if bytes.and_then(|n| n.checked_add(offset)).is_none() {
        return Err(malformed(format!("section {name} overflows the file")));
    }
    Ok(())
}

fn to_usize(n: u64) -> Result<usize, CheckpointError> {
    usize::try_from(n).map_err(|_| malformed("count does not fit in memory"))
}

fn check_len(what: &str, s: &str) -> Result<(), CheckpointError> {
    if u16::try_from(s.len()).is_err() {
        return Err(malformed(format!("{what} is longer than 65535 bytes")));
    }
    Ok(())
}

fn put_str(o: &mut Vec<u8>, s: &str) {
    let len = u16::try_from(s.len()).unwrap_or(u16::MAX);
    o.extend_from_slice(&len.to_le_bytes());
    o.extend_from_slice(s.as_bytes());
}

/// A bounds-checked cursor over untrusted bytes.
struct Reader<'a> {
    b: &'a [u8],
}

impl<'a> Reader<'a> {
    fn new(b: &'a [u8]) -> Self {
        Reader { b }
    }

    fn remaining(&self) -> usize {
        self.b.len()
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8], CheckpointError> {
        if n > self.b.len() {
            return Err(malformed("unexpected end of data"));
        }
        let (head, tail) = self.b.split_at(n);
        self.b = tail;
        Ok(head)
    }

    fn array<const N: usize>(&mut self) -> Result<[u8; N], CheckpointError> {
        let mut a = [0u8; N];
        a.copy_from_slice(self.take(N)?);
        Ok(a)
    }

    fn u8(&mut self) -> Result<u8, CheckpointError> {
        Ok(self.array::<1>()?[0])
    }

    fn u16(&mut self) -> Result<u16, CheckpointError> {
        Ok(u16::from_le_bytes(self.array()?))
    }

    fn u32(&mut self) -> Result<u32, CheckpointError> {
        Ok(u32::from_le_bytes(self.array()?))
    }

    fn u64(&mut self) -> Result<u64, CheckpointError> {
        Ok(u64::from_le_bytes(self.array()?))
    }

    fn string(&mut self) -> Result<String, CheckpointError> {
        let n = usize::from(self.u16()?);
        let bytes = self.take(n)?;
        std::str::from_utf8(bytes)
            .map(str::to_owned)
            .map_err(|_| malformed("name is not UTF-8"))
    }
}

/// One encoded field, for the generated format documentation.
#[derive(Copy, Clone, Debug)]
pub struct FieldDoc {
    /// The field name.
    pub name: &'static str,
    /// The encoded type.
    pub ty: &'static str,
    /// Why the field exists.
    pub doc: &'static str,
}

const fn f(name: &'static str, ty: &'static str, doc: &'static str) -> FieldDoc {
    FieldDoc { name, ty, doc }
}

/// The header fields in file order.
pub const HEADER_FIELDS: &[FieldDoc] = &[
    f(
        "magic",
        "[u8; 8]",
        "Tells a checkpoint from any other file.",
    ),
    f(
        "schema",
        "u32",
        "Selects the reader, so old and new files give a clear error.",
    ),
    f("flags", "u32", "Reserved. Must be zero."),
    f(
        "manifest_offset",
        "u64",
        "Where the manifest starts, so the reader can find it.",
    ),
    f(
        "manifest_len",
        "u64",
        "The manifest size, so the reader can bound it.",
    ),
    f(
        "manifest_hash",
        "[u8; 32]",
        "Detects a damaged manifest and identifies the content.",
    ),
];

/// The manifest fields before the sections, in file order.
pub const MANIFEST_FIELDS: &[FieldDoc] = &[
    f(
        "hash",
        "[u8; 32]",
        "The checkpoint hash, which names the input of the step.",
    ),
    f(
        "tool_version",
        "u16 length, UTF-8",
        "Records which tool wrote the file. It is not part of the checkpoint hash.",
    ),
    f(
        "hwm_modules",
        "u32",
        "The next free module ID, so IDs are never reused after loading.",
    ),
    f("hwm_insts", "u32", "The next free instance ID."),
    f("hwm_nets", "u32", "The next free net ID."),
    f("hwm_pins", "u32", "The next free pin ID."),
    f("hwm_ports", "u32", "The next free port ID."),
    f("hwm_buses", "u32", "The next free bus ID."),
    f("hwm_rows", "u32", "The next free placement row ID."),
    f("hwm_tracks", "u32", "The next free track pattern ID."),
    f("hwm_iopins", "u32", "The next free I/O pin ID."),
    f("hwm_blockages", "u32", "The next free blockage ID."),
    f("hwm_regions", "u32", "The next free region ID."),
    f(
        "hwm_region_rects",
        "u32",
        "The next free region rectangle row.",
    ),
    f("hwm_groups", "u32", "The next free group ID."),
    f("hwm_segs", "u32", "The next free route segment ID."),
    f("hwm_dp_regions", "u32", "The next free datapath region ID."),
    f(
        "chunk_rows",
        "u32",
        "The chunk size. Readers reject any other value.",
    ),
    f(
        "facts",
        "u64",
        "The design facts that hold, one bit per fact. Readers reject an unknown bit. Not part of the checkpoint hash.",
    ),
    f("section_count", "u32", "How many sections follow."),
];

/// The fields of each section entry, in file order.
pub const SECTION_FIELDS: &[FieldDoc] = &[
    f(
        "name",
        "u16 length, UTF-8",
        "Identifies the column. Names are strictly ascending.",
    ),
    f(
        "kind",
        "u8",
        "The element type, so the reader can size and cast the data.",
    ),
    f("rows", "u64", "The element count."),
    f(
        "offset",
        "u64",
        "Where the data starts. A multiple of 64 so it can be mapped and cast.",
    ),
    f(
        "chunks",
        "[[u8; 32]; ceil(rows / 65536)]",
        "One blake3 hash per chunk, so damage is located.",
    ),
];

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn digest(b: u8) -> Digest {
        Digest([b; 32])
    }

    fn sample() -> Manifest {
        Manifest {
            hash: CheckpointHash(digest(7)),
            tool_version: "0.1.0".into(),
            hwm: HighWater {
                modules: 1,
                insts: 2,
                nets: 3,
                pins: 4,
                ports: 5,
                buses: 6,
                rows: 7,
                tracks: 8,
                iopins: 9,
                blockages: 10,
                regions: 11,
                region_rects: 12,
                groups: 13,
                segs: 14,
                dp_regions: 15,
            },
            facts: 0b1_0010,
            sections: vec![
                SectionEntry {
                    name: "inst.master".into(),
                    kind: ElemKind::U32,
                    rows: 70_000,
                    offset: 64,
                    chunks: vec![digest(1), digest(2)],
                },
                SectionEntry {
                    name: "net.flags".into(),
                    kind: ElemKind::U8,
                    rows: 3,
                    offset: 320_128,
                    chunks: vec![digest(3)],
                },
            ],
        }
    }

    fn header() -> Header {
        Header {
            schema: SCHEMA_VERSION,
            manifest_offset: 128,
            manifest_len: 99,
            manifest_hash: digest(9),
        }
    }

    fn malformed(r: &Result<Manifest, CheckpointError>) {
        assert!(matches!(r, Err(CheckpointError::Malformed { .. })), "{r:?}");
    }

    /// Prefix up to and including the section count.
    fn prefix(count: u32) -> Vec<u8> {
        let mut b = vec![0u8; 32];
        b.extend_from_slice(&0u16.to_le_bytes());
        b.extend_from_slice(&[0u8; 16]);
        b.extend_from_slice(&CHUNK_ROWS.to_le_bytes());
        b.extend_from_slice(&0u64.to_le_bytes());
        b.extend_from_slice(&count.to_le_bytes());
        b
    }

    #[test]
    fn header_roundtrip() {
        let h = header();
        assert_eq!(Header::decode(&h.encode()).unwrap(), h);
        assert_eq!(&h.encode()[..8], &MAGIC);
    }

    #[test]
    fn header_rejects_bad_magic() {
        let mut b = header().encode();
        b[0] ^= 1;
        assert!(matches!(
            Header::decode(&b),
            Err(CheckpointError::NotACheckpoint { .. })
        ));
        assert!(matches!(
            Header::decode(&b[..10]),
            Err(CheckpointError::NotACheckpoint { .. })
        ));
    }

    #[test]
    fn header_rejects_flags() {
        let mut b = header().encode();
        b[12] = 1;
        assert!(matches!(
            Header::decode(&b),
            Err(CheckpointError::Malformed { .. })
        ));
    }

    #[test]
    fn manifest_roundtrip() {
        let m = sample();
        assert_eq!(Manifest::decode(&m.encode().unwrap()).unwrap(), m);
    }

    #[test]
    fn manifest_round_trips_hwm_dp_regions() {
        let m = sample();
        let back = Manifest::decode(&m.encode().unwrap()).unwrap();
        assert_eq!(back.hwm.dp_regions, 15);
        // The mark is the last of the high-water fields, just before the chunk size.
        let b = m.encode().unwrap();
        let at = 32 + 2 + "0.1.0".len() + std::mem::size_of::<HighWater>() - 4;
        assert_eq!(&b[at..at + 4], &15u32.to_le_bytes());
        assert_eq!(&b[at + 4..at + 8], &CHUNK_ROWS.to_le_bytes());
        assert!(MANIFEST_FIELDS.iter().any(|f| f.name == "hwm_dp_regions"));
        let names: Vec<_> = MANIFEST_FIELDS.iter().map(|f| f.name).collect();
        let seg = names.iter().position(|n| *n == "hwm_segs").unwrap();
        assert_eq!(names[seg + 1], "hwm_dp_regions");
    }

    #[test]
    fn manifest_rejects_unsorted() {
        let mut m = sample();
        m.sections.reverse();
        malformed(&Manifest::decode(&m.encode_unchecked()));
    }

    #[test]
    fn manifest_rejects_duplicate() {
        let mut m = sample();
        m.sections[1].name = m.sections[0].name.clone();
        malformed(&Manifest::decode(&m.encode_unchecked()));
    }

    #[test]
    fn manifest_rejects_unknown_kind() {
        let mut b = sample().encode().unwrap();
        // First section: after prefix (32 hash + 2+5 version + high-water marks + 4 chunk
        // rows + 8 facts + 4 count), name length 2 + 11 bytes.
        let at = 32 + 2 + 5 + std::mem::size_of::<HighWater>() + 4 + 8 + 4 + 2 + 11;
        b[at] = 99;
        malformed(&Manifest::decode(&b));
    }

    #[test]
    fn manifest_rejects_trailing_bytes() {
        let mut b = sample().encode().unwrap();
        b.push(0);
        malformed(&Manifest::decode(&b));
        let b = sample().encode().unwrap();
        malformed(&Manifest::decode(&b[..b.len() - 1]));
    }

    #[test]
    fn manifest_rejects_misaligned_offset() {
        let mut m = sample();
        m.sections[0].offset = 65;
        malformed(&Manifest::decode(&m.encode_unchecked()));
    }

    #[test]
    fn manifest_rejects_unknown_fact_bit() {
        let mut b = sample().encode().unwrap();
        let at = 32 + 2 + 5 + std::mem::size_of::<HighWater>() + 4;
        b[at..at + 8].copy_from_slice(&(1u64 << 40).to_le_bytes());
        malformed(&Manifest::decode(&b));
        b[at..at + 8].copy_from_slice(&1u64.to_le_bytes());
        assert_eq!(Manifest::decode(&b).unwrap().facts, 1);
    }

    #[test]
    fn manifest_rejects_other_chunk_rows() {
        let mut b = sample().encode().unwrap();
        let at = 32 + 2 + 5 + std::mem::size_of::<HighWater>();
        b[at..at + 4].copy_from_slice(&1024u32.to_le_bytes());
        malformed(&Manifest::decode(&b));
    }

    #[test]
    fn manifest_rejects_huge_counts() {
        #[allow(
            clippy::disallowed_methods,
            reason = "test-only wall-clock guard against a slow decode"
        )]
        let t = Instant::now();
        malformed(&Manifest::decode(&prefix(u32::MAX)));
        // rows = u64::MAX
        let mut b = prefix(1);
        b.extend_from_slice(&1u16.to_le_bytes());
        b.push(b'a');
        b.push(ElemKind::U8 as u8);
        b.extend_from_slice(&u64::MAX.to_le_bytes());
        b.extend_from_slice(&64u64.to_le_bytes());
        malformed(&Manifest::decode(&b));
        // name length 65535 with 3 bytes left
        let mut b = vec![0u8; 32];
        b.extend_from_slice(&u16::MAX.to_le_bytes());
        b.extend_from_slice(&[b'a'; 3]);
        malformed(&Manifest::decode(&b));
        assert!(t.elapsed().as_secs() < 2);
    }

    #[test]
    fn offset_overflow_is_rejected() {
        let mut m = sample();
        m.sections.truncate(1);
        m.sections[0].rows = 100;
        m.sections[0].kind = ElemKind::U64;
        m.sections[0].chunks = vec![digest(1)];
        m.sections[0].offset = u64::MAX - 63;
        malformed(&Manifest::decode(&m.encode_unchecked()));
    }

    #[test]
    fn encode_rejects_what_decode_rejects() {
        let bad = |f: fn(&mut Manifest)| {
            let mut m = sample();
            f(&mut m);
            assert!(matches!(m.encode(), Err(CheckpointError::Malformed { .. })));
        };
        bad(|m| m.tool_version = "v".repeat(65_536));
        bad(|m| m.sections[0].name = "n".repeat(65_536));
        bad(|m| m.sections.reverse());
        bad(|m| m.sections[1].name = m.sections[0].name.clone());
        bad(|m| m.sections[0].chunks.pop().map(drop).unwrap_or_default());
        bad(|m| m.sections[1].chunks.push(Digest([0; 32])));
    }

    #[test]
    fn encode_rejects_bad_offsets() {
        let mut m = sample();
        m.sections[0].offset = 3;
        assert!(matches!(m.encode(), Err(CheckpointError::Malformed { .. })));
        let mut m = sample();
        m.sections[0].offset = u64::MAX - 63;
        assert!(matches!(m.encode(), Err(CheckpointError::Malformed { .. })));
    }

    #[test]
    fn long_sections_by_suffix() {
        let long = u64::from(u32::MAX) + 5;
        assert!(check_section("x.bytes", ElemKind::U8, long, 0).is_ok());
        assert!(check_section("names.bytes", ElemKind::U8, long, 0).is_ok());
        assert!(check_section("x.offsets", ElemKind::U64, u64::from(u32::MAX) + 1, 0).is_ok());
        assert!(matches!(
            check_section("x.offsets", ElemKind::U64, long, 0),
            Err(CheckpointError::Malformed { .. })
        ));
        assert!(matches!(
            check_section("x.a", ElemKind::U8, long, 0),
            Err(CheckpointError::Malformed { .. })
        ));
        assert!(check_section("x.a", ElemKind::U8, u64::from(u32::MAX), 0).is_ok());
    }

    #[test]
    fn elem_kind_codes() {
        for k in [
            ElemKind::U8,
            ElemKind::U32,
            ElemKind::I32,
            ElemKind::U64,
            ElemKind::U32x2,
            ElemKind::I32x2,
        ] {
            assert_eq!(ElemKind::from_code(k as u8), Some(k));
        }
        assert_eq!(ElemKind::from_code(0), None);
        assert_eq!(ElemKind::U32x2.name(), "[u32; 2]");
        assert_eq!(ElemKind::I32x2.size(), 8);
    }
}
