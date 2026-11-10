//! Where the pins of a net are, and what an instance is connected to: the data of the net
//! highlight and of the fly-lines.
//!
//! A point is [`sc_db::Design::pin_point`] for an instance pin and
//! [`sc_db::Design::port_point`] for a port. A pin without a point is still listed, with the
//! reason, so a count of pins stays a count of pins.

use std::collections::BinaryHeap;

use sc_core::id::{InstId, PinId, PortId};
use sc_db::library::PinDirection;
use sc_db::tables::PortDir;
use sc_db::{Design, MasterRef};

use super::net::{Endpoint, endpoint_row, net_endpoints_in};
use super::properties::instance_rect;
use super::{
    Error, Kind, Limits, NetIndex, Page, instance_live, invalid, net_live, not_found, page_limit,
    text,
};

/// What an endpoint does on its net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir {
    /// It drives the net: an output pin, or an input port.
    Driver,
    /// It reads the net: an input pin, or an output port.
    Load,
    /// Both ways, or not known (a pin the library does not describe).
    Bidir,
}

impl Dir {
    /// The name used in replies.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Dir::Driver => "driver",
            Dir::Load => "load",
            Dir::Bidir => "bidir",
        }
    }
}

/// An endpoint with its place and direction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PinPoint {
    pub endpoint: Endpoint,
    /// `[x, y]` in DBU, when the endpoint has a place.
    pub point: Option<[i32; 2]>,
    /// Why there is no point (`NoPoint::reason`), when there is none.
    pub no_point: Option<&'static str>,
    pub dir: Dir,
}

/// What one pin of an instance is connected to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Connection {
    /// The pin of the instance.
    pub pin: PinPoint,
    /// The net `(id, name)`, if the pin is connected.
    pub net: Option<(u32, String)>,
    /// The other endpoints of the net, nearest first (by Manhattan distance, then in creation
    /// order); at most `nearest` of them. The distance is measured from the first pin of the
    /// instance on this net that has a place, among the pins of the page.
    pub others: Vec<PinPoint>,
    /// How many other endpoints the net has.
    pub others_total: u64,
    /// True when `others` is shorter than `others_total`.
    pub cut: bool,
    /// `[x0, y0, x1, y1]` of every endpoint of the net that has a point (the pin included).
    pub bbox: Option<[i32; 4]>,
}

fn pin_dir(d: &Design, raw: u32) -> Dir {
    let inst = d.pins.inst.get(raw).raw();
    let (MasterRef::LibCell(cell), Some(libs)) = (*d.insts.master.get(inst), d.libs.as_ref())
    else {
        return Dir::Bidir;
    };
    if cell.raw() >= libs.cell_count() {
        return Dir::Bidir;
    }
    let name: &str = d.names.get(d.pins.port.get(raw).raw());
    match libs
        .master(cell)
        .pins
        .iter()
        .find(|p| p.name == name)
        .map(|p| p.direction)
    {
        Some(PinDirection::Output) => Dir::Driver,
        Some(PinDirection::Input | PinDirection::Internal) => Dir::Load,
        Some(PinDirection::Inout) | None => Dir::Bidir,
    }
}

fn port_dir(d: &Design, raw: u32) -> Dir {
    match *d.ports.dir.get(raw) {
        PortDir::Input => Dir::Driver,
        PortDir::Output => Dir::Load,
        PortDir::Inout => Dir::Bidir,
    }
}

/// The point and direction of an endpoint.
fn locate(d: &Design, index: &NetIndex, e: Endpoint) -> PinPoint {
    let (found, dir) = match e.kind {
        Kind::Port => (
            d.port_point_in(PortId::new(e.id), index.io_pins_of(e.id)),
            port_dir(d, e.id),
        ),
        _ => (d.pin_point(PinId::new(e.id)), pin_dir(d, e.id)),
    };
    let (point, no_point) = match found {
        Ok(p) => (Some([p.x, p.y]), None),
        Err(r) => (None, Some(r.reason())),
    };
    PinPoint {
        endpoint: e,
        point,
        no_point,
        dir,
    }
}

/// The live pins and ports of one raw net with their points, as [`net_endpoints_in`] pages them.
///
/// # Errors
/// As [`net_endpoints_in`].
pub fn net_points(
    d: &Design,
    index: &NetIndex,
    net: u32,
    after: u64,
    limit: usize,
    limits: &Limits,
) -> Result<Page<PinPoint>, Error> {
    let page = net_endpoints_in(d, index, net, after, limit, limits)?;
    Ok(Page {
        items: page
            .items
            .into_iter()
            .map(|e| locate(d, index, e))
            .collect(),
        next: page.next,
    })
}

/// What the scan collects for one net.
#[derive(Default)]
struct Acc {
    anchor: Option<[i32; 2]>,
    total: u64,
    bbox: Option<[i32; 4]>,
    /// The `nearest` smallest `(distance, row)` seen, largest on top.
    heap: BinaryHeap<(i64, u64)>,
}

fn grow(b: &mut Option<[i32; 4]>, p: [i32; 2]) {
    *b = Some(match *b {
        None => [p[0], p[1], p[0], p[1]],
        Some(o) => [
            o[0].min(p[0]),
            o[1].min(p[1]),
            o[2].max(p[0]),
            o[3].max(p[1]),
        ],
    });
}

fn manhattan(a: [i32; 2], b: [i32; 2]) -> i64 {
    (i64::from(a[0]) - i64::from(b[0])).abs() + (i64::from(a[1]) - i64::from(b[1])).abs()
}

/// The place of a pin row or port row.
fn row_place(d: &Design, index: &NetIndex, row: u64, pins: u64) -> Option<[i32; 2]> {
    let found = if row < pins {
        d.pin_point(PinId::new(u32::try_from(row).ok()?))
    } else {
        {
            let port = u32::try_from(row - pins).ok()?;
            d.port_point_in(PortId::new(port), index.io_pins_of(port))
        }
    };
    found.ok().map(|p| [p.x, p.y])
}

/// Takes the endpoint at `row` into the state of its net: the box, the count and the `nearest`
/// closest. `own` is true for a pin of the instance itself, which only grows the box.
fn visit(
    d: &Design,
    index: &NetIndex,
    state: &mut Acc,
    row: u64,
    pins: u64,
    own: bool,
    nearest: usize,
) {
    let place = row_place(d, index, row, pins);
    if let Some(at) = place {
        grow(&mut state.bbox, at);
    }
    if own {
        return;
    }
    state.total += 1;
    let dist = match (place, state.anchor) {
        (Some(at), Some(from)) => manhattan(at, from),
        // No place: after those that have a distance.
        (None, _) => i64::MAX,
        // Nothing to measure from: creation order.
        (Some(_), None) => 0,
    };
    state.heap.push((dist, row));
    if state.heap.len() > nearest {
        state.heap.pop();
    }
}

/// For each net of `nets`, the count, the box and the `nearest` closest other endpoints of the
/// instance `inst`, from the rows of the index: the pins of the net, then its ports.
fn collect(d: &Design, index: &NetIndex, inst: u32, nets: &[u32], acc: &mut [Acc], nearest: usize) {
    let pins = u64::from(d.pins.len());
    for (state, &net) in acc.iter_mut().zip(nets) {
        for &pin in index.pins_of(net) {
            let own = d.pins.inst.get(pin).raw() == inst;
            visit(d, index, state, u64::from(pin), pins, own, nearest);
        }
        for &port in index.ports_of(net) {
            visit(
                d,
                index,
                state,
                pins + u64::from(port),
                pins,
                false,
                nearest,
            );
        }
    }
}

/// The pins of an instance, `limit` per page, each with its net and the other endpoints of that
/// net: all of them when the net has at most `nearest` others, else the `nearest` closest, the
/// total and the box of the net. `after` is the index in the pin list of the instance.
///
/// The cost is the endpoints of the nets of the page (from the index). Memory: at most `nearest`
/// rows per net of the page, so `limit * nearest` rows.
///
/// # Errors
/// `NotFound` for a dead instance; `InvalidParams` for a bad page size, cursor or `nearest`
/// (zero or above `Limits::max_nearest`).
pub fn instance_connections(
    d: &Design,
    index: &NetIndex,
    inst: u32,
    after: u64,
    limit: usize,
    nearest: usize,
    limits: &Limits,
) -> Result<Page<Connection>, Error> {
    let limit = page_limit(limit, limits)?;
    if nearest == 0 || nearest > limits.max_nearest {
        return Err(invalid("`nearest` is zero or above the limit"));
    }
    if !instance_live(d, inst) {
        return Err(not_found(
            "the instance is not a live row with a live module",
        ));
    }
    let all = d.pins_of(InstId::new(inst));
    let start = usize::try_from(after).map_err(|_| invalid("cursor is past the last row"))?;
    if start > all.len() {
        return Err(invalid("cursor is past the last row"));
    }
    let end = start.saturating_add(limit).min(all.len());
    let own: Vec<(u32, Option<u32>)> = all[start..end]
        .iter()
        .map(|p| {
            (
                p.raw(),
                d.pins.net.get(p.raw()).map(sc_core::id::NetId::raw),
            )
        })
        .collect();
    let mut nets: Vec<u32> = own
        .iter()
        .filter_map(|&(_, net)| net)
        .filter(|&net| net_live(d, net))
        .collect();
    nets.sort_unstable();
    nets.dedup();
    let mut acc: Vec<Acc> = nets.iter().map(|_| Acc::default()).collect();
    for &(pin, net) in &own {
        let Some(slot) = net.and_then(|n| nets.binary_search(&n).ok()) else {
            continue;
        };
        if acc[slot].anchor.is_none()
            && let Ok(at) = d.pin_point(PinId::new(pin))
        {
            acc[slot].anchor = Some([at.x, at.y]);
        }
    }
    collect(d, index, inst, &nets, &mut acc, nearest);
    let mut items = Vec::with_capacity(own.len());
    for &(pin, net) in &own {
        let slot = net.and_then(|n| nets.binary_search(&n).ok().map(|s| (n, s)));
        items.push(connection(
            d,
            index,
            inst,
            pin,
            slot.map(|(n, s)| (n, &acc[s])),
            limits,
        )?);
    }
    Ok(Page {
        items,
        next: (end < all.len()).then_some(end as u64),
    })
}

/// The connection of one pin of the instance, given what the scan found for its net.
fn connection(
    d: &Design,
    index: &NetIndex,
    inst: u32,
    pin: u32,
    found: Option<(u32, &Acc)>,
    limits: &Limits,
) -> Result<Connection, Error> {
    let endpoint = Endpoint {
        kind: Kind::Pin,
        id: pin,
        name: text(d, d.pins.port.get(pin).raw(), limits),
        bit: d.pins.bit_of(PinId::new(pin)),
        owner_kind: Kind::Instance,
        owner_id: inst,
        owner_name: text(d, d.insts.name.get(inst).raw(), limits),
        rect: instance_rect(d, inst),
    };
    let pin = locate(d, index, endpoint);
    let Some((net, state)) = found else {
        return Ok(Connection {
            pin,
            net: None,
            others: Vec::new(),
            others_total: 0,
            cut: false,
            bbox: None,
        });
    };
    let pins = u64::from(d.pins.len());
    let mut rows: Vec<(i64, u64)> = state.heap.iter().copied().collect();
    rows.sort_unstable();
    let mut others = Vec::with_capacity(rows.len());
    for (_, row) in rows {
        if let Some(e) = endpoint_row(d, net, row, pins, limits)? {
            others.push(locate(d, index, e));
        }
    }
    Ok(Connection {
        pin,
        net: Some((net, text(d, d.nets.name.get(net).raw(), limits))),
        cut: (others.len() as u64) < state.total,
        others,
        others_total: state.total,
        bbox: state.bbox,
    })
}
