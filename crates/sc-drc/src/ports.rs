//! The ports of pins that must be joined (`LEF58_MUSTJOINALLPORTS`): every port is connected to
//! the rest of its net by routed metal on its own (LEF/DEF 5.8, November 2024, Must Join All
//! Ports Rule).
//!
//! The terminals of a net are the ports of its pins that must be joined, one each, and every
//! other pin and I/O pin, one each. Regular and special wires and vias that touch on a layer, or
//! that a cut joins to the routing layer below or above it, are one piece; a terminal joins the
//! pieces that touch one of its shapes. Terminals are never joined to one another directly: the
//! shapes of two ports are no connection. A port is open when no routed metal joins it to the
//! piece that holds the most terminals (the first of them on a tie), or when that piece holds
//! the port alone.
//!
//! Only the nets with such a pin are read, each on its own and in parallel: time and memory grow
//! with the shapes of these nets. Finding them is one pass over the instances and one over the
//! shapes of the design, and neither happens when no cell of the library has such a pin.

use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_core::dsu::Dsu;
use craft_core::geom::{Orient, Point, Rect, place_rect};
use craft_core::id::{IoPinId, LibCellId, NetId, PinId, PortId};
use craft_db::library::{LayerKind, Master, MasterPin};
use craft_db::{Design, LibSet, MasterRef, PlaceStatus};
use craft_kernel::try_map;

use crate::antenna::union::pairs_within;
use crate::extract::io_pin_shape;
use crate::shape::{Class, Owner, Shape};
use crate::violation::{Rule, Violation};

/// The instance rows per task.
const GRAIN: u32 = 1 << 14;

/// One port of a pin, or one other pin of a net.
struct Terminal {
    /// Its shapes by library layer.
    shapes: Vec<(u16, Rect)>,
    /// A port of a pin that must be joined, with the marker of the violation when it is open.
    port: Option<(u16, Rect)>,
}

/// The master of a placed instance.
fn master_of<'a>(d: &Design, libs: &'a LibSet, inst: u32) -> Option<&'a Master> {
    let t = &d.insts;
    if !*t.alive.get(inst) || *t.status.get(inst) == PlaceStatus::Unplaced {
        return None;
    }
    match *t.master.get(inst) {
        MasterRef::LibCell(c) if c.raw() < libs.cell_count() => Some(libs.master(c)),
        _ => None,
    }
}

/// The nets with a pin that is `wanted`, ascending.
pub(crate) fn nets_with(
    d: &Design,
    libs: &LibSet,
    wanted: impl Fn(&MasterPin) -> bool + Sync,
) -> Result<Vec<u32>, Diagnostic> {
    let joined: Vec<bool> = (0..libs.cell_count())
        .map(|c| libs.master(LibCellId::new(c)).pins.iter().any(&wanted))
        .collect();
    if !joined.iter().any(|&j| j) {
        return Ok(Vec::new());
    }
    let rows: Vec<(u32, u32)> = (0..d.pins.len())
        .step_by(GRAIN as usize)
        .map(|s| (s, s.saturating_add(GRAIN).min(d.pins.len())))
        .collect();
    let parts = try_map(&rows, |_, &(s, e)| {
        let mut out = Vec::new();
        for q in s..e {
            if !*d.pins.alive.get(q) {
                continue;
            }
            let Some(net) = *d.pins.net.get(q) else {
                continue;
            };
            let inst = d.pins.inst.get(q).raw();
            let MasterRef::LibCell(c) = *d.insts.master.get(inst) else {
                continue;
            };
            if !joined.get(c.raw() as usize).copied().unwrap_or(false) {
                continue;
            }
            let Some(m) = master_of(d, libs, inst) else {
                continue;
            };
            let name = d.names.get(d.pins.port.get(q).raw());
            if m.pins
                .iter()
                .any(|p| wanted(p) && p.name.as_str() == name.as_ref())
            {
                out.push(net.raw());
            }
        }
        Ok(out)
    })?;
    let mut nets: Vec<u32> = parts.into_iter().flatten().collect();
    nets.sort_unstable();
    nets.dedup();
    Ok(nets)
}

/// The library pin of an instance pin and how its shapes are placed.
pub(crate) struct PlacedPin<'a> {
    pub(crate) mp: &'a MasterPin,
    size: Point,
    orient: Orient,
    at: Point,
}

impl PlacedPin<'_> {
    /// `s` on its layer in the design.
    pub(crate) fn place(&self, s: &craft_db::library::Shape) -> Option<(u16, Rect)> {
        Some((
            u16::try_from(s.layer.index()).ok()?,
            place_rect(s.rect, self.size, self.orient, self.at)?,
        ))
    }
}

/// The instance pin `pin`.
pub(crate) fn placed_pin<'a>(d: &Design, libs: &'a LibSet, pin: PinId) -> Option<PlacedPin<'a>> {
    let q = pin.raw();
    let inst = d.pins.inst.get(q).raw();
    let m = master_of(d, libs, inst)?;
    let name = d.names.get(d.pins.port.get(q).raw());
    let mp = m.pins.iter().find(|p| p.name.as_str() == name.as_ref())?;
    let t = &d.insts;
    Some(PlacedPin {
        mp,
        size: m.size,
        orient: *t.orient.get(inst),
        at: Point {
            x: *t.x.get(inst),
            y: *t.y.get(inst),
        },
    })
}

/// The terminals of the instance pin `pin`.
fn pin_terminals(d: &Design, libs: &LibSet, pin: PinId, out: &mut Vec<Terminal>) {
    let Some(p) = placed_pin(d, libs, pin) else {
        return;
    };
    let (mp, place) = (p.mp, |s: &craft_db::library::Shape| p.place(s));
    // A port without a shape is marked at the first shape of its pin.
    let first = mp.shapes.first().and_then(place);
    for group in mp.ports() {
        let shapes: Vec<(u16, Rect)> = group.iter().filter_map(place).collect();
        let port = (!mp.must_join_ports.is_empty())
            .then(|| {
                let (layer, rect) = shapes.first().copied().or(first)?;
                let all = shapes
                    .iter()
                    .filter(|s| s.0 == layer)
                    .fold(rect, |a, s| a.union(&s.1));
                Some((layer, all))
            })
            .flatten();
        out.push(Terminal { shapes, port });
    }
}

/// The open ports of net `net`: `routed` its wires and vias.
fn open_of(
    d: &Design,
    libs: &LibSet,
    net: u32,
    pins: &[PinId],
    io: &[u32],
    routed: &[(u16, Rect)],
) -> Vec<Violation> {
    let mut terminals = Vec::new();
    for &p in pins {
        pin_terminals(d, libs, p, &mut terminals);
    }
    for &r in io {
        if let Some((layer, rect, _)) = io_pin_shape(d, r, || {}) {
            terminals.push(Terminal {
                shapes: vec![(layer, rect)],
                port: None,
            });
        }
    }
    let open = open_terminals(libs, &terminals, routed);
    open.into_iter()
        .filter_map(|k| terminals[k].port)
        .map(|(layer, rect)| Violation {
            layer,
            rect,
            rule: Rule::OpenPort,
            owners: [Some(Owner::Net(net)), None],
            measure: None,
        })
        .collect()
}

/// The terminals that are not joined to the rest by `routed`, ascending.
fn open_terminals(libs: &LibSet, terminals: &[Terminal], routed: &[(u16, Rect)]) -> Vec<usize> {
    let layers = libs.layers();
    let routing = |l: &usize| layers.get(*l).is_some_and(|x| x.kind == LayerKind::Routing);
    // Items: the routed shapes, then the shapes of the terminals with their terminal.
    let mut items: Vec<(u16, Rect, Option<usize>)> =
        routed.iter().map(|&(l, r)| (l, r, None)).collect();
    for (k, t) in terminals.iter().enumerate() {
        items.extend(t.shapes.iter().map(|&(l, r)| (l, r, Some(k))));
    }
    // One node per item and per terminal.
    let n = items.len();
    let mut parent: Dsu = Dsu::new(n + terminals.len());
    let mut by_layer: BTreeMap<u16, Vec<usize>> = BTreeMap::new();
    for (i, &(layer, _, terminal)) in items.iter().enumerate() {
        by_layer.entry(layer).or_default().push(i);
        if let Some(k) = terminal {
            parent.union(index(i), index(n + k));
        }
    }
    // Two shapes of terminals are no connection, whatever their layers.
    let mut join = |a: usize, b: usize| {
        if items[a].2.is_none() || items[b].2.is_none() {
            parent.union(index(a), index(b));
        }
    };
    for (&layer, members) in &by_layer {
        let mut meet = vec![members.clone()];
        let l = usize::from(layer);
        if layers.get(l).is_some_and(|x| x.kind == LayerKind::Cut) {
            // A cut joins the routing layer below it and the one above it.
            for next in [
                (0..l).rev().find(routing),
                (l + 1..layers.len()).find(routing),
            ] {
                let Some(next) = next.and_then(|x| u16::try_from(x).ok()) else {
                    continue;
                };
                let mut both = members.clone();
                both.extend(by_layer.get(&next).into_iter().flatten());
                meet.push(both);
            }
        }
        for set in meet {
            let rects: Vec<Rect> = set.iter().map(|&i| items[i].1).collect();
            pairs_within(&rects, |a, b| join(set[a], set[b]));
        }
    }
    let roots: Vec<u32> = (0..terminals.len())
        .map(|k| parent.find(index(n + k)))
        .collect();
    let mut count: BTreeMap<u32, usize> = BTreeMap::new();
    for &r in &roots {
        *count.entry(r).or_default() += 1;
    }
    let most = count.values().copied().max().unwrap_or(0);
    let main = roots.iter().copied().find(|r| count[r] == most);
    (0..terminals.len())
        .filter(|&k| most < 2 || Some(roots[k]) != main)
        .collect()
}

fn index(i: usize) -> u32 {
    u32::try_from(i).unwrap_or(u32::MAX)
}

/// One [`Rule::OpenPort`] violation per port of a pin that must be joined that the routed metal
/// of `shapes` does not join to the rest of its net, in the order of the nets. `shapes` are
/// those of [`crate::extract::shapes_of`] for `d`.
///
/// # Errors
/// The first error of a task (none today).
pub fn open_ports(
    d: &Design,
    libs: &LibSet,
    shapes: &[Shape],
) -> Result<Vec<Violation>, Diagnostic> {
    let nets = nets_with(d, libs, |p| !p.must_join_ports.is_empty())?;
    if nets.is_empty() {
        return Ok(Vec::new());
    }
    let (routed, io) = metal_of(d, &nets, shapes)?;
    let net_pins = d.net_pins();
    let found = try_map(&nets, |k, &net| {
        let row = NetId::new(net).index();
        Ok(open_of(d, libs, net, net_pins.row(row), &io[k], &routed[k]))
    })?;
    Ok(found.into_iter().flatten().collect())
}

/// Per net of a list its shapes of one kind, by layer.
pub(crate) type PerNet = Vec<Vec<(u16, Rect)>>;

/// The routed metal of each net of `nets` (ascending) among `shapes`, and its I/O pins.
pub(crate) fn metal_of(
    d: &Design,
    nets: &[u32],
    shapes: &[Shape],
) -> Result<(PerNet, Vec<Vec<u32>>), Diagnostic> {
    let chunks: Vec<&[Shape]> = shapes.chunks(GRAIN as usize).collect();
    let parts = try_map(&chunks, |_, chunk| {
        let mut out = Vec::new();
        for s in *chunk {
            if s.class != Class::Fixed
                && let Owner::Net(n) = s.owner
                && let Ok(k) = nets.binary_search(&n)
            {
                out.push((k, (s.layer, s.rect)));
            }
        }
        Ok(out)
    })?;
    let mut routed: PerNet = vec![Vec::new(); nets.len()];
    for (k, shape) in parts.into_iter().flatten() {
        routed[k].push(shape);
    }
    let mut io: Vec<Vec<u32>> = vec![Vec::new(); nets.len()];
    for r in 0..d.io_pins.len() {
        let port: PortId = *d.io_pins.port.get(r);
        if let Some(n) = d.ports.net_of(port)
            && let Ok(k) = nets.binary_search(&n.raw())
            && d.io_pins.layer_of(IoPinId::new(r)).is_some()
        {
            io[k].push(r);
        }
    }
    Ok((routed, io))
}
