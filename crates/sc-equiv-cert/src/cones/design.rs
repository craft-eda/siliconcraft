//! What has to hold: the claims, made from the design and the register map alone.
//!
//! With a state `n` of the netlist, the inputs `i` and the state `s = M(n)` that the map gives gold:
//!
//! - **One step** (`Design::points`). For each compared bit, `undefined | (gold == netlist)`. For
//!   each gold register bit that a claim reads and that has an entry, the same for its next value
//!   and what the map says about the next state of the netlist. A bit without an entry has any
//!   value. The states of the netlist are those in which each flop that has an entry itself has the
//!   value of it. So the claim that a step keeps that is one of the points, for each such flop that a
//!   claim reads.
//! - **The reset phase** (`Phase`). From every start and with the resets active, the map holds after
//!   the last step, and the input pins of the cells that are not modelled agree in every step.
//!
//! An undefined bit has a free input in the graph (`sc-equiv` makes one for each). A claim is made
//! first with this input free, so it holds for every value of it. A claim that nothing proves then is
//! made again with the values that the certificate chooses (`super::choice`): it says that gold has
//! a run with the values of the netlist when it takes these values. In the reset phase the values are
//! those of the same functions on the state and the inputs of each step, so gold has one run all
//! along.

use super::choice::{Chosen, Values};
use super::file::{Certificate, Claims, Compared, Entry, FileError};
use super::logic::{FALSE, Graph, Lit, Name, TRUE, node};
use crate::aiger::{Aig, Latch, Node};

/// A gold register bit whose latch is not known.
pub(super) const NONE: u32 = u32::MAX;

/// A design that was checked for its form.
#[derive(Debug, Clone)]
pub struct Design {
    aig: Aig,
    pub(super) claims: Claims,
    /// For each latch the gold register bit it is, by position, or [`NONE`].
    register_of: Vec<u32>,
    /// For each input the active level in the reset phase.
    level: Vec<Option<bool>>,
    /// For each input the cell whose output it is, by position, or [`NONE`].
    cell_of: Vec<u32>,
    /// For each input whether it is an undefined bit of gold.
    undefined: Vec<bool>,
}

/// What a claim is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    /// A compared bit, by position.
    Compare(u32),
    /// A gold register bit, by position.
    Register(u32),
    /// A flop of the netlist with an entry, by latch.
    Flop(u32),
}

/// What stands for the register bits.
pub(super) struct Map<'a> {
    /// For each gold register bit, by position.
    gold: &'a [Option<Entry>],
    /// For each latch of the netlist. The entry of an entry is not looked up: there is none.
    flops: Vec<Option<Entry>>,
}

impl Map<'_> {
    /// Whether latch `l` is a flop of the netlist with an entry.
    pub(super) fn has_entry(&self, l: u32) -> bool {
        matches!(self.flops.get(l as usize), Some(Some(_)))
    }
}

/// The three literals of a claim: gold, where it is undefined, the netlist.
#[derive(Clone, Copy, Debug)]
pub(super) struct Point {
    pub(super) what: What,
    pub(super) lits: [Lit; 3],
}

impl Point {
    /// Whether the claim reads one of the variables `of`.
    fn reads(&self, of: &[bool]) -> bool {
        self.lits.iter().any(|l| of[node(*l) as usize])
    }
}

fn index(k: usize) -> u32 {
    u32::try_from(k).unwrap_or(NONE)
}

impl Design {
    /// Checks the form of a design: every literal is one of the graph, every latch is one register bit,
    /// and there are as many claims as the models have bits.
    ///
    /// # Errors
    /// [`FileError::Claims`] with the first fault.
    pub fn new(aig: Aig, claims: Claims) -> Result<Design, FileError> {
        let bad = |what: String| Err(FileError::Claims(what));
        let most = 2 * aig.maxvar() + 1;
        let lits = claims.compares.iter();
        let mut lits = lits
            .flat_map(|c| [c.gold, c.undefined, c.netlist])
            .chain(claims.registers.iter().map(|r| r.undefined));
        if lits.any(|l| l > most) {
            return bad("a literal is not one of the graph".to_owned());
        }
        let input = |l: Lit| match aig.kind(node(l).min(aig.maxvar())) {
            Node::Input(k) if l & 1 == 0 && l <= most => Some(k as usize),
            _ => None,
        };
        let mut register_of = vec![NONE; aig.latches.len()];
        for (r, k) in claims.registers.iter().zip(0..) {
            match register_of.get_mut(r.latch as usize) {
                Some(at) if *at == NONE => *at = k,
                _ => return bad(format!("register bit {k} has no latch of its own")),
            }
        }
        let mut level = vec![None; aig.inputs as usize];
        for (l, high) in &claims.resets {
            match input(*l) {
                Some(k) if level[k].is_none() => level[k] = Some(*high),
                _ => return bad("a reset is no input, or listed twice".to_owned()),
            }
        }
        let mut cell_of = vec![NONE; aig.inputs as usize];
        let mut owned = vec![false; claims.compares.len()];
        for (c, k) in claims.cells.iter().zip(0..) {
            for l in &c.outputs {
                match input(*l) {
                    Some(i) if cell_of[i] == NONE => cell_of[i] = k,
                    _ => return bad(format!("an output of cell {k} is no input of its own")),
                }
            }
            for i in &c.inputs {
                let is_pin =
                    claims.compares.get(*i as usize).map(|c| c.kind) == Some(Compared::Pin);
                if !is_pin || std::mem::replace(&mut owned[*i as usize], true) {
                    return bad(format!("an input of cell {k} is no pin of its own"));
                }
            }
        }

        let mut undefined = vec![false; aig.inputs as usize];
        for l in &claims.undefined {
            match input(*l) {
                Some(i) if level[i].is_none() && cell_of[i] == NONE && !undefined[i] => {
                    undefined[i] = true;
                }
                _ => {
                    return bad(format!(
                        "the undefined bit {l} is no input of its own, or listed twice"
                    ));
                }
            }
        }

        let mut widths = vec![0u32; claims.ports.len()];
        let mut pins = 0u64;
        for (c, k) in claims.compares.iter().zip(0usize..) {
            match c.kind {
                Compared::Output(p) => match widths.get_mut(p as usize) {
                    Some(w) => *w += 1,
                    None => return bad(format!("compared bit {k} is of no port")),
                },
                Compared::Pin if owned[k] => pins += 1,
                Compared::Pin => return bad(format!("compared bit {k} is of no cell")),
                Compared::Enable => {}
            }
        }
        if widths != claims.ports {
            return bad("an output bit of gold is not compared once".to_owned());
        }
        if pins != claims.pin_bits || claims.registers.len() as u64 != claims.register_bits {
            return bad("gold has other pin or register bits than the list".to_owned());
        }
        Ok(Design {
            aig,
            claims,
            register_of,
            level,
            cell_of,
            undefined,
        })
    }

    pub(super) fn inputs(&self) -> usize {
        self.undefined.len()
    }

    /// Whether input `k` is an undefined bit of gold.
    pub(super) fn is_undefined(&self, k: u32) -> bool {
        self.undefined.get(k as usize) == Some(&true)
    }

    /// Whether input `k` is one of the design: no undefined bit and no output of a cell.
    pub(super) fn is_design_input(&self, k: u32) -> bool {
        self.undefined.get(k as usize) == Some(&false) && self.cell_of[k as usize] == NONE
    }

    /// Whether latch `j` is a register bit of the netlist.
    pub(super) fn is_netlist(&self, j: u32) -> bool {
        self.register_of.get(j as usize) == Some(&NONE)
    }

    /// For each input whether the netlist reads it in an output, a cell input or a next state. All
    /// are not when `ask` is not set.
    pub(super) fn netlist_reads(&self, ask: bool) -> Vec<bool> {
        let mut out = vec![false; self.inputs()];
        if ask {
            let next = self.aig.latches.iter().zip(0..);
            let next = next
                .filter(|(_, j)| self.is_netlist(*j))
                .map(|(l, _)| l.next);
            let live = self.live(next.chain(self.claims.compares.iter().map(|c| c.netlist)));
            for (_, n) in live.iter().zip(0..).filter(|(live, _)| **live) {
                if let Node::Input(k) = self.aig.kind(n) {
                    out[k as usize] = true;
                }
            }
        }
        out
    }

    /// For each of `points` whether it reads an input with a chosen value.
    pub(super) fn rests(&self, points: &[Point], chosen: &Chosen<'_>) -> Vec<bool> {
        let reads = self.reading(&|n| matches!(n, Node::Input(k) if chosen.has(k)));
        points.iter().map(|p| p.reads(&reads)).collect()
    }

    /// The variables that read a latch or an input for which `is` holds.
    fn reading(&self, is: &dyn Fn(Node) -> bool) -> Vec<bool> {
        let mut reads = vec![false; self.aig.maxvar() as usize + 1];
        for n in 1..=self.aig.maxvar() {
            reads[n as usize] = match self.aig.kind(n) {
                Node::And(k) => {
                    let of = self.aig.ands[k as usize];
                    of.iter().any(|l| reads[node(*l) as usize])
                }
                other => is(other),
            };
        }
        reads
    }

    /// The number of compared bits.
    #[must_use]
    pub fn compared(&self) -> usize {
        self.claims.compares.len()
    }

    /// The gold register bit of a latch, by position.
    fn register(&self, latch: u32) -> Option<usize> {
        let k = self.register_of[latch as usize];
        (k != NONE).then_some(k as usize)
    }

    fn latch(&self, k: usize) -> &Latch {
        &self.aig.latches[self.claims.registers[k].latch as usize]
    }

    fn latch_var(&self, latch: u32) -> u32 {
        self.aig.first_latch() + latch
    }

    /// Checks the form of a map: an entry for each gold register bit is a constant or a latch of the
    /// netlist, and so is the entry of a latch of the netlist. No entry names a latch that has one.
    ///
    /// # Errors
    /// The first fault.
    pub(super) fn map<'a>(&self, cert: &'a Certificate) -> Result<Map<'a>, FileError> {
        let bad = |what: String| Err(FileError::Certificate(what));
        if cert.map.len() != self.claims.registers.len() {
            return bad(format!(
                "the map has {} entries, gold has {} register bits",
                cert.map.len(),
                self.claims.registers.len()
            ));
        }
        let is_flop = |l: u32| self.register_of.get(l as usize) == Some(&NONE);
        let mut flops = vec![None; self.aig.latches.len()];
        for (l, e) in &cert.flops {
            if !is_flop(*l) || flops[*l as usize].replace(*e).is_some() {
                return bad(format!(
                    "latch {l} is no flop of the netlist, or it has two entries"
                ));
            }
        }
        let is_last = |e: &Entry| match *e {
            Entry::Constant(_) => true,
            Entry::Latch(l, _) => is_flop(l) && flops[l as usize].is_none(),
        };
        for (e, k) in cert.map.iter().zip(0usize..) {
            if e.as_ref().is_some_and(|e| !is_last(e)) {
                return bad(format!(
                    "the entry of register bit {k} is no register bit of the netlist, or one with an \
                     entry"
                ));
            }
        }
        if let Some((l, _)) = cert.flops.iter().find(|f| !is_last(&f.1)) {
            return bad(format!(
                "the entry of flop {l} is no register bit of the netlist, or one with an entry"
            ));
        }
        Ok(Map {
            gold: &cert.map,
            flops,
        })
    }

    /// The next value of an entry.
    fn next(&self, e: Entry) -> Lit {
        match e {
            Entry::Constant(v) => u32::from(v),
            Entry::Latch(l, inverted) => self.aig.latches[l as usize].next ^ u32::from(inverted),
        }
    }

    /// The claim about flop `l` of the netlist with the entry `e`.
    fn flop_point(&self, l: u32, e: Entry) -> Point {
        Point {
            what: What::Flop(l),
            lits: [self.aig.latches[l as usize].next, FALSE, self.next(e)],
        }
    }

    /// The claim about gold register bit `k` with the entry `e`.
    fn register_point(&self, k: usize, e: Entry) -> Point {
        Point {
            what: What::Register(index(k)),
            lits: [
                self.latch(k).next,
                self.claims.registers[k].undefined,
                self.next(e),
            ],
        }
    }

    /// The claims about the compared bits in `want` and all that they rest on: the gold register bits
    /// that they read, directly or through another one, the flops of the netlist with an entry that
    /// they read, and the input pins of a cell whose outputs they read. In the order of the design.
    ///
    /// # Errors
    /// A fault of the graph: the netlist side reads gold, or gold reads the netlist.
    pub(super) fn points(
        &self,
        map: &Map<'_>,
        want: &dyn Fn(usize) -> bool,
    ) -> Result<Vec<Point>, FileError> {
        let n = self.aig.maxvar() as usize + 1;
        let mut compared = vec![false; self.claims.compares.len()];
        let mut read = vec![false; self.claims.registers.len()];
        // What each side reads. The sides are walked apart, so that one can be told from the other.
        let mut seen = [vec![false; n], vec![false; n]];
        let mut stack: Vec<(usize, u32)> = Vec::new();
        let mut cells = vec![false; self.claims.cells.len()];
        let mut roots: Vec<Point> = Vec::new();
        let add = |k: usize, compared: &mut Vec<bool>, roots: &mut Vec<Point>| {
            if !std::mem::replace(&mut compared[k], true) {
                let c = &self.claims.compares[k];
                roots.push(Point {
                    what: What::Compare(index(k)),
                    lits: [c.gold, c.undefined, c.netlist],
                });
            }
        };
        for k in (0..self.claims.compares.len()).filter(|k| want(*k)) {
            add(k, &mut compared, &mut roots);
        }
        let mut at = 0;
        loop {
            while let Some(p) = roots.get(at) {
                at += 1;
                let [first, undefined, netlist] = p.lits.map(node);
                // Both sides of a claim about a flop are logic of the netlist.
                let side = usize::from(matches!(p.what, What::Flop(_)));
                stack.extend([(side, first), (0, undefined), (1, netlist)]);
            }
            let Some((side, v)) = stack.pop() else { break };
            if std::mem::replace(&mut seen[side][v as usize], true) {
                continue;
            }
            match self.aig.kind(v) {
                Node::Const => {}
                Node::And(k) => {
                    let of = self.aig.ands[k as usize];
                    stack.extend(of.map(|l| (side, node(l))));
                }
                Node::Input(k) => {
                    let c = self.cell_of[k as usize];
                    if c != NONE && !std::mem::replace(&mut cells[c as usize], true) {
                        for i in &self.claims.cells[c as usize].inputs {
                            add(*i as usize, &mut compared, &mut roots);
                        }
                    }
                }
                Node::Latch(j) => match (side, self.register(j)) {
                    (0, Some(k)) => {
                        read[k] = true;
                        if let Some(e) = map.gold[k] {
                            roots.push(self.register_point(k, e));
                        }
                    }
                    (1, None) => {
                        roots.extend(map.flops[j as usize].map(|e| self.flop_point(j, e)));
                    }
                    _ => {
                        return Err(FileError::Claims(format!(
                            "one side of the design reads latch {j} of the other"
                        )));
                    }
                },
            }
        }
        // The order does not depend on the walk.
        roots.sort_unstable_by_key(|p| p.what);
        Ok(roots)
    }

    /// The values of the graph where `live` says, with `leaf` for a latch or an input.
    fn values(
        &self,
        graph: &mut Graph,
        live: &[bool],
        leaf: &mut dyn FnMut(&mut Graph, Node) -> Lit,
    ) -> Vec<Lit> {
        let mut v = vec![FALSE; live.len()];
        for n in 1..=self.aig.maxvar() {
            if !live[n as usize] {
                continue;
            }
            v[n as usize] = match self.aig.kind(n) {
                Node::Const => FALSE,
                Node::And(k) => {
                    let [a, b] = self.aig.ands[k as usize];
                    let (a, b) = (value(&v, a), value(&v, b));
                    graph.and(a, b)
                }
                other => leaf(graph, other),
            };
        }
        v
    }

    /// The variables that `roots` read.
    fn live(&self, roots: impl Iterator<Item = Lit>) -> Vec<bool> {
        let mut live = vec![false; self.aig.maxvar() as usize + 1];
        for l in roots {
            live[node(l) as usize] = true;
        }
        for n in (self.aig.first_and()..=self.aig.maxvar()).rev() {
            if let (true, Node::And(k)) = (live[n as usize], self.aig.kind(n)) {
                for l in self.aig.ands[k as usize] {
                    live[node(l) as usize] = true;
                }
            }
        }
        live
    }

    /// The question whether `points` hold for a step from any state of the netlist: two literals of
    /// the graph for each point, which have to be equal. The undefined bits have the values of
    /// `chosen`, or are free without it.
    pub(super) fn question(
        &self,
        map: &Map<'_>,
        points: &[Point],
        chosen: Option<&Chosen<'_>>,
    ) -> Question {
        let mut graph = Graph::new();
        let live = self.live(points.iter().flat_map(|p| p.lits));
        let mut leaf = |g: &mut Graph, n: Node| match n {
            Node::Input(k) => g.leaf(Name::Input(k, 0)),
            Node::Latch(j) => {
                let (entry, own) = match self.register(j) {
                    None => (map.flops[j as usize], Name::State(j)),
                    Some(k) => (map.gold[k], Name::Free(j, 0)),
                };
                match entry {
                    None => g.leaf(own),
                    Some(Entry::Constant(c)) => u32::from(c),
                    Some(Entry::Latch(l, inverted)) => g.leaf(Name::State(l)) ^ u32::from(inverted),
                }
            }
            Node::Const | Node::And(_) => FALSE,
        };
        let values = chosen.map(|c| c.values(&mut graph, &mut leaf));
        let v = self.values(&mut graph, &live, &mut |g, n| {
            put(values.as_ref(), n).unwrap_or_else(|| leaf(g, n))
        });
        let pairs = points.iter().map(|p| sides(&mut graph, &v, p)).collect();
        Question { graph, pairs }
    }
}

/// The chosen value of a leaf of the design, when it has one.
fn put(values: Option<&Values<'_>>, n: Node) -> Option<Lit> {
    match n {
        Node::Input(k) => values?.get(k),
        _ => None,
    }
}

/// The value of an entry, with the values of the latches of the netlist.
fn value_of(netlist: &[Lit], e: Entry) -> Lit {
    match e {
        Entry::Constant(v) => u32::from(v),
        Entry::Latch(l, inverted) => netlist[l as usize] ^ u32::from(inverted),
    }
}

fn value(v: &[Lit], l: Lit) -> Lit {
    v[node(l) as usize] ^ (l & 1)
}

/// `undefined | gold` and `undefined | netlist` of a point.
fn sides(graph: &mut Graph, v: &[Lit], p: &Point) -> (Lit, Lit) {
    let [gold, undefined, netlist] = p.lits.map(|l| value(v, l));
    (graph.or(gold, undefined), graph.or(netlist, undefined))
}

/// Pairs of literals of a graph that have to be equal.
pub(super) struct Question {
    pub(super) graph: Graph,
    pub(super) pairs: Vec<(Lit, Lit)>,
}

/// The reset phase, step by step. `H` is the set of the gold register bits and of the flops of the
/// netlist with an entry for which the map holds.
///
/// A step keeps the map for a bit whose claim reads bits of `H` only, because that claim is proved.
/// Every other bit is asked about on logic from the starts. When that is not proved the bit is not in
/// `H` and has its own value from then on, the one of the netlist where it is undefined: gold may
/// store any value there. A flop that is not in `H` has its own value too. Nothing chooses its start.
///
/// With choices the phase follows the run of gold that takes them, from the first step on. A claim
/// proved for free values holds for the chosen ones, and the claims about one step that rest on a
/// choice are about the same values, those of the state and the inputs of the step. So both kinds
/// say that a step keeps the map in this run.
pub(super) struct Phase<'a> {
    design: &'a Design,
    map: &'a Map<'a>,
    points: &'a [Point],
    chosen: &'a Chosen<'a>,
    graph: Graph,
    /// For each latch of the netlist its value before the step.
    netlist: Vec<Lit>,
    /// For each gold register bit its own value when it is not in `H`.
    own: Vec<Option<Lit>>,
    /// For each of them whether that value rests on a chosen one.
    carried: Vec<bool>,
    /// The flops of the netlist with an entry that is not in `H`, by latch. `netlist` has their value.
    apart: Vec<bool>,
    /// The next step.
    step: u32,
}

/// What a step of the reset phase asks.
pub(super) struct Asked {
    /// The points, by position.
    pub(super) points: Vec<usize>,
    /// For each of them the two literals that have to be equal.
    pub(super) pairs: Vec<(Lit, Lit)>,
    /// The same with the chosen values of this step, when there are any.
    pub(super) chosen: Option<Vec<(Lit, Lit)>>,
    /// For each claim whether it reads a chosen value of an earlier step, in a register bit that is
    /// not in `H`: it rests on a choice also when it is proved for free values of this step.
    pub(super) carried: Vec<bool>,
    /// For each claim whether it reads a chosen value, of this step or an earlier one.
    pub(super) rests: Vec<bool>,
    /// The values of all variables that the step needs.
    values: Vec<Lit>,
}

impl<'a> Phase<'a> {
    /// The state before the first step.
    pub(super) fn new(
        design: &'a Design,
        map: &'a Map<'a>,
        points: &'a [Point],
        chosen: &'a Chosen<'a>,
    ) -> Phase<'a> {
        let mut graph = Graph::new();
        let start = |graph: &mut Graph, latch: u32| {
            let l = &design.aig.latches[latch as usize];
            // The reset literal of a latch without an initial value is the latch.
            if l.reset <= TRUE {
                l.reset
            } else {
                graph.leaf(Name::Start(latch))
            }
        };
        let mut netlist = vec![FALSE; design.aig.latches.len()];
        for j in (0..design.aig.latch_count()).filter(|j| design.register(*j).is_none()) {
            netlist[j as usize] = start(&mut graph, j);
        }
        let mut own = vec![None; map.gold.len()];
        let mut apart = vec![false; netlist.len()];
        for p in points {
            if let What::Flop(l) = p.what {
                let e = map.flops[l as usize].map(|e| value_of(&netlist, e));
                apart[l as usize] = e != Some(netlist[l as usize]);
            }
            let What::Register(k) = p.what else { continue };
            let k = k as usize;
            let r = &design.claims.registers[k];
            let mine = start(&mut graph, r.latch);
            let entry = map.gold[k].map(|e| value_of(&netlist, e));
            // The rule "paired start": gold may start at any value of a bit without an initial value,
            // so for each start of the netlist it starts at the value of the entry. That is one start
            // for the whole run, because the bit has one entry. A bit with an initial value, or
            // with an x in it, has no choice.
            let chosen = !r.has_init && design.latch(k).reset > TRUE;
            let holds = entry.is_some_and(|e| chosen || mine == e);
            if !holds {
                own[k] = Some(mine);
            }
        }
        Phase {
            design,
            map,
            points,
            chosen,
            graph,
            netlist,
            carried: vec![false; own.len()],
            own,
            apart,
            step: 0,
        }
    }

    pub(super) fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The gold register bits and the flops that are not in `H`.
    pub(super) fn open(&self) -> Vec<What> {
        let own = self.own.iter().zip(0..).filter(|x| x.0.is_some());
        let apart = self.apart.iter().zip(0..).filter(|x| *x.0);
        let own = own.map(|x| What::Register(x.1));
        own.chain(apart.map(|x| What::Flop(x.1))).collect()
    }

    /// What the next step asks, or `None` when the map holds and no later step can change that, or
    /// when the phase is over.
    pub(super) fn ask(&mut self) -> Option<Asked> {
        let d = self.design;
        let open = self.open();
        if self.step == d.claims.reset_steps || open.is_empty() {
            return None;
        }
        // The variables that read a bit that is not in H. A gate reads earlier variables only.
        let mut reads = vec![false; d.aig.maxvar() as usize + 1];
        for w in open {
            let latch = match w {
                What::Register(k) => d.claims.registers[k as usize].latch,
                What::Flop(l) => l,
                What::Compare(_) => continue,
            };
            reads[d.latch_var(latch) as usize] = true;
        }
        for (of, n) in d.aig.ands.iter().zip(d.aig.first_and()..) {
            reads[n as usize] = of.iter().any(|l| reads[node(*l) as usize]);
        }
        let carried = d.reading(&|n| match n {
            Node::Latch(j) => d.register(j).is_some_and(|k| self.carried[k]),
            _ => false,
        });
        let rests = d.reading(&|n| match n {
            Node::Latch(j) => d.register(j).is_some_and(|k| self.carried[k]),
            Node::Input(k) => self.chosen.has(k),
            _ => false,
        });
        let asked = |p: &Point| match p.what {
            What::Register(_) | What::Flop(_) => true,
            What::Compare(k) => d.claims.compares[k as usize].kind == Compared::Pin,
        };
        let points: Vec<usize> = (0..self.points.len())
            .filter(|p| {
                let p = &self.points[*p];
                asked(p) && p.lits.iter().any(|l| reads[node(*l) as usize])
            })
            .collect();
        let next = d.aig.latches.iter().zip(0..);
        let next = next.filter(|(_, j)| d.register(*j).is_none());
        let roots = points.iter().flat_map(|p| self.points[*p].lits);
        let live = d.live(roots.chain(next.map(|(l, _)| l.next)));
        let (map, own, netlist, t) = (self.map, &self.own, &self.netlist, self.step);
        let mut leaf = |g: &mut Graph, n: Node| match n {
            Node::Input(k) => match d.level[k as usize] {
                Some(high) => u32::from(high),
                None => g.leaf(Name::Input(k, t)),
            },
            Node::Latch(j) => match d.register(j) {
                None => netlist[j as usize],
                Some(k) => match (own[k], map.gold[k]) {
                    (Some(l), _) => l,
                    (None, None) => g.leaf(Name::Free(j, t)),
                    (None, Some(e)) => value_of(netlist, e),
                },
            },
            Node::Const | Node::And(_) => FALSE,
        };
        let graph = &mut self.graph;
        let mut values = d.values(graph, &live, &mut leaf);
        let all = self.points;
        let of = |graph: &mut Graph, values: &[Lit]| -> Vec<(Lit, Lit)> {
            let asked = points.iter().map(|p| &all[*p]);
            asked.map(|p| sides(graph, values, p)).collect()
        };
        let pairs = of(graph, &values);
        let chosen = (!self.chosen.is_empty()).then(|| {
            let put_in = self.chosen.values(graph, &mut leaf);
            values = d.values(graph, &live, &mut |g, n| {
                put(Some(&put_in), n).unwrap_or_else(|| leaf(g, n))
            });
            of(graph, &values)
        });
        Some(Asked {
            pairs,
            chosen,
            carried: { points.iter() }.map(|p| all[*p].reads(&carried)).collect(),
            rests: { points.iter() }.map(|p| all[*p].reads(&rests)).collect(),
            points,
            values,
        })
    }

    /// Takes the step: `holds` says which claims of it are proved.
    ///
    /// # Errors
    /// The first input pin whose claim is not proved: the outputs of its cell are not one value for
    /// both sides from here on.
    pub(super) fn take(&mut self, asked: &Asked, holds: &[bool]) -> Result<(), What> {
        self.own.fill(None);
        self.carried.fill(false);
        self.apart.fill(false);
        for ((p, holds), rests) in asked.points.iter().zip(holds).zip(&asked.rests) {
            let p = &self.points[*p];
            match p.what {
                _ if *holds => {}
                What::Compare(_) => return Err(p.what),
                What::Register(k) => {
                    let [gold, undefined, netlist] = p.lits.map(|l| value(&asked.values, l));
                    self.own[k as usize] = Some(self.graph.mux(undefined, netlist, gold));
                    self.carried[k as usize] = *rests;
                }
                What::Flop(l) => self.apart[l as usize] = true,
            }
        }
        for (l, j) in self.design.aig.latches.iter().zip(0..) {
            if self.design.register(j).is_none() {
                self.netlist[j as usize] = value(&asked.values, l.next);
            }
        }
        for p in self.points {
            // The flop has the value of its entry, which has no entry itself.
            if let What::Flop(l) = p.what
                && !self.apart[l as usize]
                && let Some(e) = self.map.flops[l as usize]
            {
                self.netlist[l as usize] = value_of(&self.netlist, e);
            }
        }
        self.step += 1;
        Ok(())
    }

    /// The number of the step that [`Phase::ask`] is about.
    pub(super) fn step(&self) -> u32 {
        self.step
    }
}
