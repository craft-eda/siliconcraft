//! The questions of the reset phase of a run with several clocks ([`super::super::order`]): claims about
//! one step from any state in which some members of the map hold.
//!
//! A leaf of a question is that of the claims about one step: a flop of the netlist is its value before
//! the step, also one with an entry that does not hold then. A gold register bit whose entry does not hold
//! has a value of its own, and so has one without an entry. The resets are active. No fact is assumed.

use super::super::choice::Chosen;
use super::super::file::{Compared, Entry};
use super::super::logic::{FALSE, Graph, Name, TRUE, node};
use super::super::order::{Claim, Edges, Question as Asked, Role};
use super::{Design, Map, NONE, Point, Question, What, fact, put};
use crate::aiger::Node;

/// The claims as the phase sees them, and what they read.
pub(in super::super) struct Unordered<'a> {
    design: &'a Design,
    map: &'a Map<'a>,
    points: &'a [Point],
    /// For each point whether its claim is proved only for the states in which the facts hold.
    on_facts: &'a [bool],
    pub(in super::super) claims: Vec<Claim>,
}

/// The clocks of two signals together.
fn join(a: Edges, b: Edges) -> Edges {
    match (a, b) {
        (Edges::Free, x) | (x, Edges::Free) => x,
        (Edges::One(x), Edges::One(y)) if x == y => a,
        _ => Edges::Many,
    }
}

/// Which members of the map do not hold: gold register bits by position, flops by latch and facts.
struct Outside {
    own: Vec<bool>,
    apart: Vec<bool>,
    broken: Vec<bool>,
}

impl<'a> Unordered<'a> {
    pub(in super::super) fn new(
        design: &'a Design,
        map: &'a Map<'a>,
        (points, on_facts): (&'a [Point], &'a [bool]),
    ) -> Unordered<'a> {
        let edges = design.edges(map, points);
        let claims = points.iter().zip(edges).map(|(p, edges)| {
            let role = match p.what {
                What::Register(_) | What::Flop(_) | What::Fact(_) => Role::Member,
                What::Compare(k) if design.claims.compares[k as usize].kind == Compared::Pin => {
                    Role::Pin
                }
                What::Compare(_) => Role::Other,
            };
            Claim {
                role,
                edges,
                start: design.starts_right(map, p.what),
                proved: true,
            }
        });
        Unordered {
            design,
            map,
            points,
            on_facts,
            claims: claims.collect(),
        }
    }

    fn outside(&self, inside: &[bool]) -> Outside {
        let mut out = Outside {
            own: vec![false; self.map.gold.len()],
            apart: vec![false; self.map.flops.len()],
            broken: vec![false; self.map.facts.len()],
        };
        for (p, _) in self.points.iter().zip(inside).filter(|x| !*x.1) {
            match p.what {
                What::Register(k) => out.own[k as usize] = true,
                What::Flop(l) => out.apart[l as usize] = true,
                What::Fact(k) => out.broken[k as usize] = true,
                What::Compare(_) => {}
            }
        }
        out
    }

    /// See [`super::super::order::Ask::reads_outside`].
    pub(in super::super) fn reads_outside(&self, inside: &[bool]) -> Vec<bool> {
        let d = self.design;
        let out = self.outside(inside);
        let reads = d.reading(&|n| match n {
            Node::Latch(j) => match d.register(j) {
                Some(k) => out.own[k],
                None => out.apart[j as usize],
            },
            _ => false,
        });
        // A fact counts for a claim that rests on facts.
        let unsure = out.broken.contains(&true).then(|| {
            let broken = |k: u32| out.broken[k as usize];
            d.reading(&|n| match n {
                Node::Latch(j) => d.fact_of(self.map, j).is_some_and(broken),
                _ => false,
            })
        });
        let of = |(p, on_facts): (&Point, &bool)| {
            let unsure = unsure.as_ref().filter(|_| *on_facts);
            d.reads(self.map, p, &reads) || unsure.is_some_and(|u| d.reads(self.map, p, u))
        };
        self.points.iter().zip(self.on_facts).map(of).collect()
    }

    /// The two literals of each claim of `q` that have to be equal, with the undefined bits free or
    /// at their chosen values.
    pub(in super::super) fn question(
        &self,
        q: &Asked<'_>,
        chosen: Option<&Chosen<'_>>,
    ) -> Question {
        let (d, map) = (self.design, self.map);
        let out = self.outside(q.inside);
        let mut graph = Graph::new();
        let points = || q.claims.iter().map(|k| &self.points[*k]);
        let live = d.live(points().flat_map(|p| d.roots(map, p)));
        // The clock of the edge, by input.
        let edge = q.edge.map(|c| d.claims.clocks[c as usize]);
        let mut leaf = |g: &mut Graph, n: Node| match n {
            Node::Input(k) => match d.level[k as usize] {
                Some(high) => u32::from(high),
                None if edge.is_some_and(|l| d.aig.kind(node(l)) == n) => TRUE,
                None => g.leaf(Name::Input(k, 0)),
            },
            Node::Latch(j) => {
                let entry = match d.register(j) {
                    None if out.apart[j as usize] => None,
                    None => map.flops[j as usize],
                    Some(k) if out.own[k] => return g.leaf(Name::Free(j, 0)),
                    Some(k) => match map.gold[k] {
                        None => return g.leaf(Name::Free(j, 0)),
                        entry => entry,
                    },
                };
                match entry.unwrap_or(Entry::Latch(j, false)) {
                    Entry::Constant(v) => u32::from(v),
                    Entry::Latch(l, inverted) => g.leaf(Name::State(l)) ^ u32::from(inverted),
                }
            }
            Node::Const | Node::And(_) => FALSE,
        };
        let values = chosen.map(|c| c.values(&mut graph, &mut leaf));
        let v = d.values(&mut graph, &live, &mut |g, n| {
            put(values.as_ref(), n).unwrap_or_else(|| leaf(g, n))
        });
        let pairs = points().map(|p| d.sides(&mut graph, map, &v, p)).collect();
        Question { graph, pairs }
    }
}

impl Design {
    /// For each of `points` the clocks whose edges its claim reads.
    fn edges(&self, map: &Map<'_>, points: &[Point]) -> Vec<Edges> {
        let reads = self.clocks_read();
        let of = |p: &Point| {
            let roots = self.roots(map, p).map(|l| reads[node(l) as usize]);
            roots.fold(Edges::Free, join)
        };
        points.iter().map(of).collect()
    }

    /// For each variable the clocks whose edges it reads.
    fn clocks_read(&self) -> Vec<Edges> {
        let mut out = vec![Edges::Free; self.aig.maxvar() as usize + 1];
        for n in 1..=self.aig.maxvar() {
            out[n as usize] = match self.aig.kind(n) {
                Node::And(k) => {
                    let [a, b] = self.aig.ands[k as usize].map(|l| out[node(l) as usize]);
                    join(a, b)
                }
                Node::Input(k) if self.clock_of[k as usize] != NONE => {
                    Edges::One(self.clock_of[k as usize])
                }
                Node::Input(_) | Node::Latch(_) | Node::Const => Edges::Free,
            };
        }
        out
    }

    /// Whether what `w` says about the map holds at the start of every run of the netlist, with the starts
    /// that the rule "paired start" gives gold ([`super::Phase::new`]).
    fn starts_right(&self, map: &Map<'_>, w: What) -> bool {
        // A constant, or none when the start is any value.
        let start = |l: u32| match self.aig.latches[l as usize].reset {
            FALSE => Some(false),
            TRUE => Some(true),
            _ => None,
        };
        // Two flops with any start are equal only when they are one, and no flop is its own entry.
        let entry = |e: Entry| match e {
            Entry::Constant(v) => Some(v),
            Entry::Latch(l, inverted) => start(l).map(|v| v != inverted),
        };
        match w {
            What::Compare(_) => false,
            What::Register(k) => {
                let r = &self.claims.registers[k as usize];
                let Some(e) = map.gold[k as usize] else {
                    return false;
                };
                let chosen = !r.has_init && start(r.latch).is_none();
                chosen || start(r.latch).is_some() && start(r.latch) == entry(e)
            }
            What::Flop(l) => {
                let e = map.flops[l as usize].and_then(entry);
                e.is_some() && start(l) == e
            }
            What::Fact(k) => {
                let f = map.fact(k);
                let starts: Vec<Option<bool>> = f.flops.iter().map(|l| start(*l)).collect();
                fact::holds_from(f, &starts)
            }
        }
    }

    /// Checks what the design says about its clocks: each is an input of its own, each latch is on one
    /// clock, its next value reads no other clock, and no compared bit reads one.
    pub(super) fn check_clocks(&self) -> Result<(), String> {
        let c = &self.claims;
        if c.clocks.is_empty() {
            return if c.clocked.is_empty() {
                Ok(())
            } else {
                Err("a latch is on a clock, and there is none".to_owned())
            };
        }
        let mut on = vec![NONE; self.aig.latches.len()];
        for (latch, clock) in &c.clocked {
            match on.get_mut(*latch as usize) {
                Some(at) if *at == NONE && (*clock as usize) < c.clocks.len() => *at = *clock,
                _ => return Err(format!("latch {latch} is on no clock, or on two")),
            }
        }
        if let Some(latch) = on.iter().position(|c| *c == NONE) {
            return Err(format!("latch {latch} is on no clock"));
        }
        let reads = self.clocks_read();
        let fits = |l: u32, clock: Option<u32>| match reads[node(l) as usize] {
            Edges::Free => true,
            Edges::One(k) => clock == Some(k),
            Edges::Many => false,
        };
        for ((l, clock), j) in self.aig.latches.iter().zip(&on).zip(0u32..) {
            let undefined = self.register(j).map_or(FALSE, |k| c.registers[k].undefined);
            if !fits(l.next, Some(*clock)) || !fits(undefined, Some(*clock)) {
                return Err(format!(
                    "latch {j} reads the edge of a clock that it is not on"
                ));
            }
        }
        let bits = c
            .compares
            .iter()
            .flat_map(|c| [c.gold, c.undefined, c.netlist]);
        if { bits }.any(|l| !fits(l, None)) {
            return Err("a compared bit reads the edge of a clock".to_owned());
        }
        Ok(())
    }
}
