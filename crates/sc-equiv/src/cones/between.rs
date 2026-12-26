//! What happens between two edges in the reset phase of a run with one clock, for the base
//! ([`super::base`]).
//!
//! An asynchronous reset needs no edge, so any number of steps without one can come before each edge of the
//! phase. Before each edge the base adds the states that such steps lead to: a flop that such a step can
//! only clear or only set gets a leaf that says so, one that it changes in another way any value, and a member that it can break does not hold
//! any more. The checker does the same by the same rules (`design/between.rs` of `sc-equiv-cert`,
//! which has the argument), so both ask the same questions.
//!
//! Cost: two walks over the graph for each round, and a round more than there are changes that wait for each
//! other. A flop without an asynchronous reset keeps its value, so its logic is not looked at.

use std::collections::BTreeSet;

use sc_equiv_aig::Lit;
use sc_equiv_aig::aig::Node;
use sc_equiv_cert::cones::logic::Name;

use super::base::{Holds, Phase, State, Unrolled, index};
use super::certify;
use super::graph::{Edge, Graph};
use super::points::What;
use super::view::{Known, Logic, get, reached, run};

/// What steps without an edge can do to the value that a register bit has before an edge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Moves {
    /// Only clear it: the value has a leaf that says whether it is cleared.
    Clears,
    /// Only set it.
    Sets,
    /// It has any value: a leaf of its own.
    Any,
}

/// Whether a step from the value `old` to `next` stays among the values. `None` allows no other one.
fn allow(m: Option<Moves>, graph: &mut Graph, old: Edge, next: Edge) -> bool {
    match m {
        None => old == next,
        Some(Moves::Clears) => graph.and(next, !old) == Edge::FALSE,
        Some(Moves::Sets) => graph.and(!next, old) == Edge::FALSE,
        Some(Moves::Any) => true,
    }
}

/// The state before a step of the phase, with what holds in it.
pub(super) struct At<'a> {
    pub(super) state: &'a mut State,
    pub(super) holds: &'a mut Holds,
    /// The number of the step.
    pub(super) t: u32,
}

/// A value that is known to be 0 or 1, as [`Known`] has it.
fn known(on: bool) -> (u64, u64) {
    if on { (u64::MAX, 0) } else { (0, u64::MAX) }
}

fn of_known(x: (u64, u64)) -> Option<bool> {
    match x {
        (u64::MAX, _) => Some(true),
        (_, u64::MAX) => Some(false),
        _ => None,
    }
}

impl Phase<'_> {
    /// Adds the states that steps without an edge lead to, when a step can have none. The points are those of
    /// such a step ([`super::points::Point::resting`]). For each point
    /// `proved` says whether it holds, and `on_facts` whether only in the states of the facts.
    pub(super) fn rest(
        &self,
        graph: &mut Unrolled,
        at: &mut At<'_>,
        (proved, on_facts): (&[bool], &[bool]),
    ) {
        if let [edge] = self.step.ticks.as_slice() {
            let edge = edge.input.var();
            while self.rest_once(graph, at, (proved, on_facts), edge) {}
        }
    }

    /// The value of the register bit of variable `v`; `None` for an input, and for a gold bit that has any
    /// value in each step.
    fn stored(&self, at: &At<'_>, v: u32) -> Option<Edge> {
        let Some(k) = self.map.bit(v) else {
            return at.state.netlist.get(&v).copied();
        };
        let e = self.map.entry(k)?;
        Some(if !at.holds.gold[k] {
            at.state.gold[&index(k)]
        } else if e.to.is_const() {
            Edge::FALSE.flip(e.to == Lit::TRUE)
        } else {
            at.state.netlist[&e.to.var()].flip(e.to.is_negated())
        })
    }

    /// The value of a leaf in a step without the edge `edge`, when it is one.
    fn at_rest(&self, at: &At<'_>, edge: u32, v: u32) -> (u64, u64) {
        if v == edge {
            return known(false);
        }
        if let Some(high) = self.levels.get(&v) {
            return known(*high);
        }
        match self.stored(at, v) {
            Some(Edge::FALSE) => known(false),
            Some(Edge::TRUE) => known(true),
            _ => (0, 0),
        }
    }

    /// For each variable of `live` whether it reads a member that does not hold in a step without the edge, and
    /// whether a flop of a fact that does not. A claim says nothing about them, also when their value is a
    /// constant.
    fn reads_unheld(&self, at: &At<'_>, edge: u32, live: &[bool]) -> Vec<[bool; 2]> {
        let holds = &at.holds;
        let outside = |v: u32| match self.map.bit(v) {
            Some(k) => self.map.entry(k).is_some() && !holds.gold[k],
            None => holds.apart.contains(&v),
        };
        let unsure = |v: u32| {
            let of = self.map.fact_of(v);
            of.is_some_and(|k| holds.broken.contains(&k))
        };
        let sure = run(self.step, live, &mut Known, &mut |_, v| {
            if outside(v) || unsure(v) {
                (0, 0)
            } else {
                self.at_rest(at, edge, v)
            }
        });
        let mut reads = vec![[false; 2]; live.len()];
        for k in (1..live.len()).filter(|k| live[*k] && of_known(sure[*k]).is_none()) {
            let v = index(k);
            reads[k] = if let Some(Node::And(a, b)) = self.step.aig.node(v) {
                let (x, y) = (reads[a.var() as usize], reads[b.var() as usize]);
                [x[0] || y[0], x[1] || y[1]]
            } else {
                [outside(v), unsure(v)]
            };
        }
        reads
    }

    /// The values of the variables that `roots` read in a step without the edge. `all` are those that
    /// they read in any step.
    fn values_at_rest(
        &self,
        graph: &mut Unrolled,
        at: &At<'_>,
        edge: u32,
        (roots, all): (Vec<Lit>, &[bool]),
    ) -> Vec<Edge> {
        let step = self.step;
        let fixed = run(step, all, &mut Known, &mut |_, v| self.at_rest(at, edge, v));
        let mut live = vec![false; all.len()];
        let mut stack = roots;
        while let Some(l) = stack.pop() {
            let v = l.var() as usize;
            let is_fixed = v == 0 || of_known(fixed[v]).is_some();
            if is_fixed || std::mem::replace(&mut live[v], true) {
                continue;
            }
            if let Some(Node::And(a, b)) = step.aig.node(l.var()) {
                stack.extend([a, b]);
            }
        }
        let mut vals = vec![Edge::FALSE; all.len()];
        for k in (1..all.len()).filter(|k| all[*k]) {
            let v = index(k);
            vals[k] = if let Some(on) = of_known(fixed[k]) {
                Edge::FALSE.flip(on)
            } else if !live[k] {
                continue;
            } else if let Some(Node::And(a, b)) = step.aig.node(v) {
                let (a, b) = (get(graph, &vals, a), get(graph, &vals, b));
                graph.and(&a, &b)
            } else {
                let own = self.stored(at, v);
                own.unwrap_or_else(|| graph.leaf(certify::name(step, v, at.t)))
            };
        }
        vals
    }

    /// Looks at one step without the edge. Whether there are more states now.
    fn rest_once(
        &self,
        graph: &mut Unrolled,
        at: &mut At<'_>,
        (proved, on_facts): (&[bool], &[bool]),
        edge: u32,
    ) -> bool {
        let (step, map) = (self.step, self.map);
        // The value of a register bit of gold that has one of its own.
        let own_of = |w: What| match w {
            What::Register(k) if !at.holds.gold[k] => {
                let v = step.gold[k].latch.var();
                let any = at.state.moves.get(&v) == Some(&Moves::Any);
                (!any).then(|| at.state.gold[&index(k)])
            }
            _ => None,
        };
        let is_held = |w: What| match w {
            What::Register(k) => at.holds.gold[k],
            What::Flop(v) => !at.holds.apart.contains(&v),
            What::Fact(k) => !at.holds.broken.contains(&k),
            What::Compare(_) => false,
        };
        let points: Vec<usize> = (0..self.points.len())
            .filter(|p| {
                let w = self.points[*p].what;
                is_held(w) || own_of(w).is_some()
            })
            .collect();
        // The flops with a value of their own: all but those with an entry that a claim is about.
        let held = self.points.iter().filter_map(|p| match p.what {
            What::Flop(v) if !at.holds.apart.contains(&v) => Some(v),
            _ => None,
        });
        let held: BTreeSet<u32> = held.collect();
        let any = |v: &u32| at.state.moves.get(v) == Some(&Moves::Any);
        let flops = step.imp.iter().map(|l| l.var());
        let flops = flops.filter(|v| !any(v) && !held.contains(v));
        let flops: Vec<(u32, Lit)> = flops.filter_map(|v| Some((v, step.rest_of(v)?))).collect();
        let of = points.iter().flat_map(|p| self.points[*p].roots(map));
        let roots: Vec<Lit> = of.chain(flops.iter().map(|o| o.1)).collect();
        let all = reached(step, roots.iter().copied());
        let vals = self.values_at_rest(graph, at, edge, (roots, &all));
        let reads = self.reads_unheld(at, edge, &all);

        let rows = self.rows(graph, &vals, &points);
        let mut moved: Vec<(What, u32, Edge)> = Vec::new();
        for (v, next) in &flops {
            let to = get(graph, &vals, *next);
            let m = at.state.moves.get(v).copied();
            if !allow(m, &mut graph.graph, at.state.netlist[v], to) {
                moved.push((What::Flop(*v), *v, to));
            }
        }
        let mut gone: Vec<What> = Vec::new();
        for (p, [gold, undefined, imp]) in points.iter().zip(rows) {
            let point = &self.points[*p];
            if let (What::Register(k), Some(old)) = (point.what, own_of(point.what)) {
                let to = graph.mux(&undefined, &imp, &gold);
                let v = step.gold[k].latch.var();
                let m = at.state.moves.get(&v).copied();
                if !allow(m, &mut graph.graph, old, to) {
                    moved.push((point.what, v, to));
                }
                continue;
            }
            let read = |i: usize| point.roots(map).any(|l| reads[l.var() as usize][i]);
            let by_claim = proved[*p] && !(read(0) || on_facts[*p] && read(1));
            let g = &mut graph.graph;
            if !by_claim && g.or(gold, undefined) != g.or(imp, undefined) {
                gone.push(point.what);
            }
        }
        let changed = !moved.is_empty() || !gone.is_empty();
        self.widen(graph, at, &gone, moved);
        changed
    }

    /// Gives the register bits `moved`, each with its variable and its value after a step without an edge, the
    /// values that such steps lead to. The members `gone` do not hold any more and have any value.
    fn widen(
        &self,
        graph: &mut Unrolled,
        at: &mut At<'_>,
        gone: &[What],
        moved: Vec<(What, u32, Edge)>,
    ) {
        let t = at.t;
        let leaf_of = |graph: &mut Unrolled, v: u32| {
            let latch = match self.step.aig.node(v) {
                Some(Node::Latch(id)) => index(id.index()),
                _ => u32::MAX,
            };
            graph.leaf(Name::Free(latch, t))
        };
        let state = &mut *at.state;
        for (w, v, to) in moved {
            let leaf = leaf_of(graph, v);
            let old = match w {
                What::Register(k) => state.gold.get_mut(&index(k)),
                _ => state.netlist.get_mut(&v),
            };
            let Some(old) = old else { continue };
            let g = &mut graph.graph;
            let is_first = !state.moves.contains_key(&v);
            let (m, value) = if is_first && allow(Some(Moves::Clears), g, *old, to) {
                (Moves::Clears, g.and(*old, leaf))
            } else if is_first && allow(Some(Moves::Sets), g, *old, to) {
                (Moves::Sets, g.or(*old, leaf))
            } else {
                (Moves::Any, leaf)
            };
            *old = value;
            state.moves.insert(v, m);
        }
        for w in gone {
            match *w {
                What::Register(k) => {
                    let v = self.step.gold[k].latch.var();
                    state.gold.insert(index(k), leaf_of(graph, v));
                    state.moves.insert(v, Moves::Any);
                    at.holds.gold[k] = false;
                }
                What::Flop(v) => {
                    at.holds.apart.insert(v);
                    state.netlist.insert(v, leaf_of(graph, v));
                    state.moves.insert(v, Moves::Any);
                }
                What::Fact(k) => _ = at.holds.broken.insert(k),
                What::Compare(_) => {}
            }
        }
        // A flop with an entry that holds has the value of the entry.
        for p in self.points {
            if let What::Flop(v) = p.what
                && !at.holds.apart.contains(&v)
                && let Some(e) = self.entry_of(&at.state.netlist, v)
            {
                at.state.netlist.insert(v, e);
            }
        }
    }
}
