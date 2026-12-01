use sc_core::geom::{Orient, Point, sideways};
use sc_db::{Design, MasterRef, PlaceStatus};

use super::{Error, Kind, Limits, instance_live, module_live, net_live, not_found, text};

/// What is known about one object: a name, the box it occupies if it is placed, and an ordered
/// list of named values.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Properties {
    pub kind: Kind,
    pub id: u32,
    pub name: String,
    /// `[x0, y0, x1, y1]` in DBU, for a placed instance with a library master.
    pub rect: Option<[i32; 4]>,
    pub fields: Vec<(&'static str, String)>,
}

fn orient_name(o: Orient) -> &'static str {
    match o {
        Orient::N => "N",
        Orient::S => "S",
        Orient::E => "E",
        Orient::W => "W",
        Orient::FN => "FN",
        Orient::FS => "FS",
        Orient::FE => "FE",
        Orient::FW => "FW",
    }
}

/// `[x0, y0, x1, y1]` in DBU of a placed instance with a library master whose box fits 32 bits.
#[must_use]
pub fn instance_rect(d: &Design, id: u32) -> Option<[i32; 4]> {
    if *d.insts.status.get(id) == PlaceStatus::Unplaced {
        return None;
    }
    let MasterRef::LibCell(cell) = *d.insts.master.get(id) else {
        return None;
    };
    let libs = d.libs.as_ref()?;
    if cell.raw() >= libs.cell_count() {
        return None;
    }
    let orient = *d.insts.orient.get(id);
    let size = libs.master(cell).size;
    let s = if sideways(orient) {
        Point {
            x: size.y,
            y: size.x,
        }
    } else {
        size
    };
    let (x, y) = (*d.insts.x.get(id), *d.insts.y.get(id));
    let x1 = i32::try_from(i64::from(x) + i64::from(s.x)).ok()?;
    let y1 = i32::try_from(i64::from(y) + i64::from(s.y)).ok()?;
    Some([x, y, x1, y1])
}

fn instance(d: &Design, id: u32, limits: &Limits) -> Result<Properties, Error> {
    if !instance_live(d, id) {
        return Err(not_found(
            "the instance is not a live row with a live module",
        ));
    }
    let name = text(d, d.insts.name.get(id).raw(), limits);
    let mut fields = vec![(
        "module",
        text(
            d,
            d.modules.name.get(d.insts.parent.get(id).raw()).raw(),
            limits,
        ),
    )];
    match *d.insts.master.get(id) {
        MasterRef::Module(m) => {
            fields.push(("master_kind", "module".to_owned()));
            if module_live(d, m.raw()) {
                fields.push(("master", text(d, d.modules.name.get(m.raw()).raw(), limits)));
            }
        }
        MasterRef::LibCell(cell) => {
            fields.push(("master_kind", "library_cell".to_owned()));
            if let Some(libs) = &d.libs
                && cell.raw() < libs.cell_count()
            {
                let master = libs.master(cell);
                fields.push((
                    "master",
                    super::cut(&master.name, limits.max_text).to_owned(),
                ));
            }
        }
    }
    let status = *d.insts.status.get(id);
    fields.push((
        "status",
        match status {
            PlaceStatus::Unplaced => "unplaced",
            PlaceStatus::Placed => "placed",
            PlaceStatus::Fixed => "fixed",
        }
        .to_owned(),
    ));
    if status != PlaceStatus::Unplaced {
        let orient = *d.insts.orient.get(id);
        fields.push(("orientation", orient_name(orient).to_owned()));
        fields.push(("x", d.insts.x.get(id).to_string()));
        fields.push(("y", d.insts.y.get(id).to_string()));
    }
    let rect = instance_rect(d, id);
    Ok(Properties {
        kind: Kind::Instance,
        id,
        name,
        rect,
        fields,
    })
}

/// The properties of one live object.
///
/// # Errors
/// `NotFound` when the row does not exist, is deleted or has no live owner.
pub fn properties(d: &Design, kind: Kind, id: u32, limits: &Limits) -> Result<Properties, Error> {
    match kind {
        Kind::CtreeNode => Err(super::invalid(
            "a clock tree node is asked for by its reference, `ctree:<tree>/<node>`",
        )),
        Kind::Marker => Err(super::invalid(
            "a marker is asked for by its reference, `marker:<scope>/<n>`",
        )),
        Kind::HierNode => Err(super::invalid(
            "a hierarchy node is asked for by its reference, `hier:<node>`",
        )),
        Kind::Instance => instance(d, id, limits),
        Kind::Module => {
            if !module_live(d, id) {
                return Err(not_found("the module is not a live row"));
            }
            Ok(Properties {
                kind,
                id,
                name: text(d, d.modules.name.get(id).raw(), limits),
                rect: None,
                fields: vec![(
                    "top",
                    (d.top.map(sc_core::id::ModuleId::raw) == Some(id)).to_string(),
                )],
            })
        }
        Kind::Net => {
            if !net_live(d, id) {
                return Err(not_found("the net is not a live row with a live module"));
            }
            let mut fields = vec![(
                "module",
                text(
                    d,
                    d.modules.name.get(d.nets.parent.get(id).raw()).raw(),
                    limits,
                ),
            )];
            if let Some(v) = *d.nets.constant.get(id) {
                fields.push(("constant", u8::from(v).to_string()));
            }
            Ok(Properties {
                kind,
                id,
                name: text(d, d.nets.name.get(id).raw(), limits),
                rect: None,
                fields,
            })
        }
        Kind::Pin => {
            if id >= d.pins.len()
                || !*d.pins.alive.get(id)
                || !instance_live(d, d.pins.inst.get(id).raw())
            {
                return Err(not_found("the pin is not a live row with a live instance"));
            }
            let inst = d.pins.inst.get(id).raw();
            let mut fields = vec![("instance", text(d, d.insts.name.get(inst).raw(), limits))];
            if let Some(net) = *d.pins.net.get(id) {
                fields.push(("net", text(d, d.nets.name.get(net.raw()).raw(), limits)));
            }
            Ok(Properties {
                kind,
                id,
                name: text(d, d.pins.port.get(id).raw(), limits),
                rect: None,
                fields,
            })
        }
        Kind::Port => {
            if id >= d.ports.len()
                || !*d.ports.alive.get(id)
                || !module_live(d, d.ports.module.get(id).raw())
            {
                return Err(not_found("the port is not a live row with a live module"));
            }
            Ok(Properties {
                kind,
                id,
                name: text(d, d.ports.name.get(id).raw(), limits),
                rect: None,
                fields: vec![(
                    "module",
                    text(
                        d,
                        d.modules.name.get(d.ports.module.get(id).raw()).raw(),
                        limits,
                    ),
                )],
            })
        }
    }
}
