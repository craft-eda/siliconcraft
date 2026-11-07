use super::{
    Availability, Leaf, MISSING_LIBRARY, MISSING_SHAPES, Projection, UNPLACED, charge, coordinates,
    exhausted, oriented, rect64,
};
use crate::view::{ViewBudget, ViewReservation};
use sc_core::geom::{Orient, Point, Rect};
use sc_db::{Design, MasterRef, PlaceStatus};
use sc_kernel::Job;
use sc_view::{
    ObjectId, ObjectKind,
    error::ViewError,
    request::{LayerKind, TileQuery},
};
use std::mem::size_of;

#[derive(Clone, Copy, Debug, Default)]
struct Summary {
    bounds: Option<Rect>,
    layers: u16,
    valid: u16,
    invalid: u16,
    pin_start: usize,
    size: Point,
    unsupported: bool,
    max_area: [u64; 4],
}
impl Summary {
    fn add(&mut self, rect: Rect, layer: LayerKind) {
        self.add_area(rect, layer, area(coordinates(rect)));
    }
    fn add_area(&mut self, rect: Rect, layer: LayerKind, shape_area: u64) {
        if let Some(index) = area_category(layer) {
            self.max_area[index] = self.max_area[index].max(shape_area);
        }
        self.layers |= bit(layer);
        self.bounds = Some(match self.bounds {
            None => rect,
            Some(old) => Rect::new(
                Point {
                    x: old.lo.x.min(rect.lo.x),
                    y: old.lo.y.min(rect.lo.y),
                },
                Point {
                    x: old.hi.x.max(rect.hi.x),
                    y: old.hi.y.max(rect.hi.y),
                },
            ),
        });
    }
}
pub(super) fn area(coordinates: [i32; 4]) -> u64 {
    (i64::from(coordinates[2]) - i64::from(coordinates[0])).unsigned_abs()
        * (i64::from(coordinates[3]) - i64::from(coordinates[1])).unsigned_abs()
}
fn area_category(layer: LayerKind) -> Option<usize> {
    match layer {
        LayerKind::Pins => Some(0),
        LayerKind::PowerPins => Some(1),
        LayerKind::CellObstructions => Some(2),
        LayerKind::Vias => Some(3),
        _ => None,
    }
}
fn bit(layer: LayerKind) -> u16 {
    1 << (layer.tag() - 1)
}

/// One fixed-size record per master and via definition. Geometry stays in the design.
pub(in crate::view::scene) struct Prepared {
    masters: Vec<Summary>,
    pins: Vec<(bool, bool, bool)>,
    lib_vias: Vec<Summary>,
    design_vias: Vec<Summary>,
    _credit: ViewReservation,
}
impl Prepared {
    #[expect(
        clippy::too_many_lines,
        reason = "one pass that sizes, reserves and fills every summary table"
    )]
    pub(in crate::view::scene) fn new(
        d: &Design,
        budget: &ViewBudget,
        job: &Job,
    ) -> Result<Self, ViewError> {
        let mut masters = 0usize;
        let mut pins = 0usize;
        if let Some(libs) = &d.libs {
            for lib in &libs.libs {
                charge(job, 1)?;
                masters = masters
                    .checked_add(lib.library.masters.len())
                    .ok_or_else(|| exhausted("master summary count overflow"))?;
                for master in &lib.library.masters {
                    charge(job, 1)?;
                    pins = pins
                        .checked_add(master.pins.len())
                        .ok_or_else(|| exhausted("pin summary count overflow"))?;
                }
            }
        }
        let lib_vias = d.libs.as_ref().map_or(0, |l| l.vias().len());
        let design_vias = d.via_defs.len() as usize;
        let bytes = masters
            .checked_add(lib_vias)
            .and_then(|n| n.checked_add(design_vias))
            .and_then(|n| n.checked_mul(size_of::<Summary>()))
            .and_then(|n| n.checked_add(pins.checked_mul(size_of::<(bool, bool, bool)>())?))
            .and_then(|n| n.checked_add(size_of::<Self>()))
            .ok_or_else(|| exhausted("scene summary size overflow"))?;
        let credit = budget.reserve(bytes)?;
        let mut result = Self {
            masters: Vec::new(),
            pins: Vec::new(),
            lib_vias: Vec::new(),
            design_vias: Vec::new(),
            _credit: credit,
        };
        result
            .masters
            .try_reserve_exact(masters)
            .map_err(|_| exhausted("cannot allocate master summaries"))?;
        result
            .pins
            .try_reserve_exact(pins)
            .map_err(|_| exhausted("cannot allocate pin summaries"))?;
        result
            .lib_vias
            .try_reserve_exact(lib_vias)
            .map_err(|_| exhausted("cannot allocate via summaries"))?;
        result
            .design_vias
            .try_reserve_exact(design_vias)
            .map_err(|_| exhausted("cannot allocate via summaries"))?;
        if let Some(libs) = &d.libs {
            for lib in &libs.libs {
                for master in &lib.library.masters {
                    charge(job, 1)?;
                    let mut s = Summary {
                        pin_start: result.pins.len(),
                        size: master.size,
                        ..Summary::default()
                    };
                    s.add(
                        Rect::new(Point::default(), master.size),
                        LayerKind::Instances,
                    );
                    s.layers |= bit(LayerKind::Labels);
                    for pin in &master.pins {
                        charge(job, 1)?;
                        let mut valid = false;
                        let mut invalid = false;
                        for shape in &pin.shapes {
                            charge(job, 1)?;
                            s.add(shape.rect, LayerKind::Pins);
                            if shape.layer.raw() as usize >= libs.layers().len() {
                                invalid = true;
                            } else {
                                valid = true;
                            }
                            if matches!(
                                pin.use_,
                                sc_db::library::PinUse::Power | sc_db::library::PinUse::Ground
                            ) {
                                s.add(shape.rect, LayerKind::PowerPins);
                                if shape.layer.raw() as usize >= libs.layers().len() {
                                    s.invalid |= bit(LayerKind::PowerPins);
                                } else {
                                    s.valid |= bit(LayerKind::PowerPins);
                                }
                            }
                        }
                        result.pins.push((!pin.shapes.is_empty(), valid, invalid));
                    }
                    for shape in &master.obstructions {
                        charge(job, 1)?;
                        s.add(shape.rect, LayerKind::CellObstructions);
                        if shape.layer.raw() as usize >= libs.layers().len() {
                            s.invalid |= bit(LayerKind::CellObstructions);
                        } else {
                            s.valid |= bit(LayerKind::CellObstructions);
                        }
                    }
                    result.masters.push(s);
                }
            }
            for via in libs.vias() {
                charge(job, 1)?;
                let mut s = Summary {
                    unsupported: via.shapes.is_empty(),
                    ..Summary::default()
                };
                for shape in &via.shapes {
                    charge(job, 1)?;
                    if shape.layer.raw() as usize >= libs.layers().len() {
                        s.invalid |= bit(LayerKind::Vias);
                    } else {
                        s.add(shape.rect, LayerKind::Vias);
                        s.valid |= bit(LayerKind::Vias);
                    }
                }
                result.lib_vias.push(s);
            }
        }
        for i in 0..d.via_defs.len() {
            charge(job, 1)?;
            let mut s = Summary::default();
            if *d.via_defs.alive.get(i) {
                if *d.via_defs.generated.get(i) {
                    s = generated_summary(d, i, job)?;
                } else {
                    for (layer, rect) in d.via_defs.rects.get(i).iter() {
                        charge(job, 1)?;
                        if d.libs
                            .as_ref()
                            .is_none_or(|libs| layer.raw() as usize >= libs.layers().len())
                        {
                            s.invalid |= bit(LayerKind::Vias);
                        } else {
                            s.add(*rect, LayerKind::Vias);
                            s.valid |= bit(LayerKind::Vias);
                        }
                    }
                }
            } else {
                s.unsupported = true;
            }
            result.design_vias.push(s);
        }
        Ok(result)
    }
}
fn generated_summary(d: &Design, index: u32, job: &Job) -> Result<Summary, ViewError> {
    charge(job, 1)?;
    let params = *d.via_defs.params.get(index);
    let mut s = Summary::default();
    if params.pattern.is_some()
        || params.rows == 0
        || params.cols == 0
        || u64::from(params.rows) * u64::from(params.cols) > sc_db::library::MAX_VIA_CUTS
    {
        s.unsupported = true;
        return Ok(s);
    }
    let span = |n: u32, size: i64, spacing: i64| {
        i64::from(n)
            .checked_mul(size)?
            .checked_add((i64::from(n) - 1).checked_mul(spacing)?)
    };
    let (cx, cy) = (i64::from(params.cut_size.x), i64::from(params.cut_size.y));
    let Some((width, height)) = span(params.cols, cx, i64::from(params.cut_spacing.x)).zip(span(
        params.rows,
        cy,
        i64::from(params.cut_spacing.y),
    )) else {
        s.unsupported = true;
        return Ok(s);
    };
    if width < 0 || height < 0 || width % 2 != 0 || height % 2 != 0 {
        s.unsupported = true;
        return Ok(s);
    }
    let (hw, hh) = (width / 2, height / 2);
    let (ox, oy) = (i64::from(params.origin.x), i64::from(params.origin.y));
    let x0 = -hw + ox;
    let x1 = x0 + i64::from(params.cols - 1) * (cx + i64::from(params.cut_spacing.x));
    let y0 = -hh + oy;
    let y1 = y0 + i64::from(params.rows - 1) * (cy + i64::from(params.cut_spacing.y));
    let cut_bounds = [
        x0.min(x1).min(x0 + cx).min(x1 + cx),
        y0.min(y1).min(y0 + cy).min(y1 + cy),
        x0.max(x1).max(x0 + cx).max(x1 + cx),
        y0.max(y1).max(y0 + cy).max(y1 + cy),
    ];
    for (index, (layer, coords)) in [
        (
            d.via_defs.bottom.get(index).raw(),
            [
                -hw - i64::from(params.enc_bottom.x) + ox + i64::from(params.offset_bottom.x),
                -hh - i64::from(params.enc_bottom.y) + oy + i64::from(params.offset_bottom.y),
                hw + i64::from(params.enc_bottom.x) + ox + i64::from(params.offset_bottom.x),
                hh + i64::from(params.enc_bottom.y) + oy + i64::from(params.offset_bottom.y),
            ],
        ),
        (
            d.via_defs.top.get(index).raw(),
            [
                -hw - i64::from(params.enc_top.x) + ox + i64::from(params.offset_top.x),
                -hh - i64::from(params.enc_top.y) + oy + i64::from(params.offset_top.y),
                hw + i64::from(params.enc_top.x) + ox + i64::from(params.offset_top.x),
                hh + i64::from(params.enc_top.y) + oy + i64::from(params.offset_top.y),
            ],
        ),
        (d.via_defs.cut.get(index).raw(), cut_bounds),
    ]
    .into_iter()
    .enumerate()
    {
        let rect = rect64(coords)?;
        if d.libs
            .as_ref()
            .is_none_or(|libs| layer as usize >= libs.layers().len())
        {
            s.invalid |= bit(LayerKind::Vias);
        } else {
            s.valid |= bit(LayerKind::Vias);
            let shape_area = if index == 2 {
                cx.unsigned_abs() * cy.unsigned_abs()
            } else {
                area(coordinates(rect))
            };
            s.add_area(rect, LayerKind::Vias, shape_area);
        }
    }
    Ok(s)
}

#[derive(Clone, Copy, Debug)]
pub(in crate::view::scene) enum OwnerKind {
    Die,
    Row,
    Instance,
    IoPin,
    Route,
    Via,
    Blockage,
}
#[derive(Clone, Copy, Debug)]
pub(in crate::view::scene) struct Owner {
    pub kind: OwnerKind,
    pub row: u32,
    pub bounds: [i32; 4],
    pub layers: u16,
}

#[expect(
    clippy::too_many_lines,
    reason = "one pass over every owner table with its availability bookkeeping"
)]
pub(in crate::view::scene) fn enumerate_owners(
    d: &Design,
    prepared: &Prepared,
    job: &Job,
    mut emit: impl FnMut(Owner) -> Result<(), ViewError>,
) -> Result<Availability, ViewError> {
    let mut availability = Availability::default();
    availability.omit(LayerKind::Core, 1 << 1);
    availability.omit(LayerKind::LogicalConnections, 1 << 6);
    availability.omit(LayerKind::Density, 1 << 7);
    if let Some(rect) = d.die {
        emit(Owner {
            kind: OwnerKind::Die,
            row: 0,
            bounds: coordinates(rect),
            layers: bit(LayerKind::Die),
        })?;
        availability.represented(LayerKind::Die);
        availability.nontechnology[0] = true;
    } else {
        availability.omit(LayerKind::Die, 1);
    }
    // A row projector has at most one leaf for these categories.
    for (kind, count) in [
        (OwnerKind::Row, d.rows.len()),
        (OwnerKind::IoPin, d.io_pins.len()),
        (OwnerKind::Route, d.segs.len()),
    ] {
        for row in 0..count {
            let mut p = Projection {
                design: d,
                job,
                min_area: 0,
                emit: |leaf: Leaf| {
                    emit(Owner {
                        kind,
                        row,
                        bounds: leaf.coordinates,
                        layers: bit(leaf.layer),
                    })
                },
                availability,
            };
            match kind {
                OwnerKind::Row => p.rows_row(row)?,
                OwnerKind::IoPin => p.io_pins_row(row)?,
                OwnerKind::Route => p.routes_row(row)?,
                _ => {}
            }
            availability = p.availability;
        }
    }
    for row in 0..d.insts.len() {
        charge(job, 1)?;
        if !*d.insts.alive.get(row) {
            continue;
        }
        let reason = if *d.insts.status.get(row) == PlaceStatus::Unplaced {
            UNPLACED
        } else {
            0
        };
        let summary = match *d.insts.master.get(row) {
            MasterRef::LibCell(id) if reason == 0 => prepared.masters.get(id.raw() as usize),
            _ => None,
        };
        if let Some(summary) = summary {
            let Some(bounds) = summary.bounds else {
                continue;
            };
            let bounds = oriented(
                bounds,
                summary.size,
                Point {
                    x: *d.insts.x.get(row),
                    y: *d.insts.y.get(row),
                },
                *d.insts.orient.get(row),
            )?;
            emit(Owner {
                kind: OwnerKind::Instance,
                row,
                bounds: coordinates(bounds),
                layers: summary.layers,
            })?;
            for layer in [LayerKind::Instances, LayerKind::Labels] {
                availability.represented(layer);
                availability.nontechnology[layer.tag() as usize - 1] = true;
            }
            for layer in [LayerKind::PowerPins, LayerKind::CellObstructions] {
                if summary.valid & bit(layer) != 0 {
                    availability.represented(layer);
                    availability.technology[layer.tag() as usize - 1] = true;
                }
                if summary.invalid & bit(layer) != 0 {
                    availability.omit(layer, MISSING_LIBRARY);
                }
            }
        } else {
            let reason = if reason == 0 { MISSING_LIBRARY } else { reason };
            for layer in [
                LayerKind::Instances,
                LayerKind::Labels,
                LayerKind::PowerPins,
                LayerKind::CellObstructions,
            ] {
                availability.omit(layer, reason);
            }
        }
    }
    // Logical pins carry their own identity and may reference a missing master port.
    // Inspect references here without projecting their rectangles.
    for pin in 0..d.pins.len() {
        charge(job, 1)?;
        if !*d.pins.alive.get(pin) {
            continue;
        }
        let inst = d.pins.inst.get(pin).raw();
        if inst >= d.insts.len() || !*d.insts.alive.get(inst) {
            continue;
        }
        if *d.insts.status.get(inst) == PlaceStatus::Unplaced {
            availability.omit(LayerKind::Pins, UNPLACED);
            continue;
        }
        let projection = Projection {
            design: d,
            job,
            min_area: 0,
            emit: |_| Ok(()),
            availability,
        };
        let Some(master) = projection.master(inst)? else {
            availability.omit(LayerKind::Pins, MISSING_LIBRARY);
            continue;
        };
        let name: &str = d.names.get(d.pins.port.get(pin).raw());
        let mut port = None;
        for (index, candidate) in master.pins.iter().enumerate() {
            charge(job, 1)?;
            if candidate.name == name {
                port = Some(index);
                break;
            }
        }
        let Some(index) = port else {
            availability.omit(LayerKind::Pins, MISSING_SHAPES);
            continue;
        };
        let MasterRef::LibCell(id) = *d.insts.master.get(inst) else {
            availability.omit(LayerKind::Pins, MISSING_LIBRARY);
            continue;
        };
        let Some(summary) = prepared.masters.get(id.raw() as usize) else {
            availability.omit(LayerKind::Pins, MISSING_LIBRARY);
            continue;
        };
        let Some((has_shapes, valid, invalid)) = summary
            .pin_start
            .checked_add(index)
            .and_then(|i| prepared.pins.get(i))
            .copied()
        else {
            availability.omit(LayerKind::Pins, MISSING_LIBRARY);
            continue;
        };
        if !has_shapes {
            availability.omit(LayerKind::Pins, MISSING_SHAPES);
        }
        if invalid {
            availability.omit(LayerKind::Pins, MISSING_LIBRARY);
        }
        if valid {
            availability.represented(LayerKind::Pins);
            availability.technology[LayerKind::Pins.tag() as usize - 1] = true;
        }
    }
    for row in 0..d.vias.len() {
        charge(job, 1)?;
        if !*d.vias.alive.get(row) {
            continue;
        }
        let summary = match *d.vias.via.get(row) {
            sc_db::ViaRef::Lib(i) => prepared.lib_vias.get(i as usize),
            sc_db::ViaRef::Design(i) => prepared.design_vias.get(i.raw() as usize),
        };
        if let Some(summary) = summary {
            if summary.unsupported {
                availability.omit(LayerKind::Vias, 1 << 9);
            }
            if summary.invalid != 0 {
                availability.omit(LayerKind::Vias, MISSING_LIBRARY);
            }
            if summary.valid != 0 {
                availability.represented(LayerKind::Vias);
                availability.technology[LayerKind::Vias.tag() as usize - 1] = true;
            }
            if let Some(rect) = summary.bounds {
                let rect = oriented(
                    rect,
                    Point::default(),
                    *d.vias.at.get(row),
                    *d.vias.orient.get(row),
                )?;
                emit(Owner {
                    kind: OwnerKind::Via,
                    row,
                    bounds: coordinates(rect),
                    layers: summary.layers,
                })?;
            }
        } else {
            availability.omit(
                LayerKind::Vias,
                match *d.vias.via.get(row) {
                    sc_db::ViaRef::Lib(_) => MISSING_LIBRARY,
                    sc_db::ViaRef::Design(_) => 1 << 9,
                },
            );
        }
    }
    for row in 0..d.blockages.len() {
        charge(job, 1)?;
        if !*d.blockages.alive.get(row) {
            continue;
        }
        let layer = *d.blockages.layer.get(row);
        if layer != u32::MAX
            && d.libs
                .as_ref()
                .is_none_or(|libs| layer as usize >= libs.layers().len())
        {
            availability.omit(LayerKind::Blockages, MISSING_LIBRARY);
            continue;
        }
        emit(Owner {
            kind: OwnerKind::Blockage,
            row,
            bounds: coordinates(*d.blockages.rect.get(row)),
            layers: bit(LayerKind::Blockages),
        })?;
        availability.represented(LayerKind::Blockages);
        if layer == u32::MAX {
            availability.nontechnology[LayerKind::Blockages.tag() as usize - 1] = true;
        } else {
            availability.technology[LayerKind::Blockages.tag() as usize - 1] = true;
        }
    }
    Ok(availability)
}

#[expect(
    clippy::too_many_lines,
    reason = "one dispatch over the owner kinds sharing one emitter"
)]
pub(in crate::view::scene) fn expand_owner(
    d: &Design,
    prepared: &Prepared,
    owner: Owner,
    q: &TileQuery,
    job: &Job,
    mut emit: impl FnMut(Leaf) -> Result<(), ViewError>,
) -> Result<(), ViewError> {
    let requested = q.layers.iter().fold(0u16, |mask, layer| mask | bit(*layer));
    if owner.layers & requested == 0 {
        return Ok(());
    }
    let wanted = |layer| q.layers.contains(&layer) && (layer != LayerKind::Labels || q.lod >= 3);
    let mut p = Projection {
        design: d,
        job,
        min_area: q.min_area,
        emit: |leaf: Leaf| {
            let physical = matches!(
                leaf.layer,
                LayerKind::Pins
                    | LayerKind::PowerPins
                    | LayerKind::CellObstructions
                    | LayerKind::Vias
                    | LayerKind::Routes
            ) || (leaf.layer == LayerKind::Blockages && leaf.technology.is_some());
            if wanted(leaf.layer)
                && (q.lod >= 2 || leaf.technology.is_none())
                && (!physical || area(leaf.coordinates) >= q.min_area)
            {
                emit(leaf)?;
            }
            Ok(())
        },
        availability: Availability::default(),
    };
    match owner.kind {
        OwnerKind::Die if wanted(LayerKind::Die) => {
            if let Some(die) = d.die {
                p.add(LayerKind::Die, None, die, 0)?;
            }
        }
        OwnerKind::Row if wanted(LayerKind::Rows) => p.rows_row(owner.row)?,
        OwnerKind::IoPin if wanted(LayerKind::Pins) => p.io_pins_row(owner.row)?,
        OwnerKind::Route if wanted(LayerKind::Routes) && q.lod >= 2 => p.routes_row(owner.row)?,
        OwnerKind::Via if wanted(LayerKind::Vias) && q.lod >= 2 => {
            let via_ref = *d.vias.via.get(owner.row);
            let summary = match via_ref {
                sc_db::ViaRef::Lib(i) => prepared.lib_vias.get(i as usize),
                sc_db::ViaRef::Design(i) => prepared.design_vias.get(i.raw() as usize),
            };
            if q.min_area > 0 && summary.is_some_and(|summary| summary.max_area[3] < q.min_area) {
                return Ok(());
            }
            let at = *d.vias.at.get(owner.row);
            let orient = *d.vias.orient.get(owner.row);
            if let sc_db::ViaRef::Design(def) = *d.vias.via.get(owner.row)
                && *d.via_defs.generated.get(def.raw())
            {
                p.generated_via_window(
                    def.raw(),
                    at,
                    orient,
                    Some(inverse_window(q.rect, at, orient)),
                    q.min_area,
                )?;
            } else {
                p.vias_row(owner.row)?;
            }
        }
        OwnerKind::Blockage if wanted(LayerKind::Blockages) => {
            let layer = *d.blockages.layer.get(owner.row);
            if q.lod >= 2 || layer == u32::MAX {
                p.add_technology(
                    LayerKind::Blockages,
                    Some(ObjectId {
                        kind: ObjectKind::Blockage,
                        raw: owner.row,
                    }),
                    *d.blockages.rect.get(owner.row),
                    0,
                    (layer != u32::MAX).then_some(layer),
                )?;
            }
        }
        OwnerKind::Instance => {
            if wanted(LayerKind::Instances) || wanted(LayerKind::Labels) {
                p.instances_row(owner.row)?;
            }
            if q.lod >= 2 {
                let summary = match *d.insts.master.get(owner.row) {
                    MasterRef::LibCell(id) => prepared.masters.get(id.raw() as usize),
                    MasterRef::Module(_) => None,
                };
                let admits = |index| {
                    q.min_area == 0 || summary.is_none_or(|s| s.max_area[index] >= q.min_area)
                };
                if wanted(LayerKind::Pins) && admits(0) {
                    let mut pin = *d.insts.last_pin.get(owner.row);
                    let mut visits = 0u32;
                    while pin != u32::MAX {
                        if pin >= d.pins.len() || visits >= d.pins.len() {
                            return Err(ViewError::new(
                                sc_view::error::ErrorKind::Unavailable,
                                "invalid instance pin links",
                            ));
                        }
                        visits += 1;
                        charge(job, 1)?;
                        p.pins_row(pin)?;
                        pin = *d.pins.prev_in_inst.get(pin);
                    }
                }
                if wanted(LayerKind::PowerPins) && admits(1) {
                    p.power_pins_row(owner.row)?;
                }
                if wanted(LayerKind::CellObstructions) && admits(2) {
                    p.cell_obstructions_row(owner.row)?;
                }
            }
        }
        _ => {}
    }
    Ok(())
}

// Inverse of the via's zero-size orientation, using widened arithmetic.
fn inverse_window(rect: Rect, at: Point, orient: Orient) -> [i64; 4] {
    let inverse = |p: Point| {
        let x = i64::from(p.x) - i64::from(at.x);
        let y = i64::from(p.y) - i64::from(at.y);
        match orient {
            Orient::N => [x, y],
            Orient::S => [-x, -y],
            Orient::E => [-y, x],
            Orient::W => [y, -x],
            Orient::FN => [-x, y],
            Orient::FS => [x, -y],
            Orient::FE => [-y, -x],
            Orient::FW => [y, x],
        }
    };
    let a = inverse(rect.lo);
    let b = inverse(rect.hi);
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[0].max(b[0]),
        a[1].max(b[1]),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inverse_viewport_covers_all_orientations_and_outside_master() {
        let source = Rect::new(Point { x: -7, y: 3 }, Point { x: 12, y: 19 });
        let at = Point { x: 100, y: -30 };
        for orient in [
            Orient::N,
            Orient::S,
            Orient::E,
            Orient::W,
            Orient::FN,
            Orient::FS,
            Orient::FE,
            Orient::FW,
        ] {
            let world = oriented(source, Point::default(), at, orient).unwrap();
            let inverse = inverse_window(world, at, orient);
            assert_eq!(inverse, [-7, 3, 12, 19], "{orient:?}");
        }
    }

    #[test]
    fn summary_covers_shapes_outside_body() {
        let mut summary = Summary::default();
        summary.add(
            Rect::new(Point::default(), Point { x: 10, y: 8 }),
            LayerKind::Instances,
        );
        summary.add(
            Rect::new(Point { x: -4, y: 2 }, Point { x: 13, y: 9 }),
            LayerKind::Pins,
        );
        assert_eq!(coordinates(summary.bounds.unwrap()), [-4, 0, 13, 9]);
        assert_eq!(
            summary.layers,
            bit(LayerKind::Instances) | bit(LayerKind::Pins)
        );
    }
    use sc_db::Db;
    use std::sync::Arc;
    fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Rect {
        Rect::new(Point { x: x0, y: y0 }, Point { x: x1, y: y1 })
    }
    #[allow(clippy::unwrap_used, reason = "known-valid library fixture")]
    fn library() -> sc_db::LibSet {
        use sc_core::id::{FootprintId, LayerId, LibCellId, SiteId};
        use sc_db::{
            LibSet, LoadedLib,
            library::{
                DelayKind, Direction, Footprint, Layer, LayerKind as LibLayerKind, Library, Master,
                MasterClass, MasterPin, PinDirection, PinThresholds, PinUse, Shape, Site,
                SiteClass, Symmetry, Thresholds,
            },
        };
        let lib = Library {
            name: "test".into(),
            dbu_per_micron: 1000,
            manufacturing_grid: 1,
            delay: DelayKind::Unit { delay_ps: 1.0 },
            ref_slew: None,
            thresholds: Thresholds::default(),
            source_units: None,
            design_rules: sc_db::library::DesignRules::default(),
            inputs: vec![],
            layers: vec![Layer {
                name: "metal".into(),
                kind: LibLayerKind::Routing,
                direction: Some(Direction::Horizontal),
                pitch: Point { x: 1, y: 1 },
                offset: Point { x: 0, y: 0 },
                width: 1,
                r_kohm_per_um: None,
                c_ff_per_um: None,
                via_r_kohm: None,
            }],
            sites: vec![Site {
                name: "site".into(),
                class: SiteClass::Core,
                size: Point { x: 5, y: 10 },
                symmetry: Symmetry::default(),
            }],
            masters: vec![Master {
                name: "cell".into(),
                class: MasterClass::Core,
                size: Point { x: 5, y: 10 },
                site: Some(SiteId::new(0)),
                symmetry: Symmetry::default(),
                area_um2: None,
                dont_use: false,
                special: vec![],
                has_liberty: false,
                liberty_footprint: None,
                estimated: false,
                buses: vec![],
                pins: vec![MasterPin {
                    name: "a".into(),
                    direction: PinDirection::Input,
                    use_: PinUse::Signal,
                    cap_ff: 0.0,
                    rise_cap_ff: None,
                    fall_cap_ff: None,
                    max_transition_ps: None,
                    max_cap_ff: None,
                    max_fanout: None,
                    fanout_load: None,
                    function: None,
                    three_state: None,
                    shapes: vec![Shape {
                        layer: LayerId::new(0),
                        rect: rect(1, 2, 3, 4),
                    }],
                    thresholds: PinThresholds::default(),
                }],
                obstructions: vec![],
                seq: None,
                arcs: vec![],
                family: None,
                footprint: FootprintId::new(0),
            }],
            families: vec![],
            route: sc_db::library::route::RouteRules {
                vias: vec![],
                via_rules: vec![],
                layers: vec![],
                ..Default::default()
            },
            footprints: vec![Footprint {
                members: vec![LibCellId::new(0)],
            }],
        };
        LibSet::from_libraries(
            "corner",
            vec![LoadedLib {
                path: "test".into(),
                digest: [1; 32],
                library: Arc::new(lib),
            }],
        )
        .unwrap()
    }

    #[allow(clippy::unwrap_used, reason = "known-valid placed database fixture")]
    fn placed() -> Db {
        use sc_core::{geom::Orient, id::LibCellId};
        use sc_db::{MasterRef, PlaceStatus};
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut tx = db.begin();
        tx.set_libs(library()).unwrap();
        let top = tx.add_module("top");
        let orientations = [
            Orient::N,
            Orient::S,
            Orient::E,
            Orient::W,
            Orient::FN,
            Orient::FS,
            Orient::FE,
            Orient::FW,
        ];
        for (i, orient) in orientations.iter().enumerate() {
            let inst = tx
                .add_inst(&format!("u{i}"), top, MasterRef::LibCell(LibCellId::new(0)))
                .unwrap();
            tx.place(
                inst,
                Point {
                    x: i32::try_from(i).unwrap() * 20,
                    y: 0,
                },
                *orient,
                PlaceStatus::Placed,
            )
            .unwrap();
            let _ = tx.add_pin(inst, "a").unwrap();
        }
        let _ = tx.add_row(
            "row",
            "site",
            Point { x: 0, y: 20 },
            Orient::N,
            4,
            Point { x: 5, y: 0 },
        );
        let _ = tx.commit("orientations");
        db
    }

    #[test]
    fn all_orientations_match_full_projection_and_lod_filter() {
        let db = placed();
        let snapshot = db.snapshot();
        let d = &snapshot.design;
        let limits = sc_view::limits::Limits::default();
        let config = crate::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        };
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            config,
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let job = Job::new(None);
        let prepared = Prepared::new(d, &catalog.budget(), &job).unwrap();
        let mut owners = Vec::new();
        let availability = enumerate_owners(d, &prepared, &job, |owner| {
            owners.push(owner);
            Ok(())
        })
        .unwrap();
        let mut oracle = Vec::new();
        let expected_availability = super::super::enumerate(d, &job, |leaf| {
            oracle.push(leaf);
            Ok(())
        })
        .unwrap();
        assert_eq!(availability.reasons, expected_availability.reasons);
        assert_eq!(availability.represented, expected_availability.represented);
        assert_eq!(availability.technology, expected_availability.technology);
        assert_eq!(
            availability.nontechnology,
            expected_availability.nontechnology
        );
        let key = sc_view::ViewKey {
            session: sc_view::SessionId([1; 16]),
            design: 1,
            generation: 0,
            epoch: 1,
            revision: 0,
        };
        for lod in 0..=3 {
            for layers in [
                vec![LayerKind::Pins],
                vec![LayerKind::Instances, LayerKind::Labels],
                LayerKind::ALL.to_vec(),
            ] {
                let q = TileQuery {
                    lease: sc_view::LeaseId(1),
                    key,
                    rect: rect(-10, -10, 200, 100),
                    lod,
                    bounds: sc_view::request::TileBounds::Source,
                    layers,
                    max_records: 1000,
                    min_area: 0,
                };
                let mut got = Vec::new();
                for owner in &owners {
                    expand_owner(d, &prepared, *owner, &q, &job, |leaf| {
                        got.push(leaf);
                        Ok(())
                    })
                    .unwrap();
                }
                let mut want: Vec<_> = oracle
                    .iter()
                    .copied()
                    .filter(|leaf| {
                        q.layers.contains(&leaf.layer)
                            && (leaf.layer != LayerKind::Labels || lod >= 3)
                            && (lod >= 2 || leaf.technology.is_none())
                    })
                    .collect();
                got.sort();
                want.sort();
                assert_eq!(got, want, "lod={lod}, layers={:?}", q.layers);
            }
        }
    }

    #[test]
    fn shared_master_detail_does_not_multiply_owners_or_coarse_work() {
        use sc_core::id::LibCellId;
        let measure = |shape_count| {
            let mut libs = library();
            let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
            let shape = master.pins[0].shapes[0];
            master.pins[0].shapes = vec![shape; shape_count];
            let mut db = Db::new();
            db.configure_view_accounting(100_000);
            let mut tx = db.begin();
            tx.set_libs(libs).unwrap();
            let top = tx.add_module("top");
            for i in 0..8 {
                let inst = tx
                    .add_inst(&format!("u{i}"), top, MasterRef::LibCell(LibCellId::new(0)))
                    .unwrap();
                tx.place(
                    inst,
                    Point { x: i * 20, y: 0 },
                    Orient::N,
                    PlaceStatus::Placed,
                )
                .unwrap();
                tx.add_pin(inst, "a").unwrap();
            }
            let _ = tx.commit("shared master");
            let snapshot = db.snapshot();
            let d = &snapshot.design;
            let limits = sc_view::limits::Limits::default();
            let config = crate::view::ViewConfig {
                handoff_slots: 2,
                anchors: 4,
                poll_interval: std::time::Duration::from_millis(1),
            };
            let (catalog, _) = crate::view::ViewCatalog::new(
                &limits,
                config,
                Arc::new(crate::view::SystemClock::default()),
            )
            .unwrap();
            let job = Job::new(None);
            let prepared = Prepared::new(d, &catalog.budget(), &job).unwrap();
            let before = job.progress().done;
            let mut owners = Vec::new();
            enumerate_owners(d, &prepared, &job, |owner| {
                owners.push(owner);
                Ok(())
            })
            .unwrap();
            let mut q = TileQuery {
                lease: sc_view::LeaseId(1),
                key: sc_view::ViewKey {
                    session: sc_view::SessionId([1; 16]),
                    design: 1,
                    generation: 0,
                    epoch: 1,
                    revision: 0,
                },
                rect: rect(-10, -10, 200, 100),
                lod: 0,
                bounds: sc_view::request::TileBounds::Source,
                layers: LayerKind::ALL.to_vec(),
                max_records: 1000,
                min_area: 0,
            };
            let mut leaves = 0;
            for owner in &owners {
                expand_owner(d, &prepared, *owner, &q, &job, |_| {
                    leaves += 1;
                    Ok(())
                })
                .unwrap();
            }
            let coarse_work = job.progress().done - before;
            q.lod = 3;
            q.layers = vec![LayerKind::Pins];
            q.min_area = 5;
            let before_filtered = job.progress().done;
            let mut filtered = 0;
            for owner in &owners {
                expand_owner(d, &prepared, *owner, &q, &job, |_| {
                    filtered += 1;
                    Ok(())
                })
                .unwrap();
            }
            (
                owners.len(),
                leaves,
                coarse_work,
                filtered,
                job.progress().done - before_filtered,
            )
        };
        let small = measure(16);
        let large = measure(4096);
        assert_eq!(small, large);
        assert_eq!(small.0, 8);
        assert_eq!(small.1, 8);
        assert_eq!(small.3, 0);
    }

    #[test]
    #[expect(
        clippy::too_many_lines,
        reason = "one scenario with its setup and expectations"
    )]
    fn generated_via_small_window_visits_only_nearby_cuts() {
        use sc_core::id::LayerId;
        use sc_db::{RouteKind, RouteShape, RouteStatus, Via, ViaRef};
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut tx = db.begin();
        tx.set_libs(library()).unwrap();
        let top = tx.add_module("top");
        let net = tx.add_net("n", top).unwrap();
        let p = sc_db::library::ViaParams {
            rule: "rule".into(),
            cut_size: Point { x: 2, y: 2 },
            cut_spacing: Point { x: 2, y: 2 },
            enc_bottom: Point::default(),
            enc_top: Point::default(),
            rows: 256,
            cols: 256,
            origin: Point::default(),
            offset_bottom: Point::default(),
            offset_top: Point::default(),
            pattern: None,
        };
        let def = tx
            .add_via_def(
                "v",
                LayerId::new(0),
                LayerId::new(0),
                LayerId::new(0),
                vec![],
                Some(&p),
            )
            .unwrap();
        for orient in [
            Orient::N,
            Orient::S,
            Orient::E,
            Orient::W,
            Orient::FN,
            Orient::FS,
            Orient::FE,
            Orient::FW,
        ] {
            tx.add_via(Via {
                net,
                via: ViaRef::Design(def),
                at: Point::default(),
                orient,
                kind: RouteKind::Regular,
                status: RouteStatus::Routed,
                shape: RouteShape::None,
            })
            .unwrap();
        }
        let _ = tx.commit("via array");
        let snapshot = db.snapshot();
        let d = &snapshot.design;
        let limits = sc_view::limits::Limits::default();
        let config = crate::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        };
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            config,
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let job = Job::new(None);
        let prepared = Prepared::new(d, &catalog.budget(), &job).unwrap();
        let mut owners = Vec::new();
        enumerate_owners(d, &prepared, &job, |owner| {
            owners.push(owner);
            Ok(())
        })
        .unwrap();
        let mut q = TileQuery {
            lease: sc_view::LeaseId(1),
            key: sc_view::ViewKey {
                session: sc_view::SessionId([1; 16]),
                design: 1,
                generation: 0,
                epoch: 1,
                revision: 0,
            },
            rect: rect(-3, -3, 3, 3),
            lod: 3,
            bounds: sc_view::request::TileBounds::Source,
            layers: vec![LayerKind::Vias],
            max_records: 1000,
            min_area: 0,
        };
        let mut got = Vec::new();
        let before = job.progress().done;
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |leaf| {
                got.push(leaf);
                Ok(())
            })
            .unwrap();
        }
        assert!(job.progress().done - before < 1000);
        let mut want = Vec::new();
        let intersects = |leaf: &Leaf| {
            leaf.coordinates[0] < 3
                && leaf.coordinates[2] > -3
                && leaf.coordinates[1] < 3
                && leaf.coordinates[3] > -3
        };
        super::super::enumerate(d, &job, |leaf| {
            if leaf.layer == LayerKind::Vias && intersects(&leaf) {
                want.push(leaf);
            }
            Ok(())
        })
        .unwrap();
        got.retain(intersects);
        assert_ne!(got.len(), 0);
        assert!(got.iter().all(|leaf| leaf.via_cut == Some(0)));
        got.sort();
        want.sort();
        assert_eq!(got, want);
        q.min_area = 5;
        let before = job.progress().done;
        let mut filtered = Vec::new();
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |leaf| {
                filtered.push(leaf);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(filtered.len(), 16);
        assert!(filtered.iter().all(|leaf| leaf.shape < 2));
        assert!(job.progress().done - before < 100);
    }

    #[test]
    fn fixed_via_rectangles_keep_authoritative_cut_ownership() {
        use sc_core::id::LayerId;
        use sc_db::{RouteKind, RouteShape, RouteStatus, Via, ViaRef};
        let mut db = Db::new();
        let mut tx = db.begin();
        tx.set_libs(library()).unwrap();
        let top = tx.add_module("top");
        let net = tx.add_net("n", top).unwrap();
        let def = tx
            .add_via_def(
                "fixed",
                LayerId::new(0),
                LayerId::new(0),
                LayerId::new(0),
                vec![
                    (LayerId::new(0), rect(-4, -4, 4, 4)),
                    (LayerId::new(0), rect(-1, -1, 1, 1)),
                ],
                None,
            )
            .unwrap();
        tx.add_via(Via {
            net,
            via: ViaRef::Design(def),
            at: Point::default(),
            orient: Orient::N,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
        })
        .unwrap();
        let _ = tx.commit("fixed via");
        let job = Job::new(None);
        let mut shapes = Vec::new();
        super::super::enumerate(&db.snapshot().design, &job, |leaf| {
            if leaf.layer == LayerKind::Vias {
                shapes.push(leaf);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(shapes.len(), 2);
        assert_eq!(shapes[0].coordinates, [-4, -4, 4, 4]);
        assert_eq!(shapes[1].coordinates, [-1, -1, 1, 1]);
        assert!(
            shapes
                .iter()
                .all(|leaf| leaf.via_cut == Some(0) && leaf.technology == Some(0))
        );
    }

    #[test]
    fn missing_master_port_has_same_availability_as_oracle() {
        let mut db = placed();
        let mut tx = db.begin();
        tx.add_pin(sc_core::id::InstId::new(0), "missing").unwrap();
        let _ = tx.commit("missing port");
        let snapshot = db.snapshot();
        let d = &snapshot.design;
        let limits = sc_view::limits::Limits::default();
        let config = crate::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        };
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            config,
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let job = Job::new(None);
        let prepared = Prepared::new(d, &catalog.budget(), &job).unwrap();
        let actual = enumerate_owners(d, &prepared, &job, |_| Ok(())).unwrap();
        let expected = super::super::enumerate(d, &job, |_| Ok(())).unwrap();
        let index = LayerKind::Pins.tag() as usize - 1;
        assert_eq!(actual.reasons[index], MISSING_SHAPES);
        assert_eq!(actual.reasons, expected.reasons);
        assert_eq!(actual.represented, expected.represented);
        assert_eq!(actual.technology, expected.technology);
    }

    #[test]
    fn empty_master_pins_consume_preparation_work() {
        let mut libs = library();
        let master = &mut Arc::make_mut(&mut libs.libs[0].library).masters[0];
        let mut pin = master.pins[0].clone();
        pin.shapes.clear();
        master.pins = vec![pin; 128];
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut tx = db.begin();
        tx.set_libs(libs).unwrap();
        let _ = tx.commit("empty pins");
        let snapshot = db.snapshot();
        let limits = sc_view::limits::Limits::default();
        let config = crate::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        };
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            config,
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let job = Job::new(Some(20));
        let error = Prepared::new(&snapshot.design, &catalog.budget(), &job)
            .err()
            .unwrap();
        assert_eq!(error.kind, sc_view::error::ErrorKind::ResourceExhausted);
        assert!(error.message.contains("work exhausted"));
    }
    #[test]
    fn area_threshold_reveals_pins_when_lowered() {
        let db = placed();
        let snapshot = db.snapshot();
        let d = &snapshot.design;
        let limits = sc_view::limits::Limits::default();
        let config = crate::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        };
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            config,
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let job = Job::new(None);
        let prepared = Prepared::new(d, &catalog.budget(), &job).unwrap();
        let mut owners = Vec::new();
        enumerate_owners(d, &prepared, &job, |owner| {
            owners.push(owner);
            Ok(())
        })
        .unwrap();
        let mut q = TileQuery {
            lease: sc_view::LeaseId(1),
            key: sc_view::ViewKey {
                session: sc_view::SessionId([1; 16]),
                design: 1,
                generation: 0,
                epoch: 1,
                revision: 0,
            },
            rect: rect(-10, -10, 200, 100),
            lod: 3,
            bounds: sc_view::request::TileBounds::Source,
            layers: vec![LayerKind::Pins],
            max_records: 1000,
            min_area: 5,
        };
        let mut count = 0;
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |_| {
                count += 1;
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(count, 0);
        q.min_area = 4;
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |_| {
                count += 1;
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(count, 8);
        q.min_area = 0;
        let mut exact = Vec::new();
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |leaf| {
                exact.push(leaf);
                Ok(())
            })
            .unwrap();
        }
        let mut oracle = Vec::new();
        super::super::enumerate(d, &job, |leaf| {
            if leaf.layer == LayerKind::Pins {
                oracle.push(leaf);
            }
            Ok(())
        })
        .unwrap();
        exact.sort();
        oracle.sort();
        assert_eq!(exact, oracle);
    }

    #[test]
    fn area_uses_both_dimensions_even_for_thin_routes() {
        use sc_core::id::LayerId;
        use sc_db::{RouteKind, RouteShape, RouteStatus, Seg, SegForm};
        assert_eq!(area([-10, 7, 990, 8]), 1000);
        assert!(area([-10, 7, 990, 8]) >= 500);
        assert_eq!(
            area([i32::MIN, i32::MIN, i32::MAX, i32::MAX]),
            u64::from(u32::MAX) * u64::from(u32::MAX)
        );
        let mut db = Db::new();
        db.configure_view_accounting(100_000);
        let mut tx = db.begin();
        tx.set_libs(library()).unwrap();
        let top = tx.add_module("top");
        let net = tx.add_net("n", top).unwrap();
        tx.add_seg(Seg {
            net,
            layer: LayerId::new(0),
            a: Point { x: -10, y: 7 },
            b: Point { x: 990, y: 8 },
            width: 0,
            ext_a: None,
            ext_b: None,
            kind: RouteKind::Regular,
            status: RouteStatus::Routed,
            shape: RouteShape::None,
            form: SegForm::Rect,
        })
        .unwrap();
        let _ = tx.commit("thin route");
        let snapshot = db.snapshot();
        let d = &snapshot.design;
        let limits = sc_view::limits::Limits::default();
        let config = crate::view::ViewConfig {
            handoff_slots: 2,
            anchors: 4,
            poll_interval: std::time::Duration::from_millis(1),
        };
        let (catalog, _) = crate::view::ViewCatalog::new(
            &limits,
            config,
            Arc::new(crate::view::SystemClock::default()),
        )
        .unwrap();
        let job = Job::new(None);
        let prepared = Prepared::new(d, &catalog.budget(), &job).unwrap();
        let mut owners = Vec::new();
        enumerate_owners(d, &prepared, &job, |owner| {
            owners.push(owner);
            Ok(())
        })
        .unwrap();
        let mut q = TileQuery {
            lease: sc_view::LeaseId(1),
            key: sc_view::ViewKey {
                session: sc_view::SessionId([1; 16]),
                design: 1,
                generation: 0,
                epoch: 1,
                revision: 0,
            },
            rect: rect(-20, 0, 1000, 20),
            lod: 3,
            bounds: sc_view::request::TileBounds::Source,
            layers: vec![LayerKind::Routes],
            max_records: 10,
            min_area: 1000,
        };
        let mut leaves = Vec::new();
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |leaf| {
                leaves.push(leaf);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(leaves.len(), 1);
        assert_eq!(leaves[0].coordinates, [-10, 7, 990, 8]);
        q.min_area = 1001;
        leaves.clear();
        for owner in &owners {
            expand_owner(d, &prepared, *owner, &q, &job, |leaf| {
                leaves.push(leaf);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(leaves.len(), 0);
    }
}
