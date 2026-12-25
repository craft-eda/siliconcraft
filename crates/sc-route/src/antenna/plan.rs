//! The plan of one net: the gates with a violation, bottom layer first, each fixed by a hop
//! (or left with a reason).
//!
//! The method is the tree cutting of Su and Chang [`su07-obstacles`]: a gate whose partial net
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

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};

use sc_core::geom::{Dbu, Point, Rect};
use sc_drc::antenna::net::{NetInput, Row, check_net};
use sc_drc::antenna::union::{pairs_between, pairs_within};
use sc_drc::antenna::{Kind, violations_of};
use sc_drc::shape::{Class, Owner};
use sc_drc::{Engine, Shape, Store};

use super::model::{HopRecord, NetBuf, NewVia, NewWire, Wire, hull, moved, path_rect};
use super::{HopVia, Left, NetResult, Reason, RepairTech, Source, grown};

/// The positions of one hop that are tested against the design rules before the gate is left
/// with [`Reason::NoLegalPlace`]. A constant of the search: more tries cost one local engine
/// each.
pub const MAX_TRIES: usize = 12;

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
    hops: Vec<HopRecord>,
    edits: Vec<Edit>,
    foot: Vec<Rect>,
}

struct Cut {
    wire: usize,
    new_wires: Vec<Wire>,
    hop: Wire,
    vias: [NewVia; 2],
    rec: HopRecord,
}

impl Cut {
    fn added(&self) -> Vec<(u16, Rect)> {
        let mut v: Vec<(u16, Rect)> = self.new_wires.iter().map(|w| (w.layer, w.rect)).collect();
        v.push((self.hop.layer, self.hop.rect));
        for x in &self.vias {
            v.extend(x.shapes.iter().copied());
        }
        v
    }
}

struct Cand {
    wire: usize,
    near_lo: bool,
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
}

/// Plans the repair of net `net`.
pub fn plan_net<S: Source>(src: &S, tech: &RepairTech, store: &Store, net: u32) -> NetPlan {
    let mut buf = NetBuf::default();
    src.load(net as usize, &mut buf);
    let p = Planner {
        tech,
        store,
        net,
        buf,
    };
    p.run()
}

fn centre(r: Rect) -> (i64, i64) {
    (
        (i64::from(r.lo.x) + i64::from(r.hi.x)) / 2,
        (i64::from(r.lo.y) + i64::from(r.hi.y)) / 2,
    )
}

fn gap(r: Rect, p: Point) -> i64 {
    let dx = (i64::from(r.lo.x) - i64::from(p.x)).max(i64::from(p.x) - i64::from(r.hi.x));
    let dy = (i64::from(r.lo.y) - i64::from(p.y)).max(i64::from(p.y) - i64::from(r.hi.y));
    dx.max(0) + dy.max(0)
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
            })
            .collect();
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
                left,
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
        let rects_of = |ids: &[u32]| -> Vec<Rect> { ids.iter().map(|&i| nodes[i as usize].rect).collect() };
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

    /// The lengths of a hop to try on `w`, shortest first: the pads of the two vias and the
    /// spacing of the layer between them, rounded up to the manufacturing grid, then longer.
    fn lens(&self, w: &Wire, hv: &HopVia, f: u16) -> [Dbu; 3] {
        let (e, cross) = Self::pad(hv, f, w.horizontal());
        let s = self
            .tech
            .drc
            .spacing(usize::from(f), i64::from(cross), i64::from(cross), i64::from(cross), true);
        let g = self.tech.drc.grid.max(1);
        let up = |x: i64| -> Dbu { Dbu::try_from((x + i64::from(g) - 1) / i64::from(g) * i64::from(g)).unwrap_or(Dbu::MAX) };
        let base = i64::from(2 * e) + s;
        [up(base), up(base + base / 2), up(2 * base)]
    }

    #[allow(clippy::too_many_arguments, reason = "the position and the hop that make a cut")]
    fn build_cut(
        &self,
        st: &State,
        wi: usize,
        near_lo: bool,
        t: Dbu,
        len: Dbu,
        hv: &HopVia,
        top_w: Dbu,
    ) -> Option<Cut> {
        let w = &st.wires[wi];
        let (lo, hi, elo, ehi) = w.span();
        let (e, _) = Self::pad(hv, w.layer, w.horizontal());
        let (mut u0, mut u1) = if near_lo {
            (lo + t, lo + t + len)
        } else {
            (hi - t - len, hi - t)
        };
        if u0 - lo < e {
            u0 = lo;
            u1 = u1.max(lo + len);
        }
        if hi - u1 < e {
            u1 = hi;
            u0 = u0.min(hi - len);
        }
        if u0 < lo || u1 > hi || u1 - u0 < len {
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
            })
        };
        if u0 > lo {
            new_wires.push(mk(w.layer, w.at(lo), w.at(u0), w.width, (elo, half))?);
        }
        if hi > u1 {
            new_wires.push(mk(w.layer, w.at(u1), w.at(hi), w.width, (half, ehi))?);
        }
        let hop = mk(hv.top, w.at(u0), w.at(u1), top_w, (top_w / 2, top_w / 2))?;
        let via = |at: Point| NewVia {
            lib: hv.lib,
            at,
            shapes: hv.shapes.iter().map(|&(l, r)| (l, moved(r, at))).collect(),
        };
        let vias = [via(w.at(u0)), via(w.at(u1))];
        Some(Cut {
            wire: wi,
            new_wires,
            hop,
            vias,
            rec: HopRecord {
                layer: w.layer,
                top: hv.top,
                at: [w.at(u0), w.at(u1)],
            },
        })
    }

    /// Whether the cut fixes the row `target` and whether it puts a violation that `before` has
    /// not.
    fn eval(&self, st: &State, cut: &Cut, target: &Row, before: &BTreeSet<VKey>) -> (bool, bool) {
        let rows = self.rows(st, Some(cut));
        let fixed = rows
            .iter()
            .filter(|r| key(r) == key(target))
            .all(|r| !r.violated());
        let after = self.violation_keys(&rows);
        (fixed, after.iter().any(|k| !before.contains(k)))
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

    /// True when the cut adds no design rule violation to the store with the earlier cuts of
    /// the plan made.
    fn legal(&self, st: &State, cut: &Cut) -> bool {
        let mh = self.tech.drc.max_halo();
        let old = st.wires[cut.wire].rect;
        let added = cut.added();
        let Some(bbox) = hull(added.iter().map(|x| x.1).chain([old])) else {
            return false;
        };
        let region = grown(bbox, mh.saturating_add(1));
        let halo = Dbu::try_from(self.store.halo()).unwrap_or(Dbu::MAX);
        let mut q = grown(region, halo);
        for attempt in 0..3 {
            let Ok(mut eng) = self.store.local_engine(q) else {
                return false;
            };
            for e in &st.edits {
                if super::meets(e.bbox, q) {
                    let ids = self.ids(&eng, &e.remove);
                    let add: Vec<Shape> = e.add.iter().map(|&(l, r)| self.shape(l, r)).collect();
                    eng.edit(&ids, &add);
                }
            }
            // A violation is counted by layer, rule and owners, not by its rectangle: a cut
            // changes the rectangle of a violation that was there before.
            let keyed = |v: Vec<sc_drc::Violation>| -> BTreeMap<_, u32> {
                let mut m = BTreeMap::new();
                for v in v {
                    *m.entry((v.layer, v.rule, v.owners)).or_insert(0) += 1;
                }
                m
            };
            let before = keyed(eng.check_local(region));
            let ids = self.ids(&eng, &[(st.wires[cut.wire].layer, old)]);
            let add: Vec<Shape> = added.iter().map(|&(l, r)| self.shape(l, r)).collect();
            eng.edit(&ids, &add);
            let after = keyed(eng.check_local(region));
            if eng.escaped().is_empty() || attempt == 2 {
                return after.iter().all(|(k, n)| before.get(k).is_some_and(|b| b >= n));
            }
            q = grown(q, halo);
        }
        false
    }

    fn apply(&self, st: &mut State, cut: Cut) {
        let old = st.wires[cut.wire];
        let added = cut.added();
        let bbox = hull(added.iter().map(|x| x.1).chain([old.rect])).unwrap_or(old.rect);
        st.edits.push(Edit {
            bbox,
            remove: vec![(old.layer, old.rect)],
            add: added,
        });
        st.foot.push(bbox);
        st.wires[cut.wire].alive = false;
        st.wires.extend(cut.new_wires);
        st.wires.push(cut.hop);
        let [a, b] = cut.vias;
        st.new_vias.push(a);
        st.new_vias.push(b);
        st.hops.push(cut.rec);
    }

    /// One hop on layer `f` that fixes `target`.
    #[allow(clippy::too_many_lines, reason = "the three steps of the search in order")]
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
        let mut cands: Vec<(u64, usize, Cand)> = Vec::new();
        for (i, n) in g.nodes.iter().enumerate() {
            let (Some(wi), true) = (n.wire, dist[i] != u64::MAX) else {
                continue;
            };
            let w = &st.wires[wi];
            if w.layer != f || !w.movable {
                continue;
            }
            let (lo, hi, _, _) = w.span();
            if hi - lo < self.lens(w, hv, f)[0] {
                continue;
            }
            let near_lo = if pred[i] == u32::MAX {
                true
            } else {
                let p = g.nodes[pred[i] as usize].rect;
                gap(p, w.at(lo)) <= gap(p, w.at(hi))
            };
            cands.push((dist[i], wi, Cand { wire: wi, near_lo }));
        }
        if cands.is_empty() {
            return Err(Reason::NoWire);
        }
        cands.sort_by_key(|c| (c.0, c.1));
        let cands: Vec<Cand> = cands.into_iter().map(|c| c.2).collect();
        let step_g = Dbu::from(self.tech.drc.grid.max(1));
        let probe = |ci: usize, t: Dbu, li: usize| -> Option<(bool, bool)> {
            let c = &cands[ci];
            let len = self.lens(&st.wires[c.wire], hv, f)[li];
            let cut = self.build_cut(st, c.wire, c.near_lo, t, len, hv, top_geom.width)?;
            Some(self.eval(st, &cut, target, &before))
        };
        let good = |p: Option<(bool, bool)>| p.is_some_and(|(fixed, new)| fixed && !new);
        let first = probe(0, 0, 0);
        if !good(first) {
            return Err(match first {
                Some((true, _)) => Reason::HopViolates,
                Some(_) => Reason::OverLimit,
                None => Reason::NoWire,
            });
        }
        let (mut lo, mut hi) = (0usize, cands.len() - 1);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if good(probe(mid, 0, 0)) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        let kmax = lo;
        let tmax_of = |ci: usize| -> Dbu {
            let w = &st.wires[cands[ci].wire];
            let (l, h, _, _) = w.span();
            h - l - self.lens(w, hv, f)[0]
        };
        let (mut a_, mut b_) = (0, tmax_of(kmax) / step_g);
        while a_ < b_ {
            let mid = (a_ + b_ + 1) / 2;
            if good(probe(kmax, mid * step_g, 0)) {
                a_ = mid;
            } else {
                b_ = mid - 1;
            }
        }
        let mut tries = 0;
        for ci in (0..=kmax).rev() {
            let c = &cands[ci];
            let w = &st.wires[c.wire];
            let lens = self.lens(w, hv, f);
            let mut t = if ci == kmax { a_ * step_g } else { tmax_of(ci) };
            loop {
                for (li, &len) in lens.iter().enumerate() {
                    if !good(probe(ci, t, li)) {
                        continue;
                    }
                    let Some(cut) = self.build_cut(st, c.wire, c.near_lo, t, len, hv, top_geom.width)
                    else {
                        continue;
                    };
                    tries += 1;
                    if self.legal(st, &cut) {
                        self.apply(st, cut);
                        return Ok(());
                    }
                    if tries >= MAX_TRIES {
                        return Err(Reason::NoLegalPlace);
                    }
                }
                if t <= 0 {
                    break;
                }
                t = (t - lens[0]).max(0);
            }
        }
        Err(Reason::NoLegalPlace)
    }
}
