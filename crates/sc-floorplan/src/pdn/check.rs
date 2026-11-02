//! `check`: the connectivity of the power grid.
//!
//! Three checks on the special wiring of the supply nets: every PG pin of a placed instance with
//! a shape on a routing layer touches a shape of its net on that layer; every crossing of a
//! horizontal and a vertical shape of one net on different layers that no blockage covers has a
//! via of the net inside the overlap between each pair of adjacent routing layers between them;
//! and the wiring of each net is one connected piece. The design rules of the shapes are not
//! checked here.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect};
use sc_core::id::{NetId, SegId, ViaId};
use sc_core::names::NameLookup;
use sc_db::library::{LayerKind, MasterClass, PinUse};
use sc_db::{PlaceStatus, RouteKind, Snapshot};

use super::build::via_layers;
use super::geom::{Index, blocked, layer_blockers, overlap, place_rect, seg_rect, touch};
use super::plan::next_routing;
use super::supply::{LISTED, PinSupplies, top_cells, top_net};
use crate::codes;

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
}

impl CheckReport {
    /// True when nothing is wrong.
    #[must_use]
    pub fn clean(&self) -> bool {
        self.unreached == 0 && self.missing == 0 && self.floating.values().all(|&n| n == 0)
    }

    /// The errors of the report: `FLP0028`, `FLP0029`, `FLP0030`, one per kind that has a
    /// finding.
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
        out
    }
}

struct Uf(Vec<usize>);

impl Uf {
    fn find(&mut self, mut a: usize) -> usize {
        while self.0[a] != a {
            self.0[a] = self.0[self.0[a]];
            a = self.0[a];
        }
        a
    }

    fn union(&mut self, a: usize, b: usize) {
        let (a, b) = (self.find(a), self.find(b));
        if a != b {
            let (lo, hi) = (a.min(b), a.max(b));
            self.0[hi] = lo;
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

fn layer_name(libs: &sc_db::LibSet, l: u32) -> String {
    libs.layers()
        .get(l as usize)
        .map_or_else(|| format!("#{l}"), |x| x.name.clone())
}

/// Closed containment of a point.
fn holds(r: &Rect, p: Point) -> bool {
    r.lo.x <= p.x && p.x <= r.hi.x && r.lo.y <= p.y && p.y <= r.hi.y
}

/// Checks the power grid of the design. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010` without a library or top module, `FLP0023` without supply nets.
#[allow(clippy::too_many_lines, reason = "three checks over one set of shapes")]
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
    // The vias of the supply nets: (via, net, at, bottom, top).
    let mut vias: Vec<(ViaId, NetId, Point, u32, u32)> = Vec::new();
    for i in 0..d.vias.len() {
        if !*d.vias.alive.get(i) {
            continue;
        }
        let v = d.vias.row(ViaId::new(i));
        if !is_supply(v.net) {
            continue;
        }
        if let Some((b, t)) = via_layers(d, libs, v.via) {
            vias.push((ViaId::new(i), v.net, v.at, b, t));
        }
    }
    let mut via_at: BTreeMap<(u32, u32, u32), Vec<Point>> = BTreeMap::new();
    for &(_, net, at, b, t) in &vias {
        via_at.entry((net.raw(), b, t)).or_default().push(at);
    }
    for v in via_at.values_mut() {
        v.sort_unstable();
    }

    let mut rep = CheckReport::default();

    // 1. PG pins.
    let mut rule = PinSupplies::new(data);
    for (inst, c) in top_cells(d, top) {
        let st = *d.insts.status.get(inst.raw());
        if st == PlaceStatus::Unplaced {
            continue;
        }
        let m = libs.master(c);
        if m.class == MasterClass::Block {
            rep.macro_pins += m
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
        let o = *d.insts.orient.get(inst.raw());
        for (p, &sup) in m.pins.iter().zip(rule.of(libs, c)) {
            if !matches!(p.use_, PinUse::Power | PinUse::Ground) {
                continue;
            }
            let shapes_on_routing: Vec<_> = p
                .shapes
                .iter()
                .filter(|s| {
                    libs.layers().get(s.layer.index()).map(|l| l.kind) == Some(LayerKind::Routing)
                })
                .collect();
            if shapes_on_routing.is_empty() {
                continue;
            }
            rep.pins += 1;
            let net = sup.and_then(|k| {
                let s = &data.supplies[k];
                nets.iter().find(|(n, _)| *n == s.net).map(|(_, x)| *x)
            });
            let reached = net.is_some_and(|net| {
                shapes_on_routing.iter().any(|s| {
                    let Some(r) = place_rect(s.rect, m.size, o, at) else {
                        return false;
                    };
                    index
                        .get(&(net.raw(), s.layer.raw()))
                        .is_some_and(|ix| !ix.query(&r, touch).is_empty())
                })
            });
            if !reached {
                rep.unreached += 1;
                if rep.unreached_list.len() < LISTED {
                    rep.unreached_list.push(format!(
                        "{}/{}",
                        d.name(*d.insts.name.get(inst.raw())),
                        p.name
                    ));
                }
            }
        }
    }

    // 2. Crossings: from each wide shape, the tall shapes of its net on other layers.
    for (k, &(_, net, layer, r)) in shapes.iter().enumerate() {
        if r.width() < r.height() {
            continue;
        }
        for (&(_, other_layer), ix) in index.range((net.raw(), 0)..=(net.raw(), u32::MAX)) {
            if other_layer == layer {
                continue;
            }
            for j in ix.query(&r, |a, b| overlap(a, b).is_some()) {
                let o = shapes[j].3;
                if o.width() >= o.height() || j == k {
                    continue;
                }
                let Some(x) = overlap(&r, &o) else { continue };
                let (lo, hi) = (layer.min(other_layer), layer.max(other_layer));
                if (lo..=hi).any(|l| blockers.get(l as usize).is_some_and(|b| blocked(&x, b))) {
                    rep.blocked += 1;
                    continue;
                }
                rep.crossings += 1;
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
                        if rep.missing_list.len() < LISTED {
                            rep.missing_list.push(format!(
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
                    rep.missing += 1;
                }
            }
        }
    }

    // 3. Floating: segments are nodes 0..n, vias n..n+m.
    let n = shapes.len();
    let mut uf = Uf((0..n + vias.len()).collect());
    for (k, &(_, net, layer, r)) in shapes.iter().enumerate() {
        if let Some(ix) = index.get(&(net.raw(), layer)) {
            for j in ix.query(&r, touch) {
                uf.union(k, j);
            }
        }
    }
    let mut first_at: BTreeMap<(u32, Point, u32), usize> = BTreeMap::new();
    for (vk, &(_, net, at, b, t)) in vias.iter().enumerate() {
        let node = n + vk;
        let probe = Rect { lo: at, hi: at };
        for l in [b, t] {
            if let Some(ix) = index.get(&(net.raw(), l)) {
                for j in ix.query(&probe, |a, _| holds(a, at)) {
                    uf.union(node, j);
                }
            }
            match first_at.get(&(net.raw(), at, l)) {
                Some(&o) => uf.union(node, o),
                None => {
                    first_at.insert((net.raw(), at, l), node);
                }
            }
        }
    }
    for (name, net) in &nets {
        let mut size: BTreeMap<usize, u64> = BTreeMap::new();
        for (k, s) in shapes.iter().enumerate() {
            if s.1 == *net {
                *size.entry(uf.find(k)).or_default() += 1;
            }
        }
        // The largest piece is the grid; on a tie the one with the lowest root.
        let grid = size
            .iter()
            .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
            .map(|(&r, _)| r);
        let mut floating = 0u64;
        for (k, s) in shapes.iter().enumerate() {
            if s.1 == *net && Some(uf.find(k)) != grid {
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
}
