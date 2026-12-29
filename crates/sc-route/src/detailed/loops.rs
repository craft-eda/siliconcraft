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
//! merged where they overlap and cut at every junction, the access vias of the pins added).
//! Three departures, all to take away loops and nothing else:
//!
//! - Only an object that lies on a cycle is removed. The reference also removes a branch that
//!   ends in no pin; here such a branch stays (the router puts one at the end of a wire for the
//!   minimum area), unless the loop removal cut it off from the pins.
//! - The reference shrinks a wire to the nodes that are used. A wire here is already cut between
//!   its nodes, so the pieces that stay are exact and none is shrunk.
//! - The reference knows no held metal. Here the search steps over the objects of a held hop at
//!   no cost, so a ring through a hop keeps the hop and loses the piece that bypasses it.
//!   A hop that lies on a loop and that no path between the pins uses is released as a whole
//!   (`release_dead`, called when the ECO settles its holds).
//!
//! A net whose pins the graph does not join in one part, or that the shapes do not join, is left
//! as it is (`Look::Skipped`); so is a net whose removal would open it by the shapes. A pin on
//! the metal of its layer is a node of the wire that runs through it (`canonical`).

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use super::{
    DetailedInput, Kit, RoutedNet, RoutedVia, RoutedWire, Terminal, connected, split_at_junctions,
};
use sc_core::dsu::Dsu;
use sc_core::geom::Point;

/// What a look at the metal of one net found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Look {
    /// No loop.
    Clean,
    /// Loops the check cannot judge: the pins are not in one part of the graph, or the removal
    /// would open the net by its shapes.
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
    // A pin on the metal of its layer joins the wire that runs through it: the wire is cut there.
    let pins: Vec<(u8, Point)> = terminals
        .iter()
        .filter(|t| t.via.is_none())
        .map(|t| (t.layer, t.at))
        .collect();
    split_at_junctions(kit, input, &mut r, &pins);
    r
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
        let pins = terminals
            .iter()
            .map(|t| id((t.layer, t.at.x, t.at.y)))
            .collect();
        Graph {
            n_wires,
            ends,
            n_keys: keys.len(),
            pins,
        }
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

/// The loops of `r`, the route of one net as the repair holds it, and the metal without them.
#[allow(
    clippy::many_single_char_names,
    reason = "the route, its canonical form, the graph and its objects"
)]
pub(super) fn look(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
    held: Option<&super::held::HeldNet>,
) -> Look {
    let c = canonical(kit, input, terminals, r);
    let g = Graph::new(kit, input, terminals, &c);
    let before = g.cycles(&|_| true);
    if before == 0 {
        return Look::Clean;
    }
    // The graph must join the pins in one part, and the shapes too.
    let all = g.reached(&|_| true);
    let pins_joined = {
        // Every pin key is reached from the first pin: the objects at the pin keys are reached,
        // and the keys of the pins are in one part.
        let mut uf = Dsu::new(g.n_keys);
        for o in 0..g.ends.len() {
            if let Some((a, b)) = g.edge(o) {
                uf.union(a, b);
            }
        }
        let first = g.pins.first().copied().flatten();
        first.is_some()
            && g.pins.iter().all(|p| match (p, first) {
                (Some(p), Some(f)) => uf.find(*p) == uf.find(f),
                _ => false,
            })
    };
    if !pins_joined || terminals.len() < 2 || !connected(kit, input, terminals, &c) {
        return Look::Skipped;
    }
    let n_wires = g.n_wires;
    let is_access = |o: usize| -> bool {
        o >= n_wires
            && terminals
                .iter()
                .any(|t| t.via == Some(c.vias[o - n_wires].via) && t.at == c.vias[o - n_wires].at)
    };
    // Held metal stays: it is never cut, and a cut that would leave a piece of it with no way
    // to the pins (a stub, whose lone pad breaks the minimum area) is not made.
    let is_held = |o: usize| {
        held.is_some_and(|h| {
            if o < n_wires {
                h.wire(&c.wires[o])
            } else {
                h.via(&c.vias[o - n_wires])
            }
        })
    };
    // The search prefers held metal: a ring through a held hop keeps the hop and loses the piece
    // that bypasses it.
    let free: Vec<bool> = (0..g.ends.len()).map(is_held).collect();
    let Some(visited) = g.visited(&free) else {
        return Look::Skipped;
    };
    let on_cycle = g.on_cycle();
    let gone: Vec<bool> = (0..g.ends.len())
        .map(|o| !visited[o] && on_cycle[o] && !is_access(o) && !is_held(o))
        .collect();
    if !gone.iter().any(|&x| x) {
        return Look::Clean;
    }
    // A branch the loop was its way to the pins is cut off with it.
    let after = g.reached(&|o| !gone[o]);
    if held.is_some() && (0..g.ends.len()).any(|o| is_held(o) && all[o] && !after[o]) {
        return Look::Skipped;
    }
    let drop = |o: usize| gone[o] || (all[o] && !after[o]);
    let kept: Vec<usize> = (0..g.ends.len()).filter(|&o| !drop(o)).collect();
    let route = RoutedNet {
        wires: kept
            .iter()
            .filter(|&&o| o < n_wires)
            .map(|&o| c.wires[o])
            .collect(),
        vias: kept
            .iter()
            .filter(|&&o| o >= n_wires)
            .map(|&o| c.vias[o - n_wires])
            .collect(),
    };
    if !connected(kit, input, terminals, &route) {
        return Look::Skipped;
    }
    // A cut that takes the metal under an end of a held hop leaves the hop a stub.
    if let Some(h) = held {
        let whole = RoutedNet {
            wires: c.wires.clone(),
            vias: c.vias.clone(),
        };
        if h.anchored(input, kit, terminals, &whole) && !h.anchored(input, kit, terminals, &route) {
            return Look::Skipped;
        }
    }
    let cycles_after = g.cycles(&|o| !drop(o));
    Look::Cut(Cut {
        route,
        cycles: (before, cycles_after),
    })
}

/// A net after the release of its dead hops.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Released {
    /// The metal without the dead hops and without the loops that were left (canonical form).
    pub route: RoutedNet,
    /// The held metal that is left.
    pub held: super::held::HeldNet,
}

/// Releases the held hops of `r` that no path between the pins uses and that lie on a loop. A
/// hop is the held objects that meet at their points; it is dead when all the pins are joined
/// without it, in the graph and by the shapes. A dead hop goes as a whole, never in part: its
/// wires and vias are taken out, and the loops that are left are cut as `look` does. A hop that
/// a pin path needs, or that closes no loop, stays. `None` when no hop is released.
#[allow(
    clippy::many_single_char_names,
    reason = "the route, its canonical form, the graph and its objects"
)]
pub(super) fn release_dead(
    kit: &Kit<'_>,
    input: &DetailedInput,
    terminals: &[Terminal],
    r: &RoutedNet,
    held: &super::held::HeldNet,
) -> Option<Released> {
    if terminals.len() < 2 {
        return None;
    }
    let c = canonical(kit, input, terminals, r);
    let g = Graph::new(kit, input, terminals, &c);
    if g.cycles(&|_| true) == 0 {
        return None;
    }
    let n_wires = g.n_wires;
    let is_held = |o: usize| {
        if o < n_wires {
            held.wire(&c.wires[o])
        } else {
            held.via(&c.vias[o - n_wires])
        }
    };
    let is_access = |o: usize| {
        o >= n_wires
            && terminals
                .iter()
                .any(|t| t.via == Some(c.vias[o - n_wires].via) && t.at == c.vias[o - n_wires].at)
    };
    let on_cycle = g.on_cycle();
    // The hops: held objects that share a point.
    let n = g.ends.len();
    let mut hop = Dsu::new(n);
    let mut first_at: Vec<u32> = vec![u32::MAX; g.n_keys];
    for o in (0..n).filter(|&o| is_held(o)) {
        for &k in &g.ends[o] {
            if k == u32::MAX {
                continue;
            }
            match first_at[k as usize] {
                u32::MAX => first_at[k as usize] = o as u32,
                f => {
                    hop.union(f, o as u32);
                }
            }
        }
    }
    let mut roots: Vec<u32> = (0..n)
        .filter(|&o| is_held(o))
        .map(|o| hop.find(o as u32))
        .collect();
    roots.sort_unstable();
    roots.dedup();
    let mut gone = vec![false; n];
    let mut any = false;
    for root in roots {
        let members: Vec<usize> = (0..n)
            .filter(|&o| is_held(o) && hop.find(o as u32) == root)
            .collect();
        if members.iter().any(|&o| is_access(o)) || !members.iter().any(|&o| on_cycle[o]) {
            continue;
        }
        // Dead: the pins are joined without the hop and without the hops released before.
        let mut uf = Dsu::new(g.n_keys);
        for (o, &released) in gone.iter().enumerate() {
            if released || members.contains(&o) {
                continue;
            }
            if let Some((a, b)) = g.edge(o) {
                uf.union(a, b);
            }
        }
        let first = g.pins.first().copied().flatten();
        let joined = first.is_some()
            && g.pins.iter().all(|p| match (p, first) {
                (Some(p), Some(f)) => uf.find(*p) == uf.find(f),
                _ => false,
            });
        if joined {
            for &o in &members {
                gone[o] = true;
            }
            any = true;
        }
    }
    if !any {
        return None;
    }
    let keep = |o: usize| !gone[o];
    let route = RoutedNet {
        wires: (0..n_wires)
            .filter(|&o| keep(o))
            .map(|o| c.wires[o])
            .collect(),
        vias: (n_wires..n)
            .filter(|&o| keep(o))
            .map(|o| c.vias[o - n_wires])
            .collect(),
    };
    if !connected(kit, input, terminals, &route) {
        return None;
    }
    let held = held.restricted_to(&route);
    // The loops that are left go as for any net.
    let route = match look(kit, input, terminals, &route, Some(&held)) {
        Look::Cut(cut) => cut.route,
        _ => route,
    };
    Some(Released { route, held })
}
