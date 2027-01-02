//! The RC network of a net from its stored global route and the real positions of its pins.
//!
//! The same geometry as [`crate::wire_geom`] (its `Layout` of runs, joins and pins, and the
//! tree of a net with no stored wire), with the sums split into pieces: a node at each pin, at
//! each point where a run meets what it joins and at the ends of the runs, a resistor for every
//! run piece between two of them, every via stack and every stub, and the capacitance of a
//! piece half on each of its two nodes. A delay then reads the resistance of its own path, and
//! the sums of the network are the sums of `net_rcs_pins` (up to the order of the float
//! additions). Wires are priced by `RateField::wire`, the one place that prices a wire.
//!
//! Work: one task per chunk of nets; the result is in net order and the same at any thread
//! count.

use craft_api::diag::Diagnostic;
use craft_core::geom::Point;
use craft_kernel::try_map;
use sc_grid::rates::RateField;
use sc_steiner::{Lut, SteinerKnobs, steiner};

use crate::grid::RouteGrid;
use crate::groute::{Groute, NetRoute};
use crate::wire_geom::{
    Layout, NET_CHUNK, Pins, add, add_segment, h_layer, lay_out, pads, pin_stack, stack,
};
use crate::wire_model::NetRc;

/// One node of the RC network of a net.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NetNode {
    /// The place in DBU.
    pub x: i64,
    /// The place in DBU.
    pub y: i64,
    /// The route layer of the node.
    pub layer: usize,
    /// The index of the pin (in the order `pins` gave them) when the node is that pin.
    pub pin: Option<usize>,
}

/// The RC network of a net: nodes, the resistors between them and the capacitance of each node
/// in fF.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Network {
    /// The nodes.
    pub nodes: Vec<NetNode>,
    /// The capacitance of each node in fF.
    pub c_ff: Vec<f64>,
    /// The resistors: two nodes and the resistance in kOhm.
    pub res: Vec<(u32, u32, f64)>,
}

/// The expected parasitics of one net: the sums and the network.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct NetParasitics {
    /// The sums.
    pub rc: NetRc,
    /// The network, `None` for a net with fewer than two pins.
    pub network: Option<Network>,
}

/// The network and the sums of one net as its pieces come.
struct Build {
    total: NetRc,
    net: Network,
}

impl Build {
    fn node(&mut self, at: (i64, i64), layer: usize, pin: Option<usize>) -> u32 {
        self.net.nodes.push(NetNode {
            x: at.0,
            y: at.1,
            layer,
            pin,
        });
        self.net.c_ff.push(0.0);
        u32::try_from(self.net.nodes.len() - 1).unwrap_or(u32::MAX)
    }

    /// One piece between the nodes `from` and `to`: what `fill` adds is its resistance (a
    /// resistor) and its capacitance (half to each node). A piece with one node at both ends
    /// and a resistance hangs the resistor on a node of no capacitance, so that none is lost.
    fn piece(&mut self, from: u32, to: u32, fill: impl FnOnce(&mut NetRc)) {
        let mut part = NetRc {
            len_um: vec![0.0; self.total.len_um.len()],
            ..NetRc::default()
        };
        fill(&mut part);
        self.total.c_ff += part.c_ff;
        self.total.r_kohm += part.r_kohm;
        for (sum, one) in self.total.len_um.iter_mut().zip(&part.len_um) {
            *sum += one;
        }
        let net = &mut self.net;
        net.c_ff[from as usize] += 0.5 * part.c_ff;
        net.c_ff[to as usize] += 0.5 * part.c_ff;
        if from != to {
            net.res.push((from, to, part.r_kohm));
        } else if part.r_kohm > 0.0 {
            let at = net.nodes[from as usize];
            net.nodes.push(NetNode { pin: None, ..at });
            net.c_ff.push(0.0);
            let hung = u32::try_from(net.nodes.len() - 1).unwrap_or(u32::MAX);
            net.res.push((from, hung, part.r_kohm));
        }
    }
}

/// The sums and the network of every routed net of `groute` from the real pins, in net order;
/// the network of a net with fewer than two pins is `None`.
///
/// # Errors
/// `STN0001` when the tables of the Steiner builder are damaged.
pub fn net_parasitics_pins(
    groute: &Groute,
    grid: &RouteGrid,
    field: &RateField,
    pins: Pins<'_>,
) -> Result<Vec<NetParasitics>, Diagnostic> {
    let lut = Lut::load()?;
    let knobs = SteinerKnobs::min_length();
    let routes: Vec<NetRoute<'_>> = groute.routes().collect();
    let chunks: Vec<usize> = (0..routes.len().div_ceil(NET_CHUNK)).collect();
    let parts = try_map(&chunks, |_, &chunk| {
        let mut out = Vec::new();
        let mut at = Vec::new();
        for r in &routes[chunk * NET_CHUNK..((chunk + 1) * NET_CHUNK).min(routes.len())] {
            at.clear();
            pins(r.net, &mut at);
            out.push(net_network(r, &at, grid, field, (&knobs, lut)));
        }
        Ok(out)
    })?;
    Ok(parts.into_iter().flatten().collect())
}

/// The sums and the network of one net `r` with its pins `at` (DBU, in the order the caller
/// numbers them): the runs of `r` when it has any, else the tree of the pins. The network is
/// `None` for fewer than two pins.
#[must_use]
pub fn net_network(
    r: &NetRoute<'_>,
    at: &[(i64, i64)],
    grid: &RouteGrid,
    field: &RateField,
    (knobs, lut): (&SteinerKnobs, &Lut),
) -> NetParasitics {
    let mut build = Build {
        total: NetRc {
            net: r.net,
            len_um: vec![0.0; field.layers().len()],
            ..NetRc::default()
        },
        net: Network::default(),
    };
    if at.len() >= 2 {
        if r.wires.is_empty() {
            tree_network(at, grid, field, (knobs, lut), &mut build);
        } else {
            wired_network(r, at, grid, field, &mut build);
        }
    }
    NetParasitics {
        rc: build.total,
        network: (at.len() >= 2).then_some(build.net),
    }
}

/// A net with no stored wire: the tree of its pins, each pin joined to the tree through the
/// stack from the pin layer, each edge a horizontal part, a stack at the corner, a vertical part.
fn tree_network(
    at: &[(i64, i64)],
    grid: &RouteGrid,
    field: &RateField,
    (knobs, lut): (&SteinerKnobs, &Lut),
    build: &mut Build,
) {
    let pts: Vec<(Point, u32)> = at
        .iter()
        .enumerate()
        .filter_map(|(k, &(x, y))| {
            Some((
                Point {
                    x: i32::try_from(x).ok()?,
                    y: i32::try_from(y).ok()?,
                },
                u32::try_from(k).ok()?,
            ))
        })
        .collect();
    let tree = steiner(&pts, knobs, lut);
    let [hl, vl] = grid.lowest();
    let (hl, vl) = (usize::from(hl), usize::from(vl));
    let nodes: Vec<u32> = tree
        .nodes
        .iter()
        .map(|p| build.node((i64::from(p.x), i64::from(p.y)), hl, None))
        .collect();
    for (idx, &(px, py)) in at.iter().enumerate() {
        let pin = build.node((px, py), 0, Some(idx));
        let here = |p: &Point| i64::from(p.x) == px && i64::from(p.y) == py;
        let found = if tree.nodes.get(idx).is_some_and(here) {
            Some(idx)
        } else {
            tree.nodes.iter().position(here)
        };
        let to = found.map_or(pin, |n| nodes[n]);
        build.piece(pin, to, |rc| {
            rc.r_kohm += pin_stack(field, h_layer(grid));
            rc.c_ff += field.pin_stack_ff(h_layer(grid));
        });
    }
    for &(from, to) in &tree.edges {
        let (p, q) = (tree.nodes[from as usize], tree.nodes[to as usize]);
        let (np, nq) = (nodes[from as usize], nodes[to as usize]);
        let (ax, ay, bx, by) = (
            i64::from(p.x),
            i64::from(p.y),
            i64::from(q.x),
            i64::from(q.y),
        );
        let hseg = |rc: &mut NetRc| add_segment(rc, field, hl, true, ay, (ax, bx));
        let vseg = |rc: &mut NetRc| add_segment(rc, field, vl, false, bx, (ay, by));
        if ax != bx && ay != by {
            let corner_h = build.node((bx, ay), hl, None);
            let corner_v = build.node((bx, ay), vl, None);
            build.piece(np, corner_h, hseg);
            build.piece(corner_h, corner_v, |rc| {
                rc.c_ff += field.stack_ff(hl, vl, [true; 2]);
                for l in hl.min(vl)..hl.max(vl) {
                    rc.r_kohm += field.layers()[l].via_up_kohm;
                }
            });
            build.piece(corner_v, nq, vseg);
        } else if ax != bx {
            build.piece(np, nq, hseg);
        } else if ay != by {
            build.piece(np, nq, vseg);
        }
    }
}

/// The points along every run (its pins, the runs it joins, the junctions with runs of its
/// direction), sorted, and a node at each.
struct RunNodes {
    pts: Vec<Vec<i64>>,
    nodes: Vec<Vec<u32>>,
}

impl RunNodes {
    fn new(layout: &Layout, build: &mut Build) -> Self {
        let runs = &layout.runs;
        let pts: Vec<Vec<i64>> = (0..runs.len())
            .map(|k| {
                let mut pts: Vec<i64> = runs[k].pins.iter().map(|p| p.0).collect();
                pts.extend(runs[k].joins.iter().map(|&j| runs[j].across));
                for &(q, span) in &runs[k].peers {
                    pts.push(layout.junction(k, q, span));
                }
                pts.sort_unstable();
                pts.dedup();
                pts
            })
            .collect();
        let nodes = (0..runs.len())
            .map(|k| {
                let w = &runs[k];
                pts[k]
                    .iter()
                    .map(|&along| {
                        let at = if w.horizontal {
                            (along, w.across)
                        } else {
                            (w.across, along)
                        };
                        build.node(at, w.layer, None)
                    })
                    .collect()
            })
            .collect();
        RunNodes { pts, nodes }
    }

    /// The node of run `k` at the coordinate `along`.
    fn at(&self, k: usize, along: i64) -> u32 {
        self.nodes[k][self.pts[k].binary_search(&along).unwrap_or(0)]
    }
}

/// A net with stored wires: the layout of its runs, then the pieces: the stacks between runs,
/// the pin stacks with their stubs and pads, and the wire between the nodes of each run.
fn wired_network(
    r: &NetRoute<'_>,
    at: &[(i64, i64)],
    grid: &RouteGrid,
    field: &RateField,
    build: &mut Build,
) {
    let layout = lay_out(r, at, grid);
    let nodes = RunNodes::new(&layout, build);
    stack_pieces(&layout, &nodes, grid, field, at, build);
    run_pieces(&layout, &nodes, field, build);
}

/// The vias: a stack for every pair of runs a stack joins, and for every pin its stack with the
/// pad on the first layer, the pads of the layers between, the stub across its run and the wire
/// from a pin off the cells of its run.
fn stack_pieces(
    layout: &Layout,
    nodes: &RunNodes,
    grid: &RouteGrid,
    field: &RateField,
    at: &[(i64, i64)],
    build: &mut Build,
) {
    let [ax, ay] = grid.tiles().axis();
    let runs = &layout.runs;
    let mut extra = vec![0_i64; runs.len()];
    for &(k, e) in &layout.loose {
        extra[k] += e;
    }
    for k in 0..runs.len() {
        for &q in runs[k]
            .joins
            .iter()
            .chain(runs[k].peers.iter().map(|p| &p.0))
        {
            if k >= q {
                continue;
            }
            let same = runs[k].horizontal == runs[q].horizontal;
            let (hr, vr) = if runs[k].horizontal { (k, q) } else { (q, k) };
            let place = if same {
                (runs[k].across, runs[k].span.0)
            } else {
                (runs[vr].across, runs[hr].across)
            };
            let (na, nb) = if same {
                let span = runs[k]
                    .peers
                    .iter()
                    .find(|x| x.0 == q)
                    .map_or(runs[k].span, |x| x.1);
                let junction = layout.junction(k, q, span);
                (nodes.at(k, junction), nodes.at(q, junction))
            } else {
                (nodes.at(k, runs[q].across), nodes.at(q, runs[k].across))
            };
            build.piece(na, nb, |rc| {
                rc.r_kohm += stack(field, runs[k].layer, runs[q].layer);
                rc.c_ff += field.stack_ff(runs[k].layer, runs[q].layer, [true; 2]);
                pads(rc, grid, field, (runs[k].layer, runs[q].layer), place);
            });
        }
        for (pi, p) in runs[k].pins.iter().enumerate() {
            let w = &runs[k];
            let (x, y) = if w.horizontal { (p.0, p.1) } else { (p.1, p.0) };
            let id = w.pin_ids[pi];
            let pin = build.node(at[id], 0, Some(id));
            let on_run = nodes.at(k, p.0);
            build.piece(pin, on_run, |rc| {
                rc.r_kohm += pin_stack(field, w.layer);
                rc.c_ff += field.pin_stack_ff(w.layer);
                let tile = grid.tiles().index(ax.at(x), ay.at(y));
                if w.layer > 0 {
                    add(rc, field, 0, tile, field.layers()[0].width_um);
                }
                pads(rc, grid, field, (0, w.layer), (x, y));
                let stub = (p.1 - w.across).abs();
                if stub > 0 {
                    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                    add(rc, field, 0, tile, stub as f64 / 1000.0);
                }
                if pi == 0 && extra[k] > 0 {
                    let (ex, ey) = if w.horizontal {
                        (w.pins[0].0, w.across)
                    } else {
                        (w.across, w.pins[0].0)
                    };
                    let loose = grid.tiles().index(ax.at(ex), ay.at(ey));
                    #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
                    add(rc, field, 0, loose, extra[k] as f64 / 1000.0);
                }
            });
        }
    }
}

/// The wire of every run, piece by piece between its nodes: the half width at the two ends and
/// the diagonal source term when the whole run is long enough.
fn run_pieces(layout: &Layout, nodes: &RunNodes, field: &RateField, build: &mut Build) {
    for (k, w) in layout.runs.iter().enumerate() {
        let pts = &nodes.pts[k];
        let (Some(&lo), Some(&hi)) = (pts.first(), pts.last()) else {
            continue;
        };
        #[allow(clippy::cast_precision_loss, reason = "a length in DBU")]
        let long = (hi - lo) as f64 / 1000.0 >= field.source_min_um(w.layer);
        let id = (w.layer, w.horizontal, w.across);
        let part = |rc: &mut NetRc, span: (i64, i64), ends: (bool, bool)| {
            let wire = field.wire(id.0, id.1, id.2, span, (long, ends.0, ends.1));
            rc.c_ff += wire.c_ff;
            rc.r_kohm += wire.r_kohm;
            rc.len_um[w.layer] += wire.len_um;
        };
        if pts.len() == 1 {
            let node = nodes.nodes[k][0];
            build.piece(node, node, |rc| part(rc, (lo, hi), (true, true)));
        }
        for i in 1..pts.len() {
            let ends = (i == 1, i == pts.len() - 1);
            build.piece(nodes.nodes[k][i - 1], nodes.nodes[k][i], |rc| {
                part(rc, (pts[i - 1], pts[i]), ends);
            });
        }
    }
}
