//! The cost store of a strip: per track of a layer, the intervals along it that are dear for a
//! wire or a via of another net, from the fixed shapes (built once) and from the iroutes placed
//! so far (added and taken back as they move).
//!
//! The reference keeps these as boxes of zero width in one R-tree per layer and queries them
//! with a box on the track of the candidate. Every box lies on one track, so a query is a search
//! in the intervals of one track. Fixed intervals are sorted with a running maximum of their
//! ends; the intervals of iroutes are few per track and kept sorted with the length of the
//! longest. Duplicates count as often as they were added, as in the reference.
//!
//! Memory of a strip: one 16-byte interval per fixed shape and track it bloats onto, and the same
//! for each iroute and track it blocks, plus one list per track and store.

use std::collections::BTreeSet;

use craft_kernel::sort_by_key;
use sc_drc::{Class, Owner, Shape};

use crate::detailed::graph::TableGaps;

use super::assign::Worker;
use super::iroute::Iroute;

/// No pin: a fixed interval.
pub(super) const NO_PIN: u32 = u32::MAX;
/// No net.
pub(super) const NO_NET: u32 = u32::MAX;

/// A box in DBU, edges included.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bx {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Bx {
    pub fn dx(self) -> i32 {
        self.x1 - self.x0
    }
    pub fn dy(self) -> i32 {
        self.y1 - self.y0
    }
    pub fn min_dxdy(self) -> i32 {
        self.dx().min(self.dy())
    }
    pub fn max_dxdy(self) -> i32 {
        self.dx().max(self.dy())
    }
    pub fn bloat(self, d: i32) -> Bx {
        Bx {
            x0: self.x0 - d,
            y0: self.y0 - d,
            x1: self.x1 + d,
            y1: self.y1 + d,
        }
    }
    pub fn moved(self, dx: i32, dy: i32) -> Bx {
        Bx {
            x0: self.x0 + dx,
            y0: self.y0 + dy,
            x1: self.x1 + dx,
            y1: self.y1 + dy,
        }
    }
    pub fn meets(self, o: Bx) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }
    pub fn holds(self, b: Bx) -> bool {
        self.x0 <= b.x0 && self.y0 <= b.y0 && b.x1 <= self.x1 && b.y1 <= self.y1
    }
    pub fn contains_pt(self, x: i32, y: i32) -> bool {
        self.x0 <= x && x <= self.x1 && self.y0 <= y && y <= self.y1
    }
    pub fn from_rect(r: craft_core::geom::Rect) -> Bx {
        Bx {
            x0: r.lo.x,
            y0: r.lo.y,
            x1: r.hi.x,
            y1: r.hi.y,
        }
    }
    /// The extent across the wires of a layer of direction `h`.
    pub fn across(self, h: bool) -> (i32, i32) {
        if h {
            (self.y0, self.y1)
        } else {
            (self.x0, self.x1)
        }
    }
    /// The extent along the wires.
    pub fn along(self, h: bool) -> (i32, i32) {
        if h {
            (self.x0, self.x1)
        } else {
            (self.y0, self.y1)
        }
    }
    /// The box with `along` and `across` extents for a layer of direction `h`.
    pub fn of(h: bool, along: (i32, i32), across: (i32, i32)) -> Bx {
        if h {
            Bx {
                x0: along.0,
                y0: across.0,
                x1: along.1,
                y1: across.1,
            }
        } else {
            Bx {
                x0: across.0,
                y0: along.0,
                x1: across.1,
                y1: along.1,
            }
        }
    }
}

/// One interval of a track.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Entry {
    pub lo: i32,
    pub hi: i32,
    /// The iroute (its index in the strip) or `NO_PIN`.
    pub pin: u32,
    /// The net of the entry (an index into the nets of the input) or `NO_NET`.
    pub net: u32,
}

/// The intervals of a track.
#[derive(Clone, Debug, Default)]
pub(super) struct TrackCost {
    fixed: Vec<Entry>,
    pmax: Vec<i32>,
    dynamic: Vec<Entry>,
}

impl TrackCost {
    pub fn push_fixed(&mut self, e: Entry) {
        self.fixed.push(e);
    }

    /// Sorts the fixed intervals; call once after the last `push_fixed`.
    pub fn freeze(&mut self) {
        self.fixed.sort_unstable_by_key(|e| (e.lo, e.hi, e.net));
        let mut m = i32::MIN;
        self.pmax = self
            .fixed
            .iter()
            .map(|e| {
                m = m.max(e.hi);
                m
            })
            .collect();
    }

    pub fn add(&mut self, e: Entry) {
        self.dynamic.push(e);
    }

    pub fn remove(&mut self, lo: i32, hi: i32, pin: u32) {
        if let Some(k) = self
            .dynamic
            .iter()
            .position(|e| e.lo == lo && e.hi == hi && e.pin == pin)
        {
            self.dynamic.swap_remove(k);
        }
    }

    /// Calls `f` for every interval that meets `[lo, hi]`.
    pub fn each(&self, lo: i32, hi: i32, f: &mut impl FnMut(&Entry)) {
        let at = self.fixed.partition_point(|e| e.lo <= hi);
        for j in (0..at).rev() {
            if self.pmax[j] < lo {
                break;
            }
            if self.fixed[j].hi >= lo {
                f(&self.fixed[j]);
            }
        }
        for e in &self.dynamic {
            if e.lo <= hi && e.hi >= lo {
                f(e);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.fixed.len() + self.dynamic.len()
    }
}

/// The shapes of the iroutes on a track: `(first, last, iroute)` sorted by first.
#[derive(Clone, Debug, Default)]
pub(super) struct Shapes {
    v: Vec<(i32, i32, u32)>,
    max_len: i32,
}

impl Shapes {
    pub fn add(&mut self, lo: i32, hi: i32, pin: u32) {
        let at = self.v.partition_point(|&x| x <= (lo, hi, pin));
        self.v.insert(at, (lo, hi, pin));
        self.max_len = self.max_len.max(hi - lo);
    }

    pub fn remove(&mut self, lo: i32, hi: i32, pin: u32) {
        if let Ok(k) = self.v.binary_search(&(lo, hi, pin)) {
            self.v.remove(k);
        }
    }

    pub fn each(&self, lo: i32, hi: i32, f: &mut impl FnMut(u32)) {
        let at = self.v.partition_point(|x| x.0 <= hi);
        for j in (0..at).rev() {
            let (a, b, p) = self.v[j];
            if a + self.max_len < lo {
                break;
            }
            if b >= lo {
                f(p);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.v.len()
    }
}

/// The stores of one layer of the direction of the strip.
#[derive(Clone, Debug, Default)]
pub(super) struct LayerStore {
    /// The tracks of the strip, ascending.
    pub tracks: Vec<i32>,
    /// Planar costs for wires of the layer.
    pub planar: Vec<TrackCost>,
    /// Costs of the fat vias of supply shapes, for wires of the layer.
    pub fat: Vec<TrackCost>,
    /// Costs for vias of the cut below the layer.
    pub cut_lo: Vec<TrackCost>,
    /// Costs for vias of the cut above the layer.
    pub cut_hi: Vec<TrackCost>,
    /// Wires of iroutes by track.
    pub segs: Vec<Shapes>,
    /// Vias of iroutes to the layer below.
    pub via_lo: Vec<Shapes>,
    /// Vias of iroutes to the layer above.
    pub via_hi: Vec<Shapes>,
}

impl LayerStore {
    pub fn new(tracks: Vec<i32>) -> LayerStore {
        let n = tracks.len();
        LayerStore {
            tracks,
            planar: vec![TrackCost::default(); n],
            fat: vec![TrackCost::default(); n],
            cut_lo: vec![TrackCost::default(); n],
            cut_hi: vec![TrackCost::default(); n],
            segs: vec![Shapes::default(); n],
            via_lo: vec![Shapes::default(); n],
            via_hi: vec![Shapes::default(); n],
        }
    }

    /// The bytes held, an estimate.
    pub fn bytes(&self) -> usize {
        let t = |v: &Vec<TrackCost>| v.iter().map(|c| c.len() * 20 + 64).sum::<usize>();
        let s = |v: &Vec<Shapes>| v.iter().map(|c| c.len() * 12 + 32).sum::<usize>();
        t(&self.planar)
            + t(&self.fat)
            + t(&self.cut_lo)
            + t(&self.cut_hi)
            + s(&self.segs)
            + s(&self.via_lo)
            + s(&self.via_hi)
            + self.tracks.len() * 4
    }
}

/// What kind of object a fixed shape is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// A pin of a cell or of the design.
    Pin,
    /// Supply wiring.
    Supply,
    /// An obstruction or a blockage.
    Block,
}

/// A fixed shape on a layer of the range.
#[derive(Clone, Copy, Debug)]
pub(crate) struct FixedShape {
    pub rect: Bx,
    pub kind: Kind,
    /// The net of the shape (an index into the nets of the input) or `NO_NET`.
    pub net: u32,
}

#[derive(Debug, Default)]
struct FixedLayer {
    shapes: Vec<FixedShape>,
    pmax: Vec<i32>,
    lo: Vec<i32>,
}

/// The fixed shapes of the range by layer, sorted by their low coordinate across the wires.
#[derive(Debug, Default)]
pub(crate) struct Fixed {
    layers: Vec<FixedLayer>,
    horizontal: Vec<bool>,
}

impl Fixed {
    /// Sorts the shapes of `shapes` that are no routed metal onto the layers of the range.
    /// `lib_of[l]` is the library layer of layer `l`; `net_of` maps a net row to its index.
    ///
    /// One serial pass over the shapes (linear in them, a few instructions each), then the
    /// sorts of the layers by the kernel's sort.
    pub fn build(
        horizontal: &[bool],
        lib_of: &[u16],
        shapes: &[Shape],
        net_of: &dyn Fn(u32) -> u32,
    ) -> Fixed {
        let mut layers: Vec<FixedLayer> =
            (0..lib_of.len()).map(|_| FixedLayer::default()).collect();
        let mut by_lib = std::collections::BTreeMap::new();
        for (l, &lib) in lib_of.iter().enumerate() {
            by_lib.insert(lib, l);
        }
        for s in shapes {
            if s.class == Class::Routed {
                continue;
            }
            let Some(&l) = by_lib.get(&s.layer) else {
                continue;
            };
            let (kind, net) = match s.owner {
                Owner::Obstruction(_) | Owner::Blockage(_) => (Kind::Block, NO_NET),
                Owner::Net(id) => (
                    if matches!(s.class, Class::Special | Class::SpecialVia) {
                        Kind::Supply
                    } else {
                        Kind::Pin
                    },
                    net_of(id),
                ),
                _ => (
                    if matches!(s.class, Class::Special | Class::SpecialVia) {
                        Kind::Supply
                    } else {
                        Kind::Pin
                    },
                    NO_NET,
                ),
            };
            layers[l].shapes.push(FixedShape {
                rect: Bx::from_rect(s.rect),
                kind,
                net,
            });
        }
        for (l, fl) in layers.iter_mut().enumerate() {
            let h = horizontal[l];
            sort_by_key(&mut fl.shapes, |s| (s.rect.across(h).0, s.rect.along(h)));
            fl.lo = fl.shapes.iter().map(|s| s.rect.across(h).0).collect();
            let mut m = i32::MIN;
            fl.pmax = fl
                .shapes
                .iter()
                .map(|s| {
                    m = m.max(s.rect.across(h).1);
                    m
                })
                .collect();
        }
        Fixed {
            layers,
            horizontal: horizontal.to_vec(),
        }
    }

    /// Calls `f` for every shape of layer `l` that meets `b`.
    pub fn each(&self, l: usize, b: Bx, f: &mut impl FnMut(&FixedShape)) {
        let fl = &self.layers[l];
        let h = self.horizontal[l];
        let (a0, a1) = b.across(h);
        let at = fl.lo.partition_point(|&x| x <= a1);
        for j in (0..at).rev() {
            if fl.pmax[j] < a0 {
                break;
            }
            if fl.shapes[j].rect.meets(b) {
                f(&fl.shapes[j]);
            }
        }
    }
}

/// Which store of a layer a cost lives in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Slot {
    /// The planar costs of wires of a layer.
    Planar(usize),
    /// The costs of vias of cut `p` (between layers `p` and `p + 1`).
    Cut(usize),
}

/// What the table gaps add on a track `d` across from a shape, as the largest gap along the
/// track that is not legal: beside and about the shape (`near`, from the overlap out), or only
/// past its ends (`past`, the corner of the region, from a gap of 1).
fn table_reach(table: Option<&TableGaps<'_>>, d: i32) -> (Option<i32>, Option<i32>) {
    let Some(t) = table else {
        return (None, None);
    };
    let [across, _] = t.most();
    if d <= 0 {
        let near = across > 0 || t.along() > 0;
        return (near.then(|| (t.along() - 1).max(0)), None);
    }
    let corner = t.corner_along(d) - 1;
    if t.beside(d) {
        (Some(corner.max(0)), None)
    } else {
        (None, (corner > 0).then_some(corner))
    }
}

/// The intervals past `near` out to `past` on both sides of an interval that ends at `lo` and
/// `hi` for a reach of 0.
fn past_ends(lo: i32, hi: i32, near: i32, past: Option<i32>) -> impl Iterator<Item = (i32, i32)> {
    past.filter(|&p| p > near)
        .into_iter()
        .flat_map(move |p| [(lo - p, lo - near - 1), (hi + near + 1, hi + p)])
}

impl Worker<'_> {
    /// The layer whose tracks the costs of cut `p` are on, and whether the cut is above it.
    pub fn follow(&self, p: usize) -> (usize, bool) {
        if self.sh.horizontal[p] == self.h {
            (p, true)
        } else {
            (p + 1, false)
        }
    }

    /// The first and last index of the tracks of layer `l` within `[lo, hi]`; `last < first`
    /// when there is none.
    #[allow(clippy::cast_possible_wrap, reason = "track counts are small")]
    pub fn track_span(&self, l: usize, lo: i32, hi: i32) -> (i64, i64) {
        let t = &self.stores[l].as_ref().map_or(&[][..], |s| &s.tracks[..]);
        let a = t.partition_point(|&x| x < lo);
        let b = t.partition_point(|&x| x <= hi);
        (a as i64, b as i64 - 1)
    }

    pub fn track_at(&self, l: usize, loc: i32) -> Option<usize> {
        let t = &self.stores[l].as_ref()?.tracks;
        t.binary_search(&loc).ok()
    }

    /// Adds or takes back an interval on a track and collects the iroutes whose shapes meet it.
    #[allow(clippy::too_many_arguments, reason = "one interval")]
    fn put(
        &mut self,
        slot: Slot,
        i: usize,
        lo: i32,
        hi: i32,
        fig: (u32, u32),
        add: bool,
        pins: Option<&mut BTreeSet<u32>>,
    ) {
        let (layer, above) = match slot {
            Slot::Planar(l) => (l, true),
            Slot::Cut(p) => self.follow(p),
        };
        let Some(st) = self.stores[layer].as_mut() else {
            return;
        };
        let e = Entry {
            lo,
            hi,
            pin: fig.0,
            net: fig.1,
        };
        let tc = match slot {
            Slot::Planar(_) => &mut st.planar[i],
            Slot::Cut(_) if above => &mut st.cut_hi[i],
            Slot::Cut(_) => &mut st.cut_lo[i],
        };
        if add {
            tc.add(e);
        } else {
            tc.remove(lo, hi, fig.0);
        }
        if let Some(p) = pins {
            let sh = match slot {
                Slot::Planar(_) => &st.segs[i],
                Slot::Cut(_) if above => &st.via_hi[i],
                Slot::Cut(_) => &st.via_lo[i],
            };
            sh.each(lo, hi, &mut |q| {
                p.insert(q);
            });
        }
    }

    /// The cost of a wire of `fig` on layer `l` against wires of other nets: the spacing the
    /// wire needs, as a block on every track within reach.
    #[allow(clippy::too_many_arguments, reason = "one figure")]
    fn mod_planar(
        &mut self,
        b: Bx,
        l: usize,
        fig: (u32, u32),
        add: bool,
        mut pins: Option<&mut BTreeSet<u32>>,
    ) {
        let h = self.h;
        let width1 = b.min_dxdy();
        let length1 = b.max_dxdy();
        let width2 = self.sh.kit.layers[l].width;
        let hw2 = width2 / 2;
        let bloat = self.sh.spacing(l, width1, width2, length1);
        let bloat_sq = i64::from(bloat) * i64::from(bloat);
        let (low, high) = b.across(h);
        let (left, right) = b.along(h);
        let table = self.sh.table_gaps(l, b, None, width2, width2);
        let span = bloat.max(table.as_ref().map_or(0, |t| t.most()[0]));
        let (i1, i2) = self.track_span(l, low - span - hw2 + 1, high + span + hw2 - 1);
        let mut i = i1;
        while i <= i2 {
            let tl = self.stores[l].as_ref().map_or(0, |s| s.tracks[i as usize]);
            let dy = (low.max(tl - hw2) - high.min(tl + hw2)).max(0);
            i += 1;
            let classic = (dy < bloat).then(|| {
                let mut x = ((bloat_sq - i64::from(dy) * i64::from(dy)) as f64).sqrt() as i32;
                if i64::from(x) * i64::from(x) + i64::from(dy) * i64::from(dy) == bloat_sq {
                    x = (x - 1).max(0);
                }
                x
            });
            let (near, past) = table_reach(table.as_ref(), dy);
            let max_x = classic.max(near);
            let slot = Slot::Planar(l);
            let t = (i - 1) as usize;
            if let Some(x) = max_x {
                let (lo, hi) = (left - x - hw2, right + x + hw2);
                self.put(slot, t, lo, hi, fig, add, pins.as_deref_mut());
            }
            for (lo, hi) in past_ends(left - hw2, right + hw2, max_x.unwrap_or(0), past) {
                self.put(slot, t, lo, hi, fig, add, pins.as_deref_mut());
            }
        }
    }

    /// The cost of a via next to shape `b` on layer `l`: a via of the cut above (`upper`) or below
    /// the layer needs the spacing of the layer from `b`.
    #[allow(clippy::too_many_arguments, reason = "one figure")]
    fn mod_via(
        &mut self,
        b: Bx,
        l: usize,
        fig: (u32, u32),
        add: bool,
        upper: bool,
        curr_ps: bool,
        mut pins: Option<&mut BTreeSet<u32>>,
    ) {
        let h = self.h;
        let n = self.sh.kit.layers.len();
        let (p, via_box) = if upper {
            if l + 1 >= n {
                return;
            }
            (l, self.sh.kit.pairs[l].bottom)
        } else {
            if l == 0 {
                return;
            }
            (l - 1, self.sh.kit.pairs[l - 1].top)
        };
        let vb = Bx::from_rect(via_box);
        let (follow, _) = self.follow(p);
        let width1 = b.min_dxdy();
        let length1 = b.max_dxdy();
        let width2 = vb.min_dxdy();
        let length2 = vb.max_dxdy();
        let bloat = self.sh.spacing(
            l,
            width1,
            width2,
            if curr_ps {
                length2
            } else {
                length1.min(length2)
            },
        );
        let (blo, bhi) = b.across(h);
        let (vlo, vhi) = vb.across(h);
        let table = self.sh.table_gaps(l, b, None, width2, vhi - vlo);
        let span = bloat.max(table.as_ref().map_or(0, |t| t.most()[0]));
        let (i1, i2) = self.track_span(follow, blo - span - vhi + 1, bhi + span - vlo - 1);
        let mut i = i1;
        while i <= i2 {
            let tl = self.stores[follow]
                .as_ref()
                .map_or(0, |s| s.tracks[i as usize]);
            i += 1;
            let moved = if h {
                vb.moved(b.x0, tl)
            } else {
                vb.moved(tl, b.y0)
            };
            let dx = (b.x0.max(moved.x0) - b.x1.min(moved.x1)).max(0);
            let dy = (b.y0.max(moved.y0) - b.y1.min(moved.y1)).max(0);
            let prl = if h {
                if dy > 0 {
                    if curr_ps {
                        vb.dx()
                    } else {
                        b.dx().min(vb.dx())
                    }
                } else if curr_ps {
                    vb.dy()
                } else {
                    b.dy().min(vb.dy())
                }
            } else if dx > 0 {
                if curr_ps {
                    vb.dy()
                } else {
                    b.dy().min(vb.dy())
                }
            } else if curr_ps {
                vb.dx()
            } else {
                b.dx().min(vb.dx())
            };
            let req = self.sh.spacing(l, width1, width2, prl);
            let d = if h { dy } else { dx };
            let classic = (d < req).then(|| {
                let req_sq = i64::from(req) * i64::from(req);
                let mut x = ((req_sq - i64::from(d) * i64::from(d)) as f64).sqrt() as i32;
                if i64::from(x) * i64::from(x) + i64::from(d) * i64::from(d) == req_sq {
                    x = (x - 1).max(0);
                }
                x
            });
            let (near, past) = table_reach(table.as_ref(), d);
            let max_x = classic.max(near);
            let (al, ar) = b.along(h);
            let (vl, vr) = vb.along(h);
            let slot = Slot::Cut(p);
            let t = (i - 1) as usize;
            if let Some(x) = max_x {
                let (lo, hi) = (al - x - vr, ar + x - vl);
                self.put(slot, t, lo, hi, fig, add, pins.as_deref_mut());
            }
            for (lo, hi) in past_ends(al - vr, ar - vl, max_x.unwrap_or(0), past) {
                self.put(slot, t, lo, hi, fig, add, pins.as_deref_mut());
            }
        }
    }

    /// The cost of a cut of a via of an iroute for the cuts of other vias on the same cut layer.
    #[allow(clippy::too_many_arguments, reason = "one figure")]
    fn mod_cut(
        &mut self,
        b: Bx,
        p: usize,
        fig: (u32, u32),
        add: bool,
        mut pins: Option<&mut BTreeSet<u32>>,
    ) {
        let h = self.h;
        let rules = &self.sh.cut_rules[p];
        if rules.is_empty() {
            return;
        }
        let vb = Bx::from_rect(self.sh.kit.pairs[p].cut);
        let (follow, _) = self.follow(p);
        let bloat = rules.iter().map(|r| r.min).max().unwrap_or(0);
        let (blo, bhi) = b.across(h);
        let (vlo, vhi) = vb.across(h);
        let (i1, i2) = self.track_span(follow, blo - bloat - vhi + 1, bhi + bloat - vlo - 1);
        let centre = ((b.x0 + b.x1) / 2, (b.y0 + b.y1) / 2);
        let rules: Vec<_> = rules.clone();
        let mut i = i1;
        while i <= i2 {
            let tl = self.stores[follow]
                .as_ref()
                .map_or(0, |s| s.tracks[i as usize]);
            i += 1;
            let moved = if h {
                vb.moved(b.x0, tl)
            } else {
                vb.moved(tl, b.y0)
            };
            let dx = (b.x0.max(moved.x0) - b.x1.min(moved.x1)).max(0);
            let dy = (b.y0.max(moved.y0) - b.y1.min(moved.y1)).max(0);
            for r in &rules {
                let req = r.min;
                let c2c = r.center_to_center;
                let ctd = if h {
                    (centre.1 - tl).abs()
                } else {
                    (centre.0 - tl).abs()
                };
                let d = if h { dy } else { dx };
                if if c2c { ctd >= req } else { d >= req } {
                    continue;
                }
                let req_sq = i64::from(req) * i64::from(req);
                let sub = if c2c { ctd } else { d };
                let mut max_x = ((req_sq - i64::from(sub) * i64::from(sub)) as f64).sqrt() as i32;
                if i64::from(max_x) * i64::from(max_x) + i64::from(d) * i64::from(d) == req_sq {
                    max_x = (max_x - 1).max(0);
                }
                let (al, ar) = b.along(h);
                let (vl, vr) = vb.along(h);
                let (lo, hi) = if c2c {
                    let c = if h { centre.0 } else { centre.1 };
                    (c - max_x, c + max_x)
                } else {
                    (al - max_x - vr, ar + max_x - vl)
                };
                self.put(
                    Slot::Cut(p),
                    (i - 1) as usize,
                    lo,
                    hi,
                    fig,
                    add,
                    pins.as_deref_mut(),
                );
            }
        }
    }

    /// The geometry of figure `k` of iroute `ir` at its current track: 0 is the wire.
    pub fn fig_box(&self, ir: &Iroute, k: usize) -> Bx {
        let h = self.h;
        let w = self.sh.kit.layers[usize::from(ir.layer)].width;
        if k == 0 {
            let hw = w / 2;
            Bx::of(
                h,
                (ir.b - hw, ir.e + hw),
                (ir.track - w / 2, ir.track + w / 2),
            )
        } else {
            let v = ir.vias[k - 1];
            if h {
                Bx {
                    x0: v.along,
                    y0: ir.track,
                    x1: v.along,
                    y1: ir.track,
                }
            } else {
                Bx {
                    x0: ir.track,
                    y0: v.along,
                    x1: ir.track,
                    y1: v.along,
                }
            }
        }
    }

    /// Adds or takes back the cost of figure `k` of iroute `id`; with `pins`, the iroutes whose
    /// shapes meet a block that changed are collected.
    pub fn mod_cost(
        &mut self,
        id: usize,
        k: usize,
        add: bool,
        mut pins: Option<&mut BTreeSet<u32>>,
    ) {
        let ir = self.irs[id].clone();
        let fig = (id as u32, ir.net);
        let l = usize::from(ir.layer);
        let b = self.fig_box(&ir, k);
        if k == 0 {
            self.mod_planar(b, l, fig, add, pins.as_deref_mut());
            self.mod_via(b, l, fig, add, true, true, pins.as_deref_mut());
            self.mod_via(b, l, fig, add, false, true, pins.as_deref_mut());
            return;
        }
        let v = ir.vias[k - 1];
        let p = if v.up { l } else { l - 1 };
        let pair = self.sh.kit.pairs[p];
        let origin = if self.h {
            (v.along, ir.track)
        } else {
            (ir.track, v.along)
        };
        let b1 = Bx::from_rect(pair.bottom).moved(origin.0, origin.1);
        let b2 = Bx::from_rect(pair.top).moved(origin.0, origin.1);
        for (b, layer) in [(b1, p), (b2, p + 1)] {
            if self.sh.horizontal[layer] == self.h {
                self.mod_planar(b, layer, fig, add, pins.as_deref_mut());
            }
            self.mod_via(b, layer, fig, add, true, false, pins.as_deref_mut());
            self.mod_via(b, layer, fig, add, false, false, pins.as_deref_mut());
        }
        let cuts: Vec<Bx> = self.sh.cut_boxes[p]
            .iter()
            .map(|c| Bx::from_rect(*c).moved(origin.0, origin.1))
            .collect();
        for c in cuts {
            self.mod_cut(c, p, fig, add, pins.as_deref_mut());
        }
    }

    /// Adds figure `k` of iroute `id` to the shapes of its tracks (a wire to its layer, a via to
    /// the cut). An ext iroute has no shapes: its track is not one of the strip.
    pub fn shape(&mut self, id: usize, k: usize, add: bool) {
        let ir = &self.irs[id];
        if ir.ext {
            return;
        }
        let l = usize::from(ir.layer);
        let Some(i) = self.track_at(l, ir.track) else {
            return;
        };
        let (lo, hi, kind) = if k == 0 {
            (ir.b, ir.e, 0)
        } else {
            let v = ir.vias[k - 1];
            (v.along, v.along, if v.up { 2 } else { 1 })
        };
        let st = self.stores[l]
            .as_mut()
            .expect("store of a layer of the strip");
        let sh = match kind {
            0 => &mut st.segs[i],
            1 => &mut st.via_lo[i],
            _ => &mut st.via_hi[i],
        };
        if add {
            sh.add(lo, hi, id as u32);
        } else {
            sh.remove(lo, hi, id as u32);
        }
    }

    /// The cost of the fixed object `b` bloated by `bloat` on layer `l`: an interval on every
    /// track of the strip it reaches. `b` is the object shrunk by one. `half` is half the width
    /// of the wire or via kept away, which `bloat` includes; `table` adds what the spacing
    /// tables ask per direction.
    pub fn fixed_block(
        &mut self,
        b: Bx,
        (bloat, table, half): (i32, Option<TableGaps<'_>>, i32),
        l: usize,
        net: u32,
        fat: bool,
    ) {
        let h = self.h;
        let bb = b.bloat(bloat);
        let (a0, a1) = bb.across(h);
        let (left, right) = b.along(h);
        let (low, high) = b.across(h);
        // The tables reach further across than the classic bloat.
        let more = table
            .as_ref()
            .map_or(0, |t| t.most()[0] + half - bloat)
            .max(0);
        let (i1, i2) = self.track_span(l, a0 - more, a1 + more);
        let mut i = i1;
        while i <= i2 {
            let tl = self.stores[l]
                .as_ref()
                .expect("store of a layer of the strip")
                .tracks[i as usize];
            let classic = (a0 <= tl && tl <= a1).then_some(bloat - half);
            // `b` is the shape shrunk by one: a gap to it is one more than the gap to the shape.
            let gap = (low - tl).max(tl - high) - half - 1;
            let (near, past) = table_reach(table.as_ref(), gap);
            let (near, past) = (near.map(|x| x + 1), past.map(|x| x + 1));
            let max_x = classic.max(near);
            let st = self.stores[l]
                .as_mut()
                .expect("store of a layer of the strip");
            let near = max_x.map(|x| (left - x - half, right + x + half));
            let past = past_ends(left - half, right + half, max_x.unwrap_or(0), past);
            for (lo, hi) in near.into_iter().chain(past) {
                let e = Entry {
                    lo,
                    hi,
                    pin: NO_PIN,
                    net,
                };
                if fat {
                    st.fat[i as usize].push_fixed(e);
                } else {
                    st.planar[i as usize].push_fixed(e);
                }
            }
            i += 1;
        }
    }
}
