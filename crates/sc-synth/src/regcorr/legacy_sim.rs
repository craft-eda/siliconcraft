//! Candidate classes by sequential random simulation.
//!
//! This is the simulation that van Eijk uses to partition the signals before the fixed point
//! (a sequential simulation of the circuit with random input vectors; two signals that differ in
//! one step are not related \[@vaneijk00, section V\]) and the first step of signal correspondence
//! of Mishchenko et al. \[@mishchenko08, Fig. 3.2, `randomSimulation`\]. The signals are
//! normalised by their value at a reference point so that a signal and its complement fall into
//! one class \[@vaneijk00, section III\].
//!
//! - A column is 64 lanes (one `u64` per node) with its own random inputs; `COLUMNS` columns run
//!   in parallel, each with a table of one word per node, so the memory of the simulation is
//!   `COLUMNS * nodes * 8` bytes plus one hash per register and column of a round.
//! - A round is `BLOCK` steps. The key of a register is folded over the rounds; a round that
//!   leaves the number of classes (and of constant candidates) as it was is a stable round, and
//!   the simulation stops after `STABLE` stable rounds in a row or at `MAX_ROUNDS`. The papers
//!   give no pattern count, so the stop rule is ours: the work is bounded by
//!   `MAX_ROUNDS * BLOCK * COLUMNS * nodes` word operations, and a candidate that survives is
//!   proved by the induction, never taken from the simulation.
//! - The start state of a flop is its set or reset value, else 0 (a register without a reset
//!   has a free start, so any start is a start of the design). `WARMUP` steps are run before the
//!   reference point, so neither the start state nor the transient is sampled: a register that
//!   depends on registers that first settle at step k (two registers that start equal and are
//!   opposite from step 1 on, and a register that reads both) settles by step k + 1, and a
//!   relation is a candidate only if it holds from the reference point on. `WARMUP` is ours, not
//!   the papers'; a dependency chain longer than it is not found (the induction is the only
//!   judge, so this costs candidates, never correctness).
//! - Serial parts: the combination of the column hashes is a parallel map over registers; the
//!   sort that counts the classes of a round is one sort of `registers` keys (small against a
//!   round of simulation, which is `nodes * BLOCK * COLUMNS`).

use sc_kernel::map_range;

use super::model::{Ctrl, Kind, Ll, Model};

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

const fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// What the simulation found.
#[derive(Clone, Debug)]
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

struct Column {
    state: Vec<u64>,
    vals: Vec<u64>,
    step: u64,
}

fn lit_val(vals: &[u64], l: Ll) -> u64 {
    let v = vals[l.node()];
    if l.neg() { !v } else { v }
}

fn ctrl_val(vals: &[u64], c: Ctrl) -> Option<(u64, bool)> {
    c.map(|(l, sets)| (lit_val(vals, l), sets))
}

/// Runs one step of a column: draws the free sources, evaluates the gates and loads the next
/// state of every flop (asynchronous control, then synchronous control, then enable).
fn advance(m: &Model, col: &mut Column, seed: u64, c: usize) {
    let step = col.step;
    col.step += 1;
    let base = mix(seed ^ mix(step.wrapping_add(1)) ^ mix((c as u64) << 32 | 0x5eed));
    for k in 0..m.kind.len() {
        col.vals[k] = match m.kind[k] {
            Kind::Const => 0,
            Kind::Free => mix(base ^ (k as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)),
            Kind::Reg => col.state[m.reg_of[k] as usize],
            _ => col.vals[k],
        };
    }
    for &g in &m.order {
        let g = g as usize;
        let [a, b] = m.fan[g];
        let (x, y) = (lit_val(&col.vals, a), lit_val(&col.vals, b));
        col.vals[g] = if m.kind[g] == Kind::And { x & y } else { x ^ y };
    }
    for (r, reg) in m.regs.iter().enumerate() {
        let q = col.state[r];
        let d = lit_val(&col.vals, reg.d);
        let mut next = match reg.en {
            Some(e) => {
                let e = lit_val(&col.vals, e);
                (e & d) | (!e & q)
            }
            None => d,
        };
        for c in [reg.sync, reg.asynch] {
            if let Some((a, sets)) = ctrl_val(&col.vals, c) {
                next = (a & if sets { !0 } else { 0 }) | (!a & next);
            }
        }
        col.state[r] = next;
    }
}

struct RoundOut {
    h: Vec<(u64, u64)>,
    changed: Vec<bool>,
}

/// Runs the simulation of module `m` and returns its candidate classes.
pub(super) fn candidates(m: &Model, seed: u64) -> Candidates {
    let nr = m.regs.len();
    let mut cols: Vec<Column> = (0..COLUMNS)
        .map(|_| Column {
            state: m
                .regs
                .iter()
                .map(|r| if r.start() { !0 } else { 0 })
                .collect(),
            vals: vec![0; m.kind.len()],
            step: 0,
        })
        .collect();
    // The steps before the reference point.
    let cols_ref = &mut cols;
    run_columns(cols_ref, |c, col| {
        for _ in 0..WARMUP {
            advance(m, col, seed, c);
        }
    });
    let reference: Vec<bool> = (0..nr).map(|r| cols[0].state[r] & 1 == 1).collect();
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
    while stable < STABLE && rounds < MAX_ROUNDS {
        rounds += 1;
        let reference_ref = &reference;
        let outs: Vec<RoundOut> =
            run_columns_collect(&mut cols, |c, col| round(m, col, seed, c, reference_ref));
        let comb: Vec<((u64, u64), bool)> = map_range(nr, |r| {
            let mut k = key[r];
            let mut ch = changed_any[r];
            for o in &outs {
                k.0 = mix(k.0 ^ o.h[r].0);
                k.1 = mix(k.1.wrapping_add(o.h[r].1));
                ch |= o.changed[r];
            }
            (k, ch)
        });
        for (r, (k, ch)) in comb.into_iter().enumerate() {
            key[r] = k;
            changed_any[r] = ch;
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
    }
    Candidates {
        reference,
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

fn round(m: &Model, col: &mut Column, seed: u64, c: usize, reference: &[bool]) -> RoundOut {
    let nr = m.regs.len();
    let mut h = vec![(0u64, 0u64); nr];
    let mut changed = vec![false; nr];
    for _ in 0..BLOCK {
        for r in 0..nr {
            let v = col.state[r] ^ if reference[r] { !0 } else { 0 };
            changed[r] |= v != 0;
            h[r].0 = mix(h[r].0 ^ v);
            h[r].1 = mix(h[r].1.wrapping_add(v ^ 0xA5A5_A5A5_5A5A_5A5A));
        }
        advance(m, col, seed, c);
    }
    RoundOut { h, changed }
}

/// Runs `f` on every column, in parallel (one task per column).
fn run_columns(cols: &mut [Column], f: impl Fn(usize, &mut Column) + Sync) {
    let _ = run_columns_collect(cols, |c, col| f(c, col));
}

fn run_columns_collect<R: Send>(
    cols: &mut [Column],
    f: impl Fn(usize, &mut Column) -> R + Sync,
) -> Vec<R> {
    use std::sync::Mutex;
    let cells: Vec<Mutex<&mut Column>> = cols.iter_mut().map(Mutex::new).collect();
    map_range(cells.len(), |c| {
        let mut g = cells[c]
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(c, &mut g)
    })
}
