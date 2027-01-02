//! Input values that gold asks for, for the runs of the search for a difference ([`super::hunt`]).
//!
//! Random inputs seldom make the values that a design compares with, such as the opcodes of a processor
//! or the state of a protocol. They are read off the graph of gold:
//!
//! 1. **Conditions.** A tree of ANDs over several signals is a condition: the comparison of a word
//!    with a constant is one, and so is the label of a `case`. What gates it on all ways to a register or
//!    an output is a part of it, such as the opcode around the function code of an instruction.
//! 2. **Backtrace.** The signals of a condition are followed back to the inputs, as test generation
//!    does it (\[@goel81\]): an AND that has to be 1 needs both operands, and one that has to be 0
//!    one of them. A signal that is an operand of many of these choices is the select of a multiplexer
//!    in front of the whole word. One of its values is taken, and what makes it so is not asked. A
//!    register needs its value one step earlier.
//! 3. **Codes.** A condition over parities of inputs is a check of an error code. It gives each check bit
//!    as the parity of others, so that a run can make a word of the code from any data.
//!
//! What comes out is a set of input bits with their values, and no promise: the selects may not be
//! what the backtrace took. The runs that use them decide.
//!
//! Cost: each condition is a task with at most [`TRIES`] times [`EXPANDED`] sets of signals of at most
//! [`MOST`]. The list of the conditions and their gates are serial: a few visits of each gate of gold.

use std::collections::{BTreeMap, BTreeSet};

use craft_api::diag::Diagnostic;
use craft_kernel::try_map;
use craft_model::step::Step;
use craft_model_aig::Lit;
use craft_model_aig::aig::Node;

use super::graph::mix;

/// The signals of a condition, and of a set on the way back.
const LEAST: usize = 3;
const GATES: usize = 12;

/// The conditions that are looked at, those with the most readers.
const CONDITIONS: usize = 1 << 14;
const SIGNALS: usize = 64;

/// The signals that are needed in one step at most, the sets of values that come out, and the parities that
/// are looked at.
const MOST: usize = 2048;
const SETS: usize = 1 << 14;
const PARITIES: usize = 1 << 12;

/// The conditions of one task.
const CHUNK: usize = 1 << 12;

/// The times that a condition is followed back, the sets that one try is followed through, and the register
/// steps.
const TRIES: u64 = 4;
const EXPANDED: u64 = 128;
const BACK: u32 = 8;

/// The same for [`Way::Exact`], which asks for more.
const EXACT_CONDITIONS: usize = 1 << 13;
const EXACT_EXPANDED: u64 = 512;

/// How far a condition is followed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Way {
    /// The value of a select is taken for granted. For runs of many steps, in which other values make it so.
    Granted,
    /// What makes a select so is asked too, and one operand of each choice that is left. So the values
    /// make the condition 1 in this very step. For one step in which every register bit is an input.
    Exact,
}

/// Values of some inputs, by position.
pub(super) type Values = Vec<(usize, bool)>;

/// What has to hold in one step, and what is taken for granted.
#[derive(Clone, Default)]
struct Needs {
    /// The value of each variable that is needed, or taken for granted.
    value: BTreeMap<u32, bool>,
    /// One of the two literals has to be 1.
    either: Vec<(Lit, Lit)>,
    /// The needed register bits and inputs.
    ends: Vec<Lit>,
}

impl Needs {
    fn known(&self, l: Lit) -> Option<bool> {
        if l.is_const() {
            return Some(l == Lit::TRUE);
        }
        self.value.get(&l.var()).map(|v| *v != l.is_negated())
    }

    /// The value of `l`, also when one of its operands gives it.
    fn of(&self, step: &Step, l: Lit) -> Option<bool> {
        self.known(l).or_else(|| {
            let Some(Node::And(a, b)) = step.aig.node(l.var()) else {
                return None;
            };
            let zero = self.known(a) == Some(false) || self.known(b) == Some(false);
            zero.then_some(l.is_negated())
        })
    }

    /// Needs `todo` to be 1 too, with all that follows from it. `false` when that cannot be.
    fn need(&mut self, step: &Step, mut todo: Vec<Lit>) -> bool {
        loop {
            while let Some(l) = todo.pop() {
                match self.known(l) {
                    Some(true) => continue,
                    Some(false) => return false,
                    None => _ = self.value.insert(l.var(), !l.is_negated()),
                }
                match step.aig.node(l.var()) {
                    Some(Node::And(a, b)) if l.is_negated() => self.either.push((!a, !b)),
                    Some(Node::And(a, b)) => todo.extend([a, b]),
                    _ => self.ends.push(l),
                }
            }
            let all = std::mem::take(&mut self.either);
            for (a, b) in all {
                match (self.of(step, a), self.of(step, b)) {
                    (Some(true), _) | (_, Some(true)) => {}
                    (Some(false), _) => todo.push(b),
                    (_, Some(false)) => todo.push(a),
                    (None, None) => self.either.push((a, b)),
                }
            }
            if todo.is_empty() {
                return true;
            }
            if self.value.len() > MOST {
                return false;
            }
        }
    }

    /// The variable that the most choices have in common, if several do.
    fn select(&self, step: &Step) -> Option<u32> {
        let mut count: BTreeMap<u32, usize> = BTreeMap::new();
        for (a, b) in &self.either {
            let mut of: BTreeSet<u32> = BTreeSet::new();
            for l in [*a, *b] {
                of.insert(l.var());
                if let Some(Node::And(a, b)) = step.aig.node(l.var())
                    && !l.is_negated()
                {
                    of.extend(
                        [a.var(), b.var()]
                            .iter()
                            .filter(|v| !self.value.contains_key(v)),
                    );
                }
            }
            for v in of {
                *count.entry(v).or_default() += 1;
            }
        }
        let best = count
            .iter()
            .max_by_key(|(v, n)| (**n, std::cmp::Reverse(**v)))?;
        (*best.1 > 1).then_some(*best.0)
    }
}

/// The signals of the AND tree below `v`, with a parity as one of them; `None` when there are too many.
fn tree(step: &Step, v: u32) -> Option<Vec<Lit>> {
    let mut out = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut stack = vec![Lit::new(v, false)];
    while let Some(l) = stack.pop() {
        if !seen.insert((l.var(), l.is_negated())) {
            continue;
        }
        match step.aig.node(l.var()) {
            Some(Node::And(a, b)) if !l.is_negated() && differ(step, l.var()).is_none() => {
                stack.extend([a, b]);
            }
            _ => _ = out.insert((l.var(), l.is_negated())),
        }
        if out.len() + stack.len() > SIGNALS || seen.len() > 4 * SIGNALS {
            return None;
        }
    }
    Some(out.into_iter().map(|(v, n)| Lit::new(v, n)).collect())
}

/// The conditions of gold, by their variable, with their readers: ANDs that are no part of another tree, or
/// of several.
fn conditions(step: &Step) -> Vec<(u32, u32)> {
    let end = step.gold_end as usize;
    // For each variable the ANDs that have it as an operand as it is, and all other readers.
    let mut inside = vec![0u32; end + 1];
    let mut other = vec![0u32; end + 1];
    for v in 1..=step.gold_end {
        if let Some(Node::And(a, b)) = step.aig.node(v) {
            for l in [a, b] {
                if l.is_negated() {
                    other[l.var() as usize] += 1;
                } else {
                    inside[l.var() as usize] += 1;
                }
            }
        }
    }
    let roots = step.gold.iter().flat_map(|g| [g.next, g.undefined]);
    let roots = roots.chain(step.compares.iter().flat_map(|c| [c.gold, c.undefined]));
    for l in roots.filter(|l| l.var() <= step.gold_end) {
        other[l.var() as usize] += 1;
    }
    let is_root = |v: &u32| {
        let k = *v as usize;
        matches!(step.aig.node(*v), Some(Node::And(..))) && (other[k] > 0 || inside[k] > 1)
    };
    let readers = |v: u32| other[v as usize] + inside[v as usize];
    let all = (1..=step.gold_end).filter(is_root);
    all.map(|v| (readers(v), v)).collect()
}

/// For each of `list`, ascending, what has to be 1 for the variable to matter: the other operand of each
/// AND on the way to a register or a compared bit, as far as all ways have it in common.
fn gates(step: &Step, list: &[u32]) -> Vec<Vec<Lit>> {
    let mut of: Vec<Option<Vec<Lit>>> = vec![None; step.gold_end as usize + 1];
    let roots = step.gold.iter().flat_map(|g| [g.next, g.undefined]);
    let roots = roots.chain(step.compares.iter().flat_map(|c| [c.gold, c.undefined]));
    for l in roots.filter(|l| l.var() <= step.gold_end) {
        of[l.var() as usize] = Some(Vec::new());
    }
    // An AND that has to be 0 leaves open why.
    let says = |l: &Lit| {
        let is_and = matches!(step.aig.node(l.var()), Some(Node::And(..)));
        !(l.is_const() || is_and && l.is_negated())
    };
    let mut out = Vec::new();
    let mut rest = list.iter().rev().peekable();
    for v in (1..=step.gold_end).rev() {
        let own = of[v as usize].take();
        if rest.next_if(|k| **k == v).is_some() {
            out.push(own.clone().unwrap_or_default());
        }
        let (Some(own), Some(Node::And(a, b))) = (own, step.aig.node(v)) else {
            continue;
        };
        for (l, with) in [(a, b), (b, a)] {
            let to = &mut of[l.var() as usize];
            let has = |x: &Lit| *x == with || own.contains(x);
            if let Some(old) = to {
                old.retain(has);
            } else {
                let far = own.len().saturating_sub(GATES - 1);
                let all = own[far..].iter().copied().chain([with]);
                *to = Some(all.filter(says).collect());
            }
        }
    }
    out.reverse();
    out
}

/// Follows the condition `from` back to the inputs, [`TRIES`] times: each try takes another value of the
/// selects first, and ends with the first path that arrives.
fn back(step: &Step, from: &[Lit], input: &[u32], way: Way) -> Vec<Values> {
    let mut first = Needs::default();
    if !first.need(step, from.to_vec()) {
        return Vec::new();
    }
    let salt = from.iter().fold(0, |x, l| mix(x ^ u64::from(l.var())));
    let tries = match way {
        Way::Granted => TRIES,
        Way::Exact => 1,
    };
    let tries = (0..tries).flat_map(|k| back_once(step, &first, input, (mix(salt ^ k), way)));
    tries.collect()
}

/// The values that make each of `list`, literals that have to be 1 together, as [`of_gold`] finds them for the
/// conditions of gold.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn of_conditions(
    step: &Step,
    list: &[Vec<Lit>],
    input: &[u32],
) -> Result<Vec<Values>, Diagnostic> {
    let found = try_map(list, |_, l| Ok(back(step, l, input, Way::Exact)))?;
    let all: BTreeSet<Values> = found.into_iter().flatten().collect();
    Ok(all.into_iter().collect())
}

fn back_once(step: &Step, first: &Needs, input: &[u32], (salt, way): (u64, Way)) -> Vec<Values> {
    let is_reset = |v: u32| step.resets.iter().any(|r| r.2.var() == v);
    let mut out = Vec::new();
    let mut seen: BTreeSet<Vec<(u32, bool)>> = BTreeSet::new();
    // The signals that a constant decides are lost: a path that keeps more of them is better. Of equal ones
    // the newest is next, and the one with the most register steps before both.
    let width = first.ends.len() + first.either.len();
    let mut made = usize::MAX;
    let mut place = |n: &Needs, steps: u32| {
        made -= 1;
        let lost = width.saturating_sub(n.ends.len() + n.either.len());
        (BACK - steps, lost, made)
    };
    let mut todo = BTreeMap::from([(place(first, 0), (first.clone(), 0))]);
    let most = match way {
        Way::Granted => EXPANDED,
        Way::Exact => EXACT_EXPANDED,
    };
    for expanded in 0..most {
        let Some((_, (now, steps))) = todo.pop_first() else {
            break;
        };
        if let Some(s) = now.select(step) {
            let last = mix(salt ^ expanded) & 1 == 1;
            for value in [!last, last] {
                let mut next = now.clone();
                let ask = match way {
                    Way::Granted => {
                        next.value.insert(s, value);
                        Vec::new()
                    }
                    Way::Exact => vec![Lit::new(s, !value)],
                };
                if next.need(step, ask) {
                    todo.insert(place(&next, steps), (next, steps));
                }
            }
            continue;
        }
        if let (Way::Exact, Some(&(a, b))) = (way, now.either.first()) {
            for l in [a, b] {
                let mut next = now.clone();
                if next.need(step, vec![l]) {
                    todo.insert(place(&next, steps), (next, steps));
                }
            }
            continue;
        }
        let mut values = Values::new();
        let mut before = Vec::new();
        for l in now.ends.iter().filter(|l| !is_reset(l.var())) {
            if let Some(k) = (input[l.var() as usize] as usize).checked_sub(1) {
                values.push((k, !l.is_negated()));
            } else if let Some(n) = step.next_of(l.var()) {
                before.push(if l.is_negated() { !n } else { n });
            }
        }
        if values.len() >= LEAST {
            values.sort_unstable();
            out.push(values);
        }
        if way == Way::Exact {
            break;
        }
        before.sort_by_key(|l| (l.var(), l.is_negated()));
        let key = before.iter().map(|l| (l.var(), l.is_negated())).collect();
        if before.len() >= LEAST && steps < BACK && seen.insert(key) {
            let mut next = Needs::default();
            if next.need(step, before) {
                todo.insert(place(&next, steps + 1), (next, steps + 1));
            }
        }
    }
    out
}

/// The values that the conditions of gold ask for, followed back the given way. `input` has the position of
/// each input plus one, by variable. The longest sets come first.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn of_gold(step: &Step, input: &[u32], way: Way) -> Result<Vec<Values>, Diagnostic> {
    let is_word = |v: u32| tree(step, v).is_some_and(|t| t.len() >= LEAST);
    let all = conditions(step);
    let chunks: Vec<&[(u32, u32)]> = all.chunks(CHUNK).collect();
    let words = try_map(&chunks, |_, of| {
        let words = of.iter().filter(|c| is_word(c.1));
        Ok(words.copied().collect::<Vec<_>>())
    })?;
    let mut list: Vec<(u32, u32)> = words.into_iter().flatten().collect();
    list.sort_unstable_by_key(|(readers, v)| (std::cmp::Reverse(*readers), *v));
    list.truncate(match way {
        Way::Granted => CONDITIONS,
        Way::Exact => EXACT_CONDITIONS,
    });
    let mut list: Vec<u32> = list.into_iter().map(|c| c.1).collect();
    list.sort_unstable();
    let gates = gates(step, &list);
    let with = |v: u32, gates: &[Lit]| -> Option<Vec<(u32, bool)>> {
        let own = tree(step, v).filter(|t| t.len() >= LEAST)?;
        let mut all: BTreeSet<(u32, bool)> =
            own.iter().map(|l| (l.var(), l.is_negated())).collect();
        for g in gates.iter().rev() {
            let is_and = matches!(step.aig.node(g.var()), Some(Node::And(..)));
            let more = if is_and {
                tree(step, g.var())?
            } else {
                vec![*g]
            };
            if all.len() + more.len() <= SIGNALS {
                all.extend(more.iter().map(|l| (l.var(), l.is_negated())));
            }
        }
        Some(all.into_iter().collect())
    };
    let trees: BTreeSet<Vec<(u32, bool)>> = { list.iter().zip(&gates) }
        .filter_map(|(v, g)| with(*v, g))
        .collect();
    let trees: Vec<Vec<Lit>> = { trees.into_iter() }
        .map(|t| t.into_iter().map(|(v, n)| Lit::new(v, n)).collect())
        .collect();
    let found = try_map(&trees, |_, t| Ok(back(step, t, input, way)))?;
    let all: BTreeSet<Values> = found.into_iter().flatten().collect();
    longest(all.into_iter().collect())
}

/// The longest ones of `all` without those that are a part of another one.
fn longest(mut all: Vec<Values>) -> Result<Vec<Values>, Diagnostic> {
    all.sort_by_key(|v| std::cmp::Reverse(v.len()));
    all.truncate(SETS);
    let mut with: BTreeMap<(usize, bool), Vec<usize>> = BTreeMap::new();
    for (i, v) in all.iter().enumerate() {
        for x in v {
            with.entry(*x).or_default().push(i);
        }
    }
    let is_part = |i: usize| {
        let least = all[i].iter().map(|x| &with[x]).min_by_key(|w| w.len());
        let has = |j: &usize| *j != i && all[i].iter().all(|x| all[*j].binary_search(x).is_ok());
        least.is_some_and(|w| w.iter().any(has))
    };
    let places: Vec<usize> = (0..all.len()).collect();
    let part = try_map(&places, |_, i| Ok(is_part(*i)))?;
    let all = all.into_iter().zip(part);
    Ok(all.filter(|(_, part)| !part).map(|(v, _)| v).collect())
}

/// A check bit, with the inputs whose parity it is, and whether it is the complement.
pub(super) type Check = (usize, Vec<usize>, bool);

/// The signals that the parity gate of variable `v` has as its operands: it is 1 when they differ.
fn differ(step: &Step, v: u32) -> Option<(Lit, Lit)> {
    let and = |l: Lit| match step.aig.node(l.var()) {
        Some(Node::And(a, b)) => Some((a, b)),
        _ => None,
    };
    let (p, q) = and(Lit::new(v, false))?;
    if !p.is_negated() || !q.is_negated() {
        return None;
    }
    // One of them has both operands, the other their complements.
    let (own, other) = (and(p)?, and(q)?);
    let not = (!own.0, !own.1);
    (other == not || (other.1, other.0) == not).then_some(own)
}

/// The inputs whose parity `l` is, and whether it is the complement; `None` when it is something else.
fn parity(step: &Step, l: Lit, input: &[u32]) -> Option<(BTreeSet<usize>, bool)> {
    let mut of: BTreeSet<usize> = BTreeSet::new();
    let mut not = false;
    let mut stack = vec![l];
    let mut visits = 0;
    while let Some(l) = stack.pop() {
        visits += 1;
        if visits > SIGNALS * 4 {
            return None;
        }
        not ^= l.is_negated();
        if l.is_const() {
            continue;
        }
        if let Some(k) = (input[l.var() as usize] as usize).checked_sub(1) {
            if !of.remove(&k) {
                of.insert(k);
            }
        } else {
            let (a, b) = differ(step, l.var())?;
            stack.extend([a, b]);
        }
    }
    Some((of, not))
}

/// The error codes that gold checks its inputs with. Each has its check bits: an input that one parity of
/// the code reads alone. A condition asks for a parity with one value, to see that all is right or to find
/// the bit that is wrong. Each wrong bit changes a few of the parities, so the value that most conditions ask
/// for is the right one.
///
/// # Errors
/// A diagnostic of the parallel map (a cancel).
pub(super) fn codes(step: &Step, input: &[u32]) -> Result<Vec<Vec<Check>>, Diagnostic> {
    type Parity = (BTreeSet<usize>, bool);
    let resets: BTreeSet<usize> = (step.resets.iter())
        .filter_map(|r| (input[r.2.var() as usize] as usize).checked_sub(1))
        .collect();
    let parities = |v: u32| -> Vec<Parity> {
        // Most conditions have no parity in them.
        let Some(tree) = tree(step, v).filter(|t| t.len() >= LEAST) else {
            return Vec::new();
        };
        let is_parity = |l: &&Lit| differ(step, l.var()).is_some();
        if tree.iter().filter(is_parity).count() < LEAST {
            return Vec::new();
        }
        let all = tree.iter().filter_map(|l| parity(step, *l, input));
        all.filter(|p| p.0.len() > 1 && p.0.is_disjoint(&resets))
            .collect()
    };
    let all = conditions(step);
    let chunks: Vec<&[(u32, u32)]> = all.chunks(CHUNK).collect();
    let found = try_map(&chunks, |_, of| {
        let all = of.iter().flat_map(|c| parities(c.1));
        Ok(all.collect::<Vec<_>>())
    })?;
    // For each parity the conditions that want it to be 0 and those that want a 1.
    let mut votes: BTreeMap<BTreeSet<usize>, [u32; 2]> = BTreeMap::new();
    for (of, not) in found.into_iter().flatten() {
        votes.entry(of).or_default()[usize::from(!not)] += 1;
    }
    // The parities that share an input are one code: the first one of each input leads to the others.
    let votes: Vec<(BTreeSet<usize>, [u32; 2])> = votes.into_iter().take(PARITIES).collect();
    let mut with: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, (of, _)) in votes.iter().enumerate() {
        for k in of {
            with.entry(*k).or_default().push(i);
        }
    }
    let mut taken = vec![false; votes.len()];
    let mut out: Vec<Vec<Parity>> = Vec::new();
    for i in 0..votes.len() {
        let mut code = Vec::new();
        let mut stack = vec![i];
        while let Some(i) = stack.pop() {
            if std::mem::replace(&mut taken[i], true) {
                continue;
            }
            let (of, [zero, one]) = &votes[i];
            stack.extend(of.iter().filter_map(|k| with.remove(k)).flatten());
            code.push((of.clone(), one > zero));
        }
        if !code.is_empty() {
            out.push(code);
        }
    }
    let checks = |code: Vec<Parity>| -> Option<Vec<Check>> {
        let mut count: BTreeMap<usize, u32> = BTreeMap::new();
        for k in code.iter().flat_map(|p| &p.0) {
            *count.entry(*k).or_default() += 1;
        }
        let alone = |k: &usize| count.get(k) == Some(&1);
        let check = |(of, one): &Parity| {
            let bit = *of.iter().rev().find(|k| alone(k))?;
            let others = of.iter().copied().filter(|k| *k != bit).collect();
            Some((bit, others, *one))
        };
        code.iter().map(check).collect()
    };
    Ok(out.into_iter().filter_map(checks).collect())
}
