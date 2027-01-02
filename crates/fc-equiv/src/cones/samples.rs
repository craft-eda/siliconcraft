//! Runs of the netlist from reset, with the resets active in the reset phase and inactive after it, in
//! which gold follows the netlist: what each register bit did ([`beside`]), for the map.
//!
//! The runs are untrusted: their results are guesses of the map.

use std::cmp::Reverse;
use std::collections::BTreeMap;

use craft_api::diag::Diagnostic;
use craft_kernel::try_map;
use craft_model::step::Step;
use craft_model_aig::aig::Node;
use craft_model_aig::{Aig, Init, Lit};

use super::graph::mix;
use super::map::RegisterMap;
use super::program::Part;
use super::report::name_of;
use super::view::Word;

/// The steps after the reset phase, a value of our own.
const STEPS: u32 = 64;

/// What a register bit did in the samples.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Bit {
    /// A hash of its values relative to the first one.
    pub(super) shape: u64,
    /// Its first value.
    pub(super) first: bool,
    /// Whether it ever had another value.
    pub(super) changes: bool,
}

/// What every register bit did, by latch.
#[derive(Clone, Debug, Default)]
pub(super) struct Trail(Vec<Option<Bit>>);

impl Trail {
    /// The samples of the register bit of variable `v`; `None` without a sample.
    pub(super) fn of(&self, aig: &Aig, v: u32) -> Option<Bit> {
        match aig.node(v) {
            Some(Node::Latch(id)) => *self.0.get(id.index())?,
            _ => None,
        }
    }

    /// Adds one word of values of each register bit; `word` gives them by latch.
    fn add(&mut self, latch: usize, word: u64) {
        let b = self.0[latch].get_or_insert(Bit {
            shape: 0,
            first: word & 1 == 1,
            changes: false,
        });
        let x = if b.first { !word } else { word };
        b.changes |= x != 0;
        b.shape = mix(b.shape.rotate_left(5) ^ x);
    }
}

/// The words of 64 runs that [`beside`] takes.
const WORDS_BESIDE: u64 = 4;

/// The times that [`beside`] runs at most.
const PASSES: u32 = 8;

/// The other values that are tried for the bits that an undefined value reached. One finds what an
/// enable of two such bits lets through only with luck.
const ALTERNATIVES: usize = 24;

/// The open gold bits after one step, 64 runs in a word.
struct Row {
    /// The word of runs and the step: the place of the flops in [`Lockstep::flops`].
    at: (usize, usize),
    /// Their next values.
    gold: Vec<u64>,
    /// The runs in which an undefined value reached them.
    loose: Vec<u64>,
}

/// The flop that an open gold bit follows, by position in [`Step::imp`], and whether it is the
/// complement.
type Follows = Vec<Option<(usize, bool)>>;

/// What every flop, and every gold register bit in `open`, did in runs of the netlist from reset
/// in which the gold register bits with an entry follow the netlist.
///
/// On its own registers a gold bit goes its own way after the first undefined value that reaches a
/// control register, and then agrees with no flop that stands for it. An open bit that an undefined
/// value reached is compared with the flops where none did, and follows one that agrees in the
/// next pass: one of its own register, else the one whose name ends most alike. That gives the bits that read it their values,
/// so it goes on until no bit changes its flop.
///
/// Each word is a task. The netlist reads no register bit of gold, so its flops do the same in every pass, and they
/// run once. Cost: one evaluation of the logic of the netlist for each step and word, and at most
/// [`PASSES`] passes, each with one evaluation of the logic of the open bits for each step and word and
/// [`ALTERNATIVES`] more after an undefined value was stored. Memory: 8 bytes for each flop, step and word, and
/// for each thread of at most [`WORDS_BESIDE`] the live values of the logic of the netlist ([`Part`]), then 25
/// times those of the logic of the open bits.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn beside(
    step: &Step,
    map: &RegisterMap,
    open: &[usize],
    reset_steps: u32,
    seed: u64,
) -> Result<Trail, Diagnostic> {
    let lockstep = Lockstep::new(step, map, open, reset_steps, seed)?;
    let mut follows: Follows = vec![None; open.len()];
    let mut rows = lockstep.rows(&follows)?;
    for _ in 1..PASSES {
        let new = try_map(open, |i, _| Ok(lockstep.flop_of(&rows, i, follows[i])))?;
        if new == follows {
            break;
        }
        follows = new;
        rows = lockstep.rows(&follows)?;
    }
    let mut trail = Trail(vec![None; step.aig.latches().len()]);
    let place = |v: u32| match step.aig.node(v) {
        Some(Node::Latch(id)) => Some(id.index()),
        _ => None,
    };
    for r in rows {
        let imp = lockstep.after(&r);
        let bits = follows.iter().zip(&r.gold);
        let bits = bits.map(|(f, own)| f.map_or(*own, |f| followed(imp, f)));
        let bits = open.iter().map(|k| step.gold[*k].latch.var()).zip(bits);
        let flops = step.imp.iter().map(|l| l.var()).zip(imp.iter().copied());
        for (v, x) in flops.chain(bits) {
            if let Some(k) = place(v) {
                trail.add(k, x);
            }
        }
    }
    Ok(trail)
}

fn followed(imp: &[u64], (flop, not): (usize, bool)) -> u64 {
    if not { !imp[flop] } else { imp[flop] }
}

/// The runs of [`beside`].
struct Lockstep<'a> {
    step: &'a Step,
    map: &'a RegisterMap,
    open: &'a [usize],
    reset_steps: u32,
    seed: u64,
    /// The logic of the open bits: the next value of each and where it is undefined.
    logic: Part,
    /// For each word the flops of the netlist before each step, and after the last one.
    flops: Vec<Vec<Vec<u64>>>,
    /// The position of each flop by variable plus 1, 0 for another variable.
    at: Vec<u32>,
    /// The position of each open bit in `open`.
    open_at: BTreeMap<usize, usize>,
}

impl<'a> Lockstep<'a> {
    fn new(
        step: &'a Step,
        map: &'a RegisterMap,
        open: &'a [usize],
        reset_steps: u32,
        seed: u64,
    ) -> Result<Lockstep<'a>, Diagnostic> {
        let own = open.iter().map(|k| &step.gold[*k]);
        let own = own.flat_map(|g| [g.next, g.undefined]);
        let mut at = vec![0u32; step.aig.num_vars() as usize + 1];
        for (l, k) in step.imp.iter().zip(1..) {
            at[l.var() as usize] = k;
        }
        let mut out = Lockstep {
            step,
            map,
            open,
            reset_steps,
            seed,
            logic: Part::new(step, own),
            flops: Vec::new(),
            at,
            open_at: open.iter().copied().zip(0..).collect(),
        };
        let next = |l: &Lit| step.next_of(l.var()).unwrap_or(Lit::FALSE);
        let logic = Part::new(step, step.imp.iter().map(next));
        let words: Vec<u64> = (0..WORDS_BESIDE).collect();
        out.flops = try_map(&words, |_, w| {
            let salt = out.salt(*w);
            let mut rows: Vec<Vec<u64>> = Vec::new();
            rows.push(step.imp.iter().map(|l| out.start(l.var(), salt)).collect());
            for t in 0..STEPS + reset_steps {
                let next = {
                    let imp = rows.last().map(Vec::as_slice).unwrap_or_default();
                    out.values(&logic, (salt, t), imp, &[])
                };
                rows.push(next);
            }
            Ok(rows)
        })?;
        Ok(out)
    }

    /// What names the random values of word `w`.
    fn salt(&self, w: u64) -> u64 {
        mix(self.seed ^ 0x6265_7369_6465 ^ (w << 48))
    }

    /// The flops of the netlist after the step of `r`.
    fn after(&self, r: &Row) -> &[u64] {
        &self.flops[r.at.0][r.at.1 + 1]
    }

    /// The values of the roots of `logic` in step `t` of the runs with `salt`: the flops at `imp`, the
    /// open bits at `gold`.
    fn values(&self, logic: &Part, (salt, t): (u64, u32), imp: &[u64], gold: &[u64]) -> Vec<u64> {
        let now = mix(salt ^ u64::from(t + 1));
        let flop = |v: u32| (self.at[v as usize] as usize).checked_sub(1);
        logic.run(&mut Word, &mut |_, v| {
            if let Some(k) = flop(v) {
                return imp[k];
            }
            if let Some(k) = self.map.bit(v) {
                return match self.map.stands_for(v) {
                    Some(l) if l.is_const() => u64::from(l == Lit::TRUE).wrapping_neg(),
                    Some(l) => flop(l.var()).map_or(0, |k| followed(imp, (k, l.is_negated()))),
                    None => self.open_at.get(&k).map_or(0, |i| gold[*i]),
                };
            }
            match self.step.resets.iter().find(|r| r.2.var() == v) {
                Some(r) if (t < self.reset_steps) == r.1 => u64::MAX,
                Some(_) => 0,
                // Every clock has its edge in each step of the phase, and any of them after it.
                None if t < self.reset_steps
                    && self.step.ticks.iter().any(|t| t.input.var() == v) =>
                {
                    u64::MAX
                }
                None => mix(now ^ mix(u64::from(v))),
            }
        })
    }

    /// The value of a latch at the start.
    fn start(&self, v: u32, salt: u64) -> u64 {
        match self.step.aig.node(v) {
            Some(Node::Latch(id)) => match self.step.aig.latch(id).map(|l| l.init) {
                Some(Init::Zero) => 0,
                Some(Init::One) => u64::MAX,
                _ => mix(salt ^ mix(u64::from(v))),
            },
            _ => 0,
        }
    }

    /// One pass: the open bits after each step that the reset phase leaves, word by word.
    fn rows(&self, follows: &Follows) -> Result<Vec<Row>, Diagnostic> {
        let step = self.step;
        let words: Vec<u64> = (0..WORDS_BESIDE).collect();
        let runs = try_map(&words, |_, w| {
            let salt = self.salt(*w);
            let word = usize::try_from(*w).unwrap_or(0);
            let start = |l: Lit| self.start(l.var(), salt);
            let latches = self.open.iter().map(|k| step.gold[*k].latch);
            let mut gold: Vec<u64> = latches.map(start).collect();
            // Where an undefined value reached an open bit. The same runs with the other value there,
            // in all these bits and in some halves of them, show what it reaches in the next step.
            let mut loose = vec![0u64; gold.len()];
            let mut rows = Vec::new();
            for (t, at) in (0..STEPS + self.reset_steps).zip(0..) {
                let [imp, after] = [at, at + 1].map(|k| self.flops[word][k].as_slice());
                // For each open bit its next value and where it is undefined.
                let vals = self.values(&self.logic, (salt, t), imp, &gold);
                let half =
                    |k: usize| mix(salt ^ mix(0x6861_6c66 << 32 | (k as u64) << 16 | u64::from(t)));
                let others: [_; ALTERNATIVES] = std::array::from_fn(|k| {
                    loose.iter().any(|x| *x != 0).then(|| {
                        let flip = |i: u64| if k == 0 { u64::MAX } else { mix(half(k) ^ i) };
                        let bits = gold.iter().zip(&loose).zip(0..);
                        let other = bits.map(|((x, l), i)| x ^ (l & flip(i)));
                        self.values(&self.logic, (salt, t), imp, &other.collect::<Vec<u64>>())
                    })
                });
                let reaches = |i: usize| {
                    let others = others.iter().flatten();
                    others.fold(vals[2 * i + 1], |u, other| {
                        u | other[2 * i + 1] | (vals[2 * i] ^ other[2 * i])
                    })
                };
                let row = Row {
                    at: (word, at),
                    gold: (0..self.open.len()).map(|i| vals[2 * i]).collect(),
                    loose: (0..self.open.len()).map(reaches).collect(),
                };
                for (i, f) in follows.iter().enumerate() {
                    gold[i] = f.map_or(row.gold[i], |f| followed(after, f));
                    loose[i] = if f.is_some() { 0 } else { row.loose[i] };
                }
                if t + 1 >= self.reset_steps {
                    rows.push(row);
                }
            }
            Ok(rows)
        })?;
        Ok(runs.into_iter().flatten().collect())
    }

    /// The flop that open bit `i` follows in the next pass: `now`, as long as it agrees. None for a
    /// bit that no undefined value reached or that never changed elsewhere.
    fn flop_of(&self, rows: &[Row], i: usize, now: Option<(usize, bool)>) -> Option<(usize, bool)> {
        let agrees = |&(f, not): &(usize, bool)| {
            let differs =
                |r: &Row| (followed(self.after(r), (f, not)) ^ r.gold[i]) & !r.loose[i] != 0;
            !rows.iter().any(differs)
        };
        if let Some(f) = now.filter(agrees) {
            return Some(f);
        }
        let moves = |not: u64| rows.iter().any(|r| (r.gold[i] ^ not) & !r.loose[i] != 0);
        if rows.iter().all(|r| r.loose[i] == 0) || !moves(0) || !moves(u64::MAX) {
            return None;
        }
        let either = |f: usize| [(f, false), (f, true)].into_iter().find(agrees);
        let near = self.map.near(self.step, self.open[i]).into_iter();
        let mut near = near.filter_map(|v| (self.at[v as usize] as usize).checked_sub(1));
        near.find_map(either).or_else(|| {
            // Several can agree: the one whose name ends most alike, as bits of one place do.
            let own = name_of(self.step, self.step.gold[self.open[i]].latch.var());
            let alike = |f: usize| {
                let name = name_of(self.step, self.step.imp[f].var());
                let ends = own.bytes().rev().zip(name.bytes().rev());
                ends.take_while(|(a, b)| a == b).count()
            };
            let all = (0..self.step.imp.len()).filter_map(either);
            all.min_by_key(|(f, _)| (Reverse(alike(*f)), *f))
        })
    }
}
