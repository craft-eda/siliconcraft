//! Clocks that the designs make: which of the two designs may be one ([`pairs`]), and runs from reset that show a
//! difference of designs with such clocks ([`search`]).
//!
//! **Pairs.** The encoder pairs made clocks by their names. Synthesis can drop a name, so the clocks without a partner
//! are looked at in random states of the netlist, with gold where the names of the registers put it: a clock of
//! the netlist with the same value in all of them, or the opposite one, is a partner. Several clocks of gold can have one.
//! Nothing rests on a pair: what has to hold for it is a claim.
//!
//! **Runs.** The graph of the step has one pair of edges for a class of made clocks and no way to say when they come.
//! So the runs are those of the miter, whose clocks make their own edges (`sc_equiv_model::miter::made`). They are
//! random. A difference counts only when it shows for every order of the edges that the standard allows, and the caller
//! asks that of a run ([`crate::run`]). The question changes the order and nothing else. So a run has to
//! leave time: every step with an edge of a port stands alone, with [`Miter::idle`] steps before and after it that have
//! the same inputs and no edge of a port ([`rows`]). In them each made clock takes the edges that it waits for, in either
//! order, and no input changes while one waits. This layout is trusted: a run with less time could leave an order out.
//!
//! Cost: 256 patterns for the pairs, over the logic of the clocks. For the runs at most [`WORK`] evaluations of a gate
//! for 64 runs in all, in tasks of 64 runs; each holds one row of the graph and the first hits.

use std::collections::BTreeMap;

use sc_api::diag::Diagnostic;
use sc_equiv_aig::aig::Node;
use sc_equiv_aig::{Init, Lit, Side, Trace};
use sc_equiv_model::miter::{BadKind, ClockPair, Miter};
use sc_equiv_model::step::{MadeClock, Step};
use sc_equiv_search::record::Record;
use sc_kernel::{Job, try_map};

use super::graph::mix;
use super::map::RegisterMap;
use super::view::{Logic, WIDE, Words, get, reached, run};
use super::wrong::Without;

/// The gates that all runs evaluate, each for 64 runs. A value of our own.
const WORK: u64 = 1 << 32;

/// The tasks of 64 runs at most, and the steps with an edge after the reset phase. A design so large that [`WORK`] allows
/// fewer than the last number has no runs.
const TASKS: u64 = 64;
const STEPS: u32 = 64;
const FEWEST: u32 = 8;

/// The steps in which a run goes on after the first one that shows a difference. Another order of the edges can excuse one
/// step and not all.
const MORE: u32 = 24;

/// The runs that a compared bit gets at most: another start of gold or another order can excuse one.
const EACH: usize = 4;

/// The pairs of made clocks: those of the names in `step`, and those that random states show. None when they are the
/// ones of `step`.
pub(crate) fn pairs(step: &Step, record: Option<&Record>, seed: u64) -> Option<Vec<ClockPair>> {
    let of = |side: Side| -> Vec<&MadeClock> {
        let made = step.made.iter();
        made.filter(|m| m.side == side).collect()
    };
    let (gold, imp) = (of(Side::Gold), of(Side::Impl));
    if gold.is_empty() || imp.is_empty() {
        return None;
    }
    let mut map = RegisterMap::empty(step);
    map.add_named(step, record, &Without::default());
    let live = reached(step, step.made.iter().map(|m| m.value));
    let word = |v: u32| std::array::from_fn(|w| mix(seed ^ mix(u64::from(v) << 8 | w as u64)));
    let vals = run(
        step,
        &live,
        &mut Words,
        &mut |g, v| match map.stands_for(v) {
            Some(l) if l.is_const() => g.constant(l == Lit::TRUE),
            Some(l) if l.is_negated() => g.not(&word(l.var())),
            Some(l) => word(l.var()),
            None => word(v),
        },
    );
    let value = |m: &MadeClock| get(&Words, &vals, m.value);
    let moves = |v: &[u64; WIDE]| *v != [0; WIDE] && *v != [u64::MAX; WIDE];
    let mut out: Vec<ClockPair> = step.clock_pairs.clone();
    let named = out.len();
    let join = |out: &mut Vec<ClockPair>, g: &MadeClock, i: &MadeClock| {
        let (a, b) = (value(g), value(i));
        let inverted = a == Words.not(&b);
        let is_one = moves(&a) && g.ports == i.ports && (a == b || inverted);
        if is_one {
            out.push(ClockPair {
                gold: g.index,
                imp: i.index,
                inverted,
            });
        }
        is_one
    };
    // A pair of names that the samples contradict goes when they show another one.
    for g in &gold {
        let own = out.iter().position(|p| p.gold == g.index);
        let agrees = |p: &ClockPair| {
            let i = imp.iter().find(|i| i.index == p.imp);
            i.is_some_and(|i| value(g) == value(i) && g.ports == i.ports)
        };
        if own.is_some_and(|k| agrees(&out[k])) {
            continue;
        }
        if imp.iter().any(|i| join(&mut out, g, i))
            && let Some(k) = own
        {
            out.remove(k);
        }
    }
    for i in &imp {
        if out.iter().all(|p| p.imp != i.index) {
            let _ = gold.iter().any(|g| join(&mut out, g, i));
        }
    }
    (out.len() != named || out != step.clock_pairs).then_some(out)
}

/// A run of the miter for the compared bits that it shows.
#[derive(Clone, Debug)]
pub(crate) struct Shown {
    pub(crate) trace: Trace,
    pub(crate) bits: Vec<usize>,
}

/// What the inputs of the miter are for a run.
struct Inputs {
    /// For each input whether it asks for an edge of a port, whether it is a choice between readings, and the active
    /// level of a reset.
    edge: Vec<bool>,
    choice: Vec<bool>,
    reset: Vec<Option<bool>>,
}

/// The rows of a step of a run, each with whether the ports can have an edge.
fn rows(m: &Miter) -> impl Iterator<Item = bool> + use<> {
    let idle = m.idle + 1;
    (0..=2 * idle).map(move |k| k == idle)
}

impl Inputs {
    fn new(m: &Miter) -> Inputs {
        let vars: Vec<(&str, u32)> = m.model.inputs().collect();
        let has = |of: &mut dyn Iterator<Item = u32>| {
            let of: std::collections::BTreeSet<u32> = of.collect();
            vars.iter()
                .map(|x| of.contains(&x.1))
                .collect::<Vec<bool>>()
        };
        let mut reset = vec![None; vars.len()];
        for (name, high) in &m.reset_inputs {
            if let Some(k) = vars.iter().position(|x| x.0 == name) {
                reset[k] = Some(*high);
            }
        }
        Inputs {
            edge: has(&mut m.ticks.iter().map(|t| t.input.var())),
            choice: has(&mut m.races.iter().map(|l| l.var())),
            reset,
        }
    }

    /// The values of input `k` in step `t` of the runs with `salt`, in a row in which the ports can have an edge or not.
    fn word(&self, k: usize, (salt, t): (u64, u32), is_edge: bool) -> u64 {
        let v = |n: u64| mix(salt ^ mix(u64::from(t) << 32 ^ (k as u64) << 8 ^ n));
        if self.edge[k] {
            return if is_edge { v(0) } else { 0 };
        }
        // In half of the runs every reader has the first reading.
        if self.choice[k] {
            return if is_edge { v(0) & v(1) & mix(salt) } else { 0 };
        }
        match self.reset[k] {
            // Seldom active after the phase, in which the miter makes it so.
            Some(high) => {
                let active = v(0) & v(1) & v(2) & v(3) & mix(salt ^ 1);
                if high { active } else { !active }
            }
            None => v(0),
        }
    }
}

fn start(m: &Miter, k: usize, salt: u64) -> u64 {
    match m.model.latches()[k].init {
        Init::Zero => 0,
        Init::One => u64::MAX,
        Init::Free => mix(salt ^ mix(0x7374_6172_7400_0000 ^ k as u64)),
    }
}

/// Looks for runs that show a difference at the bits `open` of the miter. Each run ends with a step that shows it.
///
/// # Errors
/// A diagnostic of the job.
pub(crate) fn search(
    m: &Miter,
    open: &[usize],
    (reset_steps, seed): (u32, u64),
    job: &Job,
) -> Result<Vec<Shown>, Diagnostic> {
    let inputs = Inputs::new(m);
    let in_block = rows(m).count() as u64;
    let of_block = u64::from(m.model.num_vars()).max(1) * in_block;
    // Each edge comes in every fourth step or so.
    let phase = reset_steps.saturating_mul(8);
    let most = u32::try_from(WORK / of_block).unwrap_or(u32::MAX);
    let blocks = STEPS.saturating_add(phase).min(most);
    if blocks < phase.saturating_add(FEWEST) {
        return Ok(Vec::new());
    }
    let cost = of_block * u64::from(blocks);
    let tasks: Vec<u64> = (0..(WORK / cost).clamp(1, TASKS)).collect();
    let found = try_map(&tasks, |_, task| {
        job.check()?;
        let salt = mix(seed ^ 0x6d61_6465 ^ task << 40);
        let mut vals = vec![0u64; m.model.num_vars() as usize + 1];
        let get = |vals: &[u64], l: Lit| {
            vals[l.var() as usize] ^ u64::from(l.is_negated()).wrapping_neg()
        };
        let latches = m.model.latches();
        let mut state: Vec<u64> = (0..latches.len()).map(|k| start(m, k, salt)).collect();
        // For each bit the first run that shows it, with its first step and the last one that shows it soon after.
        let mut hits: BTreeMap<usize, (u32, u32, u32)> = BTreeMap::new();
        for t in 0..blocks {
            for is_edge in rows(m) {
                for (k, (_, v)) in m.model.inputs().enumerate() {
                    vals[v as usize] = inputs.word(k, (salt, t), is_edge);
                }
                for (l, v) in latches.iter().zip(&state) {
                    vals[l.var as usize] = *v;
                }
                for v in 1..=m.model.num_vars() {
                    if let Some(Node::And(a, b)) = m.model.node(v) {
                        vals[v as usize] = get(&vals, a) & get(&vals, b);
                    }
                }
                for (to, l) in state.iter_mut().zip(latches) {
                    *to = get(&vals, l.next);
                }
            }
            for k in open {
                let bad = get(&vals, m.model.bads()[*k].1);
                if bad == 0 {
                    continue;
                }
                let (first, last, lane) = hits.entry(*k).or_insert((t, t, bad.trailing_zeros()));
                if bad >> *lane & 1 == 1 && t < *first + MORE {
                    *last = t;
                }
            }
            if hits.len() == open.len() && hits.values().all(|h| t >= h.0 + MORE) {
                break;
            }
        }
        Ok(hits)
    })?;
    // One run for each bit of a task at most, and the bits of one run together.
    let mut runs: BTreeMap<(u64, u32, u32), Vec<usize>> = BTreeMap::new();
    let mut count: BTreeMap<usize, usize> = BTreeMap::new();
    for (task, hits) in tasks.iter().zip(found) {
        for (bit, (_, t, lane)) in hits {
            let n = count.entry(bit).or_default();
            if *n < EACH {
                *n += 1;
                runs.entry((*task, t, lane)).or_default().push(bit);
            }
        }
    }
    // A replay costs as much as the runs of a task. Those that show the most bits come first.
    let mut runs: Vec<((u64, u32, u32), Vec<usize>)> = runs.into_iter().collect();
    runs.sort_by_key(|r| (std::cmp::Reverse(r.1.len()), r.0));
    let mut left = WORK;
    runs.retain(|r| {
        let cost = of_block * u64::from(r.0.1 + 1);
        let is_first = left == WORK;
        let is_in = is_first || cost <= left;
        left = left.saturating_sub(if is_in { cost } else { 0 });
        is_in
    });
    let of = |((task, t, lane), bits): ((u64, u32, u32), Vec<usize>)| {
        let salt = mix(seed ^ 0x6d61_6465 ^ task << 40);
        let bit = |w: u64| w >> lane & 1 == 1;
        let mut steps = Vec::new();
        for t in 0..=t {
            for is_edge in rows(m) {
                let row = 0..m.model.num_inputs();
                steps.push(
                    row.map(|k| bit(inputs.word(k, (salt, t), is_edge)))
                        .collect(),
                );
            }
        }
        let init = (0..m.model.latches().len()).map(|k| bit(start(m, k, salt)));
        let init = init.collect();
        Shown {
            trace: Trace { init, steps },
            bits,
        }
    };
    Ok(runs.into_iter().map(of).collect())
}

/// The compared bits of a miter that a run can show: a made clock is no output.
pub(crate) fn can_show(m: &Miter, k: usize) -> bool {
    m.outputs[k].kind != BadKind::MadeClock
}
