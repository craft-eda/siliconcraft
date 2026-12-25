//! Cofactoring of the late roots of a module before mapping, on arrivals that the caller gives.
//!
//! [`late_cofactor_in`] runs the generalised select transform of [`crate::cofactor`] on the roots
//! the caller names (output slots of a session, each with its negative slack): for each root the
//! cone below it (at most `depth` levels, at most `window * 8` gates) is copied into a scratch
//! session of its own ([`open_job`]) with the arrivals of its leaves as levels, [`cofactor_in`]
//! picks the late signal whose select gives the earliest root, and the result is made in the
//! session by the hashed creation, so two roots that are cofactored on the same signal share
//! their cofactors.
//!
//! Arrivals: the caller gives a level for the nodes it has a time for (an arrival in gate
//! units); a gate without one is one gate above its latest fanin ([`settle_arrivals`]). Inside a
//! cone the levels are unit levels from the arrivals of its leaves, before and after the select,
//! so the gain of a trial is measured in one model.
//!
//! Rank: the gain of a trial is its level gain times the gate unit, capped at the negative slack
//! of its root (`min(gain, -slack)`, in fs); the trials with a level gain of at least
//! `min_gain` are ranked by gain per gate made (ties by slot), and committed in that order until
//! the budget of gates is used. A commit tries the root again on the session as it is then and
//! charges the gates it made, so the cofactors a root shares with one committed before cost
//! nothing. A round ends when no root is replaced or every root has met its slack; a later round
//! reads the levels the replacements left (the session updates the levels of the readers of a
//! replaced root by unit delay), with no new times from the caller.
//!
//! Parallel: the trials of a round read the session only and run in parallel, one task per root,
//! costed by the level of the root (a deeper root has a larger cone, up to the window bound);
//! the result of a trial is its counts, the scratch session is dropped in the task. Memory bound:
//! threads times one scratch session, which holds one cone (at most `window * 8` gates and its
//! leaves) and the cofactors of its candidates until the trial ends (at most `candidates` times
//! two windows of gates).
//!
//! Serial parts, and why. The commit goes through the ranked roots in order and tries each again
//! on the session as the commits before it left it: it is inherently ordered (the table of the
//! session is shared, and a root shares the cofactors of the roots before it), and it costs one
//! trial for each ranked root of a round, also for a root the budget then leaves out, because a
//! root that shares its cofactors can still fit. The walk of [`settle_arrivals`] is one pass over
//! the cones of the roots, once a call, on arrays the size of the session (its levels and
//! flags). The output is the same at any thread count: the rank is a function of the session
//! and of the arrivals.

use std::collections::{BTreeMap, BTreeSet};

use sc_aiger::{Aig, AigAnd};
use sc_api::diag::Diagnostic;
use sc_kernel::{Job, try_map_costed};

use crate::algo::{AigOps, Edit};
use crate::cofactor::{
    CONE_FACTOR, CofactorParams, cofactor_in, drop_unread, new_gates, rebuildable, settle_arrivals,
    settle_levels,
};
use crate::dec::may_take_over;
use crate::network::{Fanouts, LocalLit, Network};
use crate::plain::{ReadFaults, open_job};
use crate::storage::{Faults, Storage};

/// The parameters of [`late_cofactor_in`].
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LateParams {
    /// The most levels between a root and its late signal.
    pub depth: u32,
    /// The most gates between a late signal and its root.
    pub window: usize,
    /// The most late signals tried for one root.
    pub candidates: usize,
    /// The most gates the call may make.
    pub budget: u32,
    /// The least level gain, in gate units, of a root that is replaced.
    pub min_gain: u32,
    /// The most rounds.
    pub rounds: u32,
    /// One gate unit in fs: the delay that one level stands for.
    pub unit_fs: i64,
}

/// A root of [`late_cofactor_in`]: an output slot and the slack of its driver, below 0, in fs.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct LateRoot {
    /// The output slot.
    pub slot: u32,
    /// The slack of the driver of the slot in fs, below 0.
    pub slack_fs: i64,
}

/// Why [`late_cofactor_in`] stopped.
#[derive(Clone, Debug)]
pub enum LateError {
    /// The job of the caller was cancelled or went over its budget.
    Job(Diagnostic),
    /// The scratch session of the trial of a root could not be opened.
    Trial {
        /// The output slot of the root.
        slot: u32,
        /// What went wrong.
        message: String,
    },
}

impl std::fmt::Display for LateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LateError::Job(d) => f.write_str(&d.message),
            LateError::Trial { slot, message } => write!(f, "the trial of slot {slot}: {message}"),
        }
    }
}

impl std::error::Error for LateError {}

/// What [`late_cofactor_in`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LateStats {
    /// The roots given (one per driver node).
    pub roots: u32,
    /// The least slack of a root in fs, as the caller gave it (0 without a root).
    pub worst_slack_fs: i64,
    /// The latest level of a root before, in gate units.
    pub worst_before: u32,
    /// The latest level of a root after, in gate units.
    pub worst_after: u32,
    /// Trials with a level gain of at least `min_gain`, all rounds.
    pub gainers: u32,
    /// Roots replaced, all rounds.
    pub replaced: u32,
    /// Gainers left for the budget.
    pub over_budget: u32,
    /// Gainers whose commit did not reach the gain on the session.
    pub lost: u32,
    /// Windows skipped for their size.
    pub over_window: u32,
    /// Gates charged to the budget (the gates freed by the replacements are not taken off).
    pub made: u32,
    /// The sum of the gains of the replaced roots in fs, each capped at its negative slack.
    pub gain_fs: i64,
    /// The rounds run.
    pub rounds: u32,
}

impl LateStats {
    /// The counts of two calls added, the latest arrivals the larger of the two.
    #[must_use]
    pub fn plus(&self, o: &LateStats) -> LateStats {
        LateStats {
            roots: self.roots + o.roots,
            worst_slack_fs: self.worst_slack_fs.min(o.worst_slack_fs),
            worst_before: self.worst_before.max(o.worst_before),
            worst_after: self.worst_after.max(o.worst_after),
            gainers: self.gainers + o.gainers,
            replaced: self.replaced + o.replaced,
            over_budget: self.over_budget + o.over_budget,
            lost: self.lost + o.lost,
            over_window: self.over_window + o.over_window,
            made: self.made.saturating_add(o.made),
            gain_fs: self.gain_fs.saturating_add(o.gain_fs),
            rounds: self.rounds.max(o.rounds),
        }
    }
}

/// The cone of a root in a scratch session, and its levels before and after the select.
struct Scratch<N> {
    net: N,
    /// The node of the session behind each input of the scratch session.
    leaves: Vec<u32>,
    /// The level of the root in the scratch session before the select.
    before: u32,
    /// The level of the root after the select.
    after: u32,
    /// The gates the select made.
    added: u32,
    /// Windows skipped for their size.
    over_window: u32,
}

/// The counts of a trial, which a parallel task gives back.
#[derive(Copy, Clone)]
struct Tried {
    before: u32,
    after: u32,
    added: u32,
    over_window: u32,
}

/// The faults of the cofactoring that a scratch session takes from the session of the call.
fn scratch_faults(f: &Faults) -> Faults {
    Faults {
        cofactor_polarity_swapped: f.cofactor_polarity_swapped,
        cofactor_no_gain: f.cofactor_no_gain,
        cofactor_window_unbounded: f.cofactor_window_unbounded,
        cofactor_earliest: f.cofactor_earliest,
        ..Faults::default()
    }
}

/// The cone of `v` as a job AIG: the gates above `level(v) - depth` of the region tag of `v`
/// (breadth first, at most `window * 8`), the other nodes they read as inputs in ascending
/// order, the gates in an order of a walk from the root (operands first). Sized by the cone.
fn cone_job<S: Storage>(s: &S, v: u32, p: &LateParams) -> (Aig, Vec<u32>) {
    let floor = s.level(v).saturating_sub(p.depth);
    let tag = s.cut_tag(v);
    let cap = p.window.saturating_mul(CONE_FACTOR).max(1);
    let mut seen: BTreeSet<u32> = BTreeSet::from([v]);
    let mut cone = vec![v];
    let mut leaves: Vec<u32> = Vec::new();
    let mut at = 0;
    while at < cone.len() {
        let u = cone[at];
        at += 1;
        let Some(f) = s.and_fanins(u) else { continue };
        for c in f.map(LocalLit::node) {
            if c == 0 || !seen.insert(c) {
                continue;
            }
            if cone.len() < cap && s.level(c) > floor && rebuildable(s, c, tag) {
                cone.push(c);
            } else {
                leaves.push(c);
            }
        }
    }
    leaves.sort_unstable();
    let mut in_cone = cone.clone();
    in_cone.sort_unstable();
    // the gates, operands first: a walk from the root over the cone
    let mut var: BTreeMap<u32, u32> = BTreeMap::new();
    let n_in = u32::try_from(leaves.len()).unwrap_or(u32::MAX);
    for (i, &l) in leaves.iter().enumerate() {
        var.insert(l, 1 + u32::try_from(i).unwrap_or(u32::MAX));
    }
    let mut ands: Vec<AigAnd> = Vec::with_capacity(cone.len());
    let mut stack: Vec<(u32, bool)> = vec![(v, false)];
    while let Some((u, expanded)) = stack.pop() {
        if var.contains_key(&u) {
            continue;
        }
        let Some(f) = s.and_fanins(u) else { continue };
        if expanded {
            let lit = |l: LocalLit| -> u32 {
                let x = if l.node() == 0 {
                    0
                } else {
                    var.get(&l.node()).copied().unwrap_or(0)
                };
                (2 * x) | u32::from(l.is_compl())
            };
            let (a, b) = (lit(f[0]), lit(f[1]));
            let lhs = n_in + 1 + u32::try_from(ands.len()).unwrap_or(u32::MAX);
            ands.push(AigAnd {
                lhs: 2 * lhs,
                rhs0: a.max(b),
                rhs1: a.min(b),
            });
            var.insert(u, lhs);
        } else {
            stack.push((u, true));
            for c in f.map(LocalLit::node) {
                if c != 0 && !var.contains_key(&c) && in_cone.binary_search(&c).is_ok() {
                    stack.push((c, false));
                }
            }
        }
    }
    let out = var.get(&v).copied().unwrap_or(0);
    let aig = Aig {
        max_var: n_in + u32::try_from(ands.len()).unwrap_or(u32::MAX),
        inputs: (0..n_in).map(|i| 2 * (1 + i)).collect(),
        outputs: vec![2 * out],
        ands,
        ..Aig::default()
    };
    (aig, leaves)
}

/// Copies the cone of `v` into a scratch session, the levels of its leaves as the levels of the
/// inputs, and cofactors its one output there.
fn trial<S: Storage>(
    s: &S,
    v: u32,
    p: &LateParams,
) -> Result<Scratch<crate::BitNet<Box<sc_bit::BitIr>>>, String> {
    let (aig, leaves) = cone_job(s, v, p);
    let mut net = open_job(&aig, scratch_faults(&s.aux().faults), ReadFaults::default())
        .map_err(|e| format!("{}: {}", e.step, e.message))?;
    for (i, &l) in leaves.iter().enumerate() {
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        let n = Storage::input_node(&net, i);
        net.set_level(n, s.level(l));
    }
    let root = net.output(0).node();
    settle_levels(&mut net, &[root]);
    let before = net.level(root);
    let stats = cofactor_in(
        &mut net,
        &[0],
        &CofactorParams {
            depth: p.depth,
            window: p.window,
            candidates: p.candidates,
        },
    );
    let after = net.level(net.output(0).node());
    Ok(Scratch {
        net,
        leaves,
        before,
        after,
        added: stats.nodes_added,
        over_window: stats.over_window,
    })
}

/// Makes the output of the scratch session in the session and gives its literal.
fn build<S: Storage, N: Storage>(s: &mut S, sc: &Scratch<N>, v: u32) -> LocalLit {
    let prov = s.prov(v);
    let n = sc.net.num_ids() as usize;
    let mut lit_of: Vec<Option<LocalLit>> = vec![None; n];
    lit_of[0] = Some(LocalLit::FALSE);
    for (i, &l) in sc.leaves.iter().enumerate() {
        let i = u32::try_from(i).unwrap_or(u32::MAX);
        lit_of[Storage::input_node(&sc.net, i) as usize] = Some(LocalLit::new(l, false));
    }
    let out = sc.net.output(0);
    let mut stack = vec![(out.node(), false)];
    while let Some((x, expanded)) = stack.pop() {
        if lit_of[x as usize].is_some() {
            continue;
        }
        let Some(g) = sc.net.gate_of(x) else {
            // not reached: every node below the output is the constant, an input or a gate
            lit_of[x as usize] = Some(LocalLit::FALSE);
            continue;
        };
        if expanded {
            let side = |l: LocalLit, lit_of: &[Option<LocalLit>]| {
                let i = lit_of[l.node() as usize].unwrap_or(LocalLit::FALSE);
                if l.is_compl() { i.not() } else { i }
            };
            let a = side(g.fanins[0], &lit_of);
            let b = side(g.fanins[1], &lit_of);
            lit_of[x as usize] = Some(s.and_prov(a, b, prov));
        } else {
            stack.push((x, true));
            for f in g.fanins {
                if lit_of[f.node() as usize].is_none() {
                    stack.push((f.node(), false));
                }
            }
        }
    }
    let i = lit_of[out.node() as usize].unwrap_or(LocalLit::FALSE);
    if out.is_compl() { i.not() } else { i }
}

/// The gain in fs of a level gain of `levels` for a root with `slack_fs` left: capped at the
/// negative slack (not with the fault `late_gain_uncapped`).
fn gain_of(levels: u32, slack_fs: i64, unit_fs: i64, uncapped: bool) -> i64 {
    let g = i64::from(levels).saturating_mul(unit_fs);
    if uncapped {
        g
    } else {
        g.min(slack_fs.saturating_neg()).max(0)
    }
}

/// A root of the call: its slot, its driver node and the slack it has left in fs.
#[derive(Copy, Clone)]
struct Live {
    slot: u32,
    slack_fs: i64,
}

/// The trials of the roots `active` (indices into `live`) of a round, in parallel: each reads the
/// session and gives its counts, in the order of `active`.
fn try_round<S: Storage + Sync>(
    view: &S,
    p: &LateParams,
    live: &[Live],
    active: &[usize],
    job: &Job,
) -> Result<Vec<Result<Tried, String>>, LateError> {
    try_map_costed(
        active,
        |&i| u64::from(view.level(view.output(live[i].slot).node())).max(1),
        |_, &i| {
            job.check()?;
            let v = view.output(live[i].slot).node();
            Ok(trial(view, v, p).map(|sc| Tried {
                before: sc.before,
                after: sc.after,
                added: sc.added,
                over_window: sc.over_window,
            }))
        },
    )
    .map_err(LateError::Job)
}

/// Commits the ranked trials of a round (gain in fs, gates of the trial, index of the root) in
/// order: each root is tried again on the session as the commits before it left it, its result
/// made by the hashed creation and the root replaced when the result keeps the gain and fits
/// the budget. Gives the roots replaced. Serial and inherently ordered (module doc).
fn commit_ranked<S: Storage + Sync>(
    s: &mut S,
    p: &LateParams,
    live: &mut [Live],
    ranked: &[(i64, u32, usize)],
    stats: &mut LateStats,
    job: &Job,
) -> Result<u32, LateError> {
    let faults = s.aux().faults;
    let need_gain = !faults.cofactor_no_gain;
    let mut replaced = 0u32;
    for &(_, gates, i) in ranked {
        job.check().map_err(LateError::Job)?;
        let slot = live[i].slot;
        let v = s.output(slot).node();
        if !s.is_live(v) || !rebuildable(s, v, s.cut_tag(v)) {
            stats.lost += 1;
            continue;
        }
        let sc = trial(s, v, p).map_err(|message| LateError::Trial { slot, message })?;
        let first = s.num_ids();
        let lit = build(s, &sc, v);
        let after = s.level(lit.node());
        // The table of the session is not the table of the scratch session: a gate that is
        // new there can be a gate the session has (a leaf of the cone that is an AND of two
        // other nodes of the cone), so the result is walked again here. A result that is
        // the root or reads it would close a loop, and a root that holds a role is not
        // replaced by a node of another region.
        let (_, loops) = new_gates(s, lit, v, first);
        if loops
            || !may_take_over(s, v, lit.node())
            || (need_gain && (after >= sc.before || sc.before - after < p.min_gain))
        {
            stats.lost += 1;
            drop_unread(s, first);
            continue;
        }
        let made = s.num_ids() - first;
        let charge = if faults.late_made_per_trial {
            gates
        } else {
            made
        };
        if !faults.late_budget_ignored && stats.made.saturating_add(charge) > p.budget {
            stats.over_budget += 1;
            drop_unread(s, first);
            continue;
        }
        s.replace(v, lit, true);
        drop_unread(s, first);
        let g = gain_of(
            sc.before.saturating_sub(after),
            live[i].slack_fs,
            p.unit_fs,
            faults.late_gain_uncapped,
        );
        stats.made = stats.made.saturating_add(charge);
        stats.gain_fs = stats.gain_fs.saturating_add(g);
        live[i].slack_fs = live[i].slack_fs.saturating_add(g);
        stats.replaced += 1;
        replaced += 1;
    }
    Ok(replaced)
}

/// Cofactors the late roots `roots` (ascending by slot) of the session `s`; the module says how.
/// `fixed` gives the arrival in gate units of a node of the session (by node id) that the caller
/// has a time for, `None` for the others; the caller reads it before any edit. A root whose
/// driver is no AND gate of the session that may be rebuilt is left out, and of two roots with
/// one driver the first is taken.
///
/// # Errors
/// [`LateError::Job`] for a cancelled job or a spent budget, [`LateError::Trial`] for a cone
/// whose scratch session does not open; the session may hold the roots committed before.
pub fn late_cofactor_in<S: Storage + Sync>(
    s: &mut S,
    p: &LateParams,
    roots: &[LateRoot],
    fixed: &[Option<u32>],
    job: &Job,
) -> Result<LateStats, LateError> {
    let faults = s.aux().faults;
    // the fault `cofactor_no_gain` commits a root whose select is not earlier too
    let need_gain = !faults.cofactor_no_gain;
    let mut stats = LateStats::default();
    let mut drivers: BTreeSet<u32> = BTreeSet::new();
    let mut live: Vec<Live> = Vec::new();
    for r in roots {
        let v = s.output(r.slot).node();
        if r.slack_fs < 0 && s.is_live(v) && rebuildable(s, v, s.cut_tag(v)) && drivers.insert(v) {
            live.push(Live {
                slot: r.slot,
                slack_fs: r.slack_fs,
            });
        }
    }
    stats.roots = u32::try_from(live.len()).unwrap_or(u32::MAX);
    stats.worst_slack_fs = live.iter().map(|r| r.slack_fs).min().unwrap_or(0);
    if live.is_empty() {
        return Ok(stats);
    }
    let nodes: Vec<u32> = live.iter().map(|r| s.output(r.slot).node()).collect();
    settle_arrivals(
        s,
        &nodes,
        |n| fixed.get(n as usize).copied().flatten(),
        faults.late_unfixed_at_zero,
    );
    let worst = |s: &S, live: &[Live]| {
        live.iter()
            .map(|r| s.level(s.output(r.slot).node()))
            .max()
            .unwrap_or(0)
    };
    stats.worst_before = worst(s, &live);
    for round in 0..p.rounds {
        stats.rounds = round + 1;
        let active: Vec<usize> = (0..live.len())
            .filter(|&i| {
                let v = s.output(live[i].slot).node();
                live[i].slack_fs < 0 && s.is_live(v) && rebuildable(s, v, s.cut_tag(v))
            })
            .collect();
        let tried = try_round(&*s, p, &live, &active, job)?;
        // (gain in fs, gates, index of the root)
        let mut ranked: Vec<(i64, u32, usize)> = Vec::new();
        for (k, t) in tried.into_iter().enumerate() {
            let i = active[k];
            let t = t.map_err(|message| LateError::Trial {
                slot: live[i].slot,
                message,
            })?;
            stats.over_window += t.over_window;
            if need_gain && (t.after >= t.before || t.before - t.after < p.min_gain) {
                continue;
            }
            let g = gain_of(
                t.before.saturating_sub(t.after),
                live[i].slack_fs,
                p.unit_fs,
                faults.late_gain_uncapped,
            );
            ranked.push((g, t.added, i));
        }
        stats.gainers += u32::try_from(ranked.len()).unwrap_or(u32::MAX);
        // most gain per gate first, then the lower slot
        ranked.sort_by(|a, b| {
            let l = i128::from(a.0) * i128::from(b.1.max(1));
            let r = i128::from(b.0) * i128::from(a.1.max(1));
            r.cmp(&l).then(live[a.2].slot.cmp(&live[b.2].slot))
        });
        let replaced = commit_ranked(s, p, &mut live, &ranked, &mut stats, job)?;
        let _ = s.take_unhashed();
        if replaced == 0 {
            break;
        }
    }
    stats.worst_after = worst(s, &live);
    Ok(stats)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inc::IncAig;

    fn eval(a: &IncAig, bits: u64) -> Vec<bool> {
        let mut val = vec![false; a.num_ids() as usize];
        for i in 0..a.num_inputs() {
            val[a.input(i).node() as usize] = bits >> i & 1 == 1;
        }
        let of = |val: &[bool], l: LocalLit| val[l.node() as usize] ^ l.is_compl();
        for n in a.dfs() {
            if let Some(g) = a.gate_of(n) {
                val[n as usize] = of(&val, g.fanins[0]) && of(&val, g.fanins[1]);
            }
        }
        a.outputs().iter().map(|&l| of(&val, l)).collect()
    }

    /// A chain of ANDs and ORs that the late input enters at the bottom, under two outputs.
    fn chain() -> IncAig {
        let n = 10;
        let mut a = IncAig::new(n);
        let mut late = a.input(0);
        for i in 1..5 {
            let x = a.input(i);
            late = if i % 2 == 0 {
                a.and(late, x)
            } else {
                a.or(late, x)
            };
        }
        let mut f = late;
        for i in 5..9 {
            let x = a.input(i);
            f = if i % 2 == 0 { a.and(f, x) } else { a.or(f, x) };
        }
        let x9 = a.input(9);
        let g = a.and(f, x9);
        let h = a.or(f, x9.not());
        a.add_output(g);
        a.add_output(h);
        a
    }

    fn params(budget: u32) -> LateParams {
        LateParams {
            depth: 16,
            window: 64,
            candidates: 32,
            budget,
            min_gain: 1,
            rounds: 2,
            unit_fs: 10_000,
        }
    }

    fn roots() -> [LateRoot; 2] {
        [
            LateRoot {
                slot: 0,
                slack_fs: -1_000_000,
            },
            LateRoot {
                slot: 1,
                slack_fs: -1_000_000,
            },
        ]
    }

    /// Both roots move the late chain to a select at the top, the function stays, and a budget of
    /// 0 keeps the network as it is.
    #[test]
    fn a_late_input_at_the_bottom_of_two_roots_moves_to_their_selects() {
        let a = chain();
        let job = Job::new(None);
        let mut b = a.clone();
        let stats = late_cofactor_in(&mut b, &params(1000), &roots(), &[], &job).unwrap();
        assert_eq!(stats.worst_before, 9);
        assert!(stats.replaced >= 2, "{stats:?}");
        assert!(stats.worst_after < stats.worst_before, "{stats:?}");
        for bits in 0..(1u64 << 10) {
            assert_eq!(eval(&a, bits), eval(&b, bits), "pattern {bits:#b}");
        }
        let mut c = a.clone();
        let none = late_cofactor_in(&mut c, &params(0), &roots(), &[], &job).unwrap();
        assert_eq!(none.replaced, 0);
        assert_eq!(none.worst_after, none.worst_before);
        assert!(none.over_budget >= 2, "{none:?}");
    }

    /// A root that meets its slack is no root, and an arrival the caller gives for an input
    /// moves the levels.
    #[test]
    fn a_met_root_is_left_and_a_fixed_arrival_sets_the_level() {
        let a = chain();
        let job = Job::new(None);
        let met = [LateRoot {
            slot: 0,
            slack_fs: 0,
        }];
        let mut b = a.clone();
        let stats = late_cofactor_in(&mut b, &params(1000), &met, &[], &job).unwrap();
        assert_eq!(stats.roots, 0);
        assert_eq!(b.num_ids(), a.num_ids());
        let mut fixed = vec![None; a.num_ids() as usize];
        fixed[Storage::input_node(&a, 9) as usize] = Some(20);
        let mut c = a.clone();
        let s = late_cofactor_in(&mut c, &params(0), &roots(), &fixed, &job).unwrap();
        assert_eq!(s.worst_before, 21);
    }

    /// The gain of a root is capped at its negative slack.
    #[test]
    fn the_gain_is_capped_at_the_slack() {
        assert_eq!(gain_of(3, -15_000, 10_000, false), 15_000);
        assert_eq!(gain_of(3, -50_000, 10_000, false), 30_000);
        assert_eq!(gain_of(3, -15_000, 10_000, true), 30_000);
    }
}
