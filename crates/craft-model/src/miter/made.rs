//! The clocks that a design makes: the pairs of the two designs, what is compared about them, and their edges in a
//! graph from reset.
//!
//! # One step
//!
//! A made clock has two edges, `t+` and `t-`, free inputs like those of a port. The made clocks of the two designs
//! that a pair joins share them. The two designs have such an edge at the same moments when both give the clock
//! the same value in every state, for every input and every level. So a shared pair of edges is written as the two
//! outputs of a cell that is not modelled, and its input pins are what has to hold ([`pins`]):
//!
//! - *value*: gold and the implementation drive the clock with one value where gold defines it;
//! - *defined*: gold defines it.
//!
//! What a cell needs is what a shared edge needs: the pins hold in every step from the start on, and what reads the
//! outputs rests on them. A pair whose clocks read the levels of other ports is no pair ([`classes`]). A made clock
//! without a pair has edges that only its own design reads.
//!
//! # From reset
//!
//! In a graph from reset nothing is shared: each side makes the edges from the value of its own clock ([`derive()`]).
//! `seen` is the level after the last edge that came. With the state `s` and the inputs before the step and the
//! levels `L'` after its port edges the value is `c(s, L')`:
//!
//! - an edge comes when `c(s, L')` is not `seen`. So the change of a level gives its edge at the same moment, before any
//!   register changes, and the change of a register gives it in the next step;
//! - the change that a register makes in this very step may give its edge in this step already. The clocked process
//!   can run before the other registers of the moment have their new values, or after it (IEEE 1800-2023 4.7). An
//!   input for each edge asks for the first order, and the next step says whether the change did come ([`Run::wrong`]).
//!
//! No port has an edge while a made clock waits for one. At the start a made clock may have the edge from x to its first
//! value or not (9.4.2, Table 9-2), by another input. Outputs are compared when no clock waits.
//!
//! A clock whose value depends on registers of several clocks, one of them made, can go up and down within one
//! moment. The two orders above do not have that, so no difference is shown then ([`Run::quiet`]). The same holds from the
//! moment on at which the asynchronous reset of a register begins that a made clock depends on.
//!
//! Cost: the pairing visits each made clock and pair once. [`derive()`] copies the graph once, with the logic of each made
//! clock three more times.

#![allow(
    clippy::trivially_copy_pass_by_ref,
    clippy::many_single_char_names,
    clippy::similar_names,
    reason = "bits a, b, c, g, v, x and the clock k are the names of the rules; Rules is passed by reference like in the blasters"
)]

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_core::hier_name::{HierPath, seg};

use super::{Sides, Tick, internal, internal_msg};
use crate::aig::aig::Node;
use crate::aig::{Aig, AigBuilder, Init, LatchId, Lit};
use crate::blast::XLit;
use crate::blast::logic::G;
use crate::ir::Dir;
use crate::rules::Rules;
use crate::seq::{CellPin, ClockNets, Encoded, MadeRoot};
use craft_model_aig::Side;

/// Two made clocks that may be one: positions among the made clocks of gold and of the implementation
/// ([`crate::step::MadeClock::index`]). It is a guess of the caller. A wrong one costs a proof.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct ClockPair {
    /// The clock of gold.
    pub gold: u32,
    /// The clock of the implementation.
    pub imp: u32,
    /// Whether one is the inverse of the other.
    pub inverted: bool,
}

/// The made clocks that share their edges: the position of each and whether it is the inverse of the first one of
/// gold.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Class {
    pub gold: Vec<(usize, bool)>,
    pub imp: Vec<(usize, bool)>,
    /// What the bits that are compared about it are named after.
    pub label: String,
}

/// A seeded fault of the mutation tests.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Fault {
    /// The values of a pair are not compared.
    NoValue,
    /// Nothing asks whether gold defines the clock.
    NoDefined,
    /// Clocks that read the levels of other ports are a pair.
    NoPorts,
    /// Clocks without a pair share their edges.
    NoPair,
    /// The edges come at any time in a graph from reset.
    FreeEdges,
    /// One order of the edges only is known.
    OneOrder,
}

#[cfg(feature = "mutation-controls")]
pub(super) fn has(rules: &Rules, fault: Fault) -> bool {
    use crate::rules::Mutation;
    let of = match fault {
        Fault::NoValue => Mutation::MadeClockValueUnchecked,
        Fault::NoDefined => Mutation::MadeClockMayBeX,
        Fault::NoPorts => Mutation::MadeClockPortsIgnored,
        Fault::NoPair => Mutation::MadeClockSharedUnpaired,
        Fault::FreeEdges => Mutation::MadeClockEdgesFree,
        Fault::OneOrder => Mutation::MadeClockOneOrder,
    };
    rules.mutation() == Some(of)
}

#[cfg(not(feature = "mutation-controls"))]
pub(super) fn has(_rules: &Rules, _fault: Fault) -> bool {
    false
}

/// The pairs by name: clocks with a name in common, for each clock of gold the one with the most of them.
pub(crate) fn by_name(gold: &[MadeRoot], imp: &[MadeRoot]) -> Vec<ClockPair> {
    let mut of: BTreeMap<&str, Vec<u32>> = BTreeMap::new();
    for (m, k) in imp.iter().zip(0..) {
        for n in &m.names {
            of.entry(n).or_default().push(k);
        }
    }
    let mut out = Vec::new();
    for (m, gold) in gold.iter().zip(0..) {
        let mut votes: BTreeMap<u32, usize> = BTreeMap::new();
        for k in m.names.iter().filter_map(|n| of.get(n.as_str())).flatten() {
            *votes.entry(*k).or_default() += 1;
        }
        let best = votes.iter().max_by_key(|(k, n)| (**n, u32::MAX - **k));
        out.extend(best.map(|(imp, _)| ClockPair {
            gold,
            imp: *imp,
            inverted: false,
        }));
    }
    out
}

/// A made clock: its side and its position there.
type Clock = (Side, usize);

/// The clocks that share their edges. Only clocks that read the levels of the same ports are a pair: the edge of a clock
/// that reads a level comes with the edge of the port, and the one of a register after it.
pub(crate) fn classes(
    [gold, imp]: [&ClockNets; 2],
    pairs: &[ClockPair],
    rules: &Rules,
) -> Vec<Class> {
    let (gold, imp) = (&gold.made, &imp.made);
    let mut next: BTreeMap<Clock, Vec<(Clock, bool)>> = BTreeMap::new();
    for p in pairs {
        let (g, i) = (p.gold as usize, p.imp as usize);
        let (Some(a), Some(b)) = (gold.get(g), imp.get(i)) else {
            continue;
        };
        if a.ports == b.ports || has(rules, Fault::NoPorts) {
            let (g, i, inverted) = ((Side::Gold, g), (Side::Impl, i), p.inverted);
            next.entry(g).or_default().push((i, inverted));
            next.entry(i).or_default().push((g, inverted));
        }
    }
    let mut seen: BTreeSet<Clock> = BTreeSet::new();
    let mut out = Vec::new();
    for first in (0..gold.len()).map(|k| (Side::Gold, k)) {
        if !next.contains_key(&first) || seen.contains(&first) {
            continue;
        }
        let mut class = Class::default();
        let mut work = vec![(first, false)];
        while let Some((at, inverted)) = work.pop() {
            if !seen.insert(at) {
                continue;
            }
            match at.0 {
                Side::Gold => class.gold.push((at.1, inverted)),
                Side::Impl => class.imp.push((at.1, inverted)),
            }
            let of = next.get(&at).into_iter().flatten();
            work.extend(of.map(|(at, x)| (*at, inverted != *x)));
        }
        out.push(class);
    }
    out
}

/// Names the clocks: those of a class have one label, and every other one its own.
pub(crate) fn label(nets: [&mut ClockNets; 2], classes: &mut [Class], rules: &Rules) {
    let [gold, imp] = nets;
    let mut taken: BTreeSet<String> = BTreeSet::new();
    let mut new = |of: &MadeRoot, more: &str| {
        let name = of.names.first().map_or("without a name", String::as_str);
        let mut text = format!("made clock {name}{more}");
        let mut k = 1;
        while !taken.insert(text.clone()) {
            k += 1;
            text = format!("made clock {name}{more} ({k})");
        }
        text
    };
    let mut done = [vec![false; gold.made.len()], vec![false; imp.made.len()]];
    for c in classes {
        let Some((first, _)) = c.gold.first() else {
            continue;
        };
        let text = new(&gold.made[*first], "");
        c.label.clone_from(&text);
        for (side, (nets, of)) in [(&mut *gold, &c.gold), (&mut *imp, &c.imp)]
            .into_iter()
            .enumerate()
        {
            for (k, inverted) in of {
                nets.made[*k].label.clone_from(&text);
                nets.made[*k].inverted = *inverted;
                done[side][*k] = true;
            }
        }
    }
    let apart = has(rules, Fault::NoPair);
    for (nets, (done, side)) in [&mut *gold, &mut *imp]
        .into_iter()
        .zip(done.iter().zip([" of gold", " of the implementation"]))
    {
        for (k, m) in nets.made.iter_mut().enumerate().filter(|(k, _)| !done[*k]) {
            m.label = if apart {
                format!("made clock number {k}")
            } else {
                new(m, side)
            };
            m.inverted = false;
        }
    }
}

/// What is compared about the clocks of a class: for each pin its name, the clocks of the two sides, and whether it is
/// about what gold leaves undefined. One clock of each side is compared with all of the other.
fn asked(c: &Class, rules: &Rules) -> Vec<(String, usize, usize, bool)> {
    let mut out = Vec::new();
    let more = |name: &str, k: usize| {
        if k == 0 {
            name.to_owned()
        } else {
            format!("{name}.{k}")
        }
    };
    if !has(rules, Fault::NoValue) {
        for i in 0..c.imp.len() {
            out.push((more("value", i), 0, i, false));
        }
        for g in 1..c.gold.len() {
            out.push((more("same", g), g, 0, false));
        }
    }
    if !has(rules, Fault::NoDefined) {
        for g in 0..c.gold.len() {
            out.push((more("defined", g), g, 0, true));
        }
    }
    out
}

/// The number of bits that [`pins`] gives.
pub(crate) fn count(classes: &[Class], rules: &Rules) -> u64 {
    classes.iter().map(|c| asked(c, rules).len() as u64).sum()
}

fn cell(key: &HierPath, inst: &str, port: String, dir: Dir, bits: Vec<XLit>) -> CellPin {
    CellPin {
        inst: inst.to_owned(),
        key: key.clone(),
        port,
        dir,
        bits,
        edge: None,
        made_edge: None,
        is_made: true,
    }
}

/// The cell that stands for the edges of made clock number `k`. The caller refuses a design with a cell of this name.
fn key_of(k: usize) -> Result<HierPath, Vec<Diagnostic>> {
    let text = format!("made clock {k}");
    let s = seg(&text).map_err(|e| internal_msg(format!("the {text} has no name: {e}")))?;
    Ok(HierPath::root().join(s))
}

/// The pins of the cells that stand for the made clocks, for gold and the implementation. `edges` and `opens` are the
/// inputs that are their outputs.
pub(crate) fn pins(
    classes: &[Class],
    (ge, ie): (&Encoded, &Encoded),
    [edges, opens]: &[BTreeMap<(String, bool), Lit>; 2],
    rules: &Rules,
) -> Result<[Vec<CellPin>; 2], Vec<Diagnostic>> {
    let mut out = [Vec::new(), Vec::new()];
    let turned = |x: XLit, inverted: bool| XLit {
        v: if inverted { !x.v } else { x.v },
        ..x
    };
    let labels = classes.iter().map(|c| &c.label);
    let labels: BTreeSet<&String> = labels.chain(edges.keys().map(|e| &e.0)).collect();
    let mut keys: BTreeMap<&String, HierPath> = BTreeMap::new();
    for (k, label) in labels.into_iter().enumerate() {
        keys.insert(label, key_of(k)?);
    }
    for c in classes {
        let label = &c.label;
        let key = &keys[label];
        for (port, g, i, is_x) in asked(c, rules) {
            let ((g, not_g), (i, not_i)) = (c.gold[g], c.imp[i]);
            let (a, b) = if is_x {
                (XLit::defined(ge.made[g].x), XLit::defined(Lit::FALSE))
            } else {
                (turned(ge.made[g], not_g), turned(ie.made[i], not_i))
            };
            out[0].push(cell(key, label, port.clone(), Dir::In, vec![a]));
            out[1].push(cell(key, label, port, Dir::In, vec![b]));
        }
    }
    for (label, key) in &keys {
        // What says whether a latch still follows its enable at an edge is a part of the edge.
        for (of, falls, port) in [
            (edges, false, "rises"),
            (edges, true, "falls"),
            (opens, false, "opens"),
            (opens, true, "opens falling"),
        ] {
            if let Some(l) = of.get(&((*label).clone(), falls)) {
                let bits = vec![XLit::defined(*l)];
                out[0].push(cell(key, label, port.to_owned(), Dir::Out, bits));
            }
        }
    }
    Ok(out)
}

/// What stands for a made clock while a graph from reset is encoded.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Stub {
    /// The inputs that stand for its rising and its falling edge. In the finished graph they ask for an edge in the
    /// step of the change.
    pub edges: [Lit; 2],
    /// The input that asks for the edge from x at the start.
    pub start: Lit,
}

/// Makes the inputs that stand for the made clocks of both sides.
pub(crate) fn stubs(b: &mut AigBuilder, nets: [&ClockNets; 2]) -> [Vec<Stub>; 2] {
    nets.map(|n| {
        { n.made.iter() }
            .map(|m| Stub {
                edges: ["posedge", "negedge"].map(|e| b.input(format!("early {e} {}", m.label))),
                start: b.input(format!("start {}", m.label)),
            })
            .collect()
    })
}

/// What the edges of the made clocks add to a graph from reset.
#[derive(Clone, Debug)]
pub(crate) struct Run {
    /// 1 in a step in which no made clock waits for an edge, in a run that has only edges that can be.
    pub quiet: Lit,
    /// The same in a step in which one may wait.
    pub alive: Lit,
    /// 1 in a step that shows that the run took an edge that no change gave.
    pub wrong: Lit,
    /// The edges, with their names.
    pub edges: Vec<(String, Lit)>,
    /// The inputs that choose between the orders that the standard allows, for both sides.
    pub choices: Vec<Lit>,
}

/// What an input of the graph is while its edges are not known.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Role {
    Plain,
    /// The request of a port edge, by position in the ticks.
    Port(usize),
    /// The edge of a made clock: side, position, falling.
    Made(usize, usize, bool),
    /// Whether the readers of a clock at its own edge get the level after it.
    Late,
}

/// The values that the inputs of a copy of some logic have.
#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    /// The state, the inputs and the levels before the step.
    Before,
    /// The same with the levels after the port edges of the step.
    After,
    /// The state and the levels before the step with the inputs of the step before it.
    Check,
    /// The graph itself.
    Whole,
}

struct Copy {
    old: Aig,
    b: AigBuilder,
    roles: Vec<Role>,
    /// The new literal of each input and latch of the old graph.
    inputs: Vec<Lit>,
    latches: Vec<Lit>,
    /// The new latches of the old ones.
    ids: Vec<LatchId>,
    /// The latches of the reset phase. They change between two steps like an input.
    phase: BTreeSet<usize>,
    /// The edges of the ports and of the made clocks, as they get known.
    ports: Vec<Option<Lit>>,
    made: [Vec<Option<[Lit; 2]>>; 2],
    /// The values of inputs and of latches of the phase in the step before.
    earlier: BTreeMap<u32, Lit>,
    memo: [BTreeMap<u32, Lit>; 3],
}

impl Copy {
    /// The value of input or latch `v` in the step before.
    fn earlier(&mut self, v: u32, now: Lit) -> Lit {
        if let Some(l) = self.earlier.get(&v) {
            return *l;
        }
        let id = self.b.latch(format!("earlier {v}"), Init::Zero);
        self.b.set_next(id, now);
        let l = self.b.latch_lit(id);
        self.earlier.insert(v, l);
        l
    }

    /// The new literal of an input or a latch. `None` for an edge that is not known yet.
    fn leaf(&mut self, view: View, v: u32) -> Option<Lit> {
        let edges = matches!(view, View::After | View::Whole);
        match self.old.node(v) {
            Some(Node::Input(k)) => match self.roles[k] {
                Role::Port(t) if edges => self.ports[t],
                Role::Made(side, k, falls) if edges => {
                    Some(self.made[side][k]?[usize::from(falls)])
                }
                Role::Port(_) | Role::Made(..) => Some(Lit::FALSE),
                Role::Late if view == View::After => Some(Lit::TRUE),
                Role::Plain if view == View::Check => Some(self.earlier(v, self.inputs[k])),
                Role::Late | Role::Plain => Some(self.inputs[k]),
            },
            Some(Node::Latch(id)) => {
                let now = self.latches[id.index()];
                let is_phase = view == View::Check && self.phase.contains(&id.index());
                Some(if is_phase { self.earlier(v, now) } else { now })
            }
            Some(Node::And(..)) | None => Some(Lit::FALSE),
        }
    }

    /// The logic of `l` in the view `view`. `None` when it reads an edge that is not known yet.
    fn logic(&mut self, view: View, l: Lit) -> Option<Lit> {
        let of = match view {
            View::Before => 0,
            View::After => 1,
            View::Check | View::Whole => 2,
        };
        let turned = |x: Lit, l: Lit| if l.is_negated() { !x } else { x };
        let mut stack = vec![l.var()];
        while let Some(&v) = stack.last() {
            if v == 0 || self.memo[of].contains_key(&v) {
                stack.pop();
                continue;
            }
            let new = if let Some(Node::And(x, y)) = self.old.node(v) {
                let get = |m: &BTreeMap<u32, Lit>, l: Lit| match l.var() {
                    0 => Some(l),
                    v => Some(turned(*m.get(&v)?, l)),
                };
                let of = [x, y].map(|l| get(&self.memo[of], l));
                let [Some(a), Some(c)] = of else {
                    stack.extend([x.var(), y.var()]);
                    continue;
                };
                G::new(&mut self.b).and(a, c)
            } else {
                self.leaf(view, v)?
            };
            self.memo[of].insert(v, new);
            stack.pop();
        }
        Some(if l.var() == 0 {
            l
        } else {
            turned(self.memo[of][&l.var()], l)
        })
    }

    fn sticky(&mut self, name: &str, now: Lit) -> Lit {
        let id = self.b.latch(name, Init::Zero);
        let before = self.b.latch_lit(id);
        let all = G::new(&mut self.b).or(before, now);
        self.b.set_next(id, all);
        all
    }
}

/// The old graph with the new literals of its variables.
pub(crate) struct Moved {
    to: Vec<Lit>,
    inputs: BTreeMap<u32, Lit>,
}

impl Moved {
    pub(crate) fn lit(&self, l: Lit) -> Lit {
        let x = self.to[l.var() as usize];
        if l.is_negated() { !x } else { x }
    }

    /// The input itself where `l` is one, also when an edge stands for it.
    fn input(&self, l: Lit) -> Lit {
        self.inputs.get(&l.var()).copied().unwrap_or(l)
    }

    fn x(&self, x: XLit) -> XLit {
        XLit {
            v: self.lit(x.v),
            x: self.lit(x.x),
        }
    }

    fn encoded(&self, e: &mut Encoded) {
        let all = { e.sigs.values_mut() }
            .chain(e.drives.values_mut())
            .chain(e.ports.values_mut())
            .chain(e.cells.iter_mut().map(|c| &mut c.bits))
            .chain([&mut e.all, &mut e.made]);
        for x in all.flatten() {
            *x = self.x(*x);
        }
        for c in &mut e.cells {
            c.made_edge = c.made_edge.map(|l| self.lit(l));
        }
        for r in e.regs.iter_mut().flatten() {
            r.undefined = self.lit(r.undefined);
        }
    }

    /// Gives everything in `s` its new literals.
    pub(crate) fn sides(&self, s: &mut Sides<'_>) {
        for l in [&mut s.first, &mut s.phase].into_iter().flatten() {
            *l = self.lit(*l);
        }
        self.encoded(&mut s.ge);
        self.encoded(&mut s.ie);
        for r in &mut s.reset_inputs {
            r.2 = self.input(r.2);
        }
        for l in s.free_impl.iter_mut().flat_map(|f| &mut f.1) {
            *l = self.input(*l);
        }
        for l in s.start_inputs.values_mut() {
            *l = self.input(*l);
        }
        for t in &mut s.ticks {
            t.on = self.lit(t.on);
            t.input = self.input(t.input);
            t.level = t.level.map(|l| self.lit(l));
        }
        for l in &mut s.levels {
            l.read = l.read.map(|l| self.lit(l));
            l.opens = l.opens.map(|w| Some(w?.map(|l| self.lit(l))));
            l.changes = self.lit(l.changes);
            for c in &mut l.choices {
                *c = self.input(*c);
            }
        }
    }
}

/// What [`derive()`] needs to know about the graph.
pub(crate) struct Plan<'a> {
    pub stubs: &'a [Vec<Stub>; 2],
    /// The names of the made clocks of each side.
    pub names: [Vec<String>; 2],
    /// The values of the made clocks of each side.
    pub values: [&'a [XLit]; 2],
    /// For each side and each latch of its registers the made clock that it is on, or none for a port.
    pub on: BTreeMap<u32, Option<(usize, usize)>>,
    /// The same latches, each with the literal that is 1 when its asynchronous reset is active.
    pub resets: BTreeMap<u32, Lit>,
    pub ticks: &'a [Tick],
    pub late: Vec<Lit>,
    /// The literal that is 1 in step 0, and the variables of the latches of the reset phase.
    pub first: Lit,
    pub phase: BTreeSet<u32>,
    /// Only gold runs, with one order of its edges: for the runs that show what gold defines.
    pub gold_only: bool,
    pub rules: &'a Rules,
}

/// Whether the two orders of [`derive()`] are all that there are: each clock depends on registers of ports only, or on those
/// of one other made clock only. Gives the resets of these registers too.
fn has_all_orders(aig: &Aig, plan: &Plan<'_>) -> (bool, BTreeSet<Lit>) {
    let mut resets: BTreeSet<Lit> = BTreeSet::new();
    let mut is_all = true;
    let mut after: BTreeMap<(usize, usize), (usize, usize)> = BTreeMap::new();
    for (side, values) in plan.values.iter().enumerate() {
        for (k, c) in values.iter().enumerate() {
            let mut seen: BTreeSet<u32> = BTreeSet::new();
            let mut on: BTreeSet<Option<(usize, usize)>> = BTreeSet::new();
            let mut stack = vec![c.v.var(), c.x.var()];
            while let Some(v) = stack.pop() {
                if v == 0 || !seen.insert(v) {
                    continue;
                }
                match aig.node(v) {
                    Some(Node::And(a, b)) => stack.extend([a.var(), b.var()]),
                    Some(Node::Latch(_)) => {
                        on.extend(plan.on.get(&v));
                        resets.extend(plan.resets.get(&v));
                    }
                    Some(Node::Input(_)) | None => {}
                }
            }
            let made: Vec<_> = on.iter().flatten().copied().collect();
            match made[..] {
                [] => {}
                [one] if on.len() == 1 => _ = after.insert((side, k), one),
                _ => is_all = false,
            }
        }
    }
    // A clock that depends on itself, through others.
    is_all &= after.keys().all(|k| {
        let mut at = *k;
        for _ in 0..after.len() {
            match after.get(&at) {
                Some(next) if next == k => return false,
                Some(next) => at = *next,
                None => return true,
            }
        }
        true
    });
    resets.remove(&Lit::FALSE);
    (is_all, resets)
}

/// The name of a loop of made clocks, which no design of the verifier has.
fn a_loop() -> Vec<Diagnostic> {
    internal_msg("the made clocks of a design depend on each other in a loop".to_owned())
}

/// What the edges of a made clock are made from.
struct Seen {
    side: usize,
    at: usize,
    /// The level after the last edge that came, and the latch that has it from the second step on.
    last: Lit,
    latch: LatchId,
    /// Whether the edge of a change of this step comes in this step.
    early: Lit,
}

/// What a step says about the run.
struct Signs {
    /// Whether a clock is undefined, or an order is missing.
    lost: Lit,
    /// Whether a clock waits for an edge.
    waits: Lit,
    /// Whether some edge of a port is asked for.
    asked: Lit,
}

impl Copy {
    /// Takes the graph `old` with its inputs and latches, which keep their order.
    fn of(old: Aig, plan: &Plan<'_>) -> Result<Copy, Vec<Diagnostic>> {
        let input_at = |l: Lit| match old.node(l.var()) {
            Some(Node::Input(k)) if !l.is_negated() => Ok(k),
            _ => Err(internal_msg("an edge has no input".to_owned())),
        };
        let mut roles = vec![Role::Plain; old.num_inputs()];
        for (t, k) in plan.ticks.iter().zip(0..) {
            roles[input_at(t.input)?] = Role::Port(k);
        }
        for (side, of) in plan.stubs.iter().enumerate() {
            for (k, s) in of.iter().enumerate() {
                for (l, falls) in s.edges.iter().zip([false, true]) {
                    roles[input_at(*l)?] = Role::Made(side, k, falls);
                }
            }
        }
        for l in &plan.late {
            roles[input_at(*l)?] = Role::Late;
        }
        let mut b = AigBuilder::new();
        let inputs: Vec<Lit> = old.inputs().map(|(n, _)| b.input(n)).collect();
        let ids: Vec<LatchId> = { old.latches().iter() }
            .map(|l| b.latch(l.name.clone(), l.init))
            .collect();
        let latches = ids.iter().map(|id| b.latch_lit(*id)).collect();
        let phase = old.latches().iter().enumerate();
        let phase = phase.filter(|l| plan.phase.contains(&l.1.var));
        let mut made = [0, 1].map(|s| vec![None; plan.stubs[s].len()]);
        if plan.gold_only {
            made[1].fill(Some([Lit::FALSE; 2]));
        }
        Ok(Copy {
            phase: phase.map(|l| l.0).collect(),
            ids,
            b,
            roles,
            inputs,
            latches,
            ports: vec![None; plan.ticks.len()],
            made,
            earlier: BTreeMap::new(),
            memo: [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()],
            old,
        })
    }

    /// The new literal of the input `l` itself.
    fn input(&self, l: Lit) -> Lit {
        match self.old.node(l.var()) {
            Some(Node::Input(k)) => self.inputs[k],
            _ => Lit::FALSE,
        }
    }

    fn known(&mut self, view: View, l: Lit) -> Result<Lit, Vec<Diagnostic>> {
        self.logic(view, l).ok_or_else(a_loop)
    }

    /// The level after the last edge of each made clock that has edges, and which of them wait.
    fn waiting(&mut self, plan: &Plan<'_>) -> Result<(Vec<Seen>, Signs), Vec<Diagnostic>> {
        let first = self.known(View::Before, plan.first)?;
        let mut signs = Signs {
            lost: Lit::FALSE,
            waits: Lit::FALSE,
            asked: Lit::FALSE,
        };
        let mut out = Vec::new();
        let sides = if plan.gold_only { 0..1 } else { 0..2 };
        for (side, at) in sides.flat_map(|s| (0..plan.stubs[s].len()).map(move |k| (s, k))) {
            let value = plan.values[side][at];
            let v = self.known(View::Before, value.v)?;
            let x = self.known(View::Before, value.x)?;
            let start = if plan.gold_only {
                Lit::FALSE
            } else {
                self.input(plan.stubs[side][at].start)
            };
            let name = format!("seen {}", plan.names[side][at]);
            let latch = self.b.latch(name, Init::Zero);
            let last = self.b.latch_lit(latch);
            let mut g = G::new(&mut self.b);
            let begin = g.xor(v, start);
            let last = g.mux(first, begin, last);
            let differs = g.xor(v, last);
            signs.waits = g.or(signs.waits, differs);
            signs.lost = g.or(signs.lost, x);
            out.push(Seen {
                side,
                at,
                last,
                latch,
                early: Lit::FALSE,
            });
        }
        Ok((out, signs))
    }

    /// The edges of the ports: those that are asked for and fit the level, while no made clock waits.
    fn port_edges(&mut self, plan: &Plan<'_>, signs: &mut Signs) -> Result<(), Vec<Diagnostic>> {
        for (t, k) in plan.ticks.iter().zip(0..) {
            let ask = self.input(t.input);
            let level = t.level.map(|l| self.known(View::Before, l)).transpose()?;
            let mut g = G::new(&mut self.b);
            signs.asked = g.or(signs.asked, ask);
            let mut on = g.and(ask, !signs.waits);
            if let Some(level) = level {
                let is_rise = t.event.edge == crate::ir::Edge::Pos;
                on = g.and(on, if is_rise { !level } else { level });
            }
            self.ports[k] = Some(on);
        }
        Ok(())
    }

    /// The edges of the made clock `s` in this step: `false` when its value reads an edge that is not known yet.
    fn edges_of(&mut self, plan: &Plan<'_>, s: &mut Seen, lost: &mut Lit) -> bool {
        let value = plan.values[s.side][s.at];
        let now = self.logic(View::After, value.v);
        let (Some(v), Some(x)) = (now, self.logic(View::After, value.x)) else {
            return false;
        };
        let ask = plan.stubs[s.side][s.at].edges.map(|l| self.input(l));
        let mut g = G::new(&mut self.b);
        let mut edges = [g.and(v, !s.last), g.and(!v, s.last)];
        let mut after = v;
        if has(plan.rules, Fault::FreeEdges) && !plan.gold_only {
            edges = ask;
        } else if !plan.gold_only {
            let more = [g.and(!v, ask[0]), g.and(v, ask[1])];
            s.early = g.or(more[0], more[1]);
            edges = [g.or(edges[0], more[0]), g.or(edges[1], more[1])];
            after = g.xor(v, s.early);
        }
        *lost = g.or(*lost, x);
        self.b.set_next(s.latch, after);
        self.made[s.side][s.at] = Some(edges);
        true
    }

    /// The edges of all made clocks, each after those that its value reads.
    fn made_edges(
        &mut self,
        plan: &Plan<'_>,
        seen: &mut [Seen],
        lost: &mut Lit,
    ) -> Result<(), Vec<Diagnostic>> {
        let mut left: Vec<&mut Seen> = seen.iter_mut().collect();
        while !left.is_empty() {
            let before = left.len();
            left.retain_mut(|s| !self.edges_of(plan, s, lost));
            if left.len() == before {
                return Err(a_loop());
            }
        }
        Ok(())
    }

    /// Whether this step shows that an edge of the step before came without a change.
    fn wrong(&mut self, plan: &Plan<'_>, seen: &[Seen]) -> Result<Lit, Vec<Diagnostic>> {
        let mut wrong = Lit::FALSE;
        for s in seen.iter().filter(|_| !plan.gold_only) {
            let v = self.known(View::Check, plan.values[s.side][s.at].v)?;
            let name = format!("early {}", plan.names[s.side][s.at]);
            let id = self.b.latch(name, Init::Zero);
            self.b.set_next(id, s.early);
            let was = self.b.latch_lit(id);
            let mut g = G::new(&mut self.b);
            let differs = g.xor(v, s.last);
            let bad = g.and(was, differs);
            wrong = g.or(wrong, bad);
        }
        self.memo[2].clear();
        Ok(wrong)
    }

    /// Whether one of `resets` begins in this step. It changes registers at once. A process on a clock that changes with
    /// them can run before the others are clear, and no step has that.
    fn begins(&mut self, resets: BTreeSet<Lit>) -> Result<Lit, Vec<Diagnostic>> {
        let mut any = Lit::FALSE;
        for l in resets {
            let now = self.known(View::Before, l)?;
            let name = format!("earlier reset {}", l.raw());
            let id = self.b.latch(name, Init::One);
            self.b.set_next(id, now);
            let was = self.b.latch_lit(id);
            let mut g = G::new(&mut self.b);
            let begins = g.and(now, !was);
            any = g.or(any, begins);
        }
        Ok(any)
    }

    /// The whole graph, a variable at a time.
    fn whole(&mut self) -> Result<Moved, Vec<Diagnostic>> {
        let mut to = vec![Lit::FALSE; self.old.num_vars() as usize + 1];
        for v in 1..=self.old.num_vars() {
            to[v as usize] = if let Some(Node::And(x, y)) = self.old.node(v) {
                let get = |l: Lit| {
                    let x = to[l.var() as usize];
                    if l.is_negated() { !x } else { x }
                };
                G::new(&mut self.b).and(get(x), get(y))
            } else {
                self.leaf(View::Whole, v).ok_or_else(a_loop)?
            };
        }
        let inputs = self.old.inputs().zip(&self.inputs);
        let moved = Moved {
            to,
            inputs: inputs.map(|((_, v), l)| (v, *l)).collect(),
        };
        for (id, l) in self.ids.iter().zip(self.old.latches()) {
            self.b.set_next(*id, moved.lit(l.next));
        }
        Ok(moved)
    }
}

/// Copies the graph `b` with the edges of the made clocks in place of the inputs that stand for them.
pub(crate) fn derive(
    b: AigBuilder,
    plan: &Plan<'_>,
) -> Result<(AigBuilder, Moved, Run), Vec<Diagnostic>> {
    let old = b.finish().map_err(|e| internal(&e))?;
    let (all_orders, resets) = has_all_orders(&old, plan);
    let mut c = Copy::of(old, plan)?;
    let (mut seen, mut signs) = c.waiting(plan)?;
    c.port_edges(plan, &mut signs)?;
    c.made_edges(plan, &mut seen, &mut signs.lost)?;
    let wrong = c.wrong(plan, &seen)?;
    if !plan.gold_only {
        let begins = c.begins(resets)?;
        signs.lost = G::new(&mut c.b).or(signs.lost, begins);
    }

    let gone = c.sticky("a made clock is undefined", signs.lost);
    let never = c.sticky("an edge without a change", wrong);
    let hurry = G::new(&mut c.b).and(signs.asked, signs.waits);
    let hurried = c.sticky("a port edge before its time", hurry);
    let mut g = G::new(&mut c.b);
    let mut alive = g.and(!gone, !never);
    if !plan.gold_only {
        alive = g.and(alive, !hurried);
        if !all_orders {
            alive = Lit::FALSE;
        }
    }
    let quiet = g.and(alive, !signs.waits);
    let moved = c.whole()?;
    let mut edges = Vec::new();
    let mut choices = Vec::new();
    for s in &seen {
        let [rises, falls] = c.made[s.side][s.at].unwrap_or([Lit::FALSE; 2]);
        let name = &plan.names[s.side][s.at];
        edges.push((format!("posedge {name}"), rises));
        edges.push((format!("negedge {name}"), falls));
        let of = plan.stubs[s.side][s.at];
        let asks = of
            .edges
            .iter()
            .filter(|_| !has(plan.rules, Fault::FreeEdges));
        choices.extend(asks.chain([&of.start]).map(|l| c.input(*l)));
    }
    if has(plan.rules, Fault::OneOrder) {
        choices.clear();
    }
    let run = Run {
        quiet,
        alive,
        wrong,
        edges,
        choices,
    };
    Ok((c.b, moved, run))
}
