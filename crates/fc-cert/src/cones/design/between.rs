//! What happens between two edges in the reset phase of a run with one clock.
//!
//! In such a run a step can have the edge or none, because an asynchronous reset needs no edge, and a register on
//! a clock that the design makes has edges of its own, which are free inputs here. The phase
//! lasts for a number of edges, with any number of steps without one before each of them. [`Phase`] takes the
//! edges one by one. Before each it makes its states so many that a step without an edge leads to none
//! outside them ([`Phase::rest`]). Then they are the states of every such run, by induction over the steps.
//!
//! The states are those in which each flop has its value, a function of the starts and the inputs, and
//! each member of `H` agrees with its entry. A step without an edge leads to one of them again when
//!
//! - every flop with a value of its own keeps it: the next value folds to the value. That is so for a flop
//!   on the clock without an asynchronous reset, and for one that has its reset value while the reset is active;
//! - every member of `H` stays one: its claim about one step, which is proved for a step without an edge
//!   too, reads members of `H` only, or its two sides are one literal. What a claim reads is what is left
//!   when the edge does not come and the resets are active.
//!
//! The input pins of the cells that are not modelled have to hold in every step, also in one without an
//! edge, and [`Phase::rest`] does not look at them. It does not have to. A pin that reads members of `H` only
//! holds by its claim. Every other one is asked by [`Phase::ask`] on the states after `rest`, with free inputs.
//! These are all states in which a step before the next edge starts, with the edge or without. The question
//! sets the edge to 1, and that is no loss, because no pin reads the edge: [`Design::check_clocks`] refuses a
//! compared bit with the edge of a clock in its logic, in a run with one clock as with several. The
//! encoder makes none, an edge is in the next values of the registers only.
//!
//! A flop for which this is not so gets more values, and a member leaves `H`. When such a step can only
//! clear the flop, an asynchronous reset to 0, its value is `old & f` from here on with a leaf `f` of its own;
//! when it can only set it, `old | f`; else any value, the leaf itself. A step without an edge leads from one of
//! these values to one of them again, because after it the flop is still not more than `old` (not less). All
//! this only adds states, so nothing is proved that is wrong. More can depend on it, so it goes on until
//! nothing changes. No question is asked: what folding does not show is taken for any value.
//!
//! A flop with an entry follows it only when the entry has a claim. An entry that no claim reads is proved by
//! nothing, and the logic of other flops can still read the flop.

use super::{Design, FALSE, Graph, Lit, Name, Node, Phase, TRUE, What, node, value, value_of};

impl Design {
    /// The variables that have one value when the leaves have those of `leaf`.
    pub(super) fn fixed(&self, leaf: &dyn Fn(Node) -> Option<bool>) -> Vec<Option<bool>> {
        let mut v = vec![Some(false); self.aig.maxvar() as usize + 1];
        for n in 1..=self.aig.maxvar() {
            v[n as usize] = match self.aig.kind(n) {
                Node::And(k) => {
                    let of = self.aig.ands[k as usize];
                    match of.map(|l| v[node(l) as usize].map(|x| x != (l & 1 == 1))) {
                        [Some(false), _] | [_, Some(false)] => Some(false),
                        [Some(true), Some(true)] => Some(true),
                        _ => None,
                    }
                }
                Node::Const => Some(false),
                other => leaf(other),
            };
        }
        v
    }

    /// The variables without a value in `fixed` that `roots` read through others without one.
    pub(super) fn open(
        &self,
        roots: impl Iterator<Item = Lit>,
        fixed: &[Option<bool>],
    ) -> Vec<bool> {
        let mut live = vec![false; fixed.len()];
        let read = |live: &mut Vec<bool>, l: Lit| {
            let n = node(l) as usize;
            live[n] |= fixed[n].is_none();
        };
        for l in roots {
            read(&mut live, l);
        }
        for n in (self.aig.first_and()..=self.aig.maxvar()).rev() {
            if let (true, Node::And(k)) = (live[n as usize], self.aig.kind(n)) {
                for l in self.aig.ands[k as usize] {
                    read(&mut live, l);
                }
            }
        }
        live
    }
}

/// What steps without an edge can do to the value that a register bit has before an edge.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Moves {
    /// Nothing.
    None,
    /// Only clear it: the value has a leaf that says whether it is cleared.
    Clears,
    /// Only set it.
    Sets,
    /// It has any value: a leaf of its own.
    Any,
}

impl Moves {
    /// Whether a step from the value `old` to `next` stays among the values.
    fn allow(self, graph: &mut Graph, old: Lit, next: Lit) -> bool {
        match self {
            Moves::None => old == next,
            Moves::Clears => graph.and(next, old ^ 1) == FALSE,
            Moves::Sets => graph.and(next ^ 1, old) == FALSE,
            Moves::Any => true,
        }
    }

    /// What can happen to `old` when a step leads to `next`, which is not allowed yet, and the values
    /// then. `leaf` is the leaf of the register bit before this edge.
    fn more(self, graph: &mut Graph, (old, next): (Lit, Lit), leaf: Lit) -> (Moves, Lit) {
        if self == Moves::None && Moves::Clears.allow(graph, old, next) {
            (Moves::Clears, graph.and(old, leaf))
        } else if self == Moves::None && Moves::Sets.allow(graph, old, next) {
            (Moves::Sets, graph.or(old, leaf))
        } else {
            (Moves::Any, leaf)
        }
    }
}

impl Phase<'_> {
    /// The value of latch `j` before the step; none for a gold register bit that has any value in each step.
    fn stored(&self, j: u32) -> Option<Lit> {
        match self.design.register(j) {
            None => Some(self.netlist[j as usize]),
            Some(k) => self.own[k]
                .or_else(|| Some(value_of(&self.netlist, self.map.gold[k].as_ref().copied()?))),
        }
    }

    /// Adds the states that steps without an edge lead to, when a step can have none.
    pub(super) fn rest(&mut self) {
        let &[edge] = self.design.claims.clocks.as_slice() else {
            return;
        };
        while self.rest_once(self.design.aig.kind(node(edge))) {}
    }

    /// The value of a leaf in a step without the edge `edge`, when it is one.
    fn at_rest(&self, edge: Node, n: Node) -> Option<bool> {
        match n {
            n if n == edge => Some(false),
            Node::Input(k) => self.design.level[k as usize],
            Node::Latch(j) => {
                let constant = self.stored(j).filter(|l| *l <= TRUE);
                constant.map(|l| l == TRUE)
            }
            Node::Const | Node::And(_) => None,
        }
    }

    /// Whether `w` is a member of `H`.
    fn is_held(&self, w: What) -> bool {
        match w {
            What::Register(k) => self.own[k as usize].is_none(),
            What::Flop(l) => !self.apart[l as usize],
            What::Fact(k) => !self.broken[k as usize],
            What::Compare(_) => false,
        }
    }

    /// The variables that read a member outside `H` in a step without the edge, and those that read a flop of a
    /// fact that does not hold. A claim says nothing about them, also when their value is a constant: only
    /// what is one value without them does not read them.
    fn reads_unheld(&self, edge: Node) -> [Vec<bool>; 2] {
        let d = self.design;
        let outside = |n: Node| match n {
            Node::Latch(j) => match d.register(j) {
                Some(k) => self.own[k].is_some(),
                None => self.apart[j as usize],
            },
            _ => false,
        };
        let unsure = |n: Node| match n {
            Node::Latch(j) => d
                .fact_of(self.map, j)
                .is_some_and(|k| self.broken[k as usize]),
            _ => false,
        };
        let known = |n: Node| !outside(n) && !unsure(n);
        let sure = d.fixed(&|n| {
            Some(n)
                .filter(|n| known(*n))
                .and_then(|n| self.at_rest(edge, n))
        });
        let mut out = [vec![false; sure.len()], vec![false; sure.len()]];
        for n in (1..=d.aig.maxvar()).filter(|n| sure[*n as usize].is_none()) {
            for (out, is) in out
                .iter_mut()
                .zip([&outside as &dyn Fn(Node) -> bool, &unsure])
            {
                out[n as usize] = match d.aig.kind(n) {
                    Node::And(k) => {
                        let of = d.aig.ands[k as usize];
                        of.iter().any(|l| out[node(*l) as usize])
                    }
                    other => is(other),
                };
            }
        }
        out
    }

    /// The values of the variables that `roots` read in a step without the edge.
    fn values_at_rest(
        &self,
        graph: &mut Graph,
        edge: Node,
        roots: impl Iterator<Item = Lit>,
    ) -> Vec<Lit> {
        let (d, t) = (self.design, self.step);
        let fixed = d.fixed(&|n| self.at_rest(edge, n));
        let live = d.open(roots, &fixed);
        d.values_where(graph, (&live, &fixed), &mut |g, n| match n {
            Node::Latch(j) => {
                let own = self.stored(j);
                own.unwrap_or_else(|| g.leaf(Name::Free(j, t)))
            }
            Node::Input(k) => g.leaf(Name::Input(k, t)),
            Node::Const | Node::And(_) => FALSE,
        })
    }

    /// Looks at one step without the edge `edge`. Whether there are more states now.
    fn rest_once(&mut self, edge: Node) -> bool {
        let (d, map) = (self.design, self.map);
        let any = |l: u32| self.moves[l as usize] == Moves::Any;
        // The points of the members of `H`, and of the register bits of gold with a value of their own.
        let own_of = |w: What| match w {
            What::Register(k) => {
                self.own[k as usize].filter(|_| !any(d.claims.registers[k as usize].latch))
            }
            What::Compare(_) | What::Flop(_) | What::Fact(_) => None,
        };
        let points: Vec<usize> = (0..self.points.len())
            .filter(|p| {
                let w = self.points[*p].what;
                self.is_held(w) || own_of(w).is_some()
            })
            .collect();
        // The flops with a value of their own: all but those with an entry that a claim is about.
        let mut follows = vec![false; d.aig.latches.len()];
        for p in self.points {
            if let What::Flop(l) = p.what {
                follows[l as usize] = !self.apart[l as usize];
            }
        }
        let flops: Vec<u32> = (0..d.aig.latch_count())
            .filter(|j| d.register(*j).is_none() && !any(*j) && !follows[*j as usize])
            .collect();
        let next = |j: &u32| d.aig.latches[*j as usize].next;

        let mut graph = std::mem::replace(&mut self.graph, Graph::new());
        let roots = points.iter().flat_map(|p| d.roots(map, &self.points[*p]));
        let v = self.values_at_rest(&mut graph, edge, roots.chain(flops.iter().map(next)));
        let [outside, unsure] = self.reads_unheld(edge);
        let mut moved: Vec<(What, u32, Lit)> = Vec::new();
        for j in flops {
            let to = value(&v, next(&j));
            if !self.moves[j as usize].allow(&mut graph, self.netlist[j as usize], to) {
                moved.push((What::Flop(j), j, to));
            }
        }
        let mut gone: Vec<What> = Vec::new();
        for p in points {
            let point = &self.points[p];
            if let (What::Register(k), Some(old)) = (point.what, own_of(point.what)) {
                let [gold, undefined, netlist] = point.lits.map(|l| value(&v, l));
                let to = graph.mux(undefined, netlist, gold);
                let latch = d.claims.registers[k as usize].latch;
                if !self.moves[latch as usize].allow(&mut graph, old, to) {
                    moved.push((point.what, latch, to));
                }
                continue;
            }
            let on_unsure = self.on_facts[p] && d.reads(map, point, &unsure);
            let (a, b) = d.sides(&mut graph, map, &v, point);
            if a != b && (on_unsure || d.reads(map, point, &outside)) {
                gone.push(point.what);
            }
        }
        self.graph = graph;
        let changed = !moved.is_empty() || !gone.is_empty();
        self.widen(&gone, moved);
        changed
    }

    /// Gives the register bits `moved`, each with its latch and its value after a step without an edge, the
    /// values that such steps lead to. Takes the members `gone` out of `H`: a register bit and a flop has
    /// any value then.
    fn widen(&mut self, gone: &[What], moved: Vec<(What, u32, Lit)>) {
        let t = self.step;
        for (w, latch, to) in moved {
            let leaf = self.graph.leaf(Name::Free(latch, t));
            let old = match w {
                What::Register(k) => self.own[k as usize].as_mut(),
                _ => self.netlist.get_mut(latch as usize),
            };
            if let Some(old) = old {
                let m = &mut self.moves[latch as usize];
                (*m, *old) = m.more(&mut self.graph, (*old, to), leaf);
            }
        }
        for w in gone {
            match *w {
                What::Register(k) => {
                    let latch = self.design.claims.registers[k as usize].latch;
                    self.own[k as usize] = Some(self.graph.leaf(Name::Free(latch, t)));
                    self.carried[k as usize] = false;
                    self.moves[latch as usize] = Moves::Any;
                }
                What::Flop(l) => {
                    self.apart[l as usize] = true;
                    self.netlist[l as usize] = self.graph.leaf(Name::Free(l, t));
                    self.moves[l as usize] = Moves::Any;
                }
                What::Fact(k) => self.broken[k as usize] = true,
                What::Compare(_) => {}
            }
        }
        self.follow();
    }
}
