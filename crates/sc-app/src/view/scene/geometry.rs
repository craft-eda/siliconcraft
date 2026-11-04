use super::{Leaf, charge, coordinates, exhausted};
use sc_core::geom::{Orient, Point, Rect, sideways};
use sc_db::{Design, MasterRef, PlaceStatus, library::Master};
use sc_kernel::Job;
use sc_view::{ObjectId, ObjectKind, error::ViewError, request::LayerKind};

pub(super) const LAYERS: [LayerKind; LayerKind::COUNT] = LayerKind::ALL;
pub(super) const REASONS: [&str; 11] = [
    "die is absent",
    "exact core is not stored",
    "library or master is unavailable",
    "site is unavailable",
    "unplaced objects have no geometry",
    "pin shapes are unavailable",
    "logical connections are unavailable",
    "density is unavailable",
    "labels require lod 3",
    "physical geometry is unsupported",
    "technology-bearing geometry requires lod 2 or 3",
];
const MISSING_LIBRARY: u16 = 1 << 2;
const UNPLACED: u16 = 1 << 4;
const MISSING_SHAPES: u16 = 1 << 5;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Availability {
    pub reasons: [u16; LayerKind::COUNT],
    pub represented: [bool; LayerKind::COUNT],
    pub technology: [bool; LayerKind::COUNT],
    pub nontechnology: [bool; LayerKind::COUNT],
}
impl Availability {
    fn omit(&mut self, layer: LayerKind, reason: u16) {
        self.reasons[layer.tag() as usize - 1] |= reason;
    }
    fn represented(&mut self, layer: LayerKind) {
        self.represented[layer.tag() as usize - 1] = true;
    }
}

struct Projection<'a, F> {
    design: &'a Design,
    job: &'a Job,
    emit: F,
    availability: Availability,
}
impl<'a, F: FnMut(Leaf) -> Result<(), ViewError>> Projection<'a, F> {
    fn add(
        &mut self,
        layer: LayerKind,
        object: Option<ObjectId>,
        rect: Rect,
        shape: usize,
    ) -> Result<(), ViewError> {
        self.add_technology(layer, object, rect, shape, None)
    }
    fn add_technology(
        &mut self,
        layer: LayerKind,
        object: Option<ObjectId>,
        rect: Rect,
        shape: usize,
        technology: Option<u32>,
    ) -> Result<(), ViewError> {
        charge(self.job, 1)?;
        if let Some(id) = technology
            && self
                .design
                .libs
                .as_ref()
                .is_none_or(|libs| id as usize >= libs.layers().len())
        {
            self.availability.omit(layer, MISSING_LIBRARY);
            return Ok(());
        }
        self.availability.represented(layer);
        if technology.is_some() {
            self.availability.technology[layer.tag() as usize - 1] = true;
        } else {
            self.availability.nontechnology[layer.tag() as usize - 1] = true;
        }
        (self.emit)(Leaf {
            layer,
            object,
            coordinates: coordinates(rect),
            shape,
            technology,
        })
    }
    fn master(&self, inst: u32) -> Result<Option<&'a Master>, ViewError> {
        let d = self.design;
        let MasterRef::LibCell(id) = *d.insts.master.get(inst) else {
            return Ok(None);
        };
        let Some(libs) = &d.libs else {
            return Ok(None);
        };
        let mut rest = id.raw() as usize;
        for lib in &libs.libs {
            charge(self.job, 1)?;
            if rest < lib.library.masters.len() {
                return Ok(Some(&lib.library.masters[rest]));
            }
            rest -= lib.library.masters.len();
        }
        Ok(None)
    }
    fn instance_box(&self, inst: u32) -> Result<Option<Rect>, ViewError> {
        let Some(master) = self.master(inst)? else {
            return Ok(None);
        };
        let size = master.size;
        let d = self.design;
        let orient = *d.insts.orient.get(inst);
        let size = if sideways(orient) {
            Point {
                x: size.y,
                y: size.x,
            }
        } else {
            size
        };
        let x = *d.insts.x.get(inst);
        let y = *d.insts.y.get(inst);
        Ok(Some(rect64([
            i64::from(x),
            i64::from(y),
            i64::from(x) + i64::from(size.x),
            i64::from(y) + i64::from(size.y),
        ])?))
    }
    fn instances(&mut self) -> Result<(), ViewError> {
        for id in 0..self.design.insts.len() {
            charge(self.job, 1)?;
            if !*self.design.insts.alive.get(id) {
                continue;
            }
            let missing = if *self.design.insts.status.get(id) == PlaceStatus::Unplaced {
                UNPLACED
            } else {
                0
            };
            let rect = if missing == 0 {
                self.instance_box(id)?
            } else {
                None
            };
            if let Some(rect) = rect {
                let object = Some(ObjectId {
                    kind: ObjectKind::Instance,
                    raw: id,
                });
                self.add(LayerKind::Instances, object, rect, 0)?;
                self.add(LayerKind::Labels, object, rect, 0)?;
            } else {
                let reason = if missing == 0 {
                    MISSING_LIBRARY
                } else {
                    missing
                };
                self.availability.omit(LayerKind::Instances, reason);
                self.availability.omit(LayerKind::Labels, reason);
            }
        }
        Ok(())
    }
    fn pins(&mut self) -> Result<(), ViewError> {
        let d = self.design;
        for pin in 0..d.pins.len() {
            charge(self.job, 1)?;
            if !*d.pins.alive.get(pin) {
                continue;
            }
            let inst = d.pins.inst.get(pin).raw();
            if inst >= d.insts.len() || !*d.insts.alive.get(inst) {
                continue;
            }
            if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
                self.availability.omit(LayerKind::Pins, UNPLACED);
                continue;
            }
            let Some(master) = self.master(inst)? else {
                self.availability.omit(LayerKind::Pins, MISSING_LIBRARY);
                continue;
            };
            let name: &str = d.names.get(d.pins.port.get(pin).raw());
            let mut matched = None;
            for port in &master.pins {
                charge(self.job, 1)?;
                if port.name == name {
                    matched = Some(port);
                    break;
                }
            }
            let Some(port) = matched.filter(|port| !port.shapes.is_empty()) else {
                self.availability.omit(LayerKind::Pins, MISSING_SHAPES);
                continue;
            };
            // Borrow the design separately so emission can update availability.
            let size = master.size;
            let shapes = &port.shapes;
            let origin = Point {
                x: *d.insts.x.get(inst),
                y: *d.insts.y.get(inst),
            };
            let orient = *d.insts.orient.get(inst);
            for (shape, item) in shapes.iter().enumerate() {
                charge(self.job, 1)?;
                let rect = oriented(item.rect, size, origin, orient)?;
                self.add_technology(
                    LayerKind::Pins,
                    Some(ObjectId {
                        kind: ObjectKind::Pin,
                        raw: pin,
                    }),
                    rect,
                    shape,
                    Some(item.layer.raw()),
                )?;
            }
        }
        Ok(())
    }
    fn io_pins(&mut self) -> Result<(), ViewError> {
        let d = self.design;
        for pin in 0..d.io_pins.len() {
            charge(self.job, 1)?;
            if !*d.io_pins.alive.get(pin) {
                continue;
            }
            if *d.io_pins.status.get(pin) == PlaceStatus::Unplaced {
                self.availability.omit(LayerKind::Pins, UNPLACED);
                continue;
            }
            let shape = *d.io_pins.shape.get(pin);
            if shape.lo.x == shape.hi.x || shape.lo.y == shape.hi.y {
                self.availability.omit(LayerKind::Pins, MISSING_SHAPES);
                continue;
            }
            let rect = oriented(
                shape,
                Point::default(),
                *d.io_pins.at.get(pin),
                *d.io_pins.orient.get(pin),
            )?;
            self.add_technology(
                LayerKind::Pins,
                Some(ObjectId {
                    kind: ObjectKind::IoPin,
                    raw: pin,
                }),
                rect,
                0,
                (*d.io_pins.layer.get(pin) != u32::MAX).then_some(*d.io_pins.layer.get(pin)),
            )?;
        }
        Ok(())
    }
    fn power_pins(&mut self) -> Result<(), ViewError> {
        use sc_db::library::PinUse;
        let d = self.design;
        for inst in 0..d.insts.len() {
            charge(self.job, 1)?;
            if !*d.insts.alive.get(inst) {
                continue;
            }
            if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
                self.availability.omit(LayerKind::PowerPins, UNPLACED);
                continue;
            }
            let Some(master) = self.master(inst)? else {
                self.availability
                    .omit(LayerKind::PowerPins, MISSING_LIBRARY);
                continue;
            };
            let origin = Point {
                x: *d.insts.x.get(inst),
                y: *d.insts.y.get(inst),
            };
            let orient = *d.insts.orient.get(inst);
            for pin in &master.pins {
                charge(self.job, 1)?;
                if !matches!(pin.use_, PinUse::Power | PinUse::Ground) {
                    continue;
                }
                for (shape, item) in pin.shapes.iter().enumerate() {
                    let rect = oriented(item.rect, master.size, origin, orient)?;
                    self.add_technology(
                        LayerKind::PowerPins,
                        None,
                        rect,
                        shape,
                        Some(item.layer.raw()),
                    )?;
                }
            }
        }
        Ok(())
    }
    fn cell_obstructions(&mut self) -> Result<(), ViewError> {
        let d = self.design;
        for inst in 0..d.insts.len() {
            charge(self.job, 1)?;
            if !*d.insts.alive.get(inst) {
                continue;
            }
            if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
                self.availability
                    .omit(LayerKind::CellObstructions, UNPLACED);
                continue;
            }
            let Some(master) = self.master(inst)? else {
                self.availability
                    .omit(LayerKind::CellObstructions, MISSING_LIBRARY);
                continue;
            };
            let origin = Point {
                x: *d.insts.x.get(inst),
                y: *d.insts.y.get(inst),
            };
            for (shape, item) in master.obstructions.iter().enumerate() {
                let rect = oriented(item.rect, master.size, origin, *d.insts.orient.get(inst))?;
                self.add_technology(
                    LayerKind::CellObstructions,
                    None,
                    rect,
                    shape,
                    Some(item.layer.raw()),
                )?;
            }
        }
        Ok(())
    }
    fn routes(&mut self) -> Result<(), ViewError> {
        let d = self.design;
        for id in 0..d.segs.len() {
            charge(self.job, 1)?;
            if !*d.segs.alive.get(id) {
                continue;
            }
            let s = d.segs.row(sc_core::id::SegId::new(id));
            match segment_bounds(s.a, s.b, s.width, s.ext_a, s.ext_b, s.kind, s.form)? {
                Some(rect) => self.add_technology(
                    LayerKind::Routes,
                    None,
                    rect,
                    id as usize,
                    Some(s.layer.raw()),
                )?,
                None => self.availability.omit(LayerKind::Routes, 1 << 9),
            }
        }
        Ok(())
    }
    fn vias(&mut self) -> Result<(), ViewError> {
        let d = self.design;
        for id in 0..d.vias.len() {
            charge(self.job, 1)?;
            if !*d.vias.alive.get(id) {
                continue;
            }
            let at = *d.vias.at.get(id);
            let orient = *d.vias.orient.get(id);
            match *d.vias.via.get(id) {
                sc_db::ViaRef::Lib(index) => {
                    let Some(via) = d
                        .libs
                        .as_ref()
                        .and_then(|libs| libs.vias().get(index as usize))
                    else {
                        self.availability.omit(LayerKind::Vias, MISSING_LIBRARY);
                        continue;
                    };
                    if via.shapes.is_empty() {
                        self.availability.omit(LayerKind::Vias, 1 << 9);
                        continue;
                    }
                    for (n, shape) in via.shapes.iter().enumerate() {
                        self.via_shape(shape.layer.raw(), shape.rect, n, at, orient)?;
                    }
                }
                sc_db::ViaRef::Design(def) => {
                    let i = def.raw();
                    if i >= d.via_defs.len() || !*d.via_defs.alive.get(i) {
                        self.availability.omit(LayerKind::Vias, 1 << 9);
                        continue;
                    }
                    if !*d.via_defs.generated.get(i) {
                        for (n, (layer, rect)) in d.via_defs.rects.get(i).iter().enumerate() {
                            self.via_shape(layer.raw(), *rect, n, at, orient)?;
                        }
                    } else {
                        let p = *d.via_defs.params.get(i);
                        if p.pattern.is_some()
                            || p.rows == 0
                            || p.cols == 0
                            || u64::from(p.rows) * u64::from(p.cols) > sc_db::library::MAX_VIA_CUTS
                        {
                            self.availability.omit(LayerKind::Vias, 1 << 9);
                            continue;
                        }
                        let (cx, cy) = (i64::from(p.cut_size.x), i64::from(p.cut_size.y));
                        let (sx, sy) = (i64::from(p.cut_spacing.x), i64::from(p.cut_spacing.y));
                        let span = |n: u32, size: i64, spacing: i64| {
                            i64::from(n)
                                .checked_mul(size)?
                                .checked_add((i64::from(n) - 1).checked_mul(spacing)?)
                        };
                        let Some(width) = span(p.cols, cx, sx) else {
                            self.availability.omit(LayerKind::Vias, 1 << 9);
                            continue;
                        };
                        let Some(height) = span(p.rows, cy, sy) else {
                            self.availability.omit(LayerKind::Vias, 1 << 9);
                            continue;
                        };
                        if width < 0 || height < 0 || width % 2 != 0 || height % 2 != 0 {
                            self.availability.omit(LayerKind::Vias, 1 << 9);
                            continue;
                        }
                        let (hw, hh) = (width / 2, height / 2);
                        let (ox, oy) = (i64::from(p.origin.x), i64::from(p.origin.y));
                        for (n, (layer, enc, off)) in [
                            (*d.via_defs.bottom.get(i), p.enc_bottom, p.offset_bottom),
                            (*d.via_defs.top.get(i), p.enc_top, p.offset_top),
                        ]
                        .into_iter()
                        .enumerate()
                        {
                            let (ex, ey) = (i64::from(enc.x), i64::from(enc.y));
                            let (x, y) = (ox + i64::from(off.x), oy + i64::from(off.y));
                            self.via_shape(
                                layer.raw(),
                                rect64([-hw - ex + x, -hh - ey + y, hw + ex + x, hh + ey + y])?,
                                n,
                                at,
                                orient,
                            )?;
                        }
                        let cut = d.via_defs.cut.get(i).raw();
                        for row in 0..p.rows {
                            for col in 0..p.cols {
                                let x = -hw + i64::from(col) * (cx + sx) + ox;
                                let y = -hh + i64::from(row) * (cy + sy) + oy;
                                self.via_shape(
                                    cut,
                                    rect64([x, y, x + cx, y + cy])?,
                                    2 + row as usize * p.cols as usize + col as usize,
                                    at,
                                    orient,
                                )?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }
    fn via_shape(
        &mut self,
        layer: u32,
        rect: Rect,
        shape: usize,
        at: Point,
        orient: Orient,
    ) -> Result<(), ViewError> {
        let rect = oriented(rect, Point::default(), at, orient)?;
        self.add_technology(LayerKind::Vias, None, rect, shape, Some(layer))
    }
    fn rows(&mut self) -> Result<(), ViewError> {
        let d = self.design;
        for row in 0..d.rows.len() {
            charge(self.job, 1)?;
            if !*d.rows.alive.get(row) {
                continue;
            }
            let count = *d.rows.count.get(row);
            if count == 0 {
                continue;
            }
            let name: &str = d.names.get(d.rows.site.get(row).raw());
            let mut site = None;
            if let Some(libs) = &d.libs {
                for candidate in libs.sites() {
                    charge(self.job, 1)?;
                    if candidate.name == name {
                        site = Some(candidate);
                        break;
                    }
                }
            }
            let Some(site) = site else {
                self.availability.omit(LayerKind::Rows, 1 << 3);
                continue;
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
            ])?;
            self.add(
                LayerKind::Rows,
                Some(ObjectId {
                    kind: ObjectKind::Row,
                    raw: row,
                }),
                rect,
                0,
            )?;
        }
        Ok(())
    }
}

/// Reuses the scene's checked size/orientation transform for a validated row.
pub(in crate::view) fn instance_box(
    d: &Design,
    inst: u32,
    job: &Job,
) -> Result<Option<Rect>, ViewError> {
    if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
        return Ok(None);
    }
    Projection {
        design: d,
        job,
        emit: |_| Ok(()),
        availability: Availability::default(),
    }
    .instance_box(inst)
}

/// Projects one validated logical endpoint, retaining the actual source shape identity.
pub(in crate::view) fn endpoint_geometry(
    d: &Design,
    object: ObjectId,
    job: &Job,
) -> Result<sc_view::response::EndpointGeometry, ViewError> {
    use sc_view::response::{EndpointGeometry, EndpointUnavailable};
    let unavailable = |reason| Ok(EndpointGeometry::Unavailable { reason });
    let available = |source, rect: Rect, technology_layer| EndpointGeometry::Available {
        source,
        bounds: coordinates(rect),
        anchor: [rect.lo.x, rect.lo.y],
        technology_layer,
    };
    charge(job, 1)?;
    if object.kind == ObjectKind::Port {
        let mut unplaced = false;
        let mut missing = false;
        for raw in 0..d.io_pins.len() {
            charge(job, 1)?;
            if !*d.io_pins.alive.get(raw) || d.io_pins.port.get(raw).raw() != object.raw {
                continue;
            }
            if *d.io_pins.status.get(raw) == PlaceStatus::Unplaced {
                unplaced = true;
                continue;
            }
            let shape = *d.io_pins.shape.get(raw);
            if shape.lo.x == shape.hi.x || shape.lo.y == shape.hi.y {
                missing = true;
                continue;
            }
            let layer = *d.io_pins.layer.get(raw);
            if layer != u32::MAX
                && d.libs
                    .as_ref()
                    .is_none_or(|libs| layer as usize >= libs.layers().len())
            {
                missing = true;
                continue;
            }
            // An I/O shape is relative to its placement origin, not a master box.
            let rect = oriented(
                shape,
                Point::default(),
                *d.io_pins.at.get(raw),
                *d.io_pins.orient.get(raw),
            )?;
            return Ok(available(
                ObjectId {
                    kind: ObjectKind::IoPin,
                    raw,
                },
                rect,
                (layer != u32::MAX).then_some(layer),
            ));
        }
        return unavailable(if missing {
            EndpointUnavailable::MissingShapes
        } else if unplaced {
            EndpointUnavailable::Unplaced
        } else {
            EndpointUnavailable::NoPhysicalIo
        });
    }
    let inst = d.pins.inst.get(object.raw).raw();
    if matches!(*d.insts.master.get(inst), MasterRef::Module(_)) {
        return unavailable(EndpointUnavailable::ModuleBoundary);
    }
    if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
        return unavailable(EndpointUnavailable::Unplaced);
    }
    let projection = Projection {
        design: d,
        job,
        emit: |_| Ok(()),
        availability: Availability::default(),
    };
    let Some(master) = projection.master(inst)? else {
        return unavailable(EndpointUnavailable::MissingMaster);
    };
    let name: &str = d.names.get(d.pins.port.get(object.raw).raw());
    for port in &master.pins {
        charge(job, 1)?;
        if port.name.len() != name.len() {
            continue;
        }
        let mut matches = true;
        for (a, b) in port.name.bytes().zip(name.bytes()) {
            charge(job, 1)?;
            if a != b {
                matches = false;
                break;
            }
        }
        if !matches {
            continue;
        }
        let Some(shape) = port.shapes.first() else {
            return unavailable(EndpointUnavailable::MissingShapes);
        };
        if d.libs
            .as_ref()
            .is_none_or(|libs| shape.layer.raw() as usize >= libs.layers().len())
        {
            return unavailable(EndpointUnavailable::MissingShapes);
        }
        let rect = oriented(
            shape.rect,
            master.size,
            Point {
                x: *d.insts.x.get(inst),
                y: *d.insts.y.get(inst),
            },
            *d.insts.orient.get(inst),
        )?;
        return Ok(available(object, rect, Some(shape.layer.raw())));
    }
    unavailable(EndpointUnavailable::MissingShapes)
}

pub(super) fn enumerate(
    d: &Design,
    job: &Job,
    emit: impl FnMut(Leaf) -> Result<(), ViewError>,
) -> Result<Availability, ViewError> {
    let mut p = Projection {
        design: d,
        job,
        emit,
        availability: Availability::default(),
    };
    charge(job, 1)?;
    if let Some(die) = d.die {
        p.add(LayerKind::Die, None, die, 0)?;
    } else {
        p.availability.omit(LayerKind::Die, 1);
    }
    p.availability.omit(LayerKind::Core, 1 << 1);
    p.availability.omit(LayerKind::LogicalConnections, 1 << 6);
    p.availability.omit(LayerKind::Density, 1 << 7);
    p.rows()?;
    p.instances()?;
    p.pins()?;
    p.io_pins()?;
    p.power_pins()?;
    p.cell_obstructions()?;
    p.routes()?;
    p.vias()?;
    for id in 0..d.blockages.len() {
        charge(job, 1)?;
        if *d.blockages.alive.get(id) {
            p.add_technology(
                LayerKind::Blockages,
                Some(ObjectId {
                    kind: ObjectKind::Blockage,
                    raw: id,
                }),
                *d.blockages.rect.get(id),
                0,
                (*d.blockages.layer.get(id) != u32::MAX).then_some(*d.blockages.layer.get(id)),
            )?;
        }
    }
    Ok(p.availability)
}

fn segment_bounds(
    a: Point,
    b: Point,
    width: i32,
    ext_a: Option<i32>,
    ext_b: Option<i32>,
    kind: sc_db::RouteKind,
    form: sc_db::SegForm,
) -> Result<Option<Rect>, ViewError> {
    if form == sc_db::SegForm::Virtual || (form == sc_db::SegForm::Path && a.x != b.x && a.y != b.y)
    {
        return Ok(None);
    }
    let default = if kind == sc_db::RouteKind::Regular {
        width / 2
    } else {
        0
    };
    let s = sc_db::Seg {
        net: sc_core::id::NetId::new(0),
        layer: sc_core::id::LayerId::new(0),
        a,
        b,
        width,
        ext_a: Some(ext_a.unwrap_or(default)),
        ext_b: Some(ext_b.unwrap_or(default)),
        kind,
        status: sc_db::RouteStatus::Routed,
        shape: sc_db::RouteShape::None,
        form,
    };
    sc_floorplan::pdn::geom::seg_rect(&s)
        .map(Some)
        .ok_or_else(|| exhausted("route coordinate exceeds signed DBU range"))
}

fn rect64(c: [i64; 4]) -> Result<Rect, ViewError> {
    let mut out = [0; 4];
    for (o, n) in out.iter_mut().zip(c) {
        *o =
            i32::try_from(n).map_err(|_| exhausted("scene coordinate exceeds signed DBU range"))?;
    }
    Ok(Rect::new(
        Point {
            x: out[0],
            y: out[1],
        },
        Point {
            x: out[2],
            y: out[3],
        },
    ))
}

// LEF/DEF lower-left bounding-box convention, with widened intermediate values.
fn oriented(rect: Rect, size: Point, origin: Point, orient: Orient) -> Result<Rect, ViewError> {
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

#[cfg(test)]
mod physical_tests {
    use super::*;
    use sc_db::{RouteKind, SegForm};

    #[test]
    fn special_path_uses_half_width_and_no_default_end_extension() {
        let bounds = segment_bounds(
            Point { x: 10, y: 20 },
            Point { x: 30, y: 20 },
            4,
            None,
            None,
            RouteKind::Special,
            SegForm::Path,
        )
        .unwrap()
        .unwrap();
        assert_eq!(coordinates(bounds), [10, 18, 30, 22]);
    }

    #[test]
    fn reflected_pin_uses_master_box_and_origin() {
        let rect = Rect::new(Point { x: 1, y: 2 }, Point { x: 4, y: 5 });
        let bounds = oriented(
            rect,
            Point { x: 10, y: 8 },
            Point { x: 100, y: 200 },
            Orient::FS,
        )
        .unwrap();
        assert_eq!(coordinates(bounds), [101, 203, 104, 206]);
    }
}
