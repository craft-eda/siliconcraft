//! The parallel SAT sweeper (BO6): [`mod@crate::fraig`] in rounds of cost-balanced shards.
//!
//! The classes come from the simulation stage of `fraig` (one code: `Man`). Every node keeps its
//! value in a table of gate keys (`Scratch`, the folds and keys of the hashed network of the
//! sweeps), as the serial sweep keeps it in its new network, so a node with the value of its
//! representative is merged without a call (`structural`, the merge of `Gia_ManHashAnd` in
//! `Cec4_ManPerformSweeping`). The result is built at the end in node order (`reduced_into`),
//! so its numbering is the serial sweep's. Then, in rounds:
//!
//! 1. every node that has a representative and no verdict is a pending pair (representative,
//!    node). A pair is ready when no pending node is in the reduced cone of either node (`blk`),
//!    so a call sees every node below it decided, as in the serial sweep. The lowest pending
//!    node is always ready, so a round makes progress;
//! 2. the ready pairs are put in key order (representative, node) and cut into shards by their
//!    estimated cost (the size of the cones, saturated): a shard ends when the next pair would
//!    take it over `shard_cost`. The cut depends on the costs, the keys and `shard_cost` only,
//!    never on the thread count;
//! 3. every shard has its own solver (`Cnf`, `craft_sat::gates`), loads only the cones of its pairs
//!    and adds each pair it proves as clauses, so later pairs of the shard use it. The cones are
//!    read on the reduced network: a node that an earlier round merged is read as its
//!    representative (`reduced_gate`), as `Cec4_ManSweepNode` proves on its new network. A shard
//!    stops after `cex_cap` counter-examples (the rest of its pairs wait for the next round);
//! 4. the results are applied serially in shard order, then pair order: a proof becomes a merge, a
//!    counter-example becomes a pattern bit, an open pair is counted and never retried;
//! 5. only what the results changed is settled again (`Round::drain`), lowest node first: the
//!    readers of a node, the nodes merged into it, and the pending members of the class of a
//!    representative, when its flags change or its value changes with nothing pending below it.
//!    A node with a pending node in its cone changes its value at every merge below it, and its
//!    readers wait until its cone is decided. A cascade stops where the hashed gate is
//!    unchanged. The total of this work over all rounds is each node once for each operand
//!    whose flags changed or whose value changed with nothing pending below, the nodes merged
//!    into a changed node and the class members of changed representatives; it follows the
//!    decided cones, not the number of merges that a pending cone saw.
//!
//! Counter-examples are written into the pattern words, as in ABC (`Cec4_ManSweepNode`,
//! `cecSatG2.c` line 1694): when the words are full the whole network is simulated again and every
//! class the patterns separate is split (`Cec4_ManSimulate`, line 1697, `Man::simulate`, parallel
//! by level), and the next patterns overwrite the words. Between two such points a node takes the
//! patterns into account when its pair is next ready: the rows of the cones of the node and of its
//! representative are made again (`Man::resim`, `Cec4_ManSimulate_rec`), and the node keeps its
//! representative, takes the first member of its class that has its values, or is done
//! (`Man::local_repr`, `Cec4_ManFindRepr`, line 1749, and `Cec4_ManPerformSweeping`, line 1972).
//! The classes are not changed by it. So a round costs the cones it checks and the filters over
//! the nodes that still have a pair (below), not a pass over all nodes, and a counter-example
//! reaches every pair at the latest when it is ready.
//!
//! A pair is called only when everything below it is decided, so the merges of other shards of
//! the same round that a call would need do not exist.
//!
//! A shard does not simulate its own counter-examples before its next call as the serial sweep
//! does: its pairs are fixed at the round start, so a call that such a counter-example would
//! have avoided is made (`ibex.full` makes about twice the calls of the serial sweep). This is
//! the difference from ABC that remains, besides the order of the calls.
//!
//! The budget of a call is `conflicts`, a tenth of it (at least 1) when a node of the pair is
//! open or built over an open node, as in the serial sweep (`Cec4_ManSolveTwo`, line 1550,
//! `vFails` of the nodes of the new network, and line 1961 where a gate over a failed fanin is
//! marked). The flag is of the gate of the new network, so a node with the key of an open node
//! has it (`Round::failed_new`). A shard knows the open nodes of the earlier rounds (the flags,
//! kept up to date by the drain) and its own earlier calls (`failed_here`); the open pairs of
//! other shards of the same round reach it in the next round.
//!
//! The region tag of a pair is decided in the first pass, with the keys, and not after the proofs
//! of the nodes below as in the serial sweep.
//!
//! Parallel and serial parts. Parallel: the filters over the pending nodes of a round
//! (`compact`), the sort of the pairs, the shards (`try_map_costed`, costliest first), the
//! simulation of the whole network (parallel by level in `craft-sim`). Serial: the first pass over
//! the nodes (the keys of the gates, once, O(nodes), small against the SAT work) and the final
//! build in node order (once, as in the serial sweep), the cost estimate and the readers of the
//! nodes (one pass each), the check of the ready pairs against the counter-examples (the cones
//! made again, each gate at most once for each round), the
//! application of the results (proportional to the pairs of the round, each of which cost a SAT
//! call), the drain (bounded as above) and the simulation stage of `fraig` (guided patterns come
//! from one generator in order).
//!
//! What the rounds follow: a round calls the pairs that are ready, so the rounds are the longest
//! chain of pairs that need a call, each above the next; it follows the logic depth of the nodes
//! that merge by a proof, not the number of nodes (27 rounds on 233751 gates, 62 on 435762 and 183 on a
//! divider of 20717 gates and 4361 levels). Each round filters the pending nodes (a parallel pass over the
//! nodes that still have a pair, which shrink as pairs are decided), so the cost of the rounds is
//! rounds times pending nodes, parallel.
//!
//! The snapshot is the whole body of the module, so the sweep is whole-body by design.
//!
//! Memory: the shards in flight hold one solver each, with the cones of at most `shard_cost`
//! estimated nodes of pairs (dropped when over `sat_vars`, as in `fraig`), so threads times
//! the largest shard, and one table of variables each (4 bytes a node). The tables come from a
//! pool and go back clear (`Cnf::with_table`), so the pool holds at most one for each thread and
//! a shard clears only the nodes of its cones, never the table. The round holds the
//! counter-examples until its end, at most `cex_cap` per shard, each as the cone inputs
//! (4 bytes) and their values (1 bit). Per node: the value (4), the merge (4), the merged list
//! (8), the last representative (4), the readers (12), the row stamp (4) and a few flags.
//!
//! The result is the same at any thread count: the shards, the order of the results, the
//! order of the drain and the solver runs are functions of the network, the parameters and the
//! seed.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::sync::{Mutex, PoisonError};

use craft_api::diag::Diagnostic;
use craft_bit::hash::HashTable;
use craft_kernel::{Job, compact, sort_by_key, try_map_costed};
use craft_sat::Model;

use crate::fraig::{FraigParams, Man, NONE, rebuild_sweep};
use crate::frozen::FROZEN_TAG;
use crate::net::Kind;
use crate::network::{LocalLit, Network};
use crate::storage::{Faults, Storage};
use crate::strash::{Fold, fold_and, fold_xor};
use crate::sweep::{Cnf, Dense, PairResult, SweepError, SweepStats, Target, plain_gate};

/// The saturation of the cone estimate of a node.
const CONE_CAP: u32 = 1 << 12;

const PENDING: u8 = 0;
const PROVED: u8 = 1;
const OPEN: u8 = 2;
const SKIPPED: u8 = 3;

/// The parameters of the parallel sweep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParParams {
    /// The simulation and the SAT calls, as for [`crate::fraig::fraig_in`]. The budget of a call
    /// is `conflicts`, a tenth of it (at least 1) when a node of the pair is open or built over
    /// an open node, as in the serial sweep.
    pub fraig: FraigParams,
    /// The estimated cone nodes of the pairs of one shard: [`crate::dc2_units::CHUNK_COST`] by
    /// default, the chunk of the unit drivers (the page "Bit optimisation" has the measurement).
    pub shard_cost: u64,
    /// The counter-examples after which a shard stops and leaves its other pairs to the next
    /// round.
    pub cex_cap: usize,
}

impl Default for ParParams {
    fn default() -> Self {
        ParParams {
            fraig: FraigParams::default(),
            shard_cost: crate::dc2_units::CHUNK_COST,
            cex_cap: 64,
        }
    }
}

/// What the parallel sweep did, on top of the counts of the serial one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParStats {
    /// The counts shared with `fraig`.
    pub sweep: SweepStats,
    /// The rounds.
    pub rounds: u32,
    /// The shards of all rounds.
    pub shards: u32,
    /// Pairs left to a later round by a shard that reached `cex_cap`.
    pub deferred: u32,
    /// The nodes settled, the first pass included (a cost counter: it follows the changes).
    pub settles: u64,
    /// The gates the table of keys holds at the end (a cost counter).
    pub keys: u32,
    /// The whole simulations of the network: the pattern words were full.
    pub flushes: u32,
    /// The ready nodes checked against the counter-examples since the last whole simulation.
    pub local_checks: u32,
    /// Nodes that the proofs of a round read as their representative, a merge of an earlier
    /// round (the proofs run on the reduced network, as `Cec4_ManSweepNode` does).
    pub through_merges: u32,
    /// The members of classes that the drain walked to settle the members of a representative
    /// (a cost counter: it follows the sizes of the classes of the representatives that changed).
    pub class_steps: u64,
    /// The nodes that got a variable in the solvers of the shards (a cost counter).
    pub cone_nodes: u64,
    /// The nodes the walks of the counter-examples visited (a cost counter).
    pub cex_walk: u64,
    /// The conflicts and propagations of the solvers of the shards.
    pub conflicts: u64,
    /// See `conflicts`.
    pub propagations: u64,
    /// Calls made with a tenth of the budget, as the serial sweep gives next to an open pair: one
    /// of the two nodes is open, or is built over an open node (of an earlier round, or of the
    /// shard's own earlier calls).
    pub reduced_budget: u32,
}

/// A pair to prove: `node` against `repr`, `repr < node`.
#[derive(Clone, Copy, Debug)]
struct Pair {
    repr: u32,
    node: u32,
    cost: u32,
}

/// A counter-example: the inputs of the two cones and their values (bit `k` of `bits`).
struct Cex {
    inputs: Vec<u32>,
    bits: Vec<u64>,
}

enum Out {
    Proved,
    Cex(Cex),
    Open,
}

#[derive(Default)]
struct ShardOut {
    done: Vec<(Pair, Out)>,
    sat_calls: u32,
    recycled: u32,
    deferred: u32,
    through_merges: u32,
    reduced_budget: u32,
    /// The nodes that got a variable (the cones the solver of the shard loaded, made again
    /// after a reset).
    cone_nodes: u64,
    /// The nodes the walks of the counter-examples visited.
    cex_walk: u64,
    conflicts: u64,
    propagations: u64,
    error: Option<SweepError>,
}

impl ShardOut {
    /// What the solver of the shard did.
    fn note_solver(&mut self, cnf: &Cnf) {
        let sat = cnf.sat_stats();
        self.cone_nodes = cnf.made();
        self.conflicts = sat.conflicts;
        self.propagations = sat.propagations;
    }
}

/// The inputs of the cones of `a` and `b` with their values in `model`.
fn cex_of(
    gate: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
    cnf: &mut Cnf,
    a: u32,
    b: u32,
    model: &Model,
) -> (Cex, u64) {
    let (inputs, walked) = cnf.cone_inputs(gate, [a, b]);
    let mut bits = vec![0u64; inputs.len().div_ceil(64)];
    for (k, &n) in inputs.iter().enumerate() {
        if cnf.known(n).is_some_and(|v| model.value(v)) {
            bits[k / 64] |= 1 << (k % 64);
        }
    }
    (Cex { inputs, bits }, walked)
}

/// The gates of the network as the proofs of a round see it, the reduced network of the merges
/// of the earlier rounds (`Cec4_ManSweepNode` proves on the new network, where a proved node is
/// already its representative): a node merged into `t` is read as `t`, with the relative phase
/// of the two, as an AND with the constant 1.
fn reduced_gate(x: &Dense, to: &[u32], phase: &[bool], n: u32) -> Option<(Kind, [LocalLit; 2])> {
    let t = to[n as usize];
    if t == NONE {
        return plain_gate(x, n);
    }
    let c = phase[n as usize] ^ phase[t as usize];
    Some((Kind::And, [LocalLit::new(t, c), LocalLit::TRUE]))
}

/// What every shard of a round reads: the network, the merges of the earlier rounds, the phases,
/// the parameters, the job and the faults of the tests.
struct ShardCtx<'a> {
    x: &'a Dense,
    to: &'a [u32],
    phase: &'a [bool],
    p: &'a ParParams,
    job: &'a Job,
    faults: Faults,
    /// The value of each node in the new network, and for each node of it whether it is open or
    /// built over an open node, as the earlier rounds left them (`failed` is empty when no pair
    /// is open). A flag is of the gate, so a node with the key of an open node has it.
    val: &'a [LocalLit],
    failed: &'a [bool],
    /// The tables of variables of the finished shards (see `Cnf::with_table`): a shard takes one
    /// and gives it back clear, so the table of the network, 4 bytes a node, is made once for
    /// each thread and not once for each shard.
    tables: &'a Mutex<Vec<Vec<u32>>>,
}

/// Whether `n` is open or built over an open node: `global` is what the earlier rounds know (by
/// the gate of the new network that `val` gives a node), `opened` the open nodes of the shard's
/// own calls, as gates of the new network too. `memo` holds the answers until `opened` changes.
fn failed_here(
    view: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
    (val, global): (&[LocalLit], &[bool]),
    opened: &BTreeSet<u32>,
    n: u32,
    memo: &mut BTreeMap<u32, bool>,
) -> bool {
    let known = |m: u32| {
        let gate = val[m as usize].node();
        global.get(gate as usize).copied().unwrap_or(false) || opened.contains(&gate)
    };
    let mut stack = vec![n];
    while let Some(&t) = stack.last() {
        if memo.contains_key(&t) {
            stack.pop();
            continue;
        }
        if known(t) {
            memo.insert(t, true);
            stack.pop();
            continue;
        }
        let Some((_, f)) = view(t) else {
            memo.insert(t, false);
            stack.pop();
            continue;
        };
        let (mut any, mut pending) = (false, false);
        for l in f {
            if let Some(&v) = memo.get(&l.node()) {
                any |= v;
            } else {
                stack.push(l.node());
                pending = true;
            }
        }
        if any || !pending {
            memo.insert(t, any);
            stack.pop();
        }
    }
    memo.get(&n).copied().unwrap_or(false)
}

fn run_shard(c: &ShardCtx<'_>, pairs: &[Pair], unbudgeted: bool) -> ShardOut {
    let ShardCtx {
        x,
        to,
        phase,
        p,
        job,
        faults,
        val,
        failed,
        tables,
    } = *c;
    let mut out = ShardOut::default();
    let mut opened: BTreeSet<u32> = BTreeSet::new();
    let mut memo: BTreeMap<u32, bool> = BTreeMap::new();
    let table = tables
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .pop()
        .unwrap_or_default();
    let mut cnf = Cnf::with_table(faults.sweep_encoder_shortens_clause, table);
    let mut calls_since = 0u32;
    let mut cexes = 0usize;
    let through = std::cell::Cell::new(0u32);
    let view = |n: u32| {
        if faults.par_sweep_plain_view {
            plain_gate(x, n)
        } else {
            reduced_gate(x, to, phase, n)
        }
    };
    let gate = |n: u32| {
        let g = view(n);
        if to[n as usize] != NONE && g != plain_gate(x, n) {
            through.set(through.get() + 1);
        }
        g
    };
    for (k, &pr) in pairs.iter().enumerate() {
        if cexes >= p.cex_cap {
            out.deferred = u32::try_from(pairs.len() - k).unwrap_or(u32::MAX);
            break;
        }
        calls_since += 1;
        if calls_since > p.fraig.recycle_calls
            && p.fraig.sat_vars > 0
            && cnf.num_used() > p.fraig.sat_vars
        {
            cnf.reset();
            calls_since = 0;
            out.recycled += 1;
        }
        let fcompl = phase[pr.node as usize] ^ phase[pr.repr as usize];
        if faults.sweep_unproved {
            out.done.push((pr, Out::Proved));
            continue;
        }
        out.sat_calls += 1;
        let near_open = !faults.par_sweep_full_budget_near_open
            && (!failed.is_empty() || !opened.is_empty())
            && (failed_here(&view, (val, failed), &opened, pr.repr, &mut memo)
                || failed_here(&view, (val, failed), &opened, pr.node, &mut memo));
        let conflicts = if unbudgeted {
            Some(0)
        } else if near_open {
            out.reduced_budget += 1;
            p.fraig.conflicts.map(|c| (c / 10).max(1))
        } else {
            p.fraig.conflicts
        };
        match cnf.pair(&gate, pr.repr, pr.node, fcompl, conflicts, job) {
            Err(e) => {
                out.error = Some(e);
                break;
            }
            Ok(PairResult::Proved) => {
                if let (Some(a), Some(b)) = (cnf.known(pr.repr), cnf.known(pr.node)) {
                    cnf.equate(a, b, fcompl);
                }
                out.done.push((pr, Out::Proved));
            }
            Ok(PairResult::Open) => {
                opened.insert(val[pr.node as usize].node());
                memo.clear();
                out.done.push((pr, Out::Open));
            }
            Ok(PairResult::Cex(model)) => {
                cexes += 1;
                let (c, walked) = cex_of(&view, &mut cnf, pr.repr, pr.node, &model);
                out.cex_walk += walked;
                out.done.push((pr, Out::Cex(c)));
            }
        }
    }
    out.through_merges = through.get();
    out.note_solver(&cnf);
    tables
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(cnf.into_table());
    out
}

/// The shards: ranges of `pairs`, each ending before the pair that would take it over `limit`.
fn cut(pairs: &[Pair], limit: u64) -> Vec<std::ops::Range<usize>> {
    let mut shards = Vec::new();
    let (mut start, mut cost) = (0usize, 0u64);
    for (k, pr) in pairs.iter().enumerate() {
        if k > start && cost + u64::from(pr.cost) > limit {
            shards.push(start..k);
            start = k;
            cost = 0;
        }
        cost += u64::from(pr.cost);
    }
    if start < pairs.len() {
        shards.push(start..pairs.len());
    }
    shards
}

/// What a ready node does after the counter-examples: it is called against a representative, it
/// waits for a later round, or it is done (merged by the hash, in another region, or no
/// representative).
enum Local {
    Call(u32),
    Wait,
    Done,
}

/// The gates of the new network as keys only: a gate is its key (`fold_and`, `fold_xor`, the
/// folds and keys the hashed network uses), so two nodes with the same operand values have the
/// same literal, the merge of the hash of the serial sweep. A gate of a frozen region is
/// never found, as in the network. The result itself is made by [`reduced_into`] at the end, in
/// node order, so its numbering is that of the serial sweep.
struct Scratch {
    table: HashTable,
    next: u32,
}

impl Scratch {
    /// The literal of `kind` over `a` and `b` in `tag`: a fold, the gate of the key, or a new
    /// gate.
    fn make(&mut self, kind: Kind, a: LocalLit, b: LocalLit, tag: u32) -> LocalLit {
        let frozen = tag & FROZEN_TAG != 0;
        let tag = if frozen { 0 } else { tag };
        let fold = match kind {
            Kind::And => fold_and(a, b, tag),
            Kind::Xor => fold_xor(a, b, tag),
        };
        let Fold::Gate { key, flip } = fold else {
            return fold.with_node(LocalLit::FALSE);
        };
        if !frozen && let Some(id) = self.table.get(&key.raw()) {
            return LocalLit::new(id, flip);
        }
        self.next += 1;
        if !frozen {
            self.table.insert(key.raw(), self.next);
        }
        LocalLit::new(self.next, flip)
    }
}

/// The sweep in the order of the network. The identity of the gates of the new network is kept
/// in a table of their keys (`Scratch`: the folds and keys of `strash`, the ones the hashed
/// network of the sweeps uses), and three facts about each node are kept up to date from the
/// nodes that changed:
///
/// - `val`: its literal in the new network. Two nodes whose operands are the same literals are
///   the same gate, the merge that the hashing of `Cec4_ManPerformSweeping` makes without a call
///   (`cecSatG2.c`, `Gia_ManHashAnd` and the test of `Abc_Lit2Var` of the two values);
/// - `blk`: a pending node (a representative and no verdict) is in its reduced cone, itself
///   included. A pair is called only when no pending node is in the cone of either of its
///   nodes, so a call sees what the serial sweep sees: every node below it decided;
/// - `failed_new`, by gate of the new network: it is open or built over an open node (`vFails`
///   is by node of the new network too), which gives a call the tenth of the budget
///   (`Cec4_ManSolveTwo`, `cecSatG2.c`, and the loop of `Cec4_ManPerformSweeping` that marks a
///   gate over a failed fanin). `failed` is the flag a node had when it was last settled.
struct Round<'a> {
    x: &'a Dense,
    phase: &'a [bool],
    nw: Scratch,
    m: Man<'a>,
    state: Vec<u8>,
    to: Vec<u32>,
    /// The nodes merged into a node: the first (`merged_head`) and the next one (`merged_next`).
    /// A merged node takes the value and the flags of its representative, so it is settled
    /// again when they change.
    merged_head: Vec<u32>,
    merged_next: Vec<u32>,
    val: Vec<LocalLit>,
    blk: Vec<bool>,
    failed: Vec<bool>,
    failed_new: Vec<bool>,
    /// The representative a node was last settled against: a node whose representative changed
    /// at a split is settled again.
    seen: Vec<u32>,
    /// The readers of each node: `out[out_off[n]..out_off[n + 1]]`.
    out_off: Vec<u32>,
    out: Vec<u32>,
    /// The nodes to settle, lowest first, each once (`queued`).
    heap: BinaryHeap<Reverse<u32>>,
    queued: Vec<bool>,
    /// The classes were split by a whole simulation since the nodes were last settled.
    reclassed: bool,
    /// The clear tables of variables of the shards (`ShardCtx::tables`): at most one for each
    /// thread, 4 bytes a node each.
    tables: Mutex<Vec<Vec<u32>>>,
    /// The faults of the tests.
    /// The phases of the step (none when the job has no step).
    live: craft_api::live::Live,
    faults: Faults,
    stats: ParStats,
}

impl Round<'_> {
    fn pending(&self, i: u32) -> bool {
        self.state[i as usize] == PENDING && self.m.repr[i as usize] != NONE
    }

    fn push(&mut self, i: u32) {
        if !self.queued[i as usize] {
            self.queued[i as usize] = true;
            self.heap.push(Reverse(i));
        }
    }

    /// Whether the gate `v` of the new network is open or built over an open node.
    fn failed_of(&self, v: LocalLit) -> bool {
        self.failed_new.get(v.node() as usize).copied() == Some(true)
    }

    fn mark_failed(&mut self, v: LocalLit) {
        let at = v.node() as usize;
        if self.failed_new.len() <= at {
            self.failed_new.resize(at + 1, false);
        }
        self.failed_new[at] = true;
    }

    /// `m` is merged into `r`: it reads the value and the flags of `r` from now on.
    fn merge(&mut self, m: u32, r: u32) {
        self.state[m as usize] = PROVED;
        self.to[m as usize] = r;
        self.merged_next[m as usize] = self.merged_head[r as usize];
        self.merged_head[r as usize] = m;
    }

    /// The value, `blk` and the failed flag of `i` from its operands as they are now; a merged
    /// node takes those of its representative.
    fn eval(&mut self, i: u32) -> (LocalLit, bool, bool) {
        let t = self.to[i as usize];
        if t != NONE {
            let rel = self.phase[i as usize] ^ self.phase[t as usize];
            let v = self.val[t as usize].not_if(rel);
            return (v, self.blk[t as usize], self.failed_of(v));
        }
        let Some(g) = self.x.gate(i) else {
            return (self.val[i as usize], false, false);
        };
        let op = |s: &Self, l: LocalLit| s.val[l.node() as usize].not_if(l.is_compl());
        let (a, b) = (op(self, g.fanins[0]), op(self, g.fanins[1]));
        // a frozen gate is never merged and holds one value, its own node: made new each time, it
        // would give every gate above it a new key
        let v = if g.tag & FROZEN_TAG != 0 && !self.faults.par_sweep_frozen_fresh {
            LocalLit::new(i, false)
        } else {
            self.nw.make(g.kind, a, b, g.tag)
        };
        let over_failed = self.failed_of(a) || self.failed_of(b);
        if over_failed && v.node() != 0 && v.node() != a.node() && v.node() != b.node() {
            self.mark_failed(v);
        }
        let (f0, f1) = (g.fanins[0].node() as usize, g.fanins[1].node() as usize);
        let blk = self.pending(i) || self.blk[f0] || self.blk[f1];
        (v, blk, self.failed_of(v))
    }

    /// The pair of `i` against its representative: another region is skipped, and a node with
    /// the value of its representative is merged without a call. The region of the pair is
    /// decided here, in the first pass, and not after the proofs of the nodes below as in the
    /// serial sweep. Whether the state changed.
    fn structural(&mut self, i: u32) -> bool {
        if !self.pending(i) {
            return false;
        }
        let r = self.m.repr[i as usize];
        self.seen[i as usize] = r;
        let tag = |n: u32| self.x.gate(n).map_or(0, |g| g.tag);
        if r != 0 && tag(r) != tag(i) {
            self.state[i as usize] = SKIPPED;
            self.m.stats.tag_skipped += 1;
            true
        } else if !self.faults.par_sweep_no_structural
            && self.val[i as usize].node() == self.val[r as usize].node()
        {
            self.merge(i, r);
            self.m.stats.structural += 1;
            true
        } else {
            false
        }
    }

    /// Settles `i`: its value and flags from its operands, then its pair. Whether the value or
    /// a flag changed, so that its readers are settled.
    fn settle(&mut self, i: u32) -> bool {
        self.stats.settles += 1;
        let at = i as usize;
        let old = (self.val[at], self.blk[at], self.failed[at]);
        let mut now = self.eval(i);
        self.val[at] = now.0;
        if self.structural(i) {
            now = self.eval(i);
        }
        (self.val[at], self.blk[at], self.failed[at]) = now;
        now != old
    }

    /// Settles the nodes that changed, lowest first, and the nodes they change: the readers of a
    /// node, the nodes merged into it, and the pending members of the class of a representative
    /// whose value (final) or flags changed.
    ///
    /// Work bound: a node with a pending node in its cone (`blk`) changes its value at every
    /// merge below it, and its readers are not settled for that: they are settled when its flags
    /// change, that is when its cone is decided (`blk` goes from true to false once, `failed`
    /// from false to true once), and when its value changes after that, which only a merge below
    /// a decided cone can do. So the total over all rounds is the nodes settled once for each of
    /// their operands whose flags changed or whose value changed with nothing pending below
    /// (at most the readers of the changed nodes), the nodes merged into a changed node and the
    /// class members of the changed representatives. It follows the decided cones, not the
    /// number of merges that a pending cone saw.
    fn drain(&mut self) {
        while let Some(Reverse(i)) = self.heap.pop() {
            self.queued[i as usize] = false;
            let at = i as usize;
            let (old, old_blk, old_failed) = (self.val[at], self.blk[at], self.failed[at]);
            if !self.settle(i) {
                continue;
            }
            // A node with a pending node in its cone (`blk`) will change again when that node is
            // decided: its readers are settled when its flags change, which is when its cone is
            // decided, and not at each change of its value on the way. Every node is then settled
            // about once for each flag that changes, and not once for each merge below it.
            let (blk, final_val) = (self.blk[at], self.val[at] != old && !self.blk[at]);
            let flags = blk != old_blk || self.failed[at] != old_failed;
            if flags || final_val {
                for k in self.out_off[at]..self.out_off[at + 1] {
                    self.push(self.out[k as usize]);
                }
                if !self.faults.par_sweep_no_merged_push {
                    let mut m = self.merged_head[at];
                    while m != NONE {
                        self.push(m);
                        m = self.merged_next[m as usize];
                    }
                }
            }
            // only the head of a class (no representative) is the representative of its members; a
            // member would walk the rest of its class and find none, which is the square of the
            // class size over all its members
            if (final_val || (old_blk && !blk))
                && self.m.repr[at] == NONE
                && !self.faults.par_sweep_no_class_push
            {
                let mut m = self.m.next[at];
                while m != NONE {
                    self.stats.class_steps += 1;
                    if self.pending(m) && self.m.repr[m as usize] == i {
                        self.push(m);
                    }
                    m = self.m.next[m as usize];
                }
            }
        }
    }

    /// The pending nodes whose pair is ready: no pending node in the cone of either node.
    /// A parallel filter over the pending nodes.
    fn ready(&self, pending: &[u32]) -> Vec<u32> {
        let (rep, blk, x) = (&self.m.repr, &self.blk, self.x);
        let all = self.faults.par_sweep_all_pairs_ready;
        let never = self.faults.par_sweep_never_ready;
        compact(pending.len(), |k| {
            let i = pending[k];
            !never
                && (all
                    || x.gate(i).is_some_and(|g| {
                        !blk[g.fanins[0].node() as usize]
                            && !blk[g.fanins[1].node() as usize]
                            && !blk[rep[i as usize] as usize]
                    }))
        })
        .into_iter()
        .map(|k| pending[k as usize])
        .collect()
    }

    /// The pair of the ready node `i` after the patterns that the counter-examples added
    /// (`Cec4_ManFindRepr`: the rows of the cones of the node and its representative are made
    /// again, and a node takes the first member of its class that has its values, or none: the
    /// node is then done, as the serial sweep and ABC leave it).
    fn local(&mut self, i: u32) -> Local {
        self.stats.local_checks += 1;
        let state = &self.state;
        let Some(r) = self
            .m
            .local_repr(i, &|m| matches!(state[m as usize], PROVED | OPEN))
        else {
            self.state[i as usize] = SKIPPED;
            self.push(i);
            return Local::Done;
        };
        let tag = |n: u32| self.x.gate(n).map_or(0, |g| g.tag);
        if r != 0 && tag(r) != tag(i) {
            self.state[i as usize] = SKIPPED;
            self.m.stats.tag_skipped += 1;
            self.push(i);
            Local::Done
        } else if !self.faults.par_sweep_no_structural
            && self.val[i as usize].node() == self.val[r as usize].node()
        {
            self.merge(i, r);
            self.m.stats.structural += 1;
            self.push(i);
            Local::Done
        } else if self.blk[r as usize] {
            Local::Wait
        } else {
            Local::Call(r)
        }
    }

    /// The pairs of the ready nodes. A node whose new representative is not ready waits for a
    /// later round. Serial: one check for each ready node, a cone each. Whether a node was done.
    fn pairs_of(&mut self, ready: &[u32], cone_cost: &[u32]) -> (Vec<Pair>, bool) {
        let stale = self.m.epoch != self.m.flushed && !self.faults.par_sweep_no_local_check;
        let mut pairs = Vec::with_capacity(ready.len());
        let mut done = false;
        for &i in ready {
            let r = if stale {
                match self.local(i) {
                    Local::Call(r) => r,
                    Local::Wait => continue,
                    Local::Done => {
                        done = true;
                        continue;
                    }
                }
            } else {
                self.m.repr[i as usize]
            };
            pairs.push(Pair {
                repr: r,
                node: i,
                cost: cone_cost[i as usize] + cone_cost[r as usize],
            });
        }
        (pairs, done)
    }

    /// A whole simulation changed the representative of some nodes: settles them against the new
    /// one.
    fn settle_moved(&mut self, pending: &[u32]) {
        self.reclassed = false;
        if self.faults.par_sweep_no_moved_push {
            return;
        }
        let (rep, seen) = (&self.m.repr, &self.seen);
        let moved = compact(pending.len(), |k| {
            rep[pending[k] as usize] != seen[pending[k] as usize]
        });
        for k in moved {
            self.push(pending[k as usize]);
        }
    }

    /// One round: the shards of the ready pairs in parallel, then their results.
    fn run_round(
        &mut self,
        pairs: &mut [Pair],
        p: &ParParams,
        job: &Job,
    ) -> Result<(), SweepError> {
        let faults = self.faults;
        sort_by_key(pairs, |pr| (pr.repr, pr.node));
        let pairs = &*pairs;
        let shards = cut(pairs, p.shard_cost);
        self.stats.rounds += 1;
        self.stats.shards += u32::try_from(shards.len()).unwrap_or(u32::MAX);
        let shard_phase = self.live.phase("sweep_shards");
        let outs: Vec<ShardOut> = {
            let ctx = ShardCtx {
                x: self.x,
                to: &self.to,
                phase: self.phase,
                p,
                job,
                faults,
                val: &self.val,
                failed: if self.m.stats.open > 0 && !faults.par_sweep_failed_in_shard_only {
                    &self.failed_new
                } else {
                    &[]
                },
                tables: &self.tables,
            };
            try_map_costed(
                &shards,
                |s| pairs[s.clone()].iter().map(|pr| u64::from(pr.cost)).sum(),
                |k, s| -> Result<ShardOut, Diagnostic> {
                    let unbudgeted = faults.par_sweep_first_shard_unbudgeted && k == 0;
                    Ok(run_shard(&ctx, &pairs[s.clone()], unbudgeted))
                },
            )
            .map_err(SweepError::Job)?
        };
        drop(shard_phase);
        // the work of the round as the totals of phases that end at once, so that a run that is
        // stopped keeps them
        let sum = |f: fn(&ShardOut) -> u64| outs.iter().map(f).sum::<u64>();
        for (name, v) in [
            ("sweep_round_calls", sum(|o| u64::from(o.sat_calls))),
            ("sweep_round_cone_nodes", sum(|o| o.cone_nodes)),
            ("sweep_round_cex_walk", sum(|o| o.cex_walk)),
            ("sweep_round_conflicts", sum(|o| o.conflicts)),
            ("sweep_round_shards", shards.len() as u64),
        ] {
            drop(self.live.phase_total(name, v));
        }
        let _apply = self.live.phase("sweep_apply");
        self.apply(outs)
    }

    /// The patterns that the counter-examples added fill their words: every row is made again and
    /// every class they separate is split (`Cec4_ManSimulate`, which `Cec4_ManSweepNode` calls
    /// when `iPatsPi` reaches `64 * nSimWords - 2`). Between two such points a node takes the
    /// patterns into account when its pair is next ready (`recheck`).
    fn flush(&mut self) {
        let _flush = self.live.phase("sweep_flush");
        self.stats.flushes += 1;
        // the pool is made again by the next round, so the tables are not held over the simulation
        self.tables
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
        self.m.simulate();
        self.m.pats = 0;
        self.reclassed = true;
    }

    /// The results of a round, in shard order and pair order: a proof is a merge, a
    /// counter-example a pattern bit, an open pair a count.
    fn apply(&mut self, outs: Vec<ShardOut>) -> Result<(), SweepError> {
        let mut cexed: Vec<u32> = Vec::new();
        for o in outs {
            if let Some(e) = o.error {
                return Err(e);
            }
            self.m.stats.sat_calls += o.sat_calls;
            self.m.stats.recycled += o.recycled;
            self.stats.deferred += o.deferred;
            self.stats.through_merges += o.through_merges;
            self.stats.reduced_budget += o.reduced_budget;
            self.stats.cone_nodes += o.cone_nodes;
            self.stats.cex_walk += o.cex_walk;
            self.stats.conflicts += o.conflicts;
            self.stats.propagations += o.propagations;
            for (pr, out) in o.done {
                let i = pr.node as usize;
                match out {
                    Out::Proved => {
                        self.merge(pr.node, pr.repr);
                        self.m.stats.proved += 1;
                        self.push(pr.node);
                    }
                    Out::Open => {
                        self.state[i] = OPEN;
                        self.m.stats.open += 1;
                        self.mark_failed(self.val[i]);
                        self.push(pr.node);
                    }
                    Out::Cex(c) => {
                        self.m.stats.disproved += 1;
                        self.apply_cex(&c);
                        cexed.push(pr.node);
                    }
                }
            }
        }
        self.finish_disproved(&cexed);
        Ok(())
    }

    /// The nodes that a counter-example disproved in this round. A node is called once, as in
    /// `Cec4_ManPerformSweeping`: it is done, unless an earlier member of its class has its values
    /// on all the patterns (`Cec4_ManFindRepr`), which a sweep in node order would have called
    /// instead of the representative: then it keeps its pair and is called against that member
    /// when it is ready. (Its call against the representative was made before the
    /// counter-example of the member was known, as the pairs of a round are called together.)
    fn finish_disproved(&mut self, cexed: &[u32]) {
        for &i in cexed {
            if self.faults.par_sweep_retry_disproved || self.state[i as usize] != PENDING {
                continue;
            }
            if self.m.repr[i as usize] == NONE {
                continue;
            }
            let state = &self.state;
            let alone = self.faults.par_sweep_no_local_check
                || self
                    .m
                    .local_repr(i, &|m| matches!(state[m as usize], PROVED | OPEN))
                    .is_none();
            if alone {
                self.state[i as usize] = SKIPPED;
                self.push(i);
            }
        }
    }

    fn apply_cex(&mut self, c: &Cex) {
        self.m.pats += 1;
        let bit = self.m.pats;
        for (k, &n) in c.inputs.iter().enumerate() {
            let v = c.bits[k / 64] >> (k % 64) & 1 == 1;
            if self.m.input_bit(n, bit) != v {
                self.m.flip_input_bit(n, bit);
            }
        }
        self.m.epoch += 1;
        self.m.stats.patterns += 1;
        if self.m.pats == 64 * self.m.sim.words() - 2 || self.faults.par_sweep_flush_every_cex {
            self.flush();
        }
    }
}

/// The reduced network, built in node order in `nw`: a node merged into `to[i]` takes its value
/// (with the relative phase of the two), the others are made again in the hashed network. The
/// literal of every node of `x` in `nw`.
fn reduced_into<T: Target>(x: &Dense, to: &[u32], phase: &[bool], nw: &mut T) -> Vec<LocalLit> {
    let (n, n_in) = (x.num_nodes(), x.num_inputs());
    let mut val: Vec<LocalLit> = vec![LocalLit::FALSE; n as usize];
    for i in 0..n_in {
        val[i as usize + 1] = nw.input(i);
    }
    for i in n_in + 1..n {
        let t = to[i as usize];
        if t != NONE {
            val[i as usize] = val[t as usize].not_if(phase[i as usize] ^ phase[t as usize]);
            continue;
        }
        let Some(g) = x.gate(i) else { continue };
        let a = val[g.fanins[0].node() as usize].not_if(g.fanins[0].is_compl());
        let b = val[g.fanins[1].node() as usize].not_if(g.fanins[1].is_compl());
        val[i as usize] = nw.make(g.kind, a, b, g.tag, i);
    }
    val
}

/// SAT sweeping in parallel, rounds of shards (see the module), on any [`Storage`], in place:
/// the proofs are made on a copy of the gates in plain arrays (`sweep::Snapshot`), the merges
/// are applied at the end in node order by making the gates in the body above the old ones, and
/// the ids are those of a walk from the outputs.
/// The result is the same at any thread count. The shards read the copy, so each solver loads
/// cones of at most `shard_cost` estimated nodes.
///
/// # Errors
/// `KRN0002` or `KRN0003` of the job (the one of the lowest shard), or a network the
/// simulation cannot hold.
pub fn par_fraig_in<S: Storage>(
    s: &mut S,
    p: &ParParams,
    job: &Job,
) -> Result<ParStats, SweepError> {
    rebuild_sweep(s, |snap, tgt, faults| {
        let (to, phase, stats) = par_classes(snap, p, job, faults)?;
        Ok((reduced_into(snap, &to, &phase, tgt), stats))
    })
}

/// The readers of every node of `x`: offsets and items.
fn readers_of(x: &Dense) -> (Vec<u32>, Vec<u32>) {
    let n = x.num_nodes();
    let mut off = vec![0u32; n as usize + 1];
    for i in 0..n {
        if let Some(g) = x.gate(i) {
            for l in g.fanins {
                off[l.node() as usize + 1] += 1;
            }
        }
    }
    for k in 0..n as usize {
        off[k + 1] += off[k];
    }
    let mut cur = off.clone();
    let mut items = vec![0u32; off[n as usize] as usize];
    for i in 0..n {
        if let Some(g) = x.gate(i) {
            for l in g.fanins {
                let c = &mut cur[l.node() as usize];
                items[*c as usize] = i;
                *c += 1;
            }
        }
    }
    (off, items)
}

/// The estimated size of the cone of every node, saturated (`1 + cost(fanin0) + cost(fanin1)`).
fn cone_costs(x: &Dense) -> Vec<u32> {
    let mut cone_cost = vec![1u32; x.num_nodes() as usize];
    for i in x.num_inputs() + 1..x.num_nodes() {
        if let Some(g) = x.gate(i) {
            let c: u32 = g.fanins.iter().map(|l| cone_cost[l.node() as usize]).sum();
            cone_cost[i as usize] = c.saturating_add(1).min(CONE_CAP);
        }
    }
    cone_cost
}

/// The value of every node before the first pass: the constant false and each input itself.
fn input_values(n: u32, n_in: u32) -> Vec<LocalLit> {
    let mut val = vec![LocalLit::FALSE; n as usize];
    for i in 0..n_in {
        val[i as usize + 1] = LocalLit::new(i + 1, false);
    }
    val
}

impl<'a> Round<'a> {
    /// The state of the rounds over `x`, with every node pending and the reader lists of `x`.
    fn new(x: &'a Dense, phase: &'a [bool], m: Man<'a>, job: &Job, faults: Faults) -> Self {
        let n = x.num_nodes();
        let n_in = x.num_inputs();
        let (out_off, out) = readers_of(x);
        Round {
            x,
            phase,
            nw: Scratch {
                table: HashTable::new(),
                next: n,
            },
            m,
            state: vec![PENDING; n as usize],
            to: vec![NONE; n as usize],
            merged_head: vec![NONE; n as usize],
            merged_next: vec![NONE; n as usize],
            val: input_values(n, n_in),
            blk: vec![false; n as usize],
            failed: vec![false; n as usize],
            failed_new: Vec::new(),
            seen: vec![NONE; n as usize],
            out_off,
            out,
            heap: BinaryHeap::new(),
            queued: vec![false; n as usize],
            reclassed: false,
            tables: Mutex::new(Vec::new()),
            live: job.live(),
            faults,
            stats: ParStats::default(),
        }
    }
}

/// The classes, the shards and the proofs of [`par_fraig_in`], made in `nw`: the literal of every
/// node of `x` in `nw`, and the counts.
///
/// The first pass over the nodes in order gives every node its value in the table of gate keys
/// (serial, once, O(nodes), small against the SAT work), and every node with the value of its
/// representative is merged there. The rounds then call the pairs that are ready (no pending
/// node in either cone) and settle only what their results changed (`Round::drain`), so no pass
/// over the network is made for a round: each round filters the nodes that still have a pair
/// (parallel), checks the ready pairs against the counter-examples (the cones made again), and
/// simulates the whole network (parallel by level in `craft-sim`) only when the pattern words are
/// full. The rounds are the longest chain of pairs that need a call, each below the next.
fn par_classes(
    x: &Dense,
    p: &ParParams,
    job: &Job,
    faults: Faults,
) -> Result<(Vec<u32>, Vec<bool>, ParStats), SweepError> {
    let fp = FraigParams {
        words: p.fraig.words.max(1),
        ..p.fraig
    };
    let p = ParParams {
        fraig: fp,
        shard_cost: p.shard_cost.max(1),
        cex_cap: p.cex_cap.max(1),
    };
    let (n, n_in) = (x.num_nodes(), x.num_inputs());
    let live = job.live();
    let sim = live.phase("sweep_simulation");
    let mut m = Man::new(x, fp)?;
    m.frozen_in_classes = faults.frozen_in_classes;
    m.simulation_stage(job)?;
    drop(sim);
    let phase: Vec<bool> = (0..n).map(|i| m.phase(i)).collect();
    let count = |f: &dyn Fn(u32) -> bool| {
        u32::try_from((0..n).filter(|&i| f(i)).count()).unwrap_or(u32::MAX)
    };
    m.stats.candidates = count(&|i| m.repr[i as usize] != NONE);
    m.stats.classes = count(&|i| m.repr[i as usize] == NONE && m.next[i as usize] != NONE);
    let cone_cost = cone_costs(x);
    let mut r = Round::new(x, &phase, m, job, faults);
    let first = live.phase("sweep_first_pass");
    for i in n_in + 1..n {
        if i.trailing_zeros() >= 14 {
            job.check()?;
        }
        if x.gate(i).is_some() {
            r.settle(i);
        }
    }
    drop(first);
    let mut pending: Vec<u32> = {
        let (st, rep) = (&r.state, &r.m.repr);
        compact(n as usize, |i| {
            i > n_in as usize && st[i] == PENDING && rep[i] != NONE
        })
    };
    loop {
        job.check()?;
        // the nodes that still have a pair, and of them the pairs that are ready
        pending = {
            let (st, rep, ids) = (&r.state, &r.m.repr, &pending);
            compact(ids.len(), |k| {
                let i = ids[k] as usize;
                st[i] == PENDING && rep[i] != NONE
            })
            .into_iter()
            .map(|k| pending[k as usize])
            .collect()
        };
        if pending.is_empty() {
            break;
        }
        let pairing = live.phase("sweep_pairs");
        let ready = r.ready(&pending);
        let (mut pairs, changed) = r.pairs_of(&ready, &cone_cost);
        drop(pairing);
        if pairs.is_empty() {
            // the lowest pending node has nothing pending below it, so a round with no ready
            // pair has changed a representative; none is a fault of the sweep
            if !changed {
                return Err(SweepError::Stalled(format!(
                    "the sweep has {} pending pairs and none is ready",
                    pending.len()
                )));
            }
            let _drain = live.phase("sweep_drain");
            r.drain();
            continue;
        }
        r.run_round(&mut pairs, &p, job)?;
        let _settle = live.phase("sweep_settle");
        if r.reclassed {
            r.settle_moved(&pending);
        }
        r.drain();
    }
    r.stats.sweep = r.m.stats;
    r.stats.keys = r.nw.next - n;
    let Round { to, stats, .. } = r;
    Ok((to, phase, stats))
}
