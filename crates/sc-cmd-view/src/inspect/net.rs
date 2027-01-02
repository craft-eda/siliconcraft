use craft_core::id::{PinId, PortId};
use craft_db::Design;

use super::{
    Error, Kind, Limits, NetIndex, Page, instance_live, invalid, module_live, net_live, not_found,
    page_limit, text, text_of,
};

/// One end of a net: an instance pin or a module port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// `Pin` or `Port`.
    pub kind: Kind,
    pub id: u32,
    /// The pin or port name.
    pub name: String,
    /// The bit of a vector port or bus pin, if it has one.
    pub bit: Option<i32>,
    /// The instance of a pin, or the module of a port.
    pub owner_kind: Kind,
    pub owner_id: u32,
    pub owner_name: String,
    /// The box of the instance of a pin, when it is placed and has a library master.
    pub rect: Option<[i32; 4]>,
}

/// The live pins and ports connected to one raw net, in creation order (pins first). `after` is
/// the cursor of a previous page, 0 for the first.
///
/// A raw net is one net of one module. In a flattened design, which every placed design is, it is
/// the whole electrical net.
///
/// # Errors
/// `NotFound` for a dead net, `InvalidParams` for a bad page size or cursor.
pub fn net_endpoints(
    d: &Design,
    net: u32,
    after: u64,
    limit: usize,
    limits: &Limits,
) -> Result<Page<Endpoint>, Error> {
    let limit = page_limit(limit, limits)?;
    if !net_live(d, net) {
        return Err(not_found("the net is not a live row with a live module"));
    }
    let pins = u64::from(d.pins.len());
    let rows = pins + u64::from(d.ports.len());
    if after > rows {
        return Err(invalid("cursor is past the last row"));
    }
    let mut items = Vec::new();
    let mut at = after;
    while at < rows {
        let row = at;
        at += 1;
        let Some(endpoint) = endpoint_row(d, net, row, pins, limits)? else {
            continue;
        };
        if items.len() == limit {
            return Ok(Page {
                items,
                next: Some(row),
            });
        }
        items.push(endpoint);
    }
    Ok(Page { items, next: None })
}

/// The endpoint at row `row` of the pin rows then the port rows (`pins` is the pin row count), or
/// `None` when the row is not a live endpoint of `net`.
pub(crate) fn endpoint_row(
    d: &Design,
    net: u32,
    row: u64,
    pins: u64,
    limits: &Limits,
) -> Result<Option<Endpoint>, Error> {
    let endpoint = if row < pins {
        let raw = u32::try_from(row).map_err(|_| invalid("row id overflow"))?;
        let inst = d.pins.inst.get(raw).raw();
        if !*d.pins.alive.get(raw)
            || !instance_live(d, inst)
            || *d.pins.net.get(raw) != Some(craft_core::id::NetId::new(net))
        {
            return Ok(None);
        }
        Endpoint {
            kind: Kind::Pin,
            id: raw,
            name: text(d, d.pins.port.get(raw).raw(), limits),
            bit: d.pins.bit_of(PinId::new(raw)),
            owner_kind: Kind::Instance,
            owner_id: inst,
            owner_name: text_of(&d.inst_name(inst), limits),
            rect: super::properties::instance_rect(d, inst),
        }
    } else {
        let raw = u32::try_from(row - pins).map_err(|_| invalid("row id overflow"))?;
        let module = d.ports.module.get(raw).raw();
        if !*d.ports.alive.get(raw)
            || !module_live(d, module)
            || d.ports
                .net_of(PortId::new(raw))
                .map(craft_core::id::NetId::raw)
                != Some(net)
        {
            return Ok(None);
        }
        Endpoint {
            kind: Kind::Port,
            id: raw,
            name: text(d, d.ports.name.get(raw).raw(), limits),
            bit: d.ports.bit_of(PortId::new(raw)),
            owner_kind: Kind::Module,
            owner_id: module,
            owner_name: text(d, d.modules.name.get(module).raw(), limits),
            rect: None,
        }
    };
    Ok(Some(endpoint))
}

/// As [`net_endpoints`], from the rows of an index: the same page for the same cursor, in time
/// proportional to the endpoints of the net, not to the design.
///
/// # Errors
/// As [`net_endpoints`].
pub fn net_endpoints_in(
    d: &Design,
    index: &NetIndex,
    net: u32,
    after: u64,
    limit: usize,
    limits: &Limits,
) -> Result<Page<Endpoint>, Error> {
    let limit = page_limit(limit, limits)?;
    if !net_live(d, net) {
        return Err(not_found("the net is not a live row with a live module"));
    }
    let pins = u64::from(d.pins.len());
    if after > pins + u64::from(d.ports.len()) {
        return Err(invalid("cursor is past the last row"));
    }
    let (on_pins, on_ports) = (index.pins_of(net), index.ports_of(net));
    let total = on_pins.len() + on_ports.len();
    let row_at = |at: usize| {
        if at < on_pins.len() {
            u64::from(on_pins[at])
        } else {
            pins + u64::from(on_ports[at - on_pins.len()])
        }
    };
    // The first entry at or after the cursor.
    let (mut low, mut high) = (0, total);
    while low < high {
        let mid = low + (high - low) / 2;
        if row_at(mid) < after {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let mut items = Vec::new();
    for at in low..total {
        let row = row_at(at);
        let Some(endpoint) = endpoint_row(d, net, row, pins, limits)? else {
            continue;
        };
        if items.len() == limit {
            return Ok(Page {
                items,
                next: Some(row),
            });
        }
        items.push(endpoint);
    }
    Ok(Page { items, next: None })
}
