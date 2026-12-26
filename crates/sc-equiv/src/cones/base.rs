//! The base: does the map hold at the end of the reset phase?
//!
//! The points say that a step keeps the map. The base says that it holds after the
//! `equiv.reset_steps` steps with the listed resets active, from every start of the netlist and
//! every start of gold that the check does not choose. From then on the points carry it.
//!
//! The check chooses the start of a gold register bit only by the rule "paired start": a bit without
//! an initial value starts at what its entry says, the start of a flop or a constant. Every other bit
//! has its initial value, or any value (a bit without an entry, for example).
//!
//! The steps of the reset phase are taken one by one. `H` is the set of the register bits for
//! which the map holds. In a step a bit whose proved point reads bits of `H` only is in `H` after
//! the step; no question is asked. For every other bit the claim of its point is asked on the
//! unrolled logic, from the starts on, with the resets at their active level. A bit for which it is
//! not proved carries its own logic to the next step, where an undefined value is the value of the
//! netlist (a start of gold is free to take it). A flop of the netlist with an entry is a register bit of
//! this kind too, but nothing chooses its start.
//!
//! The facts about flops of the netlist are in `H` too. A point that is proved for the states of the facts
//! only says nothing about a step before which one that it reads does not hold. No question here assumes
//! a fact: the unrolled logic has the flops themselves.
//!
//! The input pins of the library cells that are not modelled are claims of every step, the reset
//! phase included: their outputs are shared only while both sides fed them the same values so far.
//!
//! With chosen values for undefined bits the phase follows the run of gold that has them, in every
//! step the same functions of the state and the inputs of the step. A claim is asked with free values
//! first, and with those of the step when it stays open.
//!
//! With one clock and an asynchronous reset a step can have no edge. Any number of such steps can come before
//! each edge of the phase; [`super::between`] adds the states that they lead to.
//!
//! With several clocks the order of their edges is not known, so there are no steps to take one by
//! one: `sc_equiv_cert::cones::order` says what to ask, and [`AnyOrder`] answers.
//!
//! Cost: a step without a question costs one walk over the graph. A step with questions adds the
//! logic they read, which the constants of the resets fold.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Init, Lit};
use sc_equiv_cert::cones::file::Section;
use sc_equiv_cert::cones::logic::Name;
use sc_equiv_cert::cones::order::{self, Claim, Edges, Role};
use sc_equiv_model::miter::BadKind;
use sc_equiv_model::step::Step;
use sc_kernel::Job;
use sc_prove::{Cone, Goal, Verdict};

use super::Run;
use super::between::{At, Moves};
use super::certify;
use super::exact::Walk;
use super::fill::Choices;
use super::graph::{Edge, Graph, literal};
use super::map::RegisterMap;
use super::points::{Effort, Point, What, Work, ask};
use super::view::{Logic, get, reached, run};

/// What the base found.
#[derive(Clone, Debug, Default)]
pub(super) struct Base {
    /// The gold register bits for which the map is not proved after the reset phase.
    pub(super) registers: Vec<usize>,
    /// The flops of the netlist with an entry, by variable, for which it is not proved then.
    pub(super) flops: Vec<u32>,
    /// The facts of the map that are not proved then.
    pub(super) facts: Vec<usize>,
    /// The compared bits of cell input pins that are not proved in some step of the phase.
    pub(super) pins: Vec<usize>,
    /// The claims asked on unrolled logic.
    pub(super) asked: u64,
    /// The claims that folding decided.
    pub(super) folded: u64,
    pub(super) work: Work,
    /// The proofs of the claims that were asked, for the checker.
    pub(super) sections: Vec<Section>,
    /// With several clocks the edges of each after which the map holds, and the number of members that do
    /// not hold after any number of edges.
    pub(super) needs: Vec<u32>,
    pub(super) never: u64,
}

/// Whether the start of gold bit `k` agrees with its entry in step 0.
fn starts_right(step: &Step, map: &RegisterMap, k: usize) -> bool {
    let Some(e) = map.entry(k) else {
        return false;
    };
    let g = &step.gold[k];
    // The rule "paired start".
    if !g.has_init && g.start == Init::Free {
        return true;
    }
    let value = |i: Init| match i {
        Init::Zero => Some(false),
        Init::One => Some(true),
        Init::Free => None,
    };
    if e.to.is_const() {
        return value(g.start) == Some(e.to == Lit::TRUE);
    }
    let imp = match step.aig.node(e.to.var()) {
        Some(Node::Latch(id)) => step.aig.latch(id).map(|l| l.init),
        _ => None,
    };
    match imp.map(value) {
        Some(Some(v)) => value(g.start) == Some(v != e.to.is_negated()),
        Some(None) | None => false,
    }
}

/// The question of claims over one graph, and the node of the graph behind each leaf.
pub(super) fn cone_of(
    graph: &Graph,
    claims: &[(usize, Edge, Edge)],
) -> Result<(Cone, Vec<Goal>, Vec<usize>), Diagnostic> {
    let too_large = |e: sc_prove::ConeError| {
        Diagnostic::new(
            crate::codes::EQV0004,
            format!("the logic of a question: {e}"),
        )
    };
    let live = graph.reached(claims.iter().flat_map(|c| [c.1, c.2]));
    let leaves: Vec<usize> = (0..live.len())
        .filter(|n| live[*n] && graph.is_leaf(*n))
        .collect();
    let mut cone = Cone::new(u32::try_from(leaves.len()).unwrap_or(u32::MAX), graph.len());
    let mut at = vec![sc_prove::Lit::FALSE; graph.len()];
    for (n, k) in leaves.iter().zip(0..) {
        at[*n] = cone.leaf(k).map_err(too_large)?;
    }
    graph.copy(&live, &mut cone, &mut at).map_err(too_large)?;
    let goals = claims
        .iter()
        .map(|(_, a, b)| Goal::Equal(literal(&at, *a), literal(&at, *b)))
        .collect();
    Ok((cone, goals, leaves))
}

/// The graph of the unrolled logic, and the names of its variables, by node.
pub(super) struct Unrolled {
    pub(super) graph: Graph,
    pub(super) names: BTreeMap<usize, Name>,
    /// The leaf of each name: a step reads an input more than once, and it is one variable.
    pub(super) leaves: BTreeMap<Name, Edge>,
}

impl Unrolled {
    pub(super) fn leaf(&mut self, name: Name) -> Edge {
        *self.leaves.entry(name).or_insert_with(|| {
            let e = self.graph.leaf();
            self.names.insert(e.node(), name);
            e
        })
    }
}

impl Logic for Unrolled {
    type V = Edge;
    fn constant(&mut self, one: bool) -> Edge {
        self.graph.constant(one)
    }
    fn not(&self, v: &Edge) -> Edge {
        !*v
    }
    fn and(&mut self, a: &Edge, b: &Edge) -> Edge {
        self.graph.and(*a, *b)
    }
}

/// For which register bits the map holds before a step.
pub(super) struct Holds {
    /// The gold register bits, by position.
    pub(super) gold: Vec<bool>,
    /// The flops of the netlist with an entry for which it does not, by variable.
    pub(super) apart: BTreeSet<u32>,
    /// The facts that do not hold, by position in the map.
    pub(super) broken: BTreeSet<usize>,
}

/// The state of the unrolling before a step.
#[derive(Default)]
pub(super) struct State {
    /// The register bits of the netlist, by variable.
    pub(super) netlist: BTreeMap<u32, Edge>,
    /// The gold register bits for which the map is not known to hold, by position.
    pub(super) gold: BTreeMap<u32, Edge>,
    /// What the steps without an edge before the next one can do to a register bit, by variable. One that is not
    /// here keeps its value.
    pub(super) moves: BTreeMap<u32, Moves>,
}

/// What stays the same over the steps of the reset phase.
pub(super) struct Phase<'a> {
    pub(super) step: &'a Step,
    pub(super) map: &'a RegisterMap,
    pub(super) points: &'a [Point],
    pub(super) choices: &'a Choices,
    pub(super) effort: &'a Effort,
    pub(super) job: &'a Job,
    /// Whether the claims for free values are left out, for a test.
    pub(super) open_for_free: bool,
    /// The level of each reset input in the phase, by variable, and 1 for the edge of the one clock.
    pub(super) levels: BTreeMap<u32, bool>,
}

fn start_of(graph: &mut Unrolled, i: Init, latch: u32) -> Edge {
    match i {
        Init::Zero => Edge::FALSE,
        Init::One => Edge::TRUE,
        Init::Free => graph.leaf(Name::Start(latch)),
    }
}

impl Phase<'_> {
    /// The value of what stands for the flop of variable `v` in the state `netlist`.
    pub(super) fn entry_of(&self, netlist: &BTreeMap<u32, Edge>, v: u32) -> Option<Edge> {
        let to = self.map.flop(v)?.to;
        Some(if to.is_const() {
            Edge::FALSE.flip(to == Lit::TRUE)
        } else {
            netlist[&to.var()].flip(to.is_negated())
        })
    }

    /// The state before step 0. `holds` says which gold bits start where the map says. A flop has any
    /// start, and an entry of it holds when both start at one constant.
    fn start(
        &self,
        graph: &mut Unrolled,
        (bits, flops, facts): (&[usize], &[u32], &[usize]),
        holds: &mut Holds,
    ) -> State {
        let mut state = State::default();
        for l in &self.step.imp {
            state.netlist.insert(l.var(), self.start_of(graph, l.var()));
        }
        let differs = |v: &&u32| self.entry_of(&state.netlist, **v) != Some(state.netlist[*v]);
        holds.apart = flops.iter().filter(differs).copied().collect();
        for k in facts {
            let f = &self.map.facts()[*k].fact;
            let start = |v: &u32| match state.netlist[v] {
                Edge::FALSE => Some(false),
                Edge::TRUE => Some(true),
                _ => None,
            };
            let starts: Vec<Option<bool>> = f.flops.iter().map(start).collect();
            if !f.holds_from(&starts) {
                holds.broken.insert(*k);
            }
        }
        for k in bits.iter().filter(|k| !holds.gold[**k]) {
            let e = self.start_of(graph, self.step.gold[*k].latch.var());
            state.gold.insert(index(*k), e);
        }
        let is_leaf = |e: &Edge| ![Edge::FALSE, Edge::TRUE].contains(e);
        let gold = state.gold.iter().filter(|(_, e)| is_leaf(e));
        let gold = gold.map(|(k, _)| self.step.gold[*k as usize].latch.var());
        let netlist = state.netlist.iter().filter(|(_, e)| is_leaf(e));
        let any = netlist.map(|(v, _)| *v).chain(gold);
        state.moves = any.map(|v| (v, Moves::Any)).collect();
        state
    }

    /// The start of the register bit of variable `v`.
    fn start_of(&self, graph: &mut Unrolled, v: u32) -> Edge {
        match self.step.aig.node(v) {
            Some(Node::Latch(id)) => {
                let init = self.step.aig.latch(id).map_or(Init::Free, |l| l.init);
                start_of(graph, init, index(id.index()))
            }
            _ => start_of(graph, Init::Free, u32::MAX),
        }
    }

    /// The value of register bit or input `v` in step `t` from `state`.
    fn leaf(&self, graph: &mut Unrolled, state: &State, holds: &Holds, (v, t): (u32, u32)) -> Edge {
        let Some(k) = self.map.bit(v) else {
            if let Some(e) = state.netlist.get(&v) {
                return *e;
            }
            return match self.levels.get(&v) {
                Some(true) => Edge::TRUE,
                Some(false) => Edge::FALSE,
                None => graph.leaf(certify::name(self.step, v, t)),
            };
        };
        match self.map.entry(k) {
            // A bit without an entry is any value in every step.
            None => graph.leaf(certify::name(self.step, v, t)),
            Some(_) if !holds.gold[k] => state.gold[&index(k)],
            Some(e) if e.to.is_const() => Edge::FALSE.flip(e.to == Lit::TRUE),
            Some(e) => state.netlist[&e.to.var()].flip(e.to.is_negated()),
        }
    }

    /// Takes step `t` from `state` and asks the points `open` on it. Returns the position in
    /// `open` of each claim that is not proved, and the next state, which is empty in the last step.
    fn take(
        &self,
        graph: &mut Unrolled,
        state: &State,
        holds: &Holds,
        open: &[usize],
        (t, last): (u32, bool),
        out: &mut Base,
    ) -> Result<(Vec<usize>, State), Diagnostic> {
        let netlist_next = || {
            self.step
                .imp
                .iter()
                .filter(|_| !last)
                .filter_map(|l| Some((l.var(), self.step.next_of(l.var())?)))
        };
        let roots = open
            .iter()
            .flat_map(|p| self.points[*p].roots(self.map))
            .chain(netlist_next().map(|n| n.1));
        let live = reached(self.step, roots);
        let mut leaf = |g: &mut Unrolled, v: u32| self.leaf(g, state, holds, (v, t));
        let mut vals = run(self.step, &live, graph, &mut leaf);
        let mut now = self.rows(graph, &vals, open);
        let mut wrong: Vec<usize> = (0..open.len()).collect();
        wrong = self.ask(graph, &now, &wrong, (t, false), out)?;
        if !self.choices.is_empty() {
            let values = self.choices.values(graph, &mut leaf);
            vals = run(self.step, &live, graph, &mut |g, v| {
                let value = self.choices.get(g, &values, v);
                value.unwrap_or_else(|| leaf(g, v))
            });
            now = self.rows(graph, &vals, open);
            wrong = self.ask(graph, &now, &wrong, (t, true), out)?;
        }
        let mut next = State::default();
        if !last {
            for (v, n) in netlist_next() {
                next.netlist.insert(v, get(graph, &vals, n));
            }
            // A flop whose claim holds has the value of its entry, as the checker takes it.
            let apart: BTreeSet<usize> = wrong.iter().map(|k| open[*k]).collect();
            for (p, k) in self.points.iter().zip(0..) {
                if let What::Flop(v) = p.what
                    && !apart.contains(&k)
                    && let Some(e) = self.entry_of(&next.netlist, v)
                {
                    next.netlist.insert(v, e);
                }
            }
            for k in &wrong {
                if let What::Register(bit) = self.points[open[*k]].what {
                    // An undefined value is the one of the netlist.
                    let [gold, undefined, imp] = now[*k];
                    let e = graph.mux(&undefined, &imp, &gold);
                    next.gold.insert(index(bit), e);
                }
            }
        }
        Ok((wrong, next))
    }
}

impl Phase<'_> {
    /// Gold, where it is undefined, and the netlist, for each of the points `open`.
    pub(super) fn rows(
        &self,
        graph: &mut Unrolled,
        vals: &[Edge],
        open: &[usize],
    ) -> Vec<[Edge; 3]> {
        let points = open.iter().map(|p| self.points[*p]);
        let row = |p: Point| {
            if let What::Fact(k) = p.what {
                let next: Vec<Edge> = p.roots(self.map).map(|l| get(graph, vals, l)).collect();
                let holds = self.map.facts()[k].fact.holds(graph, &next);
                return [Edge::TRUE, Edge::FALSE, holds];
            }
            p.lits().map(|l| get(graph, vals, l))
        };
        points.map(row).collect()
    }

    /// Asks the claims `which` of `rows` in step `t`; gives those that are not proved.
    fn ask(
        &self,
        graph: &mut Unrolled,
        rows: &[[Edge; 3]],
        which: &[usize],
        (t, chosen): (u32, bool),
        out: &mut Base,
    ) -> Result<Vec<usize>, Diagnostic> {
        let mut claims = Vec::new();
        for k in which {
            let [gold, undefined, imp] = rows[*k];
            let g = &mut graph.graph;
            let sides = (g.or(gold, undefined), g.or(imp, undefined));
            if sides.0 == sides.1 {
                out.folded += u64::from(!chosen);
            } else {
                claims.push((*k, sides.0, sides.1));
            }
        }
        if claims.is_empty() {
            return Ok(Vec::new());
        }
        if self.open_for_free && !chosen && !self.choices.is_empty() {
            return Ok(claims.into_iter().map(|c| c.0).collect());
        }
        let (cone, goals, leaves) = cone_of(&graph.graph, &claims)?;
        let (verdicts, proof, work) = ask(&cone, &goals, self.effort, self.job)?;
        let name = |i: u32| graph.names[&leaves[i as usize]];
        let section = certify::section(&cone, proof, name, (Some(t), chosen, false));
        out.sections.push(section);
        out.asked += goals.len() as u64;
        out.work = out.work.plus(work);
        let open = |v: &Verdict| !matches!(v, Verdict::Proved { .. });
        let wrong = claims.iter().zip(&verdicts).filter(|(_, v)| open(v));
        Ok(wrong.map(|(c, _)| c.0).collect())
    }
}

impl Phase<'_> {
    /// The points that a step with the edge asks when `holds` says what holds before it: the members and pins
    /// that read something that does not. `bits` are the gold register bits with a point.
    fn asked(
        &self,
        walk: &Walk<'_>,
        bits: &[usize],
        holds: &Holds,
        (proved, on_facts): (&[bool], &[bool]),
    ) -> Vec<usize> {
        let wrong = bits.iter().filter(|k| !holds.gold[**k]);
        let wrong = wrong.map(|k| self.step.gold[*k].latch);
        let apart = holds.apart.iter().map(|v| Lit::new(*v, false));
        let reads_wrong = walk.reading(wrong.chain(apart));
        let mut unsure = vec![false; self.points.len()];
        if !holds.broken.is_empty() {
            unsure = walk.reading_facts(&holds.broken);
        }
        (0..self.points.len())
            .filter(|p| {
                let asked = match self.points[*p].what {
                    What::Register(_) | What::Flop(_) | What::Fact(_) => true,
                    What::Compare(k) => self.step.compares[k].kind == BadKind::CellInput,
                };
                asked && (reads_wrong[*p] || !proved[*p] || on_facts[*p] && unsure[*p])
            })
            .collect()
    }
}

/// The edges of each clock that a phase could have, to tell the user how many the map needs when
/// it does not hold after those that it has.
const MORE_EDGES: u32 = 64;

/// The clocks that a signal reads.
struct Clocks;

impl Logic for Clocks {
    type V = Edges;
    fn constant(&mut self, _: bool) -> Edges {
        Edges::Free
    }
    fn not(&self, v: &Edges) -> Edges {
        *v
    }
    fn and(&mut self, a: &Edges, b: &Edges) -> Edges {
        match (*a, *b) {
            (Edges::Free, x) | (x, Edges::Free) => x,
            (Edges::One(x), Edges::One(y)) if x == y => *a,
            _ => Edges::Many,
        }
    }
}

/// The search as the one that answers the questions of a reset phase with several clocks. The leaves are
/// those of the claims about one step, but for what does not hold: that has a value of its own.
struct AnyOrder<'a> {
    phase: &'a Phase<'a>,
    walk: &'a Walk<'a>,
    on_facts: &'a [bool],
    out: Base,
}

impl AnyOrder<'_> {
    /// The variables of the members that `inside` leaves out, and the facts.
    fn outside(&self, inside: &[bool]) -> (BTreeSet<u32>, BTreeSet<usize>) {
        let (mut vars, mut facts) = (BTreeSet::new(), BTreeSet::new());
        for (p, _) in self.phase.points.iter().zip(inside).filter(|x| !*x.1) {
            match p.what {
                What::Register(k) => _ = vars.insert(self.phase.step.gold[k].latch.var()),
                What::Flop(v) => _ = vars.insert(v),
                What::Fact(k) => _ = facts.insert(k),
                What::Compare(_) => {}
            }
        }
        (vars, facts)
    }

    /// The claims for the phase. `proved` says which points hold.
    fn claims(&self, proved: &[bool]) -> Vec<Claim> {
        let p = self.phase;
        let (step, map) = (p.step, p.map);
        let clocks: BTreeMap<u32, u32> = { step.ticks.iter().zip(0..) }
            .map(|(t, k)| (t.input.var(), k))
            .collect();
        let live = reached(step, p.points.iter().flat_map(|p| p.roots(map)));
        let reads = run(step, &live, &mut Clocks, &mut |_, v| {
            clocks.get(&v).map_or(Edges::Free, |k| Edges::One(*k))
        });
        // A constant, or none for any value.
        let start = |v: u32| match step.aig.node(v) {
            Some(Node::Latch(id)) => match step.aig.latch(id).map(|l| l.init) {
                Some(Init::Zero) => Some(false),
                Some(Init::One) => Some(true),
                _ => None,
            },
            _ => None,
        };
        let of = |(p, proved): (&Point, &bool)| {
            let (role, holds) = match p.what {
                What::Compare(k) if step.compares[k].kind == BadKind::CellInput => {
                    (Role::Pin, false)
                }
                What::Compare(_) => (Role::Other, false),
                What::Register(k) => (Role::Member, starts_right(step, map, k)),
                What::Flop(v) => {
                    let to = map.flop(v).map(|e| e.to);
                    let to = to.and_then(|to| {
                        if to.is_const() {
                            Some(to == Lit::TRUE)
                        } else {
                            start(to.var()).map(|x| x != to.is_negated())
                        }
                    });
                    (Role::Member, to.is_some() && start(v) == to)
                }
                What::Fact(k) => {
                    let f = &map.facts()[k].fact;
                    let starts: Vec<Option<bool>> = f.flops.iter().map(|v| start(*v)).collect();
                    (Role::Member, f.holds_from(&starts))
                }
            };
            let clocks = p.roots(map).map(|l| get(&Clocks, &reads, l));
            Claim {
                role,
                edges: clocks.fold(Edges::Free, |a, b| Clocks.and(&a, &b)),
                start: holds,
                proved: *proved,
            }
        };
        p.points.iter().zip(proved).map(of).collect()
    }
}

impl order::Ask for AnyOrder<'_> {
    type Error = Diagnostic;

    fn reads_outside(&mut self, inside: &[bool]) -> Vec<bool> {
        let (vars, facts) = self.outside(inside);
        let mut reads = self.walk.reading(vars.iter().map(|v| Lit::new(*v, false)));
        if !facts.is_empty() {
            let unsure = self.walk.reading_facts(&facts);
            for ((r, u), on) in reads.iter_mut().zip(unsure).zip(self.on_facts) {
                *r |= *on && u;
            }
        }
        reads
    }

    fn ask(&mut self, q: &order::Question<'_>) -> Result<Vec<bool>, Diagnostic> {
        let p = self.phase;
        let (step, map) = (p.step, p.map);
        let (outside, _) = self.outside(q.inside);
        let edge = q.edge.map(|c| step.ticks[c as usize].input.var());
        let mut leaf = |g: &mut Unrolled, v: u32| {
            if let Some(high) = p.levels.get(&v) {
                return Edge::FALSE.flip(*high);
            }
            if edge == Some(v) {
                return Edge::TRUE;
            }
            match map.stands_for(v).filter(|_| !outside.contains(&v)) {
                Some(l) if l.is_const() => Edge::FALSE.flip(l == Lit::TRUE),
                Some(l) => g.leaf(certify::name(step, l.var(), 0)).flip(l.is_negated()),
                None => g.leaf(certify::name(step, v, 0)),
            }
        };
        let mut graph = Unrolled {
            graph: Graph::new(),
            names: BTreeMap::new(),
            leaves: BTreeMap::new(),
        };
        let live = reached(step, q.claims.iter().flat_map(|k| p.points[*k].roots(map)));
        let vals = run(step, &live, &mut graph, &mut leaf);
        let rows = p.rows(&mut graph, &vals, q.claims);
        let mut wrong: Vec<usize> = (0..q.claims.len()).collect();
        wrong = p.ask(&mut graph, &rows, &wrong, (q.number, false), &mut self.out)?;
        if !p.choices.is_empty() && !wrong.is_empty() {
            let values = p.choices.values(&mut graph, &mut leaf);
            let vals = run(step, &live, &mut graph, &mut |g, v| {
                let value = p.choices.get(g, &values, v);
                value.unwrap_or_else(|| leaf(g, v))
            });
            let rows = p.rows(&mut graph, &vals, q.claims);
            wrong = p.ask(&mut graph, &rows, &wrong, (q.number, true), &mut self.out)?;
        }
        let mut holds = vec![true; q.claims.len()];
        for k in wrong {
            holds[k] = false;
        }
        Ok(holds)
    }
}

/// The base of a run with several clocks.
fn any_order(
    phase: &Phase<'_>,
    walk: &Walk<'_>,
    (proved, on_facts): (&[bool], &[bool]),
    steps: u32,
) -> Result<Base, Diagnostic> {
    let mut ask = AnyOrder {
        phase,
        walk,
        on_facts,
        out: Base::default(),
    };
    let claims = ask.claims(proved);
    let clocks = index(phase.step.ticks.len());
    let end = order::settle(&claims, (clocks, steps, steps), &mut ask)?;
    let (mut needs, mut never) = (end.needs, end.never.len());
    if !end.open.is_empty() {
        // The checker makes no such claim, so the proofs are of no use.
        let kept = std::mem::take(&mut ask.out);
        let longer = order::settle(&claims, (clocks, steps, MORE_EDGES), &mut ask)?;
        (needs, never) = (longer.needs, longer.never.len());
        if !longer.pins.is_empty() {
            // A longer phase says nothing: a cell input does not hold in it.
            never = end.open.len();
        }
        let more = std::mem::replace(&mut ask.out, kept);
        ask.out.work = ask.out.work.plus(more.work);
    }
    let mut out = ask.out;
    // A cell input that does not hold leaves nothing to say about the registers.
    if end.pins.is_empty() {
        out.needs = needs;
    }
    out.never = never as u64;
    let compare = |k: &usize| match phase.points[*k].what {
        What::Compare(pin) => Some(pin),
        What::Register(_) | What::Flop(_) | What::Fact(_) => None,
    };
    out.pins = end.pins.iter().filter_map(compare).collect();
    for k in end.open {
        match phase.points[k].what {
            What::Compare(_) => {}
            What::Register(k) => out.registers.push(k),
            What::Flop(v) => out.flops.push(v),
            What::Fact(k) => out.facts.push(k),
        }
    }
    Ok(out)
}

/// Checks the base for the register bits that `points` read. `proved` says which points hold, and
/// `on_facts` which of them only in the states of the facts.
///
/// # Errors
/// A diagnostic of the job, or of logic that is too large.
pub(super) fn check(
    this: &Run<'_>,
    points: &[Point],
    (proved, on_facts): (&[bool], &[bool]),
) -> Result<Base, Diagnostic> {
    let (step, map) = (this.step, &this.map);
    let reset_steps = this.cfg.reset_steps;
    let edge = |p: &Point| p.with_edge(step, map);
    let points = &points.iter().map(edge).collect::<Vec<Point>>()[..];
    let walk = Walk::new(step, map, points);
    let mut phase = Phase {
        step,
        map,
        points,
        choices: &this.choices,
        effort: &this.effort,
        job: this.job,
        open_for_free: this.cfg.faults.contains(&super::Fault::OpenForFree),
        levels: step.resets.iter().map(|r| (r.2.var(), r.1)).collect(),
    };
    if step.ticks.len() > 1 {
        return any_order(&phase, &walk, (proved, on_facts), reset_steps);
    }
    let mut out = Base::default();
    // The register bits with a point, which are those with an entry that a cone reads.
    let mut bits: Vec<usize> = Vec::new();
    let mut flops: Vec<u32> = Vec::new();
    let mut facts: Vec<usize> = Vec::new();
    for p in points {
        match p.what {
            What::Register(k) => bits.push(k),
            What::Flop(v) => flops.push(v),
            What::Fact(k) => facts.push(k),
            What::Compare(_) => {}
        }
    }
    let mut holds = Holds {
        gold: vec![true; step.gold.len()],
        apart: BTreeSet::new(),
        broken: BTreeSet::new(),
    };
    for k in &bits {
        holds.gold[*k] = starts_right(step, map, *k);
    }
    let mut graph = Unrolled {
        graph: Graph::new(),
        names: BTreeMap::new(),
        leaves: BTreeMap::new(),
    };
    // The claims for a step without the edge of the one clock.
    let resting = points.iter();
    let resting = resting.map(|p| p.resting(step, map).unwrap_or(*p));
    let resting: Vec<Point> = resting.collect();
    let mut state = phase.start(&mut graph, (&bits, &flops, &facts), &mut holds);
    // Each step of the phase has the edge of the one clock.
    let edge = step.ticks.first().map(|t| (t.input.var(), true));
    phase.levels.extend(edge);
    for t in 0..reset_steps {
        let is_whole = bits.iter().all(|k| holds.gold[*k]);
        if !is_whole || !holds.apart.is_empty() || !holds.broken.is_empty() {
            let mut at = At {
                state: &mut state,
                holds: &mut holds,
                t,
            };
            let of = Phase {
                points: &resting,
                levels: phase.levels.clone(),
                ..phase
            };
            of.rest(&mut graph, &mut at, (proved, on_facts));
        }
        let open = phase.asked(&walk, &bits, &holds, (proved, on_facts));
        if open.is_empty() {
            // Every bit and every pin holds after this step, and so in every later one.
            holds.gold.fill(true);
            holds.apart.clear();
            holds.broken.clear();
            break;
        }
        let last = t + 1 == reset_steps;
        let (wrong, next) = phase.take(&mut graph, &state, &holds, &open, (t, last), &mut out)?;
        state = next;
        holds.gold.fill(true);
        holds.apart.clear();
        holds.broken.clear();
        for k in wrong {
            match points[open[k]].what {
                What::Compare(pin) => out.pins.push(pin),
                What::Register(bit) => holds.gold[bit] = false,
                What::Flop(v) => _ = holds.apart.insert(v),
                What::Fact(k) => _ = holds.broken.insert(k),
            }
        }
        if !out.pins.is_empty() {
            // The two sides fed a cell different values: its outputs are not one value any more.
            break;
        }
    }
    out.registers = bits.into_iter().filter(|k| !holds.gold[*k]).collect();
    out.flops = holds.apart.into_iter().collect();
    out.facts = holds.broken.into_iter().collect();
    Ok(out)
}

/// A position as a key.
pub(super) fn index(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(u32::MAX)
}
