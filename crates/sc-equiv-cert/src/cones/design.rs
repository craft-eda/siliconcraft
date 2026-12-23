//! What has to hold: the claims, made from the design and the register map alone.
//!
//! With a state `n` of the netlist, the inputs `i` and the state `s = M(n)` that the map gives gold:
//!
//! - **One step** (`Design::points`). For each compared bit, `undefined | (gold == netlist)`. For
//!   each gold register bit that a claim reads and that has an entry, the same for its next value
//!   and what the map says about the next state of the netlist. A bit without an entry has any
//!   value.
//! - **The reset phase** (`Phase`). From every start and with the resets active, the map holds after
//!   the last step, and the input pins of the cells that are not modelled agree in every step.
//!
//! An undefined bit has a free input in the graph (`sc-equiv` makes one for each), and nothing here
//! treats it apart from another input. So the claims hold for every value of it, and no value that
//! the search chose for it has to be trusted.

use super::file::{Certificate, Claims, Compared, Entry, FileError};
use super::logic::{FALSE, Graph, Lit, Name, TRUE, node};
use crate::aiger::{Aig, Latch, Node};

/// A gold register bit whose latch is not known.
const NONE: u32 = u32::MAX;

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
}

/// What a claim is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum What {
    /// A compared bit, by position.
    Compare(u32),
    /// A gold register bit, by position.
    Register(u32),
}

/// The three literals of a claim: gold, where it is undefined, the netlist.
#[derive(Clone, Copy, Debug)]
pub(super) struct Point {
    pub(super) what: What,
    pub(super) lits: [Lit; 3],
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
        })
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
    /// netlist.
    ///
    /// # Errors
    /// The first fault.
    pub(super) fn check_map(&self, cert: &Certificate) -> Result<(), FileError> {
        let bad = |what: String| Err(FileError::Certificate(what));
        if cert.map.len() != self.claims.registers.len() {
            return bad(format!(
                "the map has {} entries, gold has {} register bits",
                cert.map.len(),
                self.claims.registers.len()
            ));
        }
        for (e, k) in cert.map.iter().zip(0usize..) {
            if let Some(Entry::Latch(l, _)) = e
                && self.register_of.get(*l as usize) != Some(&NONE)
            {
                return bad(format!(
                    "the entry of register bit {k} is no register bit of the netlist"
                ));
            }
        }
        Ok(())
    }

    /// The claim about gold register bit `k` with the entry `e`.
    fn register_point(&self, k: usize, e: Entry) -> Point {
        let netlist = match e {
            Entry::Constant(v) => u32::from(v),
            Entry::Latch(l, inverted) => self.aig.latches[l as usize].next ^ u32::from(inverted),
        };
        Point {
            what: What::Register(index(k)),
            lits: [
                self.latch(k).next,
                self.claims.registers[k].undefined,
                netlist,
            ],
        }
    }

    /// The claims about the compared bits in `want` and all that they rest on: the gold register bits
    /// that they read, directly or through another one, and the input pins of a cell whose outputs
    /// they read. In the order of the design.
    ///
    /// # Errors
    /// A fault of the graph: the netlist side reads gold, or gold reads the netlist.
    pub(super) fn points(
        &self,
        map: &[Option<Entry>],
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
                let [gold, undefined, netlist] = p.lits.map(node);
                stack.extend([(0, gold), (0, undefined), (1, netlist)]);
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
                        if let Some(e) = map[k] {
                            roots.push(self.register_point(k, e));
                        }
                    }
                    (1, None) => {}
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
    /// the graph for each point, which have to be equal.
    pub(super) fn question(&self, map: &[Option<Entry>], points: &[Point]) -> Question {
        let mut graph = Graph::new();
        let live = self.live(points.iter().flat_map(|p| p.lits));
        let v = self.values(&mut graph, &live, &mut |g, n| match n {
            Node::Input(k) => g.leaf(Name::Input(k, 0)),
            Node::Latch(j) => match self.register(j) {
                None => g.leaf(Name::State(j)),
                Some(k) => match map[k] {
                    None => g.leaf(Name::Free(j, 0)),
                    Some(Entry::Constant(c)) => u32::from(c),
                    Some(Entry::Latch(l, inverted)) => g.leaf(Name::State(l)) ^ u32::from(inverted),
                },
            },
            Node::Const | Node::And(_) => FALSE,
        });
        let pairs = points.iter().map(|p| sides(&mut graph, &v, p)).collect();
        Question { graph, pairs }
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

/// The reset phase, step by step. `H` is the set of the gold register bits for which the map holds.
///
/// A step keeps the map for a bit whose claim reads bits of `H` only, because that claim is proved.
/// Every other bit is asked about on logic from the starts. When that is not proved the bit is not in
/// `H` and has its own value from then on, the one of the netlist where it is undefined: gold may
/// store any value there.
pub(super) struct Phase<'a> {
    design: &'a Design,
    map: &'a [Option<Entry>],
    points: &'a [Point],
    graph: Graph,
    /// For each latch of the netlist its value before the step.
    netlist: Vec<Lit>,
    /// For each gold register bit its own value when it is not in `H`.
    own: Vec<Option<Lit>>,
    /// The next step.
    step: u32,
}

/// What a step of the reset phase asks.
pub(super) struct Asked {
    /// The points, by position.
    pub(super) points: Vec<usize>,
    /// For each of them the two literals that have to be equal.
    pub(super) pairs: Vec<(Lit, Lit)>,
    /// The values of all variables that the step needs.
    values: Vec<Lit>,
}

impl<'a> Phase<'a> {
    /// The state before the first step.
    pub(super) fn new(
        design: &'a Design,
        map: &'a [Option<Entry>],
        points: &'a [Point],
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
        let mut own = vec![None; map.len()];
        for p in points {
            let What::Register(k) = p.what else { continue };
            let k = k as usize;
            let r = &design.claims.registers[k];
            let mine = start(&mut graph, r.latch);
            let holds = match map[k] {
                None => false,
                Some(Entry::Constant(v)) => mine == u32::from(v),
                Some(Entry::Latch(l, inverted)) => {
                    let flop = &design.aig.latches[l as usize];
                    // The rule "paired start": a bit without an initial value whose flop has none
                    // starts at the start of the flop.
                    let paired = !r.has_init && flop.reset > TRUE;
                    paired || mine == netlist[l as usize] ^ u32::from(inverted)
                }
            };
            if !holds {
                own[k] = Some(mine);
            }
        }
        Phase {
            design,
            map,
            points,
            graph,
            netlist,
            own,
            step: 0,
        }
    }

    pub(super) fn graph(&self) -> &Graph {
        &self.graph
    }

    /// The gold register bits that are not in `H`.
    pub(super) fn open(&self) -> Vec<usize> {
        (0..self.own.len())
            .filter(|k| self.own[*k].is_some())
            .collect()
    }

    /// What the next step asks, or `None` when the map holds and no later step can change that, or
    /// when the phase is over.
    pub(super) fn ask(&mut self) -> Option<Asked> {
        let d = self.design;
        if self.step == d.claims.reset_steps || self.own.iter().all(Option::is_none) {
            return None;
        }
        // The variables that read a bit that is not in H. A gate reads earlier variables only.
        let mut reads = vec![false; d.aig.maxvar() as usize + 1];
        for k in self.open() {
            reads[d.latch_var(d.claims.registers[k].latch) as usize] = true;
        }
        for (of, n) in d.aig.ands.iter().zip(d.aig.first_and()..) {
            reads[n as usize] = of.iter().any(|l| reads[node(*l) as usize]);
        }
        let asked = |p: &Point| match p.what {
            What::Register(_) => true,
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
        let values = d.values(&mut self.graph, &live, &mut |g, n| match n {
            Node::Input(k) => match d.level[k as usize] {
                Some(high) => u32::from(high),
                None => g.leaf(Name::Input(k, t)),
            },
            Node::Latch(j) => match d.register(j) {
                None => netlist[j as usize],
                Some(k) => match (own[k], map[k]) {
                    (Some(l), _) => l,
                    (None, None) => g.leaf(Name::Free(j, t)),
                    (None, Some(Entry::Constant(c))) => u32::from(c),
                    (None, Some(Entry::Latch(l, inverted))) => {
                        netlist[l as usize] ^ u32::from(inverted)
                    }
                },
            },
            Node::Const | Node::And(_) => FALSE,
        });
        let pairs = points
            .iter()
            .map(|p| sides(&mut self.graph, &values, &self.points[*p]))
            .collect();
        Some(Asked {
            points,
            pairs,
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
        for (p, holds) in asked.points.iter().zip(holds) {
            let p = &self.points[*p];
            match p.what {
                _ if *holds => {}
                What::Compare(_) => return Err(p.what),
                What::Register(k) => {
                    let [gold, undefined, netlist] = p.lits.map(|l| value(&asked.values, l));
                    self.own[k as usize] = Some(self.graph.mux(undefined, netlist, gold));
                }
            }
        }
        for (l, j) in self.design.aig.latches.iter().zip(0..) {
            if self.design.register(j).is_none() {
                self.netlist[j as usize] = value(&asked.values, l.next);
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
