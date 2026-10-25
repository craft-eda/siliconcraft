//! The checkpoint sections: one per column, plus the name store.

use std::sync::Arc;

use bytemuck::Pod;
use sc_core::geom::{Orient, Point};
use sc_core::id::{NameId, NetId};

use super::error::CheckpointError;
use super::format::{CHUNK_ROWS, ElemKind};
use crate::column::Column;
use crate::design::Design;
use crate::tables::{MasterRef, PlaceStatus};

/// One section of the format, for the generated documentation.
#[derive(Copy, Clone, Debug)]
pub struct SectionDoc {
    /// The section name.
    pub name: &'static str,
    /// The element type.
    pub kind: ElemKind,
    /// Why the column exists.
    pub doc: &'static str,
}

const fn sd(name: &'static str, kind: ElemKind, doc: &'static str) -> SectionDoc {
    SectionDoc { name, kind, doc }
}

/// Every section, sorted by name.
pub const SECTIONS: &[SectionDoc] = &[
    sd(
        "insts.alive",
        ElemKind::U8,
        "Tells live instances from deleted rows, so IDs stay stable.",
    ),
    sd(
        "insts.master",
        ElemKind::U32x2,
        "What each instance is an instance of: [0, library cell] or [1, module].",
    ),
    sd(
        "insts.name",
        ElemKind::U32,
        "The name of each instance, as a name ID.",
    ),
    sd(
        "insts.orient",
        ElemKind::U8,
        "The orientation of each instance: 0 N, 1 S, 2 E, 3 W, 4 FN, 5 FS, 6 FE, 7 FW.",
    ),
    sd(
        "insts.parent",
        ElemKind::U32,
        "The module that contains each instance.",
    ),
    sd(
        "insts.status",
        ElemKind::U8,
        "How firmly each instance is placed: 0 unplaced, 1 placed, 2 fixed.",
    ),
    sd("insts.x", ElemKind::I32, "The X of each instance origin."),
    sd("insts.y", ElemKind::I32, "The Y of each instance origin."),
    sd(
        "modules.alive",
        ElemKind::U8,
        "Tells live modules from deleted rows.",
    ),
    sd(
        "modules.name",
        ElemKind::U32,
        "The name of each module, as a name ID.",
    ),
    sd(
        "names.bytes",
        ElemKind::U8,
        "The UTF-8 text of all names, one after the other, so names round-trip exactly.",
    ),
    sd(
        "names.offsets",
        ElemKind::U64,
        "Where each name starts in names.bytes, plus the end. One more than the name count.",
    ),
    sd(
        "nets.alive",
        ElemKind::U8,
        "Tells live nets from deleted rows.",
    ),
    sd(
        "nets.name",
        ElemKind::U32,
        "The name of each net, as a name ID.",
    ),
    sd(
        "nets.parent",
        ElemKind::U32,
        "The module that contains each net.",
    ),
    sd(
        "pins.alive",
        ElemKind::U8,
        "Tells live pins from deleted rows.",
    ),
    sd(
        "pins.inst",
        ElemKind::U32,
        "The instance that owns each pin.",
    ),
    sd(
        "pins.net",
        ElemKind::U32,
        "The net each pin connects to, or 4294967295 for none.",
    ),
    sd(
        "pins.port",
        ElemKind::U32,
        "The port name of each pin, as a name ID.",
    ),
    sd(
        "rows.count",
        ElemKind::U32,
        "The number of sites in each placement row.",
    ),
    sd(
        "rows.orient",
        ElemKind::U8,
        "The orientation of each placement row.",
    ),
    sd(
        "rows.origin",
        ElemKind::I32x2,
        "The origin of the first site of each row.",
    ),
    sd(
        "rows.site",
        ElemKind::U32,
        "The site name of each row, as a name ID.",
    ),
    sd(
        "rows.step",
        ElemKind::I32x2,
        "The distance between sites in each row.",
    ),
];

/// The code of an orientation. An explicit table, so enum order can change safely.
#[must_use]
pub fn orient_code(o: Orient) -> u8 {
    match o {
        Orient::N => 0,
        Orient::S => 1,
        Orient::E => 2,
        Orient::W => 3,
        Orient::FN => 4,
        Orient::FS => 5,
        Orient::FE => 6,
        Orient::FW => 7,
    }
}

/// The orientation with this code, if any.
#[must_use]
pub fn orient_from_code(c: u8) -> Option<Orient> {
    Some(match c {
        0 => Orient::N,
        1 => Orient::S,
        2 => Orient::E,
        3 => Orient::W,
        4 => Orient::FN,
        5 => Orient::FS,
        6 => Orient::FE,
        7 => Orient::FW,
        _ => return None,
    })
}

/// The code of a placement status.
#[must_use]
pub fn status_code(s: PlaceStatus) -> u8 {
    match s {
        PlaceStatus::Unplaced => 0,
        PlaceStatus::Placed => 1,
        PlaceStatus::Fixed => 2,
    }
}

/// The placement status with this code, if any.
#[must_use]
pub fn status_from_code(c: u8) -> Option<PlaceStatus> {
    Some(match c {
        0 => PlaceStatus::Unplaced,
        1 => PlaceStatus::Placed,
        2 => PlaceStatus::Fixed,
        _ => return None,
    })
}

/// A section as the writer sees it: chunks of little-endian bytes made on demand.
pub(crate) struct RawSection<'a> {
    pub name: &'static str,
    pub kind: ElemKind,
    pub rows: u64,
    /// Chunk `i` as little-endian bytes.
    pub chunk: Box<dyn Fn(usize) -> Vec<u8> + 'a>,
}

const CHUNK: usize = CHUNK_ROWS as usize;

/// Little-endian bytes of plain values (the host is little-endian, see `checkpoint`).
fn le<T: Pod>(v: &[T]) -> Vec<u8> {
    bytemuck::cast_slice(v).to_vec()
}

fn mapped<T, U: Pod>(c: &[T], f: impl Fn(&T) -> U) -> Vec<u8> {
    le(&c.iter().map(f).collect::<Vec<U>>())
}

fn col<'a, T: Clone + 'a>(
    name: &'static str,
    kind: ElemKind,
    c: &'a Column<T>,
    enc: impl Fn(&[T]) -> Vec<u8> + 'a,
) -> RawSection<'a> {
    RawSection {
        name,
        kind,
        rows: u64::from(c.len()),
        chunk: Box::new(move |i| {
            if i < c.chunk_count() {
                enc(c.chunk(i))
            } else {
                Vec::new()
            }
        }),
    }
}

fn master(m: MasterRef) -> [u32; 2] {
    match m {
        MasterRef::LibCell(c) => [0, c.raw()],
        MasterRef::Module(m) => [1, m.raw()],
    }
}

/// The sections of a design, in [`SECTIONS`] order.
///
/// `names` is the full name store, which can hold more names than `d.names`.
pub(crate) fn design_sections<'a>(
    d: &'a Design,
    names: &'a Column<Arc<str>>,
) -> Result<Vec<RawSection<'a>>, CheckpointError> {
    use ElemKind::{I32, I32x2, U8, U32, U32x2};
    let id = |c: &[NameId]| mapped(c, |n| n.raw());
    let alive = |c: &[bool]| mapped(c, |b| u8::from(*b));
    let (modules, insts, nets, pins, rows) = (&d.modules, &d.insts, &d.nets, &d.pins, &d.rows);
    let pt = |c: &[Point]| mapped(c, |q| [q.x, q.y]);
    let (offsets, bytes) = name_sections(names)?;
    Ok(vec![
        col("insts.alive", U8, &insts.alive, alive),
        col("insts.master", U32x2, &insts.master, |c| {
            mapped(c, |m| master(*m))
        }),
        col("insts.name", U32, &insts.name, id),
        col("insts.orient", U8, &insts.orient, |c| {
            mapped(c, |o| orient_code(*o))
        }),
        col("insts.parent", U32, &insts.parent, |c| {
            mapped(c, |x| x.raw())
        }),
        col("insts.status", U8, &insts.status, |c| {
            mapped(c, |s| status_code(*s))
        }),
        col("insts.x", I32, &insts.x, le),
        col("insts.y", I32, &insts.y, le),
        col("modules.alive", U8, &modules.alive, alive),
        col("modules.name", U32, &modules.name, id),
        bytes,
        offsets,
        col("nets.alive", U8, &nets.alive, alive),
        col("nets.name", U32, &nets.name, id),
        col("nets.parent", U32, &nets.parent, |c| mapped(c, |x| x.raw())),
        col("pins.alive", U8, &pins.alive, alive),
        col("pins.inst", U32, &pins.inst, |c| mapped(c, |x| x.raw())),
        col("pins.net", U32, &pins.net, |c| {
            mapped(c, |x| x.map_or(u32::MAX, NetId::raw))
        }),
        col("pins.port", U32, &pins.port, id),
        col("rows.count", U32, &rows.count, le),
        col("rows.orient", U8, &rows.orient, |c| {
            mapped(c, |o| orient_code(*o))
        }),
        col("rows.origin", I32x2, &rows.origin, pt),
        col("rows.site", U32, &rows.site, id),
        col("rows.step", I32x2, &rows.step, pt),
    ])
}

/// `names.offsets` and `names.bytes`. One pass finds where each chunk starts, so a chunk
/// is made without scanning the names before it.
fn name_sections(
    names: &Column<Arc<str>>,
) -> Result<(RawSection<'_>, RawSection<'_>), CheckpointError> {
    let too_big = || CheckpointError::Malformed {
        what: "names are too large".into(),
    };
    let len = names.len();
    // Offset value at the first element of each offsets chunk.
    let mut off_starts: Vec<u64> = Vec::new();
    // Name index and byte within it at the start of each bytes chunk.
    let mut byte_starts: Vec<(u32, usize)> = Vec::new();
    let mut total: u64 = 0;
    for k in 0..=len {
        if (k as usize).is_multiple_of(CHUNK) {
            off_starts.push(total);
        }
        if k < len {
            let l = names.get(k).len() as u64;
            let end = total.checked_add(l).ok_or_else(too_big)?;
            while (byte_starts.len() as u64) * (CHUNK as u64) < end {
                let at = (byte_starts.len() as u64) * (CHUNK as u64) - total;
                byte_starts.push((k, usize::try_from(at).map_err(|_| too_big())?));
            }
            total = end;
        }
    }
    let offsets = RawSection {
        name: "names.offsets",
        kind: ElemKind::U64,
        rows: u64::from(len) + 1,
        chunk: Box::new(move |i| {
            let Some(&start) = off_starts.get(i) else {
                return Vec::new();
            };
            let first = i * CHUNK;
            let last = (first + CHUNK).min(len as usize + 1);
            let mut run = start;
            let mut out = Vec::with_capacity((last - first) * 8);
            for k in first..last {
                out.extend_from_slice(&run.to_le_bytes());
                if let Ok(k) = u32::try_from(k)
                    && k < len
                {
                    run += names.get(k).len() as u64;
                }
            }
            out
        }),
    };
    let bytes = RawSection {
        name: "names.bytes",
        kind: ElemKind::U8,
        rows: total,
        chunk: Box::new(move |i| {
            let Some(&(mut k, mut skip)) = byte_starts.get(i) else {
                return Vec::new();
            };
            let mut out = Vec::with_capacity(CHUNK);
            while out.len() < CHUNK && k < len {
                let rest = &names.get(k).as_bytes()[skip..];
                let take = rest.len().min(CHUNK - out.len());
                out.extend_from_slice(&rest[..take]);
                k += 1;
                skip = 0;
            }
            out
        }),
    };
    Ok((offsets, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::Design;
    use crate::tables::{MasterRef, PlaceStatus};
    use sc_core::geom::{Orient, Point};
    use sc_core::id::{ModuleId, NameId, NetId};
    use std::sync::Arc;

    #[test]
    fn sections_table_is_sorted() {
        assert!(SECTIONS.windows(2).all(|w| w[0].name < w[1].name));
        assert_eq!(SECTIONS.len(), 24);
    }

    #[test]
    fn design_sections_match_table() {
        let d = Design::new();
        let secs = design_sections(&d, &d.names).unwrap();
        let got: Vec<_> = secs.iter().map(|s| (s.name, s.kind)).collect();
        let want: Vec<_> = SECTIONS.iter().map(|s| (s.name, s.kind)).collect();
        assert_eq!(got, want);
    }

    #[test]
    fn element_codes_are_pinned() {
        let all = [
            Orient::N,
            Orient::S,
            Orient::E,
            Orient::W,
            Orient::FN,
            Orient::FS,
            Orient::FE,
            Orient::FW,
        ];
        for (i, o) in all.into_iter().enumerate() {
            assert_eq!(usize::from(orient_code(o)), i);
            assert_eq!(orient_from_code(u8::try_from(i).unwrap()), Some(o));
        }
        assert_eq!(orient_from_code(8), None);
        let all = [
            PlaceStatus::Unplaced,
            PlaceStatus::Placed,
            PlaceStatus::Fixed,
        ];
        for (i, s) in all.into_iter().enumerate() {
            assert_eq!(usize::from(status_code(s)), i);
            assert_eq!(status_from_code(u8::try_from(i).unwrap()), Some(s));
        }
        assert_eq!(status_from_code(3), None);
    }

    fn bytes(secs: &[RawSection<'_>], name: &str) -> Vec<Vec<u8>> {
        let s = secs.iter().find(|s| s.name == name).unwrap();
        let n = usize::try_from(s.rows.div_ceil(65_536)).unwrap();
        (0..n).map(|i| (s.chunk)(i)).collect()
    }

    #[test]
    fn element_encodings() {
        let mut d = Design::new();
        d.names.push(Arc::from("a"));
        d.names.push(Arc::from(""));
        d.names.push(Arc::from("\u{e9}x"));
        let top = d.modules.push(NameId::new(0));
        let i = d.insts.push(
            NameId::new(0),
            top,
            MasterRef::LibCell(sc_core::id::LibCellId::new(5)),
        );
        d.insts
            .push(NameId::new(0), top, MasterRef::Module(ModuleId::new(2)));
        d.insts
            .place(i, Point { x: -1, y: 2 }, Orient::FW, PlaceStatus::Fixed);
        d.pins.push(i, NameId::new(1), None);
        d.pins.push(i, NameId::new(1), Some(NetId::new(3)));
        let secs = design_sections(&d, &d.names).unwrap();
        let le = |v: &[u32]| v.iter().flat_map(|x| x.to_le_bytes()).collect::<Vec<u8>>();
        assert_eq!(bytes(&secs, "insts.master"), vec![le(&[0, 5, 1, 2])]);
        assert_eq!(
            bytes(&secs, "insts.x"),
            vec![[(-1i32).to_le_bytes(), 0i32.to_le_bytes()].concat()]
        );
        assert_eq!(bytes(&secs, "insts.orient"), vec![vec![7, 0]]);
        assert_eq!(bytes(&secs, "insts.status"), vec![vec![2, 0]]);
        assert_eq!(bytes(&secs, "insts.alive"), vec![vec![1, 1]]);
        assert_eq!(bytes(&secs, "pins.net"), vec![le(&[u32::MAX, 3])]);
        let offs: Vec<u8> = [0u64, 1, 1, 4]
            .iter()
            .flat_map(|x| x.to_le_bytes())
            .collect();
        assert_eq!(bytes(&secs, "names.offsets"), vec![offs]);
        assert_eq!(bytes(&secs, "names.bytes"), vec![b"a\xc3\xa9x".to_vec()]);
    }

    #[test]
    fn names_chunk_across_boundaries() {
        let mut d = Design::new();
        // Four names of 40 000 bytes and an empty one: 160 000 bytes, three chunks.
        for s in ["a", "", "b", "c", "d"] {
            let len = if s.is_empty() { 0 } else { 40_000 };
            d.names.push(Arc::from(s.repeat(len).as_str()));
        }
        let secs = design_sections(&d, &d.names).unwrap();
        let joined: Vec<u8> = bytes(&secs, "names.bytes").concat();
        let want: Vec<u8> = d.names.iter().flat_map(|n| n.as_bytes().to_vec()).collect();
        assert_eq!(joined, want);
        let chunks = bytes(&secs, "names.bytes");
        let sizes: Vec<usize> = chunks.iter().map(Vec::len).collect();
        assert_eq!(sizes, vec![65_536, 65_536, 28_928]);
    }
}
