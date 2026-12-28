//! The plan of one net: the gates with a violation, bottom layer first, each fixed by a hop
//! (or left with a reason).
//!
//! The method is the tree cutting of Su and Chang (`su07-obstacles` in the reference list): a gate whose partial net
//! is over its limit gets a cut as far from the gate as the limit allows, because the farther
//! the cut, the more metal lies behind it (and so the more other gates it also relieves). The
//! paper bounds a length on a tree with one limit per gate; here the limit is a ratio of the
//! rules of the library, so the position is searched with the ratio model of
//! `sc_drc::antenna` itself (`check_net` on the net with the hop in it), never with a model of
//! our own:
//!
//! 1. The partial net of the gate on the layer is found (Dijkstra over the touching shapes of
//!    the layers up to it, from the pins of the gate). Its wires on the layer that a hop can
//!    replace are the candidates, ordered by distance from the gate.
//! 2. A binary search over the candidates finds the farthest wire whose nearest cut makes the
//!    gate legal, then a binary search along that wire the farthest position.
//! 3. From there towards the gate, the positions are tested with the rules of `sc_drc` on a
//!    local engine of the store with the hops already made in this plan: the first position
//!    with no new violation is taken. A hop that would put a violation on the layer above, or
//!    on another gate, is not taken.
//!
//! Cost: one `check_net` per probe of the searches (a few dozen per hop) and a bounded number
//! of local engines per hop ([`MAX_TRIES`]), sized by the net and a window around the hop.

#![allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::many_single_char_names,
    clippy::unused_self,
    clippy::manual_midpoint,
    reason = "indices of one net fit 32 bits, distances are sums of coordinates widened to 64 bits, and the helpers of the planner keep the planner in their signature"
)]

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::Arc;

use sc_core::dsu::Dsu;
use sc_core::geom::{Dbu, Point, Rect};
use sc_drc::antenna::net::{NetInput, Row, check_net};
use sc_drc::antenna::union::{pairs_between, pairs_within};
use sc_drc::antenna::{Kind, violations_of};
use sc_drc::rules::{Axis, SpacingPair};
use sc_drc::shape::{Class, Owner};
use sc_drc::{Engine, Shape, Store};

use super::model::{HopRecord, NetBuf, NewVia, NewWire, Wire, hull, moved, path_rect};
use super::{HopVia, Left, NetResult, Reason, RepairTech, Source, grown};

/// The positions of one hop that are tested against the design rules before the gate is left
/// with [`Reason::NoLegalPlace`], each with up to three hop lengths. A constant of the search:
/// each costs up to three local engines.
pub const MAX_TRIES: usize = 24;

/// How far below its limit a ratio must be left for a gate to count as fixed, as a share of the
/// limit. The reference checker and ours differ in the ratio of some gates (thickness and area
/// rounding), by up to 1.7 percent over ratios of 100 or more on the layouts measured, so a gate
/// left exactly at its limit is a violation for one of them.
pub const LIMIT_MARGIN: f64 = 0.02;

/// The candidates nearest the gate that are tried when no single cut fixes it. A constant of
/// the search: each costs one `check_net`.
pub const PARTIAL_CANDIDATES: usize = 64;

/// The positions of one hop that are visited in all, each with its `check_net`, before the
/// gate is left with [`Reason::NoLegalPlace`]. A constant of the search.
pub const MAX_SITES: usize = 256;

/// The steps along a wire after its nearest position that a partial hop tries on one candidate.
pub const PARTIAL_STEPS: usize = 16;

/// The sites with a legal cut that a partial hop tries on one candidate before the next one.
pub const PARTIAL_TRIES: usize = 6;

/// A plan: the result and the boxes of its shapes.
pub struct NetPlan {
    /// What the plan does and leaves.
    pub result: NetResult,
    /// The boxes of the shapes the hops remove and add, one per hop.
    pub foot: Vec<Rect>,
}

/// The identity of a row: oxide model, instance, pin, layer.
type Key = (u8, u32, u16, u16);

/// The identity of a violation: the key of its row and the kind.
type VKey = (Key, usize);

fn key(r: &Row) -> Key {
    (r.oxide, r.inst, r.pin, r.layer)
}

#[derive(Clone)]
struct Edit {
    bbox: Rect,
    remove: Vec<(u16, Rect)>,
    add: Vec<(u16, Rect)>,
}

#[derive(Clone)]
struct State {
    wires: Vec<Wire>,
    new_vias: Vec<NewVia>,
    /// Every via of a hop, the ones the net had already included.
    hop_vias: Vec<NewVia>,
    hops: Vec<HopRecord>,
    edits: Vec<Edit>,
    foot: Vec<Rect>,
}

#[derive(Clone)]
struct Cut {
    wire: usize,
    new_wires: Vec<Wire>,
    hop: Wire,
    vias: [NewVia; 2],
    /// Per via whether the net has this via already (the same cut at the same place): the hop
    /// ends on it and adds none.
    reuse: [bool; 2],
    rec: HopRecord,
}

/// How a via that a hop would add lies against a via the net has.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Meet {
    /// No cut of the net is at it.
    Free,
    /// The net has a via with the same cut there.
    Same,
    /// A cut of the net overlaps or touches its cut in part: the two cuts would merge.
    Clash,
}

impl Cut {
    /// The box of what the cut changes: the hop and its vias. The parts of the old wire that
    /// stay beside it end inside it.
    fn changed(&self) -> Option<Rect> {
        hull(
            std::iter::once(self.hop.rect)
                .chain(self.vias.iter().flat_map(|v| v.shapes.iter().map(|s| s.1))),
        )
    }

    fn added(&self) -> Vec<(u16, Rect)> {
        let mut v: Vec<(u16, Rect)> = self.new_wires.iter().map(|w| (w.layer, w.rect)).collect();
        v.push((self.hop.layer, self.hop.rect));
        for (x, _) in self.vias.iter().zip(self.reuse).filter(|(_, reuse)| !reuse) {
            v.extend(x.shapes.iter().copied());
        }
        v
    }
}

/// A candidate: a wire, the part of its span that a hop may lie in and the end of that part
/// nearer the gate.
struct Cand {
    wire: usize,
    near_lo: bool,
    bounds: (Dbu, Dbu),
}

/// The effect of a cut on the row of the gate.
#[derive(Clone, Copy)]
struct Eval {
    /// The row is within its limits.
    fixed: bool,
    /// The cut makes a violation that was not there.
    introduces: bool,
    /// The largest ratio over its limit of the row, 0 when it has no limit.
    score: f64,
}

/// The largest ratio over its limit of a row.
pub fn score(r: &Row) -> f64 {
    [Some(r.par), Some(r.car), r.psr, r.csr]
        .into_iter()
        .flatten()
        .map(|x| x.excess())
        .fold(0.0, f64::max)
}

struct Graph {
    nodes: Vec<GNode>,
    adj: Vec<Vec<u32>>,
}

struct GNode {
    pos: u16,
    rect: Rect,
    wire: Option<usize>,
    pin: Option<usize>,
}

struct Planner<'a, 'b> {
    tech: &'b RepairTech<'b>,
    store: &'b Store,
    net: u32,
    buf: NetBuf<'a>,
    /// The cut shapes of each via of the net, sorted (`meet`).
    buf_cuts: Vec<Vec<(u16, Rect)>>,
    /// The cut shapes of the pins of the net.
    pin_cuts: Vec<(u16, Rect)>,
    /// Whether a hop may conflict with the wiring of other nets (see [`super::Conflicts`]):
    /// set for the second search of a hop, and only for a net that is not avoided.
    force: std::cell::Cell<bool>,
    /// Whether the net may take the second search at all.
    may_force: bool,
    /// The shapes of the hops taken earlier in this repair.
    held: &'b super::HeldSet,
}

/// The cut shapes of `shapes` (by library layer), sorted.
fn sorted_cuts(a: &sc_drc::antenna::AntennaTech, shapes: &[(u16, Rect)]) -> Vec<(u16, Rect)> {
    let mut v: Vec<(u16, Rect)> = shapes
        .iter()
        .filter(|(l, _)| a.pos(*l).is_some_and(|p| a.stack[p].cut))
        .copied()
        .collect();
    v.sort_unstable_by_key(|s| (s.0, s.1.lo.x, s.1.lo.y, s.1.hi.x, s.1.hi.y));
    v
}

/// What a plan reads besides the net and the store.
pub struct PlanEnv<'a> {
    /// What a hop may conflict with.
    pub conflicts: super::Conflicts,
    /// The nets (rows, ascending) that take no hop that conflicts with other wiring.
    pub avoid: &'a [u32],
    /// The shapes of the hops taken so far in this repair.
    pub held: &'a super::HeldSet,
}

/// Plans the repair of net `net`.
pub fn plan_net<S: Source>(
    src: &S,
    tech: &RepairTech,
    store: &Store,
    net: u32,
    env: &PlanEnv<'_>,
) -> NetPlan {
    let mut buf = NetBuf::default();
    src.load(net as usize, &mut buf);
    let buf_cuts = buf
        .vias
        .iter()
        .map(|v| sorted_cuts(tech.antenna, &v.shapes))
        .collect();
    let pin_cuts = sorted_cuts(tech.antenna, &buf.pin_shapes);
    let p = Planner {
        tech,
        store,
        net,
        buf,
        buf_cuts,
        pin_cuts,
        force: std::cell::Cell::new(false),
        may_force: env.conflicts == super::Conflicts::Wiring
            && env.avoid.binary_search(&net).is_err(),
        held: env.held,
    };
    p.run()
}

fn centre(r: Rect) -> (i64, i64) {
    (
        (i64::from(r.lo.x) + i64::from(r.hi.x)) / 2,
        (i64::from(r.lo.y) + i64::from(r.hi.y)) / 2,
    )
}

impl Planner<'_, '_> {
    fn violation_keys(&self, rows: &[Row]) -> BTreeSet<VKey> {
        let mut s = BTreeSet::new();
        for r in rows {
            let cut = self
                .tech
                .antenna
                .pos(r.layer)
                .is_some_and(|p| self.tech.antenna.stack[p].cut);
            for (k, _) in violations_of(r, cut) {
                s.insert((key(r), k.index()));
            }
        }
        s
    }

    /// The rows of the net with the state and, when given, a cut made.
    fn rows(&self, st: &State, extra: Option<&Cut>) -> Vec<Row> {
        let mut list: Vec<(u16, Rect)> = Vec::new();
        for (i, w) in st.wires.iter().enumerate() {
            if w.alive && extra.is_none_or(|c| c.wire != i) {
                list.push((w.layer, w.rect));
            }
        }
        for v in &self.buf.vias {
            list.extend(v.shapes.iter().copied());
        }
        for v in &st.new_vias {
            list.extend(v.shapes.iter().copied());
        }
        if let Some(c) = extra {
            list.extend(c.added());
        }
        let input = NetInput {
            net: self.net,
            wires: &list,
            pins: &self.buf.pins,
            pin_shapes: &self.buf.pin_shapes,
        };
        let mut rows = Vec::new();
        check_net(self.tech.antenna, &input, &mut rows);
        rows
    }

    fn run(self) -> NetPlan {
        let mut st = State {
            wires: self.buf.wires.clone(),
            new_vias: Vec::new(),
            hop_vias: Vec::new(),
            hops: Vec::new(),
            edits: Vec::new(),
            foot: Vec::new(),
        };
        let before: Vec<Row> = self
            .rows(&st, None)
            .into_iter()
            .filter(Row::violated)
            .collect();
        let mut left: Vec<Left> = Vec::new();
        let mut given: BTreeSet<Key> = BTreeSet::new();
        let cap = before.len() * 2 + 8;
        let mut rounds = 0;
        loop {
            let rows = self.rows(&st, None);
            let pick = rows
                .iter()
                .filter(|r| r.violated() && !given.contains(&key(r)))
                .min_by_key(|r| (self.tech.antenna.pos(r.layer), r.oxide, r.inst, r.pin));
            let Some(row) = pick else { break };
            rounds += 1;
            let result = if rounds > cap {
                Err(Reason::NoLegalPlace)
            } else {
                self.fix(&mut st, &rows, row)
            };
            if let Err(reason) = result {
                given.insert(key(row));
                left.push(Left {
                    net: self.net,
                    layer: row.layer,
                    oxide: row.oxide,
                    inst: row.inst,
                    pin: row.pin,
                    reason,
                });
            }
        }
        let after: Vec<Row> = self
            .rows(&st, None)
            .into_iter()
            .filter(Row::violated)
            .collect();
        // A gate that a later hop of the plan fixed is not left.
        left.retain(|l| {
            after
                .iter()
                .any(|r| key(r) == (l.oxide, l.inst, l.pin, l.layer))
        });
        let mut removed: Vec<(u32, (u16, Rect))> = st
            .wires
            .iter()
            .filter(|w| !w.alive)
            .filter_map(|w| Some((w.row?, (w.layer, w.rect))))
            .collect();
        removed.sort_unstable_by_key(|r| r.0);
        let wires: Vec<NewWire> = st
            .wires
            .iter()
            .filter(|w| w.alive && w.row.is_none())
            .map(|w| NewWire {
                layer: w.layer,
                a: w.a,
                b: w.b,
                width: w.width,
                ext_a: Some(w.ext.0),
                ext_b: Some(w.ext.1),
                rect: w.rect,
                hop: w.hop,
            })
            .collect();
        let hop_length = st
            .hops
            .iter()
            .map(|h| {
                u64::from(h.at[0].x.abs_diff(h.at[1].x)) + u64::from(h.at[0].y.abs_diff(h.at[1].y))
            })
            .sum();
        NetPlan {
            foot: st.foot,
            result: NetResult {
                net: self.net,
                before,
                after,
                hops: st.hops,
                removed: removed.iter().map(|r| r.0).collect(),
                removed_shapes: removed.iter().map(|r| r.1).collect(),
                wires,
                vias: st.new_vias,
                hop_vias: st.hop_vias,
                left,
                hop_length,
            },
        }
    }

    /// Fixes the violation of `row` with one hop.
    fn fix(&self, st: &mut State, rows: &[Row], row: &Row) -> Result<(), Reason> {
        let a = self.tech.antenna;
        let pos = a.pos(row.layer).ok_or(Reason::NoWire)?;
        if a.stack[pos].cut {
            return Err(Reason::CutLayer);
        }
        let partial = violations_of(row, false)
            .iter()
            .any(|(k, _)| matches!(k, Kind::PartialArea | Kind::PartialSide));
        let mut layers = vec![row.layer];
        if !partial {
            layers.extend(
                a.stack[..pos]
                    .iter()
                    .rev()
                    .filter(|s| !s.cut)
                    .map(|s| s.lib),
            );
        }
        let mut first: Option<Reason> = None;
        for f in layers {
            match self.hop(st, rows, row, f) {
                Ok(()) => return Ok(()),
                Err(e) => {
                    first.get_or_insert(e);
                }
            }
        }
        Err(first.unwrap_or(Reason::NoWire))
    }

    fn graph(&self, st: &State) -> Graph {
        let a = self.tech.antenna;
        let mut nodes: Vec<GNode> = Vec::new();
        for (i, w) in st.wires.iter().enumerate() {
            if let (true, Some(p)) = (w.alive, a.pos(w.layer)) {
                nodes.push(GNode {
                    pos: p as u16,
                    rect: w.rect,
                    wire: Some(i),
                    pin: None,
                });
            }
        }
        let mut shapes: Vec<&(u16, Rect)> = Vec::new();
        for v in &self.buf.vias {
            shapes.extend(v.shapes.iter());
        }
        for v in &st.new_vias {
            shapes.extend(v.shapes.iter());
        }
        for &&(l, r) in &shapes {
            if let Some(p) = a.pos(l) {
                nodes.push(GNode {
                    pos: p as u16,
                    rect: r,
                    wire: None,
                    pin: None,
                });
            }
        }
        for (k, p) in self.buf.pins.iter().enumerate() {
            for &(l, r) in &self.buf.pin_shapes[p.shapes.0 as usize..p.shapes.1 as usize] {
                if let Some(pos) = a.pos(l)
                    && !a.stack[pos].cut
                {
                    nodes.push(GNode {
                        pos: pos as u16,
                        rect: r,
                        wire: None,
                        pin: Some(k),
                    });
                }
            }
        }
        let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
        let mut by_pos: Vec<Vec<u32>> = vec![Vec::new(); a.stack.len()];
        for (i, n) in nodes.iter().enumerate() {
            by_pos[usize::from(n.pos)].push(i as u32);
        }
        let rects_of =
            |ids: &[u32]| -> Vec<Rect> { ids.iter().map(|&i| nodes[i as usize].rect).collect() };
        let mut edges: Vec<(u32, u32)> = Vec::new();
        for p in 0..by_pos.len() {
            let r = rects_of(&by_pos[p]);
            pairs_within(&r, |i, j| edges.push((by_pos[p][i], by_pos[p][j])));
            if p > 0 && a.stack[p - 1].cut != a.stack[p].cut {
                let q = rects_of(&by_pos[p - 1]);
                pairs_between(&q, &r, |i, j| edges.push((by_pos[p - 1][i], by_pos[p][j])));
            }
        }
        let mut last_of_pin: Vec<Option<u32>> = vec![None; self.buf.pins.len()];
        for (i, n) in nodes.iter().enumerate() {
            if let Some(k) = n.pin {
                if let Some(prev) = last_of_pin[k] {
                    edges.push((prev, i as u32));
                }
                last_of_pin[k] = Some(i as u32);
            }
        }
        for (x, y) in edges {
            adj[x as usize].push(y);
            adj[y as usize].push(x);
        }
        Graph { nodes, adj }
    }

    /// The distance from the pins of the gate, along the touching shapes at or below stack
    /// position `limit`, and the node each was reached from.
    fn distances(g: &Graph, gate: &[usize], limit: usize) -> (Vec<u64>, Vec<u32>) {
        let n = g.nodes.len();
        let mut dist = vec![u64::MAX; n];
        let mut pred = vec![u32::MAX; n];
        let mut heap: BinaryHeap<Reverse<(u64, u32)>> = BinaryHeap::new();
        for (i, node) in g.nodes.iter().enumerate() {
            if node.pin.is_some_and(|k| gate.contains(&k)) && usize::from(node.pos) <= limit {
                dist[i] = 0;
                heap.push(Reverse((0, i as u32)));
            }
        }
        while let Some(Reverse((d, u))) = heap.pop() {
            if d > dist[u as usize] {
                continue;
            }
            let cu = centre(g.nodes[u as usize].rect);
            for &v in &g.adj[u as usize] {
                let nv = &g.nodes[v as usize];
                if usize::from(nv.pos) > limit {
                    continue;
                }
                let cv = centre(nv.rect);
                let same_pin = nv.pin.is_some() && nv.pin == g.nodes[u as usize].pin;
                let w = if same_pin {
                    0
                } else {
                    ((cu.0 - cv.0).abs() + (cu.1 - cv.1).abs()) as u64
                };
                let nd = d + w;
                if nd < dist[v as usize] {
                    dist[v as usize] = nd;
                    pred[v as usize] = u;
                    heap.push(Reverse((nd, v)));
                }
            }
        }
        (dist, pred)
    }

    /// The half extent of the pads of `hv` on layer `f` along the wire and their width across.
    fn pad(hv: &HopVia, f: u16, horizontal: bool) -> (Dbu, Dbu) {
        let (mut e, mut cross) = (0, 0);
        for &(l, r) in &hv.shapes {
            if l != f {
                continue;
            }
            let (lo, hi, c) = if horizontal {
                (r.lo.x, r.hi.x, r.hi.y - r.lo.y)
            } else {
                (r.lo.y, r.hi.y, r.hi.x - r.lo.x)
            };
            e = e.max((-lo).max(hi));
            cross = cross.max(c);
        }
        (e, cross)
    }

    /// The shortest distance between the two vias of a hop along `w`, at least `floor`, that
    /// keeps the spacing of their cuts, which belong to one net: the cut spacing rules of
    /// `sc_drc` (an edge to edge rule adds the extent of the cuts along the wire, a centre to
    /// centre rule does not) and, where the layer has cut class tables, the first grid step at
    /// which `cut_pair_violates` is false for every pair of a cut of the first via and a cut of
    /// the second. The pair test is monotone from `floor` on: the pads, which hold the cuts, are
    /// `floor` apart, so the cuts are apart along the wire and the edge and centre distances only
    /// grow with the distance; below that they overlap and the test would pass by accident.
    fn cut_gap(&self, w: &Wire, hv: &HopVia, floor: i64) -> i64 {
        let drc = &self.tech.drc;
        let horizontal = w.horizontal();
        let g = i64::from(drc.grid.max(1));
        let mut need = 0;
        for l in hv.bottom + 1..hv.top {
            let cuts: Vec<Rect> = hv
                .shapes
                .iter()
                .filter(|(k, _)| *k == l)
                .map(|&(_, r)| r)
                .collect();
            let Some((&first, rest)) = cuts.split_first() else {
                continue;
            };
            let all = rest.iter().fold(first, |a, r| Rect {
                lo: Point {
                    x: a.lo.x.min(r.lo.x),
                    y: a.lo.y.min(r.lo.y),
                },
                hi: Point {
                    x: a.hi.x.max(r.hi.x),
                    y: a.hi.y.max(r.hi.y),
                },
            });
            let extent = if horizontal {
                i64::from(all.hi.x - all.lo.x)
            } else {
                i64::from(all.hi.y - all.lo.y)
            };
            let l = usize::from(l);
            for c in drc.cut_spacing(l, true) {
                let min = i64::from(c.min);
                need = need.max(if c.center_to_center {
                    min
                } else {
                    min + extent
                });
            }
            let reach = i64::from(drc.cut_table_reach(l));
            if reach > 0 {
                // The tables hold from some distance on; the search ends past their reach.
                let mut d = (need.max(floor) + g - 1) / g * g;
                while d <= floor.max(need) + reach + extent + g {
                    let at = Dbu::try_from(d).unwrap_or(Dbu::MAX);
                    let to = if horizontal {
                        Point { x: at, y: 0 }
                    } else {
                        Point { x: 0, y: at }
                    };
                    let hit = cuts.iter().any(|&a| {
                        cuts.iter()
                            .any(|&b| drc.cut_pair_violates(l, a, moved(b, to)))
                    });
                    if !hit {
                        break;
                    }
                    d += g;
                }
                need = need.max(d);
            }
        }
        need
    }

    /// The lengths of a hop to try on `w`, shortest first: the pads of the two vias and the
    /// spacing of the layer between them, or the spacing of their cuts when that is longer,
    /// rounded up to the manufacturing grid, then longer.
    fn lens(&self, w: &Wire, hv: &HopVia, f: u16) -> [Dbu; 3] {
        let (e, cross) = Self::pad(hv, f, w.horizontal());
        // The gap between the two pads lies along the wire; they overlap across it in full.
        let across = i64::from(cross);
        let pads = SpacingPair {
            run: Some(across),
            ..SpacingPair::unknown(Axis::along(w.horizontal()), across, across)
        };
        let s = self.tech.drc.spacing(usize::from(f), &pads).largest();
        let g = self.tech.drc.grid.max(1);
        let up = |x: i64| -> Dbu {
            Dbu::try_from((x + i64::from(g) - 1) / i64::from(g) * i64::from(g)).unwrap_or(Dbu::MAX)
        };
        let pads_gap = i64::from(2 * e) + s;
        let base = pads_gap.max(self.cut_gap(w, hv, pads_gap));
        [up(base), up(base + base / 2), up(2 * base)]
    }

    /// The cut of candidate `c` at distance `t` from its near end, with the hop length `len`.
    fn build_cut(
        &self,
        st: &State,
        c: &Cand,
        t: Dbu,
        len: Dbu,
        hv: &HopVia,
        top_w: Dbu,
    ) -> Option<Cut> {
        let (wi, near_lo, bounds) = (c.wire, c.near_lo, c.bounds);
        let w = &st.wires[wi];
        let (lo, hi, elo, ehi) = w.span();
        let (bl, bh) = bounds;
        let (e, _) = Self::pad(hv, w.layer, w.horizontal());
        let (mut u0, mut u1) = if near_lo {
            (bl + t, bl + t + len)
        } else {
            (bh - t - len, bh - t)
        };
        if u0 - bl < e {
            u0 = bl;
            u1 = u1.max(bl + len);
        }
        if bh - u1 < e {
            u1 = bh;
            u0 = u0.min(bh - len);
        }
        if u0 < bl || u1 > bh || u1 - u0 < len {
            return None;
        }
        let half = w.width / 2;
        let mut new_wires = Vec::new();
        let mk = |layer: u16, a: Point, b: Point, width: Dbu, ext: (Dbu, Dbu)| -> Option<Wire> {
            Some(Wire {
                row: None,
                layer,
                a,
                b,
                width,
                ext,
                movable: true,
                rect: path_rect(a, b, width, ext)?,
                alive: true,
                hop: false,
            })
        };
        let piece = |layer: u16, a: Point, b: Point, width: Dbu, ext: (Dbu, Dbu)| {
            mk(layer, a, b, width, ext).map(|x| Wire { hop: w.hop, ..x })
        };
        if u0 > lo {
            new_wires.push(piece(w.layer, w.at(lo), w.at(u0), w.width, (elo, half))?);
        }
        if hi > u1 {
            new_wires.push(piece(w.layer, w.at(u1), w.at(hi), w.width, (half, ehi))?);
        }
        let hop = Wire {
            hop: true,
            ..mk(hv.top, w.at(u0), w.at(u1), top_w, (top_w / 2, top_w / 2))?
        };
        let via = |at: Point| NewVia {
            lib: hv.lib,
            at,
            shapes: hv.shapes.iter().map(|&(l, r)| (l, moved(r, at))).collect(),
        };
        let vias = [via(w.at(u0)), via(w.at(u1))];
        let mut reuse = [false; 2];
        for (k, v) in vias.iter().enumerate() {
            match self.meet(st, v) {
                Meet::Free => {}
                Meet::Same => reuse[k] = true,
                Meet::Clash => return None,
            }
        }
        Some(Cut {
            wire: wi,
            new_wires,
            hop,
            vias,
            reuse,
            rec: HopRecord {
                layer: w.layer,
                top: hv.top,
                at: [w.at(u0), w.at(u1)],
                forced: false,
            },
        })
    }

    /// How the cuts of `v` lie against the cuts of the vias the net has (its own and those the
    /// hops of the plan made) and of its pins: the same cut is the same via, a cut that touches
    /// another only in part, or a cut of a pin at all, is a merged cut and no place for a via.
    fn meet(&self, st: &State, v: &NewVia) -> Meet {
        let mine = sorted_cuts(self.tech.antenna, &v.shapes);
        if mine.is_empty() {
            return Meet::Free;
        }
        let touch = |other: &[(u16, Rect)]| {
            mine.iter().any(|m| {
                other.iter().any(|o| {
                    m.0 == o.0
                        && m.1.lo.x <= o.1.hi.x
                        && o.1.lo.x <= m.1.hi.x
                        && m.1.lo.y <= o.1.hi.y
                        && o.1.lo.y <= m.1.hi.y
                })
            })
        };
        if touch(&self.pin_cuts) {
            return Meet::Clash;
        }
        let made: Vec<Vec<(u16, Rect)>> = st
            .new_vias
            .iter()
            .map(|e| sorted_cuts(self.tech.antenna, &e.shapes))
            .collect();
        let mut same = false;
        for other in self.buf_cuts.iter().chain(&made) {
            if mine == *other {
                same = true;
            } else if touch(other) {
                return Meet::Clash;
            }
        }
        if same { Meet::Same } else { Meet::Free }
    }

    /// What a cut does to the row `target` and to the rest of the net.
    fn eval(&self, st: &State, cut: &Cut, target: &Row, before: &BTreeSet<VKey>) -> Eval {
        let rows = self.rows(st, Some(cut));
        let own = || rows.iter().filter(|r| key(r) == key(target));
        let after = self.violation_keys(&rows);
        Eval {
            fixed: own().all(|r| score(r) <= 1.0 - LIMIT_MARGIN),
            introduces: after.iter().any(|k| !before.contains(k)),
            score: own().map(score).fold(0.0, f64::max),
        }
    }

    fn shape(&self, layer: u16, rect: Rect) -> Shape {
        Shape {
            layer,
            owner: Owner::Net(self.net),
            rect,
            class: Class::Routed,
        }
    }

    fn ids(&self, eng: &Engine, shapes: &[(u16, Rect)]) -> Vec<u32> {
        shapes
            .iter()
            .filter_map(|&(l, r)| {
                let s = self.shape(l, r);
                eng.shapes_in(l, r)
                    .into_iter()
                    .find(|&i| eng.shapes[i as usize] == s)
            })
            .collect()
    }

    /// The number of connected parts of the net: its wires, the shapes of its vias and of its
    /// pins, joined as the antenna check joins them (touching on a layer, a cut with the
    /// metal above and below it, the shapes of one pin).
    fn components(&self, st: &State) -> usize {
        let g = self.graph(st);
        let mut parent: Dsu = Dsu::new(g.nodes.len());
        for (i, row) in g.adj.iter().enumerate() {
            for &j in row {
                parent.union(i as u32, j);
            }
        }
        (0..parent.len() as u32)
            .filter(|&i| parent.find(i) == i)
            .count()
    }

    /// True when the net has no more parts with the cut made than without it.
    fn keeps_connected(&self, st: &State, cut: &Cut) -> bool {
        let mut after = st.clone();
        self.apply(&mut after, cut.clone());
        self.components(&after) <= self.components(st)
    }

    /// True when a shape of the cut on a routing layer meets, or is closer than the plain
    /// spacing of the layer to, metal of another owner in the store: a violation for sure, found
    /// without a local engine.
    ///
    /// In the second search (`force`) the hop wire and the shapes of its vias are tested on the
    /// whole reach of the rules of their layer, and only the routed wiring of other nets, never
    /// a hop taken before in the run, may be near them: supply wiring, pins and obstructions
    /// never. The pieces of the old wire are the metal the net had, and are tested as in the
    /// first search.
    fn blocked(&self, cut: &Cut) -> bool {
        let own = Owner::Net(self.net);
        let plain = |&(l, r): &(u16, Rect)| {
            let Some(t) = self.tech.drc.layers.get(usize::from(l)) else {
                return false;
            };
            if t.kind != sc_db::library::LayerKind::Routing {
                return false;
            }
            let near = grown(r, t.plain.unwrap_or(0).saturating_sub(1).max(0));
            self.store
                .ids_on(l, near)
                .into_iter()
                .any(|i| self.store.shapes()[i as usize].owner != own)
        };
        if !self.force.get() {
            return cut.added().iter().any(plain);
        }
        let pieces: Vec<(u16, Rect)> = cut.new_wires.iter().map(|w| (w.layer, w.rect)).collect();
        let others = cut.added().into_iter().skip(pieces.len());
        pieces.iter().any(plain)
            || others.into_iter().any(|(l, r)| {
                let near = grown(r, self.tech.drc.max_spacing(usize::from(l)));
                self.store.ids_on(l, near).into_iter().any(|i| {
                    let x = &self.store.shapes()[i as usize];
                    x.owner != own
                        && (x.class != Class::Routed
                            || self.held.contains(&super::held_key(x.layer, x.rect)))
                })
            })
    }

    /// An engine of the shapes of the store that meet `q`, as they are: a polygon is what the
    /// shapes in the window make of it, not the whole polygon of the store, so a net with a
    /// large polygon (a supply grid, a clock) costs the window and not the net. The same engine
    /// is checked before and after the edit and only a rule with more violations after counts,
    /// so what the cut of the polygons at the window adds to both cancels; the window reaches
    /// one halo beyond the region that is read.
    fn engine_in(&self, q: Rect) -> Option<Engine> {
        let shapes = self.store.shapes_in(q);
        let (mut e, _) = Engine::build_in(
            Arc::clone(self.store.tech()),
            shapes,
            self.store.scope(),
            Some(q),
        )
        .ok()?;
        e.set_cover(vec![q]);
        Some(e)
    }

    /// The first of `cuts` (the hop lengths of one position) that keeps the net connected and
    /// adds no design rule violation to the store with the earlier cuts of the plan made. One
    /// local engine serves them all.
    fn legal_first(&self, st: &State, cuts: &[Cut]) -> Option<usize> {
        let ok: Vec<usize> = (0..cuts.len())
            .filter(|&i| self.keeps_connected(st, &cuts[i]))
            .collect();
        let bbox = hull(ok.iter().filter_map(|&i| cuts[i].changed()))?;
        let mh = self.tech.drc.max_halo();
        let region = grown(bbox, mh.saturating_add(1));
        let halo = Dbu::try_from(self.store.halo()).unwrap_or(Dbu::MAX);
        let mut q = grown(region, halo);
        // A violation is counted by layer, rule and owners, not by its rectangle: a cut
        // changes the rectangle of a violation that was there before.
        let keyed = |v: Vec<sc_drc::Violation>| -> BTreeMap<_, u32> {
            let mut m = BTreeMap::new();
            for v in v {
                *m.entry((v.layer, v.rule, v.owners)).or_insert(0) += 1;
            }
            m
        };
        for attempt in 0..3 {
            let mut eng = self.engine_in(q)?;
            for e in &st.edits {
                if super::meets(e.bbox, q) {
                    let ids = self.ids(&eng, &e.remove);
                    if ids.len() != e.remove.len() {
                        return None;
                    }
                    let add: Vec<Shape> = e.add.iter().map(|&(l, r)| self.shape(l, r)).collect();
                    eng.edit(&ids, &add);
                }
            }
            let before = keyed(eng.check_local(region));
            let mut found = None;
            for &i in &ok {
                let cut = &cuts[i];
                let old = st.wires[cut.wire];
                let mut e = eng.clone();
                let ids = self.ids(&e, &[(old.layer, old.rect)]);
                if ids.len() != 1 {
                    continue;
                }
                let add: Vec<Shape> = cut.added().iter().map(|&(l, r)| self.shape(l, r)).collect();
                e.edit(&ids, &add);
                let after = keyed(e.check_local(region));
                // A violation with another net is allowed in the second search: the router
                // moves that net away. A violation of the net alone never is.
                let force = self.force.get();
                let own = Some(Owner::Net(self.net));
                if after.iter().all(|(k, n)| {
                    before.get(k).is_some_and(|b| b >= n)
                        || (force && k.2.iter().any(|o| o.is_some() && *o != own))
                }) {
                    found = Some(i);
                    break;
                }
            }
            if eng.escaped().is_empty() || attempt == 2 {
                return found;
            }
            q = grown(q, halo);
        }
        None
    }

    fn apply(&self, st: &mut State, cut: Cut) {
        let old = st.wires[cut.wire];
        let added = cut.added();
        let full = hull(added.iter().map(|x| x.1).chain([old.rect])).unwrap_or(old.rect);
        let foot = cut.changed().unwrap_or(full);
        st.edits.push(Edit {
            bbox: full,
            remove: vec![(old.layer, old.rect)],
            add: added,
        });
        st.foot.push(foot);
        st.wires[cut.wire].alive = false;
        st.wires.extend(cut.new_wires);
        st.wires.push(cut.hop);
        for (via, reuse) in cut.vias.into_iter().zip(cut.reuse) {
            if !st
                .hop_vias
                .iter()
                .any(|v| (v.lib, v.at) == (via.lib, via.at))
            {
                st.hop_vias.push(via.clone());
            }
            if !reuse {
                st.new_vias.push(via);
            }
        }
        st.hops.push(HopRecord {
            forced: self.force.get(),
            ..cut.rec
        });
    }

    /// One hop on layer `f` towards fixing `target`: the farthest position at which one cut
    /// fixes it, else the cut that lowers it the most (the heaviest branch of the paper), the
    /// rest left to the next round of the plan.
    fn hop(&self, st: &mut State, rows: &[Row], target: &Row, f: u16) -> Result<(), Reason> {
        let Some(hv) = self.tech.hops.get(usize::from(f)).and_then(Option::as_ref) else {
            return Err(if self.tech.above(f).is_none() {
                Reason::NoHigherLayer
            } else {
                Reason::NoVia
            });
        };
        let Some(top_geom) = self.tech.layers.get(usize::from(hv.top)).and_then(|g| *g) else {
            return Err(Reason::NoHigherLayer);
        };
        let a = self.tech.antenna;
        let before = self.violation_keys(rows);
        let start = rows
            .iter()
            .filter(|r| key(r) == key(target))
            .map(score)
            .fold(0.0, f64::max);
        let g = self.graph(st);
        let gate: Vec<usize> = self
            .buf
            .pins
            .iter()
            .enumerate()
            .filter(|(_, p)| p.inst == target.inst && p.pin == target.pin)
            .map(|(k, _)| k)
            .collect();
        let limit = a.pos(f).ok_or(Reason::NoWire)?;
        let (dist, pred) = Self::distances(&g, &gate, limit);
        let cands = self.candidates(st, &g, (&dist, &pred), f, hv, top_geom.horizontal)?;
        HopSearch {
            planner: self,
            cands,
            hv,
            f,
            top_w: top_geom.width,
            target,
            before,
            start,
            tries: 0,
            visits: 0,
        }
        .run(st)
    }

    /// The candidates of a hop on layer `f`: each wire the partial net reaches is cut in the
    /// part beyond the place where the net comes to it, to either side. `reach` is the
    /// distance of each node of the graph from the gate and the node it came from. The
    /// candidates come nearest first.
    fn candidates(
        &self,
        st: &State,
        g: &Graph,
        reach: (&[u64], &[u32]),
        f: u16,
        hv: &HopVia,
        top_horizontal: bool,
    ) -> Result<Vec<Cand>, Reason> {
        let (dist, pred) = reach;
        let top_rules = self.tech.drc.layer(usize::from(hv.top));
        let wrong_way_ok = !top_rules.rect_only && !top_rules.wrong_direction_rules;
        let mut cands: Vec<(u64, usize, u8, Cand)> = Vec::new();
        let mut wrong_way = false;
        for (i, n) in g.nodes.iter().enumerate() {
            let (Some(wi), true) = (n.wire, dist[i] != u64::MAX) else {
                continue;
            };
            let w = &st.wires[wi];
            if w.layer != f || !w.movable {
                continue;
            }
            // The hop runs along the wire: against the direction of the layer above when
            // the two layers run alike, which a layer with rules for it does not take.
            if !wrong_way_ok && w.horizontal() != top_horizontal {
                wrong_way = true;
                continue;
            }
            let (lo, hi, _, _) = w.span();
            let need = self.lens(w, hv, f)[0];
            // Where the net comes to the wire: the extent along it of the pads, cuts and pin
            // metal it touches that the partial net reaches, else of the shape it came from.
            let span_of = |q: Rect| -> (Dbu, Dbu) {
                let (p0, p1, w0, w1) = if w.horizontal() {
                    (q.lo.x, q.hi.x, w.rect.lo.x, w.rect.hi.x)
                } else {
                    (q.lo.y, q.hi.y, w.rect.lo.y, w.rect.hi.y)
                };
                (p0.max(w0).clamp(lo, hi), p1.min(w1).clamp(lo, hi))
            };
            let mut contact: Option<(Dbu, Dbu)> = None;
            for &j in &g.adj[i] {
                let m = &g.nodes[j as usize];
                if m.wire.is_none() && dist[j as usize] <= dist[i] {
                    let (x0, x1) = span_of(m.rect);
                    contact = Some(contact.map_or((x0, x1), |(c0, c1)| (c0.min(x0), c1.max(x1))));
                }
            }
            let (c0, c1) = match contact {
                Some(c) => c,
                None if pred[i] != u32::MAX => span_of(g.nodes[pred[i] as usize].rect),
                None => (lo, lo),
            };
            let gr = self.tech.drc.grid.max(1);
            let (c0, c1) = (c0.div_euclid(gr) * gr, (c1 + gr - 1).div_euclid(gr) * gr);
            let (c0, c1) = (c0.min(c1), c0.max(c1));
            if hi - c1 >= need {
                cands.push((
                    dist[i],
                    wi,
                    0,
                    Cand {
                        wire: wi,
                        near_lo: true,
                        bounds: (c1, hi),
                    },
                ));
            }
            if c0 - lo >= need {
                cands.push((
                    dist[i],
                    wi,
                    1,
                    Cand {
                        wire: wi,
                        near_lo: false,
                        bounds: (lo, c0),
                    },
                ));
            }
        }
        if cands.is_empty() {
            return Err(if wrong_way {
                Reason::WrongWay
            } else {
                Reason::NoWire
            });
        }
        cands.sort_by_key(|c| (c.0, c.1, c.2));
        Ok(cands.into_iter().map(|c| c.3).collect())
    }
}

/// The search for the site of one hop among the candidates of a layer.
struct HopSearch<'p, 'a, 'b> {
    planner: &'p Planner<'a, 'b>,
    /// The candidates, nearest the gate first.
    cands: Vec<Cand>,
    hv: &'p HopVia,
    /// The layer of the hop.
    f: u16,
    /// The width of the hop wire on the layer above.
    top_w: Dbu,
    /// The row of the gate to fix.
    target: &'p Row,
    /// The violations before the hop.
    before: BTreeSet<VKey>,
    /// The score of the row of the gate before the hop.
    start: f64,
    /// The sites that held a legal cut and the sites looked at, against the bounds.
    tries: usize,
    visits: usize,
}

impl HopSearch<'_, '_, '_> {
    /// The cut of candidate `ci` at `t` from its near end with the hop length `len`.
    fn cut(&self, st: &State, ci: usize, t: Dbu, len: Dbu) -> Option<Cut> {
        let c = &self.cands[ci];
        self.planner.build_cut(st, c, t, len, self.hv, self.top_w)
    }

    /// The three hop lengths of candidate `ci`.
    fn lens(&self, st: &State, ci: usize) -> [Dbu; 3] {
        let c = &self.cands[ci];
        self.planner.lens(&st.wires[c.wire], self.hv, self.f)
    }

    /// The effect of the cut of candidate `ci` at `t` with the `li`-th hop length.
    fn probe(&self, st: &State, ci: usize, t: Dbu, li: usize) -> Option<Eval> {
        let len = self.lens(st, ci)[li];
        let cut = self.cut(st, ci, t, len)?;
        Some(self.planner.eval(st, &cut, self.target, &self.before))
    }

    /// True when the cut fixes the gate and makes no violation.
    fn good(p: Option<Eval>) -> bool {
        p.is_some_and(|e| e.fixed && !e.introduces)
    }

    /// The farthest position from the near end of candidate `ci` that holds the shortest hop.
    fn tmax_of(&self, st: &State, ci: usize) -> Dbu {
        let c = &self.cands[ci];
        c.bounds.1 - c.bounds.0 - self.lens(st, ci)[0]
    }

    /// The site of candidate `ci` at `t`, each hop length in turn: the first one that
    /// lowers the gate (fixes it when `need_fix`) and breaks no rule is made.
    fn try_site(
        &mut self,
        st: &mut State,
        ci: usize,
        t: Dbu,
        need_fix: bool,
    ) -> Result<bool, Reason> {
        let lens = self.lens(st, ci);
        let mut cuts: Vec<Cut> = Vec::new();
        for (li, &len) in lens.iter().enumerate() {
            let p = self.probe(st, ci, t, li);
            let ok = if need_fix {
                Self::good(p)
            } else {
                p.is_some_and(|e| !e.introduces && e.score < self.start * (1.0 - 1e-9))
            };
            if !ok {
                continue;
            }
            let Some(cut) = self.cut(st, ci, t, len) else {
                continue;
            };
            if !self.planner.blocked(&cut) {
                cuts.push(cut);
            }
        }
        if !cuts.is_empty() {
            self.tries += 1;
            if let Some(i) = self.planner.legal_first(st, &cuts) {
                let cut = cuts.swap_remove(i);
                self.planner.apply(st, cut);
                return Ok(true);
            }
        }
        self.visits += 1;
        if self.tries >= MAX_TRIES || self.visits >= MAX_SITES {
            return Err(Reason::NoLegalPlace);
        }
        Ok(false)
    }

    /// Makes the hop: one cut that fixes the gate when there is one, else the one that
    /// lowers it the most.
    fn run(&mut self, st: &mut State) -> Result<(), Reason> {
        let first = self.probe(st, 0, 0, 0);
        let single = Self::good(first);
        let modes: &[bool] = if self.planner.may_force {
            &[false, true]
        } else {
            &[false]
        };
        let mut res = Err(Reason::NoLegalPlace);
        for &force in modes {
            self.planner.force.set(force);
            self.tries = 0;
            self.visits = 0;
            res = if single {
                self.farthest_fix(st)
            } else {
                self.best_partial(st, first)
            };
            if !matches!(res, Err(Reason::NoLegalPlace)) {
                break;
            }
        }
        self.planner.force.set(false);
        res
    }

    /// The farthest candidate whose nearest cut fixes the gate, then the farthest position
    /// on it, then back towards the gate until a legal site is found.
    fn farthest_fix(&mut self, st: &mut State) -> Result<(), Reason> {
        let step_g = Dbu::from(self.planner.tech.drc.grid.max(1));
        let (mut lo, mut hi) = (0usize, self.cands.len() - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if Self::good(self.probe(st, mid, 0, 0)) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let kmax = lo;
        let (mut a_, mut b_) = (0, self.tmax_of(st, kmax) / step_g);
        while a_ < b_ {
            let mid = (a_ + b_ + 1) / 2;
            if Self::good(self.probe(st, kmax, mid * step_g, 0)) {
                a_ = mid;
            } else {
                b_ = mid - 1;
            }
        }
        for ci in (0..=kmax).rev() {
            let step = self.lens(st, ci)[0];
            let mut t = if ci == kmax {
                a_ * step_g
            } else {
                self.tmax_of(st, ci)
            };
            loop {
                if self.try_site(st, ci, t, true)? {
                    return Ok(());
                }
                if t <= 0 {
                    break;
                }
                t = (t - step).max(0);
            }
        }
        Err(Reason::NoLegalPlace)
    }

    /// No single cut fixes the gate: the cut that lowers it the most among the candidates
    /// nearest the gate. The candidates are taken by their score; on each, the nearest
    /// position first, then further along the wire in steps of the shortest hop length, at
    /// most [`PARTIAL_STEPS`] steps and [`PARTIAL_TRIES`] sites that held a legal cut, so one
    /// candidate takes at most `PARTIAL_STEPS + 1` of the [`MAX_SITES`] and `PARTIAL_TRIES` of
    /// the [`MAX_TRIES`] of the gate and the next candidates are still tried. `first` is the
    /// effect of the first candidate.
    fn best_partial(&mut self, st: &mut State, first: Option<Eval>) -> Result<(), Reason> {
        let mut scored: Vec<(f64, usize)> = Vec::new();
        let mut blocked = first.is_some_and(|e| e.fixed && e.introduces);
        for ci in 0..self.cands.len().min(PARTIAL_CANDIDATES) {
            if let Some(e) = self.probe(st, ci, 0, 0) {
                if e.fixed && e.introduces {
                    blocked = true;
                }
                if !e.introduces && e.score < self.start * (1.0 - 1e-9) {
                    scored.push((e.score, ci));
                }
            }
        }
        scored.sort_by(|x, y| x.0.total_cmp(&y.0).then(x.1.cmp(&y.1)));
        for &(_, ci) in &scored {
            let step = self.lens(st, ci)[0];
            let end = self.tmax_of(st, ci);
            let (tries, mut t) = (self.tries, 0);
            for _ in 0..=PARTIAL_STEPS {
                if self.try_site(st, ci, t, false)? {
                    return Ok(());
                }
                if t >= end || self.tries - tries >= PARTIAL_TRIES {
                    break;
                }
                t = (t + step).min(end);
            }
        }
        Err(if !scored.is_empty() {
            Reason::NoLegalPlace
        } else if blocked {
            Reason::HopViolates
        } else {
            Reason::OverLimit
        })
    }
}
