//! `check`: the connectivity of the power grid.
//!
//! Four checks on the special wiring of the supply nets: every PG pin of a placed instance with
//! a shape on a routing layer touches a shape of its net on that layer; every crossing of a
//! horizontal and a vertical shape of one net on different layers that no blockage covers, of a
//! pair of layers the plan connects, has a via of the net inside the overlap between each pair
//! of adjacent routing layers between them; the wires of each net are one connected piece; and
//! every special via of a net shares metal on both its layers with a wire or a via of the net
//! and reaches a wire. Wires and vias join through their metal on one layer. Pins are not in the
//! pieces, so a via that lands only on a pin counts as unconnected. The design rules of the shapes are not checked
//! here.
//!
//! All four run in parallel: the pins by chunks of instances, the crossings and the
//! connectivity one shape per task, with work stealing over the shapes, since a task costs what
//! its shape meets. A union of two shapes is a compare-and-swap that links the larger root to
//! the smaller, so a piece ends with its lowest node as the root at any thread count. The serial
//! parts are the grouping of the shapes by net and layer, one move per shape, and the merge of
//! the counts and of at most [`LISTED`] lines per task in input order. Peak memory is the
//! shapes, the vias and their index, whatever the thread count.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect, turn_rect};
use sc_core::id::{NetId, SegId, ViaId};
use sc_core::names::NameLookup;
use sc_db::library::{LayerKind, MasterClass, PinUse};
use sc_db::{Design, LibSet, PlaceStatus, RouteKind, Snapshot, ViaRef};

use super::build::via_layers;
use super::geom::{Bins, Index, blocked, layer_blockers, overlap, place_rect, seg_rect, touch};
use super::plan::next_routing;
use super::supply::{LISTED, PinSupplies, top_cells, top_net};
use crate::codes;

/// The instances of one task of the pin check.
const PIN_CHUNK: usize = 4096;

/// The result of [`check`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct CheckReport {
    /// PG pins with a shape on a routing layer, checked.
    pub pins: u64,
    /// Of them, those that touch no shape of their net, or match no supply net.
    pub unreached: u64,
    /// The first unreached pins as `instance/pin`.
    pub unreached_list: Vec<String>,
    /// PG pins of placed macros (block masters), not checked: the grid has no macro
    /// connection pattern.
    pub macro_pins: u64,
    /// Crossings checked.
    pub crossings: u64,
    /// Of them, those that lack a via of some layer pair.
    pub missing: u64,
    /// The first missing ones as `net (x, y) layer-layer`.
    pub missing_list: Vec<String>,
    /// Crossings that a blockage covers, not checked.
    pub blocked: u64,
    /// Floating segments of each supply net, by net name.
    pub floating: BTreeMap<String, u64>,
    /// The first floating segments as `net layer (x, y)`.
    pub floating_list: Vec<String>,
    /// Vias checked.
    pub vias: u64,
    /// Of them, those without a connection on one of their layers.
    pub unconnected_vias: u64,
    /// The first unconnected vias as `net layer (x, y)`, the layer where the metal ends, or the
    /// lower layer of a via tied to no wire.
    pub unconnected_via_list: Vec<String>,
}

impl CheckReport {
    /// True when nothing is wrong.
    #[must_use]
    pub fn clean(&self) -> bool {
        self.unreached == 0
            && self.missing == 0
            && self.unconnected_vias == 0
            && self.floating.values().all(|&n| n == 0)
    }

    /// The errors of the report: `FLP0028`, `FLP0029`, `FLP0030`, `FLP0053`, one per kind that
    /// has a finding.
    #[must_use]
    pub fn errors(&self) -> Vec<Diagnostic> {
        let mut out = Vec::new();
        if self.unreached > 0 {
            out.push(Diagnostic::new(
                codes::PIN_OFF_GRID,
                format!(
                    "{} of {} PG pins do not reach the power grid, for example {}",
                    self.unreached,
                    self.pins,
                    self.unreached_list.join(", ")
                ),
            ));
        }
        if self.missing > 0 {
            out.push(Diagnostic::new(
                codes::MISSING_VIA,
                format!(
                    "{} of {} crossings of the power grid have no via, for example {}",
                    self.missing,
                    self.crossings,
                    self.missing_list.join(", ")
                ),
            ));
        }
        let floating: u64 = self.floating.values().sum();
        if floating > 0 {
            let per: Vec<String> = self
                .floating
                .iter()
                .filter(|(_, n)| **n > 0)
                .map(|(k, n)| format!("{k}: {n}"))
                .collect();
            out.push(Diagnostic::new(
                codes::FLOATING,
                format!(
                    "{floating} shapes of the power grid are floating ({}), for example {}",
                    per.join(", "),
                    self.floating_list.join(", ")
                ),
            ));
        }
        if let Some(d) = self.via_error() {
            out.push(d);
        }
        out
    }

    /// The error `FLP0053`, when a via has no connection on one of its layers.
    fn via_error(&self) -> Option<Diagnostic> {
        (self.unconnected_vias > 0).then(|| {
            Diagnostic::new(
                codes::UNCONNECTED_VIA,
                format!(
                    "{} of {} vias of the power grid connect nothing on one of their layers, for example {}",
                    self.unconnected_vias,
                    self.vias,
                    self.unconnected_via_list.join(", ")
                ),
            )
        })
    }

    /// The note `FLP0054` with the first findings of each kind, when there is a finding of a
    /// grid shape: what `require = "report"` lists.
    #[must_use]
    pub fn listing(&self) -> Option<Diagnostic> {
        let mut parts = Vec::new();
        for (what, list) in [
            ("floating shapes", &self.floating_list),
            ("crossings without a via", &self.missing_list),
            ("unconnected vias", &self.unconnected_via_list),
        ] {
            if !list.is_empty() {
                parts.push(format!("{what}: {}", list.join(", ")));
            }
        }
        (!parts.is_empty()).then(|| {
            Diagnostic::new(
                codes::CHECK_LIST,
                format!(
                    "power grid, {} of {} vias unconnected; the first findings: {}",
                    self.unconnected_vias,
                    self.vias,
                    parts.join("; ")
                ),
            )
        })
    }
}

/// A union-find on atomics: a link goes from the larger root to the smaller, so the root of a
/// piece is its lowest node, whatever the order of the unions.
struct Uf(Vec<AtomicU32>);

impl Uf {
    fn new(n: usize) -> Uf {
        Uf((0..n)
            .map(|i| AtomicU32::new(u32::try_from(i).unwrap_or(u32::MAX)))
            .collect())
    }

    fn find(&self, a: usize) -> usize {
        let mut x = u32::try_from(a).unwrap_or(u32::MAX);
        loop {
            let parent = self.0[x as usize].load(Ordering::Acquire);
            if parent == x {
                return x as usize;
            }
            let grand = self.0[parent as usize].load(Ordering::Acquire);
            // Halving: a lost race leaves a parent that is still an ancestor.
            let _ = self.0[x as usize].compare_exchange(
                parent,
                grand,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            x = grand;
        }
    }

    fn union(&self, a: usize, b: usize) {
        let (mut a, mut b) = (self.find(a), self.find(b));
        while a != b {
            let (lo, hi) = (a.min(b), a.max(b));
            let root = u32::try_from(lo).unwrap_or(u32::MAX);
            let me = u32::try_from(hi).unwrap_or(u32::MAX);
            if self.0[hi]
                .compare_exchange(me, root, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return;
            }
            a = self.find(lo);
            b = self.find(hi);
        }
    }
}

/// Whether a point of `pts` (sorted by x, then y) is in the closed rectangle `r`: a binary
/// search per distinct x in the range, so the cost is the number of distinct x values in the
/// range times a logarithm, not the number of points with such an x.
fn any_in(pts: &[Point], r: &Rect) -> bool {
    let mut i = pts.partition_point(|p| (p.x, p.y) < (r.lo.x, r.lo.y));
    while let Some(p) = pts.get(i) {
        if p.x > r.hi.x {
            return false;
        }
        if p.y < r.lo.y {
            i = pts.partition_point(|q| (q.x, q.y) < (p.x, r.lo.y));
            continue;
        }
        if p.y <= r.hi.y {
            return true;
        }
        // Above the range: the next x, from the bottom of the range.
        let Some(nx) = p.x.checked_add(1) else {
            return false;
        };
        i = pts.partition_point(|q| (q.x, q.y) < (nx, r.lo.y));
    }
    false
}

fn layer_name(libs: &LibSet, l: u32) -> String {
    libs.layers()
        .get(l as usize)
        .map_or_else(|| format!("#{l}"), |x| x.name.clone())
}

/// The metal of a via definition on its two layers, relative to the origin: the union box of
/// its rectangles per layer, or the origin alone when the definition has no rectangles (a cut
/// pattern), so such a via joins what lies under its origin.
fn def_metal(d: &Design, libs: &LibSet, v: ViaRef, bottom: u32, top: u32) -> [Rect; 2] {
    let point = Rect {
        lo: Point::default(),
        hi: Point::default(),
    };
    let rects = match v {
        ViaRef::Lib(i) => libs.vias().get(i as usize).map(|x| x.shapes.clone()),
        ViaRef::Design(id) => d.via_defs.shapes_of(id.raw()),
    }
    .unwrap_or_default();
    let of = |layer: u32| {
        rects
            .iter()
            .filter(|s| s.layer.raw() == layer)
            .map(|s| s.rect)
            .reduce(|a, b| a.union(&b))
            .unwrap_or(point)
    };
    [of(bottom), of(top)]
}

/// A via of a supply net with its metal in the design, on its bottom and top layers.
struct GridVia {
    net: NetId,
    at: Point,
    layers: [u32; 2],
    metal: [Rect; 2],
    /// Special wiring. A via of regular wiring joins what it touches, and only a special via
    /// has to connect.
    special: bool,
}

/// The counts of the pin check of one chunk of instances.
#[derive(Default)]
struct PinCounts {
    pins: u64,
    macro_pins: u64,
    unreached: u64,
    first: Vec<String>,
}

/// The counts of the crossing check of one shape.
#[derive(Default)]
struct CrossCounts {
    crossings: u64,
    missing: u64,
    blocked: u64,
    first: Vec<String>,
}

/// Checks the power grid of the design. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010` without a library or top module, `FLP0023` without supply nets.
#[allow(clippy::too_many_lines, reason = "four checks over one set of shapes")]
pub fn check(snap: &Snapshot) -> Result<CheckReport, Diagnostic> {
    let (d, libs, top) = super::context(snap)?;
    let data = super::data_of(d)
        .filter(|x| !x.supplies.is_empty())
        .ok_or_else(|| {
            Diagnostic::new(
                codes::NO_SUPPLY,
                "the design has no supply nets; run `floorplan.supply_nets` first",
            )
        })?;
    let nets: Vec<(String, NetId)> = data
        .supplies
        .iter()
        .filter_map(|s| top_net(d, top, &s.net).map(|n| (s.net.clone(), n)))
        .collect();
    let net_name = |n: NetId| {
        nets.iter()
            .find(|(_, x)| *x == n)
            .map_or(String::new(), |(s, _)| s.clone())
    };
    let is_supply = |n: NetId| nets.iter().any(|(_, x)| *x == n);
    // The blockers of the design per layer. The blockages of a strategy are not among them:
    // they cut the strategy's own shapes when it is built, so no crossing of its shapes lies
    // in them, and they say nothing about the shapes of other strategies.
    let blockers = layer_blockers(d, libs);

    // The special segments of the supply nets.
    let mut shapes: Vec<(SegId, NetId, u32, Rect)> = Vec::new();
    for i in 0..d.segs.len() {
        if !*d.segs.alive.get(i) || *d.segs.kind.get(i) != RouteKind::Special {
            continue;
        }
        let s = d.segs.row(SegId::new(i));
        if !is_supply(s.net) {
            continue;
        }
        if let Some(r) = seg_rect(&s) {
            shapes.push((SegId::new(i), s.net, s.layer.raw(), r));
        }
    }
    let mut by: BTreeMap<(u32, u32), Vec<(Rect, usize)>> = BTreeMap::new();
    for (k, &(_, net, layer, r)) in shapes.iter().enumerate() {
        by.entry((net.raw(), layer)).or_default().push((r, k));
    }
    let index: BTreeMap<(u32, u32), Index> =
        by.into_iter().map(|(k, v)| (k, Index::new(v))).collect();

    // The vias of the supply nets, the metal of each definition worked out once.
    let mut metal_of: HashMap<ViaRef, [Rect; 2]> = HashMap::new();
    let mut vias: Vec<GridVia> = Vec::new();
    for i in 0..d.vias.len() {
        if !*d.vias.alive.get(i) {
            continue;
        }
        let v = d.vias.row(ViaId::new(i));
        if !is_supply(v.net) {
            continue;
        }
        let Some((b, t)) = via_layers(d, libs, v.via) else {
            continue;
        };
        let metal = *metal_of
            .entry(v.via)
            .or_insert_with(|| def_metal(d, libs, v.via, b, t));
        let place = |r: Rect| turn_rect(r, v.orient, v.at).unwrap_or(Rect { lo: v.at, hi: v.at });
        vias.push(GridVia {
            net: v.net,
            at: v.at,
            layers: [b, t],
            metal: [place(metal[0]), place(metal[1])],
            special: v.kind == RouteKind::Special,
        });
    }
    let mut via_at: BTreeMap<(u32, u32, u32), Vec<Point>> = BTreeMap::new();
    for v in &vias {
        via_at
            .entry((v.net.raw(), v.layers[0], v.layers[1]))
            .or_default()
            .push(v.at);
    }
    via_at.par_iter_mut().for_each(|(_, v)| v.par_sort());

    let mut rep = CheckReport::default();

    // 1. PG pins, by chunks of instances. The supplies of each master first, once per master.
    let mut rule = PinSupplies::new(data);
    let cells = top_cells(d, top);
    let mut supplies: BTreeMap<sc_core::id::LibCellId, Vec<Option<usize>>> = BTreeMap::new();
    for &(_, c) in &cells {
        supplies
            .entry(c)
            .or_insert_with(|| rule.of(libs, c).to_vec());
    }
    let pin_counts: Vec<PinCounts> = cells
        .par_chunks(PIN_CHUNK)
        .map(|chunk| {
            let mut o = PinCounts::default();
            for &(inst, c) in chunk {
                let st = *d.insts.status.get(inst.raw());
                if st == PlaceStatus::Unplaced {
                    continue;
                }
                let m = libs.master(c);
                if m.class == MasterClass::Block {
                    o.macro_pins += m
                        .pins
                        .iter()
                        .filter(|p| matches!(p.use_, PinUse::Power | PinUse::Ground))
                        .count() as u64;
                    continue;
                }
                let at = Point {
                    x: *d.insts.x.get(inst.raw()),
                    y: *d.insts.y.get(inst.raw()),
                };
                let or = *d.insts.orient.get(inst.raw());
                for (p, &sup) in m.pins.iter().zip(&supplies[&c]) {
                    if !matches!(p.use_, PinUse::Power | PinUse::Ground) {
                        continue;
                    }
                    let on_routing = |s: &&sc_db::library::Shape| {
                        libs.layers().get(s.layer.index()).map(|l| l.kind)
                            == Some(LayerKind::Routing)
                    };
                    if !p.shapes.iter().any(|s| on_routing(&s)) {
                        continue;
                    }
                    o.pins += 1;
                    let net = sup.and_then(|k| {
                        let s = &data.supplies[k];
                        nets.iter().find(|(n, _)| *n == s.net).map(|(_, x)| *x)
                    });
                    let reached = net.is_some_and(|net| {
                        p.shapes.iter().filter(on_routing).any(|s| {
                            let Some(r) = place_rect(s.rect, m.size, or, at) else {
                                return false;
                            };
                            index
                                .get(&(net.raw(), s.layer.raw()))
                                .is_some_and(|ix| !ix.query(&r, touch).is_empty())
                        })
                    });
                    if !reached {
                        o.unreached += 1;
                        if o.first.len() < LISTED {
                            o.first.push(format!(
                                "{}/{}",
                                d.name(*d.insts.name.get(inst.raw())),
                                p.name
                            ));
                        }
                    }
                }
            }
            o
        })
        .collect();
    for o in pin_counts {
        rep.pins += o.pins;
        rep.macro_pins += o.macro_pins;
        rep.unreached += o.unreached;
        let room = LISTED - rep.unreached_list.len();
        rep.unreached_list.extend(o.first.into_iter().take(room));
    }

    // 2. Crossings: from each wide shape, the tall shapes of its net on other layers, for the
    // pairs of layers the plan connects.
    let cross: Vec<CrossCounts> = shapes
        .par_iter()
        .enumerate()
        .map(|(k, &(_, net, layer, r))| {
            let mut o = CrossCounts::default();
            if r.width() < r.height() {
                return o;
            }
            for (&(_, other_layer), ix) in index.range((net.raw(), 0)..=(net.raw(), u32::MAX)) {
                if other_layer == layer {
                    continue;
                }
                let (lo, hi) = (layer.min(other_layer), layer.max(other_layer));
                if !data.connected(lo, hi) {
                    continue;
                }
                for j in ix.query(&r, |a, b| overlap(a, b).is_some()) {
                    let other = shapes[j].3;
                    if other.width() >= other.height() || j == k {
                        continue;
                    }
                    let Some(x) = overlap(&r, &other) else {
                        continue;
                    };
                    if (lo..=hi).any(|l| blockers.get(l as usize).is_some_and(|b| blocked(&x, b))) {
                        o.blocked += 1;
                        continue;
                    }
                    o.crossings += 1;
                    let mut cur = lo;
                    let mut ok = true;
                    while cur != hi {
                        let Some(nxt) = next_routing(libs, cur).filter(|&n| n <= hi) else {
                            ok = false;
                            break;
                        };
                        let has = via_at
                            .get(&(net.raw(), cur, nxt))
                            .is_some_and(|pts| any_in(pts, &x));
                        if !has {
                            ok = false;
                            if o.first.len() < LISTED {
                                o.first.push(format!(
                                    "{} ({}, {}) {}-{}",
                                    net_name(net),
                                    x.lo.x,
                                    x.lo.y,
                                    layer_name(libs, cur),
                                    layer_name(libs, nxt)
                                ));
                            }
                            break;
                        }
                        cur = nxt;
                    }
                    if !ok {
                        o.missing += 1;
                    }
                }
            }
            o
        })
        .collect();
    for o in cross {
        rep.crossings += o.crossings;
        rep.missing += o.missing;
        rep.blocked += o.blocked;
        let room = LISTED - rep.missing_list.len();
        rep.missing_list.extend(o.first.into_iter().take(room));
    }

    // 3. The pieces: wires are nodes 0..n, vias n..n+m. Wires join where they touch on one
    // layer, a via joins what touches its metal on each of its layers.
    let n = shapes.len();
    let uf = Uf::new(n + vias.len());
    shapes
        .par_iter()
        .enumerate()
        .for_each(|(k, &(_, net, layer, r))| {
            if let Some(ix) = index.get(&(net.raw(), layer)) {
                for j in ix.query(&r, touch) {
                    uf.union(k, j);
                }
            }
        });
    let mut metals: BTreeMap<(u32, u32), Vec<(Rect, usize)>> = BTreeMap::new();
    for (vk, v) in vias.iter().enumerate() {
        for side in 0..2 {
            metals
                .entry((v.net.raw(), v.layers[side]))
                .or_default()
                .push((v.metal[side], vk));
        }
    }
    let bins: BTreeMap<(u32, u32), Bins> = metals
        .into_par_iter()
        .map(|(k, items)| (k, Bins::new(items)))
        .collect();
    let dangling: Vec<Option<u32>> = vias
        .par_iter()
        .enumerate()
        .map(|(vk, v)| {
            let node = n + vk;
            let mut open = None;
            for side in 0..2 {
                let (layer, metal) = (v.layers[side], v.metal[side]);
                let mut found = false;
                if let Some(ix) = index.get(&(v.net.raw(), layer)) {
                    for j in ix.query(&metal, touch) {
                        uf.union(node, j);
                        found = true;
                    }
                }
                if let Some(b) = bins.get(&(v.net.raw(), layer)) {
                    b.for_touching(&metal, |other| {
                        if other != vk {
                            uf.union(node, n + other);
                            found = true;
                        }
                    });
                }
                if !found && open.is_none() {
                    open = Some(layer);
                }
            }
            open
        })
        .collect();
    let roots: Vec<usize> = (0..n).into_par_iter().map(|k| uf.find(k)).collect();
    // The pieces that hold a wire: a via in any other piece is tied to no wire, however many
    // vias it touches. A root is the lowest node of its piece, so a wire of a piece is its root.
    let via_roots: Vec<usize> = (0..vias.len())
        .into_par_iter()
        .map(|vk| uf.find(n + vk))
        .collect();
    for (vk, (v, open)) in vias.iter().zip(dangling).enumerate() {
        if !v.special {
            continue;
        }
        rep.vias += 1;
        let island = via_roots[vk] >= n;
        let Some(layer) = open.or(island.then_some(v.layers[0])) else {
            continue;
        };
        rep.unconnected_vias += 1;
        if rep.unconnected_via_list.len() < LISTED {
            rep.unconnected_via_list.push(format!(
                "{} {} ({}, {})",
                net_name(v.net),
                layer_name(libs, layer),
                v.at.x,
                v.at.y
            ));
        }
    }
    for (name, net) in &nets {
        let mut size: BTreeMap<usize, u64> = BTreeMap::new();
        for (k, s) in shapes.iter().enumerate() {
            if s.1 == *net {
                *size.entry(roots[k]).or_default() += 1;
            }
        }
        // The largest piece is the grid; on a tie the one with the lowest root.
        let grid = size
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(&r, _)| r);
        let mut floating = 0u64;
        for (k, s) in shapes.iter().enumerate() {
            if s.1 == *net && Some(roots[k]) != grid {
                floating += 1;
                if rep.floating_list.len() < LISTED {
                    rep.floating_list.push(format!(
                        "{name} {} ({}, {})",
                        layer_name(libs, s.2),
                        s.3.lo.x,
                        s.3.lo.y
                    ));
                }
            }
        }
        rep.floating.insert(name.clone(), floating);
    }
    Ok(rep)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_in_finds_points_in_a_range() {
        let p = |x, y| Point { x, y };
        let pts = vec![p(0, 0), p(0, 50), p(0, 900), p(10, -5), p(10, 20), p(30, 0)];
        let r = |x0, y0, x1, y1| Rect {
            lo: p(x0, y0),
            hi: p(x1, y1),
        };
        assert!(any_in(&pts, &r(0, 40, 0, 60)));
        assert!(!any_in(&pts, &r(0, 60, 9, 800)));
        assert!(any_in(&pts, &r(1, 10, 20, 30)));
        assert!(!any_in(&pts, &r(5, 30, 29, 40)));
        assert!(any_in(&pts, &r(-5, -5, 40, -5)));
        assert!(!any_in(&[], &r(0, 0, 1, 1)));
    }

    #[test]
    fn a_union_links_to_the_lowest_node_whatever_the_order() {
        let uf = Uf::new(6);
        uf.union(4, 5);
        uf.union(2, 5);
        uf.union(3, 3);
        uf.union(0, 2);
        assert_eq!(uf.find(5), 0);
        assert_eq!(uf.find(4), 0);
        assert_eq!(uf.find(3), 3);
        assert_eq!(uf.find(1), 1);
    }

    #[test]
    fn parallel_unions_end_in_one_piece_with_the_lowest_root() {
        let n = 10_000;
        let uf = Uf::new(n);
        (1..n)
            .into_par_iter()
            .rev()
            .for_each(|i| uf.union(i - 1, i));
        assert!((0..n).all(|i| uf.find(i) == 0));
    }
}
