//! The placement model: a private view of a snapshot that placement engines work on.
//!
//! Objects are the live leaf instances of the top module and of the modules below it (a
//! hierarchy in which every module is instantiated once, as the `uniquify` stage of `synthesize` makes it), and one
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
use sc_core::id::{InstId, LibCellId, PinId, PortId};
use sc_db::hier::{block_flags, join_nets, module_prefixes_cut_or_diagnostic};
use sc_db::library::model::{MasterClass, PinUse};
use sc_db::{
    BlockFrames, BlockageKind, Csr, MasterRef, PlaceStatus, PlacementOverlay, RegionKind, Snapshot,
};
use sc_kernel::Job;

use crate::codes::{
    BLOCK_NO_FRAME, BLOCKAGE_IGNORED, MIXED_ROWS, NO_MOVABLE, NO_ROWS, OVERLAY_BLOCKAGES,
    OVERLAY_STALE, PIN_POSITION, PORT_NO_IO_PIN, REGION_MEMBERS, ROW_SHAPE, ROW_SITE, SITE_SIZE,
    UNPLACED_FIXED,
};

/// What an object stands for.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum ObjSrc {
    /// A live leaf instance.
    Inst(InstId),
    /// A top-module port, as a fixed zero-size object at its I/O pin.
    Port(PortId),
}

/// A placed I/O pin as the model reads it: from the design's pin table or from an overlay.
#[derive(Copy, Clone)]
struct IoIn {
    at: Point,
    orient: Orient,
    shape: Rect,
}

/// What a pin slot stands for in the database.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
pub enum PinOrigin {
    /// A pin of a leaf instance.
    Inst(PinId),
    /// A top-module port.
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
    /// The signal and clock pins of the master (every pin that is not power or ground),
    /// connected or not; 0 for a port. Input of the pin density area adjustment.
    pub signal_pins: Vec<u32>,
    /// The lower-left corner in the snapshot. For a fixed object this is the reference that the
    /// checker compares against. An unplaced object is at (0, 0).
    pub at: Vec<Point>,
    /// The orientation in the snapshot.
    pub orient: Vec<Orient>,
    /// Which rows the object may start on, from its master. See [`RowFit`].
    pub fit: Vec<RowFit>,
}

/// Which rows a cell may start on (the row of its lower edge), from its master and the supply
/// rails of the rows.
///
/// A cell of an odd number of rows is flipped with its row and its rails fit every row; a cell
/// of an even number of rows has the same rail at its lower and upper edge, so it fits every
/// second row only (C.-H. Wang et al., "An Effective Legalization Algorithm for
/// Mixed-Cell-Height Standard Cells", ASP-DAC 2017; H. Li et al., "Routability-Driven and
/// Fence-Aware Legalization for Mixed-Cell-Height Circuits", DAC 2018, section 2). The rail of a
/// master edge is the use (power or ground) of the supply pin whose shape lies on that edge; the
/// rail of a row is that of the cells of one row of its site with unlike rails on their two
/// edges ([`RowModel::rail`]).
#[derive(Copy, Clone, Eq, PartialEq, Debug, Default)]
pub enum RowFit {
    /// Not a cell of the rows: a block, a pad, cover or ring, a block instance or a port, and
    /// a master taller than a row that is not a whole number of rows tall or has no supply pin
    /// shape on its lower or its upper edge (a macro of a Bookshelf design, a LEF macro
    /// without supply pins). Legalisation does not place one that is taller than a row.
    #[default]
    NotCell,
    /// Any row, in the orientation of the row: a cell of one row, and a cell of an odd number
    /// of rows with one rail at its lower edge and the other at its upper edge.
    Any,
    /// A cell of an even number of rows whose lower rail is that of a row that is not flipped
    /// about the x axis (`N`, `FN`): it starts on such rows only.
    Plain,
    /// A cell of an even number of rows whose lower rail is that of a flipped row (`FS`, `S`):
    /// it starts on such rows only.
    Flipped,
    /// A cell of several rows with supply pin shapes on both edges whose rows cannot be
    /// derived: power and ground on one edge, an even number of rows with unlike rails on the
    /// two edges, an odd number with the same rail on both, or an even number while the cells
    /// of one row do not give the rail of the rows ([`RowModel::rail`] is `None`).
    Unknown,
}

impl RowFit {
    /// True when a cell with this fit may start on a row of orientation `row`.
    #[must_use]
    pub fn allows(self, row: Orient) -> bool {
        match self {
            RowFit::NotCell | RowFit::Any => true,
            RowFit::Plain => !flipped(row),
            RowFit::Flipped => flipped(row),
            RowFit::Unknown => false,
        }
    }
}

/// True for an orientation that is flipped about the x axis: the lower edge of the master is the
/// upper edge of the placed cell.
#[must_use]
pub fn flipped(o: Orient) -> bool {
    matches!(o, Orient::S | Orient::FS)
}

/// The supply of one edge of a master.
#[derive(Copy, Clone, Eq, PartialEq, Debug)]
enum Edge {
    /// No supply pin shape lies on the edge.
    Bare,
    /// The supply pins with a shape on the edge are of this one kind (power or ground).
    Rail(PinUse),
    /// Power and ground pins both have a shape on the edge.
    Both,
}

/// The supply of the lower and of the upper edge of `master`, from the supply pins (power or
/// ground) with a shape that lies on the edge.
fn edge_rails(master: &sc_db::library::Master) -> (Edge, Edge) {
    let h = master.size.y;
    let mut low: [bool; 2] = [false; 2];
    let mut high: [bool; 2] = [false; 2];
    for p in &master.pins {
        let k = match p.use_ {
            PinUse::Power => 0,
            PinUse::Ground => 1,
            _ => continue,
        };
        for s in &p.shapes {
            low[k] |= s.rect.lo.y <= 0 && s.rect.hi.y > 0;
            high[k] |= s.rect.lo.y < h && s.rect.hi.y >= h;
        }
    }
    let one = |e: [bool; 2]| match e {
        [true, false] => Edge::Rail(PinUse::Power),
        [false, true] => Edge::Rail(PinUse::Ground),
        [true, true] => Edge::Both,
        [false, false] => Edge::Bare,
    };
    (one(low), one(high))
}

/// The supply at the lower edge of a row that is not flipped: the lower rail of the core cells
/// of one row of `site` that have one supply on the lower edge and the other on the upper
/// edge, when there is at least one and they all agree. A master with the same supply on both
/// edges, or with both supplies on an edge, says nothing on the rail (a cell that only ends a
/// row may have one supply shape over its whole height) and is left out; it does not end the
/// derivation. Masters that disagree give no rail: there is no majority and no default.
fn row_rail(libs: &sc_db::LibSet, site: &str, row_h: Dbu) -> Option<PinUse> {
    let site = libs.site(site)?;
    let mut rail = None;
    for c in 0..libs.cell_count() {
        let m = libs.master(LibCellId::new(c));
        if m.class != MasterClass::Core || m.site != Some(site) || m.size.y != row_h {
            continue;
        }
        let (Edge::Rail(low), Edge::Rail(high)) = edge_rails(m) else {
            continue;
        };
        if low == high {
            continue;
        }
        if rail.is_some_and(|r| r != low) {
            return None;
        }
        rail = Some(low);
    }
    rail
}

/// The [`RowFit`] of an instance of `master` on rows of height `row_h` with the rail `rail`.
fn row_fit(master: &sc_db::library::Master, row_h: Dbu, rail: Option<PinUse>) -> RowFit {
    if master.class == MasterClass::Block || fixed_class(master.class) {
        return RowFit::NotCell;
    }
    let h = master.size.y;
    if row_h <= 0 || h <= row_h {
        return RowFit::Any;
    }
    let (low, high) = match edge_rails(master) {
        (Edge::Bare, _) | (_, Edge::Bare) => return RowFit::NotCell,
        _ if h % row_h != 0 => return RowFit::NotCell,
        (Edge::Rail(low), Edge::Rail(high)) => (low, high),
        // Power and ground on one edge: a cell of the rows whose rows cannot be read.
        _ => return RowFit::Unknown,
    };
    match ((h / row_h) % 2 == 0, low == high, rail) {
        (false, false, _) => RowFit::Any,
        (true, true, Some(rail)) if low == rail => RowFit::Plain,
        (true, true, Some(_)) => RowFit::Flipped,
        _ => RowFit::Unknown,
    }
}

/// True when an instance of `b` may start on every row an instance of `a` may, on rows of any
/// height and rail: the two masters have one height and the same supply on their lower edges
/// and on their upper edges, so their [`RowFit`] is the same whatever the rows are. So `b` in
/// the place and orientation of a legal `a` is on its rows and on its rail; its width is not
/// read here. It is a sufficient test: two cells of one row with unlike supply shapes fit the
/// same rows too and are refused.
#[must_use]
pub fn same_row_fit(a: &sc_db::library::Master, b: &sc_db::library::Master) -> bool {
    let not_cell =
        |m: &sc_db::library::Master| m.class == MasterClass::Block || fixed_class(m.class);
    a.size.y == b.size.y && not_cell(a) == not_cell(b) && edge_rails(a) == edge_rails(b)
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

/// The places in [`PlaceModel::nets`] of the pins whose object is a port
/// ([`PlaceModel::port_pins`]).
#[derive(Clone, Debug, Default)]
pub struct PortPins {
    at: Vec<u32>,
}

/// The pins of the nets one task of the scan for the pins of the ports takes.
const PORT_SCAN: usize = 1 << 14;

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
    /// The supply (power or ground) at the lower edge of a row that is not flipped about the x
    /// axis, from the supply pin shapes of the core cells of one row of the row site. `None`
    /// when no such cell has one supply on its lower edge and the other on its upper edge, or
    /// those that have disagree.
    pub rail: Option<PinUse>,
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
    /// For each pin slot, the database pin or port it stands for.
    pub pin_origin: Vec<PinOrigin>,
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

use sc_core::geom::{centre2, oriented2, sideways};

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
    /// See [`RowModel::rail`].
    rail: Option<PinUse>,
}

/// A row as the model reads it: from the design's row table or from an overlay.
struct RowIn {
    name: Arc<str>,
    site: Arc<str>,
    origin: Point,
    step: Point,
    count: u32,
    orient: Orient,
}

/// The live rows with sites of the design, in table order.
fn design_rows(d: &sc_db::Design) -> Vec<RowIn> {
    (0..d.rows.len())
        .filter(|&r| *d.rows.alive.get(r) && *d.rows.count.get(r) != 0)
        .map(|r| RowIn {
            name: d.names.get(d.rows.name.get(r).raw()).clone(),
            site: d.names.get(d.rows.site.get(r).raw()).clone(),
            origin: *d.rows.origin.get(r),
            step: *d.rows.step.get(r),
            count: *d.rows.count.get(r),
            orient: *d.rows.orient.get(r),
        })
        .collect()
}

/// The rows of an overlay, the same way (a row without sites is left out).
fn overlay_rows(ov: &PlacementOverlay) -> Vec<RowIn> {
    ov.rows()
        .iter()
        .filter(|r| r.count != 0)
        .map(|r| RowIn {
            name: Arc::from(r.name.as_str()),
            site: Arc::from(r.site.as_str()),
            origin: r.origin,
            step: r.step,
            count: r.count,
            orient: r.orient,
        })
        .collect()
}

fn read_rows(snap: &Snapshot, input: Vec<RowIn>) -> Result<Rows, Diagnostic> {
    let d = &snap.design;
    let mut rows: Vec<Segment> = Vec::new();
    // The first live row fixes the site, height and pitch: (site name, row name, height, pitch).
    let mut first: Option<(Arc<str>, Arc<str>, Dbu, Dbu)> = None;
    for row in input {
        let RowIn {
            name,
            site: site_name,
            origin,
            step,
            count,
            orient,
        } = row;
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
            orient,
        });
    }
    let Some((site, _, height, site_w)) = first else {
        return Err(Diagnostic::new(
            NO_ROWS,
            "the design has no placement row with a site",
        ));
    };
    rows.sort_by_key(|s| (s.y, s.x_lo));
    let rail = d.libs.as_ref().and_then(|l| row_rail(l, &site, height));
    Ok(Rows {
        list: rows,
        height,
        site_w,
        rail,
    })
}

/// The blockers of row space: the hard placement blockages, the fixed objects with an area and
/// `extra` rectangles.
fn blockers_of(objs: &ObjTable, blockages: &[Rect], extra: &[Rect]) -> Vec<Blk> {
    let blk = |r: &Rect| Blk {
        x0: i64::from(r.lo.x),
        x1: i64::from(r.hi.x),
        y0: i64::from(r.lo.y),
        y1: i64::from(r.hi.y),
    };
    let mut blockers: Vec<Blk> = blockages.iter().chain(extra).map(blk).collect();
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
    blockers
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

/// A class of master that placement never places: the instance must come placed and stays where
/// it is, whatever its status. A block is not one: an unplaced block is a movable macro (mixed-size placement, `PLC0503`).
fn fixed_class(c: MasterClass) -> bool {
    matches!(c, MasterClass::Pad | MasterClass::Cover | MasterClass::Ring)
}
/// The signal and clock pins of a master (every pin that is not power or ground).
fn signal_pins(master: &sc_db::library::Master) -> u32 {
    to_u32(
        master
            .pins
            .iter()
            .filter(|p| !matches!(p.use_, PinUse::Power | PinUse::Ground))
            .count(),
    )
}

/// The pin slots of instance `inst` of `master` as the build makes them: its pins on a live net,
/// in pin-ID order, each at the doubled centre of its master pin shapes.
fn slots_of(
    design: &sc_db::Design,
    master: &sc_db::library::Master,
    inst: InstId,
    name: &str,
) -> Result<Vec<([i32; 2], PinId)>, Diagnostic> {
    let mut slots = Vec::new();
    for pin in design.pins_of(inst) {
        if !(*design.pins.net.get(pin.raw())).is_some_and(|n| design.nets.is_alive(n)) {
            continue;
        }
        let port = design.names.get(design.pins.port.get(pin.raw()).raw());
        let c2 = master
            .pins
            .iter()
            .find(|mp| mp.name.as_str() == &**port)
            .and_then(|mp| centre2(mp.shapes.iter().map(|s| s.rect)));
        let Some(c2) = c2 else {
            return Err(Diagnostic::new(
                PIN_POSITION,
                format!(
                    "pin `{port}` of instance `{name}`: the master has no such pin with a shape that fits 32 bits"
                ),
            ));
        };
        slots.push((c2, pin));
    }
    Ok(slots)
}

impl PlaceModel {
    /// Builds the model of `snap`.
    ///
    /// The notes are `PLC0006` (ports without a placed I/O pin), `PLC0007` (soft and partial
    /// placement blockages, one note per kind) and `PLC0009` (no movable object).
    ///
    /// # Errors
    /// `PLC0001` (no rows), `PLC0010`, `PLC0011` and `PLC0013` (a row that cannot be used),
    /// `PLC0005` (rows of different sites or heights), `DB0225` (a shared module), `PLC0004`
    /// (a region with members), `PLC0002` (an unplaced fixed-class instance) and `PLC0012` (a
    /// pin without a position), each naming the first offender. `KRN0003` when `job` is
    /// cancelled.
    pub fn build(snap: &Snapshot, job: &Job) -> Result<(PlaceModel, Vec<Diagnostic>), Diagnostic> {
        PlaceModel::build_in(snap, None, job, None)
    }

    /// Builds the model of `snap` with the rows and I/O pins of `overlay` instead of the ones
    /// in the design (which are ignored, as is any placement of its own I/O pins). The
    /// instances come from the snapshot: movable ones start where the snapshot has them. This
    /// is how a trial placement works on a design that has no floorplan; the design is not
    /// changed and needs no `placed` fact.
    ///
    /// # Errors
    /// As [`PlaceModel::build`]; `PLC0001` when the overlay has no row with sites.
    pub fn build_overlay(
        snap: &Snapshot,
        overlay: &PlacementOverlay,
        job: &Job,
    ) -> Result<(PlaceModel, Vec<Diagnostic>), Diagnostic> {
        PlaceModel::build_in(snap, Some(overlay), job, None)
    }

    /// [`PlaceModel::build_overlay`] for a design with blocks (`design.block`) that several
    /// instances may share: the contents of a block are not read, and each instance of a block
    /// is one movable macro of the footprint of its frame (`frames`, by module), taller than a
    /// row, with its pins at the offsets of the frame. A design with no block gives the model of
    /// [`PlaceModel::build_overlay`].
    ///
    /// # Errors
    /// As [`PlaceModel::build_overlay`] (`DB0225` only for a module outside the blocks);
    /// `PLC0019` for an instance of a block with no frame; `PLC0012` for a pin of such an
    /// instance that the frame has no offset for.
    pub fn build_overlay_blocks(
        snap: &Snapshot,
        overlay: &PlacementOverlay,
        job: &Job,
        frames: &BlockFrames,
    ) -> Result<(PlaceModel, Vec<Diagnostic>), Diagnostic> {
        PlaceModel::build_in(snap, Some(overlay), job, Some(frames))
    }

    #[allow(
        clippy::too_many_lines,
        clippy::many_single_char_names,
        reason = "one pass per table, kept in order; coordinates"
    )]
    fn build_in(
        snap: &Snapshot,
        overlay: Option<&PlacementOverlay>,
        job: &Job,
        frames: Option<&BlockFrames>,
    ) -> Result<(PlaceModel, Vec<Diagnostic>), Diagnostic> {
        job.check()?;
        let d = &snap.design;
        let mut notes = Vec::new();
        if let Some(ov) = overlay
            && (ov.generation() != d.generation || ov.slots() > d.insts.len() as usize)
        {
            return Err(Diagnostic::new(
                OVERLAY_STALE,
                format!(
                    "the overlay was made for generation {} with {} instance slots; the design is at generation {} with {}",
                    ov.generation(),
                    ov.slots(),
                    d.generation,
                    d.insts.len()
                ),
            ));
        }
        let rows = read_rows(snap, overlay.map_or_else(|| design_rows(d), overlay_rows))?;
        let libs = d.libs.as_ref();
        let top = d.top;
        // The modules whose instances stay one object each: none without frames.
        let cut = frames.and_then(|_| block_flags(d));
        let prefix = module_prefixes_cut_or_diagnostic(d, cut.as_deref())?;
        let classes = join_nets(d, &prefix);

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
                    d.inst_name(i).to_string(),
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
        // The instances that are points of the trial: the pins are at the point.
        let mut point_obj = vec![false; d.insts.len() as usize];
        let mut unplaced: Option<(String, u32)> = None;
        for i in 0..d.insts.len() {
            let id = InstId::new(i);
            let Some(base) = prefix[d.insts.parent.get(i).index()].as_deref() else {
                continue;
            };
            if !d.insts.is_alive(id) {
                continue;
            }
            if let MasterRef::Module(sub) = *d.insts.master.get(i)
                && cut.as_deref().is_some_and(|c| c[sub.index()])
            {
                let base_name = d.inst_name(i);
                let name: Arc<str> = if base.is_empty() {
                    Arc::from(&*base_name)
                } else {
                    Arc::from(format!("{base}{base_name}"))
                };
                let Some(frame) = frames.and_then(|f| f.get(&sub)) else {
                    return Err(Diagnostic::new(
                        BLOCK_NO_FRAME,
                        format!("block instance `{name}` has no frame"),
                    ));
                };
                // A block instance is a movable macro on an overlay, where it starts.
                let (at, o) = overlay
                    .and_then(|ov| ov.inst_place(id))
                    .map_or((Point { x: 0, y: 0 }, Orient::N), |p| (p.at, p.orient));
                obj_of_inst[i as usize] = to_u32(objs.len());
                objs.src.push(ObjSrc::Inst(id));
                objs.name.push(name);
                objs.w.push(frame.footprint.x);
                objs.h.push(frame.footprint.y);
                objs.movable.push(true);
                // As a leaf cell: it takes more than one row only when it is taller than one.
                let height = if sideways(o) {
                    frame.footprint.x
                } else {
                    frame.footprint.y
                };
                objs.multi_row.push(height > rows.height);
                objs.signal_pins.push(to_u32(frame.pins.len()));
                objs.at.push(at);
                objs.orient.push(o);
                objs.fit.push(RowFit::NotCell);
                continue;
            }
            let MasterRef::LibCell(cell) = *d.insts.master.get(i) else {
                continue;
            };
            let Some(libs) = libs else { continue };
            let m = libs.master(cell);
            // A trial on an overlay has no pad ring: a pad, cover or ring instance is a movable
            // point of zero area (below), so its pins are in the nets and have a place, and it
            // is no macro of the legaliser and adds no density.
            let point = overlay.is_some() && fixed_class(m.class);
            let status = *d.insts.status.get(i);
            let local = d.inst_name(i);
            let name: Arc<str> = if base.is_empty() {
                Arc::from(&*local)
            } else {
                Arc::from(format!("{base}{local}"))
            };
            if status == PlaceStatus::Unplaced && fixed_class(m.class) && overlay.is_none() {
                unplaced = Some(match unplaced {
                    None => (name.to_string(), 1),
                    Some((f, n)) => (f, n + 1),
                });
            }
            // On an overlay every instance is movable and starts where the overlay has it:
            // the design's own placement, fixed status and blockages belong to another frame.
            let (at, o, movable) = match overlay {
                Some(ov) => {
                    let pl = ov.inst_place(id);
                    (
                        pl.map_or(Point { x: 0, y: 0 }, |p| p.at),
                        pl.map_or(Orient::N, |p| p.orient),
                        true,
                    )
                }
                None => (
                    Point {
                        x: *d.insts.x.get(i),
                        y: *d.insts.y.get(i),
                    },
                    *d.insts.orient.get(i),
                    status != PlaceStatus::Fixed && !fixed_class(m.class),
                ),
            };
            let (w, h) = if point { (0, 0) } else { (m.size.x, m.size.y) };
            let height = if sideways(o) { w } else { h };
            obj_of_inst[i as usize] = to_u32(objs.len());
            point_obj[i as usize] = point;
            objs.src.push(ObjSrc::Inst(id));
            objs.name.push(name);
            objs.w.push(w);
            objs.h.push(h);
            objs.movable.push(movable);
            objs.multi_row.push(movable && height > rows.height);
            objs.signal_pins.push(signal_pins(m));
            objs.at.push(at);
            objs.orient.push(o);
            objs.fit.push(if point {
                RowFit::NotCell
            } else {
                row_fit(m, rows.height, rows.rail)
            });
        }
        if let Some((first, n)) = unplaced {
            return Err(Diagnostic::new(
                UNPLACED_FIXED,
                format!(
                    "instance `{first}` is of a pad, cover or ring master and is not placed ({n} in all)"
                ),
            ));
        }

        // Objects: ports with a placed I/O pin.
        let mut io_of_port: Vec<Option<IoIn>> = vec![None; d.ports.len() as usize];
        if let Some(ov) = overlay {
            for pin in ov.io() {
                if let Some(slot) = io_of_port.get_mut(pin.port.index())
                    && slot.is_none()
                {
                    *slot = Some(IoIn {
                        at: pin.at,
                        orient: pin.orient,
                        shape: pin.shape,
                    });
                }
            }
        } else {
            for p in 0..d.io_pins.len() {
                if *d.io_pins.alive.get(p) && *d.io_pins.status.get(p) != PlaceStatus::Unplaced {
                    let slot = &mut io_of_port[d.io_pins.port.get(p).index()];
                    if slot.is_none() {
                        *slot = Some(IoIn {
                            at: *d.io_pins.at.get(p),
                            orient: *d.io_pins.orient.get(p),
                            shape: *d.io_pins.shape.get(p),
                        });
                    }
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
            let shape = io.shape;
            let name = d.names.get(d.ports.name.get(p).raw());
            let name: Arc<str> = match d.ports.bit_of(id) {
                Some(b) => Arc::from(sc_core::names::bus_bit_name(name, b)),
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
            objs.signal_pins.push(0);
            objs.at.push(io.at);
            objs.orient.push(io.orient);
            objs.fit.push(RowFit::NotCell);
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
        let mut pin_origin: Vec<PinOrigin> = Vec::new();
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
            if let MasterRef::Module(sub) = *d.insts.master.get(inst.raw()) {
                // A pin of a block instance sits at the offset the frame gives its port.
                let port = d.names.get(d.pins.port.get(p).raw());
                let at = frames
                    .and_then(|f| f.get(&sub))
                    .and_then(|f| f.pin(port, d.pins.bit_of(PinId::new(p))));
                let Some(at) = at.and_then(|a| centre2(std::iter::once(Rect { lo: a, hi: a })))
                else {
                    return Err(Diagnostic::new(
                        PIN_POSITION,
                        format!(
                            "pin `{port}` of block instance `{}`: the frame has no offset for it",
                            objs.name[obj as usize]
                        ),
                    ));
                };
                let slot = to_u32(pin_c2.len());
                pin_c2.push(at);
                pin_origin.push(PinOrigin::Inst(PinId::new(p)));
                net_pairs.push((classes.find(net.raw()), PinRef { obj, slot }));
                obj_pairs.push((obj, slot));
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
            pin_c2.push(if point_obj[inst.index()] { [0, 0] } else { c2 });
            pin_origin.push(PinOrigin::Inst(PinId::new(p)));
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
            pin_origin.push(PinOrigin::Port(PortId::new(p)));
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
        let mut left_out = 0_u32;
        for b in 0..d.blockages.len() {
            if !*d.blockages.alive.get(b) {
                continue;
            }
            if overlay.is_some() {
                left_out += 1;
                continue;
            }
            match *d.blockages.kind.get(b) {
                BlockageKind::Placement => blockages.push(*d.blockages.rect.get(b)),
                BlockageKind::PlacementSoft => soft += 1,
                BlockageKind::PlacementPartial => partial += 1,
                BlockageKind::Routing => {}
            }
        }
        // The trial's own blockages (its tap cells) are part of its floorplan.
        if let Some(ov) = overlay {
            blockages.extend_from_slice(ov.blockages());
        }
        if left_out > 0 {
            notes.push(Diagnostic::new(
                OVERLAY_BLOCKAGES,
                format!(
                    "{left_out} committed placement blockages are left out of the model on the overlay"
                ),
            ));
        }
        for (n, kind) in [(soft, "soft"), (partial, "partial")] {
            if n > 0 {
                notes.push(Diagnostic::new(
                    BLOCKAGE_IGNORED,
                    format!("{n} {kind} placement blockages are ignored"),
                ));
            }
        }
        let blockers = blockers_of(&objs, &blockages, &[]);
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
                pin_origin,
                rows: RowModel {
                    height: rows.height,
                    site_w: rows.site_w,
                    segments,
                    rows: rows.list,
                    rail: rows.rail,
                },
                region,
                dbu_per_um: libs.map_or(0, |l| l.dbu_per_micron()),
                blockages,
            },
            notes,
        ))
    }

    /// The row segments of the model with `extra` rectangles cut out as well, as if they were
    /// hard placement blockages of the design. Linear in the rows, the blockages and `extra`.
    #[must_use]
    pub fn segments_with(&self, extra: &[Rect]) -> Vec<Segment> {
        let blockers = blockers_of(&self.objs, &self.blockages, extra);
        cut_rows(&self.rows.rows, self.rows.height, &blockers)
    }

    /// The object of instance `inst`, `None` when the model has none (a module instance, a dead
    /// one, or one outside the top). Instances come first in the object table, in ID order, so
    /// this is a binary search.
    #[must_use]
    pub fn obj_of(&self, inst: InstId) -> Option<usize> {
        let n = self
            .objs
            .src
            .partition_point(|s| matches!(s, ObjSrc::Inst(_)));
        self.objs.src[..n]
            .binary_search_by(|s| match *s {
                ObjSrc::Inst(i) => i.cmp(&inst),
                ObjSrc::Port(_) => std::cmp::Ordering::Greater,
            })
            .ok()
    }

    /// Reads the objects of `insts` again from `snap`: the master size, the pin positions, the
    /// place and the orientation, for a caller that keeps one model of the design (made by
    /// [`PlaceModel::build`], not on an overlay) while it resizes and moves cells. The netlist
    /// must be the one of the build: the same instances, pins and nets (a resize to a master
    /// with the same pin names, a move); an instance the model does not have is skipped. Costs
    /// the pins of those objects, never the design.
    ///
    /// # Errors
    /// `PLC0012` when a pin of the new master has no shape that fits 32 bits, or the master has
    /// no pin of that name.
    pub fn refresh(&mut self, snap: &Snapshot, insts: &[InstId]) -> Result<(), Diagnostic> {
        let design = &snap.design;
        let Some(libs) = design.libs.as_ref() else {
            return Ok(());
        };
        for &inst in insts {
            let Some(obj) = self.obj_of(inst) else {
                continue;
            };
            if !design.insts.is_alive(inst) {
                continue;
            }
            let MasterRef::LibCell(cell) = *design.insts.master.get(inst.raw()) else {
                continue;
            };
            let master = libs.master(cell);
            let orient = *design.insts.orient.get(inst.raw());
            let (w, h) = (master.size.x, master.size.y);
            let height = if sideways(orient) { w } else { h };
            self.objs.w[obj] = w;
            self.objs.h[obj] = h;
            self.objs.multi_row[obj] = self.objs.movable[obj] && height > self.rows.height;
            self.objs.signal_pins[obj] = signal_pins(master);
            self.objs.fit[obj] = row_fit(master, self.rows.height, self.rows.rail);
            self.objs.at[obj] = Point {
                x: *design.insts.x.get(inst.raw()),
                y: *design.insts.y.get(inst.raw()),
            };
            self.objs.orient[obj] = orient;
            for &slot in self.obj_pins.row(obj) {
                let PinOrigin::Inst(pin) = self.pin_origin[slot as usize] else {
                    continue;
                };
                let port = design.names.get(design.pins.port.get(pin.raw()).raw());
                let c2 = master
                    .pins
                    .iter()
                    .find(|mp| mp.name.as_str() == &**port)
                    .and_then(|mp| centre2(mp.shapes.iter().map(|s| s.rect)));
                let Some(c2) = c2 else {
                    return Err(Diagnostic::new(
                        PIN_POSITION,
                        format!(
                            "pin `{port}` of instance `{}`: the master has no such pin with a shape that fits 32 bits",
                            self.objs.name[obj]
                        ),
                    ));
                };
                self.pin_c2[slot as usize] = c2;
            }
        }
        Ok(())
    }

    /// The places in [`PlaceModel::nets`] of the pins of the ports, for
    /// [`PlaceModel::insert_insts`] and [`PlaceModel::remove_insts`]: one pass over the pins of
    /// the nets, once for a model that a caller keeps. The places hold while the nets are those
    /// of the build.
    #[must_use]
    pub fn port_pins(&self) -> PortPins {
        let n_inst = self
            .objs
            .src
            .partition_point(|s| matches!(s, ObjSrc::Inst(_)));
        let n = to_u32(n_inst);
        let at = sc_kernel::map_range(self.nets.items.len().div_ceil(PORT_SCAN), |c| {
            let lo = c * PORT_SCAN;
            (lo..self.nets.items.len().min(lo + PORT_SCAN))
                .filter(|&i| self.nets.items[i].obj >= n)
                .map(to_u32)
                .collect::<Vec<u32>>()
        });
        PortPins {
            at: at.into_iter().flatten().collect(),
        }
    }

    /// Adds the live movable leaf instances `insts` that were made after the build (a buffer an
    /// edit inserted) as objects, each with the name the caller gives (`path/local`, as
    /// [`PlaceModel::build`] names it), for a caller that keeps one model of the design for
    /// legalisation (which reads the objects and the rows, never a net). An object is read as
    /// the build reads it (master size, place, orientation) and goes where the build would put
    /// it: after the instances, which have lower IDs (IDs are not reused before compaction), and
    /// before the ports, whose pins in `ports` (from [`PlaceModel::port_pins`]) are renumbered.
    /// Its pins with a live net get slots after the slots of the build, in pin-ID order. The
    /// nets stay those of the build: the new pins are in no row of [`PlaceModel::nets`]. An
    /// instance the model has already, a dead one, a module instance, a fixed one (it would cut
    /// the row segments) and one whose ID is below an instance of the model are skipped. Every
    /// instance is read before the first change, so an error leaves the model as it was.
    /// Returns the objects of the added instances, in ID order.
    ///
    /// Cost: the pins of the new instances and, for each, the move of the object columns and
    /// pin rows of the ports and the renumbering of the pins of the ports; never the design.
    ///
    /// # Errors
    /// `PLC0012` when a pin of the master has no shape that fits 32 bits.
    pub fn insert_insts(
        &mut self,
        snap: &Snapshot,
        insts: &[(InstId, Arc<str>)],
        ports: &PortPins,
    ) -> Result<Vec<usize>, Diagnostic> {
        let design = &snap.design;
        let Some(libs) = design.libs.as_ref() else {
            return Ok(Vec::new());
        };
        let n_inst = self
            .objs
            .src
            .partition_point(|s| matches!(s, ObjSrc::Inst(_)));
        let last = self.objs.src[..n_inst].last().map(|s| match *s {
            ObjSrc::Inst(i) => i,
            ObjSrc::Port(_) => unreachable!("instances come first"),
        });
        let mut todo: Vec<&(InstId, Arc<str>)> = insts
            .iter()
            .filter(|(i, _)| {
                i.raw() < design.insts.len()
                    && design.insts.is_alive(*i)
                    && last.is_none_or(|l| *i > l)
            })
            .collect();
        todo.sort_by_key(|(i, _)| *i);
        todo.dedup_by_key(|(i, _)| *i);
        // Every instance is read first: an error leaves the model.
        let mut ready = Vec::with_capacity(todo.len());
        for (inst, name) in todo {
            let MasterRef::LibCell(cell) = *design.insts.master.get(inst.raw()) else {
                continue;
            };
            let master = libs.master(cell);
            let row = inst.raw();
            if *design.insts.status.get(row) == PlaceStatus::Fixed || fixed_class(master.class) {
                continue;
            }
            let at = Point {
                x: *design.insts.x.get(row),
                y: *design.insts.y.get(row),
            };
            let orient = *design.insts.orient.get(row);
            let slots = slots_of(design, master, *inst, name)?;
            ready.push((*inst, name.clone(), master, at, orient, slots));
        }
        let mut objs = Vec::with_capacity(ready.len());
        for (inst, name, master, at, orient, slots) in ready {
            // After the instances (the new ones have higher IDs), before the ports.
            let k = self
                .objs
                .src
                .partition_point(|s| matches!(s, ObjSrc::Inst(_)));
            let (w, h) = (master.size.x, master.size.y);
            let height = if sideways(orient) { w } else { h };
            let table = &mut self.objs;
            table.src.insert(k, ObjSrc::Inst(inst));
            table.name.insert(k, name);
            table.w.insert(k, w);
            table.h.insert(k, h);
            table.movable.insert(k, true);
            table.multi_row.insert(k, height > self.rows.height);
            table.signal_pins.insert(k, signal_pins(master));
            table.at.insert(k, at);
            table.orient.insert(k, orient);
            table
                .fit
                .insert(k, row_fit(master, self.rows.height, self.rows.rail));
            let first = to_u32(self.pin_c2.len());
            let row: Vec<u32> = (0..slots.len()).map(|s| first + to_u32(s)).collect();
            for (c2, pin) in slots {
                self.pin_c2.push(c2);
                self.pin_origin.push(PinOrigin::Inst(pin));
            }
            let start = self.obj_pins.offsets[k];
            let len = to_u32(row.len());
            self.obj_pins
                .items
                .splice(start as usize..start as usize, row);
            self.obj_pins.offsets.insert(k + 1, start + len);
            for off in &mut self.obj_pins.offsets[k + 2..] {
                *off += len;
            }
            self.shift_port_pins(ports, 1);
            objs.push(k);
        }
        Ok(objs)
    }

    /// Takes the objects of the instances `insts`, added by [`PlaceModel::insert_insts`], out of
    /// the model again (for an edit that was undone; an object of the build has pins in the nets
    /// and is not taken out this way): their object rows and pin rows go, the ports move up and
    /// their pins in `ports` are renumbered. Their pin slots go when they are the last slots (an
    /// undo takes the newest objects first) and are left unread otherwise. An instance the model
    /// does not have is skipped. Cost as [`PlaceModel::insert_insts`].
    pub fn remove_insts(&mut self, insts: &[InstId], ports: &PortPins) {
        let mut objs: Vec<usize> = insts.iter().filter_map(|&i| self.obj_of(i)).collect();
        objs.sort_unstable();
        objs.dedup();
        // The last object first, so the indices of the others hold.
        for &k in objs.iter().rev() {
            let t = &mut self.objs;
            t.src.remove(k);
            t.name.remove(k);
            t.w.remove(k);
            t.h.remove(k);
            t.movable.remove(k);
            t.multi_row.remove(k);
            t.signal_pins.remove(k);
            t.at.remove(k);
            t.orient.remove(k);
            t.fit.remove(k);
            let (lo, hi) = (
                self.obj_pins.offsets[k] as usize,
                self.obj_pins.offsets[k + 1] as usize,
            );
            let gone: Vec<u32> = self.obj_pins.items.drain(lo..hi).collect();
            let len = to_u32(hi - lo);
            self.obj_pins.offsets.remove(k + 1);
            for off in &mut self.obj_pins.offsets[k + 1..] {
                *off -= len;
            }
            let tail = self.pin_c2.len().saturating_sub(gone.len());
            let mut sorted = gone;
            sorted.sort_unstable();
            if sorted
                .iter()
                .enumerate()
                .all(|(j, &s)| s as usize == tail + j)
            {
                self.pin_c2.truncate(tail);
                self.pin_origin.truncate(tail);
            }
            self.shift_port_pins(ports, -1);
        }
    }

    /// Moves the object of every pin of a port by `by` (1 after an insert before the ports, -1
    /// after a removal there). Costs the pins of the ports.
    fn shift_port_pins(&mut self, ports: &PortPins, by: i32) {
        for &i in &ports.at {
            let p = &mut self.nets.items[i as usize];
            p.obj = p.obj.wrapping_add_signed(by);
        }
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
