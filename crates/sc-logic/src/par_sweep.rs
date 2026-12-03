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
//!    and adds each pair it proves as clauses, so later pairs of the shard use it. A shard
//!    stops after `cex_cap` counter-examples (the rest of its pairs wait for the next round);
//! 4. the results are applied serially in shard order, then pair order: a proof becomes a merge,
//!    a counter-example becomes a pattern bit, an open pair is counted and never retried. When
//!    the pattern words are full, and at the round end, the cones of the classes that had a
//!    counter-example are simulated again (`sc_sim::Graph::evaluate_slots`, only those cones)
//!    and the classes are split.
//!
//! Merges of other shards reach a shard only in the next round, so a shard can prove again
//! what another shard proved in the same round (`reproved`). Merges are made on the original
//! network; the reduced network is built at the end in node order, as `fraig` does.
//!
//! Parallel and serial parts. Parallel: the candidate scan (`compact`), the sort of the pairs,
//! the shards (`try_map_costed`, costliest first). Serial, each small against the shard work:
//! the cost estimate (one pass over the nodes), the application of the results (proportional
//! to the pairs of the round, each of which cost a SAT call), the re-simulation of the cones of
//! the split classes (proportional to the disproved pairs), the final build (a hashed build is
//! ordered), and the simulation stage of `fraig` (guided patterns come from one generator in
//! order).
//!
//! Memory: the shards in flight hold one solver each, with the cones of at most `shard_cost`
//! estimated nodes of pairs (dropped when over `sat_vars`, as in `fraig`), so threads times
//! the largest shard. The round holds the counter-examples until its end, at most `cex_cap`
//! per shard, each as the cone inputs (4 bytes) and their values (1 bit).
//!
//! The result is the same at any thread count: the shards, the order of the results and the
//! solver runs are functions of the network, the parameters and the seed.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_kernel::{Job, compact, sort_by_key, try_map_costed};
use sc_sat::Model;

use crate::fraig::{FraigParams, Man, NONE, rebuild_sweep};
use crate::net::Xag;
use crate::network::LocalLit;
use crate::storage::{Faults, Storage};
use crate::sweep::{Cnf, PairResult, Sweep, SweepError, SweepStats, Target, xag_gate};

/// The saturation of the cone estimate of a node.
const CONE_CAP: u32 = 1 << 12;

const PENDING: u8 = 0;
const PROVED: u8 = 1;
const OPEN: u8 = 2;
const SKIPPED: u8 = 3;

/// The parameters of the parallel sweep.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParParams {
    /// The simulation and the SAT calls, as for [`crate::fraig::fraig`]. The budget of a call
    /// is `conflicts` for every pair (no reduced budget next to an open pair).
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
    /// The counts shared with `fraig` (`structural` is 0: pairs are proved on the original
    /// network, a pair the hashing would have made equal is proved by a call).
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
    error: Option<SweepError>,
}

/// The inputs of the cones of `a` and `b` with their values in `model`.
fn cex_of(x: &Xag, cnf: &Cnf, a: u32, b: u32, model: &Model) -> Cex {
    let mut seen: BTreeSet<u32> = BTreeSet::new();
    let mut stack = vec![a, b];
    let mut inputs = Vec::new();
    while let Some(n) = stack.pop() {
        if !seen.insert(n) {
            continue;
        }
        match x.gate(n) {
            Some(g) => stack.extend(g.fanins.iter().map(|l| l.node())),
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

fn run_shard(
    x: &Xag,
    pairs: &[Pair],
    phase: &[bool],
    p: &ParParams,
    job: &Job,
    faults: Faults,
) -> ShardOut {
    let mut out = ShardOut::default();
    let mut cnf = Cnf::with_fault(faults.sweep_encoder_shortens_clause);
    let mut calls_since = 0u32;
    let mut cexes = 0usize;
    let gate = |n: u32| xag_gate(x, n);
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
        match cnf.pair(&gate, pr.repr, pr.node, fcompl, p.fraig.conflicts, job) {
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
            Ok(PairResult::Open) => out.done.push((pr, Out::Open)),
            Ok(PairResult::Cex(model)) => {
                cexes += 1;
                let c = cex_of(x, &cnf, pr.repr, pr.node, &model);
                out.done.push((pr, Out::Cex(c)));
            }
        }
    }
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

struct Round<'a> {
    x: &'a Xag,
    m: Man<'a>,
    state: Vec<u8>,
    to: Vec<u32>,
    flagged: Vec<u32>,
    seen: Vec<bool>,
    stats: ParStats,
}

impl Round<'_> {
    fn head(&self, n: u32) -> u32 {
        let r = self.m.repr[n as usize];
        if r == NONE { n } else { r }
    }

    /// The classes of the flagged heads, without their proved members, simulated again over the
    /// cones of the members and split.
    fn flush(&mut self) {
        let mut heads: Vec<u32> = self.flagged.iter().map(|&r| self.head(r)).collect();
        heads.sort_unstable();
        heads.dedup();
        self.flagged.clear();
        let mut classes: Vec<Vec<u32>> = Vec::new();
        let mut cone: Vec<u32> = Vec::new();
        for h in heads {
            let mut members: Vec<u32> = self
                .m
                .class_of(h)
                .into_iter()
                .filter(|&n| self.state[n as usize] != PROVED)
                .collect();
            members.sort_unstable();
            let mut stack = members.clone();
            while let Some(n) = stack.pop() {
                if n <= self.m.n_in || std::mem::replace(&mut self.seen[n as usize], true) {
                    continue;
                }
                cone.push(n);
                if let Some(g) = self.x.gate(n) {
                    stack.extend(g.fanins.iter().map(|l| l.node()));
                }
            }
            classes.push(members);
        }
        cone.sort_unstable();
        for &n in &cone {
            self.seen[n as usize] = false;
        }
        self.m.sim.eval_nodes(&cone);
        for members in classes {
            self.m.refine_members(&members);
        }
        self.m.pats = 0;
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
                        self.flagged.push(pr.repr);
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
fn reduced_into<T: Target>(x: &Xag, to: &[u32], phase: &[bool], nw: &mut T) -> Vec<LocalLit> {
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

/// SAT sweeping of `x` in parallel, rounds of shards (see the module). The nodes proved equal,
/// or equal to the constant, are merged; a pair the conflict budget leaves open is counted in
/// `open` and not merged. The result is hashed, has no dead node, and is the same at any
/// thread count. With every call decided it is the network of `fraig`.
///
/// # Errors
/// `KRN0002` or `KRN0003` of the job (the one of the lowest shard), or a network the
/// simulation cannot hold.
pub fn par_fraig(x: &Xag, p: &ParParams, job: &Job) -> Result<Sweep<ParStats>, SweepError> {
    let (to, phase, stats) = par_classes(x, p, job, Faults::default())?;
    let mut nw = Xag::new(x.num_inputs());
    let val = reduced_into(x, &to, &phase, &mut nw);
    for o in x.outputs() {
        nw.add_output(val[o.node() as usize].not_if(o.is_compl()));
    }
    Ok(Sweep {
        xag: nw.cleanup_dangling(),
        stats,
    })
}

/// [`par_fraig`] on any [`Storage`], in place, as [`crate::fraig::fraig_in`] is [`crate::fraig::fraig`]:
/// the proofs are made on a copy of the gates in plain arrays (`sweep::Snapshot`), the
/// merges are applied at the end in node order by making the gates in the body above the old
/// ones, and the ids are those of a walk from the outputs. The result is the same at any thread
/// count. The shards read the copy, so each solver loads cones of at most `shard_cost` estimated
/// nodes, as in [`par_fraig`].
///
/// # Errors
/// As [`par_fraig`].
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

/// The classes, the shards and the proofs of [`par_fraig`]: for each node the node it merges
/// into (`NONE`: none), the phase of each node, and the counts.
fn par_classes(
    x: &Xag,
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
        x,
        m,
        state: vec![PENDING; n as usize],
        to: vec![NONE; n as usize],
        flagged: Vec::new(),
        seen: vec![false; n as usize],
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
        let outs: Vec<ShardOut> = try_map_costed(
            &shards,
            |s| pairs[s.clone()].iter().map(|pr| u64::from(pr.cost)).sum(),
            |_, s| -> Result<ShardOut, Diagnostic> {
                Ok(run_shard(x, &pairs[s.clone()], &phase, &p, job, faults))
            },
        )
        .map_err(SweepError::Job)?;
        r.apply(outs)?;
        if !r.flagged.is_empty() {
            r.flush();
        }
    }
    r.stats.sweep = r.m.stats;
    Ok((r.to, phase, r.stats))
}
