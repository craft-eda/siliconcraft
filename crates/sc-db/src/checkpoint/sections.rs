//! The checkpoint sections: one per column, plus the name store.

use std::sync::Arc;

use bytemuck::Pod;
use sc_core::geom::{Orient, Point};
use sc_core::id::{InstId, LibCellId, ModuleId, NameId, NetId};

use super::error::CheckpointError;
use super::format::{CHUNK_ROWS, ElemKind};
use super::reader::Reader;
use crate::column::Column;
use crate::design::Design;
use crate::tables::{InstTable, MasterRef, ModuleTable, NetTable, PinTable, PlaceStatus, RowTable};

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
pub(crate) fn orient_code(o: Orient) -> u8 {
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
pub(crate) fn orient_from_code(c: u8) -> Option<Orient> {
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
pub(crate) fn status_code(s: PlaceStatus) -> u8 {
    match s {
        PlaceStatus::Unplaced => 0,
        PlaceStatus::Placed => 1,
        PlaceStatus::Fixed => 2,
    }
}

/// The placement status with this code, if any.
#[must_use]
pub(crate) fn status_from_code(c: u8) -> Option<PlaceStatus> {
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

fn bad(section: &str, what: &str) -> CheckpointError {
    CheckpointError::Malformed {
        what: format!("section {section} {what}"),
    }
}

/// The manifest must hold exactly the sections of [`SECTIONS`], with their kinds.
fn check_sections(r: &Reader) -> Result<(), CheckpointError> {
    let have = &r.manifest().sections;
    for s in SECTIONS {
        match have.binary_search_by(|h| h.name.as_str().cmp(s.name)) {
            Err(_) => return Err(bad(s.name, "is missing")),
            Ok(i) if have[i].kind != s.kind => return Err(bad(s.name, "has the wrong kind")),
            Ok(_) => {}
        }
    }
    match have
        .iter()
        .find(|h| SECTIONS.iter().all(|s| s.name != h.name))
    {
        Some(extra) => Err(bad(&extra.name, "is not part of the format")),
        None => Ok(()),
    }
}

/// Reads a whole column of `P` elements, converting each one. `None` from `f` means the
/// value is not allowed.
fn load<P: Pod, T: Clone>(
    r: &Reader,
    section: &str,
    f: impl Fn(P) -> Option<T>,
) -> Result<Column<T>, CheckpointError> {
    let n = u32::try_from(r.chunk_count(section)?).map_err(|_| bad(section, "is too long"))?;
    let mut chunks = Vec::new();
    for i in 0..n {
        let raw = r.chunk_as::<P>(section, i)?;
        let mut out = Vec::with_capacity(raw.len());
        for &p in raw {
            out.push(f(p).ok_or_else(|| bad(section, "has a value that is not allowed"))?);
        }
        chunks.push(out);
    }
    Column::from_chunks(chunks).map_err(|_| bad(section, "has chunks of the wrong length"))
}

fn flag(v: u8) -> Option<bool> {
    match v {
        0 => Some(false),
        1 => Some(true),
        _ => None,
    }
}

/// The common length of the named columns, which must all agree.
fn table_len(cols: &[(&str, u32)]) -> Result<u32, CheckpointError> {
    let (first, len) = cols[0];
    for &(name, l) in &cols[1..] {
        if l != len {
            return Err(bad(name, &format!("has {l} rows, {first} has {len}")));
        }
    }
    Ok(len)
}

fn below(v: u32, limit: u32) -> Option<u32> {
    (v < limit).then_some(v)
}

/// Reads `names.offsets` and `names.bytes`.
fn load_names(r: &Reader) -> Result<Column<Arc<str>>, CheckpointError> {
    let count = u32::try_from(r.chunk_count("names.offsets")?)
        .map_err(|_| bad("names.offsets", "is too long"))?;
    let mut offsets: Vec<u64> = Vec::new();
    for i in 0..count {
        offsets.extend_from_slice(r.chunk_as::<u64>("names.offsets", i)?);
    }
    let count = u32::try_from(r.chunk_count("names.bytes")?)
        .map_err(|_| bad("names.bytes", "is too long"))?;
    let mut text: Vec<u8> = Vec::new();
    for i in 0..count {
        text.extend_from_slice(r.chunk("names.bytes", i)?);
    }
    if offsets.first() != Some(&0) {
        return Err(bad("names.offsets", "does not start at 0"));
    }
    if offsets.last() != Some(&(text.len() as u64)) {
        return Err(bad("names.offsets", "does not end at the byte count"));
    }
    if offsets.windows(2).any(|w| w[0] > w[1]) {
        return Err(bad("names.offsets", "decreases"));
    }
    let to_usize = |n: u64| usize::try_from(n).map_err(|_| bad("names.offsets", "is too large"));
    let mut chunks: Vec<Vec<Arc<str>>> = Vec::new();
    for w in offsets.windows(2) {
        if chunks.last().is_none_or(|c| c.len() == CHUNK) {
            chunks.push(Vec::with_capacity(CHUNK.min(offsets.len())));
        }
        let raw = text
            .get(to_usize(w[0])?..to_usize(w[1])?)
            .ok_or_else(|| bad("names.offsets", "points outside names.bytes"))?;
        let s = std::str::from_utf8(raw).map_err(|_| bad("names.bytes", "is not UTF-8"))?;
        if let Some(c) = chunks.last_mut() {
            c.push(Arc::from(s));
        }
    }
    Column::from_chunks(chunks).map_err(|_| bad("names.offsets", "is too long"))
}

/// Each high-water mark must reach the row count of its table.
fn check_high_water(marks: &[(&str, u32, u32)]) -> Result<(), CheckpointError> {
    for &(section, rows, high) in marks {
        if high < rows {
            return Err(CheckpointError::Malformed {
                what: format!("{section} is {high}, below the row count {rows}"),
            });
        }
    }
    Ok(())
}

/// Builds the design from a checkpoint, checking every value and every reference.
///
/// `generation` is 0. The derived pin-list columns are rebuilt.
pub(crate) fn to_design(r: &Reader) -> Result<Design, CheckpointError> {
    check_sections(r)?;
    let names = load_names(r)?;
    let nn = names.len();
    let id = |section: &str| load(r, section, |v: u32| below(v, nn).map(NameId::new));
    let alive = |section: &str| load(r, section, flag);
    let hwm = r.manifest().hwm;

    let modules = ModuleTable {
        name: id("modules.name")?,
        alive: alive("modules.alive")?,
    };
    let ml = table_len(&[
        ("modules.name", modules.name.len()),
        ("modules.alive", modules.alive.len()),
    ])?;
    let module = |section: &str| load(r, section, |v: u32| below(v, ml).map(ModuleId::new));

    let insts = InstTable {
        name: id("insts.name")?,
        parent: module("insts.parent")?,
        master: load(r, "insts.master", |v: [u32; 2]| match v {
            [0, c] => Some(MasterRef::LibCell(LibCellId::new(c))),
            [1, m] => below(m, ml).map(|m| MasterRef::Module(ModuleId::new(m))),
            _ => None,
        })?,
        alive: alive("insts.alive")?,
        x: load(r, "insts.x", Some::<i32>)?,
        y: load(r, "insts.y", Some::<i32>)?,
        orient: load(r, "insts.orient", orient_from_code)?,
        status: load(r, "insts.status", status_from_code)?,
        last_pin: Column::new(),
    };
    let il = table_len(&[
        ("insts.name", insts.name.len()),
        ("insts.parent", insts.parent.len()),
        ("insts.master", insts.master.len()),
        ("insts.alive", insts.alive.len()),
        ("insts.x", insts.x.len()),
        ("insts.y", insts.y.len()),
        ("insts.orient", insts.orient.len()),
        ("insts.status", insts.status.len()),
    ])?;

    let nets = NetTable {
        name: id("nets.name")?,
        parent: module("nets.parent")?,
        alive: alive("nets.alive")?,
    };
    let nl = table_len(&[
        ("nets.name", nets.name.len()),
        ("nets.parent", nets.parent.len()),
        ("nets.alive", nets.alive.len()),
    ])?;

    let pins = PinTable {
        inst: load(r, "pins.inst", |v: u32| below(v, il).map(InstId::new))?,
        port: id("pins.port")?,
        net: load(r, "pins.net", |v: u32| match v {
            u32::MAX => Some(None),
            v => below(v, nl).map(|n| Some(NetId::new(n))),
        })?,
        alive: alive("pins.alive")?,
        prev_in_inst: Column::new(),
    };
    let pl = table_len(&[
        ("pins.inst", pins.inst.len()),
        ("pins.port", pins.port.len()),
        ("pins.net", pins.net.len()),
        ("pins.alive", pins.alive.len()),
    ])?;

    let point = |v: [i32; 2]| Some(Point { x: v[0], y: v[1] });
    let rows = RowTable {
        site: id("rows.site")?,
        origin: load(r, "rows.origin", point)?,
        orient: load(r, "rows.orient", orient_from_code)?,
        count: load(r, "rows.count", Some::<u32>)?,
        step: load(r, "rows.step", point)?,
    };
    table_len(&[
        ("rows.site", rows.site.len()),
        ("rows.origin", rows.origin.len()),
        ("rows.orient", rows.orient.len()),
        ("rows.count", rows.count.len()),
        ("rows.step", rows.step.len()),
    ])?;

    check_high_water(&[
        ("hwm.modules", ml, hwm.modules),
        ("hwm.insts", il, hwm.insts),
        ("hwm.nets", nl, hwm.nets),
        ("hwm.pins", pl, hwm.pins),
    ])?;
    let mut design = Design {
        generation: 0,
        names,
        modules,
        insts,
        nets,
        pins,
        rows,
    };
    design.rebuild_pin_links();
    Ok(design)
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
