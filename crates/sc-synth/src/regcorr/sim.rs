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

use sc_kernel::{for_chunks_mut, map_range};
use sc_sim::{
    Edge, Flow, Init, Input, Role, Schedule, SeqBuilder, Source, Stimulus, Tick, mix, run,
};

use super::model::{Kind, Ll, Model};

/// Steps before the reference point. Our own value (see the module documentation).
pub(super) const WARMUP: u32 = 32;
/// Columns of 64 lanes simulated in parallel.
pub(super) const COLUMNS: usize = 8;
/// Steps of one round.
pub(super) const BLOCK: u32 = 8;
/// Stable rounds in a row that end the simulation.
pub(super) const STABLE: u32 = 3;
/// The most rounds.
pub(super) const MAX_ROUNDS: u32 = 64;

/// The key bit of the input that stands for the output of a cut flop.
const CUT_KEY: u64 = 1 << 40;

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

/// The kernel model of `m`: the free sources are inputs keyed by their local number, the flops
/// are registers started at their set or reset value, else 0.
fn seq_of(m: &Model) -> sc_sim::Seq {
    let free: Vec<usize> = (0..m.kind.len())
        .filter(|&k| m.kind[k] == Kind::Free)
        .collect();
    // The output of a flop whose control loops through it is a free value (`Reg::cut`): one more
    // input, keyed apart from the free sources.
    let cut: Vec<usize> = m.regs.iter().filter(|r| r.cut).map(|r| r.node).collect();
    let inputs: Vec<Input> = free
        .iter()
        .map(|&k| k as u64)
        .chain(cut.iter().map(|&k| k as u64 | CUT_KEY))
        .map(|key| Input {
            key,
            role: Role::Free,
        })
        .collect();
    let regs: Vec<(u64, Init)> = m
        .regs
        .iter()
        .map(|r| {
            (
                r.node as u64,
                if r.start() { Init::One } else { Init::Zero },
            )
        })
        .collect();
    let mut b = SeqBuilder::new(inputs, regs, m.kind.len() + 1).unwrap_or_else(|e| panic!("{e}"));
    let mut edge: Vec<Edge> = vec![b.zero(); m.kind.len()];
    for (i, &k) in free.iter().enumerate() {
        edge[k] = b.input(i);
    }
    for (r, reg) in m.regs.iter().enumerate() {
        edge[reg.node] = b.reg(r);
    }
    for (i, &k) in cut.iter().enumerate() {
        edge[k] = b.input(free.len() + i);
    }
    let lit = |edge: &[Edge], l: Ll| {
        let e = edge[l.node()];
        Edge::new(e.id(), e.inv() ^ l.neg())
    };
    for &g in &m.order {
        let g = g as usize;
        if m.kind[g] == Kind::Reg {
            if m.regs[m.reg_of[g] as usize].cut {
                continue;
            }
            // An asynchronous control acts on the output in the step it is active: the readers
            // see `mux(control, value, stored)`, the stored value stays the register row.
            let reg = &m.regs[m.reg_of[g] as usize];
            if let Some((a, sets)) = reg.asynch {
                let a = lit(&edge, a);
                let q = edge[g];
                edge[g] = if sets {
                    let t = b
                        .and(negated(a), negated(q))
                        .unwrap_or_else(|e| panic!("{e}"));
                    negated(t)
                } else {
                    b.and(negated(a), q).unwrap_or_else(|e| panic!("{e}"))
                };
            }
            continue;
        }
        let [x, y] = m.fan[g];
        let (x, y) = (lit(&edge, x), lit(&edge, y));
        edge[g] = if m.kind[g] == Kind::And {
            b.and(x, y)
        } else {
            b.xor(x, y)
        }
        .unwrap_or_else(|e| panic!("{e}"));
    }
    // The next state of a flop: asynchronous control, then synchronous control, then enable,
    // over the data.
    let next: Vec<Edge> = m
        .regs
        .iter()
        .enumerate()
        .map(|(r, reg)| {
            let mut next = lit(&edge, reg.d);
            if let Some(e) = reg.en {
                let q = b.reg(r);
                next = b
                    .mux(lit(&edge, e), next, q)
                    .unwrap_or_else(|e| panic!("{e}"));
            }
            for (a, sets) in [reg.sync, reg.asynch].into_iter().flatten() {
                let a = lit(&edge, a);
                // sets: a | next; else: !a & next.
                next = if sets {
                    let t = b
                        .and(negated(a), negated(next))
                        .unwrap_or_else(|e| panic!("{e}"));
                    negated(t)
                } else {
                    b.and(negated(a), next).unwrap_or_else(|e| panic!("{e}"))
                };
            }
            next
        })
        .collect();
    b.finish(&next)
}

/// What the simulation holds per register: its reference value and, per column, the hash of the
/// round so far and whether the register differed from its reference in the round.
#[derive(Clone, Copy)]
struct PerReg {
    reference: bool,
    h: [(u64, u64); COLUMNS],
    changed: [bool; COLUMNS],
}

/// Runs the simulation of module `m` and returns its candidate classes.
pub(super) fn candidates(m: &Model, seed: u64) -> Candidates {
    let nr = m.regs.len();
    let seq = seq_of(m);
    let stim = Stimulus::new(Legacy { seed });
    let mut per = vec![
        PerReg {
            reference: false,
            h: [(0, 0); COLUMNS],
            changed: [false; COLUMNS],
        };
        nr
    ];
    let mut changed_any = vec![false; nr];
    let mut key: Vec<(u64, u64)> = (0..nr)
        .map(|r| {
            let k = m.merge_key(r);
            let h = mix(u64::from(k.0) ^ mix(u64::from(k.1) << 1 | u64::from(k.2)));
            (h, mix(h ^ 0x1234_5678_9ABC_DEF1))
        })
        .collect();
    let mut prev = (
        count(&key, &changed_any),
        changed_any.iter().filter(|&&c| !c).count(),
    );
    let (mut stable, mut rounds) = (0, 0);
    let warmup = WARMUP as usize;
    let sched = Schedule {
        steps: warmup + MAX_ROUNDS as usize * BLOCK as usize,
        sample_from: warmup,
    };
    // A model that ends with no round at all (the limit is the first sample) never happens:
    // `MAX_ROUNDS` is above 0.
    let r = run(&seq, &stim, sched, COLUMNS, COLUMNS, |t| {
        let Tick::Step { step, values, .. } = t else {
            return Flow::Go;
        };
        let first = step == warmup;
        // The state before this step is the register rows.
        for_chunks_mut(&mut per, CHUNK, |start, chunk| {
            for (j, p) in chunk.iter_mut().enumerate() {
                let q = values.row(seq.reg_slot(start + j));
                if first {
                    p.reference = q[0] & 1 == 1;
                }
                let flip = if p.reference { !0 } else { 0 };
                for (c, &x) in q.iter().enumerate() {
                    let v = x ^ flip;
                    p.changed[c] |= v != 0;
                    p.h[c].0 = mix(p.h[c].0 ^ v);
                    p.h[c].1 = mix(p.h[c].1.wrapping_add(v ^ 0xA5A5_A5A5_5A5A_5A5A));
                }
            }
        });
        if !(step - warmup + 1).is_multiple_of(BLOCK as usize) {
            return Flow::Go;
        }
        // The end of a round: fold the columns into the keys.
        rounds += 1;
        let comb: Vec<((u64, u64), bool)> = map_range(nr, |r| {
            let mut k = key[r];
            let mut ch = changed_any[r];
            for c in 0..COLUMNS {
                k.0 = mix(k.0 ^ per[r].h[c].0);
                k.1 = mix(k.1.wrapping_add(per[r].h[c].1));
                ch |= per[r].changed[c];
            }
            (k, ch)
        });
        for (r, (k, ch)) in comb.into_iter().enumerate() {
            key[r] = k;
            changed_any[r] = ch;
        }
        for p in &mut per {
            p.h = [(0, 0); COLUMNS];
            p.changed = [false; COLUMNS];
        }
        let now = (
            count(&key, &changed_any),
            changed_any.iter().filter(|&&c| !c).count(),
        );
        if now == prev {
            stable += 1;
        } else {
            stable = 0;
        }
        prev = now;
        if stable < STABLE && rounds < MAX_ROUNDS {
            Flow::Go
        } else {
            Flow::Stop
        }
    });
    if let Err(e) = r {
        panic!("simulation: {e}");
    }
    Candidates {
        reference: per.iter().map(|p| p.reference).collect(),
        constant: changed_any.iter().map(|&c| !c).collect(),
        key,
        rounds,
        steps: u64::from(WARMUP) + u64::from(rounds) * u64::from(BLOCK),
    }
}

/// The number of distinct keys among the registers that changed.
fn count(key: &[(u64, u64)], changed: &[bool]) -> usize {
    let mut v: Vec<(u64, u64)> = key
        .iter()
        .zip(changed)
        .filter(|(_, c)| **c)
        .map(|(k, _)| *k)
        .collect();
    v.sort_unstable();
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
        let mut rng = Rng::new(case, "regcorr-sim-test", TaskKey(case));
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
        let one = run_at(1, || candidates(&m, 3)).unwrap_or_else(|e| panic!("{}", e.message));
        for threads in [4, 16] {
            let n =
                run_at(threads, || candidates(&m, 3)).unwrap_or_else(|e| panic!("{}", e.message));
            assert_eq!(n, one, "threads {threads}");
        }
    }
}
