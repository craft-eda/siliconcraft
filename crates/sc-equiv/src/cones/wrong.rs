//! Wrong entries of the register map: which lines of the record and which name pairs to leave out.
//!
//! An entry is a guess, and a wrong one costs the proof of everything that reads it. So a run that does not
//! prove all looks for wrong ones, and the whole check starts again without them: the result
//! is that of a run that never had them. Three ways find them, the cheap and certain one first:
//!
//! 1. **Gold alone.** A line of the record is a statement about the register bits of gold after the
//!    reset phase. A run of gold from reset in which it is not true refutes it, whatever the netlist
//!    is ([`refuted`]). An undefined value is unknown there and refutes nothing.
//! 2. **Another entry.** The entries of the register bits whose claims fail first are taken out, and
//!    the samples look for others. When more compared bits are proved with these, or fewer claims fail,
//!    the old ones were wrong ([`Without::blame`]).
//! 3. **Flops.** The entry of a flop that a round took back, when all is proved without it
//!    ([`of_flops`]).
//!
//! Nothing here is trusted: what is left out is a guess that is not made.
//!
//! Cost: nothing in a run that proves all and takes no entry back. Otherwise the simulation of [`refuted`], a task
//! for each word, one search for other entries with the claims that read them, and at most
//! [`STARTS_AGAIN`] checks more for the lines and as many for the names. Memory: 16 bytes for each variable of gold and thread.

use std::collections::BTreeSet;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::{Init, Lit};
use sc_equiv_model::step::Step;
use sc_equiv_search::record::Record;
use sc_kernel::try_map;

use super::graph::mix;
use super::map::{Line, RegisterMap, Source};
use super::report::name_of;
use super::view::{Logic, get, reached, run};

/// The words of 64 runs of gold, and their steps after the reset phase.
const WORDS: u64 = 16;
const STEPS: u32 = 64;

/// The times that the check starts again without some lines of the record, and without some names.
const STARTS_AGAIN: u32 = 2;

/// What is left out of the register map.
#[derive(Clone, PartialEq, Eq, Default, Debug)]
pub(super) struct Without {
    /// The entries of the record, by position.
    pub(super) lines: BTreeSet<usize>,
    /// The gold register bits whose name is not used, by position.
    pub(super) names: BTreeSet<usize>,
    /// The times that each of them has grown.
    starts: [u32; 2],
}

/// Values of 64 runs that are 0, 1 or unknown: the runs in which it is 1, and those in which it is 0.
struct Known;

impl Logic for Known {
    type V = (u64, u64);
    fn constant(&mut self, one: bool) -> (u64, u64) {
        if one { (u64::MAX, 0) } else { (0, u64::MAX) }
    }
    fn not(&self, v: &(u64, u64)) -> (u64, u64) {
        (v.1, v.0)
    }
    fn and(&mut self, a: &(u64, u64), b: &(u64, u64)) -> (u64, u64) {
        (a.0 & b.0, a.1 | b.1)
    }
}

/// The lines, by position in the record, that a run of gold from reset refutes.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn refuted(
    step: &Step,
    lines: &[Line],
    reset_steps: u32,
    seed: u64,
) -> Result<BTreeSet<usize>, Diagnostic> {
    if lines.is_empty() {
        return Ok(BTreeSet::new());
    }
    let mut bit = vec![0u32; step.aig.num_vars() as usize + 1];
    for (g, k) in step.gold.iter().zip(1..) {
        bit[g.latch.var() as usize] = k;
    }
    let undefined: BTreeSet<u32> = step.undefined.iter().map(|l| l.var()).collect();
    let live = reached(step, step.gold.iter().flat_map(|g| [g.next, g.undefined]));
    let words: Vec<u64> = (0..WORDS).collect();
    let found = try_map(&words, |_, w| {
        let salt = mix(seed ^ 0x7265_636f_7264 ^ (w << 48));
        let start = |i: Init| match i {
            Init::Zero => (0, u64::MAX),
            Init::One => (u64::MAX, 0),
            Init::Free => (0, 0),
        };
        let mut state: Vec<(u64, u64)> = step.gold.iter().map(|g| start(g.start)).collect();
        let mut wrong = BTreeSet::new();
        for t in 0..=reset_steps + STEPS {
            if t >= reset_steps {
                let of = |l: Lit| {
                    let k = (bit[l.var() as usize] as usize).checked_sub(1);
                    let v = k.map_or((0, u64::MAX), |k| state[k]);
                    if l.is_negated() { (v.1, v.0) } else { v }
                };
                let differ = |l: &&Line| {
                    let (a, b) = (of(l.a), of(l.b));
                    (a.0 & b.1) | (a.1 & b.0) != 0
                };
                wrong.extend(lines.iter().filter(differ).map(|l| l.at));
            }
            // In every other word the inputs keep their values for some steps.
            let at = if w % 2 == 0 { t } else { t / 8 };
            let now = mix(salt ^ u64::from(at));
            let vals = run(step, &live, &mut Known, &mut |_, v| {
                if let Some(k) = (bit[v as usize] as usize).checked_sub(1) {
                    return state[k];
                }
                if undefined.contains(&v) {
                    return (0, 0);
                }
                let x = match step.resets.iter().find(|r| r.2.var() == v) {
                    Some(r) if (t < reset_steps) == r.1 => u64::MAX,
                    Some(_) => 0,
                    None => mix(now ^ mix(u64::from(v))),
                };
                (x, !x)
            });
            let next = step.gold.iter().map(|g| {
                let (n, u) = (get(&Known, &vals, g.next), get(&Known, &vals, g.undefined));
                (n.0 & u.1, n.1 & u.1)
            });
            state = next.collect();
        }
        Ok(wrong)
    })?;
    Ok(found.into_iter().flatten().collect())
}

/// What stands for `l`, a gold register bit or a constant.
fn stands(map: &RegisterMap, l: Lit) -> Option<Lit> {
    if l.is_const() {
        return Some(l);
    }
    let to = map.stands_for(l.var())?;
    Some(if l.is_negated() { !to } else { to })
}

/// The lines that relate one of the flops `gone`, whose entries did not hold, to one that is none of them
/// or to a constant, by position in the record.
pub(super) fn of_flops(lines: &[Line], map: &RegisterMap, gone: &BTreeSet<u32>) -> BTreeSet<usize> {
    let is_gone = |l: Lit| stands(map, l).map(|to| gone.contains(&to.var()));
    let differ = |l: &&Line| matches!((is_gone(l.a), is_gone(l.b)), (Some(a), Some(b)) if a != b);
    lines.iter().filter(differ).map(|l| l.at).collect()
}

fn grow(of: &mut BTreeSet<usize>, starts: &mut u32, more: &BTreeSet<usize>) -> bool {
    if *starts == STARTS_AGAIN || more.is_subset(of) {
        return false;
    }
    *starts += 1;
    of.extend(more);
    true
}

impl Without {
    /// Whether more can be left out.
    pub(super) fn can_grow(&self) -> bool {
        self.starts.iter().any(|n| *n < STARTS_AGAIN)
    }

    /// Leaves out more. `false` when it is nothing new, or when the check has started again too often.
    pub(super) fn leave_out_lines(&mut self, more: &BTreeSet<usize>) -> bool {
        grow(&mut self.lines, &mut self.starts[0], more)
    }

    fn leave_out_names(&mut self, more: &BTreeSet<usize>) -> bool {
        grow(&mut self.names, &mut self.starts[1], more)
    }

    /// Leaves out what gave the bits `taken` their entries in `old`, and what gave the flops `flops`
    /// theirs: each line of the record that `new` does not agree with. When no line is at fault, the names
    /// of the bits that have another entry in `new`, and those of all that have none there when no bit
    /// has another one. `false` as in [`Without::leave_out_lines`].
    pub(super) fn blame(
        &mut self,
        lines: &[Line],
        (old, new): (&RegisterMap, &RegisterMap),
        (taken, flops): (&BTreeSet<usize>, &BTreeSet<u32>),
    ) -> bool {
        let to = |m: &RegisterMap, k: usize| m.entry(k).map(|e| e.to);
        let changed = |k: &&usize| to(old, **k) != to(new, **k);
        let changed: BTreeSet<usize> = taken.iter().filter(changed).copied().collect();
        let is_changed = |l: Lit| new.bit(l.var()).is_some_and(|k| changed.contains(&k));
        // A line without an entry on both sides changed nothing.
        let is_wrong = |l: &&Line| {
            (is_changed(l.a) || is_changed(l.b)) && stands(new, l.a) != stands(new, l.b)
        };
        let mut wrong: BTreeSet<usize> = lines.iter().filter(is_wrong).map(|l| l.at).collect();
        wrong.extend(of_flops(lines, new, flops));
        if !wrong.is_empty() {
            return self.leave_out_lines(&wrong);
        }
        let by_name = |k: &usize| old.named(*k).is_some_and(|e| e.source == Source::Name);
        let (some, none): (BTreeSet<usize>, BTreeSet<usize>) = { changed.into_iter() }
            .filter(by_name)
            .partition(|k| new.entry(*k).is_some());
        self.leave_out_names(if some.is_empty() { &none } else { &some })
    }

    /// What is left out, for a reader: the lines of the record, then the names.
    pub(super) fn describe(&self, step: &Step, record: Option<&Record>) -> Vec<String> {
        let lines = self.lines.iter();
        let lines = lines.filter_map(|k| Some(format!("`{}`", record?.entries.get(*k)?)));
        let names = self.names.iter().map(|k| {
            let bit = name_of(step, step.gold[*k].latch.var());
            format!("the name of `{bit}`")
        });
        lines.chain(names).collect()
    }
}
