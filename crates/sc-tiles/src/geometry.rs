//! The projection of a design to rectangles: rows, instances, blockages, and on technology layers
//! pin shapes, I/O pins, cell obstructions, route segments and vias.
//!
//! Shapes are placed with `craft_core::geom::place_rect` (cells, LEF/DEF lower-left bounding-box
//! convention) and `turn_rect` (vias and I/O pins, about their origin). Route segments follow the
//! DEF rules of the route segment page: the default extension of a path is half its width for
//! regular wiring and 0 for special wiring, a `RECT` is itself and a `VIRTUAL` has no metal.
//! Data a projection cannot place is counted in [`Notes`], never dropped silently.

use craft_core::geom::{Dbu, Orient, Point, Rect, place_rect, sideways, turn_rect};
use craft_core::id::{InstId, LayerId, NameId, NetId};
use craft_db::library::Master;
use craft_db::library::{IoRole, MasterClass, Role};
use craft_db::route_tables::{RouteKind, Seg, SegForm, ViaRef, seg_rect};
use craft_db::route_tables::{RouteShape, RouteStatus};
use craft_db::{Cold, Design, LibSet, MasterRef, PlaceStatus};
use rayon::prelude::*;

use crate::{Kind, Layer, TechDirection, TechKind, TechLayer, kind};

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
    pub virtual_segments: u64,
    pub unknown_layer_shapes: u64,
    pub vias_without_shapes: u64,
    pub vias_without_definition: u64,
    pub vias_without_cut: u64,
    pub via_enclosures_off_the_cut: u64,
    /// Instances of a block master, drawn as macros.
    pub macro_instances: u64,
    /// Instances of pad masters (any subclass), drawn as I/O cells.
    pub pad_instances: u64,
    /// Corner cells of the I/O ring that are not pad masters (end caps with a corner subclass).
    pub io_corner_instances: u64,
    pub ring_instances: u64,
    pub cover_instances: u64,
}

impl Notes {
    /// The notes about the design itself, before those of its shapes.
    pub(crate) fn of(d: &Design) -> Notes {
        Notes {
            no_die: u64::from(d.die.is_none()),
            ..Notes::default()
        }
    }

    /// The counts of both. `no_die` is about the design, not a shape, so either has it.
    pub(crate) fn merge(mut self, o: Notes) -> Notes {
        self.no_die = self.no_die.max(o.no_die);
        self.unplaced_instances += o.unplaced_instances;
        self.module_instances += o.module_instances;
        self.missing_master += o.missing_master;
        self.missing_site += o.missing_site;
        self.missing_pin_shapes += o.missing_pin_shapes;
        self.unplaced_pins += o.unplaced_pins;
        self.unplaced_io_pins += o.unplaced_io_pins;
        self.empty_io_pin_shapes += o.empty_io_pin_shapes;
        self.coordinate_overflow += o.coordinate_overflow;
        self.virtual_segments += o.virtual_segments;
        self.unknown_layer_shapes += o.unknown_layer_shapes;
        self.vias_without_shapes += o.vias_without_shapes;
        self.vias_without_definition += o.vias_without_definition;
        self.vias_without_cut += o.vias_without_cut;
        self.via_enclosures_off_the_cut += o.via_enclosures_off_the_cut;
        self.macro_instances += o.macro_instances;
        self.pad_instances += o.pad_instances;
        self.io_corner_instances += o.io_corner_instances;
        self.ring_instances += o.ring_instances;
        self.cover_instances += o.cover_instances;
        self
    }

    /// The nonzero counts, by name, in a fixed order.
    pub(crate) fn list(&self) -> Vec<(&'static str, u64)> {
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
            ("virtual_segments", self.virtual_segments),
            ("unknown_layer_shapes", self.unknown_layer_shapes),
            ("vias_without_shapes", self.vias_without_shapes),
            ("vias_without_definition", self.vias_without_definition),
            ("vias_without_cut", self.vias_without_cut),
            (
                "via_enclosures_off_the_cut",
                self.via_enclosures_off_the_cut,
            ),
            ("macro_instances", self.macro_instances),
            ("pad_instances", self.pad_instances),
            ("io_corner_instances", self.io_corner_instances),
            ("ring_instances", self.ring_instances),
            ("cover_instances", self.cover_instances),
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

/// The rectangles of each via definition, relative to its origin, by layer index.
type ViaShapes = Option<Vec<(LayerId, Rect)>>;

struct Ctx<'a> {
    d: &'a Design,
    masters: Vec<&'a Master>,
    /// The vias of the library set, then those of the design.
    lib_vias: Vec<ViaShapes>,
    design_vias: Vec<ViaShapes>,
    /// The layers the library lists; shapes on others are noted.
    tech_count: usize,
    /// Per library layer: it is a cut layer.
    cut: Vec<bool>,
}

impl<'a> Ctx<'a> {
    /// The technology index of a layer; a layer the library does not list is noted and kept.
    fn tech(&self, layer: LayerId, notes: &mut Notes) -> u16 {
        let i = layer.index();
        if i >= self.tech_count {
            notes.unknown_layer_shapes += 1;
        }
        u16::try_from(i).unwrap_or(u16::MAX - 1).min(u16::MAX - 1)
    }

    fn master_of(&self, master: MasterRef) -> Option<&'a Master> {
        match master {
            MasterRef::LibCell(id) => self.masters.get(id.raw() as usize).copied(),
            MasterRef::Module(_) => None,
        }
    }
}

/// The chunks of the instance columns a reader holds: the pins of an instance are near it, so a
/// pass over the pins finds its instances in the last few chunks.
const INST_CHUNKS: usize = 2;

/// The columns a job reads, each through the chunks it read last ([`Column::cold`]): a pass over
/// a design opened lazily keeps none of its rows.
///
/// [`Column::cold`]: craft_db::Column::cold
struct Readers<'a> {
    inst_alive: Cold<'a, bool>,
    inst_master: Cold<'a, MasterRef>,
    inst_status: Cold<'a, PlaceStatus>,
    inst_orient: Cold<'a, Orient>,
    inst_x: Cold<'a, Dbu>,
    inst_y: Cold<'a, Dbu>,
    inst_name: Cold<'a, NameId>,
    pin_alive: Cold<'a, bool>,
    pin_inst: Cold<'a, InstId>,
    pin_port: Cold<'a, NameId>,
    seg_alive: Cold<'a, bool>,
    seg_form: Cold<'a, SegForm>,
    seg_kind: Cold<'a, RouteKind>,
    seg_width: Cold<'a, Dbu>,
    seg_net: Cold<'a, NetId>,
    seg_layer: Cold<'a, LayerId>,
    seg_a: Cold<'a, Point>,
    seg_b: Cold<'a, Point>,
    seg_ext_a: Cold<'a, Option<Dbu>>,
    seg_ext_b: Cold<'a, Option<Dbu>>,
    seg_status: Cold<'a, RouteStatus>,
    seg_shape: Cold<'a, RouteShape>,
    via_alive: Cold<'a, bool>,
    via_via: Cold<'a, ViaRef>,
    via_at: Cold<'a, Point>,
    via_orient: Cold<'a, Orient>,
    via_kind: Cold<'a, RouteKind>,
    via_net: Cold<'a, NetId>,
}

impl<'a> Readers<'a> {
    fn of(d: &'a Design) -> Self {
        Self {
            inst_alive: d.insts.alive.cold(INST_CHUNKS),
            inst_master: d.insts.master.cold(INST_CHUNKS),
            inst_status: d.insts.status.cold(INST_CHUNKS),
            inst_orient: d.insts.orient.cold(INST_CHUNKS),
            inst_x: d.insts.x.cold(INST_CHUNKS),
            inst_y: d.insts.y.cold(INST_CHUNKS),
            inst_name: d.inst_local_ids(INST_CHUNKS),
            pin_alive: d.pins.alive.cold(1),
            pin_inst: d.pins.inst.cold(1),
            pin_port: d.pins.port.cold(1),
            seg_alive: d.segs.alive.cold(1),
            seg_form: d.segs.form.cold(1),
            seg_kind: d.segs.kind.cold(1),
            seg_width: d.segs.width.cold(1),
            seg_net: d.segs.net.cold(1),
            seg_layer: d.segs.layer.cold(1),
            seg_a: d.segs.a.cold(1),
            seg_b: d.segs.b.cold(1),
            seg_ext_a: d.segs.ext_a.cold(1),
            seg_ext_b: d.segs.ext_b.cold(1),
            seg_status: d.segs.status.cold(1),
            seg_shape: d.segs.shape.cold(1),
            via_alive: d.vias.alive.cold(1),
            via_via: d.vias.via.cold(1),
            via_at: d.vias.at.cold(1),
            via_orient: d.vias.orient.cold(1),
            via_kind: d.vias.kind.cold(1),
            via_net: d.vias.net.cold(1),
        }
    }
}

/// The rectangles of every via definition: the library vias, then the vias of the design.
fn via_shapes(d: &Design, libs: Option<&LibSet>) -> (Vec<ViaShapes>, Vec<ViaShapes>) {
    let keep = |shapes: Vec<(LayerId, Rect)>| (!shapes.is_empty()).then_some(shapes);
    let lib = libs
        .map(|l| {
            l.vias()
                .iter()
                .map(|v| keep(v.shapes.iter().map(|s| (s.layer, s.rect)).collect()))
                .collect()
        })
        .unwrap_or_default();
    let design = (0..d.via_defs.len())
        .map(|i| {
            d.via_defs
                .shapes_of(i)
                .and_then(|r| keep(r.iter().map(|s| (s.layer, s.rect)).collect()))
        })
        .collect();
    (lib, design)
}

fn ranges(n: u32) -> Vec<(u32, u32)> {
    (0..n.div_ceil(CHUNK))
        .map(|i| (i * CHUNK, ((i + 1) * CHUNK).min(n)))
        .collect()
}

fn context(d: &Design) -> Ctx<'_> {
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
    let libs = d.libs.as_deref();
    let (lib_vias, design_vias) = via_shapes(d, libs);
    Ctx {
        d,
        masters,
        lib_vias,
        design_vias,
        tech_count: libs.map_or(0, |l| l.layers().len()),
        cut: libs.map_or_else(Vec::new, |l| {
            l.layers()
                .iter()
                .map(|l| l.kind == craft_db::library::LayerKind::Cut)
                .collect()
        }),
    }
}

/// A range of rows of one table of the design.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Job {
    table: u8,
    from: u32,
    to: u32,
}

/// The rectangles [`Shapes::each`] hands on at once, at least (the rows of one object stay
/// together, so a slice may be longer).
const SLICE: usize = 1 << 12;

/// The shapes of a design as jobs of a bounded number of rows, so that a reader sees every
/// rectangle once and holds only what it keeps.
pub(crate) struct Shapes<'a> {
    ctx: Ctx<'a>,
    /// The jobs, in the order of the tables and their rows.
    pub(crate) jobs: Vec<Job>,
}

impl<'a> Shapes<'a> {
    /// The shapes of `d`.
    pub(crate) fn of(d: &'a Design) -> Shapes<'a> {
        let mut jobs = Vec::new();
        for (table, n) in [
            (0u8, d.rows.len()),
            (1, d.insts.len()),
            (2, d.pins.len()),
            (3, d.io_pins.len()),
            (4, d.blockages.len()),
            (5, d.segs.len()),
            (6, d.vias.len()),
        ] {
            jobs.extend(
                ranges(n)
                    .into_iter()
                    .map(|(from, to)| Job { table, from, to }),
            );
        }
        Shapes {
            ctx: context(d),
            jobs,
        }
    }

    /// The rectangles of the rows of `job`, in order: `row` is called after each row with all the
    /// rectangles it has not taken yet.
    fn rows(&self, job: Job, out: &mut Vec<Leaf>, mut row: impl FnMut(&mut Vec<Leaf>)) -> Notes {
        let (c, mut notes) = (&self.ctx, Notes::default());
        let mut r = Readers::of(c.d);
        for i in job.from..job.to {
            match job.table {
                0 => self::row(c, i, out, &mut notes),
                1 => instance(c, &mut r, i, out, &mut notes),
                2 => pin(c, &mut r, i, out, &mut notes),
                3 => io_pin(c, i, out, &mut notes),
                4 => blockage(c.d, i, out, &mut notes),
                5 => segment(c, &mut r, i, out, &mut notes),
                _ => via(c, &mut r, i, out, &mut notes),
            }
            row(out);
        }
        notes
    }

    /// Gives `sink` the rectangles of `job` in slices of about [`SLICE`] and returns the notes.
    pub(crate) fn each(&self, job: Job, mut sink: impl FnMut(&[Leaf])) -> Notes {
        let mut held = Vec::with_capacity(SLICE);
        let notes = self.rows(job, &mut held, |held| {
            if held.len() >= SLICE {
                sink(held);
                held.clear();
            }
        });
        if !held.is_empty() {
            sink(&held);
        }
        notes
    }
}

/// Every leaf of the design and the notes. Chunks run in parallel and join in order.
pub(crate) fn enumerate(d: &Design) -> (Vec<Leaf>, Notes) {
    let shapes = Shapes::of(d);
    let parts: Vec<(Vec<Leaf>, Notes)> = shapes
        .jobs
        .par_iter()
        .map(|&job| {
            let mut out = Vec::new();
            let notes = shapes.rows(job, &mut out, |_| {});
            (out, notes)
        })
        .collect();
    let mut leaves = Vec::with_capacity(parts.iter().map(|p| p.0.len()).sum());
    let mut notes = Notes::of(d);
    for (l, n) in parts {
        leaves.extend(l);
        notes = notes.merge(n);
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
        Layer::ROWS,
        kind::object(kind::ROW, row),
        rect,
        u32::MAX,
    );
}

fn instance(c: &Ctx<'_>, r: &mut Readers<'_>, id: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    if !*r.inst_alive.get(id) {
        return;
    }
    if matches!(*r.inst_master.get(id), MasterRef::Module(_)) {
        notes.module_instances += 1;
        return;
    }
    if *r.inst_status.get(id) == PlaceStatus::Unplaced {
        notes.unplaced_instances += 1;
        return;
    }
    let Some(master) = c.master_of(*r.inst_master.get(id)) else {
        notes.missing_master += 1;
        return;
    };
    let size = if sideways(*r.inst_orient.get(id)) {
        Point {
            x: master.size.y,
            y: master.size.x,
        }
    } else {
        master.size
    };
    let (x, y) = (i64::from(*r.inst_x.get(id)), i64::from(*r.inst_y.get(id)));
    let rect = rect64([x, y, x + i64::from(size.x), y + i64::from(size.y)]);
    // A block master (LEF CLASS BLOCK with any subclass) is a macro. An I/O cell is an instance of
    // a pad master (LEF CLASS PAD with any subclass: input, output, inout, power, spacer, area
    // I/O) or a corner cell of the I/O ring (the library's I/O role decides it: an end cap with a
    // corner subclass). Rings and covers stay instances (the I/O roles name a cover only as a
    // bump or a bond pad, which are not cells of the ring); all are counted.
    let layer = match master.class {
        MasterClass::Block => {
            notes.macro_instances += 1;
            Layer::MACROS
        }
        MasterClass::Pad => {
            notes.pad_instances += 1;
            Layer::IO_CELLS
        }
        _ if master.io_role() == Some(Role::Decided(IoRole::Corner)) => {
            notes.io_corner_instances += 1;
            Layer::IO_CELLS
        }
        MasterClass::Ring => {
            notes.ring_instances += 1;
            Layer::INSTANCES
        }
        MasterClass::Cover => {
            notes.cover_instances += 1;
            Layer::INSTANCES
        }
        _ => Layer::INSTANCES,
    };
    push(
        out,
        notes,
        layer,
        kind::object(kind::INSTANCE, id),
        rect,
        r.inst_name.get(id).raw(),
    );
    let at = Point {
        x: *r.inst_x.get(id),
        y: *r.inst_y.get(id),
    };
    let orient = *r.inst_orient.get(id);
    for shape in &master.obstructions {
        let rect = place_rect(shape.rect, master.size, orient, at).map(rect_of);
        let layer = Layer::on(Kind::Obstructions, c.tech(shape.layer, notes));
        push(
            out,
            notes,
            layer,
            kind::object(kind::OBSTRUCTION, 0),
            rect,
            u32::MAX,
        );
    }
}

fn pin(c: &Ctx<'_>, r: &mut Readers<'_>, pin: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    if !*r.pin_alive.get(pin) {
        return;
    }
    let inst = r.pin_inst.get(pin).raw();
    if inst >= c.d.insts.len() || !*r.inst_alive.get(inst) {
        return;
    }
    if *r.inst_status.get(inst) == PlaceStatus::Unplaced {
        notes.unplaced_pins += 1;
        return;
    }
    let master_ref = *r.inst_master.get(inst);
    let Some(master) = c.master_of(master_ref) else {
        if !matches!(master_ref, MasterRef::Module(_)) {
            notes.missing_master += 1;
        }
        return;
    };
    let name: &str = c.d.names.get(r.pin_port.get(pin).raw());
    let Some(port) = master
        .pins
        .iter()
        .find(|p| p.name == name && !p.shapes.is_empty())
    else {
        notes.missing_pin_shapes += 1;
        return;
    };
    let origin = Point {
        x: *r.inst_x.get(inst),
        y: *r.inst_y.get(inst),
    };
    let orient = *r.inst_orient.get(inst);
    for shape in &port.shapes {
        let rect = place_rect(shape.rect, master.size, orient, origin).map(rect_of);
        let layer = Layer::on(Kind::Pins, c.tech(shape.layer, notes));
        push(
            out,
            notes,
            layer,
            kind::object(kind::PIN, pin),
            rect,
            u32::MAX,
        );
    }
}

fn io_pin(c: &Ctx<'_>, pin: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    let d = c.d;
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
    let rect = turn_rect(shape, *d.io_pins.orient.get(pin), *d.io_pins.at.get(pin)).map(rect_of);
    // A pin without a layer is kept on no technology layer.
    let tech = d
        .io_pins
        .layer_of(craft_core::id::IoPinId::new(pin))
        .map_or(Layer::NONE, |l| c.tech(l, notes));
    push(
        out,
        notes,
        Layer::on(Kind::IoPins, tech),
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
        Layer::BLOCKAGES,
        kind::object(kind::BLOCKAGE, id),
        Some([r.lo.x, r.lo.y, r.hi.x, r.hi.y]),
        u32::MAX,
    );
}

/// The rectangle as the DBU array of a leaf.
fn rect_of(r: Rect) -> [i32; 4] {
    [r.lo.x, r.lo.y, r.hi.x, r.hi.y]
}

/// A route segment as the metal of a wire: its rectangle on its layer, the net as its object.
fn segment(c: &Ctx<'_>, r: &mut Readers<'_>, row: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    if !*r.seg_alive.get(row) {
        return;
    }
    let form = *r.seg_form.get(row);
    if form == SegForm::Virtual {
        notes.virtual_segments += 1;
        return;
    }
    let kind_of = *r.seg_kind.get(row);
    let width = *r.seg_width.get(row);
    // The DEF default extension: half the width of regular wiring, none of special wiring.
    let half = if kind_of == RouteKind::Regular {
        width / 2
    } else {
        0
    };
    let seg = Seg {
        mask: None,
        net: *r.seg_net.get(row),
        layer: *r.seg_layer.get(row),
        a: *r.seg_a.get(row),
        b: *r.seg_b.get(row),
        width,
        ext_a: Some(r.seg_ext_a.get(row).unwrap_or(half)),
        ext_b: Some(r.seg_ext_b.get(row).unwrap_or(half)),
        kind: kind_of,
        status: *r.seg_status.get(row),
        shape: *r.seg_shape.get(row),
        form,
    };
    let object = if kind_of == RouteKind::Special {
        kind::SPECIAL_WIRE
    } else {
        kind::WIRE
    };
    let layer = Layer::on(
        if kind_of == RouteKind::Special {
            Kind::SpecialWires
        } else {
            Kind::Wires
        },
        c.tech(seg.layer, notes),
    );
    push(
        out,
        notes,
        layer,
        kind::object(object, seg.net.raw()),
        seg_rect(&seg).map(rect_of),
        u32::MAX,
    );
}

/// A via as its rectangles on the layers of its definition, turned about its origin.
fn via(c: &Ctx<'_>, r: &mut Readers<'_>, row: u32, out: &mut Vec<Leaf>, notes: &mut Notes) {
    if !*r.via_alive.get(row) {
        return;
    }
    let found = match *r.via_via.get(row) {
        ViaRef::Lib(i) => c.lib_vias.get(i as usize),
        ViaRef::Design(id) => c.design_vias.get(id.raw() as usize),
    };
    let shapes = match found {
        // The definition does not exist.
        None => {
            notes.vias_without_definition += 1;
            return;
        }
        // It exists and has no rectangles.
        Some(None) => {
            notes.vias_without_shapes += 1;
            return;
        }
        Some(Some(shapes)) => shapes,
    };
    let (at, orient) = (*r.via_at.get(row), *r.via_orient.get(row));
    let special = *r.via_kind.get(row) == RouteKind::Special;
    let object = if special {
        kind::SPECIAL_VIA
    } else {
        kind::VIA
    };
    // Special wiring has its own kinds, so it has its own rasters at coarse levels and a client
    // can switch it apart from the regular wiring at every level.
    let kind_of = |regular: Kind| if special { regular.special() } else { regular };
    // A via is in the group of its cut layer (the first cut layer of its definition). A shape on
    // a layer below the cut is an enclosure below, on a layer above it an enclosure above, even
    // when the layer is not the one next to the cut (that is noted).
    let is_cut = |l: LayerId| c.cut.get(l.index()).copied().unwrap_or(false);
    let Some(cut) = shapes.iter().map(|s| s.0).find(|l| is_cut(*l)) else {
        notes.vias_without_cut += 1;
        return;
    };
    let cut_tech = c.tech(cut, notes);
    for &(layer, rect) in shapes {
        let tech = c.tech(layer, notes);
        let layer = if is_cut(layer) {
            Layer::on(kind_of(Kind::Vias), tech)
        } else {
            let kind = kind_of(if tech < cut_tech {
                Kind::ViaBelow
            } else {
                Kind::ViaAbove
            });
            if tech.abs_diff(cut_tech) != 1 {
                notes.via_enclosures_off_the_cut += 1;
            }
            Layer::on(kind, cut_tech)
        };
        push(
            out,
            notes,
            layer,
            kind::object(object, r.via_net.get(row).raw()),
            turn_rect(rect, orient, at).map(rect_of),
            u32::MAX,
        );
    }
}

/// The technology layers of the archive: those of the library in order, then one named `L<index>`
/// for each index below `min_len` that the library does not list (shapes refer to it by index).
pub(crate) fn tech_table(d: &Design, min_len: usize) -> Vec<TechLayer> {
    use craft_db::library::{Direction, LayerKind};
    let mut out: Vec<TechLayer> = d
        .libs
        .as_deref()
        .map(|l| {
            l.layers()
                .iter()
                .map(|l| TechLayer {
                    name: l.name.clone(),
                    kind: match l.kind {
                        LayerKind::Routing => TechKind::Routing,
                        LayerKind::Cut => TechKind::Cut,
                        _ => TechKind::Other,
                    },
                    direction: match l.direction {
                        Some(Direction::Horizontal) => TechDirection::Horizontal,
                        Some(Direction::Vertical) => TechDirection::Vertical,
                        _ => TechDirection::None,
                    },
                })
                .collect()
        })
        .unwrap_or_default();
    for i in out.len()..min_len {
        out.push(TechLayer {
            name: format!("L{i}"),
            kind: TechKind::Other,
            direction: TechDirection::None,
        });
    }
    out
}

/// One rectangle of the wiring of a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetShape {
    /// The layer, as in the tiles: a wire is on `Wires`, a via cut on `Vias`, its enclosures on
    /// `ViaBelow` and `ViaAbove` (the technology index is that of the cut).
    pub layer: Layer,
    /// True for special wiring.
    pub special: bool,
    /// `[x0, y0, x1, y1]` in DBU.
    pub rect: [i32; 4],
}

/// The wiring shapes of a net that touch `window` (all when `None`): wires in segment order,
/// then vias in via order, each via as its rectangles in the order of its definition. These are
/// the rectangles of the tiles: the same expansion, run on the rows of the net.
///
/// At most `limit` are returned; the flag is true when more matched. This finds the rows of the
/// net by reading the net column of every segment and via, so its cost grows with the design;
/// [`net_shapes_rows`] takes the rows from an index.
#[must_use]
pub fn net_shapes(
    d: &Design,
    net: u32,
    window: Option<[i32; 4]>,
    limit: usize,
) -> (Vec<NetShape>, bool) {
    let segs: Vec<u32> = (0..d.segs.len())
        .filter(|&row| d.segs.net.get(row).raw() == net)
        .collect();
    let vias: Vec<u32> = (0..d.vias.len())
        .filter(|&row| d.vias.net.get(row).raw() == net)
        .collect();
    net_shapes_rows(d, &segs, &vias, window, limit)
}

/// False only when the metal of segment `row` cannot touch `w`: its raw end points grown by the
/// width and the largest extension. A cheap test before the expansion; it may say true for a
/// segment that does not touch (the exact test follows).
fn seg_may_hit(design: &Design, row: u32, window: [i32; 4]) -> bool {
    let segs = &design.segs;
    let (from, to) = (*segs.a.get(row), *segs.b.get(row));
    let width = i64::from(*segs.width.get(row));
    let reach = |e: Option<i32>| e.map_or(width / 2, i64::from);
    let margin = width
        + reach(*segs.ext_a.get(row))
            .max(reach(*segs.ext_b.get(row)))
            .max(0)
        + 1;
    let x_lo = i64::from(from.x.min(to.x)) - margin;
    let x_hi = i64::from(from.x.max(to.x)) + margin;
    let y_lo = i64::from(from.y.min(to.y)) - margin;
    let y_hi = i64::from(from.y.max(to.y)) + margin;
    x_lo <= i64::from(window[2])
        && x_hi >= i64::from(window[0])
        && y_lo <= i64::from(window[3])
        && y_hi >= i64::from(window[1])
}

/// False only when no rectangle of via `row` can touch `w`: its origin, grown by the largest
/// coordinate of its definition (a turn keeps the distance from the origin). A cheap test.
fn via_may_hit(ctx: &Ctx<'_>, row: u32, window: [i32; 4]) -> bool {
    let vias = &ctx.d.vias;
    let found = match *vias.via.get(row) {
        ViaRef::Lib(i) => ctx.lib_vias.get(i as usize),
        ViaRef::Design(id) => ctx.design_vias.get(id.raw() as usize),
    };
    let Some(Some(shapes)) = found else {
        // The expansion notes it and gives nothing.
        return true;
    };
    let reach = shapes
        .iter()
        .flat_map(|(_, r)| [r.lo.x, r.lo.y, r.hi.x, r.hi.y])
        .map(|coord| i64::from(coord).abs())
        .max()
        .unwrap_or(0);
    let at = *vias.at.get(row);
    i64::from(at.x) - reach <= i64::from(window[2])
        && i64::from(at.x) + reach >= i64::from(window[0])
        && i64::from(at.y) - reach <= i64::from(window[3])
        && i64::from(at.y) + reach >= i64::from(window[1])
}

/// As [`net_shapes`], for a net whose segment rows and via rows are given (ascending). The cost
/// is the rows given, up to the cut.
#[must_use]
pub fn net_shapes_rows(
    d: &Design,
    segs: &[u32],
    vias: &[u32],
    window: Option<[i32; 4]>,
    limit: usize,
) -> (Vec<NetShape>, bool) {
    let ctx = context(d);
    let hit = |r: &[i32; 4]| {
        window.is_none_or(|w| r[0] <= w[2] && r[2] >= w[0] && r[1] <= w[3] && r[3] >= w[1])
    };
    let mut out: Vec<NetShape> = Vec::new();
    let mut leaves: Vec<Leaf> = Vec::new();
    let mut notes = Notes::default();
    // True when a matching shape does not fit the limit.
    let take = |leaves: &mut Vec<Leaf>, out: &mut Vec<NetShape>| {
        for l in leaves.drain(..) {
            if !hit(&l.rect) {
                continue;
            }
            if out.len() == limit {
                return true;
            }
            let tag = l.object >> 56;
            out.push(NetShape {
                layer: l.layer,
                special: tag == kind::SPECIAL_WIRE || tag == kind::SPECIAL_VIA,
                rect: l.rect,
            });
        }
        false
    };
    let mut r = Readers::of(d);
    for &row in segs {
        if window.is_some_and(|win| !seg_may_hit(d, row, win)) {
            continue;
        }
        segment(&ctx, &mut r, row, &mut leaves, &mut notes);
        if take(&mut leaves, &mut out) {
            return (out, true);
        }
    }
    for &row in vias {
        if window.is_some_and(|win| !via_may_hit(&ctx, row, win)) {
            continue;
        }
        via(&ctx, &mut r, row, &mut leaves, &mut notes);
        if take(&mut leaves, &mut out) {
            return (out, true);
        }
    }
    (out, false)
}

/// The names of the technology layers, by technology index.
#[must_use]
pub fn tech_names(d: &Design) -> Vec<String> {
    tech_table(d, 0).into_iter().map(|t| t.name).collect()
}
