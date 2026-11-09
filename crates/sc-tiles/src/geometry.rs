//! The projection of a design to rectangles: rows, instances, pin shapes, I/O pins, blockages.
//!
//! The orientation transform follows the LEF/DEF lower-left bounding-box convention. Data a
//! projection cannot place is counted in [`Notes`], never dropped silently.

use rayon::prelude::*;
use sc_core::geom::{Orient, Point, Rect, sideways};
use sc_db::library::Master;
use sc_db::{Design, MasterRef, PlaceStatus};

use crate::{Layer, kind};

/// One rectangle of a layer, with the name of its object for labels.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Leaf {
    pub layer: Layer,
    pub object: u64,
    pub rect: [i32; 4],
    /// Name id for instances (a label is made at the lower-left tile), else `u32::MAX`.
    pub name: u32,
}

/// Counts of data that has no geometry.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Notes {
    pub no_die: u64,
    pub unplaced_instances: u64,
    pub module_instances: u64,
    pub missing_master: u64,
    pub missing_site: u64,
    pub missing_pin_shapes: u64,
    pub unplaced_pins: u64,
    pub unplaced_io_pins: u64,
    pub empty_io_pin_shapes: u64,
    pub coordinate_overflow: u64,
}

impl Notes {
    fn merge(mut self, o: Notes) -> Notes {
        self.unplaced_instances += o.unplaced_instances;
        self.module_instances += o.module_instances;
        self.missing_master += o.missing_master;
        self.missing_site += o.missing_site;
        self.missing_pin_shapes += o.missing_pin_shapes;
        self.unplaced_pins += o.unplaced_pins;
        self.unplaced_io_pins += o.unplaced_io_pins;
        self.empty_io_pin_shapes += o.empty_io_pin_shapes;
        self.coordinate_overflow += o.coordinate_overflow;
        self
    }

    /// The nonzero counts, by name, in a fixed order.
    pub fn list(&self) -> Vec<(&'static str, u64)> {
        [
            ("no_die", self.no_die),
            ("unplaced_instances", self.unplaced_instances),
            ("module_instances", self.module_instances),
            ("missing_master", self.missing_master),
            ("missing_site", self.missing_site),
            ("missing_pin_shapes", self.missing_pin_shapes),
            ("unplaced_pins", self.unplaced_pins),
            ("unplaced_io_pins", self.unplaced_io_pins),
            ("empty_io_pin_shapes", self.empty_io_pin_shapes),
            ("coordinate_overflow", self.coordinate_overflow),
        ]
        .into_iter()
        .filter(|n| n.1 > 0)
        .collect()
    }
}

const CHUNK: u32 = 1 << 16;

fn rect64(c: [i64; 4]) -> Option<[i32; 4]> {
    Some([
        i32::try_from(c[0]).ok()?,
        i32::try_from(c[1]).ok()?,
        i32::try_from(c[2]).ok()?,
        i32::try_from(c[3]).ok()?,
    ])
}

fn oriented(rect: Rect, size: Point, origin: Point, orient: Orient) -> Option<[i32; 4]> {
    let transform = |point: Point| {
        let x = i64::from(point.x);
        let y = i64::from(point.y);
        let w = i64::from(size.x);
        let h = i64::from(size.y);
        let [x, y] = match orient {
            Orient::N => [x, y],
            Orient::S => [w - x, h - y],
            Orient::E => [y, w - x],
            Orient::W => [h - y, x],
            Orient::FN => [w - x, y],
            Orient::FS => [x, h - y],
            Orient::FE => [h - y, w - x],
            Orient::FW => [y, x],
        };
        [x + i64::from(origin.x), y + i64::from(origin.y)]
    };
    let a = transform(rect.lo);
    let b = transform(rect.hi);
    rect64([
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[0].max(b[0]),
        a[1].max(b[1]),
    ])
}

struct Ctx<'a> {
    d: &'a Design,
    masters: Vec<&'a Master>,
}

impl<'a> Ctx<'a> {
    fn master(&self, inst: u32) -> Option<&'a Master> {
        match *self.d.insts.master.get(inst) {
            MasterRef::LibCell(id) => self.masters.get(id.raw() as usize).copied(),
            MasterRef::Module(_) => None,
        }
    }
}

fn ranges(n: u32) -> Vec<(u32, u32)> {
    (0..n.div_ceil(CHUNK))
        .map(|i| (i * CHUNK, ((i + 1) * CHUNK).min(n)))
        .collect()
}

/// Every leaf of the design and the notes. Chunks run in parallel and join in order.
pub(crate) fn enumerate(d: &Design) -> (Vec<Leaf>, Notes) {
    let masters: Vec<&Master> = d
        .libs
        .as_ref()
        .map(|l| {
            l.libs
                .iter()
                .flat_map(|l| l.library.masters.iter())
                .collect()
        })
        .unwrap_or_default();
    let ctx = Ctx { d, masters };
    let mut jobs: Vec<(u8, u32, u32)> = Vec::new();
    for (tag, n) in [
        (0u8, d.rows.len()),
        (1, d.insts.len()),
        (2, d.pins.len()),
        (3, d.io_pins.len()),
        (4, d.blockages.len()),
    ] {
        jobs.extend(ranges(n).into_iter().map(|(a, b)| (tag, a, b)));
    }
    let parts: Vec<(Vec<Leaf>, Notes)> = jobs
        .par_iter()
        .map(|&(tag, a, b)| {
            let mut out = Vec::new();
            let mut notes = Notes::default();
            for i in a..b {
                match tag {
                    0 => row(&ctx, i, &mut out, &mut notes),
                    1 => instance(&ctx, i, &mut out, &mut notes),
                    2 => pin(&ctx, i, &mut out, &mut notes),
                    3 => io_pin(d, i, &mut out, &mut notes),
                    _ => blockage(d, i, &mut out, &mut notes),
                }
            }
            (out, notes)
        })
        .collect();
    let mut leaves = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
    let mut notes = Notes::default();
    for (l, n) in parts {
        leaves.extend(l);
        notes = notes.merge(n);
    }
    if d.die.is_none() {
        notes.no_die = 1;
    }
    (leaves, notes)
}

fn push(
    out: &mut Vec<Leaf>,
    notes: &mut Notes,
    layer: Layer,
    object: u64,
    rect: Option<[i32; 4]>,
    name: u32,
) {
    match rect {
        Some(rect) => out.push(Leaf {
            layer,
            object,
            rect,
            name,
        }),
        None => notes.coordinate_overflow += 1,
    }
}

fn row(c: &Ctx<'_>, row: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    let d = c.d;
    if !*d.rows.alive.get(row) {
        return;
    }
    let count = *d.rows.count.get(row);
    if count == 0 {
        return;
    }
    let name: &str = d.names.get(d.rows.site.get(row).raw());
    let site = d
        .libs
        .as_ref()
        .and_then(|l| l.sites().iter().find(|s| s.name == name));
    let Some(site) = site else {
        notes.missing_site += 1;
        return;
    };
    let origin = *d.rows.origin.get(row);
    let step = *d.rows.step.get(row);
    let extent = if sideways(*d.rows.orient.get(row)) {
        Point {
            x: site.size.y,
            y: site.size.x,
        }
    } else {
        site.size
    };
    let dx = i64::from(count - 1) * i64::from(step.x);
    let dy = i64::from(count - 1) * i64::from(step.y);
    let rect = rect64([
        i64::from(origin.x) + dx.min(0),
        i64::from(origin.y) + dy.min(0),
        i64::from(origin.x) + dx.max(0) + i64::from(extent.x),
        i64::from(origin.y) + dy.max(0) + i64::from(extent.y),
    ]);
    push(
        out,
        notes,
        Layer::Rows,
        kind::object(kind::ROW, row),
        rect,
        u32::MAX,
    );
}

fn instance(c: &Ctx<'_>, id: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    let d = c.d;
    if !*d.insts.alive.get(id) {
        return;
    }
    if matches!(*d.insts.master.get(id), MasterRef::Module(_)) {
        notes.module_instances += 1;
        return;
    }
    if *d.insts.status.get(id) == PlaceStatus::Unplaced {
        notes.unplaced_instances += 1;
        return;
    }
    let Some(master) = c.master(id) else {
        notes.missing_master += 1;
        return;
    };
    let size = if sideways(*d.insts.orient.get(id)) {
        Point {
            x: master.size.y,
            y: master.size.x,
        }
    } else {
        master.size
    };
    let (x, y) = (i64::from(*d.insts.x.get(id)), i64::from(*d.insts.y.get(id)));
    let rect = rect64([x, y, x + i64::from(size.x), y + i64::from(size.y)]);
    push(
        out,
        notes,
        Layer::Instances,
        kind::object(kind::INSTANCE, id),
        rect,
        d.insts.name.get(id).raw(),
    );
}

fn pin(c: &Ctx<'_>, pin: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    let d = c.d;
    if !*d.pins.alive.get(pin) {
        return;
    }
    let inst = d.pins.inst.get(pin).raw();
    if inst >= d.insts.len() || !*d.insts.alive.get(inst) {
        return;
    }
    if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
        notes.unplaced_pins += 1;
        return;
    }
    let Some(master) = c.master(inst) else {
        if !matches!(*d.insts.master.get(inst), MasterRef::Module(_)) {
            notes.missing_master += 1;
        }
        return;
    };
    let name: &str = d.names.get(d.pins.port.get(pin).raw());
    let Some(port) = master
        .pins
        .iter()
        .find(|p| p.name == name && !p.shapes.is_empty())
    else {
        notes.missing_pin_shapes += 1;
        return;
    };
    let origin = Point {
        x: *d.insts.x.get(inst),
        y: *d.insts.y.get(inst),
    };
    let orient = *d.insts.orient.get(inst);
    for shape in &port.shapes {
        let rect = oriented(shape.rect, master.size, origin, orient);
        push(
            out,
            notes,
            Layer::Pins,
            kind::object(kind::PIN, pin),
            rect,
            u32::MAX,
        );
    }
}

fn io_pin(d: &Design, pin: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    if !*d.io_pins.alive.get(pin) {
        return;
    }
    if *d.io_pins.status.get(pin) == PlaceStatus::Unplaced {
        notes.unplaced_io_pins += 1;
        return;
    }
    let shape = *d.io_pins.shape.get(pin);
    if shape.lo.x == shape.hi.x || shape.lo.y == shape.hi.y {
        notes.empty_io_pin_shapes += 1;
        return;
    }
    let rect = oriented(
        shape,
        Point::default(),
        *d.io_pins.at.get(pin),
        *d.io_pins.orient.get(pin),
    );
    push(
        out,
        notes,
        Layer::IoPins,
        kind::object(kind::IO_PIN, pin),
        rect,
        u32::MAX,
    );
}

fn blockage(d: &Design, id: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    if !*d.blockages.alive.get(id) {
        return;
    }
    let r = *d.blockages.rect.get(id);
    push(
        out,
        notes,
        Layer::Blockages,
        kind::object(kind::BLOCKAGE, id),
        Some([r.lo.x, r.lo.y, r.hi.x, r.hi.y]),
        u32::MAX,
    );
}
