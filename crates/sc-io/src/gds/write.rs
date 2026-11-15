//! The stream of a placed and routed design: a prefix (header, the copied cell structures and
//! the via structures), the top structure in chunks and a suffix.
//!
//! The top structure is a sequence of rows: the die outline (one row when the layer map has an
//! outline layer), the instances, the route segments, the via instances and the I/O pins, each
//! in table order. A chunk is a fixed range of [`CHUNK_ROWS`] rows of that sequence, so the
//! cut depends on the design only and every chunk is encoded by itself ([`Stream::encode`] reads
//! the design and the tables of the plan, nothing else). Joined in order, the chunks are the
//! same bytes at any thread count.
//!
//! Memory: a row writes at most two elements (a pin shape and its label), each at most
//! `64 + MAX_NAME` bytes, so a chunk is at most `CHUNK_ROWS * 2 * (64 + MAX_NAME)` bytes (about
//! 4.7 MiB, far less for wires, which are 64 bytes a row). A caller that holds `k` chunks at a
//! time holds `k` times that. The prefix is the copied cell structures, bounded by the cell
//! stream files.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Orient, Point, Rect, oriented2, turn_rect};
use sc_core::id::{IoPinId, LibCellId, NetId, SegId};
use sc_db::library::MasterFrame;
use sc_db::library::ViaParams;
use sc_db::{Design, LibSet, MasterRef, PlaceStatus, RouteKind, SegForm, ViaRef, seg_rect};

use super::cells::CellLib;
use super::layermap::{LayerMap, LayerType, MAX_LAYER, Purpose};
use super::rec::{self, MAX_NAME, ty};
use crate::codes::{GDS0004, GDS0007, GDS0008, GDS0009, GDS0010, GDS0012, GDS0013};

/// The rows of one chunk of the top structure.
pub const CHUNK_ROWS: u64 = 4096;

/// What a chunk wrote, for the report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChunkStats {
    /// Cell instances.
    pub insts: u64,
    /// Wire and rectangle shapes of the routing.
    pub wires: u64,
    /// Via instances.
    pub vias: u64,
    /// I/O pin shapes.
    pub pins: u64,
    /// I/O pins with no layer, no shape or no placement, which are not written.
    pub skipped_pins: u64,
}

impl ChunkStats {
    /// Adds the counts of `o`.
    pub fn add(&mut self, o: &ChunkStats) {
        self.insts += o.insts;
        self.wires += o.wires;
        self.vias += o.vias;
        self.pins += o.pins;
        self.skipped_pins += o.skipped_pins;
    }
}

/// Where the structure of a cell goes: the origin of the structure and its stream
/// transformation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Placed {
    /// The origin of the structure.
    pub at: (i32, i32),
    /// The reflection about the x axis, applied before the rotation.
    pub reflect: bool,
    /// The counter-clockwise angle in degrees.
    pub angle: u16,
}

/// Where the structure of a master of `size` and `frame` goes when the instance is placed at
/// `at` in orientation `o` (the point of the DEF `PLACED` statement). `None` when it leaves 32
/// bits.
///
/// The offset of `FOREIGN` is that of the macro origin (its lower left corner when the macro is
/// north) from the foreign origin (LEF/DEF 6.0 p23, Foreign Statements), and the macro is
/// shifted by its `ORIGIN` before it is aligned with the placement point (p23, ORIGIN), so
/// after the shift the lower left corner is the placement point and `ORIGIN` does not move the
/// structure. The structure origin is the point `-offset` of the master, taken through the
/// orientation like the other points of the master (`oriented2`, which moves the box of the
/// oriented master to the placement point). The orientation of the foreign cell is applied
/// before the orientation of the instance.
#[must_use]
pub fn structure_place(
    o: Orient,
    size: [i32; 2],
    frame: &MasterFrame,
    at: (i32, i32),
) -> Option<Placed> {
    let (offset, fo) = match &frame.foreign {
        Some(f) => (f.offset, f.orient),
        None => (Point::default(), Orient::N),
    };
    // The structure origin is the point `-offset` of the master: the offset is that of the
    // macro origin from the foreign origin, and the macro origin is the point that the DEF
    // placement point names (the shifted macro, whose lower left corner is (0, 0) when it is
    // north), so `ORIGIN` does not enter.
    let s0 = [
        i32::try_from(-i64::from(offset.x)).ok()?,
        i32::try_from(-i64::from(offset.y)).ok()?,
    ];
    let off = oriented2([s0[0].checked_mul(2)?, s0[1].checked_mul(2)?], size, o);
    let (ro, ao) = strans(o);
    let (rf, af) = strans(fo);
    // Reflecting about the x axis turns a rotation around: Rot(a) Refl = Refl Rot(-a).
    let angle = (ao + if ro { (360 - af) % 360 } else { af }) % 360;
    Some(Placed {
        at: (
            i32::try_from(i64::from(at.0) + off[0] / 2).ok()?,
            i32::try_from(i64::from(at.1) + off[1] / 2).ok()?,
        ),
        reflect: ro != rf,
        angle,
    })
}

/// The reflection and the angle of an orientation as a stream transformation (the reflection
/// about the x axis comes first, then the counter-clockwise rotation).
#[must_use]
pub fn strans(o: Orient) -> (bool, u16) {
    match o {
        Orient::N => (false, 0),
        Orient::W => (false, 90),
        Orient::S => (false, 180),
        Orient::E => (false, 270),
        Orient::FS => (true, 0),
        Orient::FW => (true, 90),
        Orient::FN => (true, 180),
        Orient::FE => (true, 270),
    }
}

fn put_sref(out: &mut Vec<u8>, name: &str, reflect: bool, angle: u16, at: (i32, i32)) {
    rec::put_none(out, ty::SREF);
    rec::put_str(out, ty::SNAME, name);
    if reflect || angle != 0 {
        rec::put_bits(out, ty::STRANS, if reflect { 0x8000 } else { 0 });
        if angle != 0 {
            rec::put_real(out, ty::ANGLE, f64::from(angle));
        }
    }
    rec::put_xy(out, &[at]);
    rec::put_none(out, ty::ENDEL);
}

fn put_boundary(out: &mut Vec<u8>, lt: LayerType, r: &Rect) {
    rec::put_none(out, ty::BOUNDARY);
    rec::put_i16(out, ty::LAYER, i16_of(lt.0));
    rec::put_i16(out, ty::DATATYPE, i16_of(lt.1));
    let (x0, y0, x1, y1) = (r.lo.x, r.lo.y, r.hi.x, r.hi.y);
    rec::put_xy(out, &[(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)]);
    rec::put_none(out, ty::ENDEL);
}

fn put_text(out: &mut Vec<u8>, lt: LayerType, at: (i32, i32), s: &str) {
    rec::put_none(out, ty::TEXT);
    rec::put_i16(out, ty::LAYER, i16_of(lt.0));
    rec::put_i16(out, ty::TEXTTYPE, i16_of(lt.1));
    rec::put_xy(out, &[at]);
    rec::put_str(out, ty::STRING, s);
    rec::put_none(out, ty::ENDEL);
}

/// A layer or datatype as the signed two-byte value the stream stores. The layer map reader
/// refuses a number above 32767 (`GDS0001`), so the conversion holds.
fn i16_of(v: u16) -> i16 {
    debug_assert!(v <= MAX_LAYER);
    i16::try_from(v).unwrap_or(i16::MAX)
}

/// True for a name a stream holds: 1 to [`MAX_NAME`] bytes of printable ASCII.
fn name_ok(s: &str) -> bool {
    !s.is_empty() && s.len() <= MAX_NAME && s.bytes().all(|b| (0x20..0x7f).contains(&b))
}

fn bad_name(what: &str, s: &str) -> Diagnostic {
    let shown: String = s.chars().take(40).collect();
    Diagnostic::new(
        GDS0013,
        format!(
            "the {what} name `{shown}` is empty, longer than {MAX_NAME} bytes or not printable ASCII"
        ),
    )
}

/// A via structure of the output, or the reason it cannot be written.
#[derive(Debug)]
struct ViaInfo {
    name: String,
    state: Result<(), Diagnostic>,
    shapes: Vec<(usize, Rect)>,
}

/// The master cells that the instances of rows `rows` use, sorted and without repeats. The pass
/// that finds the masters to copy runs this on each chunk of instance rows and merges the lists.
#[must_use]
pub fn used_masters(d: &Design, rows: std::ops::Range<u32>) -> Vec<u32> {
    let mut v: Vec<u32> = rows
        .filter(|&i| *d.insts.alive.get(i))
        .filter_map(|i| match *d.insts.master.get(i) {
            MasterRef::LibCell(c) => Some(c.raw()),
            MasterRef::Module(_) => None,
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// A via definition that some via instance uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ViaUse {
    /// A definition of the design (`VIAS`), else one of the library.
    pub design: bool,
    /// The index in its list.
    pub index: u32,
    /// Used by special wiring.
    pub special: bool,
}

/// The via definitions that the via instances of rows `rows` use, sorted and without repeats.
/// Like [`used_masters`], the pass runs on each chunk of rows and the lists are merged.
#[must_use]
pub fn used_vias(d: &Design, rows: std::ops::Range<u32>) -> Vec<ViaUse> {
    let mut v: Vec<ViaUse> = rows
        .filter(|&i| *d.vias.alive.get(i))
        .map(|i| {
            let (via, kind) = (*d.vias.via.get(i), *d.vias.kind.get(i));
            let (design, index) = match via {
                ViaRef::Lib(k) => (false, k),
                ViaRef::Design(id) => (true, id.raw()),
            };
            ViaUse {
                design,
                index,
                special: kind == RouteKind::Special,
            }
        })
        .collect();
    v.sort_unstable();
    v.dedup();
    v
}

/// The plan of one stream: everything a chunk needs.
#[derive(Debug)]
pub struct Stream<'a> {
    d: &'a Design,
    libs: &'a LibSet,
    top: String,
    prefix: Vec<u8>,
    layer_maps: [Vec<Result<LayerType, Diagnostic>>; 7],
    outline: Option<LayerType>,
    lib_vias: Vec<ViaInfo>,
    design_vias: Vec<ViaInfo>,
    /// The via structures of special wiring, by the index of `lib_vias` and `design_vias`, for
    /// the definitions whose layers differ for special wiring.
    lib_special: Vec<Option<ViaInfo>>,
    design_special: Vec<Option<ViaInfo>>,
    /// The nets (rows) of the supply nets: their I/O pins have the special pin suffix.
    supply: BTreeSet<u32>,
    chunk_rows: u64,
    layout: Layout,
}

/// The row ranges of the top structure.
#[derive(Clone, Copy, Debug)]
struct Layout {
    die: u64,
    insts: u64,
    segs: u64,
    vias: u64,
    pins: u64,
}

impl Layout {
    fn total(&self) -> u64 {
        self.die + self.insts + self.segs + self.vias + self.pins
    }
}

fn units_record(dbu_per_um: u32, out: &mut Vec<u8>) {
    let mut u = Vec::with_capacity(16);
    u.extend_from_slice(&rec::real8(1.0 / f64::from(dbu_per_um)));
    u.extend_from_slice(&rec::real8(1e-6 / f64::from(dbu_per_um)));
    rec::put(out, ty::UNITS, rec::dt::REAL8, &u);
}

fn put_begin(out: &mut Vec<u8>, ty_: u8) {
    rec::put(out, ty_, rec::dt::I16, &[0; 24]);
}

impl<'a> Stream<'a> {
    /// Plans the stream of the design `d` with the structure `top`.
    ///
    /// `used` are the masters of the instances ([`used_masters`], merged) and `used_vias` the via
    /// definitions of the via instances ([`used_vias`]). The prefix copies the structures of
    /// the masters and what those place from `cells`, then writes one structure per via
    /// definition in use.
    ///
    /// The notes are none today.
    ///
    /// # Errors
    ///
    /// `GDS0008` for a design with no library set or no top module or with a module besides the
    /// top, `GDS0007` for another database unit than the design's, `GDS0005` for each master with
    /// no structure, `GDS0010` for a structure name written twice, `GDS0013` for a name a stream
    /// cannot hold.
    pub fn new(
        d: &'a Design,
        map: &LayerMap,
        cells: &CellLib,
        used: &[u32],
        used_vias: &[ViaUse],
        top: &str,
        supply_nets: &[NetId],
    ) -> Result<Stream<'a>, Vec<Diagnostic>> {
        Self::new_with(
            d,
            map,
            cells,
            (used, used_vias),
            top,
            supply_nets,
            CHUNK_ROWS,
        )
    }

    /// [`Stream::new`] with `chunk_rows` rows in a chunk (at least 1). The chunk size changes
    /// the cut and nothing else: the chunks joined in order are the same bytes whatever it is.
    ///
    /// # Errors
    ///
    /// As [`Stream::new`].
    #[allow(clippy::too_many_lines, reason = "one plan, step by step")]
    pub fn new_with(
        d: &'a Design,
        map: &LayerMap,
        cells: &CellLib,
        (used, used_vias): (&[u32], &[ViaUse]),
        top: &str,
        supply_nets: &[NetId],
        chunk_rows: u64,
    ) -> Result<Stream<'a>, Vec<Diagnostic>> {
        let (libs, dbu_per_um) = check_inputs(d, map, cells, top)?;
        // The cell structures: the `FOREIGN` name of a master when it has one.
        let masters: Vec<&str> = used
            .iter()
            .map(|&c| structure_name(libs.master(LibCellId::new(c))))
            .collect();
        let order = cells.closure(&masters)?;
        let mut prefix = Vec::new();
        rec::put_i16(&mut prefix, ty::HEADER, rec::VERSION);
        put_begin(&mut prefix, ty::BGNLIB);
        rec::put_str(&mut prefix, ty::LIBNAME, top);
        units_record(dbu_per_um, &mut prefix);
        for &h in &order {
            cells.copy_to(h, &mut prefix);
        }

        // The via structures.
        let layer_maps = Purpose::ALL.map(|p| {
            libs.layers()
                .iter()
                .map(|l| map.lookup(&l.name, p))
                .collect::<Vec<_>>()
        });
        let via_map = &layer_maps[Purpose::Via as usize];
        let special_map = &layer_maps[Purpose::SpecialVia as usize];
        let lib_vias: Vec<ViaInfo> = libs
            .vias()
            .iter()
            .map(|v| {
                let shapes = v.shapes.iter().map(|s| (s.layer.index(), s.rect)).collect();
                via_info(&v.name, shapes, via_map)
            })
            .collect();
        let design_vias: Vec<ViaInfo> = (0..d.via_defs.len())
            .map(|i| design_via(d, i, via_map))
            .collect();
        let lib_special = special_variants(&lib_vias, via_map, special_map);
        let design_special = special_variants(&design_vias, via_map, special_map);
        let names: BTreeSet<&str> = order.iter().map(|&h| cells.name_of(h)).collect();
        // The via structures the routing uses: a definition is written when an instance uses
        // it, in the plain form, or in the special form when its layers differ for special
        // wiring.
        let in_use: BTreeSet<ViaUse> = used_vias.iter().copied().collect();
        let mut emit: Vec<(&ViaInfo, bool)> = Vec::new();
        for (design, plain, special) in [
            (false, &lib_vias, &lib_special),
            (true, &design_vias, &design_special),
        ] {
            for (k, (info, sp)) in plain.iter().zip(special).enumerate() {
                let at = |special| ViaUse {
                    design,
                    index: u32::try_from(k).unwrap_or(u32::MAX),
                    special,
                };
                if in_use.contains(&at(false)) || (sp.is_none() && in_use.contains(&at(true))) {
                    emit.push((info, false));
                }
                if let (Some(v), true) = (sp, in_use.contains(&at(true))) {
                    emit.push((v, true));
                }
            }
        }
        let all: Vec<&ViaInfo> = emit.iter().map(|(v, _)| *v).collect();
        let errs = check_names(&names, top, &all);
        if !errs.is_empty() {
            return Err(errs);
        }
        for (v, is_special) in emit.iter().filter(|(v, _)| v.state.is_ok()) {
            let map = if *is_special { special_map } else { via_map };
            put_begin(&mut prefix, ty::BGNSTR);
            rec::put_str(&mut prefix, ty::STRNAME, &v.name);
            for (l, r) in &v.shapes {
                // The layer is mapped: `via_info` checked it.
                if let Some(Ok(lt)) = map.get(*l) {
                    put_boundary(&mut prefix, *lt, r);
                }
            }
            rec::put_none(&mut prefix, ty::ENDSTR);
        }
        put_begin(&mut prefix, ty::BGNSTR);
        rec::put_str(&mut prefix, ty::STRNAME, top);

        let layout = Layout {
            die: u64::from(map.outline().is_some() && d.die.is_some()),
            insts: u64::from(d.insts.len()),
            segs: u64::from(d.segs.len()),
            vias: u64::from(d.vias.len()),
            pins: u64::from(d.io_pins.len()),
        };
        Ok(Stream {
            d,
            libs,
            top: top.to_owned(),
            prefix,
            layer_maps,
            outline: map.outline(),
            lib_vias,
            design_vias,
            lib_special,
            design_special,
            supply: supply_nets.iter().map(|n| n.raw()).collect(),
            chunk_rows: chunk_rows.max(1),
            layout,
        })
    }

    /// The bytes before the top structure's elements: header, cell and via structures, and the
    /// start of the top structure.
    #[must_use]
    pub fn prefix(&self) -> &[u8] {
        &self.prefix
    }

    /// The bytes after the elements: the end of the top structure and of the library.
    #[must_use]
    pub fn suffix(&self) -> Vec<u8> {
        let mut s = Vec::new();
        rec::put_none(&mut s, ty::ENDSTR);
        rec::put_none(&mut s, ty::ENDLIB);
        s
    }

    /// The name of the top structure.
    #[must_use]
    pub fn top(&self) -> &str {
        &self.top
    }

    /// The number of chunks.
    #[must_use]
    pub fn chunks(&self) -> usize {
        usize::try_from(self.layout.total().div_ceil(self.chunk_rows)).unwrap_or(usize::MAX)
    }

    fn layer(&self, p: Purpose, layer: u32, what: &str) -> Result<LayerType, Diagnostic> {
        match self.layer_maps[p as usize].get(layer as usize) {
            Some(r) => r.clone(),
            None => Err(Diagnostic::new(
                GDS0004,
                format!("{what} is on layer {layer}, which the library set lacks"),
            )),
        }
    }

    /// Encodes chunk `c` into `out` (appending).
    ///
    /// # Errors
    ///
    /// The first problem of the chunk in row order: `GDS0004` (a layer and purpose the map does
    /// not name), `GDS0008` (an instance of a module, outside the top module or not placed),
    /// `GDS0009` (a coordinate that leaves 32 bits), `GDS0012` (a via without rectangles),
    /// `GDS0013` (a port name a stream cannot hold).
    pub fn encode(&self, c: usize, out: &mut Vec<u8>) -> Result<ChunkStats, Diagnostic> {
        let l = &self.layout;
        let lo = c as u64 * self.chunk_rows;
        let hi = (lo + self.chunk_rows).min(l.total());
        let mut stats = ChunkStats::default();
        let mut base = 0u64;
        let spans = [l.die, l.insts, l.segs, l.vias, l.pins];
        for (kind, &n) in spans.iter().enumerate() {
            let (a, b) = (lo.max(base), hi.min(base + n));
            if a < b {
                #[allow(clippy::cast_possible_truncation, reason = "rows are u32")]
                let rows = (a - base) as u32..(b - base) as u32;
                match kind {
                    0 => self.die(out),
                    1 => self.insts(rows, out, &mut stats)?,
                    2 => self.segs(rows, out, &mut stats)?,
                    3 => self.vias(rows, out, &mut stats)?,
                    _ => self.pins(rows, out, &mut stats)?,
                }
            }
            base += n;
        }
        Ok(stats)
    }

    fn die(&self, out: &mut Vec<u8>) {
        if let (Some(lt), Some(die)) = (self.outline, self.d.die) {
            put_boundary(out, lt, &die);
        }
    }

    fn insts(
        &self,
        rows: std::ops::Range<u32>,
        out: &mut Vec<u8>,
        stats: &mut ChunkStats,
    ) -> Result<(), Diagnostic> {
        let d = self.d;
        let top = d.top;
        for i in rows.filter(|&i| *d.insts.alive.get(i)) {
            let name = || sc_core::names::NameLookup::name(d, *d.insts.name.get(i)).to_owned();
            let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
                return Err(Diagnostic::new(
                    GDS0008,
                    format!("instance `{}` is an instance of a module", name()),
                ));
            };
            if Some(*d.insts.parent.get(i)) != top {
                return Err(Diagnostic::new(
                    GDS0008,
                    format!("instance `{}` is not in the top module", name()),
                ));
            }
            if *d.insts.status.get(i) == PlaceStatus::Unplaced {
                return Err(Diagnostic::new(
                    GDS0008,
                    format!("instance `{}` is not placed", name()),
                ));
            }
            let master = self.libs.master(cell);
            let orient = *d.insts.orient.get(i);
            let at = structure_place(
                orient,
                [master.size.x, master.size.y],
                &master.frame,
                (*d.insts.x.get(i), *d.insts.y.get(i)),
            );
            let Some(p) = at else {
                return Err(Diagnostic::new(
                    GDS0009,
                    format!("the origin of instance `{}` leaves 32 bits", name()),
                ));
            };
            put_sref(out, structure_name(master), p.reflect, p.angle, p.at);
            stats.insts += 1;
        }
        Ok(())
    }

    fn segs(
        &self,
        rows: std::ops::Range<u32>,
        out: &mut Vec<u8>,
        stats: &mut ChunkStats,
    ) -> Result<(), Diagnostic> {
        let d = self.d;
        for i in rows.filter(|&i| *d.segs.alive.get(i)) {
            let mut s = d.segs.row(SegId::new(i));
            if s.form == SegForm::Virtual {
                continue;
            }
            if s.form == SegForm::Path {
                // The DEF default of an extension: half the width for regular wiring, none for
                // special wiring.
                let half = if s.kind == RouteKind::Regular {
                    s.width / 2
                } else {
                    0
                };
                s.ext_a = Some(s.ext_a.unwrap_or(half));
                s.ext_b = Some(s.ext_b.unwrap_or(half));
            }
            let purpose = if s.kind == RouteKind::Special {
                Purpose::SpecialWire
            } else {
                Purpose::Wire
            };
            let lt = self.layer(purpose, s.layer.raw(), "a route segment")?;
            let Some(r) = seg_rect(&s) else {
                return Err(Diagnostic::new(
                    GDS0009,
                    format!("route segment {i} leaves 32 bits with its extensions"),
                ));
            };
            if r.lo.x >= r.hi.x || r.lo.y >= r.hi.y {
                return Err(Diagnostic::new(
                    GDS0009,
                    format!("route segment {i} has no area"),
                ));
            }
            put_boundary(out, lt, &r);
            stats.wires += 1;
        }
        Ok(())
    }

    fn vias(
        &self,
        rows: std::ops::Range<u32>,
        out: &mut Vec<u8>,
        stats: &mut ChunkStats,
    ) -> Result<(), Diagnostic> {
        let d = self.d;
        for i in rows.filter(|&i| *d.vias.alive.get(i)) {
            let v = d.vias.row(sc_core::id::ViaId::new(i));
            let (plain, special) = match v.via {
                ViaRef::Lib(k) => (
                    self.lib_vias.get(k as usize),
                    self.lib_special.get(k as usize),
                ),
                ViaRef::Design(id) => (
                    self.design_vias.get(id.index()),
                    self.design_special.get(id.index()),
                ),
            };
            // Special wiring uses the structure of the special via layers when they differ.
            let info = match (v.kind == RouteKind::Special, special) {
                (true, Some(Some(s))) => Some(s),
                _ => plain,
            };
            let Some(info) = info else {
                return Err(Diagnostic::new(
                    GDS0012,
                    format!("via {i} uses a via definition that does not exist"),
                ));
            };
            if let Err(e) = &info.state {
                return Err(e.clone());
            }
            let (reflect, angle) = strans(v.orient);
            put_sref(out, &info.name, reflect, angle, (v.at.x, v.at.y));
            stats.vias += 1;
        }
        Ok(())
    }

    fn pins(
        &self,
        rows: std::ops::Range<u32>,
        out: &mut Vec<u8>,
        stats: &mut ChunkStats,
    ) -> Result<(), Diagnostic> {
        let d = self.d;
        let t = &d.io_pins;
        for i in rows.filter(|&i| *t.alive.get(i)) {
            let id = IoPinId::new(i);
            let Some(layer) = t.layer_of(id) else {
                stats.skipped_pins += 1;
                continue;
            };
            if *t.status.get(i) == PlaceStatus::Unplaced {
                stats.skipped_pins += 1;
                continue;
            }
            let shape = *t.shape.get(i);
            let Some(r) = turn_rect(shape, *t.orient.get(i), *t.at.get(i)) else {
                return Err(Diagnostic::new(
                    GDS0009,
                    format!("I/O pin {i} leaves 32 bits"),
                ));
            };
            let on_supply = d
                .ports
                .net_of(*t.port.get(i))
                .is_some_and(|n| self.supply.contains(&n.raw()));
            let kind = if on_supply {
                Purpose::SpecialPin
            } else {
                Purpose::Pin
            };
            let pin = self.layer(kind, layer.raw(), "an I/O pin")?;
            let label = self.layer(Purpose::Label, layer.raw(), "an I/O pin label")?;
            let (name, _) = d.port_names(t.port.get(i).raw());
            if !name_ok(&name) {
                return Err(bad_name("port", &name));
            }
            put_boundary(out, pin, &r);
            let mid = (
                i32::try_from(i64::midpoint(i64::from(r.lo.x), i64::from(r.hi.x)))
                    .unwrap_or(r.lo.x),
                i32::try_from(i64::midpoint(i64::from(r.lo.y), i64::from(r.hi.y)))
                    .unwrap_or(r.lo.y),
            );
            put_text(out, label, mid, &name);
            stats.pins += 1;
        }
        Ok(())
    }
}

/// The structure name of a master: its `FOREIGN` name, else its own.
fn structure_name(m: &sc_db::library::Master) -> &str {
    m.frame
        .foreign
        .as_ref()
        .map_or(m.name.as_str(), |f| f.name.as_str())
}

/// The structures of the special via layers: one for each definition whose layers for special
/// wiring differ from those of the plain wiring, named after it with `_SPECIAL`.
fn special_variants(
    plain: &[ViaInfo],
    via_map: &[Result<LayerType, Diagnostic>],
    special_map: &[Result<LayerType, Diagnostic>],
) -> Vec<Option<ViaInfo>> {
    plain
        .iter()
        .map(|v| {
            let differs = v.state.is_ok()
                && v.shapes
                    .iter()
                    .any(|(l, _)| match (via_map.get(*l), special_map.get(*l)) {
                        (Some(Ok(a)), Some(Ok(b))) => a != b,
                        _ => true,
                    });
            differs.then(|| {
                via_info(
                    &format!("{}_SPECIAL", v.name),
                    v.shapes.clone(),
                    special_map,
                )
            })
        })
        .collect()
}

fn no_rects(name: &str) -> Diagnostic {
    Diagnostic::new(
        GDS0012,
        format!("the via `{name}` has no exact rectangles (a cut pattern or an odd cut array)"),
    )
}

/// The checks of the design and the units before anything is planned.
fn check_inputs<'a>(
    d: &'a Design,
    map: &LayerMap,
    cells: &CellLib,
    top: &str,
) -> Result<(&'a LibSet, u32), Vec<Diagnostic>> {
    let fail = |m: String| Err(vec![Diagnostic::new(GDS0008, m)]);
    let Some(libs) = d.libs.as_deref() else {
        return fail("the design has no library set".to_owned());
    };
    let Some(top_module) = d.top else {
        return fail("the design has no top module".to_owned());
    };
    let dbu_per_um = libs.dbu_per_micron();
    if dbu_per_um == 0 {
        return fail("the library set has no database unit".to_owned());
    }
    let mut errs = Vec::new();
    if let Some(i) =
        (0..d.modules.len()).find(|&i| *d.modules.alive.get(i) && i != top_module.raw())
    {
        errs.push(Diagnostic::new(
            GDS0008,
            format!(
                "the design has the module `{}` besides the top module; flatten it first",
                sc_core::names::NameLookup::name(d, *d.modules.name.get(i))
            ),
        ));
    }
    let want = 1.0 / f64::from(dbu_per_um);
    if (map.dbu_um() - want).abs() > want * 1e-6 {
        errs.push(Diagnostic::new(
            GDS0007,
            format!(
                "the layer map has a database unit of {} um, the design has {dbu_per_um} units per micron",
                map.dbu_um()
            ),
        ));
    }
    errs.extend(cells.check_units(dbu_per_um));
    if !name_ok(top) {
        errs.push(bad_name("top structure", top));
    }
    if errs.is_empty() {
        Ok((libs, dbu_per_um))
    } else {
        Err(errs)
    }
}

/// The structure state of a via of the given shapes.
fn via_info(
    name: &str,
    shapes: Vec<(usize, Rect)>,
    map: &[Result<LayerType, Diagnostic>],
) -> ViaInfo {
    let check = |(l, r): &(usize, Rect)| {
        if r.lo.x >= r.hi.x || r.lo.y >= r.hi.y {
            return Err(Diagnostic::new(
                GDS0012,
                format!("the via `{name}` has a rectangle with no area"),
            ));
        }
        match map.get(*l) {
            Some(Ok(_)) => Ok(()),
            Some(Err(e)) => Err(Diagnostic::new(
                GDS0012,
                format!("the via `{name}` cannot be written: {}", e.message),
            )),
            None => Err(Diagnostic::new(
                GDS0012,
                format!("the via `{name}` is on layer {l}, which the library set lacks"),
            )),
        }
    };
    let state = if shapes.is_empty() {
        Err(no_rects(name))
    } else {
        shapes.iter().try_for_each(check)
    };
    ViaInfo {
        name: name.to_owned(),
        state,
        shapes,
    }
}

/// The via definition `i` of the design.
fn design_via(d: &Design, i: u32, map: &[Result<LayerType, Diagnostic>]) -> ViaInfo {
    let t = &d.via_defs;
    let name = sc_core::names::NameLookup::name(d, *t.name.get(i)).to_owned();
    if !*t.alive.get(i) {
        return ViaInfo {
            name,
            state: Err(Diagnostic::new(
                GDS0012,
                "the via definition is not live".to_owned(),
            )),
            shapes: Vec::new(),
        };
    }
    let shapes = if *t.generated.get(i) {
        let p = *t.params.get(i);
        let params = ViaParams {
            rule: String::new(),
            cut_size: p.cut_size,
            cut_spacing: p.cut_spacing,
            enc_bottom: p.enc_bottom,
            enc_top: p.enc_top,
            rows: p.rows,
            cols: p.cols,
            origin: p.origin,
            offset_bottom: p.offset_bottom,
            offset_top: p.offset_top,
            pattern: p.pattern.map(|_| String::new()),
        };
        params
            .shapes(*t.bottom.get(i), *t.cut.get(i), *t.top.get(i))
            .map(|s| s.iter().map(|s| (s.layer.index(), s.rect)).collect())
    } else {
        Some(
            t.rects
                .get(i)
                .iter()
                .map(|&(l, r)| (l.index(), r))
                .collect(),
        )
    };
    match shapes {
        Some(s) => via_info(&name, s, map),
        None => ViaInfo {
            state: Err(no_rects(&name)),
            name,
            shapes: Vec::new(),
        },
    }
}

/// `GDS0013` and `GDS0010` for the names of the structures that are written.
fn check_names(cells: &BTreeSet<&str>, top: &str, vias: &[&ViaInfo]) -> Vec<Diagnostic> {
    let mut errs = Vec::new();
    let mut via_names: BTreeSet<&str> = BTreeSet::new();
    for v in vias.iter().filter(|v| v.state.is_ok()) {
        if !name_ok(&v.name) {
            errs.push(bad_name("via", &v.name));
        } else if cells.contains(v.name.as_str()) || v.name == top || !via_names.insert(&v.name) {
            errs.push(Diagnostic::new(
                GDS0010,
                format!("the via `{}` has the name of another structure", v.name),
            ));
        }
    }
    if cells.contains(top) {
        errs.push(Diagnostic::new(
            GDS0010,
            format!("the top structure `{top}` has the name of a cell structure"),
        ));
    }
    errs
}

/// Which structure names the output holds, in order (for tests and reports).
#[must_use]
pub fn structure_names(prefix: &[u8]) -> Vec<String> {
    let mut v = Vec::new();
    let mut off = 0;
    while off + 4 <= prefix.len() {
        let len = usize::from(u16::from_be_bytes([prefix[off], prefix[off + 1]]));
        if len < 4 || off + len > prefix.len() {
            break;
        }
        if prefix[off + 2] == ty::STRNAME {
            let p = &prefix[off + 4..off + len];
            let end = p.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
            v.push(String::from_utf8_lossy(&p[..end]).into_owned());
        }
        off += len;
    }
    v
}

#[cfg(test)]
#[allow(
    clippy::cast_possible_truncation,
    reason = "the coordinates of the tests are small"
)]
mod tests {
    use super::*;
    use sc_db::library::Foreign;

    const ALL: [Orient; 8] = [
        Orient::N,
        Orient::S,
        Orient::E,
        Orient::W,
        Orient::FN,
        Orient::FS,
        Orient::FE,
        Orient::FW,
    ];

    /// The point `p` after the stream transformation (reflection about the x axis, then the
    /// counter-clockwise rotation), moved to `origin`.
    fn apply(reflect: bool, angle: u16, origin: (i32, i32), p: (i32, i32)) -> (i32, i32) {
        let (x, y) = if reflect { (p.0, -p.1) } else { p };
        let (x, y) = match angle {
            0 => (x, y),
            90 => (-y, x),
            180 => (-x, -y),
            _ => (y, -x),
        };
        (x + origin.0, y + origin.1)
    }

    fn place(o: Orient, size: [i32; 2], frame: &MasterFrame, at: (i32, i32)) -> Placed {
        structure_place(o, size, frame, at).unwrap()
    }

    #[test]
    fn every_orientation_puts_the_corner_of_the_box_at_the_placement() {
        let (w, h) = (460, 2720);
        let at = (1000, 5440);
        for o in ALL {
            let p = place(o, [w, h], &MasterFrame::default(), at);
            let pts: Vec<(i32, i32)> = [(0, 0), (w, 0), (0, h), (w, h)]
                .into_iter()
                .map(|q| apply(p.reflect, p.angle, p.at, q))
                .collect();
            let lo = (
                pts.iter().map(|q| q.0).min().unwrap(),
                pts.iter().map(|q| q.1).min().unwrap(),
            );
            let hi = (
                pts.iter().map(|q| q.0).max().unwrap(),
                pts.iter().map(|q| q.1).max().unwrap(),
            );
            assert_eq!(lo, at, "{o:?}");
            let (bw, bh) = if sc_core::geom::sideways(o) {
                (h, w)
            } else {
                (w, h)
            };
            assert_eq!(hi, (at.0 + bw, at.1 + bh), "{o:?}");
        }
    }

    #[test]
    fn the_mirror_orientations_mirror_the_cell() {
        let f = MasterFrame::default();
        // FN mirrors about the Y axis: the point (10, 20) of a 100 by 50 cell lands at x = 90.
        let p = place(Orient::FN, [100, 50], &f, (0, 0));
        assert_eq!(apply(p.reflect, p.angle, p.at, (10, 20)), (90, 20));
        let p = place(Orient::FS, [100, 50], &f, (0, 0));
        assert_eq!(apply(p.reflect, p.angle, p.at, (10, 20)), (10, 30));
        // West turns by 90 degrees: (10, 20) lands at (50 - 20, 10).
        let p = place(Orient::W, [100, 50], &f, (0, 0));
        assert_eq!(apply(p.reflect, p.angle, p.at, (10, 20)), (30, 10));
    }

    fn frame(origin: (i32, i32), foreign: Option<((i32, i32), Orient)>) -> MasterFrame {
        MasterFrame {
            origin: Point {
                x: origin.0,
                y: origin.1,
            },
            foreign: foreign.map(|(o, orient)| Foreign {
                name: "f".to_owned(),
                offset: Point { x: o.0, y: o.1 },
                orient,
            }),
        }
    }

    // The reference (LEF/DEF 6.0 p23):
    // - FOREIGN: "The optional pt coordinate specifies the macro origin (lower left corner
    //   when the macro is in north orientation) offset from the foreign origin."
    //   "FOREIGN ABC -2 -3": "the GDSII structure should be above and to the right of the
    //   macro lower left corner."
    // - ORIGIN: "the macro is shifted by the ORIGIN x, y values first, before aligning with
    //   the DEF placement point."

    #[test]
    fn origin_alone_does_not_move_the_structure() {
        // `ORIGIN 0 -1 ; FOREIGN X ;` placed north at (0, 0): the shifted macro has its lower
        // left corner at the placement point and the foreign offset is 0 0, so the structure
        // origin is the placement point.
        let p = place(Orient::N, [460, 2720], &frame((0, -1000), None), (0, 0));
        assert_eq!(p.at, (0, 0));
        let f = frame((0, -1000), Some(((0, 0), Orient::N)));
        assert_eq!(place(Orient::N, [460, 2720], &f, (0, 0)).at, (0, 0));
        // Elsewhere too.
        let p = place(Orient::N, [460, 2720], &f, (1000, 5440));
        assert_eq!(p.at, (1000, 5440));
    }

    #[test]
    fn a_foreign_offset_moves_the_structure_against_it() {
        // `FOREIGN ABC -2 -3`: the structure is above and to the right of the lower left corner
        // of the macro, so for a north cell its origin is at corner + (2, 3).
        let p = place(
            Orient::N,
            [100, 50],
            &frame((0, 0), Some(((-2, -3), Orient::N))),
            (10, 20),
        );
        assert_eq!(p.at, (12, 23));
        // `FOREIGN EFG 2 3`: below and to the left, at corner - (2, 3).
        let p = place(
            Orient::N,
            [100, 50],
            &frame((0, 0), Some(((2, 3), Orient::N))),
            (10, 20),
        );
        assert_eq!(p.at, (8, 17));
    }

    #[test]
    fn the_common_pair_of_a_foreign_offset_and_an_origin_gives_the_origin() {
        // `FOREIGN X -5 7 ; ORIGIN 5 -7`: the structure sits at the placement point plus (5, -7)
        // (the offset alone moves it by that much and ORIGIN does not move it again, not
        // (10, -14)).
        let f = frame((5, -7), Some(((-5, 7), Orient::N)));
        let p = place(Orient::N, [100, 50], &f, (10, 20));
        assert_eq!(p.at, (15, 13));
    }

    #[test]
    fn a_foreign_offset_is_taken_through_the_orientation() {
        // `FOREIGN X -2 -3` on a cell of 100 by 50 placed FS (mirrored about the x axis) at
        // (0, 0). The oriented box is 0..100 by 0..50, so the macro origin (north lower left
        // corner) is at (0, 50); the structure origin is the macro point (2, 3), which the
        // mirror takes to (2, 50 - 3).
        let f = frame((0, 0), Some(((-2, -3), Orient::N)));
        let p = place(Orient::FS, [100, 50], &f, (0, 0));
        assert_eq!((p.at, p.reflect, p.angle), ((2, 47), true, 0));
        // Turned west (90 degrees): the box 0..50 by 0..100 holds the macro origin at (50, 0),
        // and the macro point (2, 3) turns to (-3, 2) from there: (47, 2).
        let p = place(Orient::W, [100, 50], &f, (0, 0));
        assert_eq!((p.at, p.reflect, p.angle), ((47, 2), false, 90));
    }

    #[test]
    fn the_structure_point_lands_where_the_macro_point_does_in_every_orientation() {
        // A structure point g is the macro point (origin - offset) + rot_f(g); the instance puts
        // that macro point where `oriented2` puts a point of the master.
        let size = [460, 2720];
        let at = (1000, 5440);
        let fr = frame((30, -40), Some(((-7, 11), Orient::FS)));
        for o in ALL {
            let p = place(o, size, &fr, at);
            for g in [(0, 0), (100, 0), (0, 200), (-50, 70)] {
                let (rf, af) = strans(Orient::FS);
                let in_macro = apply(rf, af, (7, -11), g);
                let want = oriented2([2 * in_macro.0, 2 * in_macro.1], size, o);
                let want = (at.0 + (want[0] / 2) as i32, at.1 + (want[1] / 2) as i32);
                assert_eq!(apply(p.reflect, p.angle, p.at, g), want, "{o:?} {g:?}");
            }
        }
    }
}
