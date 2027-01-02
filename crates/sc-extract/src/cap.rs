//! The capacitance of the wire pieces of a net from the pattern tables.
//!
//! Each wire is cut where its neighbourhood changes: where the nearest wire on its layer (on
//! either side, within ten tracks of the layer, of any net, in the same direction when it is
//! of the same net) changes, or the metal below or above it. Each cut piece is looked up as
//! `Rules::lookup(metal, context, width, spacing)` once per side; a side with no neighbour
//! in the window uses the largest spacing of the tables, which is the row the tables give for no
//! neighbour. The capacitance of a piece is its length times the fringe and coupling of both
//! sides (coupling is folded into ground), and half of it goes to each end node of the
//! resistor piece it lies in. A neighbour of the same net has no coupling: in a context its
//! row gives half its fringe to each of the two wires, over the substrate the whole fringe to
//! the lower wire.
//!
//! The neighbours come from one R-tree per metal layer over all routed segments ([`Index`]),
//! queried per wire with the envelope of its search window, so the work of a wire is its hits.
//! The sweep over a wire is `O(h log h)` in its hits `h`: spans along the wire with an active
//! set per kind (neighbour on each side, metal above, metal below).

use std::collections::{BTreeMap, BTreeSet};

use craft_core::geom::{Dbu, Rect};
use craft_core::id::NetId;
use craft_db::{Design, RouteKind, SegsByLayer};
use craft_rcx_rules::{Context, Rules};
use rstar::{AABB, RTree, RTreeObject};
use sc_drc::extract::seg_rect_at;

use crate::diag::DiagEntry;
use crate::network::{Graph, Wire};
use crate::terms::{Group, Terms};
use crate::{Issue, IssueKind, Tech};

/// One routed shape in the index.
pub(crate) struct Shape {
    pub rect: Rect,
    pub net: NetId,
    /// Special wiring: the supply grid.
    pub supply: bool,
}

impl Shape {
    /// True when the shape is at least as long along x as along y.
    pub(crate) fn horiz(&self) -> bool {
        self.rect.hi.x - self.rect.lo.x >= self.rect.hi.y - self.rect.lo.y
    }
}

impl RTreeObject for Shape {
    type Envelope = AABB<[i64; 2]>;

    fn envelope(&self) -> Self::Envelope {
        AABB::from_corners(
            [i64::from(self.rect.lo.x), i64::from(self.rect.lo.y)],
            [i64::from(self.rect.hi.x), i64::from(self.rect.hi.y)],
        )
    }
}

/// The routed shapes of every metal layer, one tree per layer, indexed by layer number.
pub(crate) struct Index {
    pub trees: Vec<Option<RTree<Shape>>>,
}

/// A mask as a number, 0 for none.
pub(crate) fn mask_no(mask: craft_core::mask::Mask) -> u8 {
    mask.map_or(0, std::num::NonZeroU8::get)
}

/// The shapes of the layer with the position `slot` of `by_layer`.
pub(crate) fn shapes_of(d: &Design, by_layer: &SegsByLayer, slot: usize) -> Vec<Shape> {
    by_layer
        .segs
        .row(slot)
        .iter()
        .filter_map(|&s| {
            let rect = seg_rect_at(d, s.raw())?;
            (rect.lo.x < rect.hi.x && rect.lo.y < rect.hi.y).then(|| Shape {
                rect,
                net: *d.segs.net.get(s.raw()),
                supply: *d.segs.kind.get(s.raw()) == RouteKind::Special,
            })
        })
        .collect()
}

pub(crate) fn side_of(horiz: bool, r: Rect) -> ((Dbu, Dbu), (Dbu, Dbu)) {
    // (along, across)
    if horiz {
        ((r.lo.x, r.hi.x), (r.lo.y, r.hi.y))
    } else {
        ((r.lo.y, r.hi.y), (r.lo.x, r.hi.x))
    }
}

pub(crate) fn window(horiz: bool, along: (i64, i64), across: (i64, i64)) -> AABB<[i64; 2]> {
    if horiz {
        AABB::from_corners([along.0, across.0], [along.1, across.1])
    } else {
        AABB::from_corners([across.0, along.0], [across.1, along.1])
    }
}

/// The context and the width in um of the row of a neighbour that is the source of a pair: its
/// own neighbourhood, or the simpler one that the tables have.
fn low_row(rules: &Rules, metal: u8, far_um: f64, low: Option<LowCtx>) -> Option<(Context, f64)> {
    let lc = low?;
    let w = f64::from(lc.width) / 1000.0;
    Context::candidates(lc.below, lc.above)
        .into_iter()
        .find(|x| rules.lookup(metal, *x, w, far_um).is_some())
        .map(|x| (x, w))
}

/// The fringe and coupling per um of one side of a cut, from `row` of the table. A neighbour of
/// the same net: in a context (metal above or below) the row gives half its fringe to each of the
/// two wires and no coupling (`addRC`, `extRCmodel.cpp:2527-2549`, `_sameNetFlag`,
/// `extmeasure.cpp:2532`); over the substrate (`OverSubRC_dist`, `extmeasure.cpp:2382-2386`) only
/// the lower wire, the source of the pair (`source`), gets the fringe of the row, and no coupling.
fn same_net_row(row: (f64, f64), ctx: Context, same: bool, source: bool) -> (f64, f64) {
    let (fr, cc) = row;
    match (same, Group::of(ctx) == Some(Group::Over0), source) {
        (false, _, _) => (fr, cc),
        (true, false, _) => (0.5 * fr, 0.0),
        (true, true, true) => (fr, 0.0),
        (true, true, false) => (0.0, 0.0),
    }
}

/// What was reported for a net already, and where it goes: a note once per kind, metal,
/// neighbourhood and width, not once per piece.
struct Notes<'a> {
    issues: &'a mut Vec<Issue>,
    reported: BTreeSet<(u8, u8, Context, Dbu)>,
}

/// A wire with the metal and the track pitch of its layer.
struct CutSite<'a> {
    wire: &'a Wire,
    pitch: i64,
    metal: u8,
}

/// The neighbourhood of a cut that has a table, the exact one or the simplest that has one, with
/// the notes of a missing table, a fallback and a clamped width; `None` when no table fits.
fn cut_context(
    notes: &mut Notes<'_>,
    rules: &Rules,
    tech: &Tech,
    site: &CutSite<'_>,
    width_um: f64,
    c: &Cut,
) -> Option<Context> {
    let (metal, wire) = (site.metal, site.wire);
    let ctx_list = Context::candidates(c.below, c.above);
    let Some((k, ctx)) = ctx_list
        .iter()
        .enumerate()
        .find(|(_, ctx)| rules.lookup(metal, **ctx, width_um, tech.far_um).is_some())
        .map(|(k, c)| (k, *c))
    else {
        if notes.reported.insert((0, metal, ctx_list[0], 0)) {
            notes.issues.push(Issue::new(
                IssueKind::NoTable,
                format!("metal {metal}, {}", ctx_list[0]),
            ));
        }
        return None;
    };
    if k > 0 && notes.reported.insert((1, metal, ctx_list[0], 0)) {
        notes.issues.push(Issue::new(
            IssueKind::Fallback,
            format!("metal {metal}, {} replaced by {ctx}", ctx_list[0]),
        ));
    }
    if let Some(&nw) = tech.narrowest.get(&(metal, ctx))
        && width_um < nw
        && notes.reported.insert((2, metal, ctx, wire.width))
    {
        notes.issues.push(Issue::new(
            IssueKind::Clamped,
            format!(
                "metal {metal}, {ctx}: a wire of {width_um} um is narrower than the narrowest table ({nw} um)"
            ),
        ));
    }
    Some(ctx)
}

/// The two sides of a cut: the fringe and coupling per um of the low side and of the high side,
/// the neighbourhood of the low side and the length in um.
struct CutCaps {
    low_ctx: Context,
    lo: (f64, f64),
    hi: (f64, f64),
    len_um: f64,
}

/// The fringe and coupling per um of the two sides of a cut in the neighbourhood `ctx`.
fn cut_caps(rules: &Rules, tech: &Tech, site: &CutSite<'_>, c: &Cut, ctx: Context) -> CutCaps {
    let (metal, far_um) = (site.metal, tech.far_um);
    let width_um = f64::from(site.wire.width) / 1000.0;
    // The fringe and coupling per um of one side, in a context and for a width.
    let per_um = |ctx: Context, width_um: f64, spacing: Option<i64>| -> (f64, f64) {
        #[allow(clippy::cast_precision_loss, reason = "a spacing is far below 2^53")]
        let d_um = spacing.map_or(far_um, |s| (s as f64 / 1000.0).min(far_um));
        rules
            .lookup(metal, ctx, width_um, d_um)
            .map_or((0.0, 0.0), |r| (r.fringe, r.coupling))
    };
    // The pair of a wire and its neighbour on the low side is measured with the
    // neighbour as source (`measureRC`: the wire of the lower track): its context and
    // its width give the row for both wires.
    let (low_ctx, low_w) = low_row(rules, metal, far_um, c.low_ctx).unwrap_or((ctx, width_um));
    let row_of = |ctx: Context, w: f64, spacing: Option<i64>, same: bool, source: bool| {
        same_net_row(per_um(ctx, w, spacing), ctx, same, source)
    };
    CutCaps {
        low_ctx,
        lo: row_of(low_ctx, low_w, c.low, c.low_same, false),
        hi: row_of(ctx, width_um, c.high, c.high_same, true),
        len_um: f64::from(c.t1 - c.t0) / 1000.0,
    }
}

/// Adds the capacitance `len_um * row` of one side of a cut in `ctx` to the terms of the net
/// and, with a probe class `cls`, to the probe sums.
fn record_side(
    terms: &mut Terms,
    seen: &mut [crate::probe::ClassSums],
    cls: Option<usize>,
    metal: u8,
    ctx: Context,
    len_um: f64,
    row: (f64, f64),
) {
    if let Some(g) = Group::of(ctx) {
        terms.fringe[g as usize] += len_um * row.0;
        terms.coupling[g as usize] += len_um * row.1;
        if let Some(cl) = cls {
            let m = usize::from(metal)
                .saturating_sub(1)
                .min(crate::probe::METALS - 1);
            seen[cl].cap[m][g as usize][0] += len_um * row.0;
            seen[cl].cap[m][g as usize][1] += len_um * row.1;
        }
    }
}

/// The coordinates and capacitance contribution: the ground capacitance of every node of
/// `graph` (fF), one value per node.
#[allow(
    clippy::too_many_arguments,
    reason = "the net, the shared tables and the outputs of one net"
)]
pub(crate) fn node_caps(
    diag: &[DiagEntry],
    graph: &Graph,
    net: NetId,
    tech: &Tech,
    rules: &Rules,
    index: &Index,
    terms: &mut Terms,
    issues: &mut Vec<Issue>,
    probe: Option<&crate::probe::Probe<'_>>,
) -> Vec<f64> {
    let mut gnd = vec![0.0_f64; graph.nodes.len()];
    let mut seen: Vec<crate::probe::ClassSums> = Vec::new();
    let mut notes = Notes {
        issues,
        reported: BTreeSet::new(),
    };
    for (wi, wire) in graph.wires.iter().enumerate() {
        let pieces = &graph.pieces[wi];
        if pieces.is_empty() {
            continue;
        }
        let layer = &tech.layers[wire.layer.index()];
        let Some(metal) = layer.metal else {
            notes
                .issues
                .push(Issue::new(IssueKind::NoMetal, layer.name.clone()));
            continue;
        };
        let cuts = cut_wire(
            wire,
            net,
            metal,
            tech,
            index,
            pieces.iter().flat_map(|p| [p.c0, p.c1]),
        );
        let site = CutSite {
            wire,
            pitch: layer.pitch,
            metal,
        };
        let width_um = f64::from(wire.width) / 1000.0;
        let mut pi = 0;
        for c in cuts {
            while pi + 1 < pieces.len() && pieces[pi].c1 <= c.t0 {
                pi += 1;
            }
            let Some(ctx) = cut_context(&mut notes, rules, tech, &site, width_um, &c) else {
                continue;
            };
            let cc = cut_caps(rules, tech, &site, &c, ctx);
            let (len_um, lo, hi) = (cc.len_um, cc.lo, cc.hi);
            let cls = probe.map(|pr| note_cut(pr, &mut seen, &site, &c, ctx, len_um));
            let total = len_um * (lo.0 + lo.1 + (hi.0 + hi.1));
            record_side(terms, &mut seen, cls, metal, cc.low_ctx, len_um, lo);
            record_side(terms, &mut seen, cls, metal, ctx, len_um, hi);
            let p = pieces[pi];
            gnd[p.a as usize] += total / 2.0;
            gnd[p.b as usize] += total / 2.0;
        }
    }
    add_diag(diag, graph, terms, &mut gnd);
    if let Some(pr) = probe {
        pr.merge(&seen);
    }
    // A via adds no capacitance: `OpenRCX` computes the fringe of its pad (`getViaCapacitance`)
    // and drops it, because `setResAndCap` stores a capacitance only for a scaled corner and
    // `_batchScaleExt` is true in every run, so no corner is scaled.
    gnd
}

/// Sums the geometry of one cut piece into the probe sums of the net.
#[allow(
    clippy::many_single_char_names,
    reason = "x, y, m, k are a position, a metal and a distance"
)]
fn note_cut(
    pr: &crate::probe::Probe<'_>,
    seen: &mut Vec<crate::probe::ClassSums>,
    site: &CutSite<'_>,
    c: &Cut,
    ctx: Context,
    len_um: f64,
) -> usize {
    use crate::probe::{DISTANCES, METALS};
    let (wire, pitch, metal) = (site.wire, site.pitch, site.metal);
    let mid = i64::from(c.t0 / 2 + c.t1 / 2);
    let fixed = i64::from(wire.fixed);
    let (x, y) = if wire.horiz {
        (mid, fixed)
    } else {
        (fixed, mid)
    };
    let class = (pr.class_of)(metal, x, y);
    if seen.len() <= class {
        seen.resize(class + 1, crate::probe::ClassSums::default());
    }
    let m = usize::from(metal).saturating_sub(1).min(METALS - 1);
    if let Some(g) = Group::of(ctx) {
        seen[class].length[m][g as usize] += len_um;
    }
    let width = i64::from(wire.width);
    for side in [c.low, c.high] {
        let k = side.map_or(0, |s| {
            if pitch > 0 {
                usize::try_from(((s + width) + pitch / 2) / pitch)
                    .unwrap_or(0)
                    .clamp(1, DISTANCES - 1)
            } else {
                0
            }
        });
        seen[class].side[m][k] += len_um;
    }
    class
}

/// A piece of a wire with one neighbourhood.
struct Cut {
    t0: Dbu,
    t1: Dbu,
    /// The metal below, 0 for none.
    below: u8,
    /// The metal above.
    above: Option<u8>,
    /// The spacing to the nearest neighbour on the low side and on the high side, in database
    /// units, `None` for none within the largest spacing.
    low: Option<i64>,
    high: Option<i64>,
    /// The nearest neighbour on the low side and on the high side is of the net of the wire.
    low_same: bool,
    high_same: bool,
    /// The neighbourhood and width of the nearest neighbour on the low side, which is the
    /// source of the pair (supply wiring included); `None` for none.
    low_ctx: Option<LowCtx>,
}

/// The neighbourhood of a neighbour that is the source of a pair.
#[derive(Clone, Copy)]
struct LowCtx {
    below: u8,
    above: Option<u8>,
    width: Dbu,
}

/// A neighbour on the low side: its width and the box it was found with.
struct LowN {
    width: Dbu,
    /// The neighbour is of the net of the wire.
    same: bool,
    /// Its extent across the tracks, for the metal above and below it.
    own: (i64, i64),
}

/// A sweep along a wire over spans with a key: the smallest key among the spans that cover the
/// position, for positions that only grow. `O(h log h)` for `h` spans.
pub(crate) struct Sweep<K: Ord + Copy> {
    items: Vec<(Dbu, Dbu, K)>,
    starts: Vec<usize>,
    ends: Vec<usize>,
    next_start: usize,
    next_end: usize,
    active: BTreeMap<K, u32>,
}

impl<K: Ord + Copy> Sweep<K> {
    pub(crate) fn new(items: Vec<(Dbu, Dbu, K)>) -> Self {
        let mut starts: Vec<usize> = (0..items.len()).collect();
        starts.sort_by_key(|&i| items[i].0);
        let mut ends = starts.clone();
        ends.sort_by_key(|&i| items[i].1);
        Self {
            items,
            starts,
            ends,
            next_start: 0,
            next_end: 0,
            active: BTreeMap::new(),
        }
    }

    /// The smallest key of the spans that cover `t..` up to the next cut: the spans that start
    /// at or before `t` and end after it.
    pub(crate) fn at(&mut self, t: Dbu) -> Option<K> {
        while let Some(&i) = self.starts.get(self.next_start)
            && self.items[i].0 <= t
        {
            *self.active.entry(self.items[i].2).or_insert(0) += 1;
            self.next_start += 1;
        }
        while let Some(&i) = self.ends.get(self.next_end)
            && self.items[i].1 <= t
        {
            let k = self.items[i].2;
            if let Some(c) = self.active.get_mut(&k) {
                *c -= 1;
                if *c == 0 {
                    self.active.remove(&k);
                }
            }
            self.next_end += 1;
        }
        self.active.keys().next().copied()
    }
}

/// The cuts of `wire`, also cut at `extra` coordinates (the nodes), covering `lo..hi` in order.
///
/// The neighbours and the shapes above and below are spans along the wire; one sweep over the
/// cut coordinates with an active set per kind finds, for each cut, the nearest neighbour on
/// each side and the nearest metal above and below, in `O(h log h)` for `h` hits.
#[allow(
    clippy::too_many_lines,
    reason = "the neighbours, their neighbourhoods and the metal around one wire, in order"
)]
fn cut_wire(
    wire: &Wire,
    net: NetId,
    metal: u8,
    tech: &Tech,
    index: &Index,
    extra: impl Iterator<Item = Dbu>,
) -> Vec<Cut> {
    let horiz = wire.horiz;
    let half_lo = wire.width / 2;
    let half_hi = wire.width - half_lo;
    let across = (
        i64::from(wire.fixed) - i64::from(half_lo),
        i64::from(wire.fixed) + i64::from(half_hi),
    );
    // The metal of a wire reaches past its centre line by its extensions (DEF semantics).
    let (reach_lo, reach_hi) = wire.reach();
    let along = (i64::from(reach_lo), i64::from(reach_hi));
    // OpenRCX pairs wires within `cc_model` tracks of the layer (`ccThreshold` in `extCC.cpp:695`,
    // `inThreshold` in `extCC.cpp:136`).
    let far = tech.layers[wire.layer.index()].window;

    // Neighbours on the same layer: wholly on one side, within the window. A wire of the same
    // net is a neighbour as any other (`TTTnoInNetCC = 0`, `extCC.cpp:107`); only one that runs
    // in the same direction is, as the grid of a layer holds the wires of one direction.
    let mut low: Vec<(Dbu, Dbu, (i64, u32))> = Vec::new();
    let mut lows: Vec<LowN> = Vec::new();
    let mut high: Vec<(Dbu, Dbu, (i64, u32))> = Vec::new();
    let mut highs: Vec<bool> = Vec::new();
    if let Some(Some(tree)) = index.trees.get(wire.layer.index()) {
        let q = window(horiz, along, (across.0 - far, across.1 + far));
        for s in tree.locate_in_envelope_intersecting(q) {
            let same = s.net == net;
            if same && s.horiz() != horiz {
                continue;
            }
            let ((s0, s1), (c0, c1)) = side_of(horiz, s.rect);
            let (a0, a1) = (s0.max(reach_lo), s1.min(reach_hi));
            if a0 >= a1 {
                continue;
            }
            if i64::from(c1) <= across.0 {
                let spacing = across.0 - i64::from(c1);
                if spacing < far {
                    let idx = u32::try_from(lows.len()).unwrap_or(u32::MAX);
                    low.push((a0, a1, (spacing, idx)));
                    lows.push(LowN {
                        width: Dbu::try_from(i64::from(c1) - i64::from(c0)).unwrap_or(0),
                        same,
                        own: (i64::from(c0), i64::from(c1)),
                    });
                }
            } else if i64::from(c0) >= across.1 {
                let spacing = i64::from(c0) - across.1;
                if spacing < far {
                    let idx = u32::try_from(highs.len()).unwrap_or(u32::MAX);
                    high.push((a0, a1, (spacing, idx)));
                    highs.push(same);
                }
            }
        }
    }
    // The neighbourhood of a neighbour is read only where it is the nearest on the low side,
    // over its winning spans: one sweep over the ends of the neighbours finds them.
    let mut lbelow: Vec<(Dbu, Dbu, u8)> = Vec::new();
    let mut labove: Vec<(Dbu, Dbu, u8)> = Vec::new();
    for (idx, (n0, n1)) in winning_spans(&low, lows.len()) {
        let n = &lows[idx as usize];
        for &(m, slot) in tech.metals.iter().filter(|(m, _)| *m != metal) {
            let key = if m < metal { u8::MAX - m } else { m };
            let list = if m < metal { &mut lbelow } else { &mut labove };
            for (r0, r1) in cover_runs(
                tech,
                index,
                slot,
                horiz,
                (i64::from(n0), i64::from(n1)),
                n.own,
            ) {
                list.push((r0, r1, key));
            }
        }
    }
    // Metal below and above: the shapes that overlap the wire. The key of a span below is the
    // metal turned round, so the smallest key is the nearest layer in both lists.
    let mut below: Vec<(Dbu, Dbu, u8)> = Vec::new();
    let mut above: Vec<(Dbu, Dbu, u8)> = Vec::new();
    // The context is painted on a grid of the layer (`OpenRCX`, `gs::box`, `addShapeOnGS`): the
    // pixel of a layer is its pitch across the tracks and its width along them, counted from
    // the die origin, and a shape paints every pixel from the one of its lower edge to the one
    // of its upper edge, both included. Only shapes across the wire are painted, and all
    // supply shapes. A wire is looked up on the row of pixels of its lower edge (`gs::getSeq`).
    let covers = |slot: usize, key: u8, list: &mut Vec<(Dbu, Dbu, u8)>| {
        for (a0, a1) in cover_runs(tech, index, slot, horiz, along, across) {
            list.push((a0, a1, key));
        }
    };
    for &(m, slot) in tech.metals.iter().filter(|(m, _)| *m < metal) {
        covers(slot, u8::MAX - m, &mut below);
    }
    for &(m, slot) in tech.metals.iter().filter(|(m, _)| *m > metal) {
        covers(slot, m, &mut above);
    }

    let mut cuts_at: Vec<Dbu> = vec![reach_lo, reach_hi];
    cuts_at.extend(extra);
    for &(a0, a1, _) in low.iter().chain(&high) {
        cuts_at.extend([a0, a1]);
    }
    for &(a0, a1, _) in below.iter().chain(&above).chain(&lbelow).chain(&labove) {
        cuts_at.extend([a0, a1]);
    }
    cuts_at.retain(|&c| c >= reach_lo && c <= reach_hi);
    cuts_at.sort_unstable();
    cuts_at.dedup();

    let (mut low, mut high) = (Sweep::new(low), Sweep::new(high));
    let (mut below, mut above) = (Sweep::new(below), Sweep::new(above));
    let (mut lbelow, mut labove) = (Sweep::new(lbelow), Sweep::new(labove));
    cuts_at
        .windows(2)
        .map(|w| {
            let t = w[0];
            let nearest = low.at(t);
            // Only the winning neighbour has spans here, so the smallest key is its own.
            let (lb, la) = (lbelow.at(t), labove.at(t));
            let low_ctx = nearest.map(|(_, idx)| LowCtx {
                below: lb.map_or(0, |k| u8::MAX - k),
                above: la,
                width: lows[idx as usize].width,
            });
            let nearest_high = high.at(t);
            Cut {
                t0: t,
                t1: w[1],
                below: below.at(t).map_or(0, |k| u8::MAX - k),
                above: above.at(t),
                low: nearest.map(|k| k.0),
                high: nearest_high.map(|k| k.0),
                low_same: nearest.is_some_and(|(_, idx)| lows[idx as usize].same),
                high_same: nearest_high.is_some_and(|(_, idx)| highs[idx as usize]),
                low_ctx,
            }
        })
        .collect()
}

/// The spans on which each neighbour of `low` is the nearest (the least key), merged where
/// they touch, by neighbour index in order of first position. `O(h log h)`.
fn winning_spans(low: &[(Dbu, Dbu, (i64, u32))], neighbours: usize) -> Vec<(u32, (Dbu, Dbu))> {
    let mut at: Vec<Dbu> = low.iter().flat_map(|&(a, b, _)| [a, b]).collect();
    at.sort_unstable();
    at.dedup();
    let mut sweep = Sweep::new(low.to_vec());
    let mut out: Vec<(u32, (Dbu, Dbu))> = Vec::new();
    // The last span of each neighbour, by neighbour index: a constant-time lookup per window.
    let mut last: Vec<Option<usize>> = vec![None; neighbours];
    for w in at.windows(2) {
        let Some((_, idx)) = sweep.at(w[0]) else {
            continue;
        };
        let prev = last.get(idx as usize).copied().flatten();
        match prev.and_then(|p| out.get_mut(p)) {
            Some((_, span)) if span.1 == w[0] => span.1 = w[1],
            _ => {
                if let Some(l) = last.get_mut(idx as usize) {
                    *l = Some(out.len());
                }
                out.push((idx, (w[0], w[1])));
            }
        }
    }
    out
}

/// The runs along a wire (`along`, with the wire `across` its tracks, `horiz` when it runs
/// along x) that the shapes of the layer `slot` paint on the context grid of that layer, as
/// `OpenRCX` measures metal above and below: the pixel of a layer is its pitch across the
/// tracks and its width along them, counted from the die origin, and a shape paints every
/// pixel from the one of its lower edge to the one of its upper edge, both included. Only
/// signal shapes across the wire are painted, and all supply shapes. A wire is looked up on
/// the one row of pixels that holds its lower edge: `measureDiagFullOU` sets the across
/// extent of the source to zero (`ur[_dir] = ll[_dir]`, `extmeasure.cpp:1624`), and `gs::getSeq`
/// reads one row for such a source (`gs.cpp:359-383`). The runs are in order and clipped to
/// the wire.
pub(crate) fn cover_runs(
    tech: &Tech,
    index: &Index,
    slot: usize,
    horiz: bool,
    along: (i64, i64),
    across: (i64, i64),
) -> Vec<(Dbu, Dbu)> {
    let (wx, wy) = (
        if horiz { along } else { across },
        if horiz { across } else { along },
    );
    let Some(Some(tree)) = index.trees.get(slot) else {
        return Vec::new();
    };
    let (rx, ry) = tech.layers[slot].grid;
    let q = AABB::from_corners([wx.0 - rx, wy.0 - ry], [wx.1 + rx, wy.1 + ry]);
    // Along and across the wire: origin and pixel size.
    let ((org_along, res_along), (org_across, res_across)) = if horiz {
        ((tech.origin.0, rx), (tech.origin.1, ry))
    } else {
        ((tech.origin.1, ry), (tech.origin.0, rx))
    };
    let row_of = |v: i64| (v - org_across).div_euclid(res_across);
    // The pixel row of the lower edge of the wire: the only row that is read.
    let k0 = row_of(across.0);
    let mut runs: Vec<(i64, i64)> = Vec::new();
    for s in tree.locate_in_envelope_intersecting(q) {
        if !s.supply && s.horiz() == horiz {
            continue;
        }
        let ((s0, s1), (c0, c1)) = side_of(horiz, s.rect);
        if row_of(i64::from(c1)) < k0 || row_of(i64::from(c0)) > k0 {
            continue;
        }
        let lo = org_along + (i64::from(s0) - org_along).div_euclid(res_along) * res_along;
        let hi = org_along + ((i64::from(s1) - org_along).div_euclid(res_along) + 1) * res_along;
        runs.push((lo, hi));
    }
    // Touching pixels are one run, which ends one database unit before its last pixel does
    // (`gs::getSeq`: `(end + 1) * resolution + origin - 1`).
    runs.sort_unstable();
    let mut merged: Vec<(i64, i64)> = Vec::new();
    for (lo, hi) in runs {
        match merged.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => merged.push((lo, hi)),
        }
    }
    merged
        .into_iter()
        .filter_map(|(lo, hi)| {
            let a0 = Dbu::try_from(lo.max(along.0)).ok()?;
            let a1 = Dbu::try_from((hi - 1).min(along.1)).ok()?;
            (a0 < a1).then_some((a0, a1))
        })
        .collect()
}

/// Adds the diagonal capacitance of the entries to the nodes of the pieces they lie on: an
/// entry is spread over the pieces of the wire it overlaps in proportion to the overlap, half
/// to each end node of a piece. The end pieces reach to the ends of the metal.
fn add_diag(diag: &[DiagEntry], graph: &Graph, terms: &mut Terms, gnd: &mut [f64]) {
    if diag.is_empty() {
        return;
    }
    let mut entries = diag.to_vec();
    entries.sort_by_key(|e| (e.layer, e.horiz, e.fixed, e.lo, e.hi));
    for (wi, wire) in graph.wires.iter().enumerate() {
        let pieces = &graph.pieces[wi];
        let Some(first) = pieces.first() else {
            continue;
        };
        let key = (wire.layer.raw(), wire.horiz, wire.fixed);
        let (reach_lo, reach_hi) = wire.reach();
        let from = entries.partition_point(|e| (e.layer, e.horiz, e.fixed) < key);
        let last = pieces.len() - 1;
        for e in entries[from..]
            .iter()
            .take_while(|e| (e.layer, e.horiz, e.fixed) == key)
        {
            if e.hi <= reach_lo || e.lo >= reach_hi {
                continue;
            }
            let len = f64::from(e.hi - e.lo);
            for (k, p) in pieces.iter().enumerate() {
                let s0 = if k == 0 { reach_lo.min(first.c0) } else { p.c0 };
                let s1 = if k == last { reach_hi.max(p.c1) } else { p.c1 };
                let ov = e.hi.min(s1) - e.lo.max(s0);
                if ov <= 0 {
                    continue;
                }
                let ff = e.ff * f64::from(ov) / len;
                gnd[p.a as usize] += ff / 2.0;
                gnd[p.b as usize] += ff / 2.0;
                terms.fringe[Group::Diag as usize] += ff;
            }
        }
    }
}
