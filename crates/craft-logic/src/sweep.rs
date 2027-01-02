//! The parts the two sweepers share ([`mod@crate::fraig`] and [`mod@crate::functional_reduction`]): the
//! error, the counts, a seeded generator, the simulation of a network over `craft-sim`, and the CNF
//! of a network made on demand over `craft-sat`.
//!
//! Source: ABC `src/proof/cec/cecSatG2.c` (`Cec4_ObjGetCnfVar`: one variable per node, made when
//! a query reaches it, the clauses of the gate with it; `Cec4_ManSatSolverRecycle`),
//! `berkeley-abc/abc` at `bd23a971519f70b1a8dbb8d0a2c0574eeb69af69`; mockturtle
//! `include/mockturtle/algorithms/circuit_validator.hpp` (`add_clauses_for_2input_gate`,
//! `restart`), `lsils/mockturtle` at `a3f817de4005ee6ae12b4dd1ffcf4a4f910691d7`.
//!
//! Restructured against the sources: one solver trait (`craft-sat`) instead of the solvers of the
//! tools; the simulation is `craft-sim` (the whole graph is evaluated when a row is needed after new
//! patterns, where ABC and mockturtle re-simulate a cone or a node); the CNF is made without a
//! recursion (an explicit stack), so a deep network does not overflow the stack.

use std::fmt;

use craft_api::diag::Diagnostic;
use craft_core::rng::mix;
use craft_kernel::Job;
use craft_sat::{BatSolver, Budget, Lit as SatLit, Model, SatResult, SatSolver, Var, gates};
use craft_sim::{Edge, Graph, Id, Spec, Values};

use crate::Storage;
use crate::algo::AigOps;
use crate::net::{Gate, Kind};
use crate::network::{LocalLit, Network};
use crate::storage::{Obj, Prov};

/// Why a sweep stopped.
#[derive(Clone, Debug)]
pub enum SweepError {
    /// The job of the caller was cancelled or went over its budget (`KRN0003`, `KRN0002`).
    Job(Diagnostic),
    /// The simulation graph could not be made (a network too large for it).
    Sim(String),
    /// The parallel sweep has pending pairs and none can be called: a fault of the sweep, never
    /// an answer.
    Stalled(String),
}

impl fmt::Display for SweepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SweepError::Job(d) => write!(f, "{}", d.message),
            SweepError::Sim(m) | SweepError::Stalled(m) => f.write_str(m),
        }
    }
}

impl std::error::Error for SweepError {}

impl From<Diagnostic> for SweepError {
    fn from(d: Diagnostic) -> Self {
        SweepError::Job(d)
    }
}

/// What a sweep did. Every pair that a SAT call did not decide is counted in `open` and is not
/// merged.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SweepStats {
    /// The classes of two nodes or more when the SAT part started.
    pub classes: u32,
    /// The nodes that had a representative when the SAT part started (the constant class
    /// included).
    pub candidates: u32,
    /// The SAT queries of a pair (one pair is one or two solver calls).
    pub sat_calls: u32,
    /// Pairs proved equal: merged.
    pub proved: u32,
    /// Pairs the solver told apart: a counter-example refines the classes.
    pub disproved: u32,
    /// Pairs the conflict budget left open: counted, never merged.
    pub open: u32,
    /// Nodes that the hashing of the new network had already made equal to their
    /// representative: merged without a call.
    pub structural: u32,
    /// Pairs not tried because the two nodes carry another tag.
    pub tag_skipped: u32,
    /// Counter-example patterns added to the simulation.
    pub patterns: u32,
    /// Patterns made from the classes by the guided simulation.
    pub guided: u32,
    /// Times the solver was dropped and the clauses made again.
    pub recycled: u32,
}

/// `SplitMix64` (the finaliser of `craft-sim`, one generator for the crate).
#[derive(Clone, Debug)]
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub(crate) fn word(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(craft_core::rng::GOLDEN);
        mix(self.0)
    }

    /// A number below `n` (`n > 0`).
    pub(crate) fn below(&mut self, n: usize) -> usize {
        usize::try_from(self.word() % (n as u64)).unwrap_or(0)
    }
}

/// The simulation of a network: `craft-sim` rows of words, the row of a node at its own number.
pub(crate) struct Sim {
    graph: Graph,
    vals: Values,
    words: usize,
    /// The row of every node (a levelled graph); empty: a node is at its own number.
    slot: Vec<u32>,
}

impl Sim {
    /// A simulation of `x` over `words` words of 64 patterns, all zero. The inputs are the nodes
    /// `1..=n`; a node that is not a live gate is a zero row.
    pub(crate) fn new<N: Network + Sync>(x: &N, words: usize) -> Result<Sim, SweepError> {
        let inputs: Vec<u32> = (1..=x.num_inputs()).collect();
        Sim::with_inputs(x, words, &inputs)
    }

    /// [`Sim::new`] for a network whose inputs are the nodes `inputs` (in input order).
    pub(crate) fn with_inputs<N: Network + Sync>(
        x: &N,
        words: usize,
        inputs: &[u32],
    ) -> Result<Sim, SweepError> {
        let is_input: std::collections::BTreeSet<u32> = inputs.iter().copied().collect();
        let n = x.num_ids() as usize;
        let gate = |node: u32| {
            if node == 0 || is_input.contains(&node) {
                None
            } else {
                x.gate_of(node)
            }
        };
        // The graph wants every fanin before its reader: a network whose ids are in that order
        // is placed as it is, else the nodes go in the order of a walk from each node.
        let ordered = (0..n).all(|i| {
            gate(u32::try_from(i).unwrap_or(u32::MAX))
                .is_none_or(|g| g.fanins.iter().all(|l| (l.node() as usize) < i))
        });
        let mut at: Vec<u32> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        if !ordered {
            at = vec![u32::MAX; n];
            let mut stack: Vec<u32> = Vec::new();
            for root in 0..u32::try_from(n).unwrap_or(u32::MAX) {
                stack.push(root);
                while let Some(&v) = stack.last() {
                    if at[v as usize] != u32::MAX {
                        stack.pop();
                        continue;
                    }
                    let todo: Vec<u32> = gate(v)
                        .map(|g| g.fanins.map(LocalLit::node))
                        .into_iter()
                        .flatten()
                        .filter(|&c| at[c as usize] == u32::MAX && c != v)
                        .collect();
                    if todo.is_empty() {
                        at[v as usize] = u32::try_from(order.len()).unwrap_or(u32::MAX);
                        order.push(v);
                        stack.pop();
                    } else {
                        stack.extend(todo);
                    }
                }
            }
        }
        let place = |node: u32| -> usize {
            if ordered {
                node as usize
            } else {
                at[node as usize] as usize
            }
        };
        let edge = |l: LocalLit| Edge::new(Id::of_slot(place(l.node())), l.is_compl());
        let spec = |pos: usize| {
            let node = if ordered {
                u32::try_from(pos).unwrap_or(u32::MAX)
            } else {
                order[pos]
            };
            if node == 0 {
                Spec::Zero
            } else if is_input.contains(&node) {
                Spec::Input
            } else {
                match x.gate_of(node) {
                    Some(Gate {
                        kind: Kind::And,
                        fanins,
                        ..
                    }) => Spec::And(edge(fanins[0]), edge(fanins[1])),
                    Some(Gate {
                        kind: Kind::Xor,
                        fanins,
                        ..
                    }) => Spec::Xor(edge(fanins[0]), edge(fanins[1])),
                    None => Spec::Zero,
                }
            }
        };
        let (graph, by_pos) =
            Graph::levelled(n, spec).map_err(|e| SweepError::Sim(e.to_string()))?;
        let slot = if ordered {
            by_pos
        } else {
            (0..n).map(|i| by_pos[at[i] as usize]).collect()
        };
        let vals = Values::try_new(&graph, words).map_err(|e| SweepError::Sim(e.to_string()))?;
        Ok(Sim {
            graph,
            vals,
            words,
            slot,
        })
    }

    /// A simulation of the AND nodes of `s` as they are now, in any order of the ids (a levelled
    /// graph). The constant is the row 0 (zero), an input and an XOR row of a session are free
    /// rows, a node that is not a live gate is a zero row.
    pub(crate) fn from_storage<S: Storage>(s: &S, words: usize) -> Result<Sim, SweepError> {
        let edge = |l: LocalLit| Edge::new(Id::of_slot(l.node() as usize), l.is_compl());
        let spec = |slot: usize| {
            let id = u32::try_from(slot).unwrap_or(u32::MAX);
            match s.obj(id) {
                Obj::Input => Spec::Input,
                Obj::And(f) => Spec::And(edge(f[0]), edge(f[1])),
                _ => Spec::Zero,
            }
        };
        let n = s.num_ids() as usize;
        let specs: Vec<Spec> = (0..n).map(spec).collect();
        let (graph, slot) =
            Graph::levelled(n, |i| specs[i]).map_err(|e| SweepError::Sim(e.to_string()))?;
        let vals = Values::try_new(&graph, words).map_err(|e| SweepError::Sim(e.to_string()))?;
        Ok(Sim {
            graph,
            vals,
            words,
            slot,
        })
    }

    pub(crate) fn words(&self) -> usize {
        self.words
    }

    fn at(&self, node: u32) -> usize {
        self.slot
            .get(node as usize)
            .map_or(node as usize, |&s| s as usize)
    }

    pub(crate) fn row(&self, node: u32) -> &[u64] {
        self.vals.row(self.at(node))
    }

    pub(crate) fn row_mut(&mut self, node: u32) -> &mut [u64] {
        let s = self.at(node);
        self.vals.row_mut(s)
    }

    /// Computes every gate row from the input rows.
    pub(crate) fn eval(&mut self) {
        self.graph.evaluate(&mut self.vals);
    }
}

const NO_VAR: u32 = u32::MAX;

/// The CNF of a network, made on demand in one solver.
pub(crate) struct Cnf {
    solver: BatSolver,
    var: Vec<u32>,
    used: Vec<u32>,
    made: u64,
    clauses: usize,
    /// The fault of the tests [`crate::storage::Faults::sweep_encoder_shortens_clause`].
    shorten: bool,
}

impl Cnf {
    /// An encoder with the fault of the tests on (`shorten`) or off.
    pub(crate) fn with_fault(shorten: bool) -> Cnf {
        Cnf {
            shorten,
            ..Cnf::new()
        }
    }

    /// An encoder that takes the table of variables of an earlier one ([`Cnf::into_table`]: every
    /// entry is `NO_VAR`), so a run of many short solvers allocates the table of the network
    /// once for each thread and not once for each solver.
    pub(crate) fn with_table(shorten: bool, var: Vec<u32>) -> Cnf {
        Cnf {
            var,
            shorten,
            ..Cnf::new()
        }
    }

    /// The table of variables with every entry of the nodes made cleared, for [`Cnf::with_table`].
    /// The cost follows the nodes made, not the size of the table.
    pub(crate) fn into_table(mut self) -> Vec<u32> {
        for &n in &self.used {
            self.var[n as usize] = NO_VAR;
        }
        self.var
    }

    pub(crate) fn new() -> Cnf {
        Cnf {
            solver: BatSolver::new(),
            var: Vec::new(),
            used: Vec::new(),
            made: 0,
            clauses: 0,
            shorten: false,
        }
    }

    /// The nodes that have a variable.
    pub(crate) fn num_used(&self) -> usize {
        self.used.len()
    }

    /// The work the solver has done (calls, conflicts, propagations, decisions), reset included.
    pub(crate) fn sat_stats(&self) -> craft_sat::SatStats {
        self.solver.stats()
    }

    /// The nodes that got a variable since the table was taken, reset included (a count).
    pub(crate) fn made(&self) -> u64 {
        self.made
    }

    /// The inputs of the cones of `roots` in ascending order of node, and the nodes the walk
    /// visited. Every node of the cones has a variable (`var_of` made them), and the walk marks
    /// a node in the top bit of its entry of the table and clears the marks at the end, so it
    /// needs no set: the cost is the cones, never the size of the table.
    pub(crate) fn cone_inputs(
        &mut self,
        gate: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
        roots: [u32; 2],
    ) -> (Vec<u32>, u64) {
        const MARK: u32 = 1 << 31;
        let mut stack: Vec<u32> = roots.to_vec();
        let mut visited: Vec<u32> = Vec::new();
        let mut inputs: Vec<u32> = Vec::new();
        while let Some(n) = stack.pop() {
            let at = n as usize;
            debug_assert!(self.var[at] != NO_VAR, "a node of a cone has a variable");
            if self.var[at] & MARK != 0 {
                continue;
            }
            self.var[at] |= MARK;
            visited.push(n);
            match gate(n) {
                Some((_, f)) => stack.extend(f.iter().map(|l| l.node())),
                None if n > 0 => inputs.push(n),
                None => {}
            }
        }
        for &n in &visited {
            self.var[n as usize] &= !MARK;
        }
        inputs.sort_unstable();
        (inputs, visited.len() as u64)
    }

    /// The clauses made since the last reset.
    pub(crate) fn num_clauses(&self) -> usize {
        self.clauses
    }

    /// Drops every variable and clause: the next query makes the cones again.
    pub(crate) fn reset(&mut self) {
        self.solver.reset();
        for &n in &self.used {
            self.var[n as usize] = NO_VAR;
        }
        self.used.clear();
        self.clauses = 0;
    }

    fn clause(&mut self, lits: &[SatLit]) {
        self.solver.add_clause(lits);
        self.clauses += 1;
    }

    fn set(&mut self, node: u32) -> Var {
        if node as usize >= self.var.len() {
            self.var.resize(node as usize + 1, NO_VAR);
        }
        let v = self.solver.new_var();
        self.var[node as usize] = v.0;
        self.used.push(node);
        self.made += 1;
        v
    }

    /// The variable of `node` if it has one.
    pub(crate) fn known(&self, node: u32) -> Option<Var> {
        match self.var.get(node as usize) {
            Some(&v) if v != NO_VAR => Some(Var(v)),
            _ => None,
        }
    }

    /// The solver variable of `node`, with the clauses of its cone made if they were not.
    /// `gate` gives the kind and the operands of a gate node and `None` for the constant and
    /// an input (the constant is made false).
    pub(crate) fn var_of(
        &mut self,
        node: u32,
        gate: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
    ) -> Var {
        let mut stack = vec![node];
        while let Some(&top) = stack.last() {
            if self.known(top).is_some() {
                stack.pop();
                continue;
            }
            let Some((kind, f)) = gate(top) else {
                let v = self.set(top);
                if top == 0 {
                    self.clause(&[SatLit::neg(v)]);
                }
                stack.pop();
                continue;
            };
            // the operands without a variable go on the stack in operand order
            let before = stack.len();
            for l in f {
                if self.known(l.node()).is_none() {
                    stack.push(l.node());
                }
            }
            if stack.len() != before {
                continue;
            }
            let lit = |s: &Cnf, l: LocalLit| {
                SatLit::new(s.known(l.node()).unwrap_or(Var(0)), !l.is_compl())
            };
            let (a, b) = (lit(self, f[0]), lit(self, f[1]));
            let v = self.set(top);
            let o = SatLit::pos(v);
            match kind {
                Kind::And if self.shorten => {
                    self.solver.add_clause(&[!o, a]);
                    self.solver.add_clause(&[!o, b]);
                    self.solver.add_clause(&[!a, o]);
                }
                Kind::And => gates::add_and(&mut self.solver, o, a, b),
                Kind::Xor => gates::add_xor(&mut self.solver, o, a, b),
            }
            self.clauses += if kind == Kind::And { 3 } else { 4 };
            stack.pop();
        }
        self.known(node).unwrap_or(Var(0))
    }

    /// Solves under `assumptions` with a conflict budget (`None`: only the job limits it).
    pub(crate) fn solve(
        &mut self,
        assumptions: &[SatLit],
        conflicts: Option<u64>,
        job: &Job,
    ) -> Result<SatResult, SweepError> {
        let budget = conflicts.map_or(Budget::UNLIMITED, Budget::conflicts);
        Ok(self.solver.solve(assumptions, budget, job)?)
    }
}

/// The answer of one pair query.
pub(crate) enum PairResult {
    /// Equal (up to the complement asked for) on every input.
    Proved,
    /// A model of the loaded cones on which the two differ.
    Cex(Model),
    /// A call left open by the conflict budget.
    Open,
}

impl Cnf {
    /// Adds the clauses `a == b` (`a == !b` when `opposite`): a pair proved earlier helps the
    /// later queries of this solver.
    pub(crate) fn equate(&mut self, a: Var, b: Var, opposite: bool) {
        let (pa, na) = (SatLit::pos(a), SatLit::neg(a));
        let (pb, nb) = if opposite {
            (SatLit::neg(b), SatLit::pos(b))
        } else {
            (SatLit::pos(b), SatLit::neg(b))
        };
        self.clause(&[na, pb]);
        self.clause(&[pa, nb]);
    }

    /// `Cec4_ManSolveTwo`: are the nodes `n0 < n1` equal up to `fcompl`? The first call asks for
    /// `n0 = 0, n1 = !fcompl`, the second (not for the constant) for the other direction; a
    /// model of either is a counter-example, a call over the budget leaves the pair open.
    pub(crate) fn pair(
        &mut self,
        gate: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
        n0: u32,
        n1: u32,
        fcompl: bool,
        conflicts: Option<u64>,
        job: &Job,
    ) -> Result<PairResult, SweepError> {
        let v0 = self.var_of(n0, gate);
        let v1 = self.var_of(n1, gate);
        let first = [SatLit::neg(v0), SatLit::new(v1, !fcompl)];
        match self.solve(&first, conflicts, job)? {
            SatResult::Sat(m) => return Ok(PairResult::Cex(m)),
            SatResult::Exhausted => return Ok(PairResult::Open),
            SatResult::Unsat(_) => {}
        }
        if n0 > 0 {
            let second = [SatLit::pos(v0), SatLit::new(v1, fcompl)];
            match self.solve(&second, conflicts, job)? {
                SatResult::Sat(m) => return Ok(PairResult::Cex(m)),
                SatResult::Exhausted => return Ok(PairResult::Open),
                SatResult::Unsat(_) => {}
            }
        }
        Ok(PairResult::Proved)
    }
}

/// The kind and operands of a gate of `x`, `None` for the constant and the inputs.
pub(crate) fn plain_gate(x: &Dense, node: u32) -> Option<(Kind, [LocalLit; 2])> {
    x.gate(node).map(|g| (g.kind, g.fanins))
}

/// The network a sweep builds its result in: the one body of a [`Storage`] above the old nodes
/// ([`InPlace`]).
pub(crate) trait Target {
    /// The literal of input `i`.
    fn input(&self, i: u32) -> LocalLit;
    /// The gate over `a` and `b` for the node `old` of the network that is swept (its tag, and
    /// for a storage its origin), hashed: a literal when it folds, the gate that exists, else a
    /// new one.
    fn make(&mut self, kind: Kind, a: LocalLit, b: LocalLit, tag: u32, old: u32) -> LocalLit;
    /// The kind and operands of a node made, `None` for the constant and the inputs.
    fn gate(&self, n: u32) -> Option<(Kind, [LocalLit; 2])>;
    /// The nodes (ids) so far.
    fn num_nodes(&self) -> usize;
    /// The number of the input node `n` among the nodes of the swept network (the inputs are
    /// the nodes `1..=n_in` there).
    fn input_index(&self, n: u32) -> u32;
}

impl<T: Target + ?Sized> Target for &mut T {
    fn input(&self, i: u32) -> LocalLit {
        (**self).input(i)
    }
    fn make(&mut self, kind: Kind, a: LocalLit, b: LocalLit, tag: u32, old: u32) -> LocalLit {
        (**self).make(kind, a, b, tag, old)
    }
    fn gate(&self, n: u32) -> Option<(Kind, [LocalLit; 2])> {
        (**self).gate(n)
    }
    fn num_nodes(&self) -> usize {
        (**self).num_nodes()
    }
    fn input_index(&self, n: u32) -> u32 {
        (**self).input_index(n)
    }
}

/// Gates in plain arrays, read only: the constant, `n_inputs` inputs and the gates in the order
/// given, which must be a topological order. Nothing is hashed or merged, so the numbering is the
/// caller's. The sweeps read the network they rebuild in place through it ([`Snapshot`]).
pub(crate) struct Dense {
    n_inputs: u32,
    gates: Vec<Gate>,
}

impl Dense {
    pub(crate) fn from_gates(n_inputs: u32, gates: Vec<Gate>) -> Dense {
        Dense { n_inputs, gates }
    }

    pub(crate) fn num_nodes(&self) -> u32 {
        1 + self.n_inputs + u32::try_from(self.gates.len()).unwrap_or(u32::MAX)
    }

    /// The gate of `node`, `None` for the constant and the inputs.
    pub(crate) fn gate(&self, node: u32) -> Option<&Gate> {
        let at = node.checked_sub(1 + self.n_inputs)?;
        self.gates.get(at as usize)
    }
}

impl Network for Dense {
    fn num_inputs(&self) -> u32 {
        self.n_inputs
    }
    fn num_ids(&self) -> u32 {
        self.num_nodes()
    }
    fn gate_of(&self, node: u32) -> Option<Gate> {
        self.gate(node).copied()
    }
    fn num_outputs(&self) -> u32 {
        0
    }
    fn output(&self, k: u32) -> LocalLit {
        panic!("a plain copy has no output {k}")
    }
}

/// A read-only copy of the gates of a [`Storage`] in the dense numbering the sweeps read: the
/// constant, the inputs in the order of [`Storage::input_node`], then the AND and XOR gates in
/// the order of their ids. Plain arrays (16 bytes a gate), no table: it is what the simulation
/// and the SAT queries read while the new gates are made in the body itself.
pub(crate) struct Snapshot {
    pub(crate) net: Dense,
    /// The id in the storage of each node of the copy.
    pub(crate) ids: Vec<u32>,
    /// For each id of the storage that is an input, its node in the copy (`u32::MAX` for the rest).
    input_of: Vec<u32>,
}

impl Snapshot {
    /// The copy of `s`, whose ids must be topological ([`crate::storage::Aux::topo`]).
    pub(crate) fn of<S: Storage>(s: &S) -> Snapshot {
        let n_in = s.num_inputs();
        let mut snap_of = vec![u32::MAX; s.num_ids() as usize];
        let mut ids = vec![0u32];
        snap_of[0] = 0;
        for i in 0..n_in {
            snap_of[s.input_node(i) as usize] = 1 + i;
            ids.push(s.input_node(i));
        }
        let input_of = snap_of.clone();
        let mut gates = Vec::new();
        for id in 0..s.num_ids() {
            let Some(g) = s.gate_of(id) else { continue };
            let at = |l: LocalLit| LocalLit::new(snap_of[l.node() as usize], l.is_compl());
            let fanins = g.fanins.map(at);
            debug_assert!(
                fanins.iter().all(|l| l.node() != u32::MAX),
                "the ids are not topological"
            );
            snap_of[id as usize] = 1 + n_in + u32::try_from(gates.len()).unwrap_or(u32::MAX);
            ids.push(id);
            // a frozen gate has a region of its own in the copy: no class of the simulation holds
            // it with another node, so no sweep merges it
            let tag = if s.frozen(id) && !s.aux().faults.frozen_sweep_merge {
                crate::frozen::tag_of_frozen(id)
            } else {
                g.tag
            };
            gates.push(Gate {
                kind: g.kind,
                fanins,
                tag,
            });
        }
        Snapshot {
            net: Dense::from_gates(n_in, gates),
            ids,
            input_of,
        }
    }
}

/// The gates of a sweep made in the body of a [`Storage`], above the nodes of the copy, in the
/// tag and with the origin of the node they stand for.
pub(crate) struct InPlace<'a, S: Storage> {
    pub(crate) s: &'a mut S,
    pub(crate) snap: &'a Snapshot,
}

impl<S: Storage> Target for InPlace<'_, S> {
    fn input(&self, i: u32) -> LocalLit {
        self.s.input(i)
    }
    fn make(&mut self, kind: Kind, a: LocalLit, b: LocalLit, tag: u32, old: u32) -> LocalLit {
        let prov = if self.s.aux().faults.rebuild_tag_lost {
            Prov::default()
        } else if tag & crate::frozen::FROZEN_TAG != 0 {
            // the copy gave a frozen gate a tag of its own: it is made again in its own region,
            // frozen, and fresh
            let at = self.snap.ids[old as usize];
            Prov {
                frozen: self.s.aux().frozen.class(at),
                ..self.s.prov(at)
            }
        } else {
            Prov {
                tag,
                origin: self.s.prov(self.snap.ids[old as usize]).origin,
                frozen: 0,
            }
        };
        match kind {
            Kind::And => self.s.and_prov(a, b, prov),
            Kind::Xor => self.s.xor_prov(a, b, prov),
        }
    }
    fn gate(&self, n: u32) -> Option<(Kind, [LocalLit; 2])> {
        self.s.gate_of(n).map(|g| (g.kind, g.fanins))
    }
    fn num_nodes(&self) -> usize {
        self.s.num_ids() as usize
    }
    fn input_index(&self, n: u32) -> u32 {
        self.snap.input_of[n as usize]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The gates `3 = a & b` and `4 = a ^ b` over the inputs 1 and 2.
    fn gate(n: u32) -> Option<(Kind, [LocalLit; 2])> {
        let (a, b) = (LocalLit::new(1, false), LocalLit::new(2, false));
        match n {
            3 => Some((Kind::And, [a, b])),
            4 => Some((Kind::Xor, [a, b])),
            _ => None,
        }
    }

    /// A table that went through a solver comes back clear, and a solver on it makes the variables
    /// of a fresh one: reusing it changes no answer, only the allocation.
    #[test]
    fn a_returned_table_is_clear_and_gives_the_variables_of_a_fresh_encoder() {
        let mut first = Cnf::new();
        let fresh = (first.var_of(3, &gate), first.var_of(4, &gate));
        // a recycle in the middle, then more nodes: the table is clear after both
        first.reset();
        first.var_of(4, &gate);
        let table = first.into_table();
        assert!(
            table.iter().all(|&v| v == NO_VAR),
            "every entry of the returned table is cleared: {table:?}"
        );
        let mut second = Cnf::with_table(false, table);
        assert!(second.known(3).is_none() && second.known(4).is_none());
        let reused = (second.var_of(3, &gate), second.var_of(4, &gate));
        assert_eq!(fresh.0.0, reused.0.0);
        assert_eq!(fresh.1.0, reused.1.0);
        assert_eq!(second.num_used(), 4, "the nodes 1 to 4 have a variable");
    }
}
