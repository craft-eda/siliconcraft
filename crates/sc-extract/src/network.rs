//! The graph of one net: nodes, resistors and the wires with the pieces between nodes.
//!
//! The database stores no connectivity. The nodes are the coordinates (per layer) of segment
//! ends, via points and the points of pins and ports; a segment is split where another node
//! lies on it, so a wire end on a wire is a junction. A wire end on nothing is a node like the
//! others. Everything is sorted, so the node numbering does not depend on the order of any
//! search.
//!
//! The working set is the shapes, pins and vias of the one net: `O(n)` for `n` shapes, built
//! and dropped per net.

use rstar::{AABB, PointDistance, RTree, RTreeObject};
use sc_core::geom::{Dbu, Point};
use sc_core::id::{LayerId, PinId, SegId, ViaId};
use sc_db::route_tables::{SegForm, ViaRef};
use sc_db::{Design, RcNode};

use crate::{Issue, IssueKind, Tech};

/// A straight piece of metal: its centre line from `lo` to `hi` along its direction, at
/// `fixed` across it. A point (`lo == hi`) carries a via landing, a connection end or a path
/// of length 0.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Wire {
    pub layer: LayerId,
    /// Along x (the centre line has a fixed y), else along y.
    pub horiz: bool,
    pub fixed: Dbu,
    pub lo: Dbu,
    pub hi: Dbu,
    /// The width across, in database units; 0 for a point.
    pub width: Dbu,
}

impl Wire {
    fn ends(&self) -> [(Dbu, Dbu); 2] {
        if self.horiz {
            [(self.lo, self.fixed), (self.hi, self.fixed)]
        } else {
            [(self.fixed, self.lo), (self.fixed, self.hi)]
        }
    }

    fn is_point(&self) -> bool {
        self.lo == self.hi
    }

    /// The nearest point of the centre line to `(x, y)`.
    fn nearest(&self, x: Dbu, y: Dbu) -> (Dbu, Dbu) {
        if self.horiz {
            (x.clamp(self.lo, self.hi), self.fixed)
        } else {
            (self.fixed, y.clamp(self.lo, self.hi))
        }
    }
}

/// The piece of a wire between two neighbouring nodes.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Piece {
    /// The node at `c0`.
    pub a: u32,
    /// The node at `c1`.
    pub b: u32,
    /// The start along the wire.
    pub c0: Dbu,
    /// The end along the wire, above `c0`.
    pub c1: Dbu,
}

/// The network of one net before the capacitance: nodes, resistors, wires and their pieces.
pub(crate) struct Graph {
    pub nodes: Vec<RcNode>,
    pub res: Vec<(u32, u32, f64)>,
    pub wires: Vec<Wire>,
    /// The pieces of each wire in order along it; none for a point.
    pub pieces: Vec<Vec<Piece>>,
}

/// The shapes and pins of one net.
pub(crate) struct NetShapes<'a> {
    pub design: &'a Design,
    pub tech: &'a Tech,
    pub segs: &'a [SegId],
    pub vias: &'a [ViaId],
    pub pins: &'a [PinId],
    /// The points of the I/O pins of the net.
    pub ports: &'a [Point],
}

/// A node position: layer and point. Its order is the order of the node numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    layer: u32,
    x: Dbu,
    y: Dbu,
}

struct Item {
    index: usize,
    env: AABB<[f64; 2]>,
}

impl RTreeObject for Item {
    type Envelope = AABB<[f64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        self.env
    }
}

impl PointDistance for Item {
    fn distance_2(&self, p: &[f64; 2]) -> f64 {
        rstar::Envelope::distance_2(&self.env, p)
    }
}

/// A via as it is used: its two metal layers and its resistance.
struct ViaUse {
    bottom: LayerId,
    top: LayerId,
    at: Point,
    r: f64,
}

fn at_layer(layer: LayerId, p: Point) -> Key {
    Key {
        layer: layer.raw(),
        x: p.x,
        y: p.y,
    }
}

/// The wire of a route segment, or `None` for a virtual connection and a segment that cannot
/// be used.
#[allow(
    clippy::many_single_char_names,
    reason = "the corners and sides of a rectangle"
)]
fn wire_of(d: &Design, seg: SegId) -> Result<Option<Wire>, ()> {
    let s = d.segs.row(seg);
    let (a, b) = (s.a, s.b);
    match s.form {
        SegForm::Virtual => Ok(None),
        SegForm::Path => {
            if a.y == b.y {
                Ok(Some(Wire {
                    layer: s.layer,
                    horiz: true,
                    fixed: a.y,
                    lo: a.x.min(b.x),
                    hi: a.x.max(b.x),
                    width: s.width,
                }))
            } else if a.x == b.x {
                Ok(Some(Wire {
                    layer: s.layer,
                    horiz: false,
                    fixed: a.x,
                    lo: a.y.min(b.y),
                    hi: a.y.max(b.y),
                    width: s.width,
                }))
            } else {
                Err(())
            }
        }
        SegForm::Rect => {
            // The centre line of the long side, shortened by half the short side at each end
            // (the ends of a path of that width reach as far as the rectangle).
            let (w, h) = (
                i64::from(b.x) - i64::from(a.x),
                i64::from(b.y) - i64::from(a.y),
            );
            if w < 0 || h < 0 {
                return Err(());
            }
            let mid =
                |l: Dbu, u: Dbu| Dbu::try_from(i64::midpoint(i64::from(l), i64::from(u))).ok();
            let half = |v: i64| Dbu::try_from(v / 2).ok();
            let wide = w >= h;
            if wide {
                let (Some(fixed), Some(e), Some(width)) =
                    (mid(a.y, b.y), half(h), Dbu::try_from(h).ok())
                else {
                    return Err(());
                };
                let (lo, hi) = (a.x + e, (b.x - e).max(a.x + e));
                Ok(Some(Wire {
                    layer: s.layer,
                    horiz: true,
                    fixed,
                    lo,
                    hi,
                    width,
                }))
            } else {
                let (Some(fixed), Some(e), Some(width)) =
                    (mid(a.x, b.x), half(w), Dbu::try_from(w).ok())
                else {
                    return Err(());
                };
                let (lo, hi) = (a.y + e, (b.y - e).max(a.y + e));
                Ok(Some(Wire {
                    layer: s.layer,
                    horiz: false,
                    fixed,
                    lo,
                    hi,
                    width,
                }))
            }
        }
    }
}

fn point_wire(layer: LayerId, p: Point) -> Wire {
    Wire {
        layer,
        horiz: true,
        fixed: p.y,
        lo: p.x,
        hi: p.x,
        width: 0,
    }
}

/// The two layers, the point and the resistance of a via, or `None` when its definition is not
/// there.
fn via_use(input: &NetShapes<'_>, via: ViaId, issues: &mut Vec<Issue>) -> Option<ViaUse> {
    let d = input.design;
    let tech = input.tech;
    let v = d.vias.row(via);
    let (bottom, top, own_r, name) = match v.via {
        ViaRef::Lib(i) => {
            let def = d.libs.as_ref()?.vias().get(i as usize)?;
            (def.bottom, def.top, def.r_kohm, def.name.clone())
        }
        ViaRef::Design(id) => {
            if id.raw() >= d.via_defs.len() || !d.via_defs.is_alive(id) {
                return None;
            }
            let def = d.via_defs.row(id);
            let cuts = d
                .via_defs
                .shapes_of(id.raw())
                .map(|s| s.iter().filter(|s| s.layer == def.cut).count())
                .filter(|&n| n > 0)
                .or_else(|| {
                    def.params.map(|p| {
                        usize::try_from(u64::from(p.rows) * u64::from(p.cols)).unwrap_or(1)
                    })
                })
                .unwrap_or(1);
            let per_cut = tech.layers.get(def.cut.index()).and_then(|l| l.via_r);
            #[allow(clippy::cast_precision_loss, reason = "a cut count is small")]
            let r = per_cut.map(|r| r / cuts.max(1) as f64);
            (
                def.bottom,
                def.top,
                r,
                d.names.get(def.name.raw()).to_string(),
            )
        }
    };
    if bottom.index() >= tech.layers.len() || top.index() >= tech.layers.len() {
        return None;
    }
    let r = own_r.unwrap_or_else(|| {
        issues.push(Issue::new(IssueKind::NoViaR, format!("via {name}")));
        0.0
    });
    Some(ViaUse {
        bottom,
        top,
        at: v.at,
        r,
    })
}

fn f(v: Dbu) -> f64 {
    f64::from(v)
}

/// The wires, connection ends and vias of the net.
struct Collected {
    /// The wires of the segments, then the points of the vias and connections.
    wires: Vec<Wire>,
    /// The number of wires that come from segments.
    n_wires: usize,
    links: Vec<(LayerId, Point, Point)>,
    via_uses: Vec<ViaUse>,
}

fn collect(input: &NetShapes<'_>, issues: &mut Vec<Issue>) -> Collected {
    let d = input.design;
    let tech = input.tech;
    let mut wires: Vec<Wire> = Vec::new();
    let mut links: Vec<(LayerId, Point, Point)> = Vec::new();
    for &seg in input.segs {
        let layer = *d.segs.layer.get(seg.raw());
        if layer.index() >= tech.layers.len() {
            issues.push(Issue::new(IssueKind::SkippedSeg, String::new()));
            continue;
        }
        match wire_of(d, seg) {
            Ok(Some(w)) => wires.push(w),
            Ok(None) => {
                let s = d.segs.row(seg);
                links.push((layer, s.a, s.b));
            }
            Err(()) => issues.push(Issue::new(IssueKind::SkippedSeg, String::new())),
        }
    }
    let mut via_uses = Vec::new();
    for &via in input.vias {
        match via_use(input, via, issues) {
            Some(u) => via_uses.push(u),
            None => issues.push(Issue::new(IssueKind::SkippedSeg, String::new())),
        }
    }
    // Landings and connection ends are points, so every node lies on a wire.
    let n_wires = wires.len();
    for u in &via_uses {
        wires.push(point_wire(u.bottom, u.at));
        wires.push(point_wire(u.top, u.at));
    }
    for &(layer, a, b) in &links {
        wires.push(point_wire(layer, a));
        wires.push(point_wire(layer, b));
    }
    Collected {
        wires,
        n_wires,
        links,
        via_uses,
    }
}

/// Builds the graph of a net, or `None` when it has no usable shape.
#[allow(
    clippy::too_many_lines,
    reason = "the steps of one construction, in order"
)]
pub(crate) fn build(input: &NetShapes<'_>, issues: &mut Vec<Issue>) -> Option<Graph> {
    let Collected {
        wires,
        n_wires,
        links,
        via_uses,
    } = collect(input, issues);
    let d = input.design;
    let tech = input.tech;
    if wires.is_empty() {
        return None;
    }
    let tree = RTree::bulk_load(
        wires
            .iter()
            .enumerate()
            .map(|(index, w)| {
                let [(x0, y0), (x1, y1)] = w.ends();
                Item {
                    index,
                    env: AABB::from_corners([f(x0), f(y0)], [f(x1), f(y1)]),
                }
            })
            .collect(),
    );

    let mut keys: Vec<Key> = wires
        .iter()
        .flat_map(|w| w.ends().map(|(x, y)| at_layer(w.layer, Point { x, y })))
        .collect();
    // Pins and ports join the nearest wire; the nearest point may be inside a wire.
    let mut attached: Vec<(Option<PinId>, Key)> = Vec::new();
    let mut attach = |p: Point, pin: Option<PinId>, keys: &mut Vec<Key>| {
        let at = [f(p.x), f(p.y)];
        let mut best: Option<(usize, LayerId)> = None;
        let mut first: Option<f64> = None;
        for (item, d2) in tree.nearest_neighbor_iter_with_distance_2(at) {
            match first {
                None => first = Some(d2),
                Some(f0) if d2 > f0 => break,
                Some(_) => {}
            }
            let w = &wires[item.index];
            let better = best.is_none_or(|(bi, bl)| (w.layer, item.index) < (bl, bi));
            if better {
                best = Some((item.index, w.layer));
            }
        }
        let Some((i, layer)) = best else { return };
        let (x, y) = wires[i].nearest(p.x, p.y);
        let key = at_layer(layer, Point { x, y });
        keys.push(key);
        attached.push((pin, key));
    };
    for &pin in input.pins {
        match d.pin_point(pin) {
            Ok(p) => attach(p, Some(pin), &mut keys),
            Err(_) => issues.push(Issue::new(IssueKind::NoPoint, String::new())),
        }
    }
    for &p in input.ports {
        attach(p, None, &mut keys);
    }
    keys.sort_unstable();
    keys.dedup();
    let index_of = |k: Key| {
        keys.binary_search(&k)
            .ok()
            .and_then(|i| u32::try_from(i).ok())
    };

    let mut nodes: Vec<RcNode> = keys
        .iter()
        .map(|k| RcNode {
            pin: None,
            at: Point { x: k.x, y: k.y },
            layer: Some(LayerId::new(k.layer)),
        })
        .collect();
    let mut res: Vec<(u32, u32, f64)> = Vec::new();
    // A pin takes the node at its point; a second pin there gets a node of its own, joined by
    // a resistor of 0.
    for &(pin, key) in &attached {
        let (Some(pin), Some(i)) = (pin, index_of(key)) else {
            continue;
        };
        if nodes[i as usize].pin.is_none() {
            nodes[i as usize].pin = Some(pin);
        } else {
            let extra = u32::try_from(nodes.len()).ok()?;
            let base = nodes[i as usize];
            nodes.push(RcNode {
                pin: Some(pin),
                ..base
            });
            res.push((i, extra, 0.0));
        }
    }

    // The keys of each wire: by (layer, x, y) for a vertical one and by (layer, y, x) for a
    // horizontal one.
    let mut by_y: Vec<(u32, Dbu, Dbu, u32)> = keys
        .iter()
        .enumerate()
        .filter_map(|(i, k)| Some((k.layer, k.y, k.x, u32::try_from(i).ok()?)))
        .collect();
    by_y.sort_unstable();
    let mut pieces: Vec<Vec<Piece>> = vec![Vec::new(); wires.len()];
    for (wi, w) in wires.iter().enumerate().take(n_wires) {
        if w.is_point() {
            continue;
        }
        let on: Vec<(Dbu, u32)> = if w.horiz {
            let from = by_y.partition_point(|e| (e.0, e.1, e.2) < (w.layer.raw(), w.fixed, w.lo));
            by_y[from..]
                .iter()
                .take_while(|e| (e.0, e.1, e.2) <= (w.layer.raw(), w.fixed, w.hi))
                .map(|e| (e.2, e.3))
                .collect()
        } else {
            let from =
                keys.partition_point(|k| (k.layer, k.x, k.y) < (w.layer.raw(), w.fixed, w.lo));
            keys[from..]
                .iter()
                .enumerate()
                .take_while(|(_, k)| (k.layer, k.x, k.y) <= (w.layer.raw(), w.fixed, w.hi))
                .filter_map(|(j, k)| Some((k.y, u32::try_from(from + j).ok()?)))
                .collect()
        };
        let layer = &tech.layers[w.layer.index()];
        let r_per_um = layer.r_per_um.unwrap_or_else(|| {
            issues.push(Issue::new(IssueKind::NoLayerR, layer.name.clone()));
            0.0
        });
        let scale = if w.width > 0 && layer.width > 0 {
            f(layer.width) / f(w.width)
        } else {
            1.0
        };
        for pair in on.windows(2) {
            let ((c0, a), (c1, b)) = (pair[0], pair[1]);
            let um = f(c1 - c0) / 1000.0;
            res.push((a, b, um * r_per_um * scale));
            pieces[wi].push(Piece { a, b, c0, c1 });
        }
    }
    for u in &via_uses {
        let (Some(a), Some(b)) = (
            index_of(at_layer(u.bottom, u.at)),
            index_of(at_layer(u.top, u.at)),
        ) else {
            continue;
        };
        if a != b {
            res.push((a, b, u.r));
        }
    }
    for &(layer, p, q) in &links {
        if let (Some(a), Some(b)) = (index_of(at_layer(layer, p)), index_of(at_layer(layer, q)))
            && a != b
        {
            res.push((a, b, 0.0));
        }
    }
    Some(Graph {
        nodes,
        res,
        wires,
        pieces,
    })
}
