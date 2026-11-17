//! `check`: the connectivity of the power grid.
//!
//! The checks on the special wiring of the supply nets and the shapes around it: every PG pin
//! of a placed instance with a shape on a routing layer touches a shape of its net on that
//! layer; every crossing of a horizontal and a vertical shape of one net on different layers
//! that no blockage covers, of a pair of layers the plan connects, has a via of the net inside
//! the overlap between each pair of adjacent routing layers between them; the wires of each net
//! are one connected piece; every special via of a net shares metal on both its layers with a
//! wire or a via of the net and reaches a wire; no special shape or via metal of one net
//! overlaps or touches a special shape, a pin or an obstruction of another (the short rule of
//! the design rule engine, `sc-drc`, run on the shapes that are in the design); and the core
//! ring and the core supply pads (see `core_ring_checks`). Wires and vias join through their
//! metal on one layer. Pins are not in the pieces, so a via that lands only on a pin counts as
//! unconnected. The other design rules of the shapes are the work of `route.check`.
//!
//! All of them run in parallel: the pins by chunks of instances, the crossings and the
//! connectivity one shape per task, with work stealing over the shapes, since a task costs what
//! its shape meets. A union of two shapes is a compare-and-swap that links the larger root to
//! the smaller, so a piece ends with its lowest node as the root at any thread count. The serial
//! parts are the grouping of the shapes by net and layer, one move per shape, and the merge of
//! the counts and of at most [`LISTED`] lines per task in input order. Peak memory is the
//! shapes, the vias and their index, whatever the thread count.
//!
//! The short check extracts, in the task that reads each 4096 rows of a table, only the shapes
//! it needs: the special shapes and vias of the supply nets and the pin and obstruction shapes
//! of cells on routing layers that belong to a supply net, to unconnected power or ground pins
//! or to an obstruction (never a signal pin). Its memory is those shapes, their polygons and
//! the local engines of the windows (a bounded number of shapes each), and its time is that of
//! one pass over the tables, the polygons of those shapes and, per window, the maximal
//! rectangles that meet: no rule other than the short rule runs.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};

use rayon::prelude::*;
use sc_api::diag::Diagnostic;
use sc_core::geom::{Point, Rect, turn_rect};
use sc_core::id::{NetId, SegId, ViaId};
use sc_core::names::NameLookup;
use sc_db::library::{LayerKind, MasterClass, PinUse};
use sc_db::{Design, LibSet, MasterRef, PlaceStatus, RouteKind, Snapshot, ViaRef};

use super::build::via_layers;
use super::geom::{Bins, Index, blocked, layer_blockers, overlap, place_rect, seg_rect, touch};
use super::plan::next_routing;
use super::supply::{LISTED, PinSupplies, top_cells, top_net};
use crate::codes;

/// A core ring: its net and its region (`None` is the core).
type RingKey = (u32, Option<(i32, i32, i32, i32)>);

/// The root of `x` in a parent list, shortening the path.
fn find(p: &mut [usize], mut x: usize) -> usize {
    while p[x] != x {
        p[x] = p[p[x]];
        x = p[x];
    }
    x
}

/// The instances of one task of the pin check.
const PIN_CHUNK: usize = 4096;

/// The result of [`check`].
#[derive(Debug, Default, PartialEq)]
pub struct CheckReport {
    /// The notes of the design rule engine on its technology and shapes (a via with no
    /// rectangles, say), for the caller to report.
    pub notes: Vec<Diagnostic>,
    /// PG pins with a shape on a routing layer, checked.
    pub pins: u64,
    /// Of them, those that touch no shape of their net, or match no supply net.
    pub unreached: u64,
    /// The first unreached pins as `instance/pin`.
    pub unreached_list: Vec<String>,
    /// Crossings checked.
    pub crossings: u64,
    /// Of them, those that lack a via of some layer pair.
    pub missing: u64,
    /// The first missing ones as `net (x, y) layer-layer`.
    pub missing_list: Vec<String>,
    /// Crossings that a blockage covers, not checked.
    pub blocked: u64,
    /// Crossings whose stack of vias the build left out at a pin of a macro of another net, as
    /// its strategy records them: not checked, and no other crossing is exempt for a pin.
    pub left_out: u64,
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
    /// Core supply pads on a supply net of the grid, checked.
    pub pads: u64,
    /// Of them, those whose pin touches no shape of the core grid.
    pub unreached_pads: u64,
    /// The first unreached pads as `pad (net)`.
    pub unreached_pad_list: Vec<String>,
    /// Straps from the ring to pads, checked.
    pub pad_straps: u64,
    /// Of them, those that touch no pad pin of their net.
    pub open_straps: u64,
    /// The first of them as `net layer (x, y)`.
    pub open_strap_list: Vec<String>,
    /// Of them, those not in one piece with a band of the ring of their net.
    pub loose_straps: u64,
    /// The first of them as `net layer (x, y)`.
    pub loose_strap_list: Vec<String>,
    /// Core rings (one net and one region), checked.
    pub rings: u64,
    /// Of them, those with a side missing or cut, with what is missing.
    pub open_ring_list: Vec<String>,
    /// Of them, those whose bands are not one piece, with the corner.
    pub ring_pieces_list: Vec<String>,
    /// Pairs of special shapes or via metal of different nets that overlap or touch on a layer.
    pub shorts: u64,
    /// The first pairs as `net and net, layer (x, y)`.
    pub short_list: Vec<String>,

    /// The core supply roles whose net is no supply net of the polarity of the role.
    pub polarity_list: Vec<String>,
}

impl CheckReport {
    /// True when nothing is wrong.
    #[must_use]
    pub fn clean(&self) -> bool {
        self.unreached == 0
            && self.missing == 0
            && self.unconnected_vias == 0
            && self.unreached_pads == 0
            && self.open_straps == 0
            && self.loose_straps == 0
            && self.shorts == 0
            && self.open_ring_list.is_empty()
            && self.ring_pieces_list.is_empty()
            && self.polarity_list.is_empty()
            && self.floating.values().all(|&n| n == 0)
    }

    /// The errors of the report: `FLP0028`, `FLP0029`, `FLP0030`, `FLP0053`, one per kind that
    /// has a finding.
    #[must_use]
    #[allow(clippy::too_many_lines, reason = "one error per kind of finding")]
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
        if !self.polarity_list.is_empty() {
            out.push(Diagnostic::new(
                codes::PAD_NET_POLARITY,
                format!(
                    "the net of a core supply role is no supply net of the right polarity: {}",
                    self.polarity_list.join("; ")
                ),
            ));
        }
        if self.shorts > 0 {
            out.push(Diagnostic::new(
                codes::SHORT,
                format!(
                    "{} pairs of special shapes or via metal of different nets overlap or touch, for example {}",
                    self.shorts,
                    self.short_list.join(", ")
                ),
            ));
        }
        if !self.open_ring_list.is_empty() {
            out.push(Diagnostic::new(
                codes::RING_OPEN,
                format!(
                    "{} of {} core rings have a side missing or cut: {}",
                    self.open_ring_list.len(),
                    self.rings,
                    self.open_ring_list.join("; ")
                ),
            ));
        }
        if !self.ring_pieces_list.is_empty() {
            out.push(Diagnostic::new(
                codes::RING_PIECES,
                format!(
                    "{} of {} core rings are not one connected piece: {}",
                    self.ring_pieces_list.len(),
                    self.rings,
                    self.ring_pieces_list.join("; ")
                ),
            ));
        }
        if self.open_straps > 0 {
            out.push(Diagnostic::new(
                codes::PAD_STRAP_OPEN,
                format!(
                    "{} of {} pad straps touch no pin of a core supply pad of their net, for example {}",
                    self.open_straps,
                    self.pad_straps,
                    self.open_strap_list.join(", ")
                ),
            ));
        }
        if self.loose_straps > 0 {
            out.push(Diagnostic::new(
                codes::PAD_STRAP_OFF_RING,
                format!(
                    "{} of {} pad straps are not in one piece with a band of the ring of their net, for example {}",
                    self.loose_straps,
                    self.pad_straps,
                    self.loose_strap_list.join(", ")
                ),
            ));
        }
        if self.unreached_pads > 0 {
            out.push(Diagnostic::new(
                codes::PAD_UNREACHED,
                format!(
                    "{} of {} core supply pads do not reach the core grid, for example {}",
                    self.unreached_pads,
                    self.pads,
                    self.unreached_pad_list.join(", ")
                ),
            ));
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
pub(super) fn def_metal(d: &Design, libs: &LibSet, v: ViaRef, bottom: u32, top: u32) -> [Rect; 2] {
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
    unreached: u64,
    first: Vec<String>,
}

/// The counts of the crossing check of one shape.
#[derive(Default)]
struct CrossCounts {
    crossings: u64,
    missing: u64,
    blocked: u64,
    left_out: u64,
    first: Vec<String>,
}

/// Checks the power grid of the design. Nothing changes the design.
///
/// # Errors
/// `FLP0009`, `FLP0010` without a library or top module, `FLP0023` without supply nets.
pub fn check(snap: &Snapshot) -> Result<CheckReport, Diagnostic> {
    check_with(snap, &sc_kernel::Job::default())
}

/// [`check`] on the job of the command: the short check charges it and stops when it is
/// cancelled.
///
/// # Errors
/// As [`check`], and `KRN0003` when `job` is cancelled or its budget is spent.
#[allow(clippy::too_many_lines, reason = "four checks over one set of shapes")]
pub fn check_with(snap: &Snapshot, job: &sc_kernel::Job) -> Result<CheckReport, Diagnostic> {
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
    // The crossings whose stack of vias the build left out at a pin of a macro, by net, centre and
    // layers: exactly these need no via.
    let left_out: std::collections::HashSet<(u32, Point, u32, u32)> = data
        .strategies
        .iter()
        .zip(&data.built)
        .filter_map(|(s, b)| Some((s, b.as_ref()?)))
        .flat_map(|(s, b)| {
            b.left_out.iter().filter_map(|l| {
                let net = top_net(d, top, s.nets.get(l.net as usize)?)?;
                Some((net.raw(), l.at, l.bottom, l.top))
            })
        })
        .collect();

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
    let mut grids: BTreeMap<u32, usize> = BTreeMap::new();

    // 1. PG pins, by chunks of instances. The supplies of each master first, once per master.
    let mut rule = PinSupplies::new(data);
    let cells = top_cells(d, top);
    let mut supplies: BTreeMap<sc_core::id::LibCellId, Vec<Option<usize>>> = BTreeMap::new();
    for &(_, c) in &cells {
        supplies
            .entry(c)
            .or_insert_with(|| rule.of(libs, c).to_vec());
    }
    // With I/O rules the pad ring is checked by `floorplan.pin_check` and the pad check below;
    // without them the pad cells are cells like any other.
    let io_rules = sc_pins::record_of(d).is_some_and(|r| r.io.is_some());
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
                if io_rules && (m.class == MasterClass::Pad || m.io.is_some()) {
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
                    // The stack the build left out at a pin of a macro of another net.
                    let at = Point {
                        x: x.lo.x + sc_core::geom::Dbu::try_from(x.width() / 2).unwrap_or(0),
                        y: x.lo.y + sc_core::geom::Dbu::try_from(x.height() / 2).unwrap_or(0),
                    };
                    if left_out.contains(&(net.raw(), at, lo, hi)) {
                        o.left_out += 1;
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
        rep.left_out += o.left_out;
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
        if let Some(g) = grid {
            grids.insert(net.raw(), g);
        }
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
    // 4. Shorts: the design rule engine finds the shorts of the shapes that are in the design,
    // whatever the build meant: special shapes and via metal of the supply nets, and the pins
    // and obstructions of cells on routing layers that belong to a supply net, to unconnected
    // power or ground pins or to an obstruction. The pins of an I/O cell are on the net the I/O
    // rules give their name, the PG pins of the other cells on the net of the supply rule.
    let supply_rules = super::supply::supply_pins(d)?;
    let io = sc_pins::record_of(d).and_then(|r| r.io.as_ref());
    let supply = |row: u32, pin: &str| -> Option<u32> {
        if let (Some(io), MasterRef::LibCell(c)) = (io, *d.insts.master.get(row)) {
            let m = libs.master(c);
            if m.class == MasterClass::Pad || m.io.is_some() {
                return io
                    .ring_net(pin)
                    .and_then(|n| top_net(d, top, n))
                    .map(NetId::raw);
            }
        }
        supply_rules
            .iter()
            .find(|s| s.pins.iter().any(|p| p == pin))
            .map(|s| s.net.raw())
    };
    let routing = |layer: u16| {
        libs.layers().get(usize::from(layer)).map(|l| l.kind) == Some(LayerKind::Routing)
    };
    let keep = |x: &sc_drc::Shape| -> bool {
        use sc_drc::{Class, Owner};
        match (x.class, x.owner) {
            (Class::Special | Class::SpecialVia, Owner::Net(n)) => is_supply(NetId::new(n)),
            (Class::Fixed, Owner::Net(n)) => routing(x.layer) && is_supply(NetId::new(n)),
            (
                Class::Fixed,
                Owner::FloatingPower | Owner::FloatingGround | Owner::Obstruction(_),
            ) => routing(x.layer),
            _ => false,
        }
    };
    // The notes of the technology are about rules the short check does not use.
    let (tech, _) = sc_drc::Tech::new(
        libs.layers(),
        libs.layer_rules(),
        libs.dbu_per_micron(),
        libs.manufacturing_grid(),
    );
    let (kept, mut notes) = sc_drc::extract::shapes_where(d, libs, &supply, &keep)?;
    let drc = sc_drc::check_tiled_shorts(tech, kept, sc_drc::Scope::Wiring, job)?;
    notes.extend(drc.warnings);
    rep.notes = notes;
    let owner_name = |o: sc_drc::Owner| -> String {
        use sc_drc::Owner;
        match o {
            Owner::Net(n) => net_name(NetId::new(n)),
            Owner::FloatingPower => "an unconnected power pin".to_owned(),
            Owner::FloatingGround => "an unconnected ground pin".to_owned(),
            Owner::Obstruction(r) => format!("an obstruction of {}", d.name(*d.insts.name.get(r))),
            Owner::Pin(r, _) => format!("a pin of {}", d.name(*d.insts.name.get(r))),
            Owner::Blockage(_) => "a blockage".to_owned(),
        }
    };
    for v in drc
        .violations
        .iter()
        .filter(|v| v.rule == sc_drc::Rule::Short)
    {
        let [Some(a), Some(b)] = v.owners else {
            continue;
        };
        rep.shorts += 1;
        if rep.short_list.len() < LISTED {
            rep.short_list.push(format!(
                "{} and {}, {} ({}, {})",
                owner_name(a),
                owner_name(b),
                layer_name(libs, u32::from(v.layer)),
                v.rect.lo.x,
                v.rect.lo.y
            ));
        }
    }
    core_ring_checks(
        d, libs, top, data, &shapes, &roots, &index, &grids, &via_at, &mut rep,
    )?;
    Ok(rep)
}

/// The checks of the core ring and of the core supply pads: the net of each role has the
/// polarity of the role, the bands of the ring of each net close, each pad strap touches a pad
/// pin and the ring, and the pin of each core supply pad touches a shape of the core grid, the
/// largest piece of its net.
///
/// The pads and straps are checked one task per pad or strap, in order; the rings one net at a
/// time (four bands per net and as many shapes as the ring was cut into).
#[allow(
    clippy::too_many_arguments,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    reason = "the pieces of the connectivity check, the coordinates"
)]
fn core_ring_checks(
    d: &Design,
    libs: &LibSet,
    top: sc_core::id::ModuleId,
    data: &super::PdnData,
    shapes: &[(SegId, NetId, u32, Rect)],
    roots: &[usize],
    index: &BTreeMap<(u32, u32), Index>,
    grids: &BTreeMap<u32, usize>,
    via_at: &BTreeMap<(u32, u32, u32), Vec<Point>>,
    rep: &mut CheckReport,
) -> Result<(), Diagnostic> {
    use super::core_ring::{core_pads, pad_shapes};
    use sc_pins::io::SupplyRole;

    let pads = core_pads(d, libs, top)?.unwrap_or_default();
    let has_ring = (0..data.strategies.len()).any(|i| data.is_ring(i) || data.is_pad_straps(i));
    if pads.is_empty() && !has_ring {
        return Ok(());
    }
    let owners = super::build::seg_owners(d, data);
    let owner_of: Vec<Option<u32>> = shapes
        .par_iter()
        .map(|&(id, net, layer, _)| {
            let s = d.segs.row(id);
            owners.get(&(net.raw(), layer, s.a, s.b, s.width)).copied()
        })
        .collect();
    let io = sc_pins::record_of(d).and_then(|r| r.io.as_ref());
    // The polarity of the net of each role that has a pad.
    if let Some(io) = io {
        for (role, power) in [
            (SupplyRole::CorePower, true),
            (SupplyRole::CoreGround, false),
        ] {
            if !pads.iter().any(|p| p.role == role) {
                continue;
            }
            let Some(net) = io.net(role) else { continue };
            let want = if power { "power" } else { "ground" };
            let ok = data
                .supply(net)
                .is_some_and(|s| (s.use_ == super::data::SupplyUse::Power) == power);
            if !ok {
                let what = data.supply(net).map_or_else(
                    || "no supply net of `floorplan.supply_nets`".to_owned(),
                    |s| {
                        format!(
                            "a {} net",
                            if s.use_ == super::data::SupplyUse::Power {
                                "power"
                            } else {
                                "ground"
                            }
                        )
                    },
                );
                rep.polarity_list.push(format!(
                    "the {} role gives `{net}`, which is {what}, and the role is {want}",
                    role.key()
                ));
            }
        }
    }
    // The shapes of the rings by net and region (one pass): one ring is the bands of one net
    // that strategies of one region built.
    let mut ring_ks: BTreeMap<RingKey, Vec<usize>> = BTreeMap::new();
    for (k, o) in owner_of.iter().enumerate() {
        if let Some(o) = o.filter(|&o| data.is_ring(o as usize)) {
            let region = data.strategies[o as usize]
                .region
                .map(|r| (r.lo.x, r.lo.y, r.hi.x, r.hi.y));
            ring_ks
                .entry((shapes[k].1.raw(), region))
                .or_default()
                .push(k);
        }
    }
    let ring_roots: std::collections::BTreeSet<(u32, usize)> = ring_ks
        .iter()
        .flat_map(|((n, _), ks)| ks.iter().map(|&k| (*n, roots[k])))
        .collect();
    // The pads: the pin touches a shape of the grid of its net.
    let pad_pins: Vec<Vec<(u32, Rect)>> = pads.par_iter().map(|p| pad_shapes(libs, p)).collect();
    let reached: Vec<Option<bool>> = pads
        .par_iter()
        .zip(&pad_pins)
        .map(|(p, pins)| {
            let net = top_net(d, top, &p.net).filter(|_| data.supply(&p.net).is_some())?;
            let grid = grids.get(&net.raw()).copied();
            Some(pins.iter().any(|&(l, r)| {
                index.get(&(net.raw(), l)).is_some_and(|ix| {
                    ix.query(&r, touch)
                        .into_iter()
                        .any(|j| Some(roots[j]) == grid)
                })
            }))
        })
        .collect();
    for (p, r) in pads.iter().zip(&reached) {
        let Some(ok) = r else { continue };
        rep.pads += 1;
        if !ok {
            rep.unreached_pads += 1;
            if rep.unreached_pad_list.len() < LISTED {
                rep.unreached_pad_list
                    .push(format!("{} ({})", p.name, p.net));
            }
        }
    }
    // The straps: on a pin of a pad of their net, and in one piece with a ring band.
    let strap_ks: Vec<usize> = (0..shapes.len())
        .filter(|&k| owner_of[k].is_some_and(|o| data.is_pad_straps(o as usize)))
        .collect();
    let state: Vec<(bool, bool)> = strap_ks
        .par_iter()
        .map(|&k| {
            let (_, net, layer, r) = shapes[k];
            let on_pin = pads.iter().zip(&pad_pins).any(|(p, pins)| {
                top_net(d, top, &p.net) == Some(net)
                    && pins.iter().any(|(l, x)| *l == layer && touch(x, &r))
            });
            let on_ring = ring_roots.contains(&(net.raw(), roots[k]));
            (on_pin, on_ring)
        })
        .collect();
    for (&k, &(on_pin, on_ring)) in strap_ks.iter().zip(&state) {
        rep.pad_straps += 1;
        let (_, net, layer, r) = shapes[k];
        let at = format!(
            "{} {} ({}, {})",
            top_net_name(d, net),
            layer_name(libs, layer),
            r.lo.x,
            r.lo.y
        );
        if !on_pin {
            rep.open_straps += 1;
            if rep.open_strap_list.len() < LISTED {
                rep.open_strap_list.push(at.clone());
            }
        }
        if !on_ring {
            rep.loose_straps += 1;
            if rep.loose_strap_list.len() < LISTED {
                rep.loose_strap_list.push(at);
            }
        }
    }
    // The rings, one per net and region. The connection is worked out over the bands of the
    // ring and the vias at their overlaps only, so the straps of the grid do not join them.
    for ((net_raw, region), ks) in &ring_ks {
        rep.rings += 1;
        let net = shapes[ks[0]].1;
        let name = top_net_name(d, net);
        let place = region.map_or_else(
            || "the core".to_owned(),
            |r| format!("the region ({}, {}) to ({}, {})", r.0, r.1, r.2, r.3),
        );
        let Some(e) = ks.iter().map(|&k| shapes[k].3).reduce(|a, b| a.union(&b)) else {
            continue;
        };
        let mut missing = Vec::new();
        let wide = |r: &Rect| r.width() >= r.height();
        let has = |f: &dyn Fn(&Rect) -> bool| ks.iter().any(|&k| f(&shapes[k].3));
        if !has(&|r| wide(r) && r.lo.x == e.lo.x && r.hi.x == e.hi.x && r.lo.y == e.lo.y) {
            missing.push("the bottom side");
        }
        if !has(&|r| wide(r) && r.lo.x == e.lo.x && r.hi.x == e.hi.x && r.hi.y == e.hi.y) {
            missing.push("the top side");
        }
        if !has(&|r| !wide(r) && r.lo.y == e.lo.y && r.hi.y == e.hi.y && r.lo.x == e.lo.x) {
            missing.push("the left side");
        }
        if !has(&|r| !wide(r) && r.lo.y == e.lo.y && r.hi.y == e.hi.y && r.hi.x == e.hi.x) {
            missing.push("the right side");
        }
        if !missing.is_empty() {
            rep.open_ring_list.push(format!(
                "{name} round {place}: {} is missing or cut",
                missing.join(", ")
            ));
            continue;
        }
        // Local pieces: bands on one layer that touch, bands on two layers that overlap where
        // a via of the net joins each pair of layers between them.
        let n = ks.len();
        let mut parent: Vec<usize> = (0..n).collect();
        let mut loose: Option<Point> = None;
        for a in 0..n {
            for b in a + 1..n {
                let (la, ra) = (shapes[ks[a]].2, shapes[ks[a]].3);
                let (lb, rb) = (shapes[ks[b]].2, shapes[ks[b]].3);
                let join = if la == lb {
                    touch(&ra, &rb)
                } else if let Some(x) = overlap(&ra, &rb) {
                    let (lo, hi) = (la.min(lb), la.max(lb));
                    let mut cur = lo;
                    let mut ok = true;
                    while cur != hi {
                        let Some(nxt) = next_routing(libs, cur).filter(|&q| q <= hi) else {
                            ok = false;
                            break;
                        };
                        if !via_at
                            .get(&(*net_raw, cur, nxt))
                            .is_some_and(|pts| any_in(pts, &x))
                        {
                            ok = false;
                            break;
                        }
                        cur = nxt;
                    }
                    if !ok && loose.is_none() {
                        loose = Some(x.lo);
                    }
                    ok
                } else {
                    false
                };
                if join {
                    let (x, y) = (find(&mut parent, a), find(&mut parent, b));
                    if x != y {
                        parent[x.max(y)] = x.min(y);
                    }
                }
            }
        }
        let mut pieces: Vec<usize> = (0..n).map(|k| find(&mut parent, k)).collect();
        pieces.sort_unstable();
        pieces.dedup();
        if pieces.len() > 1 {
            let at = loose.map_or_else(String::new, |p| {
                format!("; no via joins the bands at ({}, {})", p.x, p.y)
            });
            rep.ring_pieces_list.push(format!(
                "{name} round {place}: the ring is {} pieces{at}",
                pieces.len()
            ));
        }
    }
    Ok(())
}

/// The name of a net of the top module.
fn top_net_name(d: &Design, net: NetId) -> String {
    d.name(*d.nets.name.get(net.raw())).to_owned()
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
