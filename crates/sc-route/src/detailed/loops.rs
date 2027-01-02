//! The loops of a routed net: metal that only closes a cycle between the pins.
//!
//! The reference router checks the connectivity of each net it modified after every iteration
//! (`FlexDRConnectivityChecker::check`, `FlexDR_conn.cpp` of `openroad-drt-dr`): it merges the
//! segments that overlap, splits them at the nodes (ends of wires, origins of vias, pins), builds
//! a graph of those objects with the pins, joins the pins one by one by the shortest path of
//! objects from the tree so far (a pin already in the tree costs 5 to leave: a feedthrough is
//! penalised) and removes every object that no path used. Its search reads the graph of one net
//! only, so the nets of an iteration run in parallel.
//!
//! The same is done here on one net at a time, on its canonical form (`canonical`: the wires
//! merged where they overlap and cut at every junction, the end of a wire on another wire and
//! the crossing of two wires included, the access vias of the pins added).
//! Three departures, all to take away loops and nothing else:
//!
//! - Only an object that lies on a cycle is removed. The reference also removes a branch that
//!   ends in no pin; here such a branch stays (the router puts one at the end of a wire for the
//!   minimum area), unless the loop removal cut it off from the pins.
//! - The reference shrinks a wire to the nodes that are used. A wire here is already cut between
//!   its nodes, so the pieces that stay are exact and none is shrunk.
//! - The reference knows no held metal. Here the search steps over the objects of a held hop at
//!   no cost, so a ring through a hop keeps the hop and loses the piece that bypasses it.
//!   When that cut would leave a held via bare, the loop is cut one object at a time
//!   (`ring_cut`): the first object whose removal keeps the pins joined and the hops anchored.
//!   A hop that lies on a loop and that no path between the pins uses is released as a whole,
//!   with the metal that hung on it alone (`release_dead`, called when the ECO settles its
//!   holds); a via of it that other metal needs stays.
//!
//! A net whose pins the graph does not join in one part, or that the shapes do not join, is left
//! as it is (`Look::Skipped`); so is a net whose removal would open it by the shapes and a net
//! with a loop of which no object may go. A pin on
//! the metal of its layer is a node of the wire that touches it: the wire is cut at the point of
//! its centre line nearest to the pin (`Snap`, `canonical`).

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::held::HeldNet;
use super::{
    DetailedInput, Kit, RoutedNet, RoutedVia, RoutedWire, Terminal, connected, split_at_junctions,
};
use craft_core::dsu::Dsu;
use craft_core::geom::Point;

/// What a look at the metal of one net found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// No loop.
    Clean,
    /// Loops the check cannot judge or take out: the pins are not in one part of the graph, the
    /// removal would open the net by its shapes, or no object of the loop may go.
    Skipped,
    /// The metal without its loops.
    Cut(Cut),
}

/// The metal of a net without its loops, in canonical form (the access vias of the pins
/// included).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Cut {
    pub route: RoutedNet,
    /// The independent cycles before and after.
    pub cycles: (u32, u32),
}

/// A (layer, point) where objects meet.
type Key = (u8, i32, i32);

/// The route as the check reads it: the wires merged where they overlap along their line and cut
/// at every junction, the vias with the access vias of `terminals`, sorted, no equal ones.
pub(super) fn canonical(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
) -> RoutedNet {
    let mut r = RoutedNet {
        wires: merged(&r.wires),
        vias: r.vias.clone(),
    };
    for t in terminals {
        if let Some(v) = t.via {
            r.vias.push(RoutedVia { via: v, at: t.at });
        }
    }
    r.vias.sort_unstable();
    r.vias.dedup();
    // A pin on the metal of its layer joins the wire it touches: the wire is cut at the point of
    // the wire that is nearest to the pin.
    let snap = Snap::new(&r.wires);
    let pins: Vec<(u8, Point)> = terminals
        .iter()
        .filter(|t| t.via.is_none())
        .map(|t| (t.layer, snap.point(kit, t)))
        .collect();
    split_at_junctions(kit, input, &mut r, &pins);
    r
}

/// The wires of a route by layer and line, to find the wire a pin touches.
struct Snap {
    /// (layer, y, low x, high x) of the wires along x, sorted.
    hor: Vec<(u8, i32, i32, i32)>,
    /// (layer, x, low y, high y) of the wires along y, sorted.
    ver: Vec<(u8, i32, i32, i32)>,
}

impl Snap {
    fn new(wires: &[RoutedWire]) -> Snap {
        let mut hor = Vec::new();
        let mut ver = Vec::new();
        for w in wires {
            if w.a.y == w.b.y {
                hor.push((w.layer, w.a.y, w.a.x.min(w.b.x), w.a.x.max(w.b.x)));
            } else if w.a.x == w.b.x {
                ver.push((w.layer, w.a.x, w.a.y.min(w.b.y), w.a.y.max(w.b.y)));
            }
        }
        hor.sort_unstable();
        ver.sort_unstable();
        Snap { hor, ver }
    }

    /// The point of the metal where pin `t` meets it: the pin itself when it is on a centre
    /// line, else the nearest point of the wire that its metal (half a width around the wire)
    /// holds; the pin when no wire touches it. Ties go to the first wire in sorted order.
    fn point(&self, kit: &Kit<'_>, t: &Terminal) -> Point {
        let Some(info) = kit.layers.get(usize::from(t.layer)) else {
            return t.at;
        };
        let hw = info.width / 2;
        let mut best: Option<(i32, Point)> = None;
        let mut consider = |dist: i32, p: Point| {
            if best.is_none_or(|b| dist < b.0) {
                best = Some((dist, p));
            }
        };
        let from = self
            .hor
            .partition_point(|e| (e.0, e.1) < (t.layer, t.at.y - hw));
        for e in self.hor[from..]
            .iter()
            .take_while(|e| e.0 == t.layer && e.1 <= t.at.y + hw)
        {
            if e.2 - hw <= t.at.x && t.at.x <= e.3 + hw {
                let x = t.at.x.clamp(e.2, e.3);
                consider(
                    (t.at.x - x).abs() + (t.at.y - e.1).abs(),
                    Point { x, y: e.1 },
                );
            }
        }
        let from = self
            .ver
            .partition_point(|e| (e.0, e.1) < (t.layer, t.at.x - hw));
        for e in self.ver[from..]
            .iter()
            .take_while(|e| e.0 == t.layer && e.1 <= t.at.x + hw)
        {
            if e.2 - hw <= t.at.y && t.at.y <= e.3 + hw {
                let y = t.at.y.clamp(e.2, e.3);
                consider(
                    (t.at.y - y).abs() + (t.at.x - e.1).abs(),
                    Point { x: e.1, y },
                );
            }
        }
        best.map_or(t.at, |b| b.1)
    }
}

/// The wires with the ones that lie on one line and overlap (more than touch) made one.
fn merged(wires: &[RoutedWire]) -> Vec<RoutedWire> {
    // (layer, along y, line, low, high); a wire that is on no axis stays as it is.
    let mut lines: Vec<(u8, bool, i32, i32, i32)> = Vec::with_capacity(wires.len());
    let mut out: Vec<RoutedWire> = Vec::new();
    for w in wires {
        if w.a.x == w.b.x {
            lines.push((w.layer, true, w.a.x, w.a.y.min(w.b.y), w.a.y.max(w.b.y)));
        } else if w.a.y == w.b.y {
            lines.push((w.layer, false, w.a.y, w.a.x.min(w.b.x), w.a.x.max(w.b.x)));
        } else {
            out.push(*w);
        }
    }
    lines.sort_unstable();
    let mut i = 0;
    while i < lines.len() {
        let (l, vert, line, lo, mut hi) = lines[i];
        i += 1;
        while i < lines.len()
            && (lines[i].0, lines[i].1, lines[i].2) == (l, vert, line)
            && lines[i].3 < hi
        {
            hi = hi.max(lines[i].4);
            i += 1;
        }
        let (a, b) = if vert {
            (Point { x: line, y: lo }, Point { x: line, y: hi })
        } else {
            (Point { x: lo, y: line }, Point { x: hi, y: line })
        };
        out.push(RoutedWire { layer: l, a, b });
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// The graph of a canonical route: the objects (wires first, then vias), the keys of each and
/// the key of each terminal.
struct Graph {
    n_wires: usize,
    /// The keys of each object, one or two ids (`u32::MAX` when absent).
    ends: Vec<[u32; 2]>,
    n_keys: usize,
    /// The key of each terminal, `None` when no object has its point.
    pins: Vec<Option<u32>>,
}

impl Graph {
    fn new(kit: &Kit<'_>, input: &DetailedInput, terminals: &[Terminal], r: &RoutedNet) -> Graph {
        let mut keyed: Vec<(Key, u32)> = Vec::new();
        let mut n = 0u32;
        for w in &r.wires {
            keyed.push(((w.layer, w.a.x, w.a.y), n));
            if w.a != w.b {
                keyed.push(((w.layer, w.b.x, w.b.y), n));
            }
            n += 1;
        }
        let n_wires = r.wires.len();
        for v in &r.vias {
            let via = &input.vias[v.via as usize];
            for (l, info) in kit.layers.iter().enumerate() {
                if info.lib == via.bottom || info.lib == via.top {
                    keyed.push(((l as u8, v.at.x, v.at.y), n));
                }
            }
            n += 1;
        }
        let mut keys: Vec<Key> = keyed.iter().map(|k| k.0).collect();
        keys.sort_unstable();
        keys.dedup();
        let id = |k: Key| keys.binary_search(&k).ok().map(|i| i as u32);
        let mut ends = vec![[u32::MAX; 2]; n as usize];
        for &(k, o) in &keyed {
            let e = &mut ends[o as usize];
            let kid = id(k).unwrap_or(u32::MAX);
            if e[0] == u32::MAX {
                e[0] = kid;
            } else {
                e[1] = kid;
            }
        }
        let snap = Snap::new(&r.wires);
        let pins = terminals
            .iter()
            .map(|t| {
                let at = if t.via.is_none() {
                    snap.point(kit, t)
                } else {
                    t.at
                };
                id((t.layer, at.x, at.y))
            })
            .collect();
        Graph {
            n_wires,
            ends,
            n_keys: keys.len(),
            pins,
        }
    }

    /// True when the pins are in one part of the graph of the objects `skip` does not select.
    fn pins_joined(&self, skip: &dyn Fn(usize) -> bool) -> bool {
        let mut uf = Dsu::new(self.n_keys);
        for o in 0..self.ends.len() {
            if skip(o) {
                continue;
            }
            if let Some((a, b)) = self.edge(o) {
                uf.union(a, b);
            }
        }
        let first = self.pins.first().copied().flatten();
        first.is_some()
            && self.pins.iter().all(|p| match (p, first) {
                (Some(p), Some(f)) => uf.find(*p) == uf.find(f),
                _ => false,
            })
    }

    /// The edges: the objects with two different keys.
    fn edge(&self, o: usize) -> Option<(u32, u32)> {
        let [a, b] = self.ends[o];
        (a != u32::MAX && b != u32::MAX && a != b).then_some((a, b))
    }

    /// The independent cycles of the objects `keep` selects: the edges that join two keys that
    /// are joined already.
    fn cycles(&self, keep: &dyn Fn(usize) -> bool) -> u32 {
        let mut uf = Dsu::new(self.n_keys);
        let mut n = 0;
        for o in 0..self.ends.len() {
            if !keep(o) {
                continue;
            }
            if let Some((a, b)) = self.edge(o)
                && !uf.union(a, b)
            {
                n += 1;
            }
        }
        n
    }

    /// The objects reached from the pins over the objects `keep` selects (a key joins the
    /// objects that have it).
    fn reached(&self, keep: &dyn Fn(usize) -> bool) -> Vec<bool> {
        let mut at_key: Vec<Vec<u32>> = vec![Vec::new(); self.n_keys];
        for o in 0..self.ends.len() {
            if keep(o) {
                for &k in &self.ends[o] {
                    if k != u32::MAX {
                        at_key[k as usize].push(o as u32);
                    }
                }
            }
        }
        let mut seen_key = vec![false; self.n_keys];
        let mut seen = vec![false; self.ends.len()];
        let mut stack: Vec<u32> = Vec::new();
        for k in self.pins.iter().flatten() {
            if !seen_key[*k as usize] {
                seen_key[*k as usize] = true;
                stack.push(*k);
            }
        }
        while let Some(k) = stack.pop() {
            for &o in &at_key[k as usize] {
                if !seen[o as usize] {
                    seen[o as usize] = true;
                    for &k2 in &self.ends[o as usize] {
                        if k2 != u32::MAX && !seen_key[k2 as usize] {
                            seen_key[k2 as usize] = true;
                            stack.push(k2);
                        }
                    }
                }
            }
        }
        seen
    }

    /// The objects that are no bridge: the edges that lie on a cycle (lowlink, with the edge id,
    /// so equal edges between two keys are both on a cycle).
    fn on_cycle(&self) -> Vec<bool> {
        let mut adj: Vec<Vec<(u32, u32)>> = vec![Vec::new(); self.n_keys];
        for o in 0..self.ends.len() {
            if let Some((a, b)) = self.edge(o) {
                adj[a as usize].push((b, o as u32));
                adj[b as usize].push((a, o as u32));
            }
        }
        let mut disc = vec![u32::MAX; self.n_keys];
        let mut low = vec![0u32; self.n_keys];
        let mut bridge = vec![false; self.ends.len()];
        let mut time = 0u32;
        // (key, edge it was entered by, next neighbour to look at)
        let mut stack: Vec<(u32, u32, usize)> = Vec::new();
        for root in 0..self.n_keys {
            if disc[root] != u32::MAX {
                continue;
            }
            disc[root] = time;
            low[root] = time;
            time += 1;
            stack.push((root as u32, u32::MAX, 0));
            while let Some(top) = stack.last_mut() {
                let (k, via, at) = *top;
                if at < adj[k as usize].len() {
                    top.2 += 1;
                    let (to, e) = adj[k as usize][at];
                    if e == via {
                        continue;
                    }
                    if disc[to as usize] == u32::MAX {
                        disc[to as usize] = time;
                        low[to as usize] = time;
                        time += 1;
                        stack.push((to, e, 0));
                    } else {
                        low[k as usize] = low[k as usize].min(disc[to as usize]);
                    }
                } else {
                    stack.pop();
                    if let Some(parent) = stack.last() {
                        let p = parent.0 as usize;
                        low[p] = low[p].min(low[k as usize]);
                        if low[k as usize] > disc[p] {
                            bridge[via as usize] = true;
                        }
                    }
                }
            }
        }
        (0..self.ends.len())
            .map(|o| self.edge(o).is_some() && !bridge[o])
            .collect()
    }

    /// The objects the pins are joined by, as the reference searches them: a shortest path of
    /// objects (one step per object, objects that share a key are neighbours) from the tree so
    /// far to the next pin, the pins in order. `None` when a pin is not reached.
    fn visited(&self, free: &[bool]) -> Option<Vec<bool>> {
        let n_obj = self.ends.len();
        let pins: Vec<u32> = self.pins.iter().map(|p| p.unwrap_or(u32::MAX)).collect();
        let n_all = n_obj + pins.len();
        // Neighbours: the objects at one key, and the pins at it.
        let mut at_key: Vec<Vec<u32>> = vec![Vec::new(); self.n_keys];
        for o in 0..n_obj {
            for &k in &self.ends[o] {
                if k != u32::MAX {
                    at_key[k as usize].push(o as u32);
                }
            }
        }
        for (p, &k) in pins.iter().enumerate() {
            if k != u32::MAX {
                at_key[k as usize].push((n_obj + p) as u32);
            }
        }
        let mut adj: Vec<Vec<u32>> = vec![Vec::new(); n_all];
        for objs in &at_key {
            for (i, &a) in objs.iter().enumerate() {
                for &b in &objs[i + 1..] {
                    adj[a as usize].push(b);
                    adj[b as usize].push(a);
                }
            }
        }
        let mut on_path = vec![false; n_all];
        let mut path: Vec<u32> = Vec::new();
        let mut visited = vec![false; n_all];
        let mut prev = vec![-1i64; n_all];
        for find in n_obj..n_all - 1 {
            let mut pq: BinaryHeap<Reverse<(u32, u32, i64)>> = BinaryHeap::new();
            if find == n_obj {
                pq.push(Reverse((0, n_obj as u32, -1)));
            } else {
                for &i in &path {
                    let cost = if i as usize >= n_obj { 5 } else { 0 };
                    pq.push(Reverse((cost, i, prev[i as usize])));
                }
            }
            let mut last: Option<u32> = None;
            while let Some(Reverse((cost, node, from))) = pq.pop() {
                let n = node as usize;
                if !on_path[n] && visited[n] {
                    continue;
                }
                if n > n_obj && !visited[n] {
                    visited[n] = true;
                    prev[n] = from;
                    last = Some(node);
                    break;
                }
                visited[n] = true;
                prev[n] = from;
                for &m in &adj[n] {
                    if !visited[m as usize] {
                        let step = u32::from(!free.get(m as usize).copied().unwrap_or(false));
                        pq.push(Reverse((cost + step, m, i64::from(node))));
                    }
                }
            }
            let mut at = last?;
            loop {
                if on_path[at as usize] {
                    break;
                }
                on_path[at as usize] = true;
                path.push(at);
                // The start of the search has no node before it (-1).
                let Ok(before) = u32::try_from(prev[at as usize]) else {
                    break;
                };
                at = before;
            }
            visited.clone_from(&on_path);
        }
        // The pin itself is a single pin when there is one search less than pins; a net with
        // one pin has no search and no path.
        (pins.len() >= 2).then(|| on_path[..n_obj].to_vec())
    }
}

/// The independent cycles of the routed net `r` (its canonical form): the wires and vias that
/// join two points are the edges of the graph, and a cycle is an edge that joins two points
/// that are joined already. Zero for a net without a loop.
#[must_use]
pub(super) fn cycles(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
) -> u32 {
    let c = canonical(kit, input, terminals, r);
    Graph::new(kit, input, terminals, &c).cycles(&|_| true)
}

/// A net as the check reads it: its canonical metal, the graph of it, and the metal held.
struct View<'a> {
    c: RoutedNet,
    g: Graph,
    terminals: &'a [Terminal],
    held: Option<&'a HeldNet>,
}

impl<'a> View<'a> {
    fn new(
        kit: &Kit<'_>,
        input: &DetailedInput,
        terminals: &'a [Terminal],
        r: &RoutedNet,
        held: Option<&'a HeldNet>,
    ) -> View<'a> {
        let c = canonical(kit, input, terminals, r);
        let g = Graph::new(kit, input, terminals, &c);
        View {
            c,
            g,
            terminals,
            held,
        }
    }

    /// True when object `o` is held metal.
    fn is_held(&self, o: usize) -> bool {
        self.held.is_some_and(|h| {
            if o < self.g.n_wires {
                h.wire(&self.c.wires[o])
            } else {
                h.via(&self.c.vias[o - self.g.n_wires])
            }
        })
    }

    /// True when object `o` is the access via of a pin.
    fn is_access(&self, o: usize) -> bool {
        o >= self.g.n_wires && {
            let v = &self.c.vias[o - self.g.n_wires];
            self.terminals
                .iter()
                .any(|t| t.via == Some(v.via) && t.at == v.at)
        }
    }

    /// The metal of the objects `keep` selects.
    fn route_of(&self, keep: &dyn Fn(usize) -> bool) -> RoutedNet {
        let n_wires = self.g.n_wires;
        RoutedNet {
            wires: (0..n_wires)
                .filter(|&o| keep(o))
                .map(|o| self.c.wires[o])
                .collect(),
            vias: (n_wires..self.g.ends.len())
                .filter(|&o| keep(o))
                .map(|o| self.c.vias[o - n_wires])
                .collect(),
        }
    }
}

/// The loops of `r`, the route of one net as the repair holds it, and the metal without them.
pub(super) fn look(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
    held: Option<&HeldNet>,
) -> Look {
    let v = View::new(kit, input, terminals, r, held);
    let g = &v.g;
    let before = g.cycles(&|_| true);
    if before == 0 {
        return Look::Clean;
    }
    // The graph must join the pins in one part, and the shapes too.
    if !g.pins_joined(&|_| false) || terminals.len() < 2 || !connected(kit, input, terminals, &v.c)
    {
        return Look::Skipped;
    }
    // Held metal stays: it is never cut, and a cut that would leave a piece of it with no way
    // to the pins (a stub, whose lone pad breaks the minimum area) is not made. The search
    // prefers it: a ring through a held hop keeps the hop and loses the piece that bypasses it.
    let n = g.ends.len();
    let free: Vec<bool> = (0..n).map(|o| v.is_held(o)).collect();
    let Some(visited) = g.visited(&free) else {
        return Look::Skipped;
    };
    let on_cycle = g.on_cycle();
    let gone: Vec<bool> = (0..n)
        .map(|o| !visited[o] && on_cycle[o] && !v.is_access(o) && !free[o])
        .collect();
    // A loop with nothing to take out (every object of it is on a path or held) stays: it is
    // counted, never reported as clean.
    if !gone.iter().any(|&x| x) {
        return Look::Skipped;
    }
    // A branch the loop was its way to the pins is cut off with it.
    let all = g.reached(&|_| true);
    let after = g.reached(&|o| !gone[o]);
    if let Some(h) = held
        && (0..n).any(|o| free[o] && all[o] && !after[o])
    {
        return ring_cut(kit, input, &v, h).map_or(Look::Skipped, Look::Cut);
    }
    let drop = |o: usize| gone[o] || (all[o] && !after[o]);
    let route = v.route_of(&|o| !drop(o));
    if !connected(kit, input, terminals, &route) {
        return Look::Skipped;
    }
    // A cut that takes the metal under an end of a held hop leaves the hop a stub.
    if let Some(h) = held
        && h.anchored(input, kit, terminals, &v.c)
        && !h.anchored(input, kit, terminals, &route)
    {
        return ring_cut(kit, input, &v, h).map_or(Look::Skipped, Look::Cut);
    }
    let cycles_after = g.cycles(&|o| !drop(o));
    Look::Cut(Cut {
        route,
        cycles: (before, cycles_after),
    })
}

/// The loops of a net with held metal that the search cannot take out without leaving the metal
/// under a held via bare (the shortest path used the object that the loop cannot do without, and
/// the rest of the loop is what holds the via up): one object at a time, in object order, the
/// first whose removal keeps the pins joined by the graph and by the shapes, takes no held metal,
/// leaves no held hop a stub and lowers the cycles. `None` when no object does.
#[allow(
    clippy::many_single_char_names,
    reason = "the view, its graph and its objects"
)]
fn ring_cut(kit: &Kit<'_>, input: &DetailedInput, v: &View<'_>, held: &HeldNet) -> Option<Cut> {
    let g = &v.g;
    let n = g.ends.len();
    let on_cycle = g.on_cycle();
    let all = g.reached(&|_| true);
    let before = g.cycles(&|_| true);
    let mut gone = vec![false; n];
    let mut cycles = before;
    while cycles > 0 {
        let step = (0..n)
            .filter(|&o| on_cycle[o] && !gone[o] && !v.is_held(o) && !v.is_access(o))
            .find_map(|o| {
                let mut trial = gone.clone();
                trial[o] = true;
                let after = g.reached(&|x| !trial[x]);
                let drop = |x: usize| trial[x] || (all[x] && !after[x]);
                let left = g.cycles(&|x| !drop(x));
                let route = v.route_of(&|x| !drop(x));
                let ok = left < cycles
                    && !(0..n).any(|x| v.is_held(x) && all[x] && !after[x])
                    && g.pins_joined(&drop)
                    && connected(kit, input, v.terminals, &route)
                    && held.anchored(input, kit, v.terminals, &route);
                ok.then_some((trial, left))
            });
        let (trial, left) = step?;
        gone = trial;
        cycles = left;
    }
    let after = g.reached(&|x| !gone[x]);
    let route = v.route_of(&|x| !(gone[x] || (all[x] && !after[x])));
    Some(Cut {
        route,
        cycles: (before, cycles),
    })
}

/// A net after the release of its dead hops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Released {
    /// The metal without the dead hops, the metal that hung on them alone and the loops that
    /// were left (canonical form).
    pub route: RoutedNet,
    /// The metal of the hops released.
    pub hops: RoutedNet,
    /// The held metal that is left.
    pub held: HeldNet,
}

/// The dead hops of a net: per object whether it goes (the wires of a dead hop and the vias of it
/// that no other metal of the net needs) and whether it belongs to a dead hop. A hop is the held
/// objects that meet at a point. It is dead when it lies on a loop and the pins are joined
/// without its wires, in the graph; a hop with an access via is never dead. `None` when no hop
/// is dead.
fn dead_hops(v: &View<'_>) -> Option<(Vec<bool>, Vec<bool>)> {
    let g = &v.g;
    let n = g.ends.len();
    let on_cycle = g.on_cycle();
    let mut hop = Dsu::new(n);
    let mut first_at: Vec<u32> = vec![u32::MAX; g.n_keys];
    for o in (0..n).filter(|&o| v.is_held(o)) {
        for &k in g.ends[o].iter().filter(|&&k| k != u32::MAX) {
            match first_at[k as usize] {
                u32::MAX => first_at[k as usize] = o as u32,
                f => {
                    hop.union(f, o as u32);
                }
            }
        }
    }
    let mut roots: Vec<u32> = (0..n)
        .filter(|&o| v.is_held(o))
        .map(|o| hop.find(o as u32))
        .collect();
    roots.sort_unstable();
    roots.dedup();
    let mut gone = vec![false; n];
    let mut released = vec![false; n];
    for root in roots {
        let members: Vec<usize> = (0..n)
            .filter(|&o| v.is_held(o) && hop.find(o as u32) == root)
            .collect();
        let wires: Vec<usize> = members.iter().copied().filter(|&o| o < g.n_wires).collect();
        if members.iter().any(|&o| v.is_access(o)) || !wires.iter().any(|&o| on_cycle[o]) {
            continue;
        }
        // Dead: the pins are joined without the wires of the hop and without the hops released
        // before.
        if !g.pins_joined(&|o| gone[o] || wires.contains(&o)) {
            continue;
        }
        for &o in &wires {
            gone[o] = true;
        }
        // The vias of the hop go too, but a via that other metal of the net needs stays.
        for &o in members.iter().filter(|&&o| o >= g.n_wires) {
            if g.pins_joined(&|x| gone[x] || x == o) {
                gone[o] = true;
            }
        }
        for &o in &members {
            released[o] = true;
        }
    }
    gone.iter().any(|&x| x).then_some((gone, released))
}

/// Takes out of `gone` what hung on the dead hops alone: the metal no pin reaches any more, then
/// the branches of the loop that end in no pin.
#[allow(
    clippy::many_single_char_names,
    reason = "the view, its graph and its objects"
)]
fn strip_leftovers(v: &View<'_>, gone: &mut [bool]) {
    let g = &v.g;
    let n = g.ends.len();
    let on_cycle = g.on_cycle();
    let all = g.reached(&|_| true);
    let after = g.reached(&|o| !gone[o]);
    for o in 0..n {
        gone[o] |= all[o] && !after[o];
    }
    let mut degree = vec![0u32; g.n_keys];
    for o in (0..n).filter(|&o| !gone[o]) {
        for &k in g.ends[o].iter().filter(|&&k| k != u32::MAX) {
            degree[k as usize] += 1;
        }
    }
    let mut is_pin = vec![false; g.n_keys];
    for &k in g.pins.iter().flatten() {
        is_pin[k as usize] = true;
    }
    loop {
        let mut changed = false;
        for o in 0..n {
            if gone[o] || !on_cycle[o] || v.is_held(o) || v.is_access(o) {
                continue;
            }
            let Some((a, b)) = g.edge(o) else { continue };
            let dead_end = |k: u32| degree[k as usize] == 1 && !is_pin[k as usize];
            if dead_end(a) || dead_end(b) {
                gone[o] = true;
                degree[a as usize] -= 1;
                degree[b as usize] -= 1;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// The point of the metal of `route` nearest to `t` (planar distance, then a wire on the layer of
/// `t`, then the first wire), as a pin on the metal; `None` when `route` has no wire.
fn nearest_on_metal(route: &RoutedNet, t: &Terminal) -> Option<Terminal> {
    route
        .wires
        .iter()
        .enumerate()
        .map(|(i, w)| {
            let p = Point {
                x: t.at.x.clamp(w.a.x.min(w.b.x), w.a.x.max(w.b.x)),
                y: t.at.y.clamp(w.a.y.min(w.b.y), w.a.y.max(w.b.y)),
            };
            let d = i64::from((t.at.x - p.x).abs()) + i64::from((t.at.y - p.y).abs());
            (
                (d, w.layer != t.layer, i),
                Terminal {
                    at: p,
                    layer: w.layer,
                    via: None,
                },
            )
        })
        .min_by_key(|e| e.0)
        .map(|e| e.1)
}

/// `route` without the metal that lies on no path between two of the pins: the branches that end
/// in no pin, taken from their free end back to the node where they leave the metal that is
/// needed (`canonical` form: wires are cut at junctions, ends and pins, so the end of a wire
/// that goes on beyond its last node is a leaf of its own). Held metal and the access vias of
/// the pins never go. The point of the metal nearest to each pin of `reach` (a pin the metal
/// does not reach) is needed too, so the metal that leads to a pin that moved a little stays up
/// to that point. `None` when no branch ends in no pin, when the trimmed metal would not join
/// the pins by its shapes, or when it would leave a held hop with less than it was anchored by.
#[allow(
    clippy::cast_possible_truncation,
    clippy::many_single_char_names,
    reason = "object counts of one net; the view, its graph and its objects"
)]
pub(super) fn trim_dead_ends(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    reach: &[Terminal],
    route: &RoutedNet,
    held: Option<&HeldNet>,
) -> Option<RoutedNet> {
    if terminals.is_empty() {
        return None;
    }
    let needed: Vec<Terminal> = terminals
        .iter()
        .copied()
        .chain(reach.iter().filter_map(|t| nearest_on_metal(route, t)))
        .collect();
    let v = View::new(kit, input, &needed, route, held);
    let g = &v.g;
    // A net the graph cannot judge is left as it is.
    if g.pins.iter().any(Option::is_none) || !g.pins_joined(&|_| false) {
        return None;
    }
    let n = g.ends.len();
    let mut at_key: Vec<Vec<u32>> = vec![Vec::new(); g.n_keys];
    for o in 0..n {
        if let Some((a, b)) = g.edge(o) {
            at_key[a as usize].push(o as u32);
            at_key[b as usize].push(o as u32);
        }
    }
    let mut degree: Vec<u32> = at_key.iter().map(|x| x.len() as u32).collect();
    let mut is_pin = vec![false; g.n_keys];
    for &k in g.pins.iter().flatten() {
        is_pin[k as usize] = true;
    }
    let mut gone = vec![false; n];
    let mut leaves: Vec<u32> = (0..g.n_keys as u32)
        .filter(|&k| degree[k as usize] == 1 && !is_pin[k as usize])
        .collect();
    while let Some(k) = leaves.pop() {
        if degree[k as usize] != 1 {
            continue;
        }
        let Some(&o) = at_key[k as usize].iter().find(|&&o| !gone[o as usize]) else {
            continue;
        };
        let o = o as usize;
        if v.is_held(o) || v.is_access(o) {
            continue;
        }
        let Some((a, b)) = g.edge(o) else { continue };
        gone[o] = true;
        for k2 in [a, b] {
            degree[k2 as usize] -= 1;
            if degree[k2 as usize] == 1 && !is_pin[k2 as usize] {
                leaves.push(k2);
            }
        }
    }
    if !gone.iter().any(|&x| x) {
        return None;
    }
    let out = v.route_of(&|o| !gone[o]);
    if !connected(kit, input, terminals, &out) {
        return None;
    }
    if let Some(h) = held
        && h.anchored(input, kit, terminals, &v.c)
        && !h.anchored(input, kit, terminals, &out)
    {
        return None;
    }
    Some(out)
}

/// Releases the held hops of `route` that no path between the pins uses and that lie on a loop
/// (`dead_hops`). A dead hop goes as a whole: its wires, and its vias unless other metal needs
/// them. The metal that hung on the hops alone goes with them (`strip_leftovers`), and the loops
/// that are left are cut as `look` does. A hop that a pin path needs, or that closes no loop,
/// stays. `None` when no hop is released.
pub(super) fn release_dead(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    route: &RoutedNet,
    held: &HeldNet,
) -> Option<Released> {
    if terminals.len() < 2 {
        return None;
    }
    let v = View::new(kit, input, terminals, route, Some(held));
    if v.g.cycles(&|_| true) == 0 {
        return None;
    }
    let (mut gone, released) = dead_hops(&v)?;
    let hops = v.route_of(&|o| released[o]);
    strip_leftovers(&v, &mut gone);
    let rest = super::prune_unjoined(kit, input, terminals, &v.route_of(&|o| !gone[o]));
    if !connected(kit, input, terminals, &rest) {
        return None;
    }
    let held = held.without(&hops);
    // The loops that are left go as for any net.
    let rest = match look(kit, input, terminals, &rest, Some(&held)) {
        Look::Cut(cut) => cut.route,
        _ => rest,
    };
    Some(Released {
        route: rest,
        hops,
        held,
    })
}
