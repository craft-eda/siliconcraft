//! The parallel SAT sweeper (BO6): [`mod@crate::fraig`] in rounds of cost-balanced shards.
//!
//! The classes come from the simulation stage of `fraig` (one code: `Man`). Then, in rounds:
//!
//! 1. every node that has a representative and no verdict is a pair (representative, node);
//! 2. the pairs are put in key order (representative, node) and cut into shards by their
//!    estimated cost (the size of the cones, saturated): a shard ends when the next pair would
//!    take it over `shard_cost`. The cut depends on the costs, the keys and `shard_cost` only,
//!    never on the thread count;
//! 3. every shard has its own solver (`Cnf`, `sc_sat::gates`), loads only the cones of its pairs
//!    and adds each pair it proves as clauses, so later pairs of the shard use it. The cones are
//!    read on the reduced network: a node that an earlier round merged is read as its
//!    representative (`reduced_gate`), as `Cec4_ManSweepNode` proves on its new network. A shard
//!    stops after `cex_cap` counter-examples (the rest of its pairs wait for the next round);
//! 4. the results are applied serially in shard order, then pair order: a proof becomes a merge,
//!    a counter-example becomes a pattern bit, an open pair is counted and never retried. When
//!    the pattern words are full, and at the round end, the whole network is simulated again
//!    (`Cec4_ManSimulate`, `Man::simulate`) and every class the patterns separate is split, the
//!    classes that no pair of the round called included.
//!
//! Merges of other shards reach a shard only in the next round, so a shard can prove again
//! what another shard proved in the same round (`reproved`). The reduced network that the
//! result is built in is made at the end in node order, as `fraig` does.
//!
//! A shard does not simulate its own counter-examples before its next call as the serial sweep
//! does (its pair is still a pair of the round), so the calls that a counter-example of the
//! same round would have avoided are made; the numbers are on the design page.
//!
//! The budget of a call is `conflicts`, a tenth of it (at least 1) when a node of the pair is
//! open or built over an open node, as in the serial sweep (`Cec4_ManSolveTwo`'s `fails`). A
//! shard knows the open nodes of the earlier rounds (`failed_nodes`, made when a pair is
//! open) and its own earlier calls (`failed_here`); the open pairs of other shards of the same
//! round reach it in the next round. The order of the calls differs from the serial node order
//! (key order, shards), so the calls that get the tenth can differ.
//!
//! Parallel and serial parts. Parallel: the candidate scan (`compact`), the sort of the pairs,
//! the shards (`try_map_costed`, costliest first). Serial, each small against the shard work:
//! the cost estimate (one pass over the nodes), the application of the results (proportional
//! to the pairs of the round, each of which cost a SAT call), the split of the classes after the
//! simulation of the whole network (parallel by level in `sc-sim`), the pass that marks the
//! open nodes (`failed_nodes`, a byte per node, inherently ordered by the levels, only when a pair
//! is open), the final build (a hashed build is ordered), and the simulation stage of `fraig`
//! (guided patterns come from one generator in order).
//!
//! The snapshot is the whole body of the module, so the sweep is whole-body by design.
//!
//! Memory: the shards in flight hold one solver each, with the cones of at most `shard_cost`
//! estimated nodes of pairs (dropped when over `sat_vars`, as in `fraig`), so threads times
//! the largest shard. The round holds the counter-examples until its end, at most `cex_cap`
//! per shard, each as the cone inputs (4 bytes) and their values (1 bit).
//!
//! The result is the same at any thread count: the shards, the order of the results and the
//! solver runs are functions of the network, the parameters and the seed.

use std::collections::{BTreeMap, BTreeSet};

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, compact, sort_by_key, try_map_costed};
use sc_sat::Model;

use crate::fraig::{FraigParams, Man, NONE, rebuild_sweep};
use crate::net::Kind;
use crate::network::{LocalLit, Network};
use crate::storage::{Faults, Storage};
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
    /// The estimated cone nodes of the pairs of one shard (`bitopt.sweep.shard_cost`).
    pub shard_cost: u64,
    /// The counter-examples after which a shard stops and leaves its other pairs to the next
    /// round.
    pub cex_cap: usize,
}

impl Default for ParParams {
    fn default() -> Self {
        ParParams {
            fraig: FraigParams::default(),
            shard_cost: 1 << 14,
            cex_cap: 64,
        }
    }
}

/// What the parallel sweep did, on top of the counts of the serial one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParStats {
    /// The counts shared with `fraig` (`structural` is 0: the reduced network is not hashed, a
    /// pair the hashing would have made equal is proved by a call).
    pub sweep: SweepStats,
    /// The rounds.
    pub rounds: u32,
    /// The shards of all rounds.
    pub shards: u32,
    /// Proved pairs whose representative was itself merged: what a serial sweep would have got
    /// from the merge, and the sweep did again.
    pub reproved: u32,
    /// Pairs left to a later round by a shard that reached `cex_cap`.
    pub deferred: u32,
    /// Nodes that the proofs of a round read as their representative, a merge of an earlier
    /// round (the proofs run on the reduced network, as `Cec4_ManSweepNode` does).
    pub through_merges: u32,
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
    error: Option<SweepError>,
}

/// The inputs of the cones of `a` and `b` with their values in `model`.
fn cex_of(
    gate: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
    cnf: &Cnf,
    a: u32,
    b: u32,
    model: &Model,
) -> Cex {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut stack = vec![a, b];
    let mut inputs = Vec::new();
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        match gate(n) {
            Some((_, f)) => stack.extend(f.iter().map(|l| l.node())),
            None if n > 0 => inputs.push(n),
            None => {}
        }
    }
    inputs.sort_unstable();
    let mut bits = vec![0u64; inputs.len().div_ceil(64)];
    for (k, &n) in inputs.iter().enumerate() {
        if cnf.known(n).is_some_and(|v| model.value(v)) {
            bits[k / 64] |= 1 << (k % 64);
        }
    }
    Cex { inputs, bits }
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
    /// Nodes that are open or built over an open node, as the earlier rounds left them (empty
    /// when no pair is open).
    failed: &'a [bool],
}

/// Whether `n` is open or built over an open node: `global` is what the earlier rounds know,
/// `opened` the open nodes of the shard's own calls. `memo` holds the answers until `opened`
/// changes.
fn failed_here(
    view: &dyn Fn(u32) -> Option<(Kind, [LocalLit; 2])>,
    global: &[bool],
    opened: &[u32],
    n: u32,
    memo: &mut BTreeMap<u32, bool>,
) -> bool {
    let known = |m: u32| global.get(m as usize).copied().unwrap_or(false) || opened.contains(&m);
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
        failed,
    } = *c;
    let mut out = ShardOut::default();
    let mut opened: Vec<u32> = Vec::new();
    let mut memo: BTreeMap<u32, bool> = BTreeMap::new();
    let mut cnf = Cnf::with_fault(faults.sweep_encoder_shortens_clause);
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
            && (failed_here(&view, failed, &opened, pr.repr, &mut memo)
                || failed_here(&view, failed, &opened, pr.node, &mut memo));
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
                opened.push(pr.node);
                memo.clear();
                out.done.push((pr, Out::Open));
            }
            Ok(PairResult::Cex(model)) => {
                cexes += 1;
                let c = cex_of(&view, &cnf, pr.repr, pr.node, &model);
                out.done.push((pr, Out::Cex(c)));
            }
        }
    }
    out.through_merges = through.get();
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

/// The nodes that are open or built over an open node, on the reduced network: one pass in node
/// order (a gate reads the nodes below it), serial, a byte per node, made only when a pair is open.
fn failed_nodes(x: &Dense, to: &[u32], state: &[u8]) -> Vec<bool> {
    let n = x.num_nodes();
    let mut failed = vec![false; n as usize];
    for i in 1..n {
        let t = to[i as usize];
        failed[i as usize] = state[i as usize] == OPEN
            || if t == NONE {
                x.gate(i)
                    .is_some_and(|g| g.fanins.iter().any(|l| failed[l.node() as usize]))
            } else {
                failed[t as usize]
            };
    }
    failed
}

struct Round<'a> {
    m: Man<'a>,
    state: Vec<u8>,
    to: Vec<u32>,
    /// A counter-example was made since the last simulation of the network.
    flagged: bool,
    stats: ParStats,
}

impl Round<'_> {
    /// The counter-examples so far split every class they separate: the whole network is
    /// simulated again, as `Cec4_ManSimulate` does after the words of patterns are full, so a
    /// counter-example found for one class also splits the classes the sweep has not called yet.
    fn flush(&mut self) {
        self.m.simulate();
        self.m.pats = 0;
        self.flagged = false;
    }

    /// The results of a round, in shard order and pair order: a proof is a merge, a
    /// counter-example a pattern bit, an open pair a count.
    fn apply(&mut self, outs: Vec<ShardOut>) -> Result<(), SweepError> {
        let mut round_proved: Vec<Pair> = Vec::new();
        for o in outs {
            if let Some(e) = o.error {
                return Err(e);
            }
            self.m.stats.sat_calls += o.sat_calls;
            self.m.stats.recycled += o.recycled;
            self.stats.deferred += o.deferred;
            self.stats.through_merges += o.through_merges;
            self.stats.reduced_budget += o.reduced_budget;
            for (pr, out) in o.done {
                let i = pr.node as usize;
                match out {
                    Out::Proved => {
                        self.state[i] = PROVED;
                        self.to[i] = pr.repr;
                        self.m.stats.proved += 1;
                        round_proved.push(pr);
                    }
                    Out::Open => {
                        self.state[i] = OPEN;
                        self.m.stats.open += 1;
                    }
                    Out::Cex(c) => {
                        self.m.stats.disproved += 1;
                        self.flagged = true;
                        self.apply_cex(&c);
                    }
                }
            }
        }
        let chained = round_proved
            .iter()
            .filter(|pr| self.to[pr.repr as usize] != NONE)
            .count();
        self.stats.reproved += u32::try_from(chained).unwrap_or(u32::MAX);
        Ok(())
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
        self.m.stats.patterns += 1;
        if self.m.pats == 64 * self.m.sim.words() - 2 {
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
/// the proofs are made on a copy of the gates in plain arrays (`sweep::Snapshot`), the
/// merges are applied at the end in node order by making the gates in the body above the old
/// ones, and the ids are those of a walk from the outputs. The result is the same at any thread
/// count. The shards read the copy, so each solver loads cones of at most `shard_cost` estimated
/// nodes.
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

/// The classes, the shards and the proofs of [`par_fraig_in`]: for each node the node it merges
/// into (`NONE`: none), the phase of each node, and the counts.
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
    let mut m = Man::new(x, fp)?;
    m.frozen_in_classes = faults.frozen_in_classes;
    m.simulation_stage();
    let phase: Vec<bool> = (0..n).map(|i| m.phase(i)).collect();
    let count = |f: &dyn Fn(u32) -> bool| {
        u32::try_from((0..n).filter(|&i| f(i)).count()).unwrap_or(u32::MAX)
    };
    m.stats.candidates = count(&|i| m.repr[i as usize] != NONE);
    m.stats.classes = count(&|i| m.repr[i as usize] == NONE && m.next[i as usize] != NONE);
    let mut cone_cost = vec![1u32; n as usize];
    for i in n_in + 1..n {
        if let Some(g) = x.gate(i) {
            let c: u32 = g.fanins.iter().map(|l| cone_cost[l.node() as usize]).sum();
            cone_cost[i as usize] = c.saturating_add(1).min(CONE_CAP);
        }
    }
    let tag = |i: u32| x.gate(i).map_or(0, |g| g.tag);
    let mut r = Round {
        m,
        state: vec![PENDING; n as usize],
        to: vec![NONE; n as usize],
        flagged: false,
        stats: ParStats::default(),
    };
    loop {
        let cands = {
            let (repr, state) = (&r.m.repr, &r.state);
            compact(n as usize, |i| {
                i > n_in as usize && repr[i] != NONE && state[i] == PENDING
            })
        };
        let mut pairs: Vec<Pair> = Vec::with_capacity(cands.len());
        for i in cands {
            let rep = r.m.repr[i as usize];
            if rep != 0 && tag(rep) != tag(i) {
                r.state[i as usize] = SKIPPED;
                r.m.stats.tag_skipped += 1;
                continue;
            }
            pairs.push(Pair {
                repr: rep,
                node: i,
                cost: cone_cost[i as usize] + cone_cost[rep as usize],
            });
        }
        if pairs.is_empty() {
            break;
        }
        sort_by_key(&mut pairs, |pr| (pr.repr, pr.node));
        let shards = cut(&pairs, p.shard_cost);
        r.stats.rounds += 1;
        r.stats.shards += u32::try_from(shards.len()).unwrap_or(u32::MAX);
        let failed = if r.m.stats.open > 0 {
            failed_nodes(x, &r.to, &r.state)
        } else {
            Vec::new()
        };
        let ctx = ShardCtx {
            x,
            to: &r.to,
            phase: &phase,
            p: &p,
            job,
            faults,
            failed: &failed,
        };
        let outs: Vec<ShardOut> = try_map_costed(
            &shards,
            |s| pairs[s.clone()].iter().map(|pr| u64::from(pr.cost)).sum(),
            |k, s| -> Result<ShardOut, Diagnostic> {
                let unbudgeted = faults.par_sweep_first_shard_unbudgeted && k == 0;
                Ok(run_shard(&ctx, &pairs[s.clone()], unbudgeted))
            },
        )
        .map_err(SweepError::Job)?;
        r.apply(outs)?;
        if r.flagged {
            r.flush();
        }
    }
    r.stats.sweep = r.m.stats;
    Ok((r.to, phase, r.stats))
}
