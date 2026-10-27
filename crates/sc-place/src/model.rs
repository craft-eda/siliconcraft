//! The placement model: a private view of a snapshot that placement engines work on.
//!
//! Objects are the live leaf instances of the top module and of the modules below it (a
//! hierarchy in which every module is instantiated once, as `design.uniquify` makes it), and one
//! zero-size fixed object for each top-module port that has a placed I/O pin. Nets are the net
//! hypergraph, joined across module boundaries, with the position of every pin as an offset from
//! the lower-left corner of its object. Rows are cut into segments by fixed objects and hard
//! placement blockages.
//!
//! The pin and row conventions follow the ISPD 2005 contest: a pin sits at the centre of the
//! master pin shape, a row is a line of equal sites, and a placement is legal when cells are on
//! rows inside the row ends and do not overlap (G.-J. Nam, C. J. Alpert, P. Villarrubia,
//! B. Winter, M. Yildiz, "The ISPD2005 placement contest and benchmark suite", ISPD 2005,
//! pp. 216-220, doi 10.1145/1055137.1055182). See the design page `placement-model`.

use std::collections::HashMap;
use std::sync::Arc;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Dbu, Orient, Point, Rect};
use sc_core::id::{InstId, LibCellId, ModuleId, PortId};
use sc_db::library::model::MasterClass;
use sc_db::{BlockageKind, Csr, MasterRef, PlaceStatus, RegionKind, Snapshot};
use sc_kernel::Job;

use crate::codes::{
    BLOCKAGE_IGNORED, HIERARCHICAL, MIXED_ROWS, NO_MOVABLE, NO_ROWS, PIN_POSITION, PORT_NO_IO_PIN,
    REGION_MEMBERS, ROW_SHAPE, ROW_SITE, SITE_SIZE, UNPLACED_FIXED,
};

/// What an object stands for.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum ObjSrc {
    /// A live leaf instance.
    Inst(InstId),
    /// A top-module port, as a fixed zero-size object at its I/O pin.
    Port(PortId),
}

/// One pin of a net: the object it sits on and its slot in [`PlaceModel::pin_c2`].
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct PinRef {
    /// The object the pin belongs to.
    pub obj: u32,
    /// The pin slot: an index into [`PlaceModel::pin_c2`] and a member of
    /// [`PlaceModel::obj_pins`] of `obj`.
    pub slot: u32,
}

/// The objects, one column per field. Instances come first, in instance-ID order, then ports in
/// port-ID order.
#[derive(Clone, Debug, Default)]
pub struct ObjTable {
    /// What each object stands for.
    pub src: Vec<ObjSrc>,
    /// The instance name with the path of its module (`u1/c`), or the port name (with `[bit]`
    /// for a vector bit).
    pub name: Vec<Arc<str>>,
    /// Width of the master in DBU, in the north orientation. See [`ObjTable::size`].
    pub w: Vec<Dbu>,
    /// Height of the master in DBU, in the north orientation.
    pub h: Vec<Dbu>,
    /// False for fixed objects and ports.
    pub movable: Vec<bool>,
    /// True for a movable object taller than a row in its snapshot orientation.
    pub multi_row: Vec<bool>,
    /// The lower-left corner in the snapshot. For a fixed object this is the reference that the
    /// checker compares against. An unplaced object is at (0, 0).
    pub at: Vec<Point>,
    /// The orientation in the snapshot.
    pub orient: Vec<Orient>,
}

impl ObjTable {
    /// The width and height of object `i` in orientation `o`: swapped for a sideways one.
    #[must_use]
    pub fn size(&self, i: usize, o: Orient) -> (Dbu, Dbu) {
        if sideways(o) {
            (self.h[i], self.w[i])
        } else {
            (self.w[i], self.h[i])
        }
    }

    /// The number of objects.
    #[must_use]
    pub fn len(&self) -> usize {
        self.src.len()
    }

    /// True when there are no objects.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.src.is_empty()
    }
}

/// A run of sites in one row, free of fixed objects and blockages (a segment), or a whole row.
/// It covers `[x_lo, x_hi)` at `[y, y + RowModel::height)`.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub struct Segment {
    /// The lower edge.
    pub y: Dbu,
    /// The left edge, on a site of the row.
    pub x_lo: Dbu,
    /// The right edge (exclusive), on a site of the row.
    pub x_hi: Dbu,
    /// The site pitch.
    pub site_w: Dbu,
    /// The orientation of the row.
    pub orient: Orient,
}

/// The rows of the design. All rows have one height and one site pitch.
#[derive(Clone, Debug, Default)]
pub struct RowModel {
    /// The row height.
    pub height: Dbu,
    /// The site pitch.
    pub site_w: Dbu,
    /// Row space free of fixed objects and hard placement blockages, in (y, x) order. Each
    /// segment starts and ends on a site of its row.
    pub segments: Vec<Segment>,
    /// The rows themselves, in (y, x) order.
    pub rows: Vec<Segment>,
}

/// The placement model. See the module docs.
#[derive(Clone, Debug)]
pub struct PlaceModel {
    /// The objects.
    pub objs: ObjTable,
    /// Net to pins, in pin-ID order (instance pins first, then ports). Row `n` is net `n`, the
    /// lowest-numbered net of the nets that module boundaries join; a dead net, a joined net
    /// that is not the lowest, or a net without placed pins has an empty row.
    pub nets: Csr<PinRef>,
    /// Object to pin slots, in pin-ID order.
    pub obj_pins: Csr<u32>,
    /// For each pin slot, twice the position of the pin from the lower-left corner of the
    /// object in the north orientation: the centre of the bounding box of the master pin
    /// shapes, doubled so that a centre on a half unit is exact. [`PlaceModel::pin_off2`]
    /// applies an orientation.
    pub pin_c2: Vec<[i32; 2]>,
    /// The rows.
    pub rows: RowModel,
    /// The placement region: the bounding box of the rows.
    pub region: Rect,
    /// Database units per micron.
    pub dbu_per_um: u32,
    /// The hard placement blockages.
    pub blockages: Vec<Rect>,
}

const NONE: u32 = u32::MAX;

/// Maps a point about the origin for orientation `o` (LEF/DEF 5.8: `W` is `R90`, `E` is `R270`,
/// `FN` is `MY`, `FS` is `MX`, `FW` is `MX90` and `FE` is `MY90`).
fn rot(p: [i64; 2], o: Orient) -> [i64; 2] {
    let [x, y] = p;
    match o {
        Orient::N => [x, y],
        Orient::S => [-x, -y],
        Orient::W => [-y, x],
        Orient::E => [y, -x],
        Orient::FN => [-x, y],
        Orient::FS => [x, -y],
        Orient::FW => [y, x],
        Orient::FE => [-y, -x],
    }
}

/// True when the orientation swaps width and height.
#[must_use]
pub fn sideways(o: Orient) -> bool {
    matches!(o, Orient::E | Orient::W | Orient::FE | Orient::FW)
}

/// Twice the position of a point from the lower-left corner of a `size` box after orientation
/// `o`. `c2` is twice the point in the north orientation, from the lower-left corner. The point
/// and the box are mapped about the origin and measured from the lower-left corner of the
/// mapped box, so the result is exact.
#[must_use]
pub fn oriented2(c2: [i32; 2], size: [Dbu; 2], o: Orient) -> [i64; 2] {
    let corner = rot([i64::from(size[0]), i64::from(size[1])], o);
    let p = rot([i64::from(c2[0]), i64::from(c2[1])], o);
    [p[0] - 2 * corner[0].min(0), p[1] - 2 * corner[1].min(0)]
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(NONE)
}

/// A rectangle that blocks row space, in 64-bit coordinates.
#[derive(Copy, Clone)]
struct Blk {
    x0: i64,
    x1: i64,
    y0: i64,
    y1: i64,
}

/// The rows of a design, checked.
struct Rows {
    list: Vec<Segment>,
    height: Dbu,
    site_w: Dbu,
}

fn read_rows(snap: &Snapshot) -> Result<Rows, Diagnostic> {
    let d = &snap.design;
    let mut rows: Vec<Segment> = Vec::new();
    // The first live row fixes the site, height and pitch: (site name, row name, height, pitch).
    let mut first: Option<(Arc<str>, Arc<str>, Dbu, Dbu)> = None;
    for r in 0..d.rows.len() {
        let count = *d.rows.count.get(r);
        if !*d.rows.alive.get(r) || count == 0 {
            continue;
        }
        let name = d.names.get(d.rows.name.get(r).raw()).clone();
        let site_name = d.names.get(d.rows.site.get(r).raw()).clone();
        let origin = *d.rows.origin.get(r);
        let step = *d.rows.step.get(r);
        if count > 1 && (step.y != 0 || step.x <= 0) {
            return Err(Diagnostic::new(
                ROW_SHAPE,
                format!(
                    "row `{name}` has step ({}, {}); placement needs a step to the right on one y",
                    step.x, step.y
                ),
            ));
        }
        let site = d
            .libs
            .as_ref()
            .and_then(|l| l.site(&site_name).map(|id| &l.sites()[id.index()]));
        let Some(site) = site else {
            return Err(Diagnostic::new(
                ROW_SITE,
                format!(
                    "row `{name}` uses site `{site_name}`, which the library set does not have"
                ),
            ));
        };
        if site.size.y <= 0 || site.size.x <= 0 {
            return Err(Diagnostic::new(
                SITE_SIZE,
                format!(
                    "site `{site_name}` of row `{name}` has size {} by {}",
                    site.size.x, site.size.y
                ),
            ));
        }
        let pitch = if count > 1 { step.x } else { site.size.x };
        let x_hi = i64::from(origin.x) + i64::from(count) * i64::from(pitch);
        let fits = i64::from(origin.y) + i64::from(site.size.y) <= i64::from(Dbu::MAX);
        let (Ok(x_hi), true) = (i32::try_from(x_hi), fits) else {
            return Err(Diagnostic::new(
                ROW_SHAPE,
                format!("row `{name}` ends beyond the coordinate range"),
            ));
        };
        match &first {
            None => first = Some((site_name, name, site.size.y, pitch)),
            Some((s0, n0, h0, p0)) => {
                if *s0 != site_name || *h0 != site.size.y || *p0 != pitch {
                    return Err(Diagnostic::new(
                        MIXED_ROWS,
                        format!(
                            "row `{n0}` has site `{s0}`, height {h0} and pitch {p0}; row `{name}` has site `{site_name}`, height {} and pitch {pitch}",
                            site.size.y
                        ),
                    ));
                }
            }
        }
        rows.push(Segment {
            y: origin.y,
            x_lo: origin.x,
            x_hi,
            site_w: pitch,
            orient: *d.rows.orient.get(r),
        });
    }
    let Some((_, _, height, site_w)) = first else {
        return Err(Diagnostic::new(
            NO_ROWS,
            "the design has no placement row with a site",
        ));
    };
    rows.sort_by_key(|s| (s.y, s.x_lo));
    Ok(Rows {
        list: rows,
        height,
        site_w,
    })
}

/// Cuts every row at the blockers and snaps the free runs to the sites of the row.
fn cut_rows(rows: &[Segment], height: Dbu, blockers: &[Blk]) -> Vec<Segment> {
    let h = i64::from(height);
    // Blockers per row, found by binary search because the rows are sorted by y.
    let mut per_row: Vec<Vec<(i64, i64)>> = vec![Vec::new(); rows.len()];
    for b in blockers {
        let first = rows.partition_point(|r| i64::from(r.y) + h <= b.y0);
        let last = rows.partition_point(|r| i64::from(r.y) < b.y1);
        for list in per_row.iter_mut().take(last).skip(first) {
            list.push((b.x0, b.x1));
        }
    }
    let mut out = Vec::new();
    for (row, list) in rows.iter().zip(per_row.iter_mut()) {
        list.sort_unstable();
        let (lo, hi) = (i64::from(row.x_lo), i64::from(row.x_hi));
        let pitch = i64::from(row.site_w);
        let mut emit = |a: i64, b: i64| {
            let a = lo + (a - lo + pitch - 1).div_euclid(pitch) * pitch;
            let b = lo + (b - lo).div_euclid(pitch) * pitch;
            if b > a
                && let (Ok(x_lo), Ok(x_hi)) = (i32::try_from(a), i32::try_from(b))
            {
                out.push(Segment { x_lo, x_hi, ..*row });
            }
        };
        let mut cursor = lo;
        for &(x0, x1) in list.iter() {
            if x0 > cursor {
                emit(cursor, x0.min(hi));
            }
            cursor = cursor.max(x1);
            if cursor >= hi {
                break;
            }
        }
        if cursor < hi {
            emit(cursor, hi);
        }
    }
    out
}

/// A class of master that placement never places: the instance must come placed.
fn fixed_class(c: MasterClass) -> bool {
    matches!(
        c,
        MasterClass::Block | MasterClass::Pad | MasterClass::Cover | MasterClass::Ring
    )
}

/// Twice the centre of the bounding box of some rectangles, or `None` without one or when it
/// does not fit 32 bits.
fn centre2(mut it: impl Iterator<Item = Rect>) -> Option<[i32; 2]> {
    let first = it.next()?;
    let r = it.fold(first, |a, b| a.union(&b));
    Some([
        i32::try_from(i64::from(r.lo.x) + i64::from(r.hi.x)).ok()?,
        i32::try_from(i64::from(r.lo.y) + i64::from(r.hi.y)).ok()?,
    ])
}

/// Net classes: nets that a module boundary joins. The lowest net ID is the class.
struct NetClasses {
    parent: Vec<u32>,
}

impl NetClasses {
    fn new(n: usize) -> Self {
        NetClasses {
            parent: (0..to_u32(n)).collect(),
        }
    }

    fn find(&mut self, mut a: u32) -> u32 {
        while self.parent[a as usize] != a {
            let up = self.parent[a as usize];
            self.parent[a as usize] = self.parent[up as usize];
            a = self.parent[a as usize];
        }
        a
    }

    fn join(&mut self, a: u32, b: u32) {
        let (a, b) = (self.find(a), self.find(b));
        self.parent[a.max(b) as usize] = a.min(b);
    }
}

/// The modules below the top module, with the path prefix of each (`""` for the top module,
/// `"u1/"` for the module of instance `u1`), or the shared module that makes the hierarchy not
/// a tree.
fn walk_hierarchy(snap: &Snapshot) -> Result<Vec<Option<String>>, Diagnostic> {
    let d = &snap.design;
    let mut prefix: Vec<Option<String>> = vec![None; d.modules.len() as usize];
    let Some(top) = d.top else {
        return Ok(prefix);
    };
    let mut by_module: Vec<Vec<u32>> = vec![Vec::new(); d.modules.len() as usize];
    for i in 0..d.insts.len() {
        if d.insts.is_alive(InstId::new(i)) {
            by_module[d.insts.parent.get(i).index()].push(i);
        }
    }
    prefix[top.index()] = Some(String::new());
    let mut stack = vec![top];
    let mut shared: Option<(String, String, u32)> = None;
    while let Some(m) = stack.pop() {
        let base = prefix[m.index()].clone().unwrap_or_default();
        for &i in &by_module[m.index()] {
            let MasterRef::Module(sub) = *d.insts.master.get(i) else {
                continue;
            };
            let name = d.names.get(d.insts.name.get(i).raw());
            if prefix[sub.index()].is_some() {
                let module = d.names.get(d.modules.name.get(sub.raw()).raw());
                shared = Some(match shared {
                    None => (format!("{base}{name}"), module.to_string(), 1),
                    Some((f, mo, n)) => (f, mo, n + 1),
                });
            } else {
                prefix[sub.index()] = Some(format!("{base}{name}/"));
                stack.push(sub);
            }
        }
    }
    if let Some((inst, module, n)) = shared {
        return Err(Diagnostic::new(
            HIERARCHICAL,
            format!(
                "instance `{inst}` is a second instance of module `{module}`, or an instance inside it ({n} in all); run design.uniquify"
            ),
        ));
    }
    Ok(prefix)
}

/// Joins the nets on the two sides of every module instance: a pin of the instance and the
/// port of its module with the same name and bit.
fn join_nets(snap: &Snapshot, prefix: &[Option<String>]) -> NetClasses {
    let d = &snap.design;
    let mut classes = NetClasses::new(d.nets.len() as usize);
    let mut ports: HashMap<(ModuleId, u32, i32), u32> = HashMap::new();
    for p in 0..d.ports.len() {
        let id = PortId::new(p);
        let module = *d.ports.module.get(p);
        if d.ports.is_alive(id)
            && prefix[module.index()].is_some()
            && let Some(net) = d.ports.net_of(id)
        {
            let bit = d.ports.bit_of(id).unwrap_or(i32::MIN);
            ports
                .entry((module, d.ports.name.get(p).raw(), bit))
                .or_insert(net.raw());
        }
    }
    if ports.is_empty() {
        return classes;
    }
    for p in 0..d.pins.len() {
        let inst = *d.pins.inst.get(p);
        let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) else {
            continue;
        };
        if !*d.pins.alive.get(p) || !d.insts.is_alive(inst) || prefix[sub.index()].is_none() {
            continue;
        }
        let Some(outer) = *d.pins.net.get(p) else {
            continue;
        };
        let bit = d
            .pins
            .bit_of(sc_core::id::PinId::new(p))
            .unwrap_or(i32::MIN);
        if let Some(&inner) = ports.get(&(sub, d.pins.port.get(p).raw(), bit)) {
            classes.join(outer.raw(), inner);
        }
    }
    classes
}

impl PlaceModel {
    /// Builds the model of `snap`.
    ///
    /// The notes are `PLC0006` (ports without a placed I/O pin), `PLC0007` (soft and partial
    /// placement blockages, one note per kind) and `PLC0009` (no movable object).
    ///
    /// # Errors
    /// `PLC0001` (no rows), `PLC0010`, `PLC0011` and `PLC0013` (a row that cannot be used),
    /// `PLC0005` (rows of different sites or heights), `PLC0003` (a shared module), `PLC0004`
    /// (a region with members), `PLC0002` (an unplaced fixed-class instance) and `PLC0012` (a
    /// pin without a position), each naming the first offender. `KRN0003` when `job` is
    /// cancelled.
    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "one pass per table, kept in order; coordinates"
    )]
    pub fn build(snap: &Snapshot, job: &Job) -> Result<(PlaceModel, Vec<Diagnostic>), Diagnostic> {
        job.check()?;
        let d = &snap.design;
        let mut notes = Vec::new();
        let rows = read_rows(snap)?;
        let libs = d.libs.as_ref();
        let top = d.top;
        let prefix = walk_hierarchy(snap)?;
        let mut classes = join_nets(snap, &prefix);

        // Regions with members.
        let mut region: Option<(String, String, u32)> = None;
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            if !d.insts.is_alive(id) {
                continue;
            }
            let Some(g) = d.insts.group_of(id).filter(|&g| d.groups.is_alive(g)) else {
                continue;
            };
            let Some(r) = d.groups.region_of(g).filter(|&r| d.regions.is_alive(r)) else {
                continue;
            };
            if *d.regions.kind.get(r.raw()) == RegionKind::Plain {
                continue;
            }
            region = Some(match region {
                None => (
                    d.names.get(d.regions.name.get(r.raw()).raw()).to_string(),
                    d.names.get(d.insts.name.get(i).raw()).to_string(),
                    1,
                ),
                Some((a, b, n)) => (a, b, n + 1),
            });
        }
        if let Some((r, member, n)) = region {
            return Err(Diagnostic::new(
                REGION_MEMBERS,
                format!(
                    "region `{r}` has members, for example `{member}` ({n} in all); placement does not support regions"
                ),
            ));
        }

        // Objects: leaf instances of the modules below the top.
        let mut objs = ObjTable::default();
        let mut obj_of_inst = vec![NONE; d.insts.len() as usize];
        let mut unplaced: Option<(String, u32)> = None;
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            let Some(base) = prefix[d.insts.parent.get(i).index()].as_deref() else {
                continue;
            };
            if !d.insts.is_alive(id) {
                continue;
            }
            let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
                continue;
            };
            let Some(libs) = libs else { continue };
            let m = libs.master(cell);
            let status = *d.insts.status.get(i);
            let local = d.names.get(d.insts.name.get(i).raw());
            let name: Arc<str> = if base.is_empty() {
                local.clone()
            } else {
                Arc::from(format!("{base}{local}"))
            };
            if status == PlaceStatus::Unplaced && fixed_class(m.class) {
                unplaced = Some(match unplaced {
                    None => (name.to_string(), 1),
                    Some((f, n)) => (f, n + 1),
                });
            }
            let o = *d.insts.orient.get(i);
            let height = if sideways(o) { m.size.x } else { m.size.y };
            let movable = status != PlaceStatus::Fixed;
            obj_of_inst[i as usize] = to_u32(objs.len());
            objs.src.push(ObjSrc::Inst(id));
            objs.name.push(name);
            objs.w.push(m.size.x);
            objs.h.push(m.size.y);
            objs.movable.push(movable);
            objs.multi_row.push(movable && height > rows.height);
            objs.at.push(Point {
                x: *d.insts.x.get(i),
                y: *d.insts.y.get(i),
            });
            objs.orient.push(o);
        }
        if let Some((first, n)) = unplaced {
            return Err(Diagnostic::new(
                UNPLACED_FIXED,
                format!(
                    "instance `{first}` is of a block, pad, cover or ring master and is not placed ({n} in all)"
                ),
            ));
        }

        // Objects: ports with a placed I/O pin.
        let mut io_of_port: Vec<Option<u32>> = vec![None; d.ports.len() as usize];
        for p in 0..d.io_pins.len() {
            if *d.io_pins.alive.get(p) && *d.io_pins.status.get(p) != PlaceStatus::Unplaced {
                let slot = &mut io_of_port[d.io_pins.port.get(p).index()];
                if slot.is_none() {
                    *slot = Some(p);
                }
            }
        }
        let mut port_obj = vec![NONE; d.ports.len() as usize];
        let mut port_c2: Vec<[i32; 2]> = vec![[0, 0]; d.ports.len() as usize];
        let mut skipped = 0_u32;
        for p in 0..d.ports.len() {
            let id = PortId::new(p);
            if !d.ports.is_alive(id) || Some(*d.ports.module.get(p)) != top {
                continue;
            }
            if !d.ports.net_of(id).is_some_and(|n| d.nets.is_alive(n)) {
                continue;
            }
            let Some(io) = io_of_port[p as usize] else {
                skipped += 1;
                continue;
            };
            let shape = *d.io_pins.shape.get(io);
            let name = d.names.get(d.ports.name.get(p).raw());
            let name: Arc<str> = match d.ports.bit_of(id) {
                Some(b) => Arc::from(format!("{name}[{b}]")),
                None => name.clone(),
            };
            let Some(c2) = centre2(std::iter::once(shape)) else {
                return Err(Diagnostic::new(
                    PIN_POSITION,
                    format!("the I/O pin of port `{name}` is outside the coordinate range"),
                ));
            };
            port_obj[p as usize] = to_u32(objs.len());
            port_c2[p as usize] = c2;
            objs.src.push(ObjSrc::Port(id));
            objs.name.push(name);
            objs.w.push(0);
            objs.h.push(0);
            objs.movable.push(false);
            objs.multi_row.push(false);
            objs.at.push(*d.io_pins.at.get(io));
            objs.orient.push(*d.io_pins.orient.get(io));
        }
        if skipped > 0 {
            notes.push(Diagnostic::new(
                PORT_NO_IO_PIN,
                format!("{skipped} connected ports have no placed I/O pin and are left out"),
            ));
        }

        // Pins.
        job.check()?;
        let mut net_pairs: Vec<(u32, PinRef)> = Vec::new();
        let mut obj_pairs: Vec<(u32, u32)> = Vec::new();
        let mut pin_c2: Vec<[i32; 2]> = Vec::new();
        let mut masters: HashMap<LibCellId, HashMap<&str, [i32; 2]>> = HashMap::new();
        for p in 0..d.pins.len() {
            let inst = *d.pins.inst.get(p);
            if !*d.pins.alive.get(p) || !d.insts.is_alive(inst) {
                continue;
            }
            let obj = obj_of_inst[inst.index()];
            let Some(net) = (*d.pins.net.get(p)).filter(|&n| d.nets.is_alive(n)) else {
                continue;
            };
            if obj == NONE {
                continue;
            }
            let (Some(libs), MasterRef::LibCell(cell)) = (libs, *d.insts.master.get(inst.raw()))
            else {
                continue;
            };
            let table = masters.entry(cell).or_insert_with(|| {
                libs.master(cell)
                    .pins
                    .iter()
                    .filter_map(|mp| {
                        Some((mp.name.as_str(), centre2(mp.shapes.iter().map(|s| s.rect))?))
                    })
                    .collect()
            });
            let port = d.names.get(d.pins.port.get(p).raw());
            let Some(&c2) = table.get(&**port) else {
                return Err(Diagnostic::new(
                    PIN_POSITION,
                    format!(
                        "pin `{port}` of instance `{}`: the master has no such pin with a shape that fits 32 bits",
                        objs.name[obj as usize]
                    ),
                ));
            };
            let slot = to_u32(pin_c2.len());
            pin_c2.push(c2);
            net_pairs.push((classes.find(net.raw()), PinRef { obj, slot }));
            obj_pairs.push((obj, slot));
        }
        for p in 0..d.ports.len() {
            let obj = port_obj[p as usize];
            if obj == NONE {
                continue;
            }
            let Some(net) = d.ports.net_of(PortId::new(p)) else {
                continue;
            };
            let slot = to_u32(pin_c2.len());
            pin_c2.push(port_c2[p as usize]);
            net_pairs.push((classes.find(net.raw()), PinRef { obj, slot }));
            obj_pairs.push((obj, slot));
        }
        let nets = Csr::from_pairs(d.nets.len() as usize, || {
            net_pairs.iter().map(|&(n, p)| (n as usize, p))
        });
        let obj_pins = Csr::from_pairs(objs.len(), || {
            obj_pairs.iter().map(|&(o, s)| (o as usize, s))
        });

        // Blockages and segments.
        let mut blockages = Vec::new();
        let (mut soft, mut partial) = (0_u32, 0_u32);
        for b in 0..d.blockages.len() {
            if !*d.blockages.alive.get(b) {
                continue;
            }
            match *d.blockages.kind.get(b) {
                BlockageKind::Placement => blockages.push(*d.blockages.rect.get(b)),
                BlockageKind::PlacementSoft => soft += 1,
                BlockageKind::PlacementPartial => partial += 1,
                BlockageKind::Routing => {}
            }
        }
        for (n, kind) in [(soft, "soft"), (partial, "partial")] {
            if n > 0 {
                notes.push(Diagnostic::new(
                    BLOCKAGE_IGNORED,
                    format!("{n} {kind} placement blockages are ignored"),
                ));
            }
        }
        let mut blockers: Vec<Blk> = blockages
            .iter()
            .map(|r| Blk {
                x0: i64::from(r.lo.x),
                x1: i64::from(r.hi.x),
                y0: i64::from(r.lo.y),
                y1: i64::from(r.hi.y),
            })
            .collect();
        for i in 0..objs.len() {
            let (w, h) = objs.size(i, objs.orient[i]);
            if !objs.movable[i] && w > 0 && h > 0 {
                let at = objs.at[i];
                blockers.push(Blk {
                    x0: i64::from(at.x),
                    x1: i64::from(at.x) + i64::from(w),
                    y0: i64::from(at.y),
                    y1: i64::from(at.y) + i64::from(h),
                });
            }
        }
        let segments = cut_rows(&rows.list, rows.height, &blockers);
        let region = rows
            .list
            .iter()
            .map(|r| Rect {
                lo: Point { x: r.x_lo, y: r.y },
                hi: Point {
                    x: r.x_hi,
                    y: r.y + rows.height,
                },
            })
            .reduce(|a, b| a.union(&b))
            .unwrap_or(Rect {
                lo: Point::default(),
                hi: Point::default(),
            });
        if !objs.movable.iter().any(|&m| m) {
            notes.push(Diagnostic::new(
                NO_MOVABLE,
                "the design has no movable object; a placement command commits nothing",
            ));
        }
        job.check()?;
        Ok((
            PlaceModel {
                objs,
                nets,
                obj_pins,
                pin_c2,
                rows: RowModel {
                    height: rows.height,
                    site_w: rows.site_w,
                    segments,
                    rows: rows.list,
                },
                region,
                dbu_per_um: libs.map_or(0, |l| l.dbu_per_micron()),
                blockages,
            },
            notes,
        ))
    }

    /// The number of nets (rows of [`PlaceModel::nets`]), dead ones included.
    #[must_use]
    pub fn net_count(&self) -> usize {
        self.nets.rows()
    }

    /// Twice the position of pin `slot` of object `obj` from the lower-left corner of the
    /// object in orientation `o`. Exact: a pin on a half unit gives an odd number.
    #[must_use]
    pub fn pin_off2(&self, obj: usize, slot: usize, o: Orient) -> [i64; 2] {
        let (w, h) = self.objs.size(obj, Orient::N);
        oriented2(self.pin_c2[slot], [w, h], o)
    }
}
