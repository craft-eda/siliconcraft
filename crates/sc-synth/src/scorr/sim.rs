//! Candidate classes by sequential random simulation.
//!
//! This is the simulation that van Eijk uses to partition the signals before the fixed point
//! (a sequential simulation of the circuit with random input vectors; two signals that differ in
//! one step are not related \[@vaneijk00, section V\]) and the first step of signal correspondence
//! of Mishchenko et al. \[@mishchenko08, Fig. 3.2, `randomSimulation`\]. The signals are
//! normalised by their value at a reference point so that a signal and its complement fall into
//! one class \[@vaneijk00, section III\].
//!
//! It runs on the shared kernel `sc-sim`: the module is a [`sc_sim::Seq`] (the free sources are the
//! inputs, the flops the registers, the next state the enable, then the synchronous, then the
//! asynchronous control, as in [`super::base`]), and one run of `COLUMNS` words steps from the
//! start state.
//!
//! - A column is one word of 64 lanes with its own random inputs; the `COLUMNS` columns are the
//!   words of one batch, so the memory of the simulation is `COLUMNS * nodes * 8` bytes of
//!   values plus the registers' state and one hash per register and column of a round. The words
//!   of a free source are a function of the seed, the step, the column and the node
//!   ([`Legacy`]), so a result depends on the seed only, at any thread count.
//! - A round is `BLOCK` steps. The key of a register is folded over the rounds; a round that
//!   leaves the number of classes (and of constant candidates) as it was is a stable round, and
//!   the simulation stops after `STABLE` stable rounds in a row or at `MAX_ROUNDS` (the sink
//!   ends the run). The papers give no pattern count, so the stop rule is ours: the work is
//!   bounded by `MAX_ROUNDS * BLOCK * COLUMNS * nodes` word operations, and a candidate that
//!   survives is proved by the induction, never taken from the simulation.
//! - The start state of a flop is its set or reset value, else 0 (a register without a reset
//!   has a free start, so any start is a start of the design). `WARMUP` steps are run before the
//!   reference point, so neither the start state nor the transient is sampled: a register that
//!   depends on registers that first settle at step k (two registers that start equal and are
//!   opposite from step 1 on, and a register that reads both) settles by step k + 1, and a
//!   relation is a candidate only if it holds from the reference point on. `WARMUP` is ours, not
//!   the papers'; a dependency chain longer than it is not found (the induction is the only
//!   judge, so this costs candidates, never correctness).
//! - An asynchronous control acts on the output of its flop in the step it is active, as in the
//!   sign-off model: a flop that has one is an item of `Model::order` beside the gates, and the
//!   `Seq` gives its readers `mux(control, value, stored)` on the register row as a kernel node,
//!   so they see the control in the same step. The sampled and the stored value is the stored
//!   one.
//!   The output of a flop whose control loops through it (`Reg::cut`) is one more free input.
//! - Serial parts: the loop over steps and levels of the kernel, the model build (one pass, once
//!   per module) and the sort that counts the classes of a round (one sort of `registers` keys,
//!   small against a round of simulation, which is `nodes * BLOCK * COLUMNS`). The hashes of a
//!   step are folded in parallel over chunks of registers.

use sc_kernel::{for_chunks_mut, sort_by};
use sc_logic::window::Marks;
use sc_sim::{
    Edge, Flow, Init, Input, Role, Schedule, SeqBuilder, Source, Stimulus, Tick, mix, run,
};

use super::induct::roots_of;
use super::model::{Kind, Ll, Model};

/// Steps before the reference point. Our own value (see the module documentation).
pub(super) const WARMUP: u32 = 32;
/// Columns of 64 lanes simulated in parallel.
pub(super) const COLUMNS: usize = 4;
/// Steps of one round.
pub(super) const BLOCK: u32 = 8;
/// Stable rounds in a row that end the first run (the reset drawn at random). Our own value.
pub(super) const STABLE: u32 = 3;
/// The fewest rounds of the second run (the reset held after the reset phase): it does not stop
/// before them, so a plateau of a flush after the reset is not taken for the end of the
/// refinement. Our own value, measured (design page "Register correspondence").
pub(super) const MIN_ROUNDS: u32 = 64;
/// The most rounds of the second run. Our own value, measured (design page "Register
/// correspondence").
pub(super) const MAX_ROUNDS: u32 = 256;
/// The most rounds of the first run.
pub(super) const MAX_ROUNDS_RANDOM: u32 = 64;
/// Salt of the seed of the second run, so its words are not those of the first.
const HELD_SALT: u64 = 0x4845_4C44_5245_5345;

/// The key bit of the input that stands for the output of a cut flop.
pub(super) const CUT_KEY: u64 = 1 << 40;

/// Registers per task of the hash fold.
const CHUNK: usize = 512;

/// What the simulation found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Candidates {
    /// The reference value of each register (the value in lane 0 of column 0 at the first
    /// sample); a register `r` is related to `s` as `r ^ p[r] == s ^ p[s]`.
    pub reference: Vec<bool>,
    /// A register that never differed from its reference value in any lane or step.
    pub constant: Vec<bool>,
    /// The class key of each register that is not constant; equal keys are one class.
    pub key: Vec<(u64, u64)>,
    /// Rounds run.
    pub rounds: u32,
    /// The last round that changed the number of classes or of constant candidates (0: none).
    pub last_change: u32,
    /// Steps run in every lane.
    pub steps: u64,
}

/// The words of the free sources of this simulation: a function of the seed, the step, the
/// column (the word) and the local node number of the source.
pub(super) struct Legacy {
    pub seed: u64,
}

impl Source for Legacy {
    fn input(&self, key: u64, step: usize, w: usize) -> u64 {
        let base =
            mix(self.seed ^ mix((step as u64).wrapping_add(1)) ^ mix((w as u64) << 32 | 0x5eed));
        mix(base ^ key.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }

    fn init(&self, _key: u64, _w: usize) -> u64 {
        0
    }
}

fn negated(e: Edge) -> Edge {
    Edge::new(e.id(), !e.inv())
}

fn force_ctrl(b: &mut SeqBuilder, ctrl: Edge, sets: bool, cur: Edge) -> Edge {
    if sets {
        let t = b
            .and(negated(ctrl), negated(cur))
            .unwrap_or_else(|e| panic!("{e}"));
        negated(t)
    } else {
        b.and(negated(ctrl), cur).unwrap_or_else(|e| panic!("{e}"))
    }
}

/// What a kernel model covers: the whole module, or the cones of the next states of some of its
/// registers, with local numbers for the nodes and the registers they read, so a model costs its
/// cones and not the module.
pub(super) struct Scope {
    /// The nodes in the model, ascending (`None`: all nodes of the module).
    nodes: Option<Vec<u32>>,
    /// The gates and flops with an asynchronous control of the model, each after what it reads.
    order: Vec<u32>,
    /// The registers of the model, ascending: the members and the registers their cones read.
    regs: Vec<u32>,
    /// Whether the next state of each register is modelled (else it holds).
    nexts: Vec<bool>,
}

impl Scope {
    fn all(m: &Model) -> Scope {
        Scope {
            nodes: None,
            order: m.order.clone(),
            regs: (0..m.regs.len() as u32).collect(),
            nexts: vec![true; m.regs.len()],
        }
    }

    /// The model of the next states of `members` (register indexes) and what their cones read.
    /// Cost: the cones, shared gates once.
    pub(super) fn of(m: &Model, members: &[u32]) -> Scope {
        let mut seen = Marks::new();
        seen.next();
        let mut nodes: Vec<u32> = Vec::new();
        let mut order: Vec<u32> = Vec::new();
        let mut sorted: Vec<u32> = members.to_vec();
        sorted.sort_unstable();
        let mut regs: Vec<u32> = sorted.clone();
        let mut stack: Vec<usize> = Vec::new();
        for &r in members {
            nodes.push(m.regs[r as usize].node as u32);
            stack.extend(roots_of(m, r as usize));
        }
        while let Some(k) = stack.pop() {
            let k32 = u32::try_from(k).unwrap_or(u32::MAX);
            if seen.is_set(k32) {
                continue;
            }
            seen.set(k32);
            match m.kind[k] {
                Kind::And | Kind::Xor => {
                    let [a, b] = m.fan[k];
                    stack.push(a.node());
                    stack.push(b.node());
                    nodes.push(k32);
                    order.push(k32);
                }
                Kind::Free => nodes.push(k32),
                Kind::Reg => {
                    nodes.push(k32);
                    regs.push(m.reg_of[k]);
                    if let Some(c) = m.regs[m.reg_of[k] as usize].asynch {
                        stack.push(c.0.node());
                    }
                    if m.is_item(k) {
                        order.push(k32);
                    }
                }
                Kind::Const => {}
            }
        }
        order.sort_unstable_by_key(|&k| m.pos[k as usize]);
        nodes.sort_unstable();
        nodes.dedup();
        regs.sort_unstable();
        regs.dedup();
        let nexts = regs
            .iter()
            .map(|r| sorted.binary_search(r).is_ok())
            .collect::<Vec<bool>>();
        Scope {
            nodes: Some(nodes),
            order,
            regs,
            nexts,
        }
    }

    /// The row of register `r` of the model (it must be one: a member or read by one).
    pub(super) fn slot(&self, r: u32) -> usize {
        self.regs.partition_point(|&x| x < r)
    }

    /// The registers of the model, ascending: the row of `regs()[i]` is register `i`.
    pub(super) fn regs(&self) -> &[u32] {
        &self.regs
    }

    fn at(&self, k: usize) -> Option<usize> {
        match &self.nodes {
            None => Some(k),
            Some(v) => v.binary_search(&(k as u32)).ok(),
        }
    }
}

/// The kernel model of `m`: the free sources are inputs keyed by their local number, the flops
/// are registers started at `Init::Free` when `free_init` or at their set or reset value, else 0.
pub(super) fn seq_of(m: &Model, forced: &[(u32, bool)], free_init: bool) -> sc_sim::Seq {
    seq_in(m, &Scope::all(m), forced, free_init)
}

/// The free sources of a scope (nodes) and the cut registers (nodes), each ascending. The output
/// of a flop whose control loops through it is a free value (`Reg::cut`): one more input, keyed
/// apart from the free sources.
fn sources(m: &Model, scope: &Scope) -> (Vec<usize>, Vec<usize>) {
    let free: Vec<usize> = match &scope.nodes {
        None => (0..m.kind.len())
            .filter(|&k| m.kind[k] == Kind::Free)
            .collect(),
        Some(v) => v
            .iter()
            .map(|&k| k as usize)
            .filter(|&k| m.kind[k] == Kind::Free)
            .collect(),
    };
    let cut: Vec<usize> = scope
        .regs
        .iter()
        .map(|&r| &m.regs[r as usize])
        .filter(|r| r.cut)
        .map(|r| r.node)
        .collect();
    (free, cut)
}

/// The kernel model of `scope`; the flops start at 0 or their set or reset value.
pub(super) fn seq_in(
    m: &Model,
    scope: &Scope,
    forced: &[(u32, bool)],
    free_init: bool,
) -> sc_sim::Seq {
    let (free, cut) = sources(m, scope);
    let inputs: Vec<Input> = free
        .iter()
        .map(|&k| (k as u64, true))
        .chain(cut.iter().map(|&k| (k as u64 | CUT_KEY, false)))
        .map(|(key, free)| Input {
            key,
            role: forced
                .iter()
                .find(|f| free && u64::from(f.0) == key)
                .map_or(Role::Free, |f| Role::Reset { active: f.1 }),
        })
        .collect();
    let regs: Vec<(u64, Init)> = scope
        .regs
        .iter()
        .map(|&r| {
            let r = &m.regs[r as usize];
            (
                r.node as u64,
                if free_init {
                    Init::Free
                } else if r.start() {
                    Init::One
                } else {
                    Init::Zero
                },
            )
        })
        .collect();
    let len = scope.nodes.as_ref().map_or(m.kind.len(), Vec::len);
    let mut b = SeqBuilder::new(inputs, regs, len + 1).unwrap_or_else(|e| panic!("{e}"));
    let zero = b.zero();
    let mut edge: Vec<Edge> = vec![zero; len];
    for (i, &k) in free.iter().enumerate() {
        if let Some(a) = scope.at(k) {
            edge[a] = b.input(i);
        }
    }
    for (i, &r) in scope.regs.iter().enumerate() {
        if let Some(a) = scope.at(m.regs[r as usize].node) {
            edge[a] = b.reg(i);
        }
    }
    for (i, &k) in cut.iter().enumerate() {
        if let Some(a) = scope.at(k) {
            edge[a] = b.input(free.len() + i);
        }
    }
    // A node that the scope does not hold is a constant (zero, complemented by the literal).
    let lit = |edge: &[Edge], l: Ll| {
        let e = scope.at(l.node()).map_or(zero, |a| edge[a]);
        Edge::new(e.id(), e.inv() ^ l.neg())
    };
    for &g in &scope.order {
        let g = g as usize;
        let Some(at) = scope.at(g) else { continue };
        if m.kind[g] == Kind::Reg {
            // An asynchronous control acts on the output in the step it is active: the readers
            // see `mux(control, value, stored)`, the stored value stays the register row.
            let reg = &m.regs[m.reg_of[g] as usize];
            if let Some((a, sets)) = reg.asynch {
                edge[at] = force_ctrl(&mut b, lit(&edge, a), sets, edge[at]);
            }
            continue;
        }
        let [x, y] = m.fan[g];
        let (x, y) = (lit(&edge, x), lit(&edge, y));
        edge[at] = if m.kind[g] == Kind::And {
            b.and(x, y)
        } else {
            b.xor(x, y)
        }
        .unwrap_or_else(|e| panic!("{e}"));
    }
    // The next state of a flop: asynchronous control, then synchronous control, then enable,
    // over the data.
    let next: Vec<Edge> = scope
        .regs
        .iter()
        .enumerate()
        .map(|(i, &r)| {
            let reg = &m.regs[r as usize];
            if !scope.nexts[i] {
                return b.reg(i);
            }
            let mut next = lit(&edge, reg.d);
            if let Some(e) = reg.en {
                let q = b.reg(i);
                next = b
                    .mux(lit(&edge, e), next, q)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
            for (a, sets) in [reg.sync, reg.asynch].into_iter().flatten() {
                next = force_ctrl(&mut b, lit(&edge, a), sets, next);
            }
            next
        })
        .collect();
    b.finish(&next)
}

/// What the simulation holds per register: its reference value, whether it differed from its
/// reference in the round or in any round, its class key and the hash of the round so far.
#[derive(Clone, Copy)]
struct PerReg {
    reference: bool,
    changed: bool,
    changed_any: bool,
    h: (u64, u64),
    key: (u64, u64),
}

/// What the two runs fold: per register state, previous round signature and round counts.
struct Fold {
    per: Vec<PerReg>,
    prev: (usize, usize),
    rounds: u32,
    last_change: u32,
}

/// How a run of the simulation starts, steps and stops.
struct Run<'a> {
    stim: Stimulus<Legacy>,
    /// The reference point: steps before the first sample.
    warmup: usize,
    /// The first run sets the reference values; the second compares with them.
    sets_reference: bool,
    /// The fewest and the most rounds, and the stable rounds in a row that end the run when it
    /// has the fewest (`None`: half of the rounds of the run, at least [`STABLE`]).
    limits: (u32, u32, Option<u32>),
    seq: &'a sc_sim::Seq,
}

/// Runs one run of the simulation and folds its samples into `f`; returns the rounds it ran.
fn run_one(_m: &Model, f: &mut Fold, r: &Run<'_>) -> u32 {
    let (min_rounds, max_rounds, stable_fixed) = r.limits;
    let warmup = r.warmup;
    let sched = Schedule {
        steps: warmup + max_rounds as usize * BLOCK as usize,
        sample_from: warmup,
    };
    let (mut stable, mut rounds) = (0u32, 0u32);
    let res = run(r.seq, &r.stim, sched, COLUMNS, COLUMNS, |t| {
        let Tick::Step { step, values, .. } = t else {
            return Flow::Go;
        };
        let first = r.sets_reference && step == warmup;
        // The state before this step is the register rows.
        for_chunks_mut(&mut f.per, CHUNK, |start, chunk| {
            for (j, p) in chunk.iter_mut().enumerate() {
                let q = values.row(r.seq.reg_slot(start + j));
                if first {
                    p.reference = q[0] & 1 == 1;
                }
                let flip = if p.reference { !0 } else { 0 };
                let (mut h0, mut h1, mut ch) = (p.h.0, p.h.1, p.changed);
                for &x in q {
                    let v = x ^ flip;
                    ch |= v != 0;
                    h0 = mix(h0 ^ v);
                    h1 = mix(h1.wrapping_add(v ^ 0xA5A5_A5A5_5A5A_5A5A));
                }
                p.changed = ch;
                p.h = (h0, h1);
            }
        });
        if !(step - warmup + 1).is_multiple_of(BLOCK as usize) {
            return Flow::Go;
        }
        // The end of a round: fold the round hashes into the keys in parallel.
        rounds += 1;
        f.rounds += 1;
        for_chunks_mut(&mut f.per, CHUNK, |_, chunk| {
            for p in chunk {
                p.key.0 = mix(p.key.0 ^ p.h.0);
                p.key.1 = mix(p.key.1.wrapping_add(p.h.1));
                p.changed_any |= p.changed;
                p.h = (0, 0);
                p.changed = false;
            }
        });
        let now = (
            count(&f.per),
            f.per.iter().filter(|p| !p.changed_any).count(),
        );
        if now == f.prev {
            stable += 1;
        } else {
            stable = 0;
            f.last_change = f.rounds;
        }
        f.prev = now;
        let need = stable_fixed.unwrap_or_else(|| STABLE.max(rounds / 2));
        if rounds < min_rounds || (stable < need && rounds < max_rounds) {
            Flow::Go
        } else {
            Flow::Stop
        }
    });
    if let Err(e) = res {
        panic!("simulation: {e}");
    }
    rounds
}

/// Runs the simulation of module `m` and returns its candidate classes. Two runs fold into one
/// key per register, so a candidate holds in every sampled step of both: run 1 draws the
/// listed resets (`base.forced`) at random in every step, with a stop rule (3 stable
/// rounds, at most `MAX_ROUNDS_RANDOM`); run 2 holds them active for the reset phase and
/// inactive after it, for at least `MIN_ROUNDS` and at most `MAX_ROUNDS` rounds, ending
/// when nothing changed for half of its rounds. Both are traces of the module from its start
/// state, so more samples only refute.
pub(super) fn candidates(m: &Model, seed: u64, base: &super::base::BaseCtx) -> Candidates {
    let nr = m.regs.len();
    let seq = seq_of(m, &base.forced, false);
    let per: Vec<PerReg> = (0..nr)
        .map(|q| {
            let k = m.merge_key(q);
            let h = mix(u64::from(k.0) ^ mix(u64::from(k.1) << 1 | u64::from(k.2)));
            PerReg {
                reference: false,
                changed: false,
                changed_any: false,
                h: (0, 0),
                key: (h, mix(h ^ 0x1234_5678_9ABC_DEF1)),
            }
        })
        .collect();
    let mut f = Fold {
        prev: (count(&per), nr),
        per,
        rounds: 0,
        last_change: 0,
    };
    // Run 1: the resets are random in every step (no reset steps, every lane random).
    let warmup1 = WARMUP as usize;
    let r1 = run_one(
        m,
        &mut f,
        &Run {
            stim: Stimulus {
                src: Legacy { seed },
                reset_steps: 0,
                minority: !0,
            },
            warmup: warmup1,
            sets_reference: true,
            limits: (1, MAX_ROUNDS_RANDOM, Some(STABLE)),
            seq: &seq,
        },
    );
    // Run 2: when resets are listed, hold them active for the reset phase and inactive after it.
    // Without listed resets Run 1 already exercises every input as free, and BaseSim tests free
    // starts at step `N`.
    let warmup2 = (WARMUP as usize).max(base.steps as usize);
    let (r2, steps2) = if base.forced.is_empty() {
        (0, 0)
    } else {
        let r2 = run_one(
            m,
            &mut f,
            &Run {
                stim: Stimulus {
                    src: Legacy {
                        seed: seed ^ HELD_SALT,
                    },
                    reset_steps: base.steps as usize,
                    minority: 0,
                },
                warmup: warmup2,
                sets_reference: false,
                limits: (MIN_ROUNDS, MAX_ROUNDS, None),
                seq: &seq,
            },
        );
        (r2, warmup2 as u64 + u64::from(r2) * u64::from(BLOCK))
    };
    Candidates {
        reference: f.per.iter().map(|p| p.reference).collect(),
        constant: f.per.iter().map(|p| !p.changed_any).collect(),
        key: f.per.iter().map(|p| p.key).collect(),
        rounds: r1 + r2,
        last_change: f.last_change,
        steps: (warmup1 as u64 + u64::from(r1) * u64::from(BLOCK)) + steps2,
    }
}

/// The number of distinct keys among the registers that changed.
fn count(per: &[PerReg]) -> usize {
    let mut v: Vec<(u64, u64)> = per
        .iter()
        .filter(|p| p.changed_any)
        .map(|p| p.key)
        .collect();
    if v.len() >= 16_384 {
        sort_by(&mut v, Ord::cmp);
    } else {
        v.sort_unstable();
    }
    v.dedup();
    v.len()
}

#[cfg(test)]
mod tests {
    use sc_bit::NodeId;
    use sc_kernel::{Rng, TaskKey, run_at};

    use super::super::model::{Ctrl, Reg};
    use super::*;

    /// A random module: a constant, `nf` free sources, `nr` flops and gates over them, flops with
    /// enables, set and reset controls, and some that copy another (so there are classes and
    /// constants).
    fn random_model(case: u64, nf: usize, nr: usize, ng: usize) -> Model {
        let mut rng = Rng::new(case, "scorr-sim-test", TaskKey(case));
        let n = 1 + nf + nr + ng;
        let mut kind = vec![Kind::Const];
        kind.extend((0..nf).map(|_| Kind::Free));
        kind.extend((0..nr).map(|_| Kind::Reg));
        let mut fan = vec![[Ll(0); 2]; n];
        let mut reg_of = vec![u32::MAX; n];
        let pick = |rng: &mut Rng, below: usize| {
            Ll::new(rng.below(below as u64) as usize, rng.below(2) == 1)
        };
        let mut order = Vec::new();
        let mut pos = vec![u32::MAX; n];
        for g in 1 + nf + nr..n {
            fan[g] = [pick(&mut rng, g), pick(&mut rng, g)];
            kind.push(if rng.below(3) == 0 {
                Kind::Xor
            } else {
                Kind::And
            });
            pos[g] = order.len() as u32;
            order.push(g as u32);
        }
        let mut regs: Vec<Reg> = Vec::new();
        for r in 0..nr {
            let node = 1 + nf + r;
            reg_of[node] = r as u32;
            let ctrl = |rng: &mut Rng| -> Ctrl {
                (rng.below(4) == 0).then(|| (pick(rng, n), rng.below(2) == 1))
            };
            let (d, en, sync, asynch) = if r > 1 && rng.below(4) == 0 {
                // A copy of an earlier register's function.
                let o = &regs[rng.below(r as u64) as usize];
                (o.d, o.en, o.sync, o.asynch)
            } else {
                (
                    pick(&mut rng, n),
                    (rng.below(3) == 0).then(|| pick(&mut rng, n)),
                    ctrl(&mut rng),
                    ctrl(&mut rng),
                )
            };
            regs.push(Reg {
                node,
                id: NodeId::new(node as u32),
                d,
                en,
                sync,
                asynch,
                clk: (r % 2) as u32,
                async_key: asynch.map_or((u32::MAX, false), |(l, s)| (l.0, s)),
                cut: false,
            });
        }
        Model {
            ids: (0..n).map(|k| NodeId::new(k as u32)).collect(),
            kind,
            fan,
            reg_of,
            regs,
            order,
            pos,
        }
    }

    #[test]
    fn the_candidates_do_not_depend_on_the_thread_count() {
        let m = random_model(7, 5, 40, 300);
        let one = run_at(1, || {
            candidates(&m, 3, &super::super::base::BaseCtx::default())
        })
        .unwrap_or_else(|e| panic!("{}", e.message));
        for threads in [4, 16] {
            let n = run_at(threads, || {
                candidates(&m, 3, &super::super::base::BaseCtx::default())
            })
            .unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(n, one, "threads {threads}");
        }
    }
}
